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
    });
    let step = run(hashed, (Some(3), None)).await;
    assert!(
        matches!(step, Ok(WriteStep::BaseChanged)),
        "hash unconfirmed"
    );
}
