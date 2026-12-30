//! Issue #2110: resolving a write target's location, and the checks of it in
//! front of each step that writes.

use std::sync::atomic::{AtomicUsize, Ordering};

use secrecy::SecretString;
use ssh_manager_core::ssh::mock::{lstat_entry, MockSftpSession};
use ssh_manager_core::ssh::{CommandOutput, SshError};

use super::super::{write_via_sftp_with_backup, write_via_sudo_fallback, WriteStep};
use super::*;
use crate::orchestration::approval::ApprovedFileWrite;
use crate::orchestration::outgoing::EvaluatedOutgoing;
use crate::orchestration::proposal_base::FileIdentity;
use crate::orchestration::test_support::{
    output, test_session_allowing_everything, MockSshTransport,
};
use crate::session::Session;

async fn resolved(sftp: &MockSftpSession, path: &str) -> Option<String> {
    resolve_location(&mut sftp.clone(), path).await
}

#[tokio::test]
async fn test_resolves_links_on_every_component() {
    let sftp = MockSftpSession::new()
        .with_file("/srv/real/conf", b"x".to_vec())
        .with_file("/etc/app/keep", b"x".to_vec())
        .with_link("/etc/app/dir", "/srv/real")
        .with_link("/etc/app/rel", "../../srv/real")
        .with_link("/etc/app/last", "dir/conf")
        .with_link("/etc/app/dangling", "/srv/nowhere/file");
    for (path, expected) in [
        ("/srv/real/conf", "/srv/real/conf"),
        ("/srv//./real/conf", "/srv/real/conf"),
        ("/etc/app/dir/conf", "/srv/real/conf"),
        ("/etc/app/rel/conf", "/srv/real/conf"),
        ("/etc/app/last", "/srv/real/conf"),
        ("/etc/app/dangling", "/srv/nowhere/file"),
        // `..` behind a link is the parent of what the link names.
        ("/etc/app/dir/../real/conf", "/srv/real/conf"),
        ("/missing/a/b", "/missing/a/b"),
        ("rel/a", "rel/a"),
        ("../a", "../a"),
    ] {
        assert_eq!(
            resolved(&sftp, path).await.as_deref(),
            Some(expected),
            "{path}"
        );
    }
}

#[tokio::test]
async fn test_location_is_unknown_for_a_loop_or_an_unreadable_component() {
    let sftp = MockSftpSession::new()
        .with_link("/a", "/b")
        .with_link("/b", "/a")
        .with_lstat_rule(|path| {
            (path == "/closed").then(|| Err(SshError::SftpPermissionDenied("closed".to_string())))
        });
    assert_eq!(resolved(&sftp, "/a").await, None);
    assert_eq!(resolved(&sftp, "/closed/file").await, None);
}

#[test]
fn test_backslash_separates_only_in_a_drive_path() {
    let parts = |p| components(p).collect::<Vec<_>>();
    assert_eq!(parts(r"C:\Users\x"), ["C:", "Users", "x"]);
    assert_eq!(parts(r"/tmp/a\b"), ["tmp", r"a\b"]);
}

fn hex(content: &[u8]) -> String {
    super::super::sha256_hex(content)
}

fn existing(location: &str) -> ProposalBase {
    ProposalBase::File(FileIdentity {
        size: Some(3),
        modified: None,
        sha256: Some(hex(b"old")),
        location: Some(location.to_string()),
    })
}

fn absent(location: &str) -> ProposalBase {
    ProposalBase::FileAbsent {
        location: Some(location.to_string()),
    }
}

/// `/f` is what it is for the first `before` looks, then a link to `/g`.
fn swapped_after(sftp: MockSftpSession, before: usize) -> MockSftpSession {
    let looks = AtomicUsize::new(0);
    sftp.with_link("/f", "/g").with_lstat_rule(move |path| {
        (path == "/f").then(|| {
            let swapped = looks.fetch_add(1, Ordering::SeqCst) >= before;
            Ok(lstat_entry(path, false, swapped))
        })
    })
}

async fn session_with(sftp: &MockSftpSession, transport: MockSshTransport) -> Session {
    let session = test_session_allowing_everything(vec![], transport);
    session.set_sftp_for_tests(Box::new(sftp.clone())).await;
    session
}

async fn sftp_write(
    sftp: &MockSftpSession,
    existed: bool,
    reviewed: &ProposalBase,
) -> Result<WriteStep, SshError> {
    let session = session_with(sftp, MockSshTransport::default()).await;
    write_via_sftp_with_backup(
        &session,
        "/f",
        "new",
        existed,
        (existed.then_some(3), None),
        reviewed,
    )
    .await
}

/// The swap before the backup and the one between backup and write are both
/// refused, and no backup stays behind.
#[tokio::test]
async fn test_sftp_path_checks_the_location_before_backup_and_write() {
    for before in [0, 1] {
        let sftp = swapped_after(MockSftpSession::new(), before).with_file("/f", b"old".to_vec());
        let step = sftp_write(&sftp, true, &existing("/f")).await;
        assert!(matches!(step, Ok(WriteStep::BaseChanged)), "{before}");
        assert_eq!(sftp.file_content("/f"), Some(b"old".to_vec()), "{before}");
        assert_eq!(sftp.paths(), vec!["/f".to_string()], "{before}");
        assert_eq!(
            sftp.calls().iter().any(|c| c.contains("smartssh-backup")),
            before == 1,
            "a backup is only made after the first check passed: {:?}",
            sftp.calls()
        );
    }
    let sftp = MockSftpSession::new().with_file("/f", b"old".to_vec());
    let step = sftp_write(&sftp, true, &existing("/f")).await;
    assert!(matches!(step, Ok(WriteStep::Written(_))));
}

