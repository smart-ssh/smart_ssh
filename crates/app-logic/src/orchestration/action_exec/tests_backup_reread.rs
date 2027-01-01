//! Issue #1790: the content check of the backup before an AI file write
//! (re-read by path, attribute check, handle support); Spec 0020 §4.2.4.

use std::time::Duration;

use ssh_manager_core::ssh::mock::MockSftpSession;

use crate::activity::ActivityEventKind;
use crate::events::TestEmitter;

use super::super::test_support::*;
use super::tests_activity::{
    assert_failed_backup_left_nothing, confirmed_write, observed, propose, run_confirmed_write,
    run_confirmed_write_with_sudo, session_allowing_all, sha256_of,
};
use super::*;

/// Issue #1790: with handle support all chunks of the copy come from one open
/// file, byte for byte; the by-path reads are only the re-read that checks
/// the content afterwards.
#[tokio::test]
async fn test_backup_through_one_handle_is_exact_and_rereads_the_path() {
    let path = "/home/deploy/handle.bin";
    let original: Vec<u8> = (0..(2 * 256 * 1024 + 123))
        .map(|i| (i % 251) as u8)
        .collect();
    let sftp = MockSftpSession::new()
        .with_file(path, original.clone())
        .with_read_handles();
    let (backup, before) = confirmed_write(&sftp, path, false).await;
    let backup = backup.expect("backup path");
    assert_eq!(sftp.file_content(&backup), Some(original.clone()));
    assert_eq!(before, Some(sha256_of(&original)));
    let calls = sftp.calls();
    assert_eq!(
        calls.iter().filter(|c| c.starts_with("open_read ")).count(),
        1,
        "{calls:?}"
    );
    let handle_reads = calls
        .iter()
        .filter(|c| c.starts_with("handle_read_range"))
        .count();
    let path_reads = calls
        .iter()
        .filter(|c| c.starts_with("read_range "))
        .count();
    // Three chunks plus the probe byte, each once through the handle and once
    // by path (the re-read).
    assert_eq!(handle_reads, 4, "{calls:?}");
    assert_eq!(path_reads, 4, "{calls:?}");
}

/// Runs a confirmed write and returns the single chat error it ended with.
async fn failed_write_error(sftp: &MockSftpSession, path: &str) -> serde_json::Value {
    single_chat_error(&run_confirmed_write(sftp, path).await)
}

fn single_chat_error(emitter: &crate::events::TestEmitter) -> serde_json::Value {
    let errors: Vec<serde_json::Value> = emitter
        .events
        .lock()
        .unwrap()
        .iter()
        .filter(|(name, _)| name == crate::event_names::CHAT_ERROR)
        .map(|(_, payload)| payload.clone())
        .collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    errors[0].clone()
}

/// Issue #1790: a file replaced during the copy by one with the same size,
/// modification time, mode and owner is caught by the content check, with or
/// without handle support: no write, no backup left, and the chat error names
/// the cause without any file content.
#[tokio::test]
async fn test_backup_detects_a_replacement_with_identical_attributes() {
    let len = 2 * 256 * 1024 + 5;
    for handles in [false, true] {
        let path = "/home/deploy/swapped.bin";
        let mut sftp = MockSftpSession::new().with_file(path, vec![b'a'; len]);
        if handles {
            sftp = sftp.with_read_handles();
        }
        let sftp = sftp.with_same_mtime_replacement_after_reads(path, 1, vec![b'b'; len]);
        let error = failed_write_error(&sftp, path).await;
        let message = error["message"].as_str().unwrap();
        assert!(
            message.contains("changed while it was being backed up"),
            "{message}"
        );
        assert_eq!(error["code"], "SSH_SFTP_BACKUP_CHANGED", "{error}");
        assert!(
            !message.contains("aaaa") && !message.contains("bbbb"),
            "{message}"
        );
        assert_eq!(sftp.file_content(path), Some(vec![b'b'; len]));
        assert_failed_backup_left_nothing(&sftp);
    }
}

/// Issue #1790: the same when the server reports no modification time.
#[tokio::test]
async fn test_backup_detects_a_replacement_without_modification_time() {
    let len = 2 * 256 * 1024 + 5;
    for handles in [false, true] {
        let path = "/home/deploy/no-mtime.bin";
        let mut sftp = MockSftpSession::new()
            .with_file(path, vec![1u8; len])
            .without_modified_time(path);
        if handles {
            sftp = sftp.with_read_handles();
        }
        let sftp = sftp.with_same_mtime_replacement_after_reads(path, 1, vec![2u8; len]);
        run_confirmed_write(&sftp, path).await;
        assert_eq!(sftp.file_content(path), Some(vec![2u8; len]));
        assert_failed_backup_left_nothing(&sftp);
    }
}

