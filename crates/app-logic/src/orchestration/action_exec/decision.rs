use super::*;
use std::time::Duration;
use uuid::Uuid;

use ssh_manager_core::ai::{ChatMessage, MessageContent, RejectionReason, Role};
use ssh_manager_core::audit::{LedgerDecisionOutcome, LedgerEntryContent, LedgerSource};
use ssh_manager_core::filter::{Decision, RuleId, RuleOrigin};
use ssh_manager_core::profiles::{AiAction, ProfileStore};

use crate::dto::{ActionOrigin, ActionUserDecision};
use crate::events::{emit_chat_action_proposed, ChatActionProposedPayload, EventEmitter};
use crate::session::Session;
use crate::state::{ActionId, SessionId};

use super::super::approval::ApprovedAction;
use super::super::chat_turn::{emit_activity_event, ledger_source_for_origin, push_history_scoped};

/// The approval report for an action, handed to the decision step instead of
/// being sent when the user clicks: only this step knows whether the action
/// really starts (an edited command can still be blocked by a rule), and the
/// observer must hear of an approval only then.
pub(super) struct ApprovalNotice<'a> {
    pub(super) observer: &'a dyn ApprovalObserver,
    /// How long the confirmation wait lasted.
    pub(super) waited: Duration,
}

impl ApprovalNotice<'_> {
    pub(super) fn approved(&self) {
        self.observer.confirmation_waited(self.waited);
        self.observer.action_approved();
    }
}

/// Gibt zurück, ob der KI ein Ergebnis im Kontext hinterlegt wurde (Ausführung,
/// Fehlerbericht oder Ablehnung), sodass eine Folgerunde läuft.
#[expect(clippy::too_many_arguments, reason = "one argument per input")]
pub(super) async fn handle_user_decision(
    session: &Session,
    session_id: SessionId,
    action_id: ActionId,
    action: AiAction,
    user_decision: ActionUserDecision,
    // Spec 0046, Fund 4: nur für den `ActionUserDecision::Deny`-Zweig
    // relevant — `RejectionReason::User` für eine echte Nutzer-Ablehnung,
    // `RejectionReason::Timeout` für die vom Backend-Sicherheitsnetz
    // fabrizierte Ablehnung, wenn `PENDING_ACTION_CONFIRM_TIMEOUT` ablief,
    // ohne dass je eine Entscheidung eintraf.
    deny_reason: RejectionReason,
    emitter: &dyn EventEmitter,
    profile_store: &dyn ProfileStore,
    origin: ActionOrigin,
    matched_rule: Option<RuleId>,
    matched_rule_origin: Option<RuleOrigin>,
    // Die ursprüngliche `Decision::Confirm { reason, code }`, die zum Bestätigungsdialog
    // führte — z. B. `FILTER_MCP_ORIGIN_REQUIRES_CONFIRM`/
    // `FILTER_SUDO_PASSWORD_REQUIRES_CONFIRM`/
    // `FILTER_INJECTION_SUSPECTED_REQUIRES_CONFIRM`. Sie gehen in den finalen
    // Ledger-`Decision`-Eintrag, damit ein Leser des Ledgers rekonstruieren
    // kann, WARUM überhaupt eine Bestätigung nötig war, nicht nur DASS eine
    // Regel gegriffen hat.
    confirm_reason: String,
    confirm_code: String,
    // Spec 0068, Teil 3: der im Dialog tatsächlich
    // angekündigte Wert (`usesStoredSudoPassword`) — nur damit darf ein
    // Schreib-Fallback Sudo nutzen.
    sudo_fallback_announced: bool,
    // Issue #1855: what the decision evaluated about the outgoing transform
    // for `action`; the send step refuses when that changed since.
    evaluated: EvaluatedOutgoing,
    // Spec 0068, Teil 4: auch ein vom Nutzer
    // bearbeitetes, dann regelbasiert blockiertes Kommando zählt als
    // Ablehnung für die übrigen Aktionen derselben Antwort.
    earlier_rejection: &std::sync::atomic::AtomicBool,
    // Told of the approval right before the action runs (see `ApprovalObserver`).
    approval: ApprovalNotice<'_>,
) -> bool {
    // Spec 0040, Abschnitt 4: MCP origin never persists, also not via this
    // confirmation-dialog path (see `handle_action_proposed`).
    let env = DecisionEnv {
        session,
        session_id,
        action_id,
        emitter,
        profile_store,
        persist: !matches!(origin, ActionOrigin::Mcp { .. }),
        origin: &origin,
        sudo_fallback_announced,
        earlier_rejection,
        approval,
    };
    let record = DecisionRecord::new(
        &deny_reason,
        &origin,
        confirm_reason,
        confirm_code,
        matched_rule,
        matched_rule_origin,
    );
    match user_decision {
        ActionUserDecision::Deny | ActionUserDecision::DenyReconnect => {
            env.reject(&record, &action, deny_reason).await
        }
        ActionUserDecision::Approve => env.approve(&record, action, evaluated).await,
        ActionUserDecision::EditThenApprove {
            command: edited,
            shown_preview_token,
        } => {
            env.edit_then_approve(action, edited, shown_preview_token, evaluated)
                .await
        }
    }
}

