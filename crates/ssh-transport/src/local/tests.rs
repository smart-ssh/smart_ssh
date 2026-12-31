use super::*;

/// Wall-clock budget for the "`execute()` does not hang" tests
/// (`test_t44_execute_caps_output_during_streaming`,
/// `test_t44_execute_does_not_hang_on_a_command_waiting_for_stdin`).
///
/// These tests only have to tell "finishes" apart from "never finishes":
/// the regressions they guard against (inherited stdin, a flooding child
/// that is never killed at the cap) block *forever*, not a few seconds
/// longer. The budget still has to cover process spawn, shell start-up
/// and the pipe read loop, which on a heavily loaded machine or CI runner
/// (parallel `cargo test --workspace`, build load) has exceeded a tight
/// 5 s margin even though nothing hung (#73). A generous margin removes
/// those false failures without weakening what the tests prove.
const NO_HANG_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Spec 0032: `LocalTransport::execute()` liefert korrekten
/// stdout/stderr/exit-code für ein einfaches Testkommando.
#[tokio::test]
async fn test_execute_returns_stdout_stderr_and_exit_code() {
    let mut transport = LocalTransport::new();
    #[cfg(unix)]
    let command = "echo out; echo err 1>&2; exit 7";
    #[cfg(windows)]
    let command = "echo out & echo err 1>&2 & exit 7";

    let output = transport.execute(command).await.unwrap();

    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "out");
    assert_eq!(String::from_utf8_lossy(&output.stderr).trim(), "err");
    assert_eq!(output.exit_code, Some(7));
}

#[tokio::test]
async fn test_execute_reports_nonzero_exit_code_without_error() {
    let mut transport = LocalTransport::new();
    let output = transport.execute("exit 1").await.unwrap();
    assert_eq!(output.exit_code, Some(1));
}

/// Issue #10: a local command runs in the home directory, not in the
/// process cwd (the crate directory under `cargo test`) — proven via a
/// marker file that exists only in the injected home.
#[tokio::test]
async fn test_execute_runs_in_home_directory() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("issue-10-marker.txt"), b"x").unwrap();
    let mut transport = LocalTransport::with_home(Some(home.path().to_path_buf()));
    #[cfg(unix)]
    let command = "ls";
    #[cfg(windows)]
    let command = "dir /b";

    let output = transport.execute(command).await.unwrap();

    let listing = String::from_utf8_lossy(&output.stdout);
    assert!(
        listing.contains("issue-10-marker.txt"),
        "command did not run in home: {listing}"
    );
    assert!(!listing.contains("Cargo.toml"), "ran in the cwd: {listing}");
}

#[cfg(unix)]
#[tokio::test]
async fn test_execute_pwd_prints_home_directory() {
    let home = tempfile::tempdir().unwrap();
    let mut transport = LocalTransport::with_home(Some(home.path().to_path_buf()));

    let output = transport.execute("pwd -P").await.unwrap();

    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        home.path().canonicalize().unwrap().to_string_lossy()
    );
}

/// Issue #10: without a home, or with one that does not exist, local
/// exec keeps the process cwd instead of failing the session.
#[tokio::test]
async fn test_execute_without_usable_home_falls_back_to_cwd() {
    let missing = tempfile::tempdir().unwrap().path().join("gone");
    for home in [None, Some(missing)] {
        let mut transport = LocalTransport::with_home(home);
        #[cfg(unix)]
        let command = "ls";
        #[cfg(windows)]
        let command = "dir /b";

        let output = transport.execute(command).await.unwrap();

        assert!(String::from_utf8_lossy(&output.stdout).contains("Cargo.toml"));
    }
}

/// Issue #23: a home path that exists but is a regular file is not a
/// usable working directory — local exec keeps the process cwd instead
/// of failing the spawn.
#[tokio::test]
async fn test_execute_with_home_that_is_a_file_falls_back_to_cwd() {
    let dir = tempfile::tempdir().unwrap();
    let file_home = dir.path().join("home-is-a-file");
    std::fs::write(&file_home, b"x").unwrap();
    let mut transport = LocalTransport::with_home(Some(file_home));
    #[cfg(unix)]
    let command = "ls";
    #[cfg(windows)]
    let command = "dir /b";

    let output = transport.execute(command).await.unwrap();

    assert_eq!(output.exit_code, Some(0));
    assert!(String::from_utf8_lossy(&output.stdout).contains("Cargo.toml"));
}

