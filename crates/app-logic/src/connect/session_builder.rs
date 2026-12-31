//! Session assembly after a successful transport (issue #839).
//!
//! Everything that turns a connected transport into a [`Session`] without
//! needing the Tauri runtime: the capability probes (command execution, OS,
//! root, SFTP, shell), the sudo password, the
//! redactor (with the extension's known secrets), the system prompt, the
//! chat history and the `SessionParts` literal. What needs Tauri (the
//! extension scope of the local pseudo-server, the prompt language, the
//! second-opinion settings) is resolved by the caller and handed in as plain
//! values in [`SessionBuildInput`].
//!
//! The redactor is attached to the session at construction time, before the
//! session is returned (and so before it can be registered): no output of
//! the session can reach the AI context or the structured log unredacted.

use std::sync::Arc;

use ai_providers::ProviderBudgetGuard;
use ssh_manager_core::ai::{fence_untrusted, UntrustedKind};
use ssh_manager_core::ai::{AiProvider, ChatMessage, MessageContent, Role, SessionContext};
use ssh_manager_core::filter::{EffectiveScope, EvalContext, FilterEngine, PolicyStore};
use ssh_manager_core::profiles::{
    effective_notes_sections, NoteSection, NoteTarget, ProfileResult, ProfileStore, Server,
};
use ssh_manager_core::shared::ServerId;
use ssh_manager_core::ssh::{CommandShell, ConnectionLossWatch, SshTransport};

use persistence_sqlite::AiProviderConfig;

use crate::ai_usage::{AiUsageReporting, AiUsageSource};
use crate::capability_probes;
use crate::error::CommandError;
use crate::session::ExecLatch;
use crate::session::Latched;
use crate::session::{
    history_contains_untrusted_content, AiConfig, ChatPersistence, SafetyState, Session,
    SessionCapabilities, SessionParts, ShellCapability, TransportState,
};
use crate::session_extension::ScopeLookup;
use crate::state::{AppState, SessionId};
use crate::system_prompt::PromptLanguage;

/// A side-call provider (second opinion, injection check) as resolved by the
/// caller, with its budget guard and usage source.
pub type ResolvedSideProvider =
    Option<(Box<dyn AiProvider>, Arc<ProviderBudgetGuard>, AiUsageSource)>;

/// Everything [`build_session`] needs that is not in [`AppState`] and not
/// Tauri-free to obtain.
pub struct SessionBuildInput {
    pub server_id: ServerId,
    pub session_id: SessionId,
    /// The stored profile, or the synthetic one for the local pseudo-server.
    pub server: Server,
    pub resume: Option<uuid::Uuid>,
    pub persist_chat_session: bool,
    pub active_config: AiProviderConfig,
    pub ai_provider: Box<dyn AiProvider>,
    pub ai_provider_budget: Arc<ProviderBudgetGuard>,
    /// Extension scope of the server (issue #843).
    pub scope_lookup: ScopeLookup,
    pub prompt_language: PromptLanguage,
    pub second_opinion: ResolvedSideProvider,
    /// Second opinion is on but could not be set up (issue #102).
    pub second_opinion_setup_failed: bool,
    /// Resolved provider for the injection check; `None` when the check is
    /// off for the server or no provider is available.
    pub injection_check: ResolvedSideProvider,
    pub red_risk_always_confirm: bool,
    /// Issue #2337: the "File transfer only" latch of the server, taken
    /// (`SessionManager::exec_latch`) before `server` was read.
    pub exec_latch: ExecLatch,
}

/// The assembled session and what the caller needs to register it.
pub struct BuiltSession {
    pub session: Session,
    pub chat_session_id: Option<uuid::Uuid>,
    pub loss_watch: Option<ConnectionLossWatch>,
}

/// Spec 0034, Abschnitt 2: nur echte Server bekommen eine `chat_sessions`-
/// Zeile (der lokale Pseudo-Server hat keine `servers`-Zeile), und nur wenn
/// der Aufrufer Persistenz verlangt (MCP nicht, Spec 0040 Abschnitt 4).
pub fn should_create_chat_session(is_local: bool, persist_chat_session: bool) -> bool {
    !is_local && persist_chat_session
}

