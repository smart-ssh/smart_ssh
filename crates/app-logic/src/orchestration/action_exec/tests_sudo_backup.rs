//! Tests for the privileged backup of the sudo write fallback (Spec 0020,
//! 4.3, issue #1787): the link to the backup name and its checks over SFTP.

use ssh_manager_core::ai::AiEvent;
use ssh_manager_core::ssh::mock::{lstat_entry, MockSftpSession};
use ssh_manager_core::ssh::RemoteEntry;

use crate::events::TestEmitter;
use crate::orchestration::run_chat_turn;

use super::super::test_support::*;
use super::*;

/// Result of [`sudo_write_with_lstat`]: the sudo commands issued and the
/// messages of the chat errors shown.
struct SudoWriteRun {
    commands: Vec<String>,
    errors: Vec<String>,
    /// The whole `chat-error` payloads.
    error_payloads: Vec<serde_json::Value>,
    /// The content of the target afterwards.
    target: Option<Vec<u8>>,
}

/// Issue #1787: runs one confirmed sudo-fallback write on a server whose `ln`
/// succeeds (it has no `-T`, so it also "links" into a directory) and whose
/// SFTP `lstat` answers by `with_lstat`.
async fn sudo_write_with_lstat(
    with_lstat: impl FnOnce(MockSftpSession, &str) -> MockSftpSession,
) -> SudoWriteRun {
    sudo_write_with_ln(Some(output("")), with_lstat).await
}

/// Like [`sudo_write_with_lstat`], with `ln` answering `ln_output`; `None`
/// stands for a transport error (no answer at all).
async fn sudo_write_with_ln(
    ln_output: Option<ssh_manager_core::ssh::CommandOutput>,
    with_lstat: impl FnOnce(MockSftpSession, &str) -> MockSftpSession,
) -> SudoWriteRun {
    let path = "/etc/nginx/nginx.conf";
    let mut transport = MockSshTransport::default()
        .with_prefix_response(
            "/bin/sh -c 'smart_ssh_run() { sudo -S sh -c '\\''ulimit -f ",
            output(""),
        )
        .with_prefix_response(
            "/bin/sh -c 'smart_ssh_run() { sudo -S rm -f -- ",
            output(""),
        )
        .with_prefix_response(
            "/bin/sh -c 'smart_ssh_run() { sudo -S install -m ",
            output(""),
        );
    if let Some(ln_output) = ln_output {
        transport = transport
            .with_prefix_response("/bin/sh -c 'smart_ssh_run() { sudo -S ln -n -- ", ln_output);
    }
    let stdin_calls = transport.stdin_calls_handle();
    let mut session = test_session_allowing_everything(
        vec![
            AiEvent::ActionProposed(AiAction::WriteRemoteFile {
                path: path.to_string(),
                content: "neue config".to_string(),
            }),
            AiEvent::Done,
        ],
        transport,
    );
    session.set_sudo_password_for_tests(Some(secrecy::SecretString::from("hunter2".to_string())));
    let mock_sftp = with_lstat(
        MockSftpSession::new()
            .with_file(path, b"alte config".to_vec())
            .with_permission_denied(path),
        path,
    );
    session
        .set_sftp_for_tests(Box::new(mock_sftp.clone()))
        .await;
    let emitter = TestEmitter::default();
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();
    let turn = run_chat_turn(
        &session,
        Uuid::new_v4(),
        &emitter,
        &profile_store,
        &confirmations,
    );
    let responder = approve_first_proposed_action(&emitter, &confirmations);
    tokio::join!(turn, responder);
    let commands = stdin_calls
        .lock()
        .unwrap()
        .iter()
        .map(|(cmd, _)| under_posix_sh_inner(cmd))
        .collect();
    let error_payloads: Vec<serde_json::Value> = emitter
        .events
        .lock()
        .unwrap()
        .iter()
        .filter(|(name, _)| name == crate::event_names::CHAT_ERROR)
        .map(|(_, payload)| payload.clone())
        .collect();
    let errors = error_payloads
        .iter()
        .map(|p| p["message"].as_str().unwrap_or_default().to_string())
        .collect();
    SudoWriteRun {
        commands,
        errors,
        error_payloads,
        target: mock_sftp.file_content(path),
    }
}