/// Issue #23: the non-blocking directory check matches `Path::is_dir`
/// for an existing directory, a regular file and a missing path.
#[tokio::test]
async fn test_is_existing_dir_matches_path_is_dir() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("file.txt");
    std::fs::write(&file, b"x").unwrap();
    let missing = dir.path().join("missing");

    assert!(is_existing_dir(dir.path()).await);
    assert!(!is_existing_dir(&file).await);
    assert!(!is_existing_dir(&missing).await);
}

/// Issue #10: the SFTP session from `open_sftp()` uses the same home.
#[tokio::test]
async fn test_open_sftp_lists_home_for_dot() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("from-transport.txt"), b"x").unwrap();
    let mut transport = LocalTransport::with_home(Some(home.path().to_path_buf()));

    let mut sftp = transport.open_sftp().await.unwrap();
    let entries = sftp.list_dir(".").await.unwrap();

    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "from-transport.txt");
}

#[test]
fn test_new_uses_the_user_home_directory() {
    assert_eq!(LocalTransport::new().home, user_home_dir());
}

#[tokio::test]
async fn test_disconnect_is_a_no_op_success() {
    let mut transport = LocalTransport::new();
    assert!(transport.disconnect().await.is_ok());
}

/// Spec 0044: kein Auseinanderdriften der Default-Caps zwischen Remote-
/// (`RusshTransport`, s. `crate::connect::connect_hop_chain`, das
/// `max_output_bytes` ebenfalls aus `exec::MAX_STREAM_OUTPUT_BYTES`
/// initialisiert) und lokalem Pseudo-Server — beide lesen denselben
/// benannten Konstanten-Wert statt je einer eigenen Literal-Kopie.
#[test]
fn test_t44_default_output_cap_matches_shared_remote_constant() {
    let transport = LocalTransport::new();
    assert_eq!(
        transport.max_output_bytes,
        crate::exec::MAX_STREAM_OUTPUT_BYTES
    );
}

/// Spec 0044: ein lokales Kommando, das mehr als das (hier klein
/// gesetzte) Limit ausgibt, darf den Puffer nie darüber hinaus wachsen
/// lassen — analog zum Remote-Test aus Spec 0043
/// (`test_t43_execute_caps_output_during_streaming` in
/// `tests/integration.rs`), hier gegen den lokalen Pseudo-Server. `yes`
/// endet nie von selbst — beweist zugleich, dass `execute()` trotzdem
/// zurückkehrt (kein Hänger, Kindprozess wird beim Cap beendet).
#[tokio::test]
async fn test_t44_execute_caps_output_during_streaming() {
    let mut transport = LocalTransport::new();
    const SMALL_LIMIT: usize = 4096;
    transport.set_max_output_bytes(SMALL_LIMIT);

    #[cfg(unix)]
    let command = "yes AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    #[cfg(windows)]
    // spec-reviewer-Fund: `for /L %i in ()` (leere Mengenangabe) ist
    // kein gültiges `FOR /L` — `cmd` bricht mit Syntaxfehler ab bzw.
    // iteriert nicht, der Cap würde also nie greifen. `(1,0,2)`
    // (Start 1, Schrittweite 0, Ende 2) zählt nie über 2 hinaus und
    // läuft damit endlos — die eigentlich gewollte Endlosschleife.
    let command = "for /L %i in (1,0,2) do @echo AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

    let output = tokio::time::timeout(NO_HANG_TIMEOUT, transport.execute(command))
        .await
        .expect("execute() darf bei einem flutenden lokalen Kommando nicht hängen bleiben")
        .expect("execute() sollte trotz Abschneiden Ok liefern");

    assert!(
        output.stdout.len() <= SMALL_LIMIT + crate::exec::TRUNCATION_NOTICE.len(),
        "stdout darf nie über das konfigurierte Limit hinauswachsen, war aber {} Bytes",
        output.stdout.len()
    );
    assert!(
        output.truncated,
        "CommandOutput.truncated muss gesetzt sein, wenn der Cap gegriffen hat"
    );
}