/// Spec 0064: the `uname -a` banner as its own fenced history message.
pub fn build_os_banner_message(sanitized_os: &str) -> ChatMessage {
    ChatMessage {
        role: Role::ActionResult,
        content: MessageContent::Text(fence_untrusted(
            UntrustedKind::RemoteOsInfo,
            "uname -a",
            sanitized_os,
        )),
    }
}

/// The note sections of the local pseudo-server (it has no `servers` row):
/// one section with its own notes, none if they are blank.
pub fn local_note_sections(
    server_id: ServerId,
    server_name: &str,
    local_notes: &str,
) -> Vec<NoteSection> {
    if local_notes.trim().is_empty() {
        Vec::new()
    } else {
        vec![NoteSection {
            target: NoteTarget::Server(server_id),
            label: format!("Server \"{server_name}\""),
            text: local_notes.to_string(),
        }]
    }
}

/// The effective note sections of a server row in the store.
pub(crate) async fn stored_note_sections(
    server_id: &ServerId,
    profile_store: &dyn ProfileStore,
) -> ProfileResult<Vec<NoteSection>> {
    let server = profile_store.get_server(server_id).await?;
    effective_notes_sections(&server, profile_store).await
}

/// The effective note sections of a server as stored now. A failed lookup
/// yields none and is logged: the prompt build then lacks the notes, and the
/// comparison at send time announces them as removed.
pub async fn current_note_sections(
    server_id: &ServerId,
    server_name: &str,
    local_notes: &str,
    profile_store: &dyn ProfileStore,
) -> Vec<NoteSection> {
    // Spec 0032: the local pseudo-server has no `servers` row, so
    // `get_server` would always fail for it and silently drop its notes
    // (docs/adr/0026). Spec 0039, section 3: sections stay separate so each is
    // fenced on its own.
    if crate::dto::is_local(*server_id) {
        return local_note_sections(*server_id, server_name, local_notes);
    }
    stored_note_sections(server_id, profile_store)
        .await
        .unwrap_or_else(|err| {
            tracing::warn!(
                server_id = %server_id.0,
                error = %err,
                "Notizen nicht lesbar — Session-Kontext enthält keine Notizen",
            );
            Vec::new()
        })
}

/// Raw parts of the system prompt (Spec 0057, §4.1) and whether notes are
/// present (Spec 0039, section 5). `local_notes` are the notes of the
/// synthetic local server and are used instead of a store lookup when
/// `server_id` is the local pseudo-server (it has no `servers` row).
pub async fn build_session_system_context(
    language: PromptLanguage,
    server_name: &str,
    server_id: &ServerId,
    tags: &[String],
    local_notes: &str,
    profile_store: &dyn ProfileStore,
    policy_store: &persistence_sqlite::SqlitePolicyStore,
) -> (crate::compaction::SystemContextParts, bool) {
    let note_sections =
        current_note_sections(server_id, server_name, local_notes, profile_store).await;

    let mut context = crate::system_prompt::base_prompt(language, server_name);

    let eval_ctx = EvalContext {
        server_id: *server_id,
        tags: tags.to_vec(),
    };
    let scope = EffectiveScope::from(&eval_ctx);
    let rules = policy_store.rules_for(&scope).await.into_trusted_rules();
    let allow_rules = crate::system_prompt::allow_rule_lines(&rules);

    context.push_str(&crate::system_prompt::allow_rules_section(
        language,
        &allow_rules,
    ));

    let parts = crate::compaction::SystemContextParts {
        base: context,
        note_sections,
        file_backups_section: String::new(),
        language,
    };
    let has_notes = parts.has_notes();
    (parts, has_notes)
}

/// Inputs of [`build_session_prompt_context`].
pub struct SessionPromptInput<'a> {
    pub language: PromptLanguage,
    pub server_name: &'a str,
    pub server_id: &'a ServerId,
    pub tags: &'a [String],
    /// Notes of the local pseudo-server (it has no `servers` row).
    pub local_notes: &'a str,
    /// What the server allows right now (connect: just probed; chat turn:
    /// the live value of the session).
    pub capabilities: SessionCapabilities,
    pub extension: Option<&'a dyn crate::session_extension::SessionExtension>,
    pub extension_scope: Option<&'a ssh_manager_core::outgoing::ServerScope>,
    pub redactor: &'a dyn ssh_manager_core::ai::OutputRedactor,
    pub profile_store: &'a dyn ProfileStore,
    pub policy_store: &'a persistence_sqlite::SqlitePolicyStore,
    /// Issue #1953: the backups of the current chat, newest first (empty at
    /// connect: the first chat message rebuilds the context with the stored
    /// ones).
    pub file_backups: &'a [persistence_sqlite::ChatFileBackup],
}