/// The sudo commands of a write where `lstat` of the backup name reports
/// `backup_kind` (`is_dir`, `is_symlink`) once `ln` has run.
async fn sudo_write_with_backup_kind(backup_kind: (bool, bool)) -> Vec<String> {
    let (is_dir, is_symlink) = backup_kind;
    sudo_write_with_lstat(|sftp, path| {
        sftp.with_lstat_prefix(format!("{path}.smartssh-backup-"), is_dir, is_symlink)
    })
    .await
    .commands
}

/// Backup name (absent before `ln`, then `backup`) and sibling (`sibling`)
/// as `lstat` reports them; `None` for the backup stands for an `lstat` error
/// after `ln`.
fn lstat_backup_and_sibling(
    sftp: MockSftpSession,
    path: &str,
    backup: Option<fn(RemoteEntry) -> RemoteEntry>,
    sibling: fn(RemoteEntry) -> RemoteEntry,
) -> MockSftpSession {
    let prefix = format!("{path}.smartssh-backup-");
    let backup_seen = std::sync::atomic::AtomicBool::new(false);
    sftp.with_lstat_rule(move |p| {
        let name = p.strip_prefix(prefix.as_str())?;
        let base = lstat_entry(p, false, false);
        if name.contains('.') {
            return Some(Ok(sibling(base)));
        }
        if !backup_seen.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return Some(Err(SshError::ChannelError("no such file".into())));
        }
        Some(match backup {
            Some(f) => Ok(f(base)),
            None => Err(SshError::ChannelError("lstat refused".into())),
        })
    })
}

fn assert_backup_refused(run: &SudoWriteRun, message_part: &str) {
    assert!(
        !run.commands
            .iter()
            .any(|c| c.starts_with("sudo -S install")),
        "{:?}",
        run.commands
    );
    assert_eq!(run.errors.len(), 1, "{:?}", run.errors);
    assert!(run.errors[0].contains(message_part), "{:?}", run.errors);
    let rms: Vec<&String> = run
        .commands
        .iter()
        .filter(|c| c.starts_with("sudo -S rm -f -- "))
        .collect();
    assert_eq!(rms.len(), 2, "sibling and stray link removed: {rms:?}");
}

/// Issue #1787: if `lstat` of the backup name fails after `ln`, a directory
/// cannot be ruled out; no `install`, the sibling and a possible stray link
/// are removed, and the error names the cause.
#[tokio::test]
async fn test_sudo_fallback_backup_lstat_error_fails_closed() {
    let run =
        sudo_write_with_lstat(|sftp, path| lstat_backup_and_sibling(sftp, path, None, |e| e)).await;
    assert_backup_refused(&run, "could not verify");
    assert!(run.errors[0].contains("lstat refused"), "{:?}", run.errors);
}

/// Issue #1787: a server that omits the file type must not let a directory
/// pass as a regular file.
#[tokio::test]
async fn test_sudo_fallback_backup_without_a_reported_type_fails_closed() {
    let run = sudo_write_with_lstat(|sftp, path| {
        lstat_backup_and_sibling(
            sftp,
            path,
            Some(|mut e| {
                e.is_regular_file = None;
                e
            }),
            |e| e,
        )
    })
    .await;
    assert_backup_refused(&run, "not a regular file");
}

/// Issue #1787: a regular file at the backup name that is not the link just
/// made (here: another size than the sibling) fails the write.
#[tokio::test]
async fn test_sudo_fallback_backup_that_is_not_the_new_link_fails_closed() {
    let run = sudo_write_with_lstat(|sftp, path| {
        lstat_backup_and_sibling(
            sftp,
            path,
            Some(|mut e| {
                e.size = 7;
                e
            }),
            |e| e,
        )
    })
    .await;
    assert_backup_refused(&run, "not the backup copy that was just made");
}

