//! Extension point for per-server session data (Spec 0038, section 2a).
//!
//! An edition can register any number of [`SessionExtension`]s (combined by
//! [`CompositeSessionExtension`]). It contributes
//! (1) a text section for the AI session context of a server, (2) literal
//! secret values the per-server redactor must mask, (3) a veto over a
//! connect and (4) gets told when a server or group was deleted. The core only calls the trait; it does not
//! know what the extension stores. Without an extension nothing changes:
//! no section in the prompt, the redactor holds the built-in patterns and
//! the sudo password only.
//!
//! Security: the extension text is untrusted for the prompt in the same
//! sense as notes. It is redacted first and fenced afterwards (Spec 0039,
//! ADR 0034 order). Known secrets only ever extend the redactor.

pub(crate) use crate::session::REDACTOR_APPLY_LOCK;
use secrecy::{ExposeSecret, SecretString};

use ssh_manager_core::ai::{fence_untrusted, DefaultOutputRedactor, OutputRedactor, UntrustedKind};
use ssh_manager_core::profiles::{GroupId, ProfileStore, Server};
use ssh_manager_core::shared::ServerId;

use crate::compaction::SystemContextParts;
use crate::state::AppState;

pub use ssh_manager_core::outgoing::ServerScope;

/// Stable error code of a refused connection (`CommandError::code`).
pub const CONNECT_REFUSED_CODE: &str = "CONNECT_REFUSED";

/// A [`SessionExtension::check_connect`] refusal. The message is shown to the
/// user as is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectRefusal {
    /// Shown to the user as is.
    pub message: String,
}

impl ConnectRefusal {
    /// A refusal with the user-facing `message`.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl std::fmt::Display for ConnectRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<ConnectRefusal> for ssh_manager_core::ipc_error::CommandError {
    fn from(r: ConnectRefusal) -> Self {
        Self::with_code(r.message, CONNECT_REFUSED_CODE)
    }
}

/// Runs the connect check of `extension` for a resolved scope lookup. Fails
/// closed: a scope that is missing or incomplete (the profile store failed)
/// is a refusal, never an approval. Without an extension the connect is
/// allowed unchanged.
pub async fn check_connect_allowed(
    extension: Option<&dyn SessionExtension>,
    lookup: &ScopeLookup,
) -> Result<(), ConnectRefusal> {
    let Some(extension) = extension else {
        return Ok(());
    };
    match (&lookup.scope, lookup.incomplete) {
        (Some(scope), false) => extension.check_connect(scope).await,
        _ => Err(ConnectRefusal::new(
            "The connection was refused because the server's settings could not be checked.",
        )),
    }
}

/// Registered through `Wiring`. All methods have no-op defaults so an
/// extension only implements what it needs.
#[async_trait::async_trait]
pub trait SessionExtension: Send + Sync {
    /// Text appended to the session system context of this server. The core
    /// redacts it and places it in its own fenced section after the core
    /// paragraphs; it is asked again on every turn. `language` is the prompt
    /// language of the session (the one the section heading uses). Async, so
    /// the extension can await reads from its own data store.
    async fn context_section(
        &self,
        _scope: &ServerScope,
        _language: crate::system_prompt::PromptLanguage,
    ) -> Option<String> {
        None
    }

    /// Literal values the redactor of this server must mask in addition to
    /// the sudo password. Matched literally, never as a regex.
    fn known_secrets(&self, _scope: &ServerScope) -> Vec<SecretString> {
        Vec::new()
    }

    /// `true` when the secrets returned by [`Self::known_secrets`] for this
    /// scope could not be fully determined (e.g. the extension's data could
    /// not be read). The core then treats the redaction of the session as
    /// incomplete, like a failed scope or sudo lookup. The signal can only
    /// raise the flag: it never removes a secret and never changes what is
    /// masked. The default is `false`.
    fn known_secrets_incomplete(&self, _scope: &ServerScope) -> bool {
        false
    }

    /// Asked once per connection attempt, after the server is loaded and
    /// before any transport, host-key prompt or credential read. `Err`
    /// refuses the connect with the refusal's user-facing message. It can
    /// only restrict; it runs outside the filter engine and cannot change a
    /// filter, risk or confirmation result. The default allows.
    async fn check_connect(&self, _scope: &ServerScope) -> Result<(), ConnectRefusal> {
        Ok(())
    }

    /// Called after the core deleted the server.
    fn server_removed(&self, _server_id: ServerId) {}

    /// Called after the core deleted the group (also for every group removed
    /// by a cascade).
    fn group_removed(&self, _group_id: GroupId) {}
}

/// Combines several extensions into one (Spec 0038, section 2a). Sections
/// are asked sequentially in registration order and joined by a blank line;
/// secrets are united; removal callbacks reach every extension. The result
/// still goes through the single redact-then-fence path.
pub struct CompositeSessionExtension {
    extensions: Vec<std::sync::Arc<dyn SessionExtension>>,
}

impl CompositeSessionExtension {
    /// Combines `extensions`, asked in this order.
    pub fn new(extensions: Vec<std::sync::Arc<dyn SessionExtension>>) -> Self {
        Self { extensions }
    }
}

