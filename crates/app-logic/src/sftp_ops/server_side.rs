//! Spec 0054, part 3: on the elevated channel, recursive delete, mode and
//! owner changes run on the server as one sudo command (`rm -rf`,
//! `chmod -R`, `chown -R`).
//! GNU coreutils and the BSD tools walk the tree by open folder handles and
//! never descend through a link met on the way, so a folder replaced while
//! they run cannot lead them out of the selected folder. Other builds (for
//! example busybox) walk by path; the command therefore checks the tool
//! first and only runs a known one: `rm` and `chown` from GNU coreutils or
//! on a BSD system (macOS included), `chmod` from GNU coreutils only (BSD
//! and busybox `chmod` drop setuid/setgid of folders with `u=`/`g=`).
//! Otherwise it ends with [`EXIT_TOOL_UNKNOWN`] and the caller takes the
//! checked SFTP steps.
//!
//! What stays: GNU `chmod` before coreutils 9.5 changes the entry by name
//! after its check, so an entry swapped for a link at that very moment can
//! still have the link's target changed. That is the same short window the
//! checked SFTP steps have; `rm` and `chown -h` do not have it.
//!
//! The command goes through the login shell of the account like every exec
//! command; it is built for `/bin/sh -c` with [`shell_single_quote`], which
//! every common login shell reads the same way. Under sudo a second
//! `/bin/sh -c` runs the checks and then the tool as the elevated user.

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

/// Exit code of the server command: the tool is not one known to walk the
/// tree safely.
pub const EXIT_TOOL_UNKNOWN: i32 = 97;
/// Exit code of the server command: the selected entry is gone, or is not
/// a folder of its own (a link) where the tool needs one.
pub const EXIT_PATH_CHANGED: i32 = 98;

/// Shell test that the tool `name` is GNU coreutils, or (with `bsd`) that
/// the system is a BSD; else the script ends with [`EXIT_TOOL_UNKNOWN`].
fn tool_check(name: &str, bsd: bool) -> String {
    let other = if bsd {
        format!(
            "case $(uname) in Darwin|FreeBSD|OpenBSD|NetBSD|DragonFly) ;; *) exit {EXIT_TOOL_UNKNOWN};; esac"
        )
    } else {
        format!("exit {EXIT_TOOL_UNKNOWN}")
    };
    format!(r#"case $({name} --version 2>/dev/null) in *"GNU coreutils"*) ;; *) {other};; esac"#)
}

/// The exec line for `op` on `path` as `target_user`. With `password`, sudo
/// reads the stored password from stdin (`-S -k`, empty prompt); without, it
/// must not ask (`-n`). Under sudo, `/bin/sh` checks the tool
/// ([`EXIT_TOOL_UNKNOWN`]) and the selected entry ([`EXIT_PATH_CHANGED`]:
/// for delete it must exist, for mode and owner it must be a folder and not
/// a link) before it runs the tool. `None` when the server-side path is not
/// usable and the caller falls back to the checked SFTP steps: an invalid
/// user, a path with control characters (csh/tcsh cannot quote them) or
/// with U+FFFD (a name that did not arrive as UTF-8 and would name another
/// entry), an empty path or the root folder, a chmod with special bits, or
/// a chown that changes nothing.
pub fn server_side_command(
    op: ServerSideOp,
    path: &str,
    target_user: &str,
    password: bool,
) -> Option<String> {
    if !is_valid_target_user(target_user)
        || path
            .chars()
            .any(|c| c.is_control() || c == char::REPLACEMENT_CHARACTER)
    {
        return None;
    }
    // `rm -rf dir/` on a link to a folder would empty the link's target; the
    // path is passed without trailing slashes, like the SFTP steps use it.
    let path = path.trim_end_matches('/');
    if path.is_empty() {
        return None;
    }
    let quoted = shell_single_quote(path);
    let (check, tool) = match op {
        ServerSideOp::Delete => (
            format!(
                "{}; [ -e {quoted} ] || [ -h {quoted} ] || exit {EXIT_PATH_CHANGED}",
                tool_check("rm", true)
            ),
            "rm -rf --".to_string(),
        ),
        ServerSideOp::Chmod { mode } => (
            tool_check("chmod", false),
            format!("chmod -R -- {}", symbolic_mode(mode)?),
        ),
        // `-P`: no link is followed (also the default); `-h`: a link met
        // on the way gets the owner itself, never its target.
        ServerSideOp::Chown { uid, gid } => {
            let owner = match (uid, gid) {
                (Some(u), Some(g)) => format!("{u}:{g}"),
                (Some(u), None) => u.to_string(),
                (None, Some(g)) => format!(":{g}"),
                (None, None) => return None,
            };
            (
                tool_check("chown", true),
                format!("chown -R -P -h -- {owner}"),
            )
        }
    };
    let check = match op {
        ServerSideOp::Delete => check,
        _ => format!(
            "{check}; [ -d {quoted} ] || exit {EXIT_PATH_CHANGED}; [ -h {quoted} ] && exit {EXIT_PATH_CHANGED}"
        ),
    };
    let script = format!("{check}; exec {tool} {quoted}");
    let sudo = if password {
        "sudo -S -k -p ''"
    } else {
        "sudo -n"
    };
    let inner = format!(
        "{sudo} -u {target_user} -- /bin/sh -c {}",
        shell_single_quote(&script)
    );
    Some(format!("/bin/sh -c {}", shell_single_quote(&inner)))
}

/// The chosen numeric `mode` as a symbolic mode for `chmod -R` that gives
/// the result of the checked steps (`recursive_entry_mode`): read and write
/// as chosen, execute as chosen plus `X` for every class with read, so
/// folders stay enterable.
///
/// `X` looks at the mode as changed so far: `a-x` first clears execute,
/// so a file that was executable does not keep it, and the parts with `X`
/// come before an explicitly chosen execute could count. Others are set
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
    Some(format!("a-x,{}", with_x.join(",")))
}

#[cfg(test)]
mod tests_script;
