//! Spec 0054, part 3: on the elevated channel, recursive delete, mode and
//! owner changes run on the server as one sudo command (`rm -rf`,
//! `chmod -R`, `chown -R`), but only with tools that are known to walk the
//! tree by open folder handles: GNU coreutils (`rm`, `chown`, `chmod`) and
//! BSD/macOS (`rm`, `chown`). BusyBox and every unknown tool walk by path;
//! there the command exits with [`EXIT_TOOLS_NOT_SAFE`] before touching
//! anything and the caller continues with the checked per-step path.
//!
//! What stays open, per tool family (Spec 0054, THREAT-MODEL.md §6):
//! - `rm`, `chown` (GNU, BSD/macOS): a folder below the root replaced by a
//!   link while the command runs is not followed.
//! - `chmod` (GNU coreutils only): from 9.5 on no link is followed. Older
//!   versions change each entry by its name and follow a link in the last
//!   component: an entry below the root replaced by a link between the
//!   tool's directory read and its change of that entry is followed. The
//!   window is one entry's step, not a whole level.
//! - The root and the folders above it: each operation enters a folder with
//!   `cd -P` and runs the tool on a name inside it (see
//!   [`ServerSideOp::target`]). A link at or above that folder before the
//!   `cd` is recognised by its physical path and ends the operation
//!   ([`EXIT_PATH_CHANGED`]); a replacement after the `cd` is not followed.
//!   For `rm` the entry itself is looked at before the command starts;
//!   replaced between that look and the tool's first step, `rm` removes the
//!   link itself.
//! - Everything else: the checked per-step path, whose window is one request
//!   between the check of a folder and the change in it.
//!
//! The probes, the folder entry and the tool run in one `/bin/sh` under the
//! same sudo, so they see the `PATH` the tool gets.
//!
//! The command goes through the login shell of the account like every exec
//! command; it is built for `/bin/sh -c` with [`shell_single_quote`], which
//! every common login shell reads the same way. The script is one line
//! (csh/tcsh cannot read a newline in quotes).

use ssh_manager_core::ssh::elevated::{
    is_valid_target_user, new_command_started_marker, new_sudo_done_marker, new_sudo_prompt_marker,
    shell_single_quote,
};

/// Exit code of the command when the tools on the server are not known to be
/// safe against a folder replaced by a link (BusyBox, unknown). Nothing was
/// changed; the caller uses the checked per-step path.
pub const EXIT_TOOLS_NOT_SAFE: i32 = 70;
/// Exit code when the root is not what the operation needs (a link, not a
/// folder for chmod/chown, missing for delete). Nothing was changed.
pub const EXIT_ROOT_NOT_PLAIN: i32 = 71;
/// Exit code when the folder entered is not the selected one physically: a
/// link at or above it replaced a folder. Nothing was changed; the caller
/// ends the operation with the tree-changed error instead of continuing.
pub const EXIT_PATH_CHANGED: i32 = 72;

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