/// Issue #1790: a same-size rewrite of the file itself (all attributes
/// unchanged, as within the same second) is caught as well.
#[tokio::test]
async fn test_backup_detects_a_same_size_in_place_change() {
    let len = 2 * 256 * 1024 + 5;
    for handles in [false, true] {
        let path = "/home/deploy/rewritten.bin";
        let mut sftp = MockSftpSession::new().with_file(path, vec![1u8; len]);
        if handles {
            sftp = sftp.with_read_handles();
        }
        let sftp = sftp.with_in_place_change_after_reads(path, 1, vec![2u8; len]);
        run_confirmed_write(&sftp, path).await;
        assert_eq!(sftp.file_content(path), Some(vec![2u8; len]));
        assert_failed_backup_left_nothing(&sftp);
    }
}

/// Asserts that a failed re-read is not reported as "changed while backed
/// up" and that the message carries no file content.
fn assert_reread_error_reported_as_is(error: &serde_json::Value, content_marker: &str) {
    assert_ne!(error["code"], "SSH_SFTP_BACKUP_CHANGED", "{error}");
    let message = error["message"].as_str().unwrap();
    assert!(!message.contains("changed while"), "{message}");
    assert!(!message.contains(content_marker), "{message}");
}

/// Issue #1790: when the re-read itself fails with a permission error (on its
/// first chunk, a later chunk or the probe byte), the copy fails closed as
/// "could not be checked": no sudo fallback starts even though it is announced
/// and a password is stored, and nothing is written.
#[tokio::test]
async fn test_backup_fails_when_the_reread_fails() {
    // 300 KiB: two chunks plus the probe byte per pass. Without handles the
    // copy's three by-path reads count towards the budget first.
    for handles in [false, true] {
        for (reread_reads_ok, label) in [(0, "first chunk"), (1, "later chunk"), (2, "probe")] {
            let path = "/home/deploy/reread.bin";
            let mut sftp = MockSftpSession::new().with_file(path, vec![b'q'; 300 * 1024]);
            let budget = if handles {
                sftp = sftp.with_read_handles();
                reread_reads_ok
            } else {
                3 + reread_reads_ok
            };
            let sftp = sftp.with_read_failure_after(path, budget);
            let (emitter, commands) = run_confirmed_write_with_sudo(&sftp, path).await;
            let error = single_chat_error(&emitter);
            let case = format!("handles={handles}, {label}");
            assert!(
                commands.is_empty(),
                "{case}: no sudo fallback: {commands:?}"
            );
            assert_eq!(error["code"], "SSH_SFTP_BACKUP_CHANGED", "{case}: {error}");
            let message = error["message"].as_str().unwrap();
            assert!(
                message.contains("could not be checked"),
                "{case}: {message}"
            );
            assert!(!message.contains("qqqq"), "{case}: {message}");
            assert_eq!(sftp.file_content(path), Some(vec![b'q'; 300 * 1024]));
            assert_failed_backup_left_nothing(&sftp);
        }
    }
}

/// Issue #1790: a permission error of the attribute check after the copy,
/// with the content unchanged, fails closed as well: "could not be checked",
/// no sudo fallback, nothing written, with and without handle support.
#[tokio::test]
async fn test_backup_unverifiable_attributes_after_the_copy_fail_closed() {
    for handles in [false, true] {
        let path = "/home/deploy/unverified.bin";
        let mut sftp = MockSftpSession::new().with_file(path, vec![7u8; 1000]);
        // Stats of `path`: the write flow, then (without handles only) the
        // backup before the copy; the one after the copy is denied.
        let allowed = if handles { 1 } else { 2 };
        if handles {
            sftp = sftp.with_read_handles();
        }
        let sftp = sftp.with_stat_permission_denied_after(path, allowed);
        let (emitter, commands) = run_confirmed_write_with_sudo(&sftp, path).await;
        let error = single_chat_error(&emitter);
        assert!(commands.is_empty(), "no sudo fallback: {commands:?}");
        assert_eq!(error["code"], "SSH_SFTP_BACKUP_CHANGED", "{error}");
        let message = error["message"].as_str().unwrap();
        assert!(message.contains("could not be checked"), "{message}");
        assert_eq!(sftp.file_content(path), Some(vec![7u8; 1000]));
        assert_failed_backup_left_nothing(&sftp);
    }
}

/// Issue #1790: a re-read that fails with an error that is no permission
/// error (so the sudo fallback does not apply) fails the copy closed as well,
/// and the chat shows that error.
#[tokio::test]
async fn test_backup_fails_when_the_reread_fails_without_permission_error() {
    let path = "/home/deploy/reread-io.bin";
    let sftp = MockSftpSession::new()
        .with_file(path, vec![b'q'; 300 * 1024])
        .with_read_handles()
        .with_read_error_after(path, 0);
    let error = failed_write_error(&sftp, path).await;
    assert_failed_backup_left_nothing(&sftp);
    assert_reread_error_reported_as_is(&error, "qqqq");
    assert!(
        error["message"].as_str().unwrap().contains("read failed"),
        "{error}"
    );
}