/// Issue #2032: a server that reports no size for either entry must not let
/// the check pass because both sizes read as 0.
#[tokio::test]
async fn test_sudo_fallback_backup_with_no_size_on_either_side_fails_closed() {
    let run = sudo_write_with_lstat(|sftp, path| {
        lstat_backup_and_sibling(
            sftp,
            path,
            Some(|mut e| {
                e.size = 0;
                e.size_reported = false;
                e
            }),
            |mut e| {
                e.size = 0;
                e.size_reported = false;
                e
            },
        )
    })
    .await;
    assert_backup_refused(&run, "not the backup copy that was just made");
}

/// Issue #2032: a size reported on one side only fails as well.
#[tokio::test]
async fn test_sudo_fallback_backup_with_no_size_on_one_side_fails_closed() {
    let run = sudo_write_with_lstat(|sftp, path| {
        lstat_backup_and_sibling(
            sftp,
            path,
            Some(|mut e| {
                e.size_reported = false;
                e
            }),
            |e| e,
        )
    })
    .await;
    assert_backup_refused(&run, "not the backup copy that was just made");
}

/// Issue #2032: a size missing on the intermediate copy only fails as well.
#[tokio::test]
async fn test_sudo_fallback_backup_with_no_size_on_the_copy_fails_closed() {
    let run = sudo_write_with_lstat(|sftp, path| {
        lstat_backup_and_sibling(sftp, path, Some(|e| e), |mut e| {
            e.size_reported = false;
            e
        })
    })
    .await;
    assert_backup_refused(&run, "not the backup copy that was just made");
}

/// `lstat` finds nothing at the backup name (before and after `ln`).
fn backup_name_absent(sftp: MockSftpSession, path: &str) -> MockSftpSession {
    let prefix = format!("{path}.smartssh-backup-");
    sftp.with_lstat_rule(move |p| {
        p.starts_with(&prefix)
            .then(|| Err(SshError::ChannelError("no such file".into())))
    })
}

/// Issue #2032: an `ln` whose result is unknown (transport error, or no exit
/// status) may have linked inside a directory at the backup name, so the
/// possible stray entry is removed too.
#[tokio::test]
async fn test_sudo_fallback_ln_with_unknown_result_removes_the_possible_stray_link() {
    let mut no_status = output("");
    no_status.exit_code = None;
    for ln_output in [None, Some(no_status)] {
        let run = sudo_write_with_ln(ln_output, backup_name_absent).await;
        let rms = run
            .commands
            .iter()
            .filter(|c| c.starts_with("sudo -S rm -f -- "))
            .count();
        assert_eq!(
            rms, 2,
            "sibling and possible stray removed: {:?}",
            run.commands
        );
        assert!(
            !run.commands
                .iter()
                .any(|c| c.starts_with("sudo -S install")),
            "{:?}",
            run.commands
        );
    }
}

/// Issue #2032: an `ln` that definitely failed (non-zero exit) placed
/// nothing, so only the sibling is removed.
#[tokio::test]
async fn test_sudo_fallback_ln_with_non_zero_exit_removes_only_the_sibling() {
    let mut failed = output("");
    failed.exit_code = Some(1);
    let run = sudo_write_with_ln(Some(failed), backup_name_absent).await;
    let rms = run
        .commands
        .iter()
        .filter(|c| c.starts_with("sudo -S rm -f -- "))
        .count();
    assert_eq!(rms, 1, "{:?}", run.commands);
}

/// Issue #1787: a name that already exists before `ln` fails the write
/// without running `ln` at all.
#[tokio::test]
async fn test_sudo_fallback_backup_name_present_before_ln_fails_without_ln() {
    let run = sudo_write_with_lstat(|sftp, path| {
        let prefix = format!("{path}.smartssh-backup-");
        sftp.with_lstat_rule(move |p| {
            p.starts_with(&prefix)
                .then(|| Ok(lstat_entry(p, true, false)))
        })
    })
    .await;
    assert!(
        !run.commands.iter().any(|c| c.starts_with("sudo -S ln ")),
        "{:?}",
        run.commands
    );
    assert!(
        !run.commands
            .iter()
            .any(|c| c.starts_with("sudo -S install")),
        "{:?}",
        run.commands
    );
    assert_eq!(run.errors.len(), 1, "{:?}", run.errors);
    assert!(run.errors[0].contains("already exists"), "{:?}", run.errors);
}

