//! Servers that force SFTP on every channel, and exec without stdin (issue
//! #1665): `execute` and `open_shell` fail or end fast instead of hanging.
//! Scenario `io-sftponly` (OpenSSH, `ForceCommand internal-sftp` in a chroot).
//! Run through `tests/sshd/run.sh`.

mod sshd_support;

use ssh_manager_core::ssh::{PtySize, SshError};
use sshd_support::{connect_scenario, step};
use std::time::{Duration, Instant};

const WITHIN: Duration = Duration::from_secs(5);

#[ignore = "needs sshd containers, see tests/sshd/README.md"]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn execute_against_forced_sftp_returns_without_hanging_and_without_running_the_command() {
    let mut t = connect_scenario("io-sftponly").await;
    let started = Instant::now();
    let out = step("execute(uname -a)", t.execute("uname -a"))
        .await
        .unwrap();
    assert!(started.elapsed() < WITHIN, "took {:?}", started.elapsed());
    // The forced `internal-sftp` never runs `uname`; it ends on EOF, or (as
    // OpenSSH does for a non-SFTP request) prints its own refusal notice.
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.is_empty() || text.contains("sftp connections only"),
        "stdout: {text:?}"
    );
}

#[ignore = "needs sshd containers, see tests/sshd/README.md"]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_shell_against_forced_sftp_fails_or_reports_session_closed() {
    let mut t = connect_scenario("io-sftponly").await;
    let started = Instant::now();
    let res = tokio::time::timeout(WITHIN, async {
        let mut shell = t.open_shell(PtySize { cols: 80, rows: 24 }).await?;
        // A shell that did open must end (empty read = closed), not hang.
        loop {
            if shell.read().await?.is_empty() {
                return Ok::<(), SshError>(());
            }
        }
    })
    .await;
    assert!(
        res.is_ok(),
        "open_shell/read hung for {:?}",
        started.elapsed()
    );
}

#[ignore = "needs sshd containers, see tests/sshd/README.md"]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_sftp_against_forced_sftp_lists_the_chroot_root() {
    let mut t = connect_scenario("io-sftponly").await;
    let mut sftp = step("open_sftp", t.open_sftp()).await.unwrap();
    let entries = step("list_dir(/)", sftp.list_dir("/")).await.unwrap();
    assert!(
        entries.iter().any(|e| e.name == "marker.txt"),
        "entries: {entries:?}"
    );
}

#[ignore = "needs sshd containers, see tests/sshd/README.md"]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exec_without_stdin_of_cat_exits_zero() {
    let mut t = connect_scenario("io-basic").await;
    let started = Instant::now();
    let out = step("execute(cat)", t.execute("cat")).await.unwrap();
    assert!(started.elapsed() < WITHIN, "took {:?}", started.elapsed());
    assert_eq!(out.exit_code, Some(0));
    assert!(out.stdout.is_empty());
}
