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

use ssh_manager_core::audit::{LedgerEntryContent, LedgerSource};
use ssh_manager_core::profiles::AiAction;

use crate::state::ActionId;

use super::outgoing::EvaluatedOutgoing;
use super::proposal_base::ProposalBase;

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

/// Issue #2258: what an automatic run is bound to once more at the last
/// moment, with the command slot and the transport lock (or the SFTP lock)
/// held: the server must still be readable with the tags the filter decision
/// was made under. A user-approved action has none (the user saw and
/// approved it). A passing check also records the "auto approved" entry
/// (`check_and_record_approval`). The check only stops a run: the executor then reports
/// [`ActionRun::ScopeLost`]; nothing was sent to the server.
#[derive(Debug, Clone)]
pub(super) struct AutoScope {
    /// The tags of the evaluation; `None` (no evaluation context) only
    /// checks that the server is readable.
    tags: Option<Vec<String>>,
    /// The "auto approved" entry of the activity log and ledger. It is
    /// recorded here, once the scope holds and right before the send, so an
    /// action that is turned into a confirmation never carries one.
    approval: Option<(LedgerSource, LedgerEntryContent, ActionId)>,
}

/// How an executed action ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ActionRun {
    /// The action ran (or failed in a way that was reported); `true` when a
    /// result for the AI was recorded.
    Finished(bool),
    /// An automatic run whose [`AutoScope`] no longer holds: nothing was sent
    /// and nothing was reported. The caller decides what happens instead.
    ScopeLost,
}

impl ActionRun {
    /// The result flag of a run that cannot lose its scope (a user-approved
    /// action has none); a lost scope sent nothing and recorded no result.
    pub(super) fn finished(self) -> bool {
        matches!(self, Self::Finished(true))
    }
}

impl AutoScope {
    pub(super) fn new(
        tags: Option<Vec<String>>,
        approval: Option<(LedgerSource, LedgerEntryContent, ActionId)>,
    ) -> Self {
        Self { tags, approval }
    }

    /// Reads the server again. `false` when it is unreadable or its tags
    /// differ from the evaluation's; otherwise the automatic approval is
    /// recorded and `true` returned. Despite the question form this writes:
    /// call it only right before the send.
    pub(super) async fn check_and_record_approval(
        &self,
        session: &crate::session::Session,
        profile_store: &dyn ssh_manager_core::profiles::ProfileStore,
    ) -> bool {
        if !super::action_exec::server_scope_still_holds(
            session,
            profile_store,
            self.tags.as_deref(),
        )
        .await
        {
            return false;
        }
        if let Some((source, content, action_id)) = &self.approval {
            super::chat_turn::emit_activity_event(
                session,
                *source,
                content.clone(),
                Some(*action_id),
            )
            .await;
        }
        true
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
    /// The scope is set for an automatic run (issue #2258); the base is what
    /// a note update was proposed against (issue #2110).
    Other(AiAction, Option<AutoScope>, ProposalBase),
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
            other => Self::Other(other, scope, evaluated.base),
        }
    }
}