impl ServerSideOp {
    /// Shell test: the tool is one that never follows a link below the root.
    /// `rm` and `chown -h`: GNU coreutils or BSD/macOS; `chmod`: GNU only
    /// (BSD/macOS `chmod` follows a link in the last component).
    fn tool_probe(self) -> String {
        let tool = match self {
            ServerSideOp::Delete => "rm",
            ServerSideOp::Chown { .. } => "chown",
            ServerSideOp::Chmod { .. } => "chmod",
        };
        let gnu = format!(r#"case "$({tool} --version 2>/dev/null)" in *'GNU coreutils'*) ;; *) "#);
        let bsd = r#"case "$(uname -s 2>/dev/null)" in Darwin|FreeBSD|OpenBSD|NetBSD|DragonFly) ;; *) exit 70;; esac;; esac"#;
        match self {
            ServerSideOp::Chmod { .. } => format!("{gnu}exit 70;; esac"),
            _ => format!("{gnu}{bsd}"),
        }
    }

    /// The script parts of this operation on the selected `path` (absolute,
    /// no trailing slash; `None` for a delete of `.`/`..`, which would not
    /// name the selected entry once its parent is entered).
    ///
    /// Every operation enters a folder with `cd -P` and requires that its
    /// physical path is the selected one ([`pin_physical`]): a link at or
    /// above it leads elsewhere, the command exits with
    /// [`EXIT_PATH_CHANGED`] and changes nothing. The tool then gets an
    /// operand relative to that folder, never a path that could be
    /// resolved again through a folder replaced meanwhile:
    /// - chmod/chown enter the root itself (it must be a real folder, not a
    ///   link: `chmod` follows a link given as operand, [`EXIT_ROOT_NOT_PLAIN`]
    ///   otherwise) and run on `.`.
    /// - delete enters the parent of the entry and removes it by its name
    ///   there. The entry must exist ([`EXIT_ROOT_NOT_PLAIN`] otherwise); a
    ///   link counts, `rm` removes the link itself.
    fn target(self, path: &str) -> Option<Target> {
        match self {
            ServerSideOp::Delete => {
                let (dir, name) = split_parent(path)?;
                Some(Target {
                    bindings: format!(
                        "d={}; n={}",
                        shell_single_quote(&dir),
                        shell_single_quote(name)
                    ),
                    check: format!(
                        r#"{}; [ -e "$n" ] || [ -h "$n" ] || exit {EXIT_ROOT_NOT_PLAIN}"#,
                        pin_physical("d")
                    ),
                    operand: r#""$n""#,
                })
            }
            ServerSideOp::Chmod { .. } | ServerSideOp::Chown { .. } => Some(Target {
                bindings: format!("p={}", shell_single_quote(path)),
                check: format!(
                    r#"{{ [ -d "$p" ] && [ ! -h "$p" ]; }} || exit {EXIT_ROOT_NOT_PLAIN}; {}"#,
                    pin_physical("p")
                ),
                operand: ".",
            }),
        }
    }
}

/// The script parts of an operation, see [`ServerSideOp::target`].
struct Target {
    bindings: String,
    check: String,
    operand: &'static str,
}

/// Shell: enter the folder in `$var` without following links and require
/// that the physical working directory is the selected path itself
/// (`$(...)` drops trailing newlines, hence the sentinel `x`). A folder
/// that cannot be entered is [`EXIT_ROOT_NOT_PLAIN`], a different physical
/// path [`EXIT_PATH_CHANGED`].
fn pin_physical(var: &str) -> String {
    format!(
        r#"cd -P -- "${var}" 2>/dev/null || exit {EXIT_ROOT_NOT_PLAIN}; w=$({{ /bin/pwd -P || /usr/bin/pwd -P; }} 2>/dev/null; echo x); [ "$w" = "$(printf '%s\nx' "${var}")" ] || exit {EXIT_PATH_CHANGED}"#
    )
}

/// The selected `path` (absolute, no trailing slash, not empty) as the
/// folder that holds it and the entry's name in it. `None` for a name that is
/// `.` or `..`.
fn split_parent(path: &str) -> Option<(String, &str)> {
    let (dir, name) = path.rsplit_once('/')?;
    if matches!(name, "" | "." | "..") {
        return None;
    }
    let dir = dir.trim_end_matches('/');
    Some((if dir.is_empty() { "/" } else { dir }.to_string(), name))
}

/// The exec line of a server-side operation and, when the stored sudo
/// password is to be fed, sudo's prompt marker in it.
#[derive(Debug, PartialEq, Eq)]
pub struct ServerSideCommand {
    pub command: String,
    pub prompt: Option<String>,
    /// Printed on stdout as the very first thing the shell under sudo does.
    /// A failed command whose stdout lacks it never got that far (sudo
    /// refused: not allowed, `-n` needs a password, wrong stored password):
    /// nothing ran, the caller may continue with the checked steps.
    pub started: String,
}

/// The exec line for `op` on `path` as `target_user`. With `password`, the
/// line is the single-prompt form of Spec 0018, section 5 (`sudo -S -p
/// '<prompt>' -v && …`), and [`ServerSideCommand::prompt`] is the marker the
/// transport waits for before it writes the stored password; without, sudo
/// must not ask (`-n`). Before the operation the line probes the tools and
/// the root (see the module docs) and exits with [`EXIT_TOOLS_NOT_SAFE`],
/// [`EXIT_ROOT_NOT_PLAIN`] or [`EXIT_PATH_CHANGED`] without changing
/// anything. `None` when the server-side path is not usable and the caller
/// falls back to the checked SFTP steps: an invalid user, a path with
/// control characters (csh/tcsh cannot quote them) or U+FFFD (a name that was
/// not valid UTF-8 and cannot be addressed), a path that is not absolute,
/// empty or the root folder, a delete of an entry named `.` or `..`, a chmod
/// with special bits, or a chown that changes nothing.
pub fn server_side_command(
    op: ServerSideOp,
    path: &str,
    target_user: &str,
    password: bool,
) -> Option<ServerSideCommand> {
    if !is_valid_target_user(target_user) || path.chars().any(|c| c.is_control() || c == '\u{FFFD}')
    {
        return None;
    }
    // `rm -rf dir/` on a link to a folder would empty the link's target; the
    // path is passed without trailing slashes, like the SFTP steps use it.
    let path = path.trim_end_matches('/');
    if path.is_empty() || !path.starts_with('/') {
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
    // The probes, the folder entry and the tool run in one shell **under the
    // same sudo**, so they see the `PATH` the tool itself gets (sudo's
    // `secure_path` can differ from the login account's).
    let target = op.target(path)?;
    let started = new_command_started_marker();
    let inner = format!(
        "printf '%s\\n' {}; {}; {}; {}; {tool} {}",
        shell_single_quote(&started),
        target.bindings,
        op.tool_probe(),
        target.check,
        target.operand,
    );
    let run = format!(
        "-u {target_user} -- /bin/sh -c {}",
        shell_single_quote(&inner)
    );
    let (script, prompt) = if password {
        // Spec 0018, section 5: sudo asks once, for `-v`; the transport
        // writes the password only after sudo's own prompt marker. The
        // operation runs on the credentials `-v` cached, `sudo -k` drops them
        // again, and the exit status stays the operation's.
        let (prompt, done) = (new_sudo_prompt_marker(), new_sudo_done_marker());
        let script = format!(
            "set +eu; sudo -S -p {} -v && printf '%s\\n' {} && sudo -n {run}; s=$?; sudo -k; exit \"$s\"",
            shell_single_quote(&prompt),
            shell_single_quote(&done),
        );
        (script, Some(prompt))
    } else {
        (format!("sudo -n {run}"), None)
    };
    Some(ServerSideCommand {
        command: format!("/bin/sh -c {}", shell_single_quote(&script)),
        prompt,
        started,
    })
}

/// The chosen numeric `mode` as a symbolic mode for GNU `chmod -R` that
/// gives the result of the checked steps (`recursive_entry_mode`): execute
/// is cleared everywhere first (`a-x`), then read and write as chosen,
/// execute as chosen plus `X` for every class with read, so folders stay
/// enterable and files get exactly the chosen bits. GNU `chmod` keeps the
/// setuid/setgid bits of a folder for these modes (other implementations
/// clear them, which is why only GNU `chmod` is used) and its sticky bit.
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
    let mut with_x = vec!["a-x".to_string()];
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
        let command =
            server_side_command(ServerSideOp::Chmod { mode: 0o640 }, "/srv/x", "root", false)
                .unwrap();
        assert!(
            command
                .command
                .contains("chmod -R -- a-x,u=rwX,g=rX,o-rwx "),
            "{command:?}"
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

    /// Whether the local `chmod` is GNU coreutils (the tool the server path
    /// is limited to); the real-tree test below only means something there.
    #[cfg(unix)]
    fn local_chmod_is_gnu() -> bool {
        std::process::Command::new("chmod")
            .arg("--version")
            .output()
            .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("GNU coreutils"))
    }

    /// On a real tree the command gives exactly what the checked steps give
    /// (`recursive_entry_mode`): files the chosen bits (an executable file
    /// loses execute unless chosen), folders the chosen bits plus execute
    /// for readable classes; a folder keeps its sticky and setgid bits.
    /// Runs the local GNU `chmod`.
    #[cfg(unix)]
    #[test]
    fn symbolic_modes_match_the_checked_steps_on_a_real_tree() {
        use std::os::unix::fs::PermissionsExt;
        if !local_chmod_is_gnu() {
            return;
        }
        let mode_of =
            |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o7777;
        let set = |p: &std::path::Path, m: u32| {
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap()
        };
        // Modes that leave the owner able to enter the folder (the test
        // reads the entries afterwards).
        for mode in [
            0o750, 0o640, 0o600, 0o444, 0o755, 0o644, 0o711, 0o744, 0o777,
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
            set(&exec, 0o755);
            set(&sticky, 0o1777);
            set(&setgid, 0o2755);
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

    #[test]
    fn delete_and_chown_build_one_sudo_command_under_sh() {
        let delete = server_side_command(ServerSideOp::Delete, "/srv/www/", "root", false).unwrap();
        assert_eq!(delete.prompt, None);
        assert!(
            delete
                .command
                .starts_with("/bin/sh -c 'sudo -n -u root -- /bin/sh -c "),
            "{delete:?}"
        );
        // The parent is entered and the entry removed by its name there.
        assert!(delete.command.contains("/srv"), "{delete:?}");
        assert!(delete.command.contains("rm -rf -- \"$n\""), "{delete:?}");
        assert!(delete.command.contains("cd -P -- \"$d\""), "{delete:?}");
        assert!(!delete.command.contains("/srv/www"), "{delete:?}");
        let chown = server_side_command(
            ServerSideOp::Chown {
                uid: Some(33),
                gid: None,
            },
            "/srv/it's",
            "www-data",
            true,
        )
        .unwrap();
        assert!(
            chown.command.contains("-u www-data -- /bin/sh -c "),
            "{chown:?}"
        );
        assert!(chown.command.contains("chown -R -P -h -- 33 "), "{chown:?}");
        // Spec 0018, section 5: sudo asks once, in `-v`, with its own marker;
        // the operation runs on the cached credentials, never on stdin.
        let prompt = chown.prompt.as_deref().unwrap();
        assert!(
            chown
                .command
                .contains(&format!("sudo -S -p '\\''{prompt}'\\'' -v && printf ")),
            "{chown:?}"
        );
        assert!(chown.command.contains("sudo -k; exit \"$s\""), "{chown:?}");
        assert!(chown.command.contains("'set +eu; sudo -S -p "), "{chown:?}");
        assert!(!chown.command.contains("-S -k"), "{chown:?}");
        // The shell under sudo prints its own marker first, before any probe,
        // so a failure without it is sudo's refusal (nothing ran).
        for command in [&delete, &chown] {
            assert!(command.started.starts_with("smart-ssh-started-"));
            let at = command.command.find(&command.started).unwrap();
            let binding = ["p=", "d="]
                .iter()
                .filter_map(|b| command.command.find(b))
                .min()
                .unwrap();
            assert!(at < binding, "{command:?}");
        }
    }

    /// Runs the root entry of chmod/chown under the local `sh`; `before_cd`
    /// is shell text run right before `cd` (a swap of `$p` in the check-to-use window).
    #[cfg(unix)]
    fn enter_root_locally(root: &std::path::Path, before_cd: &str) -> (i32, String) {
        let target = ServerSideOp::Chmod { mode: 0o700 }
            .target(&root.to_string_lossy())
            .unwrap();
        let script = format!(
            "{}; cd() {{ {before_cd}; command cd \"$@\"; }}; {}; pwd -P",
            target.bindings, target.check
        );
        let out = std::process::Command::new("/bin/sh")
            .args(["-c", &script])
            .output()
            .unwrap();
        (
            out.status.code().unwrap(),
            String::from_utf8_lossy(&out.stdout).trim().to_string(),
        )
    }

    /// A root replaced by a link between the check and the `cd` is not
    /// entered (the tool would run on the link's target); a plain root, and a
    /// name with spaces and glob characters, is.
    #[cfg(unix)]
    #[test]
    fn a_root_replaced_by_a_link_is_not_entered() {
        let base = tempfile::tempdir().unwrap();
        let base_path = std::fs::canonicalize(base.path()).unwrap();
        let outside = base_path.join("outside");
        std::fs::create_dir(&outside).unwrap();
        let root = base_path.join("a b*");
        std::fs::create_dir(&root).unwrap();
        let (code, cwd) = enter_root_locally(&root, ":");
        assert_eq!((code, cwd.as_str()), (0, root.to_str().unwrap()));
        let swap = format!(
            "rmdir \"$p\"; ln -s {} \"$p\"",
            shell_single_quote(&outside.to_string_lossy())
        );
        let (code, cwd) = enter_root_locally(&root, &swap);
        assert_eq!((code, cwd.as_str()), (EXIT_PATH_CHANGED, ""));
        // The physical path comes from the external `pwd`: a shell whose
        // built-in reports the selected path anyway does not hide the swap.
        let root2 = base_path.join("second");
        std::fs::create_dir(&root2).unwrap();
        let swap2 = format!(
            "pwd() {{ echo \"$p\"; }}; rmdir \"$p\"; ln -s {} \"$p\"",
            shell_single_quote(&outside.to_string_lossy())
        );
        let (code, _) = enter_root_locally(&root2, &swap2);
        assert_eq!(code, EXIT_PATH_CHANGED);
        // A trailing newline in the folder name survives the comparison.
        let nl_root = base_path.join("trail\n");
        std::fs::create_dir(&nl_root).unwrap();
        let (code, _) = enter_root_locally(&nl_root, ":");
        assert_eq!(code, 0);
        // A link as root from the start stops at the check.
        let (code, _) = enter_root_locally(&root, ":");
        assert_eq!(code, 71);
    }

    #[test]
    fn chmod_and_chown_run_on_the_entered_root() {
        for op in [
            ServerSideOp::Chmod { mode: 0o640 },
            ServerSideOp::Chown {
                uid: Some(1),
                gid: None,
            },
        ] {
            let command = server_side_command(op, "/srv/x", "root", false).unwrap();
            assert!(command.command.contains("cd -P -- "), "{command:?}");
        }
    }

    #[test]
    fn unusable_inputs_fall_back_to_the_sftp_steps() {
        for path in [
            "",
            "/",
            "//",
            "/srv/a\nb",
            "/srv/a\u{FFFD}b",
            "srv/x",
            "/srv/..",
            "/srv/.",
        ] {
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

    /// A directory with stand-in tools: `sudo` parses its options like the
    /// real one and runs the rest (`as <user>` first), `rm`, `chown` and
    /// `chmod` answer `--version` or print `ran <name>` and their arguments,
    /// `uname` answers `-s`.
    #[cfg(unix)]
    struct FakeServer {
        dir: tempfile::TempDir,
    }

    #[cfg(unix)]
    impl FakeServer {
        /// `version`: what the tools print for `--version`; `uname`: what
        /// `uname -s` prints.
        fn new(version: &str, uname: &str) -> Self {
            use std::os::unix::fs::PermissionsExt;
            let dir = tempfile::tempdir().unwrap();
            let tool = |name: &str, body: &str| {
                let path = dir.path().join(name);
                std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            };
            tool(
                "sudo",
                r#"user=; while [ $# -gt 0 ]; do case "$1" in
  -u) user=$2; shift 2;; -p) shift 2;; -n|-S|-k) shift;; -v) exit 0;;
  --) shift; break;; *) break;; esac; done
[ $# -gt 0 ] || exit 0
echo "as $user"; exec "$@""#,
            );
            for name in ["rm", "chown", "chmod"] {
                tool(
                    name,
                    &format!(
                        r#"if [ "$1" = --version ]; then echo '{version}'; exit 0; fi
echo "ran {name}"; for a; do printf '%s\n' "$a"; done"#
                    ),
                );
            }
            tool("uname", &format!("echo '{uname}'"));
            Self { dir }
        }

        /// Runs `line` under `shell`; returns the exit code and what the
        /// stand-ins printed (nothing when no tool was reached).
        fn run(
            &self,
            shell: &str,
            line: &str,
            cwd: &std::path::Path,
        ) -> (Option<i32>, Vec<String>) {
            let search = format!(
                "{}:{}",
                self.dir.path().display(),
                std::env::var("PATH").unwrap()
            );
            let out = std::process::Command::new(shell)
                .args(["-c", line])
                .env("PATH", search)
                .current_dir(cwd)
                .output()
                .unwrap();
            let args = String::from_utf8(out.stdout)
                .unwrap()
                .lines()
                .filter(|line| {
                    !line.starts_with("smart-ssh-sudo-done-")
                        && !line.starts_with("smart-ssh-started-")
                })
                .map(str::to_string)
                .collect();
            (out.status.code(), args)
        }
    }

