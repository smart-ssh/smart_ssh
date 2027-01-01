//! Several interactive shells on one connection (issue #2241), against real
//! sshd containers. Scenarios `terminals-current` and `terminals-maxsessions`
//! (see `tests/sshd/README.md`).

mod sshd_support;

use ssh_manager_core::ssh::{InteractiveShell, PtySize, SshError};
use sshd_support::{connect_scenario, step};

const SIZE: PtySize = PtySize { cols: 80, rows: 24 };

/// Runs an arithmetic `echo`; the sum appears only in the output, not in the
/// echoed input line.
async fn assert_usable(shell: &mut dyn InteractiveShell) {
    step("shell write", shell.write(b"echo $((20000+22222))\n"))
        .await
        .expect("shell is writable");
    let mut seen = String::new();
    while !seen.contains("42222") {
        let chunk = step("shell read", shell.read())
            .await
            .expect("shell is readable");
        assert!(!chunk.is_empty(), "shell ended unexpectedly: {seen:?}");
        seen.push_str(&String::from_utf8_lossy(&chunk));
    }
}

/// Reads until the shell reports its end.
async fn read_to_end(shell: &mut dyn InteractiveShell) {
    step("shell end", async {
        while !shell.read().await.expect("read until the end").is_empty() {}
    })
    .await;
}

#[ignore = "needs sshd containers, see tests/sshd/README.md"]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exit_in_one_shell_leaves_the_other_usable() {
    let mut t = connect_scenario("terminals-current").await;
    let mut first = step("first shell", t.open_shell(SIZE)).await.unwrap();
    let mut second = step("second shell", t.open_shell(SIZE)).await.unwrap();
    assert_usable(first.as_mut()).await;
    assert_usable(second.as_mut()).await;

    step("exit", first.write(b"exit\n")).await.unwrap();
    read_to_end(first.as_mut()).await;
    step("close ended shell", first.close()).await.ok();

    assert_usable(second.as_mut()).await;
    assert!(
        t.connection_loss_watch()
            .expect("loss watch")
            .borrow()
            .is_none(),
        "the connection stays up"
    );
}

#[ignore = "needs sshd containers, see tests/sshd/README.md"]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_one_shell_frees_its_session_channel() {
    let mut t = connect_scenario("terminals-maxsessions").await;
    let mut first = step("first shell", t.open_shell(SIZE)).await.unwrap();
    assert_usable(first.as_mut()).await;

    let err = match step("second shell", t.open_shell(SIZE)).await {
        Ok(_) => panic!("MaxSessions 1 must refuse a second shell"),
        Err(e) => e,
    };
    assert_ne!(err, SshError::Timeout, "a refusal must not be a hang");
    assert_usable(first.as_mut()).await;

    // The server's only session channel is free again only if close() really
    // closed the first one. The server releases it a moment after the close.
    step("close", first.close()).await.unwrap();
    let mut again = step("shell after close", async {
        loop {
            match t.open_shell(SIZE).await {
                Ok(shell) => break shell,
                Err(_) => tokio::time::sleep(std::time::Duration::from_millis(100)).await,
            }
        }
    })
    .await;
    assert_usable(again.as_mut()).await;
}
