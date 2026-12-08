//! Spec 0054, part 3: on the elevated channel, recursive delete, mode and
//! owner changes run on the server as one sudo command (`rm -rf`,
//! `chmod -R`, `chown -R`).
//! These tools walk the tree by open folder handles and never follow a link
//! met on the way, so a folder replaced while they run cannot lead them out
//! of the selected folder. Over SFTP every step is a separate request by
//! path, which leaves a short window between check and change.
//!
//! The command goes through the login shell of the account like every exec
//! command; it is built for `/bin/sh -c` with [`shell_single_quote`], which
//! every common login shell reads the same way.

use ssh_manager_core::ssh::elevated::{is_valid_target_user, shell_single_quote};

/// What runs on the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerSideOp {
    Delete,
    /// The mode chosen in the dialog; see [`symbolic_mode`].
    Chmod {
        mode: u32,
    },
    /// Numeric ids; `None` keeps each entry's current owner or group.
    Chown {
        uid: Option<u32>,
        gid: Option<u32>,
    },
}

/// The exec line for `op` on `path` as `target_user`. With `password`, sudo
/// reads the stored password from stdin (`-S -k`, empty prompt); without, it
/// must not ask (`-n`). `None` when the server-side path is not usable and
/// the caller falls back to the checked SFTP steps: an invalid user, a path
/// with control characters (csh/tcsh cannot quote them), an empty path or
/// the root folder, a chmod with special bits, or a chown that changes
/// nothing.
pub fn server_side_command(
    op: ServerSideOp,
    path: &str,
    target_user: &str,
    password: bool,
) -> Option<String> {
    if !is_valid_target_user(target_user) || path.chars().any(char::is_control) {
        return None;
    }
    // `rm -rf dir/` on a link to a folder would empty the link's target; the
    // path is passed without trailing slashes, like the SFTP steps use it.
    let path = path.trim_end_matches('/');
    if path.is_empty() {
        return None;
    }
    let tool = match op {
        ServerSideOp::Delete => "rm -rf --".to_string(),
        ServerSideOp::Chmod { mode } => format!("chmod -R -- {}", symbolic_mode(mode)?),
        // `-P`: no link is followed (also the default); `-h`: a link met
        // on the way gets the owner itself, never its target.
        ServerSideOp::Chown { uid, gid } => {
            let owner = match (uid, gid) {
                (Some(u), Some(g)) => format!("{u}:{g}"),
                (Some(u), None) => u.to_string(),
                (None, Some(g)) => format!(":{g}"),
                (None, None) => return None,
            };
            format!("chown -R -P -h -- {owner}")
        }
    };
    let sudo = if password {
        "sudo -S -k -p ''"
    } else {
        "sudo -n"
    };
    let inner = format!(
        "{sudo} -u {target_user} -- {tool} {}",
        shell_single_quote(path)
    );
    Some(format!("/bin/sh -c {}", shell_single_quote(&inner)))
}