    #[cfg(unix)]
    fn ops() -> [ServerSideOp; 3] {
        [
            ServerSideOp::Delete,
            ServerSideOp::Chmod { mode: 0o640 },
            ServerSideOp::Chown {
                uid: Some(1),
                gid: None,
            },
        ]
    }

    /// BusyBox or unknown tools: a probe exits 70 and changes nothing,
    /// so the caller takes the checked per-step path (rm, chown, chmod).
    #[cfg(unix)]
    #[test]
    fn busybox_and_unknown_tools_exit_before_anything_runs() {
        let tree = tempfile::tempdir().unwrap();
        // Canonical: the root check compares `pwd -P` with the path (the
        // temp folder is a link on macOS).
        let tree_path = tree.path().canonicalize().unwrap();
        let path = tree_path.to_str().unwrap();
        for version in [
            "",
            "BusyBox v1.36 multi-call binary",
            "tool (uutils coreutils) 0.0.1",
        ] {
            let server = FakeServer::new(version, "Linux");
            for op in ops() {
                let line = server_side_command(op, path, "root", false)
                    .unwrap()
                    .command;
                let (code, ran) = server.run("sh", &line, tree.path());
                assert_eq!(code, Some(EXIT_TOOLS_NOT_SAFE), "{version:?} {op:?}");
                assert!(
                    ran.iter().all(|l| !l.starts_with("ran ")),
                    "{version:?} {op:?}: {ran:?}"
                );
            }
        }
    }

