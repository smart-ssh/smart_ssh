//! Issue #2110: the write paths compare what they read with the reviewed base.

use super::*;
use ssh_manager_core::ssh::mock::MockSftpSession;

/// Issue #2110: the content the write path reads for its backup is
/// compared with the reviewed one right before the file is replaced: a
/// file that differs is not written, one that equals it is.
#[tokio::test]
async fn test_write_path_refuses_content_that_differs_from_the_reviewed_one() {
    use crate::orchestration::proposal_base::{FileIdentity, ProposalBase};
    let session = crate::orchestration::test_support::test_session_allowing_everything(
        vec![],
        crate::orchestration::test_support::MockSshTransport::default(),
    );
    let sftp = MockSftpSession::new().with_file("/f", b"old".to_vec());
    session.set_sftp_for_tests(Box::new(sftp.clone())).await;
    let reviewed_for = |content: &[u8]| {
        ProposalBase::File(FileIdentity {
            size: Some(content.len() as u64),
            modified: None,
            sha256: Some(sha256_hex(content)),
            location: None,
        })
    };
    let step = write_via_sftp_with_backup(
        &session,
        "/f",
        "new",
        true,
        (Some(3), None),
        &reviewed_for(b"was"),
    )
    .await;
    assert!(matches!(step, Ok(WriteStep::BaseChanged)));
    assert_eq!(sftp.file_content("/f"), Some(b"old".to_vec()));
    assert_eq!(sftp.paths(), vec!["/f".to_string()], "no backup left");
    let step = write_via_sftp_with_backup(
        &session,
        "/f",
        "new",
        true,
        (Some(3), None),
        &reviewed_for(b"old"),
    )
    .await;
    assert!(matches!(step, Ok(WriteStep::Written(_))));
    assert_eq!(sftp.file_content("/f"), Some(b"new".to_vec()));
}

/// Issue #2110: the sudo fallback compares the hash it reads before
/// copying or installing anything.
#[tokio::test]
async fn test_sudo_path_refuses_content_that_differs_from_the_reviewed_one() {
    use crate::orchestration::approval::ApprovedFileWrite;
    use crate::orchestration::outgoing::EvaluatedOutgoing;
    use crate::orchestration::proposal_base::{FileIdentity, ProposalBase};
    let session = crate::orchestration::test_support::test_session_allowing_everything(
        vec![],
        crate::orchestration::test_support::MockSshTransport::default(),
    );
    let sftp = MockSftpSession::new().with_file("/f", b"old".to_vec());
    session.set_sftp_for_tests(Box::new(sftp.clone())).await;
    let reviewed = ProposalBase::File(FileIdentity {
        size: Some(3),
        modified: None,
        sha256: Some(sha256_hex(b"was")),
        location: None,
    });
    let approval = ApprovedFileWrite::new("/f".into(), "new".into(), EvaluatedOutgoing::default());
    let step = write_via_sudo_fallback(
        &approval,
        &session,
        "/f",
        "new",
        true,
        Some(0o644),
        Some(3),
        &secrecy::SecretString::from("pw".to_string()),
        (Some(3), None),
        &reviewed,
    )
    .await;
    assert!(matches!(step, Ok(WriteStep::BaseChanged)));
    assert_eq!(
        sftp.paths(),
        vec!["/f".to_string()],
        "no copy, no temp file"
    );
}

/// Issue #2110: with no hash on the reviewed side, the sudo fallback
/// compares the `stat` size and modification time it just read, and a
/// reviewed hash it cannot confirm (unreadable now) also stops it.
#[tokio::test]
async fn test_sudo_path_compares_stat_and_refuses_an_unconfirmed_hash() {
    use crate::orchestration::approval::ApprovedFileWrite;
    use crate::orchestration::outgoing::EvaluatedOutgoing;
    use crate::orchestration::proposal_base::{FileIdentity, ProposalBase};
    let session = crate::orchestration::test_support::test_session_allowing_everything(
        vec![],
        crate::orchestration::test_support::MockSshTransport::default(),
    );
    // Not readable over SFTP: no hash can be taken now.
    let sftp = MockSftpSession::new();
    session.set_sftp_for_tests(Box::new(sftp.clone())).await;
    let approval = ApprovedFileWrite::new("/f".into(), "new".into(), EvaluatedOutgoing::default());
    let pw = secrecy::SecretString::from("pw".to_string());
    let run = |reviewed: ProposalBase, stat| {
        let (session, approval, pw) = (&session, &approval, &pw);
        async move {
            write_via_sudo_fallback(
                approval,
                session,
                "/f",
                "new",
                true,
                Some(0o644),
                Some(3),
                pw,
                stat,
                &reviewed,
            )
            .await
        }
    };
    let size_only = |size, modified| {
        ProposalBase::File(FileIdentity {
            size: Some(size),
            modified,
            sha256: None,
            location: None,
        })
    };
    let step = run(size_only(3, None), (Some(4), None)).await;
    assert!(matches!(step, Ok(WriteStep::BaseChanged)), "size differs");
    let touched = Some(chrono::DateTime::UNIX_EPOCH);
    let step = run(size_only(3, None), (Some(3), touched)).await;
    assert!(matches!(step, Ok(WriteStep::BaseChanged)), "mtime differs");
    let hashed = ProposalBase::File(FileIdentity {
        size: Some(3),
        modified: None,
        sha256: Some(sha256_hex(b"old")),
        location: None,
    });
    let step = run(hashed, (Some(3), None)).await;
    assert!(
        matches!(step, Ok(WriteStep::BaseChanged)),
        "hash unconfirmed"
    );
}