#[async_trait::async_trait]
impl SessionExtension for CompositeSessionExtension {
    async fn context_section(
        &self,
        scope: &ServerScope,
        language: crate::system_prompt::PromptLanguage,
    ) -> Option<String> {
        let mut sections = Vec::new();
        for ext in &self.extensions {
            if let Some(text) = ext.context_section(scope, language).await {
                if !text.trim().is_empty() {
                    sections.push(text);
                }
            }
        }
        (!sections.is_empty()).then(|| sections.join("\n\n"))
    }

    fn known_secrets(&self, scope: &ServerScope) -> Vec<SecretString> {
        let mut out: Vec<SecretString> = Vec::new();
        for secret in self.extensions.iter().flat_map(|e| e.known_secrets(scope)) {
            if !out
                .iter()
                .any(|s| s.expose_secret() == secret.expose_secret())
            {
                out.push(secret);
            }
        }
        out
    }

    fn known_secrets_incomplete(&self, scope: &ServerScope) -> bool {
        self.extensions
            .iter()
            .any(|e| e.known_secrets_incomplete(scope))
    }

    async fn check_connect(&self, scope: &ServerScope) -> Result<(), ConnectRefusal> {
        for ext in &self.extensions {
            ext.check_connect(scope).await?;
        }
        Ok(())
    }

    fn server_removed(&self, server_id: ServerId) {
        for ext in &self.extensions {
            ext.server_removed(server_id);
        }
    }

    fn group_removed(&self, group_id: GroupId) {
        for ext in &self.extensions {
            ext.group_removed(group_id);
        }
    }
}

/// Scope of a stored server. A broken group chain is logged and leaves the
/// chain empty (the scope is context for the extension, not a security
/// decision).
pub async fn server_scope(store: &dyn ProfileStore, server: &Server) -> ServerScope {
    server_scope_lookup(store, server).await.0
}

/// [`server_scope`] plus whether the scope is incomplete (the group chain
/// could not be read, so group-level secrets are unknown; issue #843).
pub async fn server_scope_lookup(store: &dyn ProfileStore, server: &Server) -> (ServerScope, bool) {
    let mut incomplete = false;
    let group_chain = match server.group_id {
        None => Vec::new(),
        Some(group_id) => match store.group_chain(&group_id).await {
            Ok(chain) => chain.into_iter().map(|g| g.id).collect(),
            Err(err) => {
                incomplete = true;
                tracing::warn!(
                    server_id = %server.id.0,
                    error = %err,
                    "group_chain failed — the extension scope has no groups"
                );
                Vec::new()
            }
        },
    };
    (
        ServerScope {
            server_id: server.id,
            group_chain,
            tags: server.tags.clone(),
        },
        incomplete,
    )
}

/// Result of [`scope_lookup`].
#[derive(Debug, Clone)]
pub struct ScopeLookup {
    /// `None` only when the server is not stored (and not local).
    pub scope: Option<ServerScope>,
    /// The profile store failed or the tags of the local pseudo-server could
    /// not be read: the scope may lack groups or tags, so
    /// secrets may be unknown to the redactor (issue #843).
    pub incomplete: bool,
}

/// Scope of a server by id. `local_tags` is `Some` for the local
/// pseudo-server (it has no stored row).
pub async fn scope_for_id(
    store: &dyn ProfileStore,
    server_id: ServerId,
    local_tags: Option<Vec<String>>,
) -> Option<ServerScope> {
    scope_lookup(store, server_id, local_tags).await.scope
}

/// [`scope_for_id`] that tells "server not stored" (`ServerNotFound`: no
/// scope, complete) from a store failure (scope with at least the server id,
/// flagged incomplete, so server-level secrets stay masked; issue #843).
/// [`LocalTags`] tells the local pseudo-server (no stored row) from a stored
/// server; unreadable local tags give the same incomplete lookup as a store
/// failure.
pub async fn scope_lookup(
    store: &dyn ProfileStore,
    server_id: ServerId,
    local_tags: impl Into<LocalTags>,
) -> ScopeLookup {
    match local_tags.into() {
        LocalTags::Tags(tags) => {
            return ScopeLookup {
                scope: Some(ServerScope {
                    server_id,
                    group_chain: Vec::new(),
                    tags,
                }),
                incomplete: false,
            }
        }
        LocalTags::Unreadable => return incomplete_lookup(server_id, "local_tags_unreadable"),
        LocalTags::NotLocal => {}
    }
    match store.get_server(&server_id).await {
        Ok(server) => {
            let (scope, incomplete) = server_scope_lookup(store, &server).await;
            ScopeLookup {
                scope: Some(scope),
                incomplete,
            }
        }
        Err(ssh_manager_core::profiles::ProfileError::ServerNotFound(_)) => ScopeLookup {
            scope: None,
            incomplete: false,
        },
        Err(_) => incomplete_lookup(server_id, "store_error"),
    }
}

