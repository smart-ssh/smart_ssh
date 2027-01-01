use super::*;

use ssh_manager_core::filter::{
    exceeds_command_length_limit, Decision, EvalContext, EvaluationTrace,
    DEFAULT_MAX_COMMAND_LENGTH,
};
use ssh_manager_core::profiles::{AiAction, PostIngestPolicy, ProfileStore};
use ssh_manager_core::risk::{RiskAssessment, RiskLevel, RuleBasedRiskClassifier};
use ssh_manager_core::ssh::CommandShell;

use crate::orchestration::outgoing::marks_text;
use crate::session::Session;
use crate::state::SessionId;

/// Issue #688 / Spec 0094: name of a decision's kind, for log lines.
pub(super) fn decision_kind(decision: &Decision) -> &'static str {
    match decision {
        Decision::AutoExec => "AutoExec",
        Decision::Confirm { .. } => "Confirm",
        Decision::Deny { .. } => "Deny",
    }
}

/// Issue #688: logs `filter decision escalated` when the engine decided
/// `AutoExec` and the post-engine chain turned it into something stricter
/// (nothing is logged otherwise). Only kinds, the escalation code, the action
/// kind, the session id and the byte length — no command, path or reason.
pub(super) fn log_filter_escalation(
    session_id: SessionId,
    action: &AiAction,
    engine_decision: &Decision,
    final_decision: &Decision,
) {
    if matches!(engine_decision, Decision::AutoExec) && matches!(final_decision, Decision::AutoExec)
    {
        return;
    }
    // The chain only ever turns `AutoExec` into `Confirm`.
    if !matches!(engine_decision, Decision::AutoExec) {
        return;
    }
    let code = match final_decision {
        Decision::Confirm { code, .. } | Decision::Deny { code, .. } => code.as_str(),
        Decision::AutoExec => return,
    };
    let action_kind = match action {
        AiAction::SuggestCommand { .. } => "command",
        AiAction::ReadRemoteFile { .. } => "file_read",
        AiAction::WriteRemoteFile { .. } => "file_write",
        AiAction::ProposeNoteUpdate { .. } => "note_update",
        AiAction::GenerateDocument { .. } => "document",
        AiAction::AskUser { .. } => "ask_user",
    };
    tracing::info!(
        session_id = %session_id,
        engine_decision = decision_kind(engine_decision),
        final_decision = decision_kind(final_decision),
        code,
        action_kind,
        command_len = pseudo_command_for_risk_classification(action).map_or(0, |c| c.len()),
        "filter decision escalated",
    );
}

/// Test helper: the decision the secret-path / `sftp-server` step produces for
/// `finding`, via the shared `escalate`.
#[cfg(test)]
pub(super) fn check_finding_confirm(
    finding: ssh_manager_core::risk::CommandCheckFinding,
    match_code: &str,
    injection_suspected: bool,
    injection_reason: Option<&str>,
) -> Decision {
    let mut facts = super::super::escalation::EscalationFacts {
        injection_suspected,
        injection_reason: injection_reason.map(str::to_string),
        ..Default::default()
    };
    if match_code == "FILTER_SFTP_SERVER_REQUIRES_CONFIRM" {
        facts.sftp_server = Some(finding);
    } else {
        facts.secret_path = Some(finding);
    }
    super::super::escalation::escalate(Decision::AutoExec, &facts).decision
}