/// What the AI sees of a session: the prompt parts, whether any of it is
/// untrusted content (notes, extension section, backups section; Spec 0039,
/// section 5) and the actions the server allows.
pub struct SessionPromptContext {
    pub parts: crate::compaction::SystemContextParts,
    pub notes_present: bool,
    pub available_actions: Vec<ssh_manager_core::ai::ActionSchema>,
}

/// The single place that assembles the capability-dependent AI context, used
/// by connect and by every chat message so the two cannot drift apart
/// (issue #1847): base prompt, notes, the session extension section (Spec
/// 0038, section 2a), the capability section (issue #1667) and the action
/// schemas (issues #323, #1667).
pub async fn build_session_prompt_context(input: SessionPromptInput<'_>) -> SessionPromptContext {
    let (mut parts, notes_present) = build_session_system_context(
        input.language,
        input.server_name,
        input.server_id,
        input.tags,
        input.local_notes,
        input.profile_store,
        input.policy_store,
    )
    .await;
    let extension_present = crate::session_extension::append_extension_section(
        &mut parts,
        input.extension,
        input.extension_scope,
        input.redactor,
    )
    .await;
    // Appended to the base, which otherwise ends with the extension section
    // or the allow-rules section.
    parts
        .base
        .push_str(&crate::system_prompt::capabilities_section(
            parts.language,
            input.capabilities,
        ));
    // The stored paths are raw: an entry the session's redactor would change
    // is left out (as it is not recorded in that case), so the AI never sees
    // a path the chat result would have shown redacted.
    let visible_backups: Vec<persistence_sqlite::ChatFileBackup> = input
        .file_backups
        .iter()
        .filter(|e| {
            input.redactor.redact_text(&e.original_path) == e.original_path
                && input.redactor.redact_text(&e.backup_path) == e.backup_path
        })
        .cloned()
        .collect();
    parts.file_backups_section =
        crate::system_prompt::file_backups_section(parts.language, &visible_backups);
    // Spec 0039, section 5: the paths come from the AI's own file writes and
    // from the server, so a section with entries is untrusted content.
    let backups_present = !parts.file_backups_section.is_empty();
    let available_actions =
        crate::system_prompt::available_action_schemas(parts.language, input.capabilities);
    SessionPromptContext {
        parts,
        notes_present: notes_present || extension_present || backups_present,
        available_actions,
    }
}