/// The chosen numeric `mode` as a symbolic mode for `chmod -R` that gives
/// the result of the checked steps (`recursive_entry_mode`): read and write
/// as chosen, execute as chosen plus `X` for every class with read, so
/// folders stay enterable. The one difference: a file that is already
/// executable keeps execute for the classes with read.
///
/// `X` looks at the mode as changed so far, so the parts with `X` come
/// first, before an explicitly chosen execute could count. Others are set
/// with `+`/`-`, never `o=`, which would clear a folder's sticky bit.
/// `None` for a mode with setuid, setgid or sticky: that keeps the checked
/// steps, which apply special bits to folders only.
pub fn symbolic_mode(mode: u32) -> Option<String> {
    if mode & 0o7000 != 0 {
        return None;
    }
    let mut with_x = Vec::new();
    let mut rest = Vec::new();
    for (class, shift) in [('u', 6), ('g', 3), ('o', 0)] {
        let bits = (mode >> shift) & 0o7;
        let (r, w, x) = (bits & 4 != 0, bits & 2 != 0, bits & 1 != 0);
        let auto_x = r && !x;
        let set: String = [(r, 'r'), (w, 'w'), (x, 'x'), (auto_x, 'X')]
            .into_iter()
            .filter_map(|(on, c)| on.then_some(c))
            .collect();
        let target = if auto_x { &mut with_x } else { &mut rest };
        if class != 'o' {
            target.push(format!("{class}={set}"));
            continue;
        }
        if !set.is_empty() {
            target.push(format!("o+{set}"));
        }
        let clear: String = [(!r, 'r'), (!w, 'w'), (!x && !auto_x, 'x')]
            .into_iter()
            .filter_map(|(off, c)| off.then_some(c))
            .collect();
        if !clear.is_empty() {
            rest.push(format!("o-{clear}"));
        }
    }
    with_x.append(&mut rest);
    Some(with_x.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chosen_modes_translate_to_symbolic_modes() {
        for (mode, symbolic) in [
            (0o750, "u=rwx,g=rx,o-rwx"),
            (0o640, "u=rwX,g=rX,o-rwx"),
            (0o600, "u=rwX,g=,o-rwx"),
            (0o444, "u=rX,g=rX,o+rX,o-w"),
            (0o755, "u=rwx,g=rx,o+rx,o-w"),
            (0o644, "u=rwX,g=rX,o+rX,o-w"),
            (0o744, "g=rX,o+rX,u=rwx,o-w"),
            (0o711, "u=rwx,g=x,o+x,o-rw"),
            (0o000, "u=,g=,o-rwx"),
            (0o777, "u=rwx,g=rwx,o+rwx"),
        ] {
            assert_eq!(symbolic_mode(mode).as_deref(), Some(symbolic), "{mode:o}");
        }
        for mode in [0o4755, 0o2750, 0o1777] {
            assert_eq!(symbolic_mode(mode), None, "{mode:o}");
        }
        assert_eq!(
            server_side_command(ServerSideOp::Chmod { mode: 0o640 }, "/srv/x", "root", false)
                .as_deref(),
            Some(r"/bin/sh -c 'sudo -n -u root -- chmod -R -- u=rwX,g=rX,o-rwx '\''/srv/x'\'''")
        );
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
    /// (`recursive_entry_mode`), except that an executable file keeps
    /// execute for the classes with read; a folder keeps its sticky bit.
    /// Runs the local `chmod`.
    #[cfg(unix)]
    #[test]
    fn symbolic_modes_match_the_checked_steps_on_a_real_tree() {
        use std::os::unix::fs::PermissionsExt;
        let mode_of =
            |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o7777;
        let set = |p: &std::path::Path, m: u32| {
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap()
        };
        // Modes that leave the owner able to enter the folder (the test
        // reads the entries afterwards).
        for mode in [0o750, 0o640, 0o600, 0o444, 0o755, 0o711, 0o744, 0o777] {
            let root = tempfile::tempdir().unwrap();
            let dir = root.path().join("d");
            let sticky = dir.join("shared");
            std::fs::create_dir_all(&sticky).unwrap();
            let plain = dir.join("plain");
            let exec = dir.join("exec");
            std::fs::write(&plain, "x").unwrap();
            std::fs::write(&exec, "x").unwrap();
            set(&plain, 0o644);
            set(&exec, 0o711);
            set(&sticky, 0o1777);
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
                mode_of(&plain),
                mode_of(&exec),
            );
            set(&sticky, 0o755);
            set(&dir, 0o755);
            assert_eq!(modes, (folder, folder | 0o1000, mode, folder), "{mode:o}");
        }
    }

    #[test]
    fn delete_and_chown_build_one_sudo_command_under_sh() {
        assert_eq!(
            server_side_command(ServerSideOp::Delete, "/srv/www/", "root", false).as_deref(),
            Some(r"/bin/sh -c 'sudo -n -u root -- rm -rf -- '\''/srv/www'\'''")
        );
        assert_eq!(
            server_side_command(
                ServerSideOp::Chown {
                    uid: Some(33),
                    gid: None
                },
                "/srv/it's",
                "www-data",
                true
            )
            .as_deref(),
            Some(
                r"/bin/sh -c 'sudo -S -k -p '\'''\'' -u www-data -- chown -R -P -h -- 33 '\''/srv/it'\'''\\''\'''\''s'\'''"
            )
        );
    }

    #[test]
    fn unusable_inputs_fall_back_to_the_sftp_steps() {
        for path in ["", "/", "//", "/srv/a\nb"] {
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

    /// The command line reaches `sudo` with exactly these arguments in
    /// every installed login shell (a stand-in `sudo` prints them).
    #[cfg(unix)]
    #[test]
    fn the_path_reaches_the_tool_as_one_argument_in_every_login_shell() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let sudo = dir.path().join("sudo");
        std::fs::write(&sudo, "#!/bin/sh\nfor a; do printf '%s\\n' \"$a\"; done\n").unwrap();
        std::fs::set_permissions(&sudo, std::fs::Permissions::from_mode(0o755)).unwrap();
        let search = format!(
            "{}:{}",
            dir.path().display(),
            std::env::var("PATH").unwrap()
        );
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
            for shell in &shells {
                let out = std::process::Command::new(shell)
                    .args(["-c", &line])
                    .env("PATH", &search)
                    .output()
                    .unwrap();
                let args: Vec<String> = String::from_utf8(out.stdout)
                    .unwrap()
                    .lines()
                    .map(str::to_string)
                    .collect();
                assert_eq!(
                    args,
                    ["-n", "-u", "root", "--", "rm", "-rf", "--", path],
                    "{shell} {path}"
                );
            }
        }
    }
}
