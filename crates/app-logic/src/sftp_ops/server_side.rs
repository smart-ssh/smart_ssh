//! Spec 0054, part 3: on the elevated channel, recursive delete and owner
//! changes run on the server as one sudo command (`rm -rf`, `chown -R`).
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
/// the root folder, or a chown that changes nothing.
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

#[cfg(test)]
mod tests {
    use super::*;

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