/// A target reviewed as absent is created exclusively: a file that appeared
/// after the last `stat` is not overwritten.
#[tokio::test]
async fn test_sftp_path_creates_an_absent_target_exclusively() {
    let sftp = MockSftpSession::new().with_file("/f", b"appeared".to_vec());
    let step = sftp_write(&sftp, false, &absent("/f")).await;
    assert!(matches!(step, Ok(WriteStep::BaseChanged)));
    assert_eq!(sftp.file_content("/f"), Some(b"appeared".to_vec()));

    let sftp = MockSftpSession::new();
    let step = sftp_write(&sftp, false, &absent("/f")).await;
    assert!(matches!(step, Ok(WriteStep::Written(_))));
    assert_eq!(sftp.file_content("/f"), Some(b"new".to_vec()));
    assert!(
        sftp.calls()
            .contains(&"create_file_exclusive /f".to_string()),
        "{:?}",
        sftp.calls()
    );
}

/// An absent target behind a link that was there at the review is created
/// where the link points.
#[tokio::test]
async fn test_sftp_path_creates_at_the_reviewed_location() {
    let sftp = MockSftpSession::new().with_link("/f", "/g");
    let step = sftp_write(&sftp, false, &absent("/g")).await;
    assert!(matches!(step, Ok(WriteStep::Written(_))));
    assert_eq!(sftp.file_content("/g"), Some(b"new".to_vec()));
}

const SUDO: &str = "/bin/sh -c 'smart_ssh_run() { sudo -S ";

fn sudo_transport(create: CommandOutput) -> MockSshTransport {
    let mut transport = MockSshTransport::default()
        .with_prefix_response(format!("{SUDO}sh -c '\\''umask "), create);
    for command in [
        "sh -c '\\''ulimit -f ",
        "ln -n -- ",
        "rm -f -- ",
        "install -m ",
    ] {
        transport = transport.with_prefix_response(format!("{SUDO}{command}"), output(""));
    }
    transport
}

async fn sudo_write(
    sftp: &MockSftpSession,
    existed: bool,
    reviewed: &ProposalBase,
    create: CommandOutput,
) -> (Result<WriteStep, SshError>, Vec<String>) {
    let transport = sudo_transport(create);
    let executed = transport.executed_handle();
    let session = session_with(sftp, transport).await;
    let approval = ApprovedFileWrite::new("/f".into(), "new".into(), EvaluatedOutgoing::default());
    let step = write_via_sudo_fallback(
        &approval,
        &session,
        "/f",
        "new",
        existed,
        existed.then_some(0o644),
        existed.then_some(3),
        &SecretString::from("pw".to_string()),
        (existed.then_some(3), None),
        reviewed,
    )
    .await;
    let executed = executed.lock().unwrap().clone();
    (step, executed)
}

fn ran(executed: &[String], command: &str) -> bool {
    executed.iter().any(|c| c.contains(command))
}

#[tokio::test]
async fn test_sudo_path_checks_the_location_before_copying() {
    let sftp = swapped_after(MockSftpSession::new(), 0).with_file("/f", b"old".to_vec());
    let (step, executed) = sudo_write(&sftp, true, &existing("/f"), output("")).await;
    assert!(matches!(step, Ok(WriteStep::BaseChanged)));
    assert!(executed.is_empty(), "{executed:?}");
}

#[tokio::test]
async fn test_sudo_path_checks_the_location_before_installing() {
    let sftp = swapped_after(MockSftpSession::new(), 1).with_file("/f", b"old".to_vec());
    // The privileged copy the `cp` would make.
    let sftp = sftp
        .with_lstat_prefix("/f.smartssh-backup-".to_string(), false, false)
        .with_file_created_at_first_lstat("/f.smartssh-backup-", b"old".to_vec(), None);
    let (step, executed) = sudo_write(&sftp, true, &existing("/f"), output("")).await;
    assert!(
        matches!(step, Ok(WriteStep::BaseChanged)),
        "{:?} {executed:?}",
        step.err()
    );
    assert!(ran(&executed, "cp -p"), "{executed:?}");
    assert!(!ran(&executed, "install -m"), "{executed:?}");
    assert!(
        executed.last().unwrap().contains("rm -f"),
        "the backup is removed: {executed:?}"
    );
}

#[tokio::test]
async fn test_sudo_path_creates_an_absent_target_exclusively() {
    let sftp = MockSftpSession::new();
    let (step, executed) = sudo_write(&sftp, false, &absent("/f"), output("")).await;
    assert!(matches!(step, Ok(WriteStep::Written(_))));
    assert!(ran(&executed, "set -C"), "{executed:?}");
    assert!(!ran(&executed, "install -m"), "{executed:?}");

    let failed = |stdout: &str| CommandOutput {
        exit_code: Some(1),
        ..output(stdout)
    };
    // The name is taken.
    let sftp = MockSftpSession::new().with_file("/f", b"appeared".to_vec());
    let (step, _) = sudo_write(&sftp, false, &absent("/f"), failed("")).await;
    assert!(matches!(step, Ok(WriteStep::BaseChanged)));
    // Nothing is there, or the command had already created it: an error.
    for (sftp, stdout) in [
        (MockSftpSession::new(), ""),
        (
            MockSftpSession::new().with_file("/f", b"partial".to_vec()),
            "smartssh-created\n",
        ),
    ] {
        let (step, _) = sudo_write(&sftp, false, &absent("/f"), failed(stdout)).await;
        assert!(step.is_err(), "{stdout:?}");
    }
}