/// Issue #1787: without `ln -T` the backup is made with plain `ln -n`, and a
/// regular file at the backup name lets the write go on.
#[tokio::test]
async fn test_sudo_fallback_backup_without_ln_t_succeeds_for_a_regular_file() {
    let calls = sudo_write_with_lstat(|sftp, path| {
        lstat_backup_and_sibling(sftp, path, Some(|e| e), |e| e)
    })
    .await
    .commands;
    let ln = calls.iter().find(|c| c.starts_with("sudo -S ln ")).unwrap();
    assert!(
        ln.starts_with("sudo -S ln -n -- '") && !ln.contains("-nT"),
        "{ln}"
    );
    assert!(
        calls.iter().any(|c| c.starts_with("sudo -S install")),
        "{calls:?}"
    );
    let rms = calls
        .iter()
        .filter(|c| c.starts_with("sudo -S rm -f -- "))
        .count();
    assert_eq!(rms, 1, "only the sibling is removed: {calls:?}");
}

/// Issue #1787: `ln` runs without `-T`, so a directory at the backup name that
/// appears after the free-name check, or that the check cannot see, receives
/// the link; the write fails before `install` and the link inside the
/// directory is removed along with the sibling.
#[tokio::test]
async fn test_sudo_fallback_backup_into_a_directory_fails_and_removes_the_stray_link() {
    let calls = sudo_write_with_backup_kind((true, false)).await;
    let cp = calls
        .iter()
        .find(|c| c.starts_with("sudo -S sh -c 'ulimit -f "))
        .unwrap();
    let tmp = cp.rsplit(' ').next().unwrap().trim_matches('\'');
    let name = tmp.rsplit('/').next().unwrap();
    assert!(
        calls.iter().any(|c| c.starts_with("sudo -S rm -f -- ")
            && c.contains(tmp)
            && !c.contains(&format!("/{name}/"))),
        "sibling removed: {calls:?}"
    );
    let backup = tmp.rsplit_once('.').unwrap().0;
    assert!(
        calls
            .iter()
            .any(|c| c == &format!("sudo -S rm -f -- '{backup}/{name}'")),
        "stray link inside the directory removed: {calls:?}"
    );
    assert!(
        !calls.iter().any(|c| c.starts_with("sudo -S install")),
        "{calls:?}"
    );
}

/// Issue #1787: with a regular sibling, a directory or symlink at the backup
/// name is refused by the type check itself.
#[tokio::test]
async fn test_sudo_fallback_backup_name_not_a_regular_file_fails_closed() {
    for (is_dir, is_symlink) in [(true, false), (false, true)] {
        let run = sudo_write_with_lstat(|sftp, path| {
            let prefix = format!("{path}.smartssh-backup-");
            let seen = std::sync::atomic::AtomicBool::new(false);
            sftp.with_lstat_rule(move |p| {
                let name = p.strip_prefix(prefix.as_str())?;
                if name.contains('.') {
                    return Some(Ok(lstat_entry(p, false, false)));
                }
                if !seen.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    return Some(Err(SshError::ChannelError("no such file".into())));
                }
                Some(Ok(lstat_entry(p, is_dir, is_symlink)))
            })
        })
        .await;
        assert_backup_refused(&run, "not a regular file");
    }
}

/// Issue #1787: a backup name that differs from the sibling in one attribute,
/// or whose sibling is not a regular file or lacks an attribute, fails closed:
/// no `install`, cleanup, and the error names the cause.
async fn assert_pair_refused(
    backup: fn(RemoteEntry) -> RemoteEntry,
    sibling: fn(RemoteEntry) -> RemoteEntry,
) {
    let run = sudo_write_with_lstat(|sftp, path| {
        lstat_backup_and_sibling(sftp, path, Some(backup), sibling)
    })
    .await;
    assert_backup_refused(&run, "not the backup copy that was just made");
}

#[tokio::test]
async fn test_sudo_fallback_backup_mode_mismatch_fails_closed() {
    assert_pair_refused(
        |mut e| {
            e.permissions = 0o600;
            e
        },
        |e| e,
    )
    .await;
}

