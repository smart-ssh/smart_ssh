//! Typed proof that an AI/MCP action went through the approval path.
//!
//! `ApprovedCommand` (and `ApprovedFileWrite` for the sudo fallback of a
//! confirmed file write) can only be created inside `orchestration`: on the
//! auto-run branch after `escalate()` returned `AutoExec`, and after the
//! user approved (including an edited command that passed the
//! re-evaluation). `run_suggested_command` and `execute_privileged`
//! accept nothing else, so a command text cannot reach the SSH transport
//! from this path without an approval. The guard test
//! `exec_call_sites_are_allowlisted_and_not_stale` (in `tests_exec_guard.rs`) covers new call sites
//! elsewhere.

use std::sync::atomic::Ordering;

use ssh_manager_core::audit::{LedgerEntryContent, LedgerSource};
use ssh_manager_core::filter::{Decision, EvaluationTrace};
use ssh_manager_core::profiles::{AiAction, ProfileStore};

use crate::session::Session;
use crate::state::ActionId;

use super::action_exec::{evaluate_again, server_scope_still_holds};

use super::outgoing::EvaluatedOutgoing;

/// A command text that was shown to and approved by the user (or allowed
/// by a rule that resolved to auto-run).
///
/// The fields are private and there is no `Deserialize`, `Default` or
/// `From<String>`; the constructor is only visible inside `orchestration`.
///
/// A struct literal outside this module does not compile:
///
/// ```compile_fail
/// use app_logic::orchestration::ApprovedCommand;
/// let _ = ApprovedCommand { command: String::from("ls") };
/// ```
///
/// (The constructors are `pub(super)` and are not covered by a doctest: one of
/// them is also `#[cfg(test)]`, so a doctest would fail to compile whatever its
/// visibility.)
#[derive(Debug, Clone)]
pub struct ApprovedCommand {
    command: String,
    /// Issue #1855: what the decision evaluated about the outgoing transform.
    /// The send step refuses when the scope or preview is another one now.
    evaluated: EvaluatedOutgoing,
    /// Issue #2258: set only for an automatic run (see [`AutoScope`]).
    scope: Option<AutoScope>,
}

/// Issues #2258, #2554: what an automatic run is bound to once more at the
/// last moment, with the command slot and the transport lock (or the SFTP
/// lock) held: the server must still be readable with the tags the filter
/// decision was made under, the rules must still allow the action to run by
/// itself, and the user must not have pressed Stop. A user-approved action has
/// none (the user saw and approved it). The check only stops a run: the
/// executor then reports [`ActionRun::Halted`].
#[derive(Debug, Clone)]
pub(super) struct AutoScope {
    /// The command or file read to evaluate again.
    action: AiAction,
    /// The outgoing transform's filter preview the decision also evaluated.
    preview: Option<String>,
    /// Whether a Stop keeps the action from starting (own chat, not MCP;
    /// Spec 0066 §1).
    honours_stop: bool,
    /// The tags of the evaluation; `None` (no evaluation context) only
    /// checks that the server is readable.
    tags: Option<Vec<String>>,
    /// The "auto approved" entry of the activity log and ledger. It is
    /// recorded here, once the scope holds and right before the send, so an
    /// action that is turned into a confirmation never carries one.
    approval: Option<(LedgerSource, LedgerEntryContent, ActionId)>,
}

/// How an executed action ended.
#[derive(Debug, Clone)]
pub(super) enum ActionRun {
    /// The action ran (or failed in a way that was reported); `true` when a
    /// result for the AI was recorded.
    Finished(bool),
    /// An automatic run whose [`AutoScope`] no longer holds: it was not
    /// started (a file read may have been `stat`ed) and nothing was reported.
    /// The caller decides what happens instead.
    Halted(Halt),
}

/// Why an [`AutoScope`] no longer lets an automatic run start.
#[derive(Debug, Clone)]
pub(super) enum Halt {
    /// The user pressed Stop.
    Stopped,
    /// The server cannot be read, or its tags are not the evaluated ones.
    ScopeLost,
    /// The rules as they are now no longer let the action run by itself: the
    /// new evaluation, whose decision is `Deny` or `Confirm`.
    Rules(Box<EvaluationTrace>),
}

impl ActionRun {
    /// The result flag of a run that cannot be halted (a user-approved action
    /// has no [`AutoScope`]); a halted one recorded no result.
    pub(super) fn finished(self) -> bool {
        matches!(self, Self::Finished(true))
    }
}

impl AutoScope {
    pub(super) fn new(
        action: AiAction,
        preview: Option<String>,
        honours_stop: bool,
        tags: Option<Vec<String>>,
        approval: Option<(LedgerSource, LedgerEntryContent, ActionId)>,
    ) -> Self {
        Self {
            action,
            preview,
            honours_stop,
            tags,
            approval,
        }
    }

    /// Whether a Stop keeps this run from starting now.
    pub(super) fn stopped(&self, session: &Session) -> bool {
        self.honours_stop && session.conn.auto_continue_stop.load(Ordering::SeqCst)
    }