/// Issue #2110: without a reviewed hash the regular path compares the `stat`
/// size and modification time it was given.
#[tokio::test]
async fn test_write_path_compares_stat_when_nothing_was_hashed_at_review() {
    use crate::orchestration::proposal_base::{FileIdentity, ProposalBase};
    let session = crate::orchestration::test_support::test_session_allowing_everything(
        vec![],
        crate::orchestration::test_support::MockSshTransport::default(),
    );
    let sftp = MockSftpSession::new().with_file("/f", b"old".to_vec());
    session.set_sftp_for_tests(Box::new(sftp.clone())).await;
    let reviewed = ProposalBase::File(FileIdentity {
        size: Some(3),
        modified: None,
        sha256: None,
        location: None,
    });
    for stat in [
        (Some(4), None),
        (Some(3), Some(chrono::DateTime::UNIX_EPOCH)),
    ] {
        let step = write_via_sftp_with_backup(&session, "/f", "new", true, stat, &reviewed).await;
        assert!(matches!(step, Ok(WriteStep::BaseChanged)), "{stat:?}");
        assert_eq!(sftp.file_content("/f"), Some(b"old".to_vec()));
    }
    let step =
        write_via_sftp_with_backup(&session, "/f", "new", true, (Some(3), None), &reviewed).await;
    assert!(matches!(step, Ok(WriteStep::Written(_))));
}

