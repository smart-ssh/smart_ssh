use super::*;

/// The script `/bin/sh` runs under sudo, taken out of `command` by a
/// stand-in `sudo` that prints its arguments.
#[cfg(unix)]
fn sudo_args(command: &str, shell: &str) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    let out = std::process::Command::new(shell)
        .args(["-c", command])
        .env(
            "PATH",
            stand_in_path(dir.path(), "for a; do printf '%s\\n' \"$a\"; done"),
        )
        .output()
        .unwrap();
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect()
}

/// A `PATH` with a stand-in `sudo` (running `body`) in `dir` first.
#[cfg(unix)]
fn stand_in_path(dir: &std::path::Path, body: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    let sudo = dir.join("sudo");
    std::fs::write(&sudo, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&sudo, std::fs::Permissions::from_mode(0o755)).unwrap();
    format!("{}:{}", dir.display(), std::env::var("PATH").unwrap())
}

/// Runs `command` with a stand-in `sudo` that runs what follows `--`;
/// `fake` names tools to replace by a script that prints `BusyBox`.
#[cfg(unix)]
fn run(command: &str, fake: &[&str]) -> std::process::Output {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    for tool in fake {
        let path = dir.path().join(tool);
        std::fs::write(&path, "#!/bin/sh\necho 'BusyBox v1.36.1'\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::process::Command::new("sh")
        .args(["-c", command])
        .env(
            "PATH",
            stand_in_path(
                dir.path(),
                "while [ \"$1\" != -- ]; do shift; done; shift; exec \"$@\"",
            ),
        )
        .output()
        .unwrap()
}

#[cfg(unix)]
fn gnu(tool: &str) -> bool {
    std::process::Command::new(tool)
        .arg("--version")
        .output()
        .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("GNU coreutils"))
}

#[cfg(unix)]
fn bsd() -> bool {
    std::process::Command::new("uname").output().is_ok_and(|o| {
        let name = String::from_utf8_lossy(&o.stdout);
        ["Darwin", "FreeBSD", "OpenBSD", "NetBSD", "DragonFly"].contains(&name.trim())
    })
}

#[test]
fn chosen_modes_translate_to_symbolic_modes() {
    for (mode, symbolic) in [
        (0o750, "a-x,u=rwx,g=rx,o-rwx"),
        (0o640, "a-x,u=rwX,g=rX,o-rwx"),
        (0o600, "a-x,u=rwX,g=,o-rwx"),
        (0o444, "a-x,u=rX,g=rX,o+rX,o-w"),
        (0o755, "a-x,u=rwx,g=rx,o+rx,o-w"),
        (0o644, "a-x,u=rwX,g=rX,o+rX,o-w"),
        (0o744, "a-x,g=rX,o+rX,u=rwx,o-w"),
        (0o711, "a-x,u=rwx,g=x,o+x,o-rw"),
        (0o000, "a-x,u=,g=,o-rwx"),
        (0o777, "a-x,u=rwx,g=rwx,o+rwx"),
    ] {
        assert_eq!(symbolic_mode(mode).as_deref(), Some(symbolic), "{mode:o}");
    }
    for mode in [0o4755, 0o2750, 0o1777] {
        assert_eq!(symbolic_mode(mode), None, "{mode:o}");
    }
    assert_eq!(
        server_side_command(
            ServerSideOp::Chmod { mode: 0o2750 },
            "/srv/x",
            "root",
            false
        ),
        None
    );
}

/// On a real tree the command gives what the checked steps give
/// (`recursive_entry_mode`); a folder keeps its sticky and setgid bit.
/// Runs the local `chmod`, only where it is GNU coreutils (the only
/// `chmod` the server path uses).
#[cfg(unix)]
#[test]
fn symbolic_modes_match_the_checked_steps_on_a_real_tree() {
    use std::os::unix::fs::PermissionsExt;
    if !gnu("chmod") {
        eprintln!("skipped: the local chmod is not GNU coreutils");
        return;
    }
    let mode_of = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o7777;
    let set = |p: &std::path::Path, m: u32| {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap()
    };
    // Modes that leave the owner able to enter the folder (the test reads
    // the entries afterwards).
    for mode in [
        0o750, 0o640, 0o600, 0o444, 0o755, 0o711, 0o744, 0o777, 0o644,
    ] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("d");
        let sticky = dir.join("shared");
        let setgid = dir.join("group");
        std::fs::create_dir_all(&sticky).unwrap();
        std::fs::create_dir_all(&setgid).unwrap();
        let plain = dir.join("plain");
        let exec = dir.join("exec");
        std::fs::write(&plain, "x").unwrap();
        std::fs::write(&exec, "x").unwrap();
        set(&plain, 0o644);
        set(&exec, 0o711);
        set(&sticky, 0o1777);
        set(&setgid, 0o2775);
        let out = std::process::Command::new("chmod")
            .args(["-R", "--", &symbolic_mode(mode).unwrap()])
            .arg(&dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "{mode:o} {out:?}");
        let folder = mode | ((mode & 0o444) >> 2);
        let modes = (
            mode_of(&dir),
            mode_of(&sticky),
            mode_of(&setgid),
            mode_of(&plain),
            mode_of(&exec),
        );
        set(&sticky, 0o755);
        set(&setgid, 0o755);
        set(&dir, 0o755);
        assert_eq!(
            modes,
            (folder, folder | 0o1000, folder | 0o2000, mode, mode),
            "{mode:o}"
        );
    }
}