    /// GNU coreutils use the server path for all three; BSD/macOS for rm and
    /// chown, but not for chmod (it follows a link in the last component).
    #[cfg(unix)]
    #[test]
    fn chmod_uses_the_server_path_only_with_gnu_coreutils() {
        let tree = tempfile::tempdir().unwrap();
        // Canonical: the root check compares `pwd -P` with the path (the
        // temp folder is a link on macOS).
        let tree_path = tree.path().canonicalize().unwrap();
        let path = tree_path.to_str().unwrap();
        let gnu = FakeServer::new("tool (GNU coreutils) 9.4", "Linux");
        for op in ops() {
            let line = server_side_command(op, path, "root", false)
                .unwrap()
                .command;
            let (code, ran) = gnu.run("sh", &line, tree.path());
            assert_eq!(code, Some(0), "{op:?}");
            assert_eq!(ran[0], "as root", "{op:?}");
            assert!(ran[1].starts_with("ran "), "{op:?}: {ran:?}");
        }
        for uname in ["Darwin", "FreeBSD", "OpenBSD"] {
            let bsd = FakeServer::new("illegal option", uname);
            for op in ops() {
                let line = server_side_command(op, path, "root", false)
                    .unwrap()
                    .command;
                let (code, ran) = bsd.run("sh", &line, tree.path());
                if matches!(op, ServerSideOp::Chmod { .. }) {
                    assert_eq!(code, Some(EXIT_TOOLS_NOT_SAFE), "{uname} {op:?}");
                    assert!(ran.iter().all(|l| !l.starts_with("ran ")));
                } else {
                    assert_eq!(code, Some(0), "{uname} {op:?}");
                    assert!(ran.iter().any(|l| l.starts_with("ran ")));
                }
            }
        }
    }