/// The local pseudo-server's tags for [`scope_lookup`]: the local server has
/// no stored row, so its tags come from the caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalTags {
    /// A stored server: the scope comes from the profile store.
    NotLocal,
    /// The local pseudo-server with its tags.
    Tags(Vec<String>),
    /// The local pseudo-server, but its tags cannot be read.
    Unreadable,
}

impl From<Option<Vec<String>>> for LocalTags {
    fn from(tags: Option<Vec<String>>) -> Self {
        tags.map_or(Self::NotLocal, Self::Tags)
    }
}

/// A lookup with only the server id, flagged incomplete (issue #843): the
/// scope may lack groups or tags, so server-level secrets stay masked. Logs
/// the kind of failure only, never the message (ADR 0086).
fn incomplete_lookup(server_id: ServerId, error_kind: &str) -> ScopeLookup {
    tracing::warn!(
        server_id = %server_id.0,
        error_kind,
        "scope lookup failed — the extension scope has only the server id"
    );
    ScopeLookup {
        scope: Some(ServerScope {
            server_id,
            group_chain: Vec::new(),
            tags: Vec::new(),
        }),
        incomplete: true,
    }
}

/// Builds the redactor: built-in patterns, the sudo password, and the
/// extension secrets, each as an escaped literal. Empty values are skipped
/// (an empty literal would match everywhere).
pub fn redactor_with_secrets(
    sudo_password: Option<&SecretString>,
    extra_secrets: &[SecretString],
) -> Box<dyn OutputRedactor> {
    redactor_with_secrets_checked(sudo_password, extra_secrets).0
}

/// [`redactor_with_secrets`] plus whether every literal was compiled
/// (`false` = "redaction incomplete", issue #843). A literal the default
/// regex size limit rejects (in practice only a value of about a megabyte)
/// is not retried with a larger limit: matching such a regex is far too slow
/// to run on every redaction (measured: minutes for 1 MB). The count and
/// byte length (never the value) are logged; the session's literal secret
/// set (`SwappableRedactor::add_secret_values`) still masks the value
/// byte-wise.
pub fn redactor_with_secrets_checked(
    sudo_password: Option<&SecretString>,
    extra_secrets: &[SecretString],
) -> (Box<dyn OutputRedactor>, bool) {
    let mut failed = 0usize;
    let mut failed_bytes = 0usize;
    let patterns: Vec<regex::Regex> = sudo_password
        .into_iter()
        .chain(extra_secrets.iter())
        .map(|s| s.expose_secret())
        .filter(|s| !s.is_empty())
        .filter_map(|s| match regex::Regex::new(&regex::escape(s)) {
            Ok(re) => Some(re),
            Err(_) => {
                failed += 1;
                failed_bytes += s.len();
                None
            }
        })
        .collect();
    if failed > 0 {
        tracing::warn!(
            literals = failed,
            bytes = failed_bytes,
            "secret literals could not be compiled for the redactor"
        );
    }
    let redactor: Box<dyn OutputRedactor> = if patterns.is_empty() {
        Box::new(DefaultOutputRedactor::new())
    } else {
        Box::new(DefaultOutputRedactor::with_extra_patterns(patterns))
    };
    (redactor, failed == 0)
}

/// Whether the extension reports its known secrets for `scope` as
/// incomplete; `false` without an extension or a scope.
pub fn known_secrets_incomplete(
    extension: Option<&dyn SessionExtension>,
    scope: Option<&ServerScope>,
) -> bool {
    match (extension, scope) {
        (Some(ext), Some(scope)) => ext.known_secrets_incomplete(scope),
        _ => false,
    }
}

/// Known secrets of the extension for `scope`; empty without an extension.
pub fn known_secrets(
    extension: Option<&dyn SessionExtension>,
    scope: Option<&ServerScope>,
) -> Vec<SecretString> {
    match (extension, scope) {
        (Some(ext), Some(scope)) => ext.known_secrets(scope),
        _ => Vec::new(),
    }
}

/// Heading above the extension section.
pub fn extension_heading(language: crate::system_prompt::PromptLanguage) -> &'static str {
    match language {
        crate::system_prompt::PromptLanguage::De => "\n\n## Erweiterungs-Kontext\n",
        crate::system_prompt::PromptLanguage::En
        | crate::system_prompt::PromptLanguage::Other(_) => "\n\n## Extension context\n",
    }
}

/// Appends the fenced extension section to `parts.base` (redact, then
/// fence). Returns whether a section was added — the caller treats that like
/// notes: untrusted content has entered the context (Spec 0039, section 5).
/// Without an extension, or with an empty section, `parts` stays untouched.
pub async fn append_extension_section(
    parts: &mut SystemContextParts,
    extension: Option<&dyn SessionExtension>,
    scope: Option<&ServerScope>,
    redactor: &dyn OutputRedactor,
) -> bool {
    let (Some(ext), Some(scope)) = (extension, scope) else {
        return false;
    };
    let Some(text) = ext.context_section(scope, parts.language).await else {
        return false;
    };
    if text.trim().is_empty() {
        return false;
    }
    let redacted = redactor.redact_text(&text);
    parts.base.push_str(extension_heading(parts.language));
    parts.base.push_str(&fence_untrusted(
        UntrustedKind::ServerNote,
        "Extension",
        &redacted,
    ));
    true
}