/// Code of the engine's `Confirm` and check for a rule set that could not be
/// read (Spec 0002, section 3.4); `core` keeps its own constant private.
const RULES_UNAVAILABLE_CODE: &str = "FILTER_RULES_UNAVAILABLE";
/// Deny codes of an edit refused because the rules or the server data were
/// not readable; each has its own text on the card.
pub(crate) const EDIT_RULES_UNAVAILABLE_CODE: &str = "EDIT_RULES_UNAVAILABLE";
pub(crate) const EDIT_SERVER_DATA_UNAVAILABLE_CODE: &str = "EDIT_SERVER_DATA_UNAVAILABLE";
const EDIT_SERVER_DATA_UNAVAILABLE_REASON: &str =
    "The server's current data could not be read or changed while the edited command was \
     checked; nothing was run. The command can be proposed again.";
const EDIT_RULES_UNAVAILABLE_REASON: &str =
    "The filter rules could not be read for the edited command; nothing was run. The command \
     can be proposed again.";
/// Deny code of an edit whose preview changed since the card showed it.
pub(crate) const PREVIEW_CHANGED_CODE: &str = "OUTGOING_PREVIEW_CHANGED";

/// Whether the user's/engine's decision on `action` is announced to the
/// activity observers: commands and file writes (Spec 0057).
pub(super) fn records_decision(action: &AiAction) -> bool {
    matches!(
        action,
        AiAction::SuggestCommand { .. } | AiAction::WriteRemoteFile { .. }
    )
}

/// Everything the decision steps share.
struct DecisionEnv<'a> {
    session: &'a Session,
    session_id: SessionId,
    action_id: ActionId,
    emitter: &'a dyn EventEmitter,
    profile_store: &'a dyn ProfileStore,
    persist: bool,
    origin: &'a ActionOrigin,
    /// Spec 0068, Teil 3: the value announced in the dialog.
    sudo_fallback_announced: bool,
    /// Spec 0068, Teil 4: set when an edited command is blocked by a rule.
    earlier_rejection: &'a std::sync::atomic::AtomicBool,
    /// Reported exactly once per approved action, at the point where it is
    /// certain to start (see [`ApprovalNotice`]).
    approval: ApprovalNotice<'a>,
}

/// The ledger `Decision` fields of the user's decision (Spec 0057, §1.1).
pub(super) struct DecisionRecord {
    pub(super) source: LedgerSource,
    reason: Option<String>,
    pub(super) code: Option<String>,
    matched_rule: Option<RuleId>,
    matched_rule_origin: Option<RuleOrigin>,
}

impl DecisionRecord {
    /// `LedgerSource::User` only for a real user decision; the timeout case
    /// (Spec 0046, Fund 4) had no human decide, so it gets the origin of the
    /// proposal and the specific code `TIMEOUT`. Otherwise the original
    /// escalation reason/code is kept so the ledger shows WHY a confirmation
    /// was needed.
    pub(super) fn new(
        deny_reason: &RejectionReason,
        origin: &ActionOrigin,
        confirm_reason: String,
        confirm_code: String,
        matched_rule: Option<RuleId>,
        matched_rule_origin: Option<RuleOrigin>,
    ) -> Self {
        let (source, reason, code) = if matches!(deny_reason, RejectionReason::Timeout) {
            (
                ledger_source_for_origin(origin),
                Some(
                    "Bestätigung nicht innerhalb des Zeitfensters erfolgt, als Ablehnung \
                     behandelt (Spec 0046, Fund 4)"
                        .to_string(),
                ),
                Some("TIMEOUT".to_string()),
            )
        } else {
            (LedgerSource::User, Some(confirm_reason), Some(confirm_code))
        };
        Self {
            source,
            reason,
            code,
            matched_rule,
            matched_rule_origin,
        }
    }