/// Issue #1790: a change that happens only after the re-read has read the
/// last of the content (the new file has other bytes but the same size, and a
/// new modification time) is caught by the attribute check, which therefore
/// has to run after the re-read, with or without handle support.
#[tokio::test]
async fn test_backup_attribute_check_runs_after_the_reread() {
    for handles in [false, true] {
        let path = "/home/deploy/late.bin";
        let mut sftp = MockSftpSession::new().with_file(path, vec![b'a'; 1000]);
        if handles {
            sftp = sftp.with_read_handles();
        }
        // Reads 1 and 2 (chunk, probe) are the copy; read 3 is the re-read's
        // chunk; the swap happens before its probe read (4), which is empty
        // for old and new file alike.
        let sftp = sftp.with_replacement_after_reads(path, 3, vec![b'b'; 1000]);
        let error = failed_write_error(&sftp, path).await;
        assert_eq!(error["code"], "SSH_SFTP_BACKUP_CHANGED", "{error}");
        assert_eq!(sftp.file_content(path), Some(vec![b'b'; 1000]));
        assert_failed_backup_left_nothing(&sftp);
    }
}

/// Issue #1790: a content mismatch that the re-read already found is not
/// hidden by a permission error of the attribute check that follows: the
/// write ends as "changed while backed up" and the sudo fallback (announced,
/// password stored) does not start.
#[tokio::test]
async fn test_backup_content_mismatch_wins_over_a_permission_error_after_the_copy() {
    let len = 2 * 256 * 1024 + 5;
    for handles in [false, true] {
        let path = "/home/deploy/mismatch.bin";
        let mut sftp = MockSftpSession::new().with_file(path, vec![1u8; len]);
        // Stats of `path`: the write flow, then (without handles only) the
        // backup before the copy; the one after the copy is denied.
        let allowed = if handles { 1 } else { 2 };
        if handles {
            sftp = sftp.with_read_handles();
        }
        let sftp = sftp
            .with_in_place_change_after_reads(path, 1, vec![2u8; len])
            .with_stat_permission_denied_after(path, allowed);
        let (emitter, commands) = run_confirmed_write_with_sudo(&sftp, path).await;
        let error = single_chat_error(&emitter);
        assert!(commands.is_empty(), "no sudo fallback: {commands:?}");
        assert_eq!(error["code"], "SSH_SFTP_BACKUP_CHANGED", "{error}");
        let message = error["message"].as_str().unwrap();
        assert!(
            message.contains("changed while it was being backed up"),
            "{message}"
        );
        assert_eq!(sftp.file_content(path), Some(vec![2u8; len]));
        assert_failed_backup_left_nothing(&sftp);
    }
}

/// Issue #2031: a `stat` that fails with something other than "no such file"
/// also stops a write that needs no sudo: the existing file is not
/// overwritten without a backup. The write is recorded as failed, and the
/// `path` field of the error is redacted.
#[tokio::test]
async fn test_regular_write_stops_when_the_target_cannot_be_checked() {
    for denied in [false, true] {
        let path = "/home/deploy/AKIAIOSFODNN7EXAMPLE.conf";
        let sftp = MockSftpSession::new().with_file(path, b"old".to_vec());
        let sftp = if denied {
            sftp.with_stat_permission_denied_after(path, 0)
        } else {
            sftp.with_stat_failure_after(path, 0)
        };
        let (session, events) = observed(session_allowing_all(MockSshTransport::default()));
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
        let error = single_chat_error(&emitter);
        assert_eq!(error["code"], "SSH_SFTP_EXISTENCE_UNKNOWN", "{error}");
        let shown = error["path"].as_str().unwrap();
        assert!(
            shown.contains("[REDACTED]") && !shown.contains("AKIA"),
            "{error}"
        );
        let recorded = std::iter::from_fn(|| events.recv_timeout(Duration::from_secs(10)).ok())
            .find_map(|event| match event.kind {
                ActivityEventKind::FileWriteFailed { error_code, .. } => Some(error_code),
                _ => None,
            });
        assert_eq!(recorded.as_deref(), Some("SSH_SFTP_EXISTENCE_UNKNOWN"));
        assert_eq!(sftp.file_content(path), Some(b"old".to_vec()));
        // Nothing was read, copied or written: the `stat` is the last request.
        let calls = sftp.calls();
        assert_eq!(calls.last(), Some(&format!("stat {path}")), "{calls:?}");
        assert_eq!(sftp.paths(), vec![path.to_string()]);
    }
}