/// Rebuilds the redactor of every open session on `server_id` — for an
/// extension whose secret values changed. The swap goes through
/// `SwappableRedactor`, so history already in the session is re-redacted on
/// the next send.
pub async fn rebuild_server_redactors(state: &AppState, server_id: ServerId) {
    rebuild_redactors_for_sessions(
        &state.sessions,
        state.profile_store.as_ref(),
        state.credential_store.clone(),
        state.session_extension.as_deref(),
        server_id,
    )
    .await;
}

/// [`rebuild_server_redactors`] on its parts, so tests need no `AppState`.
pub async fn rebuild_redactors_for_sessions(
    sessions_manager: &crate::session::SessionManager,
    profile_store: &dyn ProfileStore,
    credential_store: std::sync::Arc<dyn ssh_manager_core::profiles::CredentialStore + Send + Sync>,
    extension: Option<&dyn SessionExtension>,
    server_id: ServerId,
) {
    // Issue #2334: taken before any read below, checked when applying.
    let ticket = sessions_manager.begin_rebuild();
    let sessions: Vec<_> = sessions_manager
        .snapshot()
        .into_iter()
        .filter(|e| e.server_id == server_id)
        .filter_map(|e| sessions_manager.get(e.session_id))
        .collect();
    if sessions.is_empty() {
        return;
    }
    let (sudo, sudo_complete) =
        crate::server_redaction::read_sudo_password_checked_async(credential_store, server_id)
            .await;
    let (group_chain, scope_complete) = rebuild_group_chain(profile_store, server_id).await;
    let lookup_complete = sudo_complete && scope_complete;
    for session in sessions {
        let scope = ServerScope {
            server_id,
            group_chain: group_chain.clone(),
            tags: session.tags.clone(),
        };
        let secrets = known_secrets(extension, Some(&scope));
        // An extension that could not determine its secrets only adds to
        // the "incomplete" state (extend-only swap, flag raised).
        let lookup_complete = lookup_complete && !known_secrets_incomplete(extension, Some(&scope));
        // A failed sudo read must not drop a password that is masked now.
        let (sudo_now, kept_own) = sudo_after_read(&session, sudo.clone(), sudo_complete);
        let mut secrets = secrets;
        secrets.extend(kept_own);
        let (redactor, compiled) = redactor_with_secrets_checked(sudo_now.as_ref(), &secrets);
        apply_rebuilt_redactor(
            &session,
            ticket,
            RebuiltRedactor {
                redactor,
                secrets: &secrets,
                sudo: sudo_now.as_ref(),
                lookup_complete,
                incomplete: !(lookup_complete && compiled),
            },
            || {},
        );
    }
}

/// The sudo password a rebuilt pattern is built from, and the session's own
/// stored password to keep as a literal. A complete read is used as is. After
/// a failed read the pattern keeps the password the installed pattern was
/// built from (which may differ from the one stored at connect), falling back
/// to the session's own; the session's own password stays masked as a literal
/// in any case.
fn sudo_after_read(
    session: &crate::session::Session,
    read: Option<SecretString>,
    complete: bool,
) -> (Option<SecretString>, Option<SecretString>) {
    if complete {
        return (read, None);
    }
    let own = session.safety.sudo_password.get().map(|p| (*p).clone());
    let pattern = read
        .or_else(|| session.redactor.pattern_sudo())
        .or_else(|| own.clone());
    (pattern, own)
}

/// Group chain of a stored server for the extension scope of a rebuild, and
/// whether the lookup was complete. A server that is not stored (e.g. the
/// local pseudo-server) has no groups and is complete; any other store error
/// gives no groups and an incomplete lookup.
async fn rebuild_group_chain(
    profile_store: &dyn ProfileStore,
    server_id: ServerId,
) -> (Vec<GroupId>, bool) {
    match profile_store.get_server(&server_id).await {
        Ok(server) => {
            let (scope, incomplete) = server_scope_lookup(profile_store, &server).await;
            (scope.group_chain, !incomplete)
        }
        Err(ssh_manager_core::profiles::ProfileError::ServerNotFound(_)) => (Vec::new(), true),
        Err(_) => {
            // Error kind only, never the message (ADR 0086).
            tracing::warn!(
                server_id = %server_id.0,
                error_kind = "store_error",
                "get_server failed during the redactor rebuild — keeping the known secrets"
            );
            (Vec::new(), false)
        }
    }
}

/// What one rebuild read and built for one session.
pub(crate) struct RebuiltRedactor<'a> {
    /// Pattern redactor built from `sudo` and `secrets`.
    pub(crate) redactor: Box<dyn OutputRedactor>,
    /// The extension's literal secrets the rebuild read.
    pub(crate) secrets: &'a [SecretString],
    /// The sudo password the pattern was built from.
    pub(crate) sudo: Option<&'a SecretString>,
    /// The scope was fully known, so `secrets` replace the literal set.
    pub(crate) lookup_complete: bool,
    /// The stored "redaction incomplete" flag.
    pub(crate) incomplete: bool,
}

