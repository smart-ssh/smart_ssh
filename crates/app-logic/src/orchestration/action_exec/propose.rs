use super::*;
use uuid::Uuid;

use ssh_manager_core::ai::{ChatMessage, MessageContent, RejectionReason, Role};
use ssh_manager_core::audit::{LedgerDecisionOutcome, LedgerEntryContent};
use ssh_manager_core::filter::{Decision, EvalContext, EvaluationTrace};
use ssh_manager_core::profiles::{AiAction, ProfileStore};
use ssh_manager_core::risk::{RiskAssessment, RiskLevel};
use ssh_manager_core::ssh::{CommandOutput, CommandShell};

use crate::confirmation::ConfirmationRegistry;
use crate::confirmation_settled::emit_settled_for_rejection;
use crate::dto::{ActionOrigin, ActionUserDecision};
use crate::events::{
    emit_action_decision_escalated, emit_chat_action_proposed, emit_chat_action_result,
    emit_risk_assessment_updated, ActionResultPayload, ChatActionProposedPayload, EventEmitter,
};
use crate::pending_request_notifier::{
    ActionCategory, PendingRequestGuard, PendingRequestKind, RequestSource,
};
use crate::session::Session;
use crate::state::{ActionId, SessionId};

use super::super::approval::ApprovedAction;
use super::super::chat_turn::{
    emit_activity_event, ledger_source_for_origin, push_history_scoped, wait_for_ai_request_slot,
    wait_for_rate_limit_budget, PENDING_ACTION_CONFIRM_TIMEOUT,
};
use super::super::escalation::{SERVER_TAGS_UNAVAILABLE_CODE, SERVER_TAGS_UNAVAILABLE_REASON};
use super::super::notes::note_target_preview_for_action;
use super::super::pending_confirmation::{
    PendingConfirmation, ANOTHER_CONFIRMATION_PENDING_MESSAGE,
};
use super::super::remote_files::previous_file_for_action;
use crate::system_prompt::RequiredCapability;

/// Issue #1667: the capability `action` needs and this server lacks, or
/// `None`. Command execution is read from the session; a file action first
/// tries to open the SFTP channel once more (subsystem only, bounded) because
/// the capability is also cleared by a failed open, which a later reconnect
/// can undo.
async fn missing_capability(session: &Session, action: &AiAction) -> Option<RequiredCapability> {
    let mut capabilities = session.capabilities();
    if !capabilities.sftp
        && RequiredCapability::of_tool(action.kind()) == Some(RequiredCapability::Sftp)
        && super::super::remote_files::ensure_sftp_open(session)
            .await
            .is_ok()
    {
        capabilities = session.capabilities();
        capabilities.sftp = true;
    }
    crate::system_prompt::missing_capability(action, capabilities)
}

/// Issue #1667: reports the refusal and returns `Some(handled)` if `action`
/// cannot run on this server; `None` lets the normal path continue. Like a
/// blocked or rejected action it marks `earlier_rejection`, so a later action
/// of the same reply is not run without a confirmation.
async fn refuse_missing_capability(ctx: &ProposeCtx<'_>, action: &AiAction) -> Option<bool> {
    let (code, message) = missing_capability(ctx.session, action).await?.refusal();
    ctx.earlier_rejection
        .store(true, std::sync::atomic::Ordering::SeqCst);
    Some(
        emit_action_error(
            ctx.session,
            ctx.emitter,
            ctx.session_id,
            message.to_string(),
            Some(code),
            ctx.persist,
        )
        .await,
    )
}