/// Reads the session state the escalation chain depends on (read-only: the
/// one-shot flags are loaded, never consumed). `shell` is the login-shell kind
/// the caller read once for the whole decision. `mcp_origin`,
/// `earlier_rejection` and `server_tags_unavailable` are not session state
/// and are left `false`; the caller sets them.
pub(super) fn escalation_facts(
    session: &Session,
    action: &AiAction,
    risk_assessment: Option<&RiskAssessment>,
    transform_scope: Option<&ssh_manager_core::outgoing::ServerScope>,
    shell: CommandShell,
) -> super::super::escalation::EscalationFacts {
    use std::sync::atomic::Ordering::SeqCst;
    let pseudo = pseudo_command_for_risk_classification(action);
    let post_ingest_escalates = session.safety.untrusted_content_ingested.load(SeqCst) && {
        let is_modifying_action = risk_assessment.is_some_and(|r| r.server_risk != RiskLevel::None);
        match session.safety.post_ingest_policy {
            PostIngestPolicy::Strict => true,
            PostIngestPolicy::Balanced => is_modifying_action,
            PostIngestPolicy::Standard => false,
        }
    };
    super::super::escalation::EscalationFacts {
        secret_path: pseudo
            .as_deref()
            .and_then(ssh_manager_core::risk::secret_path_read_reason),
        sftp_server: pseudo
            .as_deref()
            .and_then(ssh_manager_core::risk::sftp_server_invocation_reason),
        red_risk_reason: if session.safety.red_risk_always_confirm {
            red_risk_confirm_reason(action, risk_assessment)
        } else {
            None
        },
        post_ingest_escalates,
        injection_suspected: session.safety.injection_suspected.load(SeqCst),
        injection_reason: peek_injection_reason(session),
        injection_check_unavailable: session.safety.injection_check_unavailable.load(SeqCst),
        mcp_origin: false,
        uses_stored_sudo_password: uses_stored_sudo_password(session, action),
        transform_marks_text: transform_requires_confirmation(session, transform_scope, action),
        earlier_rejection: false,
        server_tags_unavailable: false,
        shell_not_posix: matches!(action, AiAction::SuggestCommand { .. })
            && shell != CommandShell::Posix,
    }
}

/// Issue #1855: the preview text of the outgoing transform is a second text the
/// text-derived steps (secret path, `sftp-server`, red risk, post-ingest,
/// stored sudo password, inserted-secret mark) look at. The original's finding
/// stays; the preview's fills in where the original has none, and the boolean
/// steps apply if either text needs them. The destructuring is exhaustive on purpose: a new fact
/// must be classified here as text-derived or session/origin-derived.
pub(super) fn merge_preview_facts(
    facts: &mut super::super::escalation::EscalationFacts,
    session: &Session,
    preview_text: &str,
    assessment: Option<&RiskAssessment>,
    transform_scope: Option<&ssh_manager_core::outgoing::ServerScope>,
    shell: CommandShell,
) {
    let action = AiAction::SuggestCommand {
        command: preview_text.to_string(),
    };
    let super::super::escalation::EscalationFacts {
        secret_path,
        sftp_server,
        red_risk_reason,
        post_ingest_escalates,
        uses_stored_sudo_password,
        transform_marks_text: _,
        // Session state or origin: not derived from the preview's text.
        injection_suspected: _,
        injection_reason: _,
        injection_check_unavailable: _,
        mcp_origin: _,
        earlier_rejection: _,
        server_tags_unavailable: _,
        shell_not_posix: _,
    } = escalation_facts(session, &action, assessment, transform_scope, shell);
    facts.secret_path = facts.secret_path.take().or(secret_path);
    facts.sftp_server = facts.sftp_server.take().or(sftp_server);
    facts.post_ingest_escalates |= post_ingest_escalates;
    facts.uses_stored_sudo_password |= uses_stored_sudo_password;
    // The transform is asked about the preview too: with chained transforms a
    // later one may mark (insert a secret into) only its predecessor's output.
    facts.transform_marks_text = crate::orchestration::outgoing::or_preview_mark(
        session,
        transform_scope,
        facts.transform_marks_text,
        Some(preview_text),
    );
    facts.red_risk_reason = facts.red_risk_reason.take().or(red_risk_reason);
}

/// Issue #2123: the stricter of two rule-based assessments, per axis (the
/// higher level with its own reason; the original's on a tie). Escalation
/// only: the result is never milder than the original. Without an original
/// rating there is nothing to escalate and none is made up from the preview.
pub(super) fn stricter_assessment(
    original: Option<RiskAssessment>,
    preview: Option<&OutgoingPreview>,
) -> Option<RiskAssessment> {
    stricter_of(original, preview.and_then(|p| p.assessment.clone()))
}