    /// A root that is a link is not followed by chmod/chown; a missing path
    /// is not reported as deleted; a link as delete root is removed itself
    /// (`rm` never follows it).
    #[cfg(unix)]
    #[test]
    fn the_root_is_checked_before_the_command_runs() {
        let tree = tempfile::tempdir().unwrap();
        let tree_path = tree.path().canonicalize().unwrap();
        let real = tree_path.join("real");
        std::fs::create_dir_all(real.join("sub")).unwrap();
        let link = tree_path.join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let missing = tree_path.join("missing");
        let server = FakeServer::new("tool (GNU coreutils) 9.4", "Linux");
        let run = |op, path: &std::path::Path| {
            let line = server_side_command(op, path.to_str().unwrap(), "root", false)
                .unwrap()
                .command;
            server.run("sh", &line, tree.path())
        };
        for op in &ops()[1..] {
            let (code, ran) = run(*op, &link);
            assert_eq!(code, Some(EXIT_ROOT_NOT_PLAIN), "{op:?} link");
            assert!(ran.iter().all(|l| !l.starts_with("ran ")));
            assert_eq!(run(*op, &missing).0, Some(EXIT_ROOT_NOT_PLAIN), "{op:?}");
            assert_eq!(run(*op, &real).0, Some(0), "{op:?} folder");
        }
        // A folder above the root that is a link leads `cd -P` elsewhere than
        // the selected path (what a root swapped for a link to a folder on
        // another filesystem looks like, whatever its inode number): the
        // physical path differs, so nothing runs.
        for op in &ops()[1..] {
            let (code, ran) = run(*op, &link.join("sub"));
            assert_eq!(code, Some(EXIT_PATH_CHANGED), "{op:?} below a link");
            assert!(ran.iter().all(|l| !l.starts_with("ran ")));
            assert_eq!(run(*op, &real.join("sub")).0, Some(0), "{op:?} sub");
        }
        let (code, ran) = run(ServerSideOp::Delete, &missing);
        assert_eq!(code, Some(EXIT_ROOT_NOT_PLAIN));
        assert!(
            ran.iter().all(|l| !l.starts_with("ran ")),
            "nothing deleted"
        );
        assert_eq!(run(ServerSideOp::Delete, &link).0, Some(0));
        assert_eq!(run(ServerSideOp::Delete, &real).0, Some(0));
    }