/// Gibt zurück, ob eine automatische Folgerunde sinnvoll ist: `true`, wenn für
/// die KI ein Ergebnis im Kontext gelandet ist (Ausführung, Fehlerbericht,
/// Ablehnung oder Blockade). `false`, wenn nichts davon geschah (eine
/// verworfene Bestätigung) oder wenn die Kette gestoppt wurde: eine wegen
/// Stopp übersprungene Auto-Ausführung schreibt ein abgebrochenes Ergebnis
/// in den Verlauf (`skip_auto_exec_after_stop`), liefert aber `false`.
///
/// `earlier_rejection` (Spec 0068, Teil 4): gemeinsam für alle
/// Aktionen EINER KI-Antwort. Wird hier gesetzt, sobald eine Aktion
/// blockiert (`Deny`), wegen fehlender Server-Fähigkeit (Capability)
/// abgewiesen oder vom Nutzer abgelehnt wird; ist es gesetzt, wird
/// jede weitere Aktion derselben Antwort von `AutoExec` auf `Confirm`
/// eskaliert — sie kann inhaltlich auf der abgelehnten aufbauen.
#[expect(clippy::too_many_arguments, reason = "one argument per input")]
pub(crate) async fn handle_action_proposed(
    session: &Session,
    session_id: SessionId,
    mut action: AiAction,
    emitter: &dyn EventEmitter,
    approvals: &dyn ApprovalObserver,
    profile_store: &dyn ProfileStore,
    action_confirmations: &ConfirmationRegistry<ActionId, ActionUserDecision>,
    origin: ActionOrigin,
    earlier_rejection: &std::sync::atomic::AtomicBool,
) -> bool {
    // Spec 0040, Abschnitt 4: MCP-Herkunft schreibt nie in die persistierte,
    // wiederaufnehmbare Historie. Einmal aus `origin` abgeleitet und durch
    // die gesamte Ausführungskette gereicht.
    let persist = !matches!(origin, ActionOrigin::Mcp { .. });
    let ctx = ProposeCtx {
        session,
        session_id,
        emitter,
        approvals,
        profile_store,
        action_confirmations,
        origin,
        earlier_rejection,
        action_id: Uuid::new_v4(),
        persist,
    };

    // Issue #1667: an action the server cannot carry out ends here, before
    // the filter and any confirmation. This only refuses; it never decides
    // an action on its own.
    if let Some(handled) = Box::pin(refuse_missing_capability(&ctx, &action)).await {
        return handled;
    }

    prepare_action(&ctx, &mut action).await;
    let (evaluation, server_tags_unavailable, eval_ctx) =
        evaluate_action(session, &action, profile_store).await;
    let escalated = apply_escalations(
        &ctx,
        &action,
        evaluation,
        server_tags_unavailable,
        eval_ctx.as_ref(),
    )
    .await;
    let evaluation = escalated.evaluation;
    let risk_assessment = escalated.risk_assessment;
    let uses_password = escalated.uses_password;
    let preview = escalated.preview;
    // Issue #1855: what the send step is bound to; the UI gets the redacted text.
    let evaluated = EvaluatedOutgoing {
        scope: escalated.transform_scope.clone(),
        preview: preview.as_ref().map(|p| p.text.clone()),
        confirm_asked: escalated.transform_marks_text,
        shell: Some(escalated.shell),
    };

    // Spec 0088, A1.2/A1.4: registration stays BEFORE the awaits for preview
    // and second opinion (a click in between must not be lost).
    let Some(mut prepared) = prepare_decision(&ctx, escalated.decision.clone()) else {
        return report_confirmation_conflict(&ctx).await;
    };

    let proposed_payload = announce_proposal(
        &ctx,
        &action,
        &evaluation,
        &escalated.decision,
        uses_password,
        risk_assessment.clone(),
        preview.as_ref(),
    )
    .await;

    // Issues #1709, #1845: report the request as soon as the confirmation is
    // registered and shown, before the second opinion can take its time.
    if let PreparedDecision::Confirm { notice, .. } = &mut prepared {
        *notice = begin_confirmation_request(&ctx, &action, false);
    }

    let second_opinion = run_second_opinion(&ctx, &action, risk_assessment).await;

    // Issue #2258: the second opinion can take seconds; right before an
    // automatic run the server must still be readable with the tags the
    // evaluation used. Skipped when nothing could start by itself.
    let server_scope_lost = matches!(prepared, PreparedDecision::AutoExec)
        && !auto_exec_stopped(&ctx)
        && !server_scope_still_holds(
            session,
            profile_store,
            eval_ctx.as_ref().map(|c| c.tags.as_slice()),
        )
        .await;

    let Ok(prepared) = escalate_after_second_opinion(
        &ctx,
        &action,
        prepared,
        &second_opinion,
        server_scope_lost,
        proposed_payload,
    ) else {
        return report_confirmation_conflict(&ctx).await;
    };

    let matched_rule = evaluation.matched_rule.clone();
    let matched_rule_origin = evaluation.matched_rule_origin;
    match prepared {
        PreparedDecision::AutoExec if auto_exec_stopped(&ctx) => {
            skip_auto_exec_after_stop(
                session,
                session_id,
                ctx.action_id,
                &action,
                emitter,
                persist,
            )
            .await
        }
        PreparedDecision::AutoExec => {
            run_approved(
                &ctx,
                action,
                matched_rule,
                matched_rule_origin,
                uses_password,
                evaluated,
            )
            .await
        }
        PreparedDecision::Deny { reason, code } => {
            report_denied(
                &ctx,
                &action,
                reason,
                code,
                matched_rule,
                matched_rule_origin,
            )
            .await
        }
        PreparedDecision::Confirm {
            reason,
            code,
            pending,
            notice,
        } => {
            await_confirmation(
                &ctx,
                action,
                pending,
                notice,
                (reason, code),
                (matched_rule, matched_rule_origin),
                uses_password,
                evaluated,
            )
            .await
        }
    }
}

/// Told once when the user has really approved an action, right before it
/// runs (`action_approved`). Not an event for the UI: the MCP backend uses it
/// to stop its confirmation timeout (issue #1630). Called only after a user
/// decision that is not a deny and, for "edit, then run", only after the
/// edited command passed the filter again; never for a rejection, a filter
/// block (of the proposal or of the edit) or an auto-execution.
pub trait ApprovalObserver: Send + Sync {
    fn action_approved(&self);

    /// How long the confirmation wait itself lasted (without second opinion
    /// or command run). Called right before `action_approved` (issue #2044).
    fn confirmation_waited(&self, _waited: std::time::Duration) {}
}

/// Default observer (chat flow): nobody waits for the approval.
pub struct NoApprovalObserver;

impl ApprovalObserver for NoApprovalObserver {
    fn action_approved(&self) {}
}

