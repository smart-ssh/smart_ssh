use std::io;
#[cfg(unix)]
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use super::*;

/// A child that refuses to be killed and never ends; `wait` would block.
#[derive(Debug)]
struct RefusingChild(Arc<AtomicUsize>);

impl portable_pty::ChildKiller for RefusingChild {
    fn kill(&mut self) -> io::Result<()> {
        Err(io::ErrorKind::PermissionDenied.into())
    }
    fn clone_killer(&self) -> Box<dyn portable_pty::ChildKiller + Send + Sync> {
        unreachable!("not used")
    }
}

impl portable_pty::Child for RefusingChild {
    fn try_wait(&mut self) -> io::Result<Option<portable_pty::ExitStatus>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(None)
    }
    fn wait(&mut self) -> io::Result<portable_pty::ExitStatus> {
        panic!("waiting for a child that refused the kill blocks the thread");
    }
    fn process_id(&self) -> Option<u32> {
        None
    }
    #[cfg(windows)]
    fn as_raw_handle(&self) -> Option<std::os::windows::io::RawHandle> {
        None
    }
}

#[test]
fn a_refused_kill_is_watched_for_a_limited_time_only() {
    let polls = Arc::new(AtomicUsize::new(0));
    end_child(
        Box::new(RefusingChild(polls.clone())),
        Duration::from_millis(100),
    );
    assert!(polls.load(Ordering::SeqCst) >= 1);
}

/// A plain `sh`, not `$SHELL`: no user configuration that could ask questions
/// at start-up.
#[cfg(unix)]
fn sh(args: &[&str]) -> LocalShell {
    let mut command = CommandBuilder::new("/bin/sh");
    command.args(args);
    LocalShell::spawn(command, PtySize { cols: 80, rows: 24 }).unwrap()
}

/// `kill -0`: also true for an ended process that nobody has reaped.
#[cfg(unix)]
fn exists(pid: &str) -> bool {
    signal("-0", pid)
}

#[cfg(unix)]
fn signal(signal: &str, pid: &str) -> bool {
    std::process::Command::new("kill")
        .args([signal, pid])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .success()
}

#[cfg(unix)]
async fn wait_until_gone(pid: &str) {
    for _ in 0..200 {
        if !exists(pid) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    signal("-9", pid);
    panic!("the process {pid} survived the drop");
}

/// Reads until the output contains `needle`.
#[cfg(unix)]
async fn read_until(shell: &mut LocalShell, needle: &str) {
    let mut seen = String::new();
    let found = tokio::time::timeout(Duration::from_secs(20), async {
        while !seen.contains(needle) {
            let data = shell.read().await.unwrap();
            assert!(!data.is_empty(), "the shell ended: {seen}");
            seen.push_str(&String::from_utf8_lossy(&data));
        }
    })
    .await;
    assert!(found.is_ok(), "no {needle:?} in {seen:?}");
}

/// The content of `file` once it is there.
#[cfg(unix)]
async fn file_content(file: &Path) -> String {
    for _ in 0..400 {
        match std::fs::read_to_string(file) {
            Ok(content) if content.ends_with('\n') => return content,
            _ => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
    panic!("{} was not written", file.display());
}

/// Issue #2241: dropping a shell hangs up the terminal although a read is
/// still pending: the login shell ends, and so does a program below it that
/// ignores `SIGHUP` and waits for input.
#[cfg(unix)]
#[tokio::test]
async fn dropping_a_shell_ends_the_processes_below_it() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("pid");
    let mut shell = sh(&["-i"]);
    let login = shell
        .child
        .as_ref()
        .and_then(|child| child.process_id())
        .expect("pid of the shell")
        .to_string();
    let line = format!(
        "sh -c 'trap \"\" HUP; echo $$ > {}; exec cat'\n",
        pid_file.display()
    );
    shell.write(line.as_bytes()).await.unwrap();
    let below = file_content(&pid_file).await.trim().to_string();
    assert!(exists(&login) && exists(&below), "both run");

    // Read until one stays pending, as the terminal actor leaves it.
    while tokio::time::timeout(Duration::from_millis(500), shell.read())
        .await
        .is_ok()
    {}
    drop(shell);

    wait_until_gone(&below).await;
    wait_until_gone(&login).await;
}

/// Issue #2241: a line the user has not finished is not sent to a shell that is
/// still running while it is being closed.
#[cfg(unix)]
#[tokio::test]
async fn dropping_a_shell_delivers_nothing_to_it() {
    let dir = tempfile::tempdir().unwrap();
    let delivered = dir.path().join("delivered");
    // Ignores the hangup signals, so it is alive until it is forced to end.
    let script = format!(
        "trap '' HUP; echo ready; if IFS= read -r line; then echo got > {}; fi",
        delivered.display()
    );
    let mut shell = sh(&["-c", &script]);
    let pid = shell
        .child
        .as_ref()
        .and_then(|child| child.process_id())
        .expect("pid of the shell")
        .to_string();
    read_until(&mut shell, "ready").await;
    shell.write(b"partial").await.unwrap();
    read_until(&mut shell, "partial").await;

    drop(shell);
    wait_until_gone(&pid).await;

    assert!(!delivered.exists(), "the unfinished line was delivered");
}
