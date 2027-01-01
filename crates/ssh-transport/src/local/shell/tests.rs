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

/// A terminal whose slave side was closed and opened again: tokio keeps
/// reporting it as closed, while reading and writing would block. Linux only,
/// where this state was reproduced.
#[cfg(target_os = "linux")]
async fn reopened_terminal() -> (
    PtyIo,
    std::fs::File,
    Box<dyn portable_pty::MasterPty + Send>,
) {
    let pair = native_pty_system()
        .openpty(portable_size(PtySize { cols: 80, rows: 24 }))
        .unwrap();
    let path = pair.master.tty_name().unwrap();
    let io = PtyIo::new(pair.master.as_ref()).unwrap();
    drop(pair.slave);
    // The end of the terminal: from here on it counts as closed.
    assert!(io.read().await.unwrap().is_empty());
    let slave = {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOCTTY)
            .open(path)
            .unwrap()
    };
    let raw = std::process::Command::new("stty")
        .args(["raw", "-echo"])
        .stdin(slave.try_clone().unwrap())
        .status()
        .unwrap();
    assert!(raw.success());
    (io, slave, pair.master)
}

/// Runs `test` on a single-threaded runtime of its own thread, so that a loop
/// that never yields fails the test instead of hanging it.
#[cfg(target_os = "linux")]
fn must_keep_yielding<F: std::future::Future<Output = ()>>(
    test: impl FnOnce() -> F + Send + 'static,
) {
    let (done, finished) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(test());
        done.send(()).unwrap();
    });
    finished
        .recv_timeout(Duration::from_secs(20))
        .expect("the terminal loop spins or the test failed");
}

/// The CPU time the calling thread has used so far.
#[cfg(target_os = "linux")]
#[expect(unsafe_code, reason = "read the thread's CPU clock")]
fn thread_cpu_time() -> Duration {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `time` is a valid `timespec` to write to.
    let result = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time) };
    assert_eq!(result, 0);
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

/// Lets `pending` wait for a while and then drops it, as a close does. The
/// wait must cost next to no CPU time: a loop that retries without a pause
/// uses most of it, even if it yields in between.
#[cfg(target_os = "linux")]
async fn give_up_after_an_idle_wait(pending: impl std::future::Future) {
    let before = thread_cpu_time();
    let given_up = tokio::time::timeout(Duration::from_millis(500), pending).await;
    let used = thread_cpu_time() - before;
    assert!(given_up.is_err());
    assert!(used < Duration::from_millis(100), "busy wait: {used:?}");
}

/// Issue #2241: the read waits without spinning, can be given up for a close,
/// and still delivers what arrives later.
#[cfg(target_os = "linux")]
#[test]
fn a_read_on_a_closed_and_reopened_terminal_can_be_given_up() {
    use std::io::Write;

    must_keep_yielding(|| async {
        let (io, mut slave, _master) = reopened_terminal().await;

        give_up_after_an_idle_wait(Box::pin(io.read())).await;

        slave.write_all(b"late").unwrap();
        assert_eq!(io.read().await.unwrap(), b"late");
    });
}

/// Issue #2241: the same for a write that finds no room.
#[cfg(target_os = "linux")]
#[test]
fn a_write_to_a_closed_and_reopened_terminal_can_be_given_up() {
    use std::io::Read;

    must_keep_yielding(|| async {
        let (io, mut slave, _master) = reopened_terminal().await;
        let data = vec![b'x'; 1 << 20];

        // Nobody reads, so the terminal fills up.
        give_up_after_an_idle_wait(Box::pin(io.write(&data))).await;

        let reader = std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            let mut last = 0;
            while last != b'!' {
                let n = slave.read(&mut buf).unwrap();
                last = buf[n - 1];
            }
        });
        io.write(b"!").await.unwrap();
        reader.join().unwrap();
    });
}