    /// A folder above the selected entry replaced by a link makes the delete
    /// command exit before `rm` runs, whatever the link leads to; the entry
    /// is removed by its name in the entered parent.
    #[cfg(unix)]
    #[test]
    fn a_parent_replaced_by_a_link_stops_the_delete() {
        let tree = tempfile::tempdir().unwrap();
        let tree_path = tree.path().canonicalize().unwrap();
        let real = tree_path.join("real");
        std::fs::create_dir_all(real.join("t")).unwrap();
        let other = tree_path.join("other");
        std::fs::create_dir_all(other.join("t")).unwrap();
        let link = tree_path.join("link");
        std::os::unix::fs::symlink(&other, &link).unwrap();
        let server = FakeServer::new("rm (GNU coreutils) 9.4", "Linux");
        let run = |path: &std::path::Path| {
            let line =
                server_side_command(ServerSideOp::Delete, path.to_str().unwrap(), "root", false)
                    .unwrap()
                    .command;
            server.run("sh", &line, tree.path())
        };
        let (code, ran) = run(&link.join("t"));
        assert_eq!(code, Some(EXIT_PATH_CHANGED));
        assert!(ran.iter().all(|l| !l.starts_with("ran ")), "{ran:?}");
        let (code, ran) = run(&real.join("t"));
        assert_eq!(code, Some(0));
        assert!(ran.iter().any(|l| l == "ran rm"), "{ran:?}");
    }