/// Swaps in a rebuilt redactor and stores the matching "redaction incomplete"
/// flag as one step with respect to other rebuilds. `ticket` was taken before
/// the secret read. A rebuild older than one already applied for the server
/// (issue #2334) is stale: it installs none of `rebuilt` as is and leaves the
/// flag alone, but its secrets still extend the session's masking: the
/// redactor is rebuilt from the sudo password the installed pattern was built
/// from plus the union of the current literal set, the stale rebuild's
/// `secrets` and its own `sudo` read (see [`extend_redactor_under_lock`]), so
/// it never masks less than it did before the ordering existed; `false` is
/// returned. An applied rebuild installs its pattern together with the `sudo`
/// it was built from. `between` runs after the swap, before the store (a test
/// hook).
pub(crate) fn apply_rebuilt_redactor(
    session: &crate::session::Session,
    ticket: crate::session::RebuildTicket<'_>,
    rebuilt: RebuiltRedactor<'_>,
    between: impl FnOnce(),
) -> bool {
    let RebuiltRedactor {
        redactor,
        secrets,
        sudo,
        lookup_complete,
        incomplete,
    } = rebuilt;
    let guard = ssh_manager_core::sync::lock_tolerating_poison(&REDACTOR_APPLY_LOCK);
    if !ticket.claim(&guard, session.server_id) {
        // The stale read's sudo password joins the literals: it may be newer
        // than the one the installed pattern was built from.
        let mut extend: Vec<SecretString> = secrets.to_vec();
        extend.extend(sudo.cloned());
        extend_redactor_under_lock(session, &guard, &extend);
        return false;
    }
    if lookup_complete {
        // Replaces (does not extend) the literal secret set: the only way a
        // withdrawn value stops being masked.
        session.swap_redactor_with_literals(redactor, sudo.cloned(), secrets);
    } else {
        // The scope is not fully known: extend, never shrink (issue #843).
        session.swap_redactor(redactor, sudo.cloned());
        session.redactor.add_secret_values(secrets);
    }
    between();
    // Issue #1533: the flag on activity events mirrors this rebuild.
    session
        .safety
        .redaction_incomplete
        .store(incomplete, std::sync::atomic::Ordering::SeqCst);
    if incomplete {
        session.raise_redaction_incomplete();
    }
    true
}

/// Swaps in a redactor built from the sudo password the installed pattern was
/// built from plus the union of the session's current literal set and
/// `secrets`, and keeps that union as the literal set. Never shrinks what is
/// masked and leaves the "redaction incomplete" flag alone. Returns whether
/// every literal compiled. Needs the apply lock (`_guard`) so no rebuild swaps
/// in between the read and the swap.
fn extend_redactor_under_lock(
    session: &crate::session::Session,
    _guard: &std::sync::MutexGuard<'_, ()>,
    secrets: &[SecretString],
) -> bool {
    let sudo = session.redactor.pattern_sudo();
    let mut union = session.redactor.literal_secret_values();
    union.extend(secrets.iter().cloned());
    let (redactor, compiled) = redactor_with_secrets_checked(sudo.as_ref(), &union);
    session.swap_redactor_with_literals(redactor, sudo, &union);
    compiled
}

/// Extends the redactor of a session that was just registered with the
/// secrets the extension knows now (issue #2334). A connect reads them in
/// `build_session`, but the session joins the session map only afterwards; a
/// rebuild requested in between does not reach it. Call right after the
/// insert. It masks like a rebuild: the scope is built as a rebuild builds it,
/// and under the apply lock the redactor is rebuilt from the sudo password the
/// installed pattern was built from plus the union of the current literal set
/// and the re-read secrets. The literal set never shrinks. "Redaction
/// incomplete" is raised when the lookup was incomplete or a literal does not
/// compile.
pub async fn extend_registered_session_redactor(
    session: &crate::session::Session,
    profile_store: &dyn ProfileStore,
    extension: Option<&dyn SessionExtension>,
) {
    if extension.is_none() {
        return;
    }
    let (group_chain, scope_complete) = rebuild_group_chain(profile_store, session.server_id).await;
    let scope = ServerScope {
        server_id: session.server_id,
        group_chain,
        tags: session.tags.clone(),
    };
    let reread = known_secrets(extension, Some(&scope));
    let incomplete = !scope_complete || known_secrets_incomplete(extension, Some(&scope));
    let guard = ssh_manager_core::sync::lock_tolerating_poison(&REDACTOR_APPLY_LOCK);
    let compiled = extend_redactor_under_lock(session, &guard, &reread);
    if incomplete || !compiled {
        session.raise_redaction_incomplete();
    }
    drop(guard);
}