/// The command line reaches `sudo` with the same arguments in every
/// installed login shell, and the script under it names the path as one
/// argument.
#[cfg(unix)]
#[test]
fn the_path_reaches_the_tool_as_one_argument_in_every_login_shell() {
    let shells: Vec<&str> = ["sh", "bash", "dash", "zsh", "csh", "tcsh", "fish"]
        .into_iter()
        .filter(|shell| {
            std::process::Command::new(shell)
                .args(["-c", "true"])
                .output()
                .is_ok_and(|o| o.status.success())
        })
        .collect();
    for path in [r"/srv/x\';id;echo '", "/srv/a!#b", "/srv/$(id) `id`", "-rf"] {
        let line = server_side_command(ServerSideOp::Delete, path, "root", false).unwrap();
        let expected = sudo_args(&line, "sh");
        assert_eq!(expected[..6], ["-n", "-u", "root", "--", "/bin/sh", "-c"]);
        assert!(
            expected[6].ends_with(&format!("exec rm -rf -- {}", shell_single_quote(path))),
            "{}",
            expected[6]
        );
        for shell in &shells {
            assert_eq!(sudo_args(&line, shell), expected, "{shell} {path}");
        }
    }
    let line = server_side_command(
        ServerSideOp::Chown {
            uid: Some(33),
            gid: None,
        },
        "/srv/it's",
        "www-data",
        true,
    )
    .unwrap();
    let args = sudo_args(&line, "sh");
    assert_eq!(args[..7], ["-S", "-k", "-p", "", "-u", "www-data", "--"]);
    assert!(args[9].contains("chown -R -P -h -- 33 "), "{}", args[9]);
}

/// Under the stand-in `sudo` the script runs for real: a known tool does
/// the work, an unknown one or a changed path ends with its own exit code
/// and leaves the tree alone.
#[cfg(unix)]
#[test]
fn the_script_runs_only_known_tools_on_the_selected_folder() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("d");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("sub/f"), "x").unwrap();
    let path = dir.to_str().unwrap();
    let delete = server_side_command(ServerSideOp::Delete, path, "root", false).unwrap();
    let chmod =
        server_side_command(ServerSideOp::Chmod { mode: 0o750 }, path, "root", false).unwrap();

    // A busybox `rm` or `chmod` never runs: the checked steps take over.
    for (command, tool) in [(&chmod, "chmod"), (&delete, "rm")] {
        let out = run(command, &[tool]);
        if tool == "rm" && bsd() {
            continue;
        }
        assert_eq!(out.status.code(), Some(EXIT_TOOL_UNKNOWN), "{tool} {out:?}");
    }
    assert!(dir.join("sub/f").exists());

    // A selected folder swapped for a link is not followed.
    let elsewhere = root.path().join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let link = root.path().join("link");
    std::os::unix::fs::symlink(&elsewhere, &link).unwrap();
    let on_link = server_side_command(
        ServerSideOp::Chmod { mode: 0o750 },
        link.to_str().unwrap(),
        "root",
        false,
    )
    .unwrap();
    if gnu("chmod") {
        assert_eq!(run(&on_link, &[]).status.code(), Some(EXIT_PATH_CHANGED));
        assert_eq!(run(&chmod, &[]).status.code(), Some(0));
    } else {
        assert_eq!(run(&on_link, &[]).status.code(), Some(EXIT_TOOL_UNKNOWN));
    }

    if gnu("rm") || bsd() {
        assert_eq!(run(&delete, &[]).status.code(), Some(0));
        assert!(!dir.exists());
        // Gone (or never there): not reported as deleted.
        assert_eq!(run(&delete, &[]).status.code(), Some(EXIT_PATH_CHANGED));
    }
}

#[test]
fn unusable_inputs_fall_back_to_the_sftp_steps() {
    for path in ["", "/", "//", "/srv/a\nb", "/srv/a\u{FFFD}b"] {
        assert_eq!(
            server_side_command(ServerSideOp::Delete, path, "root", false),
            None,
            "{path:?}"
        );
    }
    assert_eq!(
        server_side_command(ServerSideOp::Delete, "/srv/x", "root;id", false),
        None
    );
    assert_eq!(
        server_side_command(
            ServerSideOp::Chown {
                uid: None,
                gid: None
            },
            "/srv/x",
            "root",
            false
        ),
        None
    );
}