/// Inputs shared by all steps of one `handle_action_proposed` run.
pub(super) struct ProposeCtx<'a> {
    pub(super) session: &'a Session,
    pub(super) session_id: SessionId,
    pub(super) emitter: &'a dyn EventEmitter,
    pub(super) approvals: &'a dyn ApprovalObserver,
    pub(super) profile_store: &'a dyn ProfileStore,
    pub(super) action_confirmations: &'a ConfirmationRegistry<ActionId, ActionUserDecision>,
    pub(super) origin: ActionOrigin,
    pub(super) earlier_rejection: &'a std::sync::atomic::AtomicBool,
    pub(super) action_id: ActionId,
    /// `false` for MCP origin: nothing goes into the persisted history; also
    /// `false` in the `decide_proposed_command` test entry, which persists nothing.
    pub(super) persist: bool,
}

impl ProposeCtx<'_> {
    fn is_mcp(&self) -> bool {
        matches!(self.origin, ActionOrigin::Mcp { .. })
    }

    /// Who proposed the action, for the pending-request report.
    fn request_source(&self) -> RequestSource {
        match &self.origin {
            ActionOrigin::Internal => RequestSource::AiChat,
            ActionOrigin::Mcp { client_name } => RequestSource::Mcp {
                client_name: client_name.clone(),
            },
        }
    }
}

type MatchedRule = (
    Option<ssh_manager_core::filter::RuleId>,
    Option<ssh_manager_core::filter::RuleOrigin>,
);

/// Result of [`apply_escalations`].
pub(super) struct Escalated {
    pub(super) decision: Decision,
    risk_assessment: Option<RiskAssessment>,
    uses_password: bool,
    /// The engine evaluation that decided (the preview's when it is stricter
    /// than the original's); its rule is the one the ledger and the rules for
    /// an automatic run name.
    pub(super) evaluation: EvaluationTrace,
    /// Issue #1855: the evaluated preview of the outgoing transform, if any.
    pub(super) preview: Option<OutgoingPreview>,
    /// Issue #1855: the server scope the transform was asked under.
    transform_scope: Option<ssh_manager_core::outgoing::ServerScope>,
    /// Issue #1855: whether the transform marked the original or its preview
    /// (inserts a stored secret). The very value the escalation chain used.
    transform_marks_text: bool,
    /// The shell kind read once for the whole decision (facts, `uses_password`); bound to the send.
    shell: CommandShell,
}

/// Outcome of the second-opinion step (Spec 0026, 0092 A3, issue #102).
pub(super) struct SecondOpinionOutcome {
    pub(super) data_risk: Option<RiskLevel>,
    pub(super) unavailable: bool,
}

/// How a finished confirmation wait is to be treated.
#[derive(Debug)]
pub(super) enum ConfirmationSettlement {
    Decided(ActionUserDecision, RejectionReason),
    /// Sender dropped (e.g. app shutting down): nothing runs.
    SenderDropped,
}

/// Step 1 — prepare. Input: the raw proposal. Output: `action` with its
/// remote path normalised exactly once; the "command proposed" ledger entry
/// (Spec 0057) is written, and the one-shot session notices
/// (`announce_session_setup_notices`) are announced. Safety property: every later consumer (filter,
/// risk, preview, execution) sees the same normalised path (Spec 0020).
pub(super) async fn prepare_action(ctx: &ProposeCtx<'_>, action: &mut AiAction) {
    announce_session_setup_notices(ctx.session, ctx.session_id, ctx.emitter);
    if let AiAction::SuggestCommand { command } = &*action {
        emit_activity_event(
            ctx.session,
            ledger_source_for_origin(&ctx.origin),
            LedgerEntryContent::CommandProposed {
                command: command.clone(),
            },
            Some(ctx.action_id),
        )
        .await;
    }
    if let AiAction::ReadRemoteFile { path } | AiAction::WriteRemoteFile { path, .. } = action {
        *path = ssh_manager_core::filter::normalize_lexical_path(path);
    }
}