/// Redactor for a new session plus whether it is "redaction incomplete"
/// (issue #843): the sudo read, the scope lookup or a literal failed.
pub fn redactor_for_connect(
    sudo: &(Option<SecretString>, bool),
    lookup: &ScopeLookup,
    extension_secrets: &[SecretString],
    extension_incomplete: bool,
) -> (Box<dyn OutputRedactor>, bool) {
    let (redactor, compiled) = redactor_with_secrets_checked(sudo.0.as_ref(), extension_secrets);
    (
        redactor,
        !(sudo.1 && !lookup.incomplete && compiled) || extension_incomplete,
    )
}

/// Redactor for a request without a session (note summary, issue #1057): the
/// same sudo read and scope lookup as a connect, plus whether it is "redaction
/// incomplete". On a failure the redactor keeps every secret that is known.
pub async fn redactor_for_sessionless_request(
    profile_store: &dyn ProfileStore,
    sudo: (Option<SecretString>, bool),
    extension: Option<&dyn SessionExtension>,
    server_id: ServerId,
    local_tags: Option<Vec<String>>,
) -> (Box<dyn OutputRedactor>, bool) {
    let lookup = scope_lookup(profile_store, server_id, local_tags).await;
    let secrets = known_secrets(extension, lookup.scope.as_ref());
    let ext_incomplete = known_secrets_incomplete(extension, lookup.scope.as_ref());
    redactor_for_connect(&sudo, &lookup, &secrets, ext_incomplete)
}

/// Tells the user once, in the note-shrink toast, that masking may be
/// incomplete (issue #1057). No-op when the lookup was complete.
pub fn notify_note_request_redaction_incomplete(
    emitter: &dyn crate::events::EventEmitter,
    server_id: ServerId,
    incomplete: bool,
) {
    if incomplete {
        crate::events::emit_note_shrink_failed(
            emitter,
            server_id,
            "Some secret values for this server could not be loaded; they may not be masked \
             in what is sent to the AI."
                .to_string(),
        );
    }
}

/// Redactor for a reconnected session (issue #843). A failed sudo read keeps
/// the password the installed pattern was built from in the patterns (the
/// session's own one if there is none), and the session's own stays masked; if anything could not be
/// determined (sudo read, scope lookup, literal compile), the secrets known
/// now are added to the session's kept literal set and the session is flagged
/// "redaction incomplete".
///
/// Returns the redactor, the sudo password its patterns were built from (the
/// installed pattern's one after a failed read) and whether the lookup was
/// incomplete. The flag is raised by [`apply_reconnect_redactor`] at swap
/// time, under `REDACTOR_APPLY_LOCK` (issue #1543).
pub fn redactor_for_reconnect(
    session: &crate::session::Session,
    sudo: &(Option<SecretString>, bool),
    lookup: &ScopeLookup,
    extension_secrets: &[SecretString],
    extension_incomplete: bool,
) -> (Box<dyn OutputRedactor>, Option<SecretString>, bool) {
    let (sudo_password, sudo_complete) = sudo;
    let (sudo_for_redactor, kept_own) =
        sudo_after_read(session, sudo_password.clone(), *sudo_complete);
    let mut secrets = extension_secrets.to_vec();
    secrets.extend(kept_own);
    let (redactor, compiled) = redactor_with_secrets_checked(sudo_for_redactor.as_ref(), &secrets);
    let incomplete = !(*sudo_complete && !lookup.incomplete && compiled) || extension_incomplete;
    if incomplete {
        session.redactor.add_secret_values(&secrets);
    }
    (redactor, sudo_for_redactor, incomplete)
}

/// Test double recording the removal callbacks.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct RecordingExtension {
    pub(crate) servers: std::sync::Mutex<Vec<ServerId>>,
    pub(crate) groups: std::sync::Mutex<Vec<GroupId>>,
}

#[cfg(test)]
impl SessionExtension for RecordingExtension {
    fn server_removed(&self, server_id: ServerId) {
        ssh_manager_core::sync::lock_tolerating_poison(&self.servers).push(server_id);
    }
    fn group_removed(&self, group_id: GroupId) {
        ssh_manager_core::sync::lock_tolerating_poison(&self.groups).push(group_id);
    }
}

#[cfg(test)]
mod tests_connect;

#[cfg(test)]
mod tests_apply;

#[cfg(test)]
mod tests_sessionless;

#[cfg(test)]
mod tests_incomplete;

#[cfg(test)]
mod tests {
    use super::*;

    use crate::system_prompt::PromptLanguage;
    use ssh_manager_core::ai::REDACTED_PLACEHOLDER;

    const SECRET: &str = "a.b*c(d)[e]+?^$|{1}\\x-secret";

    /// Returns a section and a secret for exactly one server.
    struct TestExtension {
        server: ServerId,
        section: Option<String>,
        secrets: Vec<String>,
    }

    #[async_trait::async_trait]
    impl SessionExtension for TestExtension {
        async fn context_section(
            &self,
            scope: &ServerScope,
            _language: PromptLanguage,
        ) -> Option<String> {
            (scope.server_id == self.server)
                .then(|| self.section.clone())
                .flatten()
        }
        fn known_secrets(&self, scope: &ServerScope) -> Vec<SecretString> {
            if scope.server_id != self.server {
                return Vec::new();
            }
            self.secrets
                .iter()
                .map(|s| SecretString::from(s.clone()))
                .collect()
        }
    }

