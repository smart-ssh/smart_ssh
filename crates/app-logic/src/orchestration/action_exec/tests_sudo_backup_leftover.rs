//! Tests for the leftover entries of a failed cleanup in the privileged
//! backup of the sudo write fallback (issue #2365).

use ssh_manager_core::ssh::mock::MockSftpSession;

use crate::events::TestEmitter;

use super::super::test_support::*;
use super::tests_activity::{observed, propose, session_allowing_all};
use super::*;

/// Exit status of one privileged step in [`sudo_backup_error`].
#[derive(Clone, Copy)]
struct StepExit(i32);

impl StepExit {
    /// The step reports no exit status at all (its result is unknown).
    const UNKNOWN: StepExit = StepExit(i32::MIN);
}

/// Issue #2365: runs the sudo fallback of a write whose privileged backup
/// steps end with the given exit statuses (copy: 153 is the file size limit,
/// `ln`, `rm`: 0 is success) and returns the chat error and the executed
/// commands.
async fn sudo_backup_error(
    steps: (StepExit, StepExit, StepExit),
) -> (serde_json::Value, Vec<String>) {
    sudo_backup_error_in(steps, false).await
}

/// Like [`sudo_backup_error`]; with `backup_is_dir` the backup name is a
/// directory once `ln` has run, so the link lands inside it as a stray entry.
async fn sudo_backup_error_in(
    (cp_exit, ln_exit, rm_exit): (StepExit, StepExit, StepExit),
    backup_is_dir: bool,
) -> (serde_json::Value, Vec<String>) {
    let path = "/etc/grows";
    let sftp = MockSftpSession::new()
        .with_file(path, vec![0u8; 8])
        .with_permission_denied(path)
        // The SFTP backup read is denied, so the write reaches the sudo copy.
        .with_read_failure_after(path, 0);
    let sftp = if backup_is_dir {
        sftp.with_lstat_prefix(format!("{path}.smartssh-backup-"), true, false)
    } else {
        sftp
    };
    let step = |exit: StepExit, stderr: &str| CommandOutput {
        stdout: Vec::new(),
        stderr: stderr.as_bytes().to_vec(),
        exit_code: (exit.0 != i32::MIN).then_some(exit.0),
        truncated: false,
    };
    let transport = MockSshTransport::default()
        .with_prefix_response(
            "/bin/sh -c 'smart_ssh_run() { sudo -S sh -c '\\''ulimit -f ",
            step(cp_exit, "cp: failed"),
        )
        .with_prefix_response(
            "/bin/sh -c 'smart_ssh_run() { sudo -S sh -c '\\''b=$3; ",
            step(ln_exit, "ln: failed"),
        )
        // The removal of the copy and its directory, then of a stray link.
        .with_prefix_response(
            "/bin/sh -c 'smart_ssh_run() { sudo -S sh -c '\\''[ -e ",
            step(rm_exit, "rm: connection lost"),
        )
        .with_prefix_response(
            "/bin/sh -c 'smart_ssh_run() { sudo -S rm -f -- ",
            step(rm_exit, "rm: connection lost"),
        );
    let executed = transport.executed_handle();
    let mut session = session_allowing_all(transport);
    session.set_sudo_password_for_tests(Some(secrecy::SecretString::from("hunter2".to_string())));
    let (session, _rx) = observed(session);
    session.set_sftp_for_tests(Box::new(sftp.clone())).await;
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    tokio::join!(
        propose(
            &session,
            AiAction::WriteRemoteFile {
                path: path.to_string(),
                content: "new".to_string(),
            },
            ActionOrigin::Internal,
            &emitter,
            &confirmations,
            Uuid::new_v4(),
        ),
        approve_first_proposed_action(&emitter, &confirmations)
    );
    let errors: Vec<serde_json::Value> = emitter
        .events
        .lock()
        .unwrap()
        .iter()
        .filter(|(name, _)| name == crate::event_names::CHAT_ERROR)
        .map(|(_, payload)| payload.clone())
        .collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    let commands = executed.lock().unwrap().clone();
    (errors[0].clone(), commands)
}

/// Issue #2365: the leftover paths of a chat error, from the structured field.
fn leftover_paths(error: &serde_json::Value) -> Vec<String> {
    error["leftoverPaths"]
        .as_array()
        .map(|a| a.iter().map(|p| p.as_str().unwrap().to_owned()).collect())
        .unwrap_or_default()
}

/// Issue #2365: a limit hit whose removal of the partial copy fails keeps the
/// size-limit code and names the leftover file as a structured value.
#[tokio::test]
async fn test_sudo_backup_limit_hit_with_failed_removal_names_the_leftover() {
    let (error, commands) = sudo_backup_error((StepExit(153), StepExit(0), StepExit(1))).await;
    assert_eq!(error["code"], "SSH_SFTP_BACKUP_SIZE_MISMATCH", "{error}");
    let paths = leftover_paths(&error);
    assert_eq!(paths.len(), 2, "copy and its directory: {error}");
    assert!(
        paths[0].starts_with("/etc/grows.smartssh-backup-") && paths[0].starts_with(&paths[1]),
        "{paths:?}"
    );
    assert!(
        commands.iter().any(|c| c.contains("rm -f --")),
        "{commands:?}"
    );
}