/// Step 2 — escalate. Input: the engine's trace plus session/origin facts
/// (`server_tags_unavailable` covers the original's evaluation; a preview's
/// evaluation adds its own server-row read).
/// Output: the final decision, the evaluation that decided (the original's or,
/// when stricter, the outgoing transform's preview, issue #1855), the preview
/// for the card, the rule-based risk assessment and whether a stored sudo
/// password is used. The stricter of the two evaluations starts the chain.
/// Safety property: the chain only combines via `Decision::stricter`
/// (`escalation::escalate`), so the engine decision is never lowered; the
/// one-shot flags the result names are consumed here.
pub(super) async fn apply_escalations(
    ctx: &ProposeCtx<'_>,
    action: &AiAction,
    evaluation: EvaluationTrace,
    mut server_tags_unavailable: bool,
    eval_ctx: Option<&EvalContext>,
) -> Escalated {
    let session = ctx.session;
    // Issue #1855: the transform's preview is evaluated like the original
    // text; the stricter of both is the engine decision of the chain.
    let (transform_scope, preview) = Box::pin(evaluate_outgoing_preview(
        session,
        ctx.profile_store,
        action,
        eval_ctx,
    ))
    .await;
    // The row check of `evaluate_for_server` brackets only the original
    // text's evaluation. The preview's scope lookup and rule read happen
    // afterwards, so a delete that commits there is caught by a further read
    // of the row, which also compares the tags the evaluation used (issue
    // #1855, #1952, #2104).
    if preview.is_some() {
        server_tags_unavailable |= !server_scope_still_holds(
            session,
            ctx.profile_store,
            eval_ctx.map(|c| c.tags.as_slice()),
        )
        .await;
    }
    let evaluation = deciding_evaluation(evaluation, preview.as_ref());
    let engine_decision = evaluation.decision.clone();
    let decision = engine_decision.clone();
    // `risk_assessment_for_action` is a pure function of `action`.
    let risk_assessment = risk_assessment_for_action(action);

    // The post-engine escalation chain lives once in `escalation::escalate`
    // (issue #826): read the facts, escalate, consume the one-shot flags named.
    let shell = session.safety.command_shell();
    let uses_password = feeds_stored_sudo_password(session, action, shell);
    let mut facts = escalation_facts(
        session,
        action,
        risk_assessment.as_ref(),
        transform_scope.as_ref(),
        shell,
    );
    if let Some(preview) = &preview {
        merge_preview_facts(
            &mut facts,
            session,
            preview,
            transform_scope.as_ref(),
            shell,
        );
    }
    let transform_marks_text = facts.transform_marks_text;
    facts.mcp_origin = ctx.is_mcp();
    facts.server_tags_unavailable = server_tags_unavailable;
    facts.earlier_rejection = ctx
        .earlier_rejection
        .load(std::sync::atomic::Ordering::SeqCst);
    let escalation = super::super::escalation::escalate(decision, &facts);
    if escalation.consume_injection_suspected
        && session
            .safety
            .injection_suspected
            .swap(false, std::sync::atomic::Ordering::SeqCst)
    {
        let _ = take_injection_reason(session);
    }
    if escalation.consume_injection_check_unavailable {
        session
            .safety
            .injection_check_unavailable
            .swap(false, std::sync::atomic::Ordering::SeqCst);
    }
    let decision = escalation.decision;

    // Issue #688: one default-level line when the chain turned the engine's
    // `AutoExec` into something stricter. Logging only.
    log_filter_escalation(ctx.session_id, action, &engine_decision, &decision);
    Escalated {
        decision,
        risk_assessment,
        uses_password,
        shell,
        evaluation,
        preview,
        transform_scope,
        transform_marks_text,
    }
}

/// Step 3 — decide. Input: the final decision. Output: the decision with its
/// confirmation already registered (`None` if another MCP confirmation is
/// pending, Issue #108 / Spec 0104 §3). Safety property: a `Confirm` cannot
/// exist without its registered receiver (Spec 0088, A1.4).
pub(super) fn prepare_decision<'a>(
    ctx: &ProposeCtx<'a>,
    decision: Decision,
) -> Option<PreparedDecision<'a>> {
    match decision {
        Decision::AutoExec => Some(PreparedDecision::AutoExec),
        Decision::Deny { reason, code } => Some(PreparedDecision::Deny { reason, code }),
        Decision::Confirm { reason, code } => {
            let pending = PendingConfirmation::register(
                ctx.session,
                ctx.action_confirmations,
                ctx.action_id,
                ctx.is_mcp(),
            )
            .ok()?;
            Some(PreparedDecision::Confirm {
                reason,
                code,
                pending,
                notice: None,
            })
        }
    }
}

/// Reports "another confirmation is pending" to the client; nothing runs.
async fn report_confirmation_conflict(ctx: &ProposeCtx<'_>) -> bool {
    emit_action_error(
        ctx.session,
        ctx.emitter,
        ctx.session_id,
        ANOTHER_CONFIRMATION_PENDING_MESSAGE.to_string(),
        None,
        ctx.persist,
    )
    .await
}

/// Step 4 — announce. Input: the final decision. Output: the
/// `chat-action-proposed` payload, emitted and remembered. Safety property:
/// the card shows exactly the decision that will be enforced; the rule names
/// for an automatic run are listed only for the final `AutoExec` (#696).
async fn announce_proposal(
    ctx: &ProposeCtx<'_>,
    action: &AiAction,
    evaluation: &EvaluationTrace,
    decision: &Decision,
    uses_password: bool,
    risk_assessment: Option<RiskAssessment>,
    preview: Option<&OutgoingPreview>,
) -> Option<serde_json::Value> {
    let auto_exec_rules = if matches!(decision, Decision::AutoExec) {
        auto_exec_rules_for(ctx.session, ctx.profile_store, action, evaluation).await
    } else {
        Vec::new()
    };
    let (previous_note_content, target_name) =
        note_target_preview_for_action(action, ctx.session, ctx.profile_store).await;
    // Issue #1550: a denied action never reads the target file.
    let previous_file = if matches!(decision, Decision::Deny { .. }) {
        None
    } else {
        previous_file_for_action(action, ctx.session).await
    };
    let payload = emit_chat_action_proposed(
        ctx.emitter,
        ChatActionProposedPayload {
            session_id: ctx.session_id,
            action_id: ctx.action_id,
            action: action.clone(),
            decision: decision.clone(),
            previous_note_content,
            uses_stored_sudo_password: uses_password,
            previous_file,
            target_name,
            risk_assessment,
            origin: ctx.origin.clone(),
            auto_exec_rules,
            outgoing_preview: preview.map(|p| p.redacted_text(ctx.session)),
        },
    );
    ctx.session
        .remember_proposal(ctx.action_id, payload.clone());
    payload
}