/// [`stricter_assessment`] on two assessments.
pub(super) fn stricter_of(
    original: Option<RiskAssessment>,
    preview: Option<RiskAssessment>,
) -> Option<RiskAssessment> {
    let (Some(mut merged), Some(preview)) = (original.clone(), preview) else {
        return original;
    };
    if preview.server_risk > merged.server_risk {
        merged.server_risk = preview.server_risk;
        merged.server_risk_reason = preview.server_risk_reason;
    }
    if preview.data_risk > merged.data_risk {
        merged.data_risk = preview.data_risk;
        merged.data_risk_reason = preview.data_risk_reason;
    }
    Some(merged)
}

/// Issue #596: the escalation code that does not depend on the user's choice,
/// for the verdict of a rule suggestion: the code of the step that would turn
/// an `AutoExec` into a `Confirm` for `command` (chat origin, no earlier
/// rejection), or `None`.
/// Runs the same [`escalate`](super::super::escalation::escalate)
/// as the decision path, so the codes are identical (an injection suspicion
/// shows the injection code for a secret-path hit, like the main chain). It
/// never consumes a one-shot flag: the returned `Escalation` is only read.
///
/// Issue #2123: the transform's filter preview of `command` is read like the
/// original text (escalation only).
pub(crate) fn state_independent_escalation_code(
    session: &Session,
    command: &str,
    transform_scope: Option<&ssh_manager_core::outgoing::ServerScope>,
) -> Option<&'static str> {
    let action = AiAction::SuggestCommand {
        command: command.to_string(),
    };
    let risk_assessment = risk_assessment_for_action(&action);
    let shell = session.safety.command_shell();
    let mut facts = escalation_facts(
        session,
        &action,
        risk_assessment.as_ref(),
        transform_scope,
        shell,
    );
    if let Some(preview) = super::super::outgoing::preview_text(session, transform_scope, command) {
        let preview_assessment = risk_assessment_for_action(&AiAction::SuggestCommand {
            command: preview.clone(),
        });
        merge_preview_facts(
            &mut facts,
            session,
            &preview,
            preview_assessment.as_ref(),
            transform_scope,
            shell,
        );
    }
    super::super::escalation::escalate(Decision::AutoExec, &facts).code
}

/// Issue #815: asks the registered outgoing transform (pure query) whether it
/// will change the text of `action`. `false` without a transform or scope.
pub(super) fn transform_requires_confirmation(
    session: &Session,
    scope: Option<&ssh_manager_core::outgoing::ServerScope>,
    action: &AiAction,
) -> bool {
    use ssh_manager_core::outgoing::OutgoingKind;
    match action {
        AiAction::SuggestCommand { command } => {
            marks_text(session, scope, OutgoingKind::Command, command)
        }
        AiAction::WriteRemoteFile { content, .. } => {
            marks_text(session, scope, OutgoingKind::FileContent, content)
        }
        _ => false,
    }
}

pub(super) fn risk_assessment_for_action(action: &AiAction) -> Option<RiskAssessment> {
    let pseudo_command = pseudo_command_for_risk_classification(action)?;
    Some(RuleBasedRiskClassifier.classify(&pseudo_command))
}

/// Spec 0092, A2: der Grund, mit dem die Eskalation für rotes Risiko greift —
/// `None`, wenn sie nicht greifen soll.
///
/// **Fail-safe bei Überlänge** (adversarialer Fall): Der Klassifizierer zerlegt das Pseudokommando nicht mehr, sobald
/// es länger als [`DEFAULT_MAX_COMMAND_LENGTH`] Bytes ist, und bewertet dann
/// nur naive Teilstücke — „kein Risiko erkannt" heißt dort „nicht
/// vollständig geprüft". Würde die Filter-Engine Zeichen statt Bytes zählen,
/// könnte ein Kommando mit Mehrbyte-Zeichen unter ihrer Schranke liegen (mit
/// Allow-Regel also `AutoExec` werden), während der Klassifizierer schon
/// aufgegeben hätte. Beide messen über [`exceeds_command_length_limit`]
/// dasselbe, die Filter-Engine verlangt in diesem Fall also selbst schon
/// `Confirm`. Der Zweig bleibt trotzdem als Tiefenverteidigung: Das
/// Pseudokommando ist nicht immer das Kommando, das die Filter-Engine sieht,
/// und „nicht geprüft" darf hier nie als „unauffällig" durchgehen. Derselbe
/// Helfer und dieselbe Schranke wie im Klassifizierer, damit genau das
/// Fenster abgedeckt ist, in dem er aussteigt.
pub(super) fn red_risk_confirm_reason(
    action: &AiAction,
    assessment: Option<&RiskAssessment>,
) -> Option<String> {
    if let Some(pseudo_command) = pseudo_command_for_risk_classification(action) {
        if exceeds_command_length_limit(&pseudo_command, DEFAULT_MAX_COMMAND_LENGTH) {
            return Some(
                "Kommando zu lang für eine Risiko-Einschätzung – wird wie rot behandelt"
                    .to_string(),
            );
        }
    }
    red_risk_reason(assessment)
}