    fn scope(server_id: ServerId) -> ServerScope {
        ServerScope {
            server_id,
            group_chain: Vec::new(),
            tags: Vec::new(),
        }
    }

    fn parts(language: PromptLanguage) -> SystemContextParts {
        SystemContextParts {
            file_backups_section: String::new(),
            base: "BASE".to_string(),
            note_sections: Vec::new(),
            language,
        }
    }

    #[tokio::test]
    async fn test_section_is_fenced_after_core_text_in_both_languages() {
        let id = ServerId::new();
        let ext = TestExtension {
            server: id,
            section: Some("deploys to /srv/app".to_string()),
            secrets: Vec::new(),
        };
        for (language, heading) in [
            (PromptLanguage::De, "## Erweiterungs-Kontext"),
            (PromptLanguage::En, "## Extension context"),
        ] {
            let mut p = parts(language);
            let redactor = DefaultOutputRedactor::new();
            let added =
                append_extension_section(&mut p, Some(&ext), Some(&scope(id)), &redactor).await;
            assert!(added);
            let text = p.assemble();
            assert!(text.starts_with("BASE"));
            let heading_at = text.find(heading).expect("heading");
            let fence_at = text.find("<server_note").expect("fence");
            assert!(heading_at < fence_at);
            assert!(text.contains("deploys to /srv/app"));
        }
    }

    #[tokio::test]
    async fn test_without_extension_or_section_the_context_is_unchanged() {
        let id = ServerId::new();
        let redactor = DefaultOutputRedactor::new();
        let before = parts(PromptLanguage::En).assemble();

        let mut none = parts(PromptLanguage::En);
        assert!(!append_extension_section(&mut none, None, Some(&scope(id)), &redactor).await);
        assert_eq!(none.assemble(), before);

        // another server: the extension returns no section
        let ext = TestExtension {
            server: id,
            section: Some("x".to_string()),
            secrets: Vec::new(),
        };
        let mut other = parts(PromptLanguage::En);
        assert!(
            !append_extension_section(
                &mut other,
                Some(&ext),
                Some(&scope(ServerId::new())),
                &redactor
            )
            .await
        );
        assert_eq!(other.assemble(), before);

        // whitespace-only section: no empty section either
        let blank = TestExtension {
            server: id,
            section: Some("  \n ".to_string()),
            secrets: Vec::new(),
        };
        let mut p = parts(PromptLanguage::De);
        let before_de = p.assemble();
        assert!(!append_extension_section(&mut p, Some(&blank), Some(&scope(id)), &redactor).await);
        assert_eq!(p.assemble(), before_de);
    }

    /// Answers per language and only after an actual `.await` point.
    struct LangExtension {
        gate: tokio::sync::RwLock<()>,
    }

    #[async_trait::async_trait]
    impl SessionExtension for LangExtension {
        async fn context_section(
            &self,
            _scope: &ServerScope,
            language: PromptLanguage,
        ) -> Option<String> {
            let _guard = self.gate.read().await;
            match language {
                PromptLanguage::De => Some("deutscher Text".to_string()),
                _ => Some("english text".to_string()),
            }
        }
    }

    #[tokio::test]
    async fn test_section_receives_the_prompt_language_and_may_await() {
        let ext = LangExtension {
            gate: tokio::sync::RwLock::new(()),
        };
        let id = ServerId::new();
        let redactor = DefaultOutputRedactor::new();
        for (language, present, absent) in [
            (PromptLanguage::De, "deutscher Text", "english text"),
            (PromptLanguage::En, "english text", "deutscher Text"),
        ] {
            let mut p = parts(language);
            assert!(
                append_extension_section(&mut p, Some(&ext), Some(&scope(id)), &redactor).await
            );
            let text = p.assemble();
            assert!(text.contains(present), "{text}");
            assert!(!text.contains(absent), "{text}");
        }
    }

    #[tokio::test]
    async fn test_section_is_redacted_before_it_is_fenced() {
        let id = ServerId::new();
        let ext = TestExtension {
            server: id,
            section: Some(format!("token is {SECRET}")),
            secrets: vec![SECRET.to_string()],
        };
        let secrets = known_secrets(Some(&ext), Some(&scope(id)));
        let redactor = redactor_with_secrets(None, &secrets);
        let mut p = parts(PromptLanguage::En);
        assert!(
            append_extension_section(&mut p, Some(&ext), Some(&scope(id)), redactor.as_ref()).await
        );
        let text = p.assemble();
        assert!(!text.contains(SECRET));
        assert!(text.contains(REDACTED_PLACEHOLDER));
    }

