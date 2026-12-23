//! Typed proof that an AI/MCP action went through the approval path.
//!
//! `ApprovedCommand` (and `ApprovedFileWrite` for the sudo fallback of a
//! confirmed file write) can only be created inside `orchestration`: on the
//! auto-run branch after `escalate()` returned `AutoExec`, and after the
//! user approved (including an edited command that passed the
//! re-evaluation). `execute_suggested_command` and `execute_privileged`
//! accept nothing else, so a command text cannot reach the SSH transport
//! from this path without an approval. The guard test
//! `exec_call_sites_are_allowlisted_and_not_stale` (in `tests_exec_guard.rs`) covers new call sites
//! elsewhere.

use ssh_manager_core::profiles::AiAction;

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
/// Neither does calling the constructor from outside the crate:
///
/// ```compile_fail
/// use app_logic::orchestration::ApprovedCommand;
/// let _ = ApprovedCommand::new(String::from("ls"));
/// ```
#[derive(Debug, Clone)]
pub struct ApprovedCommand {
    command: String,
    /// Issue #1855: what the decision evaluated about the outgoing transform.
    /// The send step refuses when the scope or preview is another one now.
    evaluated: EvaluatedOutgoing,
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
                ..EvaluatedOutgoing::default()
            },
        )
    }

    /// A command together with what its decision evaluated about the
    /// outgoing transform.
    pub(super) fn with_evaluated(command: String, evaluated: EvaluatedOutgoing) -> Self {
        Self { command, evaluated }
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
    Other(AiAction, ProposalBase),
}

impl ApprovedAction {
    /// Auto-run branch: call only after `escalate()` returned `AutoExec`.
    pub(super) fn from_auto_exec(action: AiAction, evaluated: EvaluatedOutgoing) -> Self {
        Self::wrap(action, evaluated)
    }

    /// The user approved the action (also an edited command that passed
    /// the re-evaluation).
    pub(super) fn from_user_approval(action: AiAction, evaluated: EvaluatedOutgoing) -> Self {
        Self::wrap(action, evaluated)
    }

    /// `evaluated` binds the send of a command or file write (issue #1855).
    fn wrap(action: AiAction, evaluated: EvaluatedOutgoing) -> Self {
        match action {
            AiAction::SuggestCommand { command } => {
                Self::Command(ApprovedCommand::with_evaluated(command, evaluated))
            }
            AiAction::WriteRemoteFile { path, content } => {
                Self::FileWrite(ApprovedFileWrite::new(path, content, evaluated))
            }
            other => Self::Other(other, evaluated.base),
        }
    }
}