/// Issue #2110: the sudo path hashes the privileged backup copy right before
/// `install`; a reviewed hash that the copy cannot confirm (here: the copy is
/// not readable) stops the write, removes the copy and installs nothing.
#[tokio::test]
async fn test_sudo_path_refuses_when_the_backup_copy_does_not_confirm_the_hash() {
    use crate::orchestration::approval::ApprovedFileWrite;
    use crate::orchestration::outgoing::EvaluatedOutgoing;
    use crate::orchestration::proposal_base::{FileIdentity, ProposalBase};
    use crate::orchestration::test_support::{output, MockSshTransport};
    let sftp = MockSftpSession::new().with_file("/f", b"old".to_vec());
    let _ = sftp
        .clone()
        .with_lstat_prefix("/f.smartssh-backup-".to_string(), false, false);
    let transport = MockSshTransport::default()
        .with_prefix_response(
            "/bin/sh -c 'smart_ssh_run() { sudo -S sh -c '\\''ulimit -f ",
            output(""),
        )
        .with_prefix_response(
            "/bin/sh -c 'smart_ssh_run() { sudo -S ln -n -- ",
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
    let executed = transport.executed_handle();
    let session =
        crate::orchestration::test_support::test_session_allowing_everything(vec![], transport);
    session.set_sftp_for_tests(Box::new(sftp.clone())).await;
    let reviewed = ProposalBase::File(FileIdentity {
        size: Some(3),
        modified: None,
        sha256: Some(sha256_hex(b"old")),
        location: None,
    });
    let approval = ApprovedFileWrite::new("/f".into(), "new".into(), EvaluatedOutgoing::default());
    let step = write_via_sudo_fallback(
        &approval,
        &session,
        "/f",
        "new",
        true,
        Some(0o644),
        Some(3),
        &secrecy::SecretString::from("pw".to_string()),
        (Some(3), None),
        &reviewed,
    )
    .await;
    assert!(matches!(step, Ok(WriteStep::BaseChanged)));
    let sent = executed.lock().unwrap().clone();
    assert!(sent.iter().any(|c| c.contains("sudo -S ln -n")), "{sent:?}");
    assert!(sent.iter().any(|c| c.contains("sudo -S rm -f")), "{sent:?}");
    assert!(
        !sent.iter().any(|c| c.contains("sudo -S install")),
        "{sent:?}"
    );
}

/// A transport that answers the privileged commands of the sudo write.
fn sudo_write_transport() -> crate::orchestration::test_support::MockSshTransport {
    use crate::orchestration::test_support::{output, MockSshTransport};
    MockSshTransport::default()
        .with_prefix_response(
            "/bin/sh -c 'smart_ssh_run() { sudo -S sh -c '\\''ulimit -f ",
            output(""),
        )
        .with_prefix_response(
            "/bin/sh -c 'smart_ssh_run() { sudo -S ln -n -- ",
            output(""),
        )
        .with_prefix_response(
            "/bin/sh -c 'smart_ssh_run() { sudo -S rm -f -- ",
            output(""),
        )
        .with_prefix_response(
            "/bin/sh -c 'smart_ssh_run() { sudo -S install -m ",
            output(""),
        )
}

/// Runs the sudo write of `/f` (readable over SFTP only if given) for `reviewed`, with
/// `copy` as what the privileged copy left at the backup name; returns the step
/// and the commands sent.
async fn sudo_write_with_copy(
    reviewed: crate::orchestration::proposal_base::ProposalBase,
    stat: StatRead,
    readable_original: Option<&[u8]>,
    copy: (&[u8], Option<chrono::DateTime<chrono::Utc>>),
) -> (Result<WriteStep, SshError>, Vec<String>) {
    use crate::orchestration::approval::ApprovedFileWrite;
    use crate::orchestration::outgoing::EvaluatedOutgoing;
    let transport = sudo_write_transport();
    let executed = transport.executed_handle();
    let session =
        crate::orchestration::test_support::test_session_allowing_everything(vec![], transport);
    let mut sftp = MockSftpSession::new();
    if let Some(original) = readable_original {
        sftp = sftp.with_file("/f", original.to_vec());
    }
    // The link check sees a regular file at the backup name and the sibling.
    let sftp = sftp.with_lstat_prefix("/f.smartssh-backup-".to_string(), false, false);
    let sftp =
        sftp.with_file_created_at_first_lstat("/f.smartssh-backup-", copy.0.to_vec(), copy.1);
    session.set_sftp_for_tests(Box::new(sftp)).await;
    let approval = ApprovedFileWrite::new("/f".into(), "new".into(), EvaluatedOutgoing::default());
    let step = write_via_sudo_fallback(
        &approval,
        &session,
        "/f",
        "new",
        true,
        Some(0o644),
        Some(3),
        &secrecy::SecretString::from("pw".to_string()),
        stat,
        &reviewed,
    )
    .await;
    let sent = executed.lock().unwrap().clone();
    (step, sent)
}

/// Issue #2110: a backup copy that SFTP can read but whose bytes differ from
/// the reviewed hash stops the sudo write; the copy is removed.
#[tokio::test]
async fn test_sudo_path_refuses_a_readable_copy_with_different_bytes() {
    use crate::orchestration::proposal_base::{FileIdentity, ProposalBase};
    let reviewed = ProposalBase::File(FileIdentity {
        size: Some(3),
        modified: None,
        sha256: Some(sha256_hex(b"old")),
        location: None,
    });
    let (step, sent) =
        sudo_write_with_copy(reviewed, (Some(3), None), Some(b"old"), (b"xyz", None)).await;
    assert!(matches!(step, Ok(WriteStep::BaseChanged)));
    assert!(sent.iter().any(|c| c.contains("sudo -S rm -f")), "{sent:?}");
    assert!(
        !sent.iter().any(|c| c.contains("sudo -S install")),
        "{sent:?}"
    );
    let reviewed = ProposalBase::File(FileIdentity {
        size: Some(3),
        modified: None,
        sha256: Some(sha256_hex(b"old")),
        location: None,
    });
    let (step, sent) =
        sudo_write_with_copy(reviewed, (Some(3), None), Some(b"old"), (b"old", None)).await;
    assert!(matches!(step, Ok(WriteStep::Written(_))));
    assert!(
        sent.iter().any(|c| c.contains("sudo -S install")),
        "{sent:?}"
    );
}

/// Issue #2110: with no reviewed hash (a root-only file) the size and
/// modification time of the privileged copy are compared right before
/// `install`; a copy that differs, or reports no modification time against a
/// reviewed one, stops the write.
#[tokio::test]
async fn test_sudo_path_compares_the_copys_stat_when_nothing_was_hashed() {
    use crate::orchestration::proposal_base::{FileIdentity, ProposalBase};
    let t0 = chrono::DateTime::UNIX_EPOCH + chrono::Duration::seconds(1000);
    let reviewed = || {
        ProposalBase::File(FileIdentity {
            size: Some(3),
            modified: Some(t0),
            sha256: None,
            location: None,
        })
    };
    let stat = (Some(3), Some(t0));
    let changed = [
        ("size", (&b"oldx"[..], Some(t0))),
        (
            "mtime",
            (&b"old"[..], Some(t0 + chrono::Duration::seconds(5))),
        ),
        ("no mtime", (&b"old"[..], None)),
    ];
    for (what, copy) in changed {
        let (step, sent) = sudo_write_with_copy(reviewed(), stat, None, copy).await;
        assert!(matches!(step, Ok(WriteStep::BaseChanged)), "{what}");
        assert!(
            sent.iter().any(|c| c.contains("sudo -S rm -f")),
            "{what}: {sent:?}"
        );
        assert!(
            !sent.iter().any(|c| c.contains("sudo -S install")),
            "{what}: {sent:?}"
        );
    }
    let (step, sent) = sudo_write_with_copy(reviewed(), stat, None, (b"old", Some(t0))).await;
    assert!(matches!(step, Ok(WriteStep::Written(_))));
    assert!(
        sent.iter().any(|c| c.contains("sudo -S install")),
        "{sent:?}"
    );
}