/// Spec 0092, A2.1: `Some`, wenn **eine** der beiden Achsen `Red` ist — mit
/// einem Grund, der die rote Achse und deren Begründung nennt (beide, falls
/// beide rot sind). `None` für „keine Einschätzung vorhanden" (`ProposeNote
/// Update`/`GenerateDocument`, s. `pseudo_command_for_risk_classification`)
/// und für alles unter `Red`.
///
/// Der Text landet in Ledger und KI-Kontext; im Dialog sieht der Nutzer den
/// festen übersetzten Text zum Code und die rote Achse am Badge (Spec 0092,
/// §5, „Anzeige des Grunds").
pub(super) fn red_risk_reason(assessment: Option<&RiskAssessment>) -> Option<String> {
    let assessment = assessment?;
    let axis = |level: RiskLevel, label: &str, reason: Option<&String>| {
        (level == RiskLevel::Red).then(|| match reason {
            Some(reason) => format!("{label}: {reason}"),
            // Der Klassifizierer liefert zu einem `Red` immer eine
            // Begründung; fehlt sie doch, wird trotzdem eskaliert statt die
            // Eskalation an einem fehlenden Text scheitern zu lassen.
            None => format!("{label}: rot eingestuft"),
        })
    };
    let parts: Vec<String> = [
        axis(
            assessment.server_risk,
            "Server-Risiko rot",
            assessment.server_risk_reason.as_ref(),
        ),
        axis(
            assessment.data_risk,
            "Daten-Risiko rot",
            assessment.data_risk_reason.as_ref(),
        ),
    ]
    .into_iter()
    .flatten()
    .collect();
    (!parts.is_empty()).then(|| parts.join("; "))
}

/// Spec 0026, Abschnitt 3: "Nur Eskalation, nie Abschwächung" — als reine
/// Funktion getrennt von der Event-/Async-Maschinerie um
/// `fetch_second_opinion_with_usage`, damit genau dieser Fall (ein regelbasiertes
/// `Red` bleibt `Red`, egal was die KI zurückgibt) direkt und ohne
/// Event-Mitschnitt testbar ist.
pub(super) fn escalate_data_risk(
    rule_based_level: RiskLevel,
    rule_based_reason: Option<String>,
    second_opinion: Option<(RiskLevel, String)>,
) -> (RiskLevel, Option<String>) {
    match second_opinion {
        Some((ai_level, ai_reason)) if ai_level > rule_based_level => (ai_level, Some(ai_reason)),
        _ => (rule_based_level, rule_based_reason),
    }
}

/// Spec 0020, Abschnitt 4.1/4.2: `ReadRemoteFile`/`WriteRemoteFile` werden
/// für die Filter-Engine-Auswertung auf Pseudokommandos abgebildet
/// (`sftp-read <pfad>`/`sftp-write <pfad>`) — dieselbe Präzedenz-Kette wie
/// für Shell-Kommandos, kein zweites paralleles Regelkonzept.
pub(super) fn sftp_read_pseudo_command(path: &str) -> String {
    format!("sftp-read {path}")
}

pub(super) fn sftp_write_pseudo_command(path: &str) -> String {
    format!("sftp-write {path}")
}