    #[test]
    fn test_known_secret_is_masked_literally_and_only_for_its_server() {
        let a = ServerId::new();
        let b = ServerId::new();
        let ext = TestExtension {
            server: a,
            section: None,
            secrets: vec![SECRET.to_string(), String::new()],
        };
        let text = format!("pre {SECRET} post");

        let for_a = redactor_with_secrets(None, &known_secrets(Some(&ext), Some(&scope(a))));
        let masked = for_a.redact_text(&text);
        assert!(!masked.contains(SECRET), "{masked}");
        // literal: the surrounding text survives, the empty secret masks nothing
        assert!(masked.starts_with("pre ") && masked.ends_with(" post"));

        let for_b = redactor_with_secrets(None, &known_secrets(Some(&ext), Some(&scope(b))));
        assert_eq!(for_b.redact_text(&text), text);
    }

    #[test]
    fn test_known_secret_does_not_replace_the_sudo_password() {
        let sudo = SecretString::from("sudo-pw-1234".to_string());
        let extra = [SecretString::from("ext-secret-xyz".to_string())];
        let redactor = redactor_with_secrets(Some(&sudo), &extra);
        let masked = redactor.redact_text("sudo-pw-1234 and ext-secret-xyz");
        assert!(!masked.contains("sudo-pw-1234"));
        assert!(!masked.contains("ext-secret-xyz"));
    }

    fn two_extensions(
        a_section: Option<&str>,
        b_section: Option<&str>,
        id: ServerId,
    ) -> CompositeSessionExtension {
        let mk = |sec: Option<&str>, secret: &str| -> std::sync::Arc<dyn SessionExtension> {
            std::sync::Arc::new(TestExtension {
                server: id,
                section: sec.map(str::to_string),
                secrets: vec![secret.to_string()],
            })
        };
        CompositeSessionExtension::new(vec![
            mk(a_section, "secret-from-a"),
            mk(b_section, "secret-from-b"),
        ])
    }

    #[tokio::test]
    async fn test_composite_joins_sections_in_order_and_drops_empty() {
        let id = ServerId::new();
        let both = two_extensions(Some("first"), Some("second"), id);
        let got = both.context_section(&scope(id), PromptLanguage::En).await;
        assert_eq!(got.as_deref(), Some("first\n\nsecond"));

        let only_b = two_extensions(None, Some("second"), id);
        let got = only_b.context_section(&scope(id), PromptLanguage::En).await;
        assert_eq!(got.as_deref(), Some("second"));

        let blank = two_extensions(Some("  \n"), None, id);
        assert!(blank
            .context_section(&scope(id), PromptLanguage::En)
            .await
            .is_none());
    }

    #[tokio::test]
    async fn test_composite_one_fence_and_both_secrets_masked() {
        let id = ServerId::new();
        let ext = two_extensions(
            Some("a uses secret-from-a"),
            Some("b uses secret-from-b"),
            id,
        );
        let secrets = known_secrets(Some(&ext), Some(&scope(id)));
        assert_eq!(secrets.len(), 2);
        let redactor = redactor_with_secrets(None, &secrets);
        let mut p = parts(PromptLanguage::En);
        assert!(
            append_extension_section(&mut p, Some(&ext), Some(&scope(id)), redactor.as_ref()).await
        );
        let text = p.assemble();
        assert_eq!(text.matches("## Extension context").count(), 1, "{text}");
        assert_eq!(text.matches("<server_note").count(), 1, "{text}");
        assert!(text.contains("a uses") && text.contains("b uses"));
        assert!(!text.contains("secret-from-a") && !text.contains("secret-from-b"));
        let out = redactor.redact_text("x secret-from-a y secret-from-b");
        assert!(!out.contains("secret-from-"), "{out}");
    }

    #[test]
    fn test_composite_secrets_are_deduplicated_in_order() {
        let id = ServerId::new();
        let mk = |s: &[&str]| -> std::sync::Arc<dyn SessionExtension> {
            std::sync::Arc::new(TestExtension {
                server: id,
                section: None,
                secrets: s.iter().map(|x| x.to_string()).collect(),
            })
        };
        let c = CompositeSessionExtension::new(vec![mk(&["a", "b"]), mk(&["b", "c"])]);
        let got: Vec<String> = c
            .known_secrets(&scope(id))
            .iter()
            .map(|s| s.expose_secret().to_string())
            .collect();
        assert_eq!(got, ["a", "b", "c"]);
    }

    #[test]
    fn test_composite_removal_callbacks_reach_all_in_order() {
        let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(u8, bool)>::new()));
        struct Logging(u8, std::sync::Arc<std::sync::Mutex<Vec<(u8, bool)>>>);
        impl SessionExtension for Logging {
            fn server_removed(&self, _: ServerId) {
                self.1.lock().unwrap().push((self.0, true));
            }
            fn group_removed(&self, _: GroupId) {
                self.1.lock().unwrap().push((self.0, false));
            }
        }
        let c = CompositeSessionExtension::new(vec![
            std::sync::Arc::new(Logging(1, log.clone())),
            std::sync::Arc::new(Logging(2, log.clone())),
        ]);
        c.server_removed(ServerId::new());
        c.group_removed(GroupId::new());
        assert_eq!(
            *log.lock().unwrap(),
            [(1, true), (2, true), (1, false), (2, false)]
        );
    }
}