    /// The re-check right before the send, for commands and file reads alike:
    /// the rules are evaluated again (the preview too, the stricter result
    /// wins), the server's tags are compared with the decision's, and the Stop
    /// flag is read last, after everything that awaits. A new `Deny` wins over
    /// the other reasons.
    pub(super) async fn recheck(
        &self,
        session: &Session,
        profile_store: &dyn ProfileStore,
    ) -> Result<(), Halt> {
        // Boxed: keeps the run futures small.
        let (trace, unavailable) = Box::pin(evaluate_again(
            session,
            profile_store,
            &self.action,
            self.preview.as_deref(),
        ))
        .await;
        let holds = server_scope_still_holds(session, profile_store, self.tags.as_deref()).await;
        if matches!(trace.decision, Decision::Deny { .. }) {
            return Err(Halt::Rules(Box::new(trace)));
        }
        if unavailable || !holds {
            return Err(Halt::ScopeLost);
        }
        if !matches!(trace.decision, Decision::AutoExec) {
            return Err(Halt::Rules(Box::new(trace)));
        }
        if self.stopped(session) {
            return Err(Halt::Stopped);
        }
        Ok(())
    }

    /// [`Self::recheck`]; when it passes, the automatic approval is recorded.
    /// Call it only right before the send.
    pub(super) async fn recheck_and_record_approval(
        &self,
        session: &Session,
        profile_store: &dyn ProfileStore,
    ) -> Result<(), Halt> {
        self.recheck(session, profile_store).await?;
        if let Some((source, content, action_id)) = &self.approval {
            super::chat_turn::emit_activity_event(
                session,
                *source,
                content.clone(),
                Some(*action_id),
            )
            .await;
        }
        Ok(())
    }
}

impl ApprovedCommand {
    /// A command whose decision evaluated no outgoing preview.
    #[cfg(test)]
    pub(super) fn new(command: String) -> Self {
        // A test session reports a POSIX login shell unless a test says otherwise.
        Self::with_evaluated(
            command,
            EvaluatedOutgoing {
                shell: Some(ssh_manager_core::ssh::CommandShell::Posix),
                // A test that stores a password means to use it.
                sudo_password_decided: true,
                ..EvaluatedOutgoing::default()
            },
        )
    }

    /// A command together with what its decision evaluated about the
    /// outgoing transform.
    pub(super) fn with_evaluated(command: String, evaluated: EvaluatedOutgoing) -> Self {
        Self {
            command,
            evaluated,
            scope: None,
        }
    }

    /// Binds the command to the scope of an automatic run (issue #2258).
    fn bound_to(mut self, scope: Option<AutoScope>) -> Self {
        self.scope = scope;
        self
    }

    /// The scope to re-check right before sending (automatic run only).
    pub(super) fn scope(&self) -> Option<&AutoScope> {
        self.scope.as_ref()
    }

    /// What the decision evaluated about the outgoing transform (issue #1855).
    pub(super) fn evaluated(&self) -> &EvaluatedOutgoing {
        &self.evaluated
    }

    /// The approved command text.
    pub fn as_str(&self) -> &str {
        &self.command
    }
}

/// Proof that a `WriteRemoteFile` action was approved; required by the
/// privileged (sudo) write fallback.
#[derive(Debug, Clone)]
pub struct ApprovedFileWrite {
    path: String,
    content: String,
    /// Issue #1855: what the decision evaluated about the outgoing transform.
    evaluated: EvaluatedOutgoing,
}

impl ApprovedFileWrite {
    /// An approved write of `content` to `path`, with what the decision
    /// evaluated about the outgoing transform.
    pub(super) fn new(path: String, content: String, evaluated: EvaluatedOutgoing) -> Self {
        Self {
            path,
            content,
            evaluated,
        }
    }

    /// What the decision evaluated about the outgoing transform.
    pub(super) fn evaluated(&self) -> &EvaluatedOutgoing {
        &self.evaluated
    }

    /// The approved target path.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The approved file content.
    pub fn content(&self) -> &str {
        &self.content
    }
}

/// An action that may be executed. Built only by the two approval
/// constructors below.
pub(super) enum ApprovedAction {
    Command(ApprovedCommand),
    FileWrite(ApprovedFileWrite),
    /// Every other action type (notes, file read, ...), which does not
    /// reach the transport as a command.
    ///
    /// The scope is set for an automatic run (issue #2258).
    Other(AiAction, Option<AutoScope>),
}

impl ApprovedAction {
    /// Auto-run branch: call only after `escalate()` returned `AutoExec`.
    pub(super) fn from_auto_exec(
        action: AiAction,
        evaluated: EvaluatedOutgoing,
        scope: AutoScope,
    ) -> Self {
        Self::wrap(action, evaluated, Some(scope))
    }

    /// The user approved the action (also an edited command that passed
    /// the re-evaluation).
    pub(super) fn from_user_approval(action: AiAction, evaluated: EvaluatedOutgoing) -> Self {
        Self::wrap(action, evaluated, None)
    }

    /// `evaluated` binds the send of a command or file write (issue #1855).
    fn wrap(action: AiAction, evaluated: EvaluatedOutgoing, scope: Option<AutoScope>) -> Self {
        match action {
            AiAction::SuggestCommand { command } => {
                Self::Command(ApprovedCommand::with_evaluated(command, evaluated).bound_to(scope))
            }
            AiAction::WriteRemoteFile { path, content } => {
                Self::FileWrite(ApprovedFileWrite::new(path, content, evaluated))
            }
            other => Self::Other(other, scope),
        }
    }
}