/// Whether a file action's (already normalised) path is one the filter's word
/// view reads exactly as SFTP opens it: absolute, and made only of ASCII letters, digits
/// and `/ . _ - + , : @`. The filter reads the pseudo command as words (it
/// collapses whitespace runs, normalises every word on its own and splits at
/// shell operator characters) while SFTP opens the path as one string and
/// resolves a relative one against the login directory, so for any other path
/// the `Allow` match and the opened file may differ (Spec 0020, Abschnitt 4).
/// `Deny` and `Confirm` rules also see the unsplit text
/// (`evaluate_file_action_explained`).
pub(super) fn is_plain_absolute_path(path: &str) -> bool {
    path.starts_with('/')
        && path.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | '+' | ',' | ':' | '@')
        })
}

/// Raises an `AutoExec` verdict for a file action with a path that is not a
/// plain absolute one (see [`is_plain_absolute_path`]) to `Confirm`; every
/// other verdict, in particular `Deny`, stays as the rules decided it.
pub(super) fn require_confirm_for_unplain_path(
    trace: &mut ssh_manager_core::filter::EvaluationTrace,
    path: &str,
) {
    if matches!(trace.decision, Decision::AutoExec) && !is_plain_absolute_path(path) {
        trace.decision = Decision::Confirm {
            reason: "The file path is not a plain absolute path (relative, or with \
                     other characters than ASCII letters, digits and / . _ - + , : @); \
                     an allow rule cannot be matched against it reliably (Spec 0020, Abschnitt 4)"
                .to_string(),
            code: "FILTER_FILE_PATH_REQUIRES_CONFIRM".to_string(),
        };
    }
}

/// Spec 0026, Abschnitt 2, Punkt 5: synchron beim Erzeugen des
/// `chat-action-proposed`-Events berechnet, für exakt dieselben drei
/// Aktionstypen, die die Filter-Engine kennt (`evaluate_action`) —
/// `ReadRemoteFile`/`WriteRemoteFile` nutzen dieselbe Pseudokommando-
/// Abbildung wie dort (Spec 0020, Abschnitt 4), keine zweite
/// Mapping-Logik. `None` für `ProposeNoteUpdate`/`GenerateDocument`, die
/// Spec 0026 nicht abdeckt (kein ausführbares Kommando/kein Dateipfad), und
/// für `AskUser` (wird nie als Aktion bestätigt oder ausgeführt).
pub(super) fn pseudo_command_for_risk_classification(action: &AiAction) -> Option<String> {
    match action {
        AiAction::SuggestCommand { command } => Some(command.clone()),
        AiAction::ReadRemoteFile { path } => Some(sftp_read_pseudo_command(path)),
        AiAction::WriteRemoteFile { path, .. } => Some(sftp_write_pseudo_command(path)),
        AiAction::ProposeNoteUpdate { .. }
        | AiAction::GenerateDocument { .. }
        | AiAction::AskUser { .. } => None,
    }
}

/// Evaluates `command` against the filter engine with the server's current
/// tags. The server row is read before the rules (tags) and again after the
/// evaluation: a delete that commits in between would otherwise let the
/// decision rest on rules that were already gone (issue #1952). Either read
/// reporting the row as unavailable, or the second read returning other tags
/// than the first (issue #2104), makes the result `unavailable`. Also
/// returns the context the evaluation used.
pub(super) async fn evaluate_for_server(
    session: &Session,
    profile_store: &dyn ProfileStore,
    command: EvaluatedText<'_>,
) -> (EvaluationTrace, bool, EvalContext) {
    let (tags, before_unavailable) = server_tags_lookup(session, profile_store).await;
    let ctx = EvalContext {
        server_id: session.server_id,
        tags,
    };
    let engine = &session.safety.filter_engine;
    let trace = match command {
        EvaluatedText::Command(text) => engine.evaluate_explained(text, &ctx).await,
        EvaluatedText::FileAction(text) => engine.evaluate_file_action_explained(text, &ctx).await,
    };
    let still_holds = server_scope_still_holds(session, profile_store, Some(&ctx.tags)).await;
    (trace, before_unavailable || !still_holds, ctx)
}