    #[test]
    fn the_selected_entry_is_split_into_parent_and_name() {
        assert_eq!(split_parent("/srv/www"), Some(("/srv".into(), "www")));
        assert_eq!(split_parent("/srv//www"), Some(("/srv".into(), "www")));
        assert_eq!(split_parent("/www"), Some(("/".into(), "www")));
        assert_eq!(split_parent("www"), None);
        assert_eq!(split_parent("/srv/.."), None);
        assert_eq!(split_parent("/srv/."), None);
    }

    /// The path reaches the tool as exactly one argument in every installed
    /// login shell (the stand-in tool prints its arguments).
    #[cfg(unix)]
    #[test]
    fn the_path_reaches_the_tool_as_one_argument_in_every_login_shell() {
        let tree = tempfile::tempdir().unwrap();
        let server = FakeServer::new("rm (GNU coreutils) 9.4", "Linux");
        let shells: Vec<&str> = ["sh", "bash", "dash", "zsh", "csh", "tcsh", "fish"]
            .into_iter()
            .filter(|shell| {
                std::process::Command::new(shell)
                    .args(["-c", "true"])
                    .output()
                    .is_ok_and(|o| o.status.success())
            })
            .collect();
        for path in [r"x\';id;echo '", "a!#b", "$(id) `id`", "-rf"] {
            // The tool gets the name inside the entered parent.
            let full = tree.path().canonicalize().unwrap().join(path);
            std::fs::write(&full, "x").unwrap();
            let line =
                server_side_command(ServerSideOp::Delete, full.to_str().unwrap(), "root", false)
                    .unwrap()
                    .command;
            for shell in &shells {
                let (code, args) = server.run(shell, &line, tree.path());
                assert_eq!(code, Some(0), "{shell} {path}");
                assert_eq!(
                    args,
                    ["as root", "ran rm", "-rf", "--", path],
                    "{shell} {path}"
                );
            }
        }
    }
}