/// Step 5 — second opinion (Spec 0026, Spec 0092 A3, issue #102). Input:
/// action and rule-based assessment. Output: the resulting data-risk level (or
/// `None` when no check ran) and whether the check was unavailable. Safety property: only escalates
/// (`escalate_data_risk`); an unavailable check is reported, not ignored.
/// Runs AFTER the proposal event, so the first display is not delayed.
async fn run_second_opinion(
    ctx: &ProposeCtx<'_>,
    action: &AiAction,
    risk_assessment: Option<RiskAssessment>,
) -> SecondOpinionOutcome {
    let session = ctx.session;
    let mut outcome = SecondOpinionOutcome {
        data_risk: None,
        unavailable: false,
    };
    let (Some(provider), Some(assessment)) = (
        session.safety.risk_second_opinion_provider.as_deref(),
        risk_assessment,
    ) else {
        return outcome;
    };
    let Some(pseudo_command) = pseudo_command_for_risk_classification(action) else {
        return outcome;
    };
    wait_for_ai_request_slot(session).await;
    if let Some(budget) = session.safety.risk_second_opinion_budget.as_deref() {
        wait_for_rate_limit_budget(
            budget,
            crate::compaction::estimate_tokens(&pseudo_command),
            ctx.emitter,
            ctx.session_id,
        )
        .await;
    }
    let mut request_usage = None;
    let second_opinion = crate::second_opinion::fetch_second_opinion_with_usage(
        provider,
        &pseudo_command,
        &mut request_usage,
    )
    .await;
    if let Some(usage) = request_usage {
        session
            .report_ai_usage(
                ssh_manager_core::ai::AiRequestPurpose::RiskSecondOpinion.into(),
                usage,
            )
            .await;
    }
    // Issue #102: "could not be checked" differs from "checked, unremarkable".
    outcome.unavailable = second_opinion.is_unavailable();
    let (data_risk, reason) = escalate_data_risk(
        assessment.data_risk,
        assessment.data_risk_reason,
        match second_opinion {
            crate::second_opinion::SideCallOutcome::Verdict(level, text) => Some((level, text)),
            _ => None,
        },
    );
    session.review_proposal(ctx.action_id, data_risk, &reason);
    emit_risk_assessment_updated(
        ctx.emitter,
        ctx.session_id,
        ctx.action_id,
        data_risk,
        reason,
        outcome.unavailable,
    );
    // Spec 0092, A3: keep only the LEVEL, not the second opinion's text.
    outcome.data_risk = Some(data_risk);
    outcome
}

/// Pure part of step 6: the (reason, code) with which an `AutoExec` is turned
/// into `Confirm` after the second opinion, or `None` when it stays.
/// Safety property: only escalates; a stop before auto-exec (Spec 0066, A3.3)
/// takes precedence over the dialog (internal origin only). The texts never
/// quote the second-opinion model output (Spec 0092, §6: it ends up in the
/// ledger).
pub(super) fn second_opinion_escalation(
    red_risk_always_confirm: bool,
    outcome: &SecondOpinionOutcome,
    is_auto_exec: bool,
    stopped: bool,
) -> Option<(String, String)> {
    let escalate_for_red = red_risk_always_confirm && outcome.data_risk == Some(RiskLevel::Red);
    // Issue #102 (fail closed, per action): an enabled but failed second
    // opinion does not let an `AutoExec` through silently, independent of
    // `red_risk_always_confirm`.
    if !(escalate_for_red || outcome.unavailable) || !is_auto_exec || stopped {
        return None;
    }
    Some(if escalate_for_red {
        (
            "Daten-Risiko rot (KI-Zweitmeinung) – erfordert immer Bestätigung".to_string(),
            "FILTER_RED_RISK_REQUIRES_CONFIRM".to_string(),
        )
    } else {
        // Issue #102: fixed text, no provider error text.
        (
            "KI-Zweitmeinung nicht verfügbar – erfordert Bestätigung".to_string(),
            "FILTER_SECOND_OPINION_UNAVAILABLE_REQUIRES_CONFIRM".to_string(),
        )
    })
}

/// Whether a stop (Spec 0066) blocks a not-yet-started auto-execution. Only
/// for the own chat (internal origin), not MCP clients.
fn auto_exec_stopped(ctx: &ProposeCtx<'_>) -> bool {
    matches!(ctx.origin, ActionOrigin::Internal)
        && ctx
            .session
            .conn
            .auto_continue_stop
            .load(std::sync::atomic::Ordering::SeqCst)
}

