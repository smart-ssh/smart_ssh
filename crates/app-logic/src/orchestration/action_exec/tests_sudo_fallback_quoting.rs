//! Spec 0020, section 4.3: the privileged write fallback runs `cp`, `ln`,
//! `rm` and `install` under `/bin/sh -c`, so the login shell of the server account only reads
//! one quoted word. The commands built here are run through every login
//! shell installed on the test machine with a stand-in `sudo` that prints
//! its arguments: each path must arrive as exactly one argument.

use ssh_manager_core::ai::AiEvent;
use ssh_manager_core::ssh::mock::MockSftpSession;

use crate::events::TestEmitter;
use crate::orchestration::run_chat_turn;

use super::super::test_support::*;
use super::*;

/// Runs a write proposal for `path` that hits a permission error, with a
/// stored sudo password; returns the commands sent with the password and
/// all emitted events.
async fn sudo_fallback_for(path: &str) -> (Vec<String>, Vec<serde_json::Value>) {
    let transport = MockSshTransport::default()
        .with_prefix_response("/bin/sh -c 'sudo -S sh -c '\\''ulimit -f ", output(""))
        .with_prefix_response("/bin/sh -c 'sudo -S ln -n -- ", output(""))
        .with_prefix_response("/bin/sh -c 'sudo -S rm -f -- ", output(""))
        .with_prefix_response("/bin/sh -c 'sudo -S rmdir -- ", output(""))
        .with_prefix_response("/bin/sh -c 'sudo -S install -m ", output(""));
    let stdin_calls = transport.stdin_calls_handle();
    let mut session = test_session_allowing_everything(
        vec![
            AiEvent::ActionProposed(AiAction::WriteRemoteFile {
                path: path.to_string(),
                content: "neu".to_string(),
            }),
            AiEvent::Done,
        ],
        transport,
    );
    session.set_sudo_password_for_tests(Some(secrecy::SecretString::from("pw".to_string())));
    // The privileged `ln` made the backup: `lstat` finds a regular file there.
    let sftp = MockSftpSession::new()
        .with_file(path, b"alt".to_vec())
        .with_permission_denied(path)
        .with_lstat_prefix(format!("{path}.smartssh-backup-"), false, false);
    session.set_sftp_for_tests(Box::new(sftp)).await;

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
        .map(|(cmd, _)| cmd.clone())
        .collect();
    let events = emitter
        .events
        .lock()
        .unwrap()
        .iter()
        .map(|(_, payload)| payload.clone())
        .collect();
    (commands, events)
}

/// Login shells installed here (csh, tcsh, zsh and fish are optional).
#[cfg(unix)]
fn installed_login_shells() -> Vec<&'static str> {
    ["sh", "bash", "dash", "zsh", "csh", "tcsh", "fish"]
        .into_iter()
        .filter(|shell| {
            std::process::Command::new(shell)
                .args(["-c", "true"])
                .output()
                .is_ok_and(|o| o.status.success())
        })
        .collect()
}

/// Runs `line` like the SSH exec channel does (`<shell> -c <line>`) with a
/// `sudo` that prints one argument per line instead of running anything.
#[cfg(unix)]
fn arguments_seen_by_sudo(shell: &str, line: &str, bin: &std::path::Path) -> Vec<String> {
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let out = std::process::Command::new(shell)
        .args(["-c", line])
        .env("PATH", path)
        .output()
        .unwrap();
    assert!(out.status.success(), "{shell}: {out:?}");
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect()
}

#[cfg(unix)]
#[tokio::test]
async fn test_sudo_fallback_paths_reach_cp_ln_rm_and_install_unchanged_in_every_login_shell() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let sudo = bin.join("sudo");
    std::fs::write(&sudo, "#!/bin/sh\nfor a; do printf '%s\\n' \"$a\"; done\n").unwrap();
    std::fs::set_permissions(&sudo, std::fs::Permissions::from_mode(0o755)).unwrap();
    let marker = dir.path().join("ran");
    let marker = marker.display();

    let shells = installed_login_shells();
    assert!(shells.contains(&"sh"));
    for path in [
        "/etc/plain.conf".to_string(),
        "/etc/it's here.conf".to_string(),
        r"/etc/a\b.conf".to_string(),
        format!(r"/etc/x\';touch {marker};echo '"),
        format!(r"/etc/x'\'';touch {marker};echo '\''"),
        format!("/etc/$(touch {marker})`touch {marker}`"),
        "/etc/!x/!#/a!!".to_string(),
        "-t/etc/cron.d".to_string(),
    ] {
        let (commands, _) = sudo_fallback_for(&path).await;
        // Backup copy (bounded `cp -p` in `sh -c` with the paths as
        // positional arguments, after an exclusive `mkdir`), link, removal of the
        // copy and its directory, install.
        assert_eq!(commands.len(), 5, "{path}: {commands:?}");
        for shell in &shells {
            let cp = arguments_seen_by_sudo(shell, &commands[0], &bin);
            assert_eq!(cp.len(), 8, "{shell} {path}: {cp:?}");
            assert_eq!(cp[..3], ["-S", "sh", "-c"], "{shell} {path}");
            assert!(cp[3].contains("cp -p -- \"$1\" \"$2\""), "{shell}: {cp:?}");
            assert_eq!(cp[5], path, "{shell}");
            assert!(cp[6].starts_with(&path), "{shell}: {cp:?}");
            let ln = arguments_seen_by_sudo(shell, &commands[1], &bin);
            assert_eq!(ln.len(), 6, "{shell} {path}: {ln:?}");
            assert_eq!(ln[..4], ["-S", "ln", "-n", "--"], "{shell} {path}");
            assert_eq!(ln[4], cp[6], "{shell}");
            assert!(ln[5].starts_with(&path), "{shell}: {ln:?}");
            let rm = arguments_seen_by_sudo(shell, &commands[2], &bin);
            assert_eq!(
                rm,
                ["-S", "rm", "-f", "--", cp[6].as_str()],
                "{shell} {path}"
            );
            let rmdir = arguments_seen_by_sudo(shell, &commands[3], &bin);
            assert_eq!(
                rmdir,
                ["-S", "rmdir", "--", cp[7].as_str()],
                "{shell} {path}"
            );
            assert!(cp[6].starts_with(&format!("{}/", cp[7])), "{shell}");
            let install = arguments_seen_by_sudo(shell, &commands[4], &bin);
            assert_eq!(install.len(), 7, "{shell} {path}: {install:?}");
            assert_eq!(
                install[..5],
                ["-S", "install", "-m", "644", "--"],
                "{shell}"
            );
            assert_eq!(install[6], path, "{shell}");
        }
        assert!(
            !dir.path().join("ran").exists(),
            "{path} ran a command in a login shell"
        );
    }
}

#[tokio::test]
async fn test_sudo_fallback_refuses_a_path_with_control_characters() {
    for path in ["/etc/a\nb.conf", "/etc/a\rb", "/etc/a\u{1b}b"] {
        let (commands, events) = sudo_fallback_for(path).await;
        assert!(commands.is_empty(), "{path:?}: {commands:?}");
        assert!(
            events
                .iter()
                .any(|e| e.to_string().contains("Steuerzeichen")),
            "{path:?}: {events:?}"
        );
    }
}