/// What [`evaluate_for_server`] hands to the filter engine.
pub(super) enum EvaluatedText<'a> {
    /// A shell command.
    Command(&'a str),
    /// The pseudo command of a file action; its path is one string.
    FileAction(&'a str),
}

/// Re-reads the server after the rules were read (issues #1952, #2104):
/// `true` only when the row is still readable and its tags equal `used_tags`,
/// the tags the evaluation ran with. A different tag list means tags and rules
/// may have changed together, so the rules saw a scope the tags did not
/// describe; the caller treats that like unavailable server data (escalates).
/// `used_tags == None` (no evaluation context) only checks readability.
pub(crate) async fn server_scope_still_holds(
    session: &Session,
    profile_store: &dyn ProfileStore,
    used_tags: Option<&[String]>,
) -> bool {
    let (tags, unavailable) = server_tags_lookup(session, profile_store).await;
    !unavailable && used_tags.is_none_or(|used| used == tags.as_slice())
}

/// `AiAction::SuggestCommand` läuft durch die Filter-Engine;
/// `AiAction::ProposeNoteUpdate` verlangt **immer** eine Bestätigung,
/// unabhängig von der Filter-Engine (Spec 0003, Abschnitt 5.2 — explizit
/// wiederholt in Spec 0007, Abschnitt 6, letzter Punkt). `ReadRemoteFile`/
/// `WriteRemoteFile` laufen ebenfalls durch die Filter-Engine (Spec 0020,
/// Abschnitt 4.1/4.2, Punkt 1) — `WriteRemoteFile` bekommt dabei aber nie
/// `AutoExec` (Abschnitt 4.2, Punkt 2: "Auch bei einer Allow-Regel wird nie
/// ohne Anzeige geschrieben").
///
/// Both file actions are evaluated with their path also as one string for
/// `Deny` and `Confirm` rules, and neither runs automatically unless the path
/// is a plain absolute one ([`is_plain_absolute_path`]); the filter denies a
/// path with a NUL character.
pub(super) async fn evaluate_action(
    session: &Session,
    action: &AiAction,
    profile_store: &dyn ProfileStore,
) -> (EvaluationTrace, bool, Option<EvalContext>) {
    match action {
        AiAction::SuggestCommand { command } => {
            let (trace, tags_unavailable, ctx) =
                evaluate_for_server(session, profile_store, EvaluatedText::Command(command)).await;
            (trace, tags_unavailable, Some(ctx))
        }
        AiAction::ProposeNoteUpdate { .. } => (
            EvaluationTrace {
                decision: Decision::Confirm {
                    reason: "Notiz-Aktualisierungen erfordern immer eine manuelle Bestätigung"
                        .to_string(),
                    code: "FILTER_NOTE_UPDATE_REQUIRES_CONFIRM".to_string(),
                },
                matched_rule: None,
                matched_rule_origin: None,
                matched_hard_blacklist_entry: None,
                sub_command_traces: Vec::new(),
                kind: Default::default(),
                segment_index: None,
                checks: Vec::new(),
            },
            false,
            None,
        ),
        AiAction::GenerateDocument { .. } => unreachable!(
            "GenerateDocument wird bereits in run_one_round abgefangen \
             (Spec 0012: kein Filter-Engine-/Bestätigungspfad) und erreicht \
             evaluate_action nie"
        ),
        AiAction::AskUser { .. } => unreachable!(
            "AskUser is intercepted in run_one_round (issue #545: no filter/confirmation path) \
             and never reaches evaluate_action"
        ),
        AiAction::ReadRemoteFile { path } => {
            let pseudo = sftp_read_pseudo_command(path);
            let (mut trace, tags_unavailable, ctx) =
                evaluate_for_server(session, profile_store, EvaluatedText::FileAction(&pseudo))
                    .await;
            require_confirm_for_unplain_path(&mut trace, path);
            (trace, tags_unavailable, Some(ctx))
        }
        AiAction::WriteRemoteFile { path, .. } => {
            let pseudo = sftp_write_pseudo_command(path);
            let (mut trace, tags_unavailable, ctx) =
                evaluate_for_server(session, profile_store, EvaluatedText::FileAction(&pseudo))
                    .await;
            require_confirm_for_unplain_path(&mut trace, path);
            if matches!(trace.decision, Decision::AutoExec) {
                trace.decision = Decision::Confirm {
                    reason: "Dateischreibvorgänge werden immer zur Bestätigung angezeigt \
                             (Spec 0020, Abschnitt 4.2)"
                        .to_string(),
                    code: "FILTER_FILE_WRITE_REQUIRES_CONFIRM".to_string(),
                };
            }
            (trace, tags_unavailable, Some(ctx))
        }
    }
}

/// Issue #2554: the engine's verdict on an already decided command or file
/// read, evaluated again right before it starts by itself. `preview` is the
/// outgoing transform's preview the decision evaluated too; the stricter of
/// both wins. The flag says that the server's data could not be read.
pub(crate) async fn evaluate_again(
    session: &Session,
    profile_store: &dyn ProfileStore,
    action: &AiAction,
    preview: Option<&str>,
) -> (EvaluationTrace, bool) {
    let (trace, unavailable, _) = evaluate_action(session, action, profile_store).await;
    let Some(preview) = preview else {
        return (trace, unavailable);
    };
    let (preview_trace, preview_unavailable, _) =
        evaluate_for_server(session, profile_store, EvaluatedText::Command(preview)).await;
    (
        crate::confirmation_explain::stricter_trace(trace, preview_trace),
        unavailable || preview_unavailable,
    )
}

/// Aktuelle Tags des Servers dieser Session, für die Filter-Engine-Auswertung
/// (`EvalContext::tags`) — bevorzugt frisch aus dem `ProfileStore` gelesen
/// (Tags können sich seit Sitzungsbeginn geändert haben), fällt auf die bei
/// `connect()` eingefrorene Kopie zurück, falls der Server nicht mehr
/// auflösbar ist oder der Store einen Fehler liefert (s. [`server_tags_lookup`]).
pub(super) async fn tags_for_session(
    session: &Session,
    profile_store: &dyn ProfileStore,
) -> Vec<String> {
    server_tags_lookup(session, profile_store).await.0
}

/// [`tags_for_session`] plus whether the server's data could not be read
/// (issue #843): a store error, or a missing row of a server other than the
/// local pseudo-server (deleted during the session, issue #1952). Both keep
/// the frozen tags but are reported, so the caller can escalate. A missing row
/// of the local pseudo-server is normal and silent.
/// Logs the server id and error kind only.
pub(super) async fn server_tags_lookup(
    session: &Session,
    profile_store: &dyn ProfileStore,
) -> (Vec<String>, bool) {
    match profile_store.get_server(&session.server_id).await {
        Ok(server) => (server.tags, false),
        // The local pseudo-server has no row. For any other server a missing
        // row means it was deleted while the session was open: its
        // server-scoped rules went with it, so an auto run could slip past a
        // Deny rule that existed at connect time (issue #1952). Fail closed.
        Err(ssh_manager_core::profiles::ProfileError::ServerNotFound(_)) => (
            session.tags.clone(),
            !crate::dto::is_local(session.server_id),
        ),
        Err(_) => {
            // Error kind only, never the message (ADR 0086).
            tracing::warn!(
                server_id = %session.server_id.0,
                error_kind = "store_error",
                "server tags could not be read — rules use the tags from connect time"
            );
            (session.tags.clone(), true)
        }
    }
}

/// Issue #696: the rules behind an automatic run, from the trace of the
/// evaluation that made the decision (see `confirmation_explain::auto_exec_rules`).
pub(super) async fn auto_exec_rules_for(
    session: &Session,
    profile_store: &dyn ProfileStore,
    action: &AiAction,
    evaluation: &EvaluationTrace,
) -> Vec<crate::dto::AutoExecRuleDto> {
    // Only actions that can auto-run carry rule matches: notes always
    // confirm and file writes are downgraded to `Confirm` (`evaluate_action`).
    if !matches!(
        action,
        AiAction::SuggestCommand { .. } | AiAction::ReadRemoteFile { .. }
    ) {
        return Vec::new();
    }
    let tags = tags_for_session(session, profile_store).await;
    let ctx = EvalContext {
        server_id: session.server_id,
        tags,
    };
    crate::confirmation_explain::auto_exec_rules(
        session.safety.filter_engine.as_ref(),
        &ctx,
        evaluation,
    )
    .await
}
