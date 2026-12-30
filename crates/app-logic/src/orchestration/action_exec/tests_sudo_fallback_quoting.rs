//! Spec 0020, section 4.3: the privileged write fallback runs `cp`, `ln`,
//! `rm` and `install` under `/bin/sh -c`, so the login shell of the server account only reads
//! one quoted word. The commands built here are run through every login
//! shell installed on the test machine with a stand-in `sudo` that prints
//! its arguments: each path must arrive as exactly one argument.

use ssh_manager_core::ai::AiEvent;
use ssh_manager_core::ssh::mock::MockSftpSession;

use crate::events::TestEmitter;
use crate::orchestration::approval::ApprovedFileWrite;
use crate::orchestration::outgoing::EvaluatedOutgoing;
use crate::orchestration::remote_files::execute_write_remote_file;
use crate::orchestration::run_chat_turn;
use ssh_manager_core::audit::LedgerSource;
use ssh_manager_core::ssh::CommandShell;

use super::super::test_support::*;
use super::*;

/// Runs a write proposal for `path` that hits a permission error, with a
/// stored sudo password; returns the commands sent with the password and
/// all emitted events.
async fn sudo_fallback_for(path: &str) -> (Vec<String>, Vec<serde_json::Value>) {
    let transport = MockSshTransport::default()
        .with_prefix_response(
            "/bin/sh -c 'smart_ssh_run() { sudo -S sh -c '\\''ulimit -f ",
            output(""),
        )
        .with_prefix_response(
            "/bin/sh -c 'smart_ssh_run() { sudo -S sh -c '\\''b=$3; ",
            output(""),
        )
        .with_prefix_response(
            "/bin/sh -c 'smart_ssh_run() { sudo -S sh -c '\\''[ -e ",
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
    ["sh", "bash", "dash", "mksh", "zsh", "csh", "tcsh", "fish"]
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
/// `sudo` that prints each argument NUL-terminated instead of running anything.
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
        .split_terminator('\0')
        .map(str::to_string)
        .collect()
}

#[cfg(unix)]
#[tokio::test]
async fn test_sudo_fallback_paths_reach_copy_ln_rm_and_install_unchanged_in_every_login_shell() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let sudo = bin.join("sudo");
    std::fs::write(&sudo, "#!/bin/sh\nfor a; do printf '%s\\0' \"$a\"; done\n").unwrap();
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
        "/etc/a\nb\r\u{1b}c.conf".to_string(),
        "-rf".to_string(),
    ] {
        let (commands, _) = sudo_fallback_for(&path).await;
        // Backup copy (bounded `cat` in `sh -c` with the paths as
        // positional arguments, after an exclusive `mkdir`), link, removal of
        // the copy and its directory, install.
        assert_eq!(commands.len(), 4, "{path}: {commands:?}");
        for shell in &shells {
            let cp = arguments_seen_by_sudo(shell, &commands[0], &bin);
            assert_eq!(cp.len(), 8, "{shell} {path}: {cp:?}");
            assert_eq!(cp[..3], ["-S", "sh", "-c"], "{shell} {path}");
            assert!(cp[3].contains("cat -- \"$src\" >&3"), "{shell}: {cp:?}");
            assert_eq!(cp[7], path, "{shell}");
            assert!(cp[5].starts_with(&path), "{shell}: {cp:?}");
            assert!(cp[6].starts_with("copy."), "{shell}: {cp:?}");
            let ln = arguments_seen_by_sudo(shell, &commands[1], &bin);
            assert_eq!(ln.len(), 8, "{shell} {path}: {ln:?}");
            assert_eq!(ln[..3], ["-S", "sh", "-c"], "{shell} {path}");
            assert!(ln[3].contains("ln -n -- \"$2\" \"$b\""), "{shell}: {ln:?}");
            assert_eq!(ln[5..7], cp[5..7], "{shell}");
            assert!(ln[7].starts_with(&path), "{shell}: {ln:?}");
            let rm = arguments_seen_by_sudo(shell, &commands[2], &bin);
            assert_eq!(rm.len(), 7, "{shell} {path}: {rm:?}");
            assert!(rm[3].contains("rm -f -- \"$2\""), "{shell}: {rm:?}");
            assert_eq!(rm[5..], cp[5..7], "{shell} {path}");
            let install = arguments_seen_by_sudo(shell, &commands[3], &bin);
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

/// A path with a NUL byte cannot be passed on and is refused before any
/// command runs; every other control character is data now. The filter denies
/// such a proposal (issue #2330), so the write is called as an approved one to
/// reach the fallback's own check.
#[tokio::test]
async fn test_sudo_fallback_refuses_only_a_path_with_a_nul_byte() {
    let path = "/etc/a\0b";
    let transport = MockSshTransport::default();
    let stdin_calls = transport.stdin_calls_handle();
    let mut session = test_session_allowing_everything(vec![AiEvent::Done], transport);
    session.set_sudo_password_for_tests(Some(secrecy::SecretString::from("pw".to_string())));
    let sftp = MockSftpSession::new().with_permission_denied(path);
    session.set_sftp_for_tests(Box::new(sftp)).await;
    let approved = ApprovedFileWrite::new(
        path.to_string(),
        "neu".to_string(),
        EvaluatedOutgoing {
            shell: Some(CommandShell::Posix),
            sudo_password_decided: true,
            ..Default::default()
        },
    );

    let emitter = TestEmitter::default();
    execute_write_remote_file(
        &session,
        Uuid::new_v4(),
        Uuid::new_v4(),
        approved,
        &emitter,
        &InMemoryProfileStore::default(),
        false,
        true,
        LedgerSource::User,
    )
    .await;

    assert!(stdin_calls.lock().unwrap().is_empty());
    let events = emitter.events.lock().unwrap();
    assert!(
        events.iter().any(|(_, e)| e.to_string().contains("NUL")),
        "{events:?}"
    );
}

/// The text the login shell reads holds nothing of the path: only the fixed
/// script and octal digits.
#[tokio::test]
async fn test_sudo_fallback_wire_text_holds_no_path_text() {
    let (commands, _) = sudo_fallback_for("/etc/a b'!$`\n-rf.conf").await;
    assert_eq!(commands.len(), 4, "{commands:?}");
    for cmd in &commands {
        assert!(!cmd.contains("etc") && !cmd.contains("-rf"), "{cmd}");
        assert!(!cmd.contains("a b") && !cmd.contains("conf"), "{cmd}");
        assert!(!cmd.contains('\n'), "{cmd}");
    }
}

/// The real `cp`, `ln`, `rm` and `install` get the paths unchanged, also for
/// names with quotes, `!`, `$`, a backtick, spaces, a newline, and a relative
/// name that starts with `-`. A stand-in `sudo` drops `-S` and runs the rest.
#[cfg(unix)]
#[test]
fn test_sudo_fallback_commands_work_on_hostile_names() {
    use ssh_manager_core::ssh::elevated::sh_command_with_data_args;
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let sudo = bin.join("sudo");
    std::fs::write(&sudo, "#!/bin/sh\nshift\nexec \"$@\"\n").unwrap();
    std::fs::set_permissions(&sudo, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let work = dir.path().join("work");
    std::fs::create_dir(&work).unwrap();
    let run = |body: &str, args: &[&str]| {
        let line = sh_command_with_data_args(body, args);
        let out = std::process::Command::new("/bin/sh")
            .args(["-c", &line])
            .current_dir(&work)
            .env("PATH", &path)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
    };
    for name in [
        "a'b!c$d`e f\ng\\h",
        "-rf",
        "-t",
        "tail\n\n",
        "caf\u{e9} \"x\" ;touch pwned",
    ] {
        let copy = format!("{name}.copy");
        let link = format!("{name}.link");
        let installed = format!("{name}.inst");
        std::fs::write(work.join(name), "x").unwrap();
        run("sudo -S cp -p -- \"$1\" \"$2\"", &[name, &copy]);
        assert!(work.join(&copy).exists(), "cp {name:?}");
        run("sudo -S ln -n -- \"$1\" \"$2\"", &[&copy, &link]);
        assert!(work.join(&link).exists(), "ln {name:?}");
        run(
            "sudo -S install -m 644 -- \"$1\" \"$2\"",
            &[name, &installed],
        );
        assert!(work.join(&installed).exists(), "install {name:?}");
        for f in [&copy, &link, &installed] {
            run("sudo -S rm -f -- \"$1\"", &[f]);
            assert!(!work.join(f).exists(), "rm {f:?}");
        }
        assert!(work.join(name).exists(), "the source of {name:?} is gone");
    }
    assert!(!work.join("pwned").exists());
}