/// Issue #2029: a copy step that refuses a source with an access control list
/// (status 97) ends the write with an error that says so, without link or
/// write, and the copy and its directory are still removed.
#[tokio::test]
async fn test_sudo_backup_refused_acl_is_reported_and_cleaned_up() {
    let (error, commands) = sudo_backup_error((StepExit(97), StepExit(0), StepExit(0))).await;
    let message = error["message"].as_str().unwrap();
    assert!(message.contains("access control list"), "{error}");
    assert!(leftover_paths(&error).is_empty(), "{error}");
    assert!(
        !commands
            .iter()
            .any(|c| c.contains("sudo -S install") || c.contains("sudo -S sh -c '\\''b=$3; ")),
        "{commands:?}"
    );
    assert!(
        commands
            .iter()
            .any(|c| c.contains("sudo -S sh -c '\\''[ -e ")),
        "{commands:?}"
    );
}

/// Issue #2365: a limit hit whose partial copy was removed gives the plain
/// size-limit error, without leftover paths.
#[tokio::test]
async fn test_sudo_backup_limit_hit_with_removed_copy_keeps_the_size_error() {
    let (error, _) = sudo_backup_error((StepExit(153), StepExit(0), StepExit(0))).await;
    assert_eq!(error["code"], "SSH_SFTP_BACKUP_SIZE_MISMATCH", "{error}");
    let message = error["message"].as_str().unwrap();
    assert!(
        message.contains("larger than its reported size"),
        "{message}"
    );
    assert!(error.get("leftoverPaths").is_none(), "{error}");
}

/// Issue #2365: the copy succeeded, the link fails and so does the removal of
/// the copy: the link error keeps its code and the copy is named.
#[tokio::test]
async fn test_sudo_backup_link_failure_with_failed_removal_names_the_copy() {
    let (error, _) = sudo_backup_error((StepExit(0), StepExit(1), StepExit(1))).await;
    let paths = leftover_paths(&error);
    assert_eq!(paths.len(), 2, "{error}");
    assert!(
        paths[0].starts_with("/etc/grows.smartssh-backup-"),
        "{paths:?}"
    );
    assert_ne!(error["code"], "SSH_SFTP_BACKUP_SIZE_MISMATCH", "{error}");
    assert!(error["code"].is_string(), "{error}");
}

/// Issue #2365: a copy failure other than the size limit with a failed removal
/// names the leftover too.
#[tokio::test]
async fn test_sudo_backup_other_copy_failure_with_failed_removal_names_the_leftover() {
    let (error, _) = sudo_backup_error((StepExit(1), StepExit(0), StepExit(1))).await;
    assert_eq!(leftover_paths(&error).len(), 2, "{error}");
    assert_ne!(error["code"], "SSH_SFTP_BACKUP_SIZE_MISMATCH", "{error}");
}

/// Issue #2365: a failed copy whose removal works names nothing.
#[tokio::test]
async fn test_sudo_backup_copy_failure_with_removed_copy_names_nothing() {
    let (error, _) = sudo_backup_error((StepExit(1), StepExit(0), StepExit(0))).await;
    assert!(error.get("leftoverPaths").is_none(), "{error}");
}

/// Issue #2365: `ln` linked into a directory at the backup name and both
/// removals fail: the copy and the stray entry inside the directory are
/// both named.
#[tokio::test]
async fn test_sudo_backup_stray_link_with_failed_removals_names_both_entries() {
    let (error, _) = sudo_backup_error_in((StepExit(0), StepExit(0), StepExit(1)), true).await;
    let paths = leftover_paths(&error);
    assert_eq!(paths.len(), 3, "{error}");
    let name = paths[0].rsplit('/').next().unwrap();
    let backup = paths[1].rsplit_once('.').unwrap().0;
    assert_eq!(paths[2], format!("{backup}/{name}"), "{paths:?}");
}

/// Issue #2029: if `mkdir` finds something at the directory name (exit 154),
/// the write stops before any link, removal or privileged write, and nothing
/// is cleaned up, so the existing entry stays.
#[tokio::test]
async fn test_sudo_backup_existing_private_dir_name_fails_closed_without_cleanup() {
    let (error, commands) = sudo_backup_error((StepExit(154), StepExit(0), StepExit(0))).await;
    assert!(error.get("leftoverPaths").is_none(), "{error}");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("private directory"),
        "{error}"
    );
    for forbidden in ["ln -n", "rm -f", "rmdir", "install"] {
        assert!(
            !commands.iter().any(|c| c.contains(forbidden)),
            "{forbidden}: {commands:?}"
        );
    }
}

/// Issue #2029: if the directory that `mkdir` created is not owned by root any
/// more when the script enters it (exit 155), the write stops and nothing is
/// cleaned up, so no step acts on the foreign directory.
#[tokio::test]
async fn test_sudo_backup_replaced_private_dir_fails_closed_without_cleanup() {
    let (error, commands) = sudo_backup_error((StepExit(155), StepExit(0), StepExit(0))).await;
    assert!(error.get("leftoverPaths").is_none(), "{error}");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("not as it was just created"),
        "{error}"
    );
    for forbidden in ["ln -n", "rm -f", "rmdir", "install"] {
        assert!(
            !commands.iter().any(|c| c.contains(forbidden)),
            "{forbidden}: {commands:?}"
        );
    }
}

/// Issue #2032: an `ln` without an exit status may have linked inside a
/// directory; when the removals fail too, the possible stray entry is named
/// next to the copy and its directory.
#[tokio::test]
async fn test_sudo_backup_ln_with_unknown_result_and_failed_removals_names_the_stray() {
    let (error, _) = sudo_backup_error((StepExit(0), StepExit::UNKNOWN, StepExit(1))).await;
    let paths = leftover_paths(&error);
    assert_eq!(paths.len(), 3, "{error}");
    let name = paths[0].rsplit('/').next().unwrap();
    let backup = paths[1].rsplit_once('.').unwrap().0;
    assert_eq!(paths[2], format!("{backup}/{name}"), "{paths:?}");
}