#[tokio::test]
async fn test_sudo_fallback_backup_owner_mismatch_fails_closed() {
    assert_pair_refused(
        |mut e| {
            e.uid = Some(1000);
            e
        },
        |e| e,
    )
    .await;
}

#[tokio::test]
async fn test_sudo_fallback_backup_group_mismatch_fails_closed() {
    assert_pair_refused(
        |mut e| {
            e.gid = Some(1000);
            e
        },
        |e| e,
    )
    .await;
}

#[tokio::test]
async fn test_sudo_fallback_backup_mtime_mismatch_fails_closed() {
    assert_pair_refused(
        |mut e| {
            e.modified = chrono::DateTime::from_timestamp(1_600_000_000, 0);
            e
        },
        |e| e,
    )
    .await;
}

#[tokio::test]
async fn test_sudo_fallback_backup_non_regular_sibling_fails_closed() {
    assert_pair_refused(
        |e| e,
        |mut e| {
            e.is_regular_file = Some(false);
            e
        },
    )
    .await;
}

#[tokio::test]
async fn test_sudo_fallback_backup_missing_uid_fails_closed() {
    assert_pair_refused(
        |mut e| {
            e.uid = None;
            e
        },
        |mut e| {
            e.uid = None;
            e
        },
    )
    .await;
}

#[tokio::test]
async fn test_sudo_fallback_backup_missing_gid_fails_closed() {
    assert_pair_refused(
        |mut e| {
            e.gid = None;
            e
        },
        |mut e| {
            e.gid = None;
            e
        },
    )
    .await;
}

#[tokio::test]
async fn test_sudo_fallback_backup_missing_mtime_fails_closed() {
    assert_pair_refused(
        |mut e| {
            e.modified = None;
            e
        },
        |mut e| {
            e.modified = None;
            e
        },
    )
    .await;
}

/// Issue #2031: only "no such file" means there is no target. The sudo write
/// of a new file makes no backup and installs it.
#[tokio::test]
async fn test_sudo_write_of_a_missing_target_installs_without_backup() {
    let run =
        sudo_write_with_lstat(|_, path| MockSftpSession::new().with_permission_denied(path)).await;
    assert_eq!(run.commands.len(), 1, "{:?}", run.commands);
    assert!(
        run.commands[0].contains("sudo -S install -m 644 -- "),
        "{:?}",
        run.commands
    );
    assert!(run.errors.is_empty(), "{:?}", run.errors);
}

/// Issue #2031: a `stat` of an existing target that fails with "permission
/// denied" or a transport error stops the write before any privileged command,
/// with an error that names the path.
#[tokio::test]
async fn test_sudo_write_stops_when_the_target_cannot_be_checked() {
    type Failure = fn(MockSftpSession, &str) -> MockSftpSession;
    let cases: [(&str, Failure); 2] = [
        ("stat denied", |sftp, path| {
            sftp.with_stat_permission_denied_after(path, 0)
        }),
        ("stat failed", |sftp, path| {
            sftp.with_stat_failure_after(path, 0)
        }),
    ];
    for (server_text, failure) in cases {
        let run = sudo_write_with_lstat(failure).await;
        assert!(run.commands.is_empty(), "{server_text}: {:?}", run.commands);
        assert_eq!(run.target, Some(b"alte config".to_vec()), "{server_text}");
        assert_eq!(run.error_payloads.len(), 1, "{:?}", run.errors);
        let error = &run.error_payloads[0];
        assert_eq!(error["code"], "SSH_SFTP_EXISTENCE_UNKNOWN", "{error}");
        assert_eq!(error["path"], "/etc/nginx/nginx.conf", "{error}");
        assert!(
            run.errors[0].contains("'/etc/nginx/nginx.conf'")
                && run.errors[0].contains(server_text),
            "{:?}",
            run.errors
        );
        // Spec 0039: the AI's form names the path only as the fence's source.
        let ai_text = error["aiText"].as_str().unwrap();
        assert!(ai_text.starts_with("Datei nicht geschrieben:"), "{ai_text}");
    }
}