/// Step 6 — escalate after the second opinion (Spec 0092, A3). Input: the
/// prepared decision, the second-opinion outcome and whether the server
/// scope was lost while waiting (issue #2258). Output: the same
/// decision or a `Confirm` (`Err` when another MCP confirmation is pending).
/// Safety property: only `AutoExec` can change, only to `Confirm`. Order:
/// `register` BEFORE the escalation event (A3.2).
fn escalate_after_second_opinion<'a>(
    ctx: &ProposeCtx<'a>,
    action: &AiAction,
    prepared: PreparedDecision<'a>,
    outcome: &SecondOpinionOutcome,
    server_scope_lost: bool,
    proposed_payload: Option<serde_json::Value>,
) -> Result<PreparedDecision<'a>, ()> {
    let is_auto_exec = matches!(prepared, PreparedDecision::AutoExec);
    let stopped = auto_exec_stopped(ctx);
    // The second opinion's finding keeps its code; the server check (issue
    // #2258) only applies when the second opinion found nothing.
    let Some((reason, code)) = second_opinion_escalation(
        ctx.session.safety.red_risk_always_confirm,
        outcome,
        is_auto_exec,
        stopped,
    )
    .or_else(|| {
        (server_scope_lost && is_auto_exec && !stopped).then(|| {
            (
                SERVER_TAGS_UNAVAILABLE_REASON.to_string(),
                SERVER_TAGS_UNAVAILABLE_CODE.to_string(),
            )
        })
    }) else {
        return Ok(prepared);
    };
    let pending = PendingConfirmation::register(
        ctx.session,
        ctx.action_confirmations,
        ctx.action_id,
        ctx.is_mcp(),
    )
    .map_err(|_| ())?;
    emit_action_decision_escalated(
        ctx.emitter,
        ctx.session_id,
        ctx.action_id,
        reason.clone(),
        code.clone(),
    );
    ctx.session
        .escalate_proposal(ctx.action_id, proposed_payload, &reason, &code);
    let notice = begin_confirmation_request(ctx, action, true);
    Ok(PreparedDecision::Confirm {
        reason,
        code,
        pending,
        notice,
    })
}

/// Reports a confirmation that waits for the user (issue #1709). `escalated`:
/// a check after the engine (second opinion) turned an automatic run into it.
/// The guard travels with the decision into the wait and ends the report with
/// the cleanup, on every path.
fn begin_confirmation_request(
    ctx: &ProposeCtx<'_>,
    action: &AiAction,
    escalated: bool,
) -> Option<PendingRequestGuard> {
    let category = ActionCategory::of(action);
    ctx.session.begin_pending_request(
        if escalated {
            PendingRequestKind::Escalation(category)
        } else {
            PendingRequestKind::ActionConfirmation(category)
        },
        ctx.request_source(),
        Some(ctx.session_id),
    )
}

/// Step 7a — run an auto-approved action. Input: the action that survived all
/// escalations. Output: whether a result for the AI was recorded (see
/// `execute_action`). Safety property: for commands and file writes the ledger
/// entry "auto approved" precedes execution; this path builds its `ApprovedAction` only through
/// `from_auto_exec` (the user-approval path in `decision.rs` uses
/// `from_user_approval`).
async fn run_approved(
    ctx: &ProposeCtx<'_>,
    action: AiAction,
    matched_rule: Option<ssh_manager_core::filter::RuleId>,
    matched_rule_origin: Option<ssh_manager_core::filter::RuleOrigin>,
    uses_password: bool,
    evaluated: EvaluatedOutgoing,
) -> bool {
    if records_decision(&action) {
        emit_activity_event(
            ctx.session,
            ledger_source_for_origin(&ctx.origin),
            LedgerEntryContent::Decision {
                outcome: LedgerDecisionOutcome::AutoApproved,
                reason: None,
                code: None,
                matched_rule,
                matched_rule_origin,
            },
            Some(ctx.action_id),
        )
        .await;
    }
    execute_action(
        ctx.session,
        ctx.session_id,
        ctx.action_id,
        ApprovedAction::from_auto_exec(action, evaluated),
        ctx.emitter,
        ctx.profile_store,
        ctx.persist,
        ledger_source_for_origin(&ctx.origin),
        uses_password,
        ctx.is_mcp(),
    )
    .await
}

/// Step 7b — report a blocked action. Output: `true` (the AI gets a follow-up
/// round). Safety property: nothing is executed and no confirmation awaited
/// (Spec 0007 §5); later actions of the same AI reply escalate (Spec 0068).
async fn report_denied(
    ctx: &ProposeCtx<'_>,
    action: &AiAction,
    reason: String,
    code: String,
    matched_rule: Option<ssh_manager_core::filter::RuleId>,
    matched_rule_origin: Option<ssh_manager_core::filter::RuleOrigin>,
) -> bool {
    ctx.earlier_rejection
        .store(true, std::sync::atomic::Ordering::SeqCst);
    if records_decision(action) {
        emit_activity_event(
            ctx.session,
            ledger_source_for_origin(&ctx.origin),
            LedgerEntryContent::Decision {
                outcome: LedgerDecisionOutcome::Rejected,
                reason: Some(reason.clone()),
                code: Some(code),
                matched_rule,
                matched_rule_origin,
            },
            Some(ctx.action_id),
        )
        .await;
    }
    // Spec 0021, section 3, case 4: the AI gets a context entry with the
    // block reason instead of being silently ignored.
    push_history_scoped(
        ctx.session,
        ChatMessage {
            role: Role::ActionResult,
            content: MessageContent::ActionRejected {
                command: describe_rejected_action(action),
                reason: RejectionReason::Blocked(reason),
            },
        },
        ctx.persist,
    )
    .await;
    true
}