/// Builds the session on a connected transport. On an error after the
/// transport was handed in, the transport is disconnected first.
#[expect(clippy::cognitive_complexity, reason = "split planned")]
#[expect(clippy::too_many_lines, reason = "over 150 lines; split planned")]
pub async fn build_session(
    state: &AppState,
    mut transport: Box<dyn SshTransport>,
    input: SessionBuildInput,
) -> Result<BuiltSession, CommandError> {
    let SessionBuildInput {
        server_id,
        session_id,
        server,
        resume,
        persist_chat_session,
        active_config,
        ai_provider,
        ai_provider_budget,
        scope_lookup,
        prompt_language,
        second_opinion,
        second_opinion_setup_failed,
        injection_check,
        red_risk_always_confirm,
        exec_latch,
    } = input;
    let is_local = crate::dto::is_local(server_id);

    // Issue #1666: what the server offers is decided at connect: command
    // execution by the probes, then SFTP (subsystem, else over exec), then
    // whether a shell can still be expected.
    //
    // Issue #1669: a profile marked "file transfer only" asks the server
    // nothing but the SFTP subsystem: no exec probe, no exec fallback and no
    // shell check.
    //
    // Issue #2337: every request below that runs something passes the
    // server's latch, so a save that comes while the connect runs stops the
    // rest of them. Opening the SFTP subsystem is not gated.
    let mut probing = Latched::new(transport.as_mut(), exec_latch.clone());
    let file_transfer_only = server.file_transfer_only || exec_latch.is_closed();
    let deadline = crate::check_deadline::CheckDeadline::start();
    let exec_probes = if file_transfer_only {
        capability_probes::ExecProbes::none()
    } else {
        capability_probes::run_exec_probes(&mut probing, is_local, deadline).await
    };
    // Which shell runs the commands (`shell` below). Without command
    // execution (none offered, or "file transfer only") nothing is asked:
    // the shell stays unknown, so commands keep needing confirmation.
    let command_shell = if exec_probes.exec {
        capability_probes::command_shell(&mut probing, deadline).await
    } else {
        CommandShell::Other
    };
    let sanitized_os = exec_probes.sanitized_os;
    let is_root = exec_probes.is_root;
    let exec = exec_probes.exec;
    let fallback = crate::sftp_open::Fallback::for_exec(exec);
    // Issue #1846: a definitive "no" is handed to the session, so the
    // per-message retry of the open does not ask again.
    let mut sftp_subsystem_refused = false;
    let connect_sftp = match crate::sftp_open::open_sftp(&mut probing, fallback, deadline).await {
        Ok(opened) => Some(opened),
        Err(err) => {
            tracing::info!(code = err.code(), "SFTP is not available on this server");
            sftp_subsystem_refused =
                matches!(err, ssh_manager_core::ssh::SshError::SftpUnavailable(_));
            None
        }
    };
    // A save while the probes ran: what they found about running commands no
    // longer counts.
    let file_transfer_only = file_transfer_only || exec_latch.is_closed();
    let exec = exec && !file_transfer_only;
    let command_shell = if file_transfer_only {
        CommandShell::Other
    } else {
        command_shell
    };
    if file_transfer_only && connect_sftp.is_none() {
        transport.disconnect().await.ok();
        return Err(CommandError::with_code(
            "SFTP is not available on this server, but the server is set to \"File transfer only\". \
             Turn off \"File transfer only\" in the server settings to use the terminal.",
            crate::error::FILE_TRANSFER_ONLY_SFTP_FAILED,
        ));
    }
    let shell = if exec {
        ShellCapability::Unknown
    } else if file_transfer_only {
        ShellCapability::Unavailable
    } else if connect_sftp.is_some()
        || !capability_probes::shell_possible(&mut probing, deadline).await
    {
        // Without command execution there is no shell either; only a server
        // that offers nothing else is asked once.
        ShellCapability::Unavailable
    } else {
        ShellCapability::Unknown
    };
    if shell == ShellCapability::Unavailable && connect_sftp.is_none() {
        transport.disconnect().await.ok();
        return Err(CommandError::with_code(
            "The server offers no shell, no command execution and no SFTP for this login.",
            crate::error::SERVER_NO_USABLE_CHANNEL,
        ));
    }
    let capabilities = SessionCapabilities {
        shell,
        exec,
        sftp: connect_sftp.is_some(),
        sftp_via_exec: matches!(connect_sftp, Some((_, true))),
        file_transfer_only,
    };

    // Spec 0018, Abschnitt 6: read once; a missing entry is `None`, no hard
    // error. Issue #36: the shared read path logs a keychain read failure.
    // Without the redactor knowing the sudo password it would reach the AI
    // context and the log when `sudo` passes the stdin line on to the
    // executed program (NOPASSWD, valid timestamp).
    let sudo = crate::server_redaction::read_sudo_password_checked_async(
        state.credential_store.clone(),
        server_id,
    )
    .await;
    let sudo_password = sudo.0.clone();

    // Spec 0038, section 2a: known secrets of a registered session extension
    // are masked in addition to the sudo password.
    let extension_scope = scope_lookup.scope.clone();
    let extension_secrets = crate::session_extension::known_secrets(
        state.session_extension.as_deref(),
        extension_scope.as_ref(),
    );
    let extension_incomplete = crate::session_extension::known_secrets_incomplete(
        state.session_extension.as_deref(),
        extension_scope.as_ref(),
    );
    let (redactor, redaction_incomplete) = crate::session_extension::redactor_for_connect(
        &sudo,
        &scope_lookup,
        &extension_secrets,
        extension_incomplete,
    );

    let SessionPromptContext {
        parts: system_context_parts,
        notes_present,
        available_actions,
    } = build_session_prompt_context(SessionPromptInput {
        language: prompt_language,
        server_name: &server.name,
        server_id: &server_id,
        tags: &server.tags,
        local_notes: &server.notes,
        capabilities,
        extension: state.session_extension.as_deref(),
        extension_scope: extension_scope.as_ref(),
        redactor: redactor.as_ref(),
        profile_store: state.profile_store.as_ref(),
        policy_store: &state.policy_store,
        file_backups: &[],
    })
    .await;
    let system_context = system_context_parts.assemble();
    let announced_notes = system_context_parts.note_sections.clone();

    // Spec 0064: the banner is its own fenced history message, built fresh on
    // every connect and put before the (resumed or fresh) history; it is not
    // persisted directly.
    let os_banner_message: Option<ChatMessage> =
        sanitized_os.as_deref().map(build_os_banner_message);

    // Spec 0057, §3.1: resolved once per connect.
    let model_context_window_tokens = crate::compaction::model_context_window_tokens(
        active_config.provider_type,
        &active_config.model,
    );

    let (risk_second_opinion_provider, risk_second_opinion_budget, second_opinion_source) =
        match second_opinion {
            Some((provider, budget, source)) => (Some(provider), Some(budget), Some(source)),
            None => (None, None, None),
        };

    let post_ingest_policy = server.post_ingest_policy;
    // Spec 0102: start directory of terminal and file browser.
    let start_directory = server.start_directory.clone();

    // Spec 0039, section 5.2 / issue #231: the check is `Some` only when the
    // server has it on AND a provider is available; "on without provider"
    // becomes a session notice.
    let (
        injection_check_provider,
        injection_check_budget,
        injection_check_inactive,
        injection_check_source,
    ) = if server.ai_injection_check_enabled {
        match injection_check {
            Some((provider, budget, source)) => (Some(provider), Some(budget), false, Some(source)),
            None => (None, None, true, None),
        }
    } else {
        (None, None, false, None)
    };
    // Issue #610: the side calls share one configured provider.
    let side_call_source = second_opinion_source.or(injection_check_source);
    let ai_usage_reporting = AiUsageReporting {
        observers: state.ai_usage_observers.clone(),
        runtime_session_id: session_id.to_string(),
        main: AiUsageSource {
            provider_config_id: active_config.id.0.to_string(),
            provider_type: active_config.provider_type,
            configured_model: active_config.model.clone(),
        },
        side_call: side_call_source,
    };

    // Issue #1505: the snapshot is only read when an observer listens.
    let activity_reporting = if state.activity.is_active() {
        let snapshot =
            crate::activity::server_snapshot(state.profile_store.as_ref(), &server).await;
        crate::activity::ActivityReporting::new(&state.activity, session_id.to_string(), snapshot)
    } else {
        None
    };

    // Spec 0034, Abschnitt 2: the local pseudo-server has no `servers` row, so
    // it gets no `chat_sessions` row (foreign key). The special case belongs
    // here (session construction), not in the filter/risk loop.
    //
    // `resume`: the stored history MUST be loadable (Spec 0034, section 5,
    // point 1); a load failure is a hard error, not a fallback to an empty
    // history. The SSH connection is already up, so both error branches
    // disconnect explicitly (Spec 0040, section 7).
    let (mut initial_history, chat_session_id, initial_summary) = if let Some(existing_id) = resume
    {
        let store = &state.chat_session_store;
        // Only an existing chat session can be resumed; an unknown id must
        // never become the chat session of a human tab.
        match store.session_exists(existing_id).await {
            Ok(true) => {}
            Ok(false) => {
                transport.disconnect().await.ok();
                return Err(CommandError::with_code(
                    format!("chat session {existing_id} does not exist"),
                    crate::error::CHAT_SESSION_NOT_FOUND,
                ));
            }
            Err(err) => {
                transport.disconnect().await.ok();
                return Err(err.into());
            }
        }
        let loaded = match store.load_session(existing_id).await {
            Ok(loaded) => loaded,
            Err(err) => {
                transport.disconnect().await.ok();
                return Err(err.into());
            }
        };
        if let Err(err) = store.mark_resumed(existing_id).await {
            transport.disconnect().await.ok();
            return Err(err.into());
        }
        // Spec 0057, §2.3: reload the rolling summary, best-effort: without
        // it the next compaction starts a fresh summary.
        let initial_summary = match store.load_summary(existing_id).await {
            Ok(Some((text, rounds_covered))) => Some(crate::compaction::RollingSummary {
                text,
                // Clamped to the loaded rounds: a stored `rounds_covered`
                // can exceed them (unpersisted MCP actions, Spec 0034 §10,
                // or a failed best-effort `append_message`).
                rounds_covered: (rounds_covered.max(0) as usize)
                    .min(crate::compaction::round_count(&loaded)),
            }),
            Ok(None) => None,
            Err(err) => {
                tracing::warn!(error = %err, "session summary could not be loaded on resume");
                None
            }
        };
        // Deliberately NO round truncation here: it
        // would cut every resumed session to the last rounds regardless of
        // the token budget, and `history_contains_untrusted_content` below
        // could miss earlier injected content. `compact_for_send` runs
        // before the first `send()` anyway.
        (loaded, Some(existing_id), initial_summary)
    } else if !should_create_chat_session(is_local, persist_chat_session) {
        (Vec::new(), None, None)
    } else {
        match state
            .chat_session_store
            .create_session(&server_id, Some(active_config.id.0))
            .await
        {
            Ok(id) => (Vec::new(), Some(id), None),
            Err(err) => {
                // Persistence is not a hard requirement for connecting: this
                // session's history just stays unpersisted.
                tracing::warn!(error = %err, "chat session creation failed");
                (Vec::new(), None, None)
            }
        }
    };
    // Spec 0064: in front of the history, not via `push_history_scoped`
    // (that would persist it again on every resume).
    if let Some(banner) = os_banner_message {
        initial_history.insert(0, banner);
    }

    // Spec 0039, section 5: notes in the prompt, or a resumed history with
    // fenced content, start the session with the untrusted-content flag.
    let starts_with_untrusted_content =
        notes_present || history_contains_untrusted_content(&initial_history);
    // Persisted history never holds MCP-originated messages (Spec 0034 §10),
    // so the flags are `false` throughout (addendum to Spec 0057 §2.1).
    let initial_mcp_origin_flags = vec![false; initial_history.len()];

    // Issue #2047 (Spec 0064, Part 8): the system text of this session holds
    // the current notes, which stored note entries must not override.
    let outdated_note_prefix = if resume.is_some() {
        initial_history.len()
    } else {
        0
    };

    let loss_watch = transport.connection_loss_watch();
    let pending_request_reporting = crate::pending_request_notifier::PendingRequestReporting::new(
        state.pending_request_notifier(),
        server.name.clone(),
    );
    let session = Session::new(SessionParts {
        transport: crate::session::SessionTransport::latched(transport, exec_latch),
        server_id,
        tags: server.tags,
        redactor: crate::session::SwappableRedactor::new(redactor),
        ai: AiConfig {
            provider: ai_provider,
            provider_confirmations: Default::default(),
            provider_budget: ai_provider_budget,
            context: tokio::sync::Mutex::new(SessionContext {
                system_context,
                history: initial_history,
                available_actions,
                max_tokens_hint: None,
            }),
            label: active_config.display_name,
            model: active_config.model,
            system_context_parts: tokio::sync::Mutex::new(system_context_parts),
            model_context_window_tokens,
            summary: tokio::sync::Mutex::new(initial_summary),
            context_usage: Default::default(),
            announced_notes: tokio::sync::Mutex::new(announced_notes),
            note_snapshot_open: true.into(),
            outdated_note_prefix: outdated_note_prefix.into(),
            commands_since_note_update: Default::default(),
            request_paced_at: tokio::sync::Mutex::new(None),
        },
        safety: SafetyState {
            filter_engine: Box::new(FilterEngine::new(state.policy_store.clone())),
            mcp_origin_flags: std::sync::Mutex::new(initial_mcp_origin_flags),
            sudo_password: crate::session::SwappableSudoPassword::new(sudo_password),
            mcp_confirmation_claim: std::sync::atomic::AtomicBool::new(false),
            risk_second_opinion_provider,
            risk_second_opinion_budget,
            red_risk_always_confirm,
            shell: crate::session::CommandShellCell::new(command_shell),
            outgoing_transform: state.outgoing_transform.clone(),
            untrusted_content_ingested: std::sync::atomic::AtomicBool::new(
                starts_with_untrusted_content,
            ),
            post_ingest_policy,
            injection_check_provider,
            injection_check_budget,
            injection_suspected: std::sync::atomic::AtomicBool::new(false),
            injection_suspected_reason: std::sync::Mutex::new(None),
            injection_check_unavailable: std::sync::atomic::AtomicBool::new(false),
            second_opinion_setup_notice_pending: std::sync::atomic::AtomicBool::new(
                second_opinion_setup_failed,
            ),
            injection_check_inactive_notice_pending: std::sync::atomic::AtomicBool::new(
                injection_check_inactive,
            ),
            redaction_incomplete_notice_pending: std::sync::atomic::AtomicBool::new(
                redaction_incomplete,
            ),
            redaction_incomplete: std::sync::atomic::AtomicBool::new(redaction_incomplete),
        },
        persistence: ChatPersistence {
            chat_content: state.chat_content.clone(),
            title_attempts: state.title_attempts.clone(),
            chat_session_store: chat_session_id.map(|_| state.chat_session_store.clone()),
            chat_session_id: tokio::sync::Mutex::new(chat_session_id),
        },
        conn: TransportState {
            terminal: std::sync::Mutex::new(None),
            status: std::sync::Mutex::new(crate::events::ConnectionStatus::Connected),
            pending_action: std::sync::Mutex::new(None),
            open_actions: std::sync::Mutex::new(Default::default()),
            auto_continue_stop: std::sync::atomic::AtomicBool::new(false),
            auto_continue_stop_notify: tokio::sync::Notify::new(),
            user_decided_in_turn: std::sync::atomic::AtomicBool::new(false),
            chat_turn: std::sync::Mutex::new(crate::session::ChatTurnState::default()),
            running_command_cancellations: state.running_command_cancellations.clone(),
            auto_reconnect: Default::default(),
        },
    })
    .with_start_directory(start_directory)
    .with_is_root(is_root)
    .with_capabilities(capabilities)
    .with_sftp_subsystem_refused(sftp_subsystem_refused)
    .with_usage_reporting(Some(ai_usage_reporting))
    .with_activity_reporting(activity_reporting)
    .with_pending_request_reporting(Some(pending_request_reporting));
    if let Some((sftp, _)) = connect_sftp {
        session.install_connect_sftp(sftp).await;
    }
    // Byte-wise copy: stays masked if a later lookup fails (issue #843).
    session.redactor.add_secret_values(&extension_secrets);
    Ok(BuiltSession {
        session,
        chat_session_id,
        loss_watch,
    })
}

/// Reconnect (Spec 0105): the sudo password is read again so the redactor
/// knows the current value. Returns the new redactor, whether it is "redaction incomplete" and the sudo
/// password; the flag is raised when the redactor is swapped in.
pub async fn redaction_for_reconnect(
    state: &AppState,
    session: &Session,
    server_id: ServerId,
    scope_lookup: &ScopeLookup,
) -> (
    Box<dyn ssh_manager_core::ai::OutputRedactor>,
    bool,
    Option<secrecy::SecretString>,
) {
    let sudo = crate::server_redaction::read_sudo_password_checked_async(
        state.credential_store.clone(),
        server_id,
    )
    .await;
    let extension_secrets = crate::session_extension::known_secrets(
        state.session_extension.as_deref(),
        scope_lookup.scope.as_ref(),
    );
    let extension_incomplete = crate::session_extension::known_secrets_incomplete(
        state.session_extension.as_deref(),
        scope_lookup.scope.as_ref(),
    );
    let (redactor, incomplete) = crate::session_extension::redactor_for_reconnect(
        session,
        &sudo,
        scope_lookup,
        &extension_secrets,
        extension_incomplete,
    );
    (redactor, incomplete, sudo.0)
}

#[cfg(test)]
mod tests;