/// Ein normales, kurzes Kommando bleibt unbeschnitten — kein Fehlalarm
/// durch den Cap.
#[tokio::test]
async fn test_t44_execute_leaves_small_output_untruncated() {
    let mut transport = LocalTransport::new();
    transport.set_max_output_bytes(4096);

    let output = transport.execute("echo hello").await.unwrap();

    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "hello");
    assert!(!output.truncated);
}

/// spec-reviewer-Fund (Review dieses Schritts): ein Kommando, das auf
/// Eingabe wartet (hier `cat` ohne Argumente), darf nicht auf geerbtes
/// Eltern-`stdin` warten — das wäre ein echter, UI-loser Hänger (die
/// Session-`transport`-Lock bliebe belegt, `execute_cancellable` hat
/// hier keinen echten Abbruch). `stdin(Stdio::null())` lässt `cat`
/// sofort per EOF beenden statt zu blockieren.
#[cfg(unix)]
#[tokio::test]
async fn test_t44_execute_does_not_hang_on_a_command_waiting_for_stdin() {
    let mut transport = LocalTransport::new();

    let output = tokio::time::timeout(NO_HANG_TIMEOUT, transport.execute("cat"))
        .await
        .expect("execute() darf bei einem auf stdin wartenden Kommando nicht hängen bleiben")
        .expect("execute() sollte trotz sofortigem EOF auf stdin Ok liefern");

    assert!(output.stdout.is_empty());
    assert_eq!(output.exit_code, Some(0));
}

// --- Issue #324: Abbruch auf dem lokalen Pseudo-Server (Spec 0027) ---