    fn content(&self, outcome: LedgerDecisionOutcome) -> LedgerEntryContent {
        LedgerEntryContent::Decision {
            outcome,
            reason: self.reason.clone(),
            code: self.code.clone(),
            matched_rule: self.matched_rule.clone(),
            matched_rule_origin: self.matched_rule_origin,
        }
    }
}

impl DecisionEnv<'_> {
    /// Hands the approved action to `execute_action`.
    async fn run(
        &self,
        action: AiAction,
        evaluated: EvaluatedOutgoing,
        source: LedgerSource,
    ) -> bool {
        execute_action(
            self.session,
            self.session_id,
            self.action_id,
            ApprovedAction::from_user_approval(action, evaluated),
            self.emitter,
            self.profile_store,
            self.persist,
            source,
            self.sudo_fallback_announced,
            matches!(self.origin, ActionOrigin::Mcp { .. }),
        )
        .await
        // A user-approved action carries no scope, so it cannot be lost.
        .finished()
    }

    /// Spec 0021, Abschnitt 3, Fall 3: tell the AI that the human (or the
    /// timeout, Spec 0046 Fund 4) rejected, so it can react instead of the
    /// chat staying silent.
    async fn reject(
        &self,
        record: &DecisionRecord,
        action: &AiAction,
        reason: RejectionReason,
    ) -> bool {
        if records_decision(action) {
            emit_activity_event(
                self.session,
                record.source,
                record.content(LedgerDecisionOutcome::Rejected),
                Some(self.action_id),
            )
            .await;
        }
        push_history_scoped(
            self.session,
            ChatMessage {
                role: Role::ActionResult,
                content: MessageContent::ActionRejected {
                    command: describe_rejected_action(action),
                    reason,
                },
            },
            self.persist,
        )
        .await;
        true
    }

    async fn approve(
        &self,
        record: &DecisionRecord,
        action: AiAction,
        evaluated: EvaluatedOutgoing,
    ) -> bool {
        self.approval.approved();
        if records_decision(&action) {
            emit_activity_event(
                self.session,
                record.source,
                record.content(LedgerDecisionOutcome::Confirmed),
                Some(self.action_id),
            )
            .await;
        }
        self.run(action, evaluated, record.source).await
    }

    async fn edit_then_approve(
        &self,
        action: AiAction,
        edited: String,
        shown_preview_token: Option<String>,
        original: EvaluatedOutgoing,
    ) -> bool {
        // An edited command is bound to its own scope and preview (the
        // original's are void); the other actions run unchanged, so they keep
        // the original's binding.
        let mut evaluated = original;
        let effective_action = match &action {
            AiAction::SuggestCommand { .. } => match self
                .reevaluate_edited(
                    edited,
                    shown_preview_token,
                    evaluated.confirm_asked,
                    evaluated.confirmed_secrets.clone(),
                    evaluated.shell,
                    evaluated.sudo_password_decided,
                )
                .await
            {
                Some((edited_action, edited_evaluated)) => {
                    evaluated = edited_evaluated;
                    edited_action
                }
                None => return true,
            },
            // Neither `ProposeNoteUpdate` nor `ReadRemoteFile`/`WriteRemoteFile`
            // offers an edit field (Spec 0020, Abschnitt 4.2) — should
            // `EditThenApprove` arrive anyway, the original action runs unchanged.
            AiAction::ProposeNoteUpdate { .. }
            | AiAction::ReadRemoteFile { .. }
            | AiAction::WriteRemoteFile { .. } => action,
            AiAction::AskUser { .. } => unreachable!(
                "AskUser needs no confirmation and never reaches execution, see run_one_round"
            ),
            AiAction::GenerateDocument { .. } => {
                unreachable!("GenerateDocument braucht nie eine Bestätigung, s. evaluate_action")
            }
        };
        // Only now is it certain that the edit starts (a blocked edit returned
        // above), so only now is the approval reported.
        self.approval.approved();
        self.run(effective_action, evaluated, LedgerSource::User)
            .await
    }

    /// An edited command must not bypass the check: it goes through the
    /// filter engine again, with the same server reads as a new proposal.
    /// Only a hard `Deny` overrides the user's approval; a repeated `Confirm`
    /// does not, since the click on "run" in the edit dialog *is* the required
    /// confirmation. Unreadable or changed server data and unreadable rules
    /// refuse the edit (issue #2262). Returns the action to run with
    /// what was evaluated for it about the outgoing transform, or `None` when it was
    /// blocked or refused because its preview differs from the one the card
    /// showed (already reported).
    async fn reevaluate_edited(
        &self,
        edited: String,
        shown_preview_token: Option<String>,
        original_confirm_asked: bool,
        original_secrets: Option<super::super::outgoing::NamedSecrets>,
        decided_shell: Option<ssh_manager_core::ssh::CommandShell>,
        decided_password: bool,
    ) -> Option<(AiAction, EvaluatedOutgoing)> {
        let session = self.session;
        // Spec 0057, §1.1: the edited text is a proposal of its own, written
        // by the user, hence `LedgerSource::User`.
        emit_activity_event(
            session,
            LedgerSource::User,
            LedgerEntryContent::CommandProposed {
                command: edited.clone(),
            },
            Some(self.action_id),
        )
        .await;
        // The same evaluation as for a new proposal: the server row is read
        // before and after the rules (issues #1952, #2104).
        let (re_evaluation, mut server_data_lost, ctx) =
            evaluate_for_server(session, self.profile_store, EvaluatedText::Command(&edited)).await;
        // Issue #1855: the transform's preview of the edited text is held to
        // the same rule.
        let (transform_scope, preview) = Box::pin(evaluate_outgoing_preview(
            session,
            self.profile_store,
            &AiAction::SuggestCommand {
                command: edited.clone(),
            },
            Some(&ctx),
        ))
        .await;
        // The preview's scope lookup and rule read come after the first
        // bracket, so the row is read once more.
        if preview.is_some() {
            server_data_lost |=
                !server_scope_still_holds(session, self.profile_store, Some(&ctx.tags)).await;
        }
        let rules_unavailable = re_evaluation
            .checks
            .iter()
            .any(|c| c == RULES_UNAVAILABLE_CODE)
            || preview.as_ref().is_some_and(|p| {
                p.evaluation
                    .checks
                    .iter()
                    .any(|c| c == RULES_UNAVAILABLE_CODE)
            });
        let blocking = deciding_evaluation(re_evaluation, preview.as_ref());
        if let Decision::Deny { reason, code } = blocking.decision {
            self.refuse_edit(
                edited,
                reason,
                code,
                (blocking.matched_rule, blocking.matched_rule_origin),
                preview.as_ref(),
            )
            .await;
            return None;
        }
        // Fail closed (issue #2262): without readable server data or rules the
        // click on "run" does not cover the edit; the AI can propose it again.
        let unavailable = if server_data_lost {
            Some((
                EDIT_SERVER_DATA_UNAVAILABLE_REASON,
                EDIT_SERVER_DATA_UNAVAILABLE_CODE,
            ))
        } else if rules_unavailable {
            Some((EDIT_RULES_UNAVAILABLE_REASON, EDIT_RULES_UNAVAILABLE_CODE))
        } else {
            None
        };
        if let Some((reason, code)) = unavailable {
            self.refuse_edit(
                edited,
                reason.to_string(),
                code.to_string(),
                (None, None),
                preview.as_ref(),
            )
            .await;
            return None;
        }
        // Issue #2123: the confirmation is for the preview the card showed. A
        // different one now (a substitution value changed while the card was
        // open) is not covered by it: refuse and let the user look again. The
        // comparison is on the raw text (through its token), so a change
        // inside a masked span counts too.
        if preview.as_ref().map(|p| preview_token(&p.text)) != shown_preview_token {
            let reason = "The text that would be sent changed since the preview was shown; \
                          nothing was run. Check the new preview and run the command again."
                .to_string();
            self.refuse_edit(
                edited,
                reason,
                PREVIEW_CHANGED_CODE.to_string(),
                (None, None),
                preview.as_ref(),
            )
            .await;
            return None;
        }
        emit_activity_event(
            session,
            LedgerSource::User,
            LedgerEntryContent::Decision {
                outcome: LedgerDecisionOutcome::Confirmed,
                reason: None,
                code: None,
                matched_rule: blocking.matched_rule,
                matched_rule_origin: blocking.matched_rule_origin,
            },
            Some(self.action_id),
        )
        .await;
        let edited_marked = super::super::outgoing::marks_text_or_preview(
            session,
            transform_scope.as_ref(),
            ssh_manager_core::outgoing::OutgoingKind::Command,
            &edited,
            preview.as_ref().map(|p| p.text.as_str()),
        );
        // Issue #2260: the edit has its own named set, kept to the secrets named
        // for the original text itself; one that only the edited text uses, or
        // only the original's preview named, is refused at the send.
        let edited_secrets = super::super::outgoing::named_secrets(
            session,
            transform_scope.as_ref(),
            ssh_manager_core::outgoing::OutgoingKind::Command,
            &edited,
            preview.as_ref().map(|p| p.text.as_str()),
        );
        let confirmed_secrets =
            original_secrets.map(|original| original.for_edit(edited_secrets.as_ref()));
        let edited_action = AiAction::SuggestCommand { command: edited };
        Some((
            edited_action.clone(),
            EvaluatedOutgoing {
                // The edit may only keep the original's inserted-secret
                // confirmation, never gain one: a secret saved while the card
                // was open (whose text did not mention it) is then refused at
                // the send instead of being covered by the edit click. Like
                // the proposal, the mark covers the preview as well.
                confirm_asked: original_confirm_asked && edited_marked,
                confirmed_secrets,
                scope: transform_scope,
                preview: preview.map(|p| p.text),
                // The shell the user's confirmation card was made under.
                shell: decided_shell,
                // The edit is evaluated anew (stored now, and this text would
                // be fed it), but may only keep the card's password, never
                // gain one the card did not announce.
                sudo_password_decided: decided_password
                    && feeds_stored_sudo_password(
                        session,
                        &edited_action,
                        decided_shell.unwrap_or(ssh_manager_core::ssh::CommandShell::Other),
                    ),
            },
        ))
    }

    /// Records a refused edit (the rejection flag, the ledger decision) and
    /// reports it like a blocked proposal.
    async fn refuse_edit(
        &self,
        edited: String,
        reason: String,
        code: String,
        matched: (Option<RuleId>, Option<RuleOrigin>),
        preview: Option<&OutgoingPreview>,
    ) {
        self.earlier_rejection
            .store(true, std::sync::atomic::Ordering::SeqCst);
        emit_activity_event(
            self.session,
            ledger_source_for_origin(self.origin),
            LedgerEntryContent::Decision {
                outcome: LedgerDecisionOutcome::Rejected,
                reason: Some(reason.clone()),
                code: Some(code.clone()),
                matched_rule: matched.0,
                matched_rule_origin: matched.1,
            },
            Some(self.action_id),
        )
        .await;
        self.report_blocked_edit(edited, reason, code, preview)
            .await;
    }

    /// Spec 0021, Abschnitt 3, Fall 4: the blocked edit is shown as a denied
    /// proposal and recorded in the history like any filter-blocked proposal.
    ///
    /// Issue #2123: the card shows the preview and the stricter rating of
    /// both texts, like a proposal blocked by the filter.
    async fn report_blocked_edit(
        &self,
        edited: String,
        reason: String,
        code: String,
        preview: Option<&OutgoingPreview>,
    ) {
        let blocked = AiAction::SuggestCommand {
            command: edited.clone(),
        };
        let risk_assessment = stricter_assessment(risk_assessment_for_action(&blocked), preview);
        emit_chat_action_proposed(
            self.emitter,
            ChatActionProposedPayload {
                session_id: self.session_id,
                action_id: Uuid::new_v4(),
                action: blocked,
                decision: Decision::Deny {
                    reason: reason.clone(),
                    code,
                },
                previous_note_content: None,
                uses_stored_sudo_password: false,
                previous_file: None,
                target_name: None,
                risk_assessment,
                origin: self.origin.clone(),
                auto_exec_rules: Vec::new(),
                outgoing_preview: preview.map(|p| p.redacted_text(self.session)),
            },
        );
        push_history_scoped(
            self.session,
            ChatMessage {
                role: Role::ActionResult,
                content: MessageContent::ActionRejected {
                    command: edited,
                    reason: RejectionReason::Blocked(reason),
                },
            },
            self.persist,
        )
        .await;
    }
}