/// Pure part of step 7c: maps the wait outcome to a settlement. Safety
/// property: a timeout or reconnect is a denial, never an approval
/// (Spec 0046, finding 4; issue #1019).
pub(super) fn settle_confirmation(
    action_id: ActionId,
    outcome: super::super::pending_confirmation::ConfirmationWaitOutcome,
) -> ConfirmationSettlement {
    match outcome {
        Ok(Ok(ActionUserDecision::DenyReconnect)) => {
            ConfirmationSettlement::Decided(ActionUserDecision::Deny, RejectionReason::Reconnect)
        }
        Ok(Ok(decision)) => ConfirmationSettlement::Decided(decision, RejectionReason::User),
        Ok(Err(_)) => ConfirmationSettlement::SenderDropped,
        Err(_elapsed) => {
            // Spec 0046, finding 4: no response ever came. Treated as a
            // denial (`Timeout`, not `User`: no human decided).
            tracing::warn!(
                ?action_id,
                timeout_secs = PENDING_ACTION_CONFIRM_TIMEOUT.as_secs(),
                "pending action confirmation timed out without a response, treating as denied"
            );
            ConfirmationSettlement::Decided(ActionUserDecision::Deny, RejectionReason::Timeout)
        }
    }
}

/// Step 7c — wait for the user. Input: the registered confirmation. Output:
/// whether a result for the AI was recorded (via `handle_user_decision`;
/// `false` when the confirmation sender was dropped). Safety property: the
/// pending indicator and registry entry are cleaned up BEFORE the decision is
/// executed (Spec 0088, A1.1); every non-approval marks `earlier_rejection`.
#[expect(clippy::too_many_arguments, reason = "one argument per input")]
async fn await_confirmation(
    ctx: &ProposeCtx<'_>,
    action: AiAction,
    pending: PendingConfirmation<'_>,
    notice: Option<PendingRequestGuard>,
    (confirm_reason, confirm_code): (String, String),
    (matched_rule, matched_rule_origin): MatchedRule,
    uses_password: bool,
    evaluated: EvaluatedOutgoing,
) -> bool {
    let wait_started = tokio::time::Instant::now();
    let (timeout_result, cleanup) = pending
        .wait_for_decision(PENDING_ACTION_CONFIRM_TIMEOUT, notice)
        .await;
    let waited = wait_started.elapsed();
    let (user_decision, deny_reason) = match settle_confirmation(ctx.action_id, timeout_result) {
        ConfirmationSettlement::Decided(decision, reason) => (decision, reason),
        ConfirmationSettlement::SenderDropped => {
            ctx.earlier_rejection
                .store(true, std::sync::atomic::Ordering::SeqCst);
            return false;
        }
    };
    drop(cleanup);
    // Issue #1296: only a genuine user decision in the chat flow restarts
    // the auto-continuation count (Timeout/Reconnect are not decisions).
    if matches!(deny_reason, RejectionReason::User) && matches!(ctx.origin, ActionOrigin::Internal)
    {
        ctx.session
            .conn
            .user_decided_in_turn
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
    emit_settled_for_rejection(ctx.emitter, ctx.session_id, ctx.action_id, &deny_reason);
    if matches!(user_decision, ActionUserDecision::Deny) {
        ctx.earlier_rejection
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
    Box::pin(handle_user_decision(
        ctx.session,
        ctx.session_id,
        ctx.action_id,
        action,
        user_decision,
        deny_reason,
        ctx.emitter,
        ctx.profile_store,
        ctx.origin.clone(),
        matched_rule,
        matched_rule_origin,
        confirm_reason,
        confirm_code,
        uses_password,
        evaluated,
        ctx.earlier_rejection,
        ApprovalNotice {
            observer: ctx.approvals,
            waited,
        },
    ))
    .await
}

/// Public entry point for Spec 0028 (MCP), used by `app_shell::mcp_backend`:
/// the same orchestration as the internal chat flow above, with `origin` fixed
/// to `ActionOrigin::Mcp` (enforces the tightening of section 5) and no
/// auto-continuation (an MCP call has no chat history to continue, Spec 0028,
/// section 3). A narrow wrapper so that `origin` cannot be chosen freely from
/// outside this crate. `approvals` is told when the user approved (or edited
/// and approved, with the edit passing the filter) the action, together with
/// how long the confirmation wait lasted (see [`ApprovalObserver`]); a denial
/// or timeout does not notify it.
#[expect(clippy::too_many_arguments, reason = "one argument per input")]
pub async fn handle_mcp_action_proposed(
    session: &Session,
    session_id: SessionId,
    action: AiAction,
    emitter: &dyn EventEmitter,
    approvals: &dyn ApprovalObserver,
    profile_store: &dyn ProfileStore,
    action_confirmations: &ConfirmationRegistry<ActionId, ActionUserDecision>,
    client_name: Option<String>,
) -> bool {
    // Spec 0096, A2: der dritte der drei KI-Wege — ein externer Agent über
    // MCP. Geschwärzt wird hier, vor `handle_action_proposed`, damit sowohl
    // der Bestätigungsdialog in der App als auch das daraus abgeleitete
    // Ergebnis an den MCP-Client (s. `app_shell::mcp_backend::CaptureEmitter`)
    // dieselbe geschwärzte Fassung sehen wie die gespeicherte Revision.
    let Some(action) = super::super::notes::redact_note_proposal(action, session.redactor.as_ref())
    else {
        return emit_action_error(
            session,
            emitter,
            session_id,
            super::super::notes::NOTE_PROPOSAL_FULLY_REDACTED_MESSAGE.to_string(),
            None,
            // MCP-Herkunft schreibt nie in die persistierte Historie — s.
            // `handle_action_proposed`s `persist`-Ableitung.
            false,
        )
        .await;
    };
    handle_action_proposed(
        session,
        session_id,
        action,
        emitter,
        approvals,
        profile_store,
        action_confirmations,
        ActionOrigin::Mcp { client_name },
        // Ein MCP-Aufruf ist genau eine Aktion — keine Nachbar-Aktionen.
        &std::sync::atomic::AtomicBool::new(false),
    )
    .await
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

/// Spec 0066: eine wegen Stopp nicht gestartete Auto-Ausführung wird wie
/// ein abgebrochenes Kommando gemeldet (Spec 0027, `cancelled: true`,
/// leere Ausgabe) — die Aktionskarte zeigt dadurch „abgebrochen" statt
/// dauerhaft „läuft", und die KI sieht im Verlauf, dass nichts lief.
/// Gibt immer `false` zurück: Das gespeicherte Ergebnis löst keine
/// Folgerunde aus (die Kette wurde ja gestoppt).
pub(super) async fn skip_auto_exec_after_stop(
    session: &Session,
    session_id: SessionId,
    action_id: ActionId,
    action: &AiAction,
    emitter: &dyn EventEmitter,
    persist: bool,
) -> bool {
    let command = match action {
        AiAction::SuggestCommand { command } => command.clone(),
        other => describe_rejected_action(other),
    };
    emit_chat_action_result(
        emitter,
        session_id,
        action_id,
        ActionResultPayload::Command {
            command: command.clone(),
            stdout: String::new(),
            stderr: String::new(),
            exit_code: None,
            cancelled: true,
            truncated: false,
        },
    );
    push_history_scoped(
        session,
        ChatMessage {
            role: Role::ActionResult,
            content: MessageContent::CommandResult {
                command,
                output: CommandOutput {
                    stdout: Vec::new(),
                    stderr: Vec::new(),
                    exit_code: None,
                    truncated: false,
                },
                cancelled: true,
                waiting_for_input: false,
            },
        },
        persist,
    )
    .await;
    false
}

/// Evaluates `command` against the filter engine with the server's current
/// tags. The server row is read before the rules (tags) and again after the
/// evaluation: a delete that commits in between would otherwise let the
/// decision rest on rules that were already gone (issue #1952). Either read
/// reporting the row as unavailable, or the second read returning other tags
/// than the first (issue #2104), makes the result `unavailable`. Also
/// returns the context the evaluation used.
async fn evaluate_for_server(
    session: &Session,
    profile_store: &dyn ProfileStore,
    command: &str,
) -> (EvaluationTrace, bool, EvalContext) {
    let (tags, before_unavailable) = server_tags_lookup(session, profile_store).await;
    let ctx = EvalContext {
        server_id: session.server_id,
        tags,
    };
    let trace = session
        .safety
        .filter_engine
        .evaluate_explained(command, &ctx)
        .await;
    let still_holds = server_scope_still_holds(session, profile_store, Some(&ctx.tags)).await;
    (trace, before_unavailable || !still_holds, ctx)
}

/// Re-reads the server after the rules were read (issues #1952, #2104):
/// `true` only when the row is still readable and its tags equal `used_tags`,
/// the tags the evaluation ran with. A different tag list means tags and rules
/// may have changed together, so the rules saw a scope the tags did not
/// describe; the caller treats that like unavailable server data (escalates).
/// `used_tags == None` (no evaluation context) only checks readability.
async fn server_scope_still_holds(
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
pub(super) async fn evaluate_action(
    session: &Session,
    action: &AiAction,
    profile_store: &dyn ProfileStore,
) -> (EvaluationTrace, bool, Option<EvalContext>) {
    match action {
        AiAction::SuggestCommand { command } => {
            let (trace, tags_unavailable, ctx) =
                evaluate_for_server(session, profile_store, command).await;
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
            let (trace, tags_unavailable, ctx) =
                evaluate_for_server(session, profile_store, &sftp_read_pseudo_command(path)).await;
            (trace, tags_unavailable, Some(ctx))
        }
        AiAction::WriteRemoteFile { path, .. } => {
            let (mut trace, tags_unavailable, ctx) =
                evaluate_for_server(session, profile_store, &sftp_write_pseudo_command(path)).await;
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