/// Waits until `marker` exists (the command has reached the point where
/// it creates it), so the cancel is sent while the command is really
/// running, independent of machine load.
async fn wait_for_marker(marker: &Path) {
    tokio::time::timeout(NO_HANG_TIMEOUT, async {
        while !marker.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the command never created its marker file");
}

/// Runs `command` via `execute_cancellable` in `home`, sends the cancel
/// as soon as `home/marker` exists, and returns the outcome plus the time
/// from cancel to return.
async fn run_and_cancel_at_marker(
    transport: &mut LocalTransport,
    home: &Path,
    command: &str,
) -> (ExecOutcome, std::time::Duration) {
    let (tx, rx) = oneshot::channel();
    let marker = home.join("marker");
    let exec = async {
        let outcome = transport.execute_cancellable(command, rx).await;
        (outcome, std::time::Instant::now())
    };
    let canceller = async {
        wait_for_marker(&marker).await;
        let at = std::time::Instant::now();
        // Do not panic here: the outcome of the finished command is
        // needed for the diagnostic below.
        (at, tx.send(()).is_ok())
    };
    let ((outcome, finished_at), (cancelled_at, cancel_sent)) =
        tokio::time::timeout(NO_HANG_TIMEOUT, async { tokio::join!(exec, canceller) })
            .await
            .expect("execute_cancellable ignored the cancel and kept running");
    if !cancel_sent {
        // Issue #466: make a CI failure diagnosable from the log alone.
        let detail = match &outcome {
            Ok(o) => format!(
                "cancelled={} exit_code={:?} stdout={:?} stderr={:?}",
                o.cancelled,
                o.output.exit_code,
                String::from_utf8_lossy(&o.output.stdout),
                String::from_utf8_lossy(&o.output.stderr)
            ),
            Err(e) => format!("error: {e:?}"),
        };
        panic!("command {command:?} already finished before the cancel: {detail}");
    }
    (
        outcome.expect("a cancelled command is Ok, not an error"),
        finished_at.saturating_duration_since(cancelled_at),
    )
}

/// Whether process `pid` is still alive (a zombie only waits for its
/// reaper and counts as gone).
#[cfg(unix)]
fn process_alive(pid: &str) -> bool {
    let out = std::process::Command::new("ps")
        .args(["-A", "-o", "pid=", "-o", "stat="])
        .output()
        .expect("ps not available");
    String::from_utf8_lossy(&out.stdout).lines().any(|line| {
        let mut cols = line.split_whitespace();
        cols.next() == Some(pid) && !cols.next().unwrap_or("Z").starts_with('Z')
    })
}

/// Every pid the command printed (one per line on stdout/stderr) must be
/// gone within 2 s of the cancel returning.
#[cfg(unix)]
async fn assert_printed_pids_gone(output: &CommandOutput, expected: usize) {
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let pids: Vec<&str> = text.split_whitespace().collect();
    assert_eq!(pids.len(), expected, "unexpected pid output {text:?}");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    for pid in pids {
        assert!(pid.parse::<u32>().is_ok(), "not a pid: {pid:?}");
        while process_alive(pid) {
            assert!(
                std::time::Instant::now() < deadline,
                "process {pid} is still running after the cancel"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }
}

/// Issue #345: hitting the output cap ends the whole command, including
/// a background job that never writes again. On the old code (kill of
/// the direct `sh` only) the `sleep` kept running.
#[cfg(unix)]
#[tokio::test]
async fn test_issue345_cap_kills_background_member() {
    let mut transport = LocalTransport::new();
    transport.set_max_output_bytes(4096);

    let output = tokio::time::timeout(
        NO_HANG_TIMEOUT,
        transport.execute("sleep 30 & echo $!; yes AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"),
    )
    .await
    .expect("execute() must not hang")
    .unwrap();

    assert!(output.truncated);
    let pid = String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .next()
        .unwrap()
        .to_string();
    assert!(pid.parse::<u32>().is_ok(), "not a pid: {pid:?}");
    wait_until_gone(&pid).await;
}

/// Issue #345: a flooding pipeline is ended promptly at the cap and no
/// member survives.
#[cfg(unix)]
#[tokio::test]
async fn test_issue345_cap_ends_whole_pipeline() {
    let mut transport = LocalTransport::new();
    transport.set_max_output_bytes(4096);

    // The PIDs travel through files, not stdout/stderr: both share the
    // output cap, which may legitimately drop whatever is not yet read.
    // The flooding member (last in the pipeline) starts only after the
    // other member has written its PID file, so all three files exist when
    // the cap is hit. The first member is a long `sleep` that neither
    // reads nor writes the pipe, so only the process-group kill (not
    // SIGPIPE/EOF) can end it.
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().display();
    let command = format!(
        "export DIR='{d}'; echo $$ > \"$DIR/outer\"; \
         sh -c 'echo $$ > \"$DIR/a\"; exec sleep 600' | \
         sh -c 'while [ ! -s \"$DIR/a\" ]; do sleep 0.01; done; echo $$ > \"$DIR/b\"; exec yes AAAAAAAAAAAAAAAA'"
    );

    let output = tokio::time::timeout(NO_HANG_TIMEOUT, transport.execute(&command))
        .await
        .expect("execute() must not hang")
        .unwrap();

    assert!(output.truncated);
    for name in ["outer", "a", "b"] {
        let pid = std::fs::read_to_string(dir.path().join(name))
            .unwrap_or_else(|e| panic!("pid file {name} missing: {e}"));
        let pid = pid.trim();
        assert!(pid.parse::<u32>().is_ok(), "{name}: not a pid: {pid:?}");
        wait_until_gone(pid).await;
    }
}

/// The process must be gone (or a zombie) within 2 s.
#[cfg(unix)]
async fn wait_until_gone(pid: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while process_alive(pid) {
        assert!(
            std::time::Instant::now() < deadline,
            "process {pid} survived the output cap"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// Issue #324 regression test: on the old code (trait default, cancel
/// ignored) this ran into the timeout, because `sleep 600` is waited for.
/// Now the command ends within 2 s of the cancel, the partial output is
/// kept and the outcome is marked cancelled without an exit code, as on
/// the SSH path.
#[tokio::test]
async fn test_issue324_cancel_ends_long_running_local_command() {
    let home = tempfile::tempdir().unwrap();
    let mut transport = LocalTransport::with_home(Some(home.path().to_path_buf()));
    #[cfg(unix)]
    let command = "echo ready; touch marker; sleep 600";
    // Windows: pure `cmd` builtins, no second interpreter. The old variant
    // started PowerShell for the marker; its start-up is slow and variable
    // on CI runners and the `;`-joined statements passed through `cmd /C`
    // quoting were fragile, so the marker sometimes did not appear within
    // the timeout. Here `echo x> marker` runs in the `cmd` process (cwd =
    // the injected home) right before the long-running part, which
    // `taskkill /T` ends together with `cmd`. Issue #466: external
    // programs are not reliable here. CI diagnostics showed the child
    // `cmd` could not find `powershell` ("not recognized", exit code 1),
    // and `ping -n 600` most likely ended early for the same reason. So the long-running part
    // is a `cmd` builtin: an endless `for /L` loop (step 0, as in the
    // streaming-cap test) that needs no other executable.
    #[cfg(windows)]
    let command = "echo ready& echo x> marker& for /L %i in (1,0,2) do @rem";

    let (outcome, after_cancel) =
        run_and_cancel_at_marker(&mut transport, home.path(), command).await;

    assert!(outcome.cancelled, "the cancel must be reported");
    assert_eq!(outcome.output.exit_code, None);
    assert_eq!(
        String::from_utf8_lossy(&outcome.output.stdout).trim(),
        "ready"
    );
    assert!(!outcome.output.truncated);
    assert!(
        after_cancel < std::time::Duration::from_secs(2),
        "command ended {after_cancel:?} after the cancel"
    );
}

/// Issue #324: a pipeline is terminated completely — no member of the
/// command's process group survives the cancel. The marker is created
/// inside the pipeline, so both `sleep` and `cat` are running.
#[cfg(unix)]
#[tokio::test]
async fn test_issue324_cancel_terminates_whole_pipeline() {
    let home = tempfile::tempdir().unwrap();
    let mut transport = LocalTransport::with_home(Some(home.path().to_path_buf()));

    // `sleep 600 | cat`, with each side printing its pid before `exec`
    // (same process); the marker appears once both sides run.
    let (outcome, after_cancel) = run_and_cancel_at_marker(
        &mut transport,
        home.path(),
        "echo $$; \
         sh -c 'echo $$ >&2; touch left; exec sleep 600' | \
         sh -c 'echo $$ >&2; while [ ! -f left ]; do sleep 0.05; done; \
                touch marker; exec cat'",
    )
    .await;

    assert!(outcome.cancelled);
    assert!(after_cancel < std::time::Duration::from_secs(2));
    // The outer shell, `sleep` and `cat`.
    assert_printed_pids_gone(&outcome.output, 3).await;
}

/// Issue #324: processes that ignore `SIGINT` (here the shell and its
/// `sleep`, via `trap '' INT`; background jobs of a non-interactive
/// shell behave the same) are killed after the grace period.
#[cfg(unix)]
#[tokio::test]
async fn test_issue324_cancel_kills_commands_that_ignore_sigint() {
    let home = tempfile::tempdir().unwrap();
    let mut transport = LocalTransport::with_home(Some(home.path().to_path_buf()));

    let (outcome, after_cancel) = run_and_cancel_at_marker(
        &mut transport,
        home.path(),
        "trap '' INT; echo $$; sleep 600 & echo $!; touch marker; wait",
    )
    .await;

    assert!(outcome.cancelled);
    assert!(after_cancel < std::time::Duration::from_secs(2));
    // The shell and the background `sleep`.
    assert_printed_pids_gone(&outcome.output, 2).await;
}

/// Issue #324 / Spec 0044: output written after the cancel (here by an
/// `INT` trap) still goes through the output cap.
#[cfg(unix)]
#[tokio::test]
async fn test_issue324_output_cap_applies_to_partial_output_after_cancel() {
    let home = tempfile::tempdir().unwrap();
    let mut transport = LocalTransport::with_home(Some(home.path().to_path_buf()));
    transport.set_max_output_bytes(4);

    let (outcome, _) = run_and_cancel_at_marker(
        &mut transport,
        home.path(),
        // `wait` is interrupted by the trapped signal at once; a foreground
        // `sleep` would delay the trap past `CANCEL_GRACE` on slow runners.
        "trap 'printf 0123456789; exit 1' INT; printf ab; : > marker; \
         sleep 600 & wait",
    )
    .await;

    assert!(outcome.cancelled);
    assert!(outcome.output.truncated, "the cap must have been hit");
    assert!(
        outcome.output.stdout.starts_with(b"ab01"),
        "unexpected partial output {:?}",
        String::from_utf8_lossy(&outcome.output.stdout)
    );
    assert!(outcome.output.stdout.len() <= 4 + crate::exec::TRUNCATION_NOTICE.len());
}

/// Issue #324: the stdin variant (sudo path) is cancellable too; `stdin`
/// itself stays ignored for the local transport.
#[cfg(unix)]
#[tokio::test]
async fn test_issue324_execute_with_stdin_cancellable_honours_cancel() {
    let home = tempfile::tempdir().unwrap();
    let mut transport = LocalTransport::with_home(Some(home.path().to_path_buf()));
    let (tx, rx) = oneshot::channel();
    let marker = home.path().join("marker");

    let (outcome, ()) = tokio::time::timeout(NO_HANG_TIMEOUT, async {
        tokio::join!(
            transport.execute_with_stdin_cancellable("touch marker; sleep 600", b"secret\n", rx),
            async {
                wait_for_marker(&marker).await;
                tx.send(()).unwrap();
            }
        )
    })
    .await
    .expect("execute_with_stdin_cancellable ignored the cancel");

    assert!(outcome.unwrap().cancelled);
}

/// Issue #324 / Spec 0027 §3.5: a command that finishes before any
/// cancel returns its regular result; a cancel sent afterwards has no
/// effect.
#[tokio::test]
async fn test_issue324_late_cancel_has_no_effect() {
    let mut transport = LocalTransport::new();
    let (tx, rx) = oneshot::channel();

    let outcome = tokio::time::timeout(
        NO_HANG_TIMEOUT,
        transport.execute_cancellable("echo done", rx),
    )
    .await
    .unwrap()
    .unwrap();

    assert!(!outcome.cancelled);
    assert_eq!(outcome.output.exit_code, Some(0));
    assert_eq!(
        String::from_utf8_lossy(&outcome.output.stdout).trim(),
        "done"
    );
    assert!(tx.send(()).is_err(), "nobody listens for the late cancel");
}

/// Issue #324 (review): a command that closes its own stdout/stderr
/// and keeps running must still be cancellable.
#[cfg(unix)]
#[tokio::test]
async fn test_issue324_cancel_ends_command_that_closed_its_output() {
    let home = tempfile::tempdir().unwrap();
    let mut transport = LocalTransport::with_home(Some(home.path().to_path_buf()));
    let command = "exec >/dev/null 2>&1; touch marker; sleep 600";
    let (outcome, after_cancel) =
        run_and_cancel_at_marker(&mut transport, home.path(), command).await;
    assert!(outcome.cancelled);
    assert!(after_cancel < std::time::Duration::from_secs(2));
}

/// Issue #324: a cancel sender that is dropped without sending is not a
/// cancel — the command runs to its regular end.
#[cfg(unix)]
#[tokio::test]
async fn test_issue324_dropped_cancel_sender_does_not_cancel() {
    let mut transport = LocalTransport::new();
    let (tx, rx) = oneshot::channel::<()>();
    drop(tx);

    let outcome = tokio::time::timeout(
        NO_HANG_TIMEOUT,
        transport.execute_cancellable("echo a; sleep 0.2; echo b", rx),
    )
    .await
    .unwrap()
    .unwrap();

    assert!(!outcome.cancelled);
    assert_eq!(outcome.output.exit_code, Some(0));
    assert_eq!(String::from_utf8_lossy(&outcome.output.stdout), "a\nb\n");
}

/// Issue #325: on the local pseudo-server, `execute_streaming` delivers
/// the first line while the command is still running (it sleeps before
/// the second line), stdout and stderr each on their own stream, and
/// the final result equals what `execute()` returns.
#[cfg(unix)]
#[tokio::test]
async fn test_execute_streaming_delivers_lines_while_running() {
    use ssh_manager_core::ssh::{ExecOutputChunk, OutputStream};
    use std::sync::atomic::{AtomicBool, Ordering};

    let mut transport = LocalTransport::new();
    let (sink, mut chunks) = ssh_manager_core::ssh::exec_output_channel();
    let (_cancel_tx, cancel_rx) = tokio::sync::oneshot::channel();
    let finished = Arc::new(AtomicBool::new(false));
    let finished_in_exec = finished.clone();

    let exec = async move {
        let outcome = transport
            .execute_streaming(
                "echo first; echo oops 1>&2; sleep 1; echo second",
                None,
                cancel_rx,
                sink,
            )
            .await;
        finished_in_exec.store(true, Ordering::SeqCst);
        outcome
    };
    let watch = async {
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let mut first_seen_while_running = None;
        while let Some(chunk) = chunks.recv().await {
            match chunk {
                ExecOutputChunk::Data {
                    stream: OutputStream::Stdout,
                    bytes,
                } => {
                    stdout.extend(bytes);
                    if first_seen_while_running.is_none() && stdout.starts_with(b"first\n") {
                        first_seen_while_running = Some(!finished.load(Ordering::SeqCst));
                    }
                }
                ExecOutputChunk::Data {
                    stream: OutputStream::Stderr,
                    bytes,
                } => stderr.extend(bytes),
                ExecOutputChunk::Truncated => panic!("unexpected truncation"),
            }
        }
        (stdout, stderr, first_seen_while_running)
    };
    let (outcome, (stdout, stderr, first_seen_while_running)) =
        tokio::time::timeout(NO_HANG_TIMEOUT, async { tokio::join!(exec, watch) })
            .await
            .expect("execute_streaming() must not hang");
    let outcome = outcome.unwrap();

    assert_eq!(first_seen_while_running, Some(true));
    assert_eq!(stdout, b"first\nsecond\n");
    assert_eq!(stderr, b"oops\n");
    assert!(!outcome.cancelled);
    assert_eq!(outcome.output.stdout, stdout);
    assert_eq!(outcome.output.stderr, stderr);
    assert_eq!(outcome.output.exit_code, Some(0));
}

/// Issue #325: the local cap stops the live stream at the limit, sends
/// one `Truncated`, and the final result is the capped result.
#[tokio::test]
async fn test_execute_streaming_stops_forwarding_at_the_cap() {
    use ssh_manager_core::ssh::ExecOutputChunk;

    let mut transport = LocalTransport::new();
    const SMALL_LIMIT: usize = 4096;
    transport.set_max_output_bytes(SMALL_LIMIT);
    #[cfg(unix)]
    let command = "yes AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    #[cfg(windows)]
    let command = "for /L %i in (1,0,2) do @echo AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    let (sink, mut chunks) = ssh_manager_core::ssh::exec_output_channel();
    let (_cancel_tx, cancel_rx) = tokio::sync::oneshot::channel();

    let outcome = tokio::time::timeout(
        NO_HANG_TIMEOUT,
        transport.execute_streaming(command, None, cancel_rx, sink),
    )
    .await
    .expect("execute_streaming() must not hang on a flooding command")
    .expect("execute_streaming() should succeed despite truncation");

    let mut live = Vec::new();
    let mut truncated_events = 0;
    while let Some(chunk) = chunks.recv().await {
        match chunk {
            ExecOutputChunk::Data { bytes, .. } => {
                assert_eq!(truncated_events, 0, "no data after the cap");
                live.extend(bytes);
            }
            ExecOutputChunk::Truncated => truncated_events += 1,
        }
    }
    assert_eq!(live.len(), SMALL_LIMIT);
    assert_eq!(truncated_events, 1);
    assert!(outcome.output.truncated);
    let mut expected = live.clone();
    expected.extend_from_slice(crate::exec::TRUNCATION_NOTICE);
    assert_eq!(outcome.output.stdout, expected);
}

/// `sh -c` reads commands as the filter does; `cmd /C` does not, so on
/// Windows no command of the local pseudo-server runs without confirmation.
#[test]
fn test_command_shell_follows_the_local_shell() {
    assert_eq!(local_command_shell(true), CommandShell::Posix);
    assert_eq!(local_command_shell(false), CommandShell::Other);
    assert_eq!(
        LocalTransport::new().command_shell(),
        Some(local_command_shell(cfg!(unix)))
    );
}

/// Issue #2255: a double quote in the command reaches `cmd.exe` unchanged
/// (no `\"` from the C-runtime quoting of `Command::arg`).
#[cfg(windows)]
#[tokio::test]
async fn test_windows_execute_keeps_double_quotes() {
    let mut transport = LocalTransport::new();
    let output = transport.execute("echo \"a b\"").await.unwrap();
    assert_eq!(output.stdout, b"\"a b\"\r\n");
}

/// Issue #2255: a quoted path with a space reads a file.
#[cfg(windows)]
#[tokio::test]
async fn test_windows_execute_reads_file_from_quoted_path_with_space() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("a folder");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("note.txt"), b"hello").unwrap();
    let mut transport = LocalTransport::new();
    let command = format!("type \"{}\"", folder.join("note.txt").display());
    let output = transport.execute(&command).await.unwrap();
    assert_eq!(output.exit_code, Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "hello");
}

/// Issue #2255: a command that starts and ends with a quoted part keeps
/// both parts (`"<program>" "<argument>"`).
#[cfg(windows)]
#[tokio::test]
async fn test_windows_execute_command_starting_and_ending_with_quotes() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("a folder");
    std::fs::create_dir(&folder).unwrap();
    let script = folder.join("show.cmd");
    std::fs::write(&script, b"@echo off\r\necho got:%~1\r\n").unwrap();
    let arg_dir = dir.path().join("arg dir");
    let mut transport = LocalTransport::new();
    let command = format!("\"{}\" \"{}\"", script.display(), arg_dir.display());
    let output = transport.execute(&command).await.unwrap();
    assert_eq!(output.exit_code, Some(0));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim_end(),
        format!("got:{}", arg_dir.display())
    );
}

/// Issue #2255: the exit code survives the new command line.
#[cfg(windows)]
#[tokio::test]
async fn test_windows_execute_reports_exit_code_with_quotes() {
    let mut transport = LocalTransport::new();
    let output = transport.execute("echo \"a & b\"& exit 3").await.unwrap();
    assert_eq!(String::from_utf8_lossy(&output.stdout), "\"a & b\"\r\n");
    assert_eq!(output.exit_code, Some(3));
}

/// Issue #2241: dropping a shell ends its process although a read is still
/// pending.
#[cfg(unix)]
#[tokio::test]
async fn dropping_a_shell_with_a_pending_read_ends_its_process() {
    use std::time::Duration;

    let signal = |signal: &str, pid: &str| {
        std::process::Command::new("kill")
            .args([signal, pid])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    };
    // A plain `sh`, not `$SHELL`: no user configuration that could ask
    // questions at start-up.
    let pair = native_pty_system()
        .openpty(PortablePtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    let child = pair
        .slave
        .spawn_command(CommandBuilder::new("/bin/sh"))
        .unwrap();
    drop(pair.slave);
    let pid = child.process_id().expect("pid of the shell").to_string();
    let mut shell = LocalShell {
        writer: Arc::new(StdMutex::new(pair.master.take_writer().unwrap())),
        reader: Arc::new(StdMutex::new(pair.master.try_clone_reader().unwrap())),
        master: pair.master,
        child: Some(child),
    };
    assert!(signal("-0", &pid), "the shell runs");

    // Read until one stays pending, as the terminal actor leaves it.
    while tokio::time::timeout(Duration::from_millis(500), shell.read())
        .await
        .is_ok()
    {}
    drop(shell);

    let mut alive = true;
    for _ in 0..200 {
        alive = signal("-0", &pid);
        if !alive {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    if alive {
        // Releases the pending read, so a failure does not hang the runtime.
        signal("-9", &pid);
    }
    assert!(!alive, "the shell process {pid} survived the drop");
}
