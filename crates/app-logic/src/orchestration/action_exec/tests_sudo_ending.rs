//! Issue #2194: the POSIX stored-password ending behaves the same whatever
//! state the login shell's rc files leave behind.

use ssh_manager_core::ssh::CommandShell;

use super::*;
#[cfg(unix)]
use crate::orchestration::test_support::under_posix_sh_inner;

fn markers() -> SudoMarkers {
    SudoMarkers {
        prompt: "m:".to_string(),
        done: "d:".to_string(),
    }
}

/// Runs `line` the way a POSIX login shell would after `rc` (its rc state),
/// with a fake `sudo` in front on `PATH` that logs its arguments and, for
/// `-n`, runs the rest. Returns (exit code, sudo calls).
#[cfg(unix)]
fn run_fed_under_login_shell(rc: &str, line: &str, fake_cmd_status: i32) -> (i32, String) {
    run_fed_in("/bin/sh", rc, line, fake_cmd_status)
}

/// [`run_fed_under_login_shell`] with `shell` as the outer shell.
#[cfg(unix)]
fn run_fed_in(shell: &str, rc: &str, line: &str, fake_cmd_status: i32) -> (i32, String) {
    let dir = std::env::temp_dir().join(format!("sudo-ending-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let log = dir.join("log");
    let sudo = dir.join("sudo");
    std::fs::write(
        &sudo,
        format!(
            "#!/bin/sh\necho \"$*\" >> '{}'\ncase \"$1\" in -n) shift; \"$@\"; exit $?;; esac\nexit 0\n",
            log.display()
        ),
    )
    .unwrap();
    let ls = dir.join("failing");
    std::fs::write(&ls, format!("#!/bin/sh\nexit {fake_cmd_status}\n")).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        for f in [&sudo, &ls] {
            std::fs::set_permissions(f, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    // `sh -c "<rc>; <line>"` stands for the login shell reading the line
    // after its rc files set their state.
    let status = std::process::Command::new(shell)
        .arg("-c")
        .arg(format!("{rc}\n{line}"))
        .env("PATH", format!("{}:/usr/bin:/bin", dir.display()))
        .status()
        .unwrap();
    let calls = std::fs::read_to_string(&log).unwrap_or_default();
    std::fs::remove_dir_all(&dir).ok();
    (status.code().unwrap(), calls)
}

/// Issue #2194: the POSIX ending drops the cached credentials and reports
/// the command's exit code whatever the login shell's rc state is.
#[cfg(unix)]
#[test]
fn test_posix_ending_survives_login_shell_state() {
    let line = command_with_stdin_password_flag("sudo failing", &markers(), CommandShell::Posix)
        .expect("fed");
    for rc in ["readonly s=0", "set -e", "readonly s=0; set -e", ":"] {
        let (code, calls) = run_fed_under_login_shell(rc, &line, 7);
        assert_eq!(code, 7, "{rc}: {calls}");
        assert!(
            calls.lines().last() == Some("-k"),
            "{rc}: sudo -k must run last: {calls}"
        );
    }
}

/// Counter-proof for the test above: the old unwrapped ending fails it.
#[cfg(unix)]
#[test]
fn test_unwrapped_ending_is_broken_by_login_shell_state() {
    let old =
        "sudo -S -p 'm:' -v && printf '%s\\n' 'd:' && sudo -n failing; s=$?; sudo -k; exit $s";
    let (_, calls) = run_fed_under_login_shell("set -e", old, 7);
    assert!(!calls.contains("-k"), "{calls}");
}

/// Issue #2194: quotes, `$` and spaces in the command reach `sudo -n` as
/// typed.
#[cfg(unix)]
#[test]
fn test_posix_form_keeps_quotes_dollar_and_spaces() {
    let cmd = "sudo printf %s 'it'\"'\"'s $HOME  x'";
    let line = command_with_stdin_password_flag(cmd, &markers(), CommandShell::Posix);
    let line = line.expect("fed");
    let inner = line.strip_prefix("/bin/sh -c ").expect("wrapped");
    let out = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(format!("printf '%s' {inner}"))
        .output()
        .unwrap();
    let echoed = String::from_utf8(out.stdout).unwrap();
    assert!(
        echoed.contains(" && sudo -n printf %s 'it'\"'\"'s $HOME  x'; "),
        "{echoed}"
    );
}

/// Issue #2194: the inner form starts with `set +eu` and quotes the status,
/// so an inherited `errexit` or `IFS` of a `/bin/sh` cannot end it early or
/// change the code.
#[test]
fn test_posix_form_resets_errexit_and_quotes_status() {
    let line =
        command_with_stdin_password_flag("sudo ls", &markers(), CommandShell::Posix).expect("fed");
    assert!(line.starts_with("/bin/sh -c 'set +eu; sudo -S "), "{line}");
    assert!(line.ends_with("exit \"$s\"'"), "{line}");
}

/// Issue #2194: a command with bash-only `$'…'` / `$"…"` quoting is read
/// differently by dash than by the plain-sudo gate, so it is not fed.
#[test]
fn test_posix_form_is_not_fed_for_dollar_quoting() {
    for cmd in [
        "sudo echo $'a\\'; id; #'",
        "sudo echo $\"a\"",
        "sudo ls $'x'",
    ] {
        assert_eq!(
            command_with_stdin_password_flag(cmd, &markers(), CommandShell::Posix),
            None,
            "{cmd}"
        );
    }
}

/// Issue #2194: the inner form, run by a shell that has `errexit` set or a
/// hostile `IFS`, still runs `sudo -k` last and reports the command's code.
#[cfg(unix)]
#[test]
fn test_inner_form_survives_inherited_errexit_and_ifs() {
    if !std::path::Path::new("/bin/bash").exists()
        && !std::path::Path::new("/usr/bin/bash").exists()
    {
        return;
    }
    let line = command_with_stdin_password_flag("sudo failing", &markers(), CommandShell::Posix)
        .expect("fed");
    let inner = under_posix_sh_inner(&line);
    for rc in ["set -e", "IFS=7", "set -e; IFS=7"] {
        let (code, calls) = run_fed_in("bash", rc, &inner, 7);
        assert_eq!(code, 7, "{rc}: {calls}");
        assert_eq!(calls.lines().last(), Some("-k"), "{rc}: {calls}");
    }
}

/// Issue #2194: an inherited `nounset` (bash as `/bin/sh`) must not abort the
/// ending at an unset variable in the command and skip `sudo -k`.
#[cfg(unix)]
#[test]
fn test_inner_form_survives_inherited_nounset() {
    if !std::path::Path::new("/bin/bash").exists()
        && !std::path::Path::new("/usr/bin/bash").exists()
    {
        return;
    }
    let line =
        command_with_stdin_password_flag("sudo failing $NOPE", &markers(), CommandShell::Posix)
            .expect("fed");
    let inner = under_posix_sh_inner(&line);
    assert!(inner.starts_with("set +eu; "), "{inner}");
    for rc in ["set -u", "set -eu"] {
        let (code, calls) = run_fed_in("bash", rc, &inner, 7);
        assert_eq!(code, 7, "{rc}: {calls}");
        assert_eq!(calls.lines().last(), Some("-k"), "{rc}: {calls}");
    }
}

/// Issue #2194: parameter expansions the gate cannot read the same in bash
/// and dash are not fed on a POSIX shell.
#[test]
fn test_posix_form_is_not_fed_for_exotic_expansions() {
    for cmd in [
        "sudo echo ${a:-b}",
        "sudo echo ${a[1]}",
        "sudo echo ${!a}",
        "sudo echo $[1+1]",
    ] {
        assert_eq!(
            command_with_stdin_password_flag(cmd, &markers(), CommandShell::Posix),
            None,
            "{cmd}"
        );
    }
}
