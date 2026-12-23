//! The privileged backup copy of the sudo write fallback (Spec 0020, 4.3).

use uuid::Uuid;

use ssh_manager_core::ssh::elevated::shell_single_quote;
use ssh_manager_core::ssh::{CommandOutput, RemoteEntry, SftpSession, SshError};

use super::{
    backup_size_mismatch, execute_privileged, privileged_exit_result, run_privileged,
    under_posix_sh,
};
use crate::orchestration::approval::ApprovedFileWrite;
use crate::session::Session;

/// Exit status a POSIX shell reports for a child killed by `SIGXFSZ`
/// (128 + 25), which is what `RLIMIT_FSIZE` raises when `cp` writes past it.
const EXIT_FILE_SIZE_LIMIT: i32 = 153;

/// Bytes per block of the shell's `ulimit -f`. POSIX (and `dash`, and `bash`
/// in POSIX mode, which is how `sh` runs it) counts 512-byte blocks; a shell
/// counting 1024 bytes only makes the limit looser, never tighter.
const ULIMIT_BLOCK_BYTES: u64 = 512;

/// Exit status the copy script reports when `mkdir` of the private directory
/// failed, most likely because something already sits at its name. Nothing was
/// created then, so the cleanup must not touch that name.
const EXIT_PRIVATE_DIR_EXISTS: i32 = 154;

/// Exit status the copy script reports when the entered directory is not owned
/// by root: another user replaced the directory between `mkdir` and `cd`. The
/// directory is not ours, so nothing is copied and nothing is cleaned up.
const EXIT_PRIVATE_DIR_REPLACED: i32 = 155;

/// Shell prefix that enters the directory `$1` and proceeds only if the
/// directory entered is the kind of directory the copy step creates: owned by
/// the effective user (root under `sudo`), a real directory, and with the owner
/// holding rwx and group and other holding neither read nor write (`mkdir`
/// creates 711). Ownership alone does not prove that: another user can swap in a
/// symlink to a root-owned directory that others may write to (`/tmp`) and
/// plant entries there. `cd -P` resolves a symlink once, so the checked
/// directory is the one all following relative names refer to; the checks run
/// on `.`, not on a path that could be swapped again.
const ENTER_OWN_DIR: &str = "cd -P -- \"$1\" && [ -O . ] && \
     [ -n \"$(find . -prune -type d -perm -700 ! -perm -004 ! -perm -002 ! -perm -040 ! -perm -020)\" ]";

/// Shell test that the directory entered holds nothing yet (`find` prints
/// every entry below `.` but not `.` itself). Only the owner can add entries to
/// a directory that passes [`ENTER_OWN_DIR`], so it stays empty. `find` printing
/// nothing and then `echo x` makes a failing `find` fail the test too.
const DIR_IS_EMPTY: &str = "[ \"$(find . ! -name . -prune && echo x)\" = x ]";

/// Shell test that the copy `$2` in the entered directory is a regular file and
/// not a symlink (`-f` follows links, so `-L` is tested too).
const COPY_IS_REGULAR_FILE: &str = "[ -f \"$2\" ] && [ ! -L \"$2\" ]";

/// The privileged copy of `path` to `name`, a file inside the new directory
/// `dir`. `mkdir` creates the directory exclusively (it fails on any existing
/// entry, a symlink included, and never follows one), and only root can create
/// entries in it (mode 711: the SFTP user may look up the known name, nobody
/// else may create anything). The script then enters the directory and checks
/// that root owns it, that group and other can neither read nor write it and that it is empty,
/// so a directory swapped in after `mkdir` (possible where other users may
/// rename entries of the parent) is never written to: `cp -p` writes the
/// relative `name` into the working directory, which nobody else can write to.
/// A failed `mkdir` ends the script with [`EXIT_PRIVATE_DIR_EXISTS`], a foreign
/// directory with [`EXIT_PRIVATE_DIR_REPLACED`]. A relative `path` is made absolute first.
/// With a known `old_size` the copy runs under `ulimit -f` of `old_size` plus
/// one probe byte (rounded up to whole blocks), so a file that grew or is
/// endless cannot fill the disk; without one nothing bounds it. Paths are
/// passed as quoted positional arguments of `sh -c`; the password stays on
/// stdin. The trailing `exit $?` keeps the shell the parent of `cp` (bash would
/// otherwise exec it), so a `SIGXFSZ` death surfaces as exit status 153 rather
/// than as a signal exit without a code.
/// The caller runs it under [`under_posix_sh`], like every command here.
fn privileged_copy_command(path: &str, dir: &str, name: &str, old_size: Option<u64>) -> String {
    let (path, dir, name) = (
        shell_single_quote(path),
        shell_single_quote(dir),
        shell_single_quote(name),
    );
    let limit = match old_size {
        Some(size) => format!(
            "ulimit -f {} && ",
            size.saturating_add(1).div_ceil(ULIMIT_BLOCK_BYTES)
        ),
        None => String::new(),
    };
    // Positional arguments: the directory ($1), the name ($2), the source ($3).
    format!(
        "sudo -S sh -c '{limit}src=$3; case \"$src\" in /*) ;; *) src=$PWD/$src;; esac; \
         {{ mkdir -m 711 -- \"$1\" || exit {EXIT_PRIVATE_DIR_EXISTS}; }} && \
         {{ {ENTER_OWN_DIR} && {DIR_IS_EMPTY} || exit {EXIT_PRIVATE_DIR_REPLACED}; }} && \
         cp -p -- \"$src\" \"$2\"; exit $?' sh {dir} {name} {path}"
    )
}

/// `true` if the failed privileged copy hit the file-size limit.
fn hit_file_size_limit(output: &CommandOutput, tmp: &str) -> bool {
    let stderr = String::from_utf8_lossy(&output.stderr);
    output.exit_code == Some(EXIT_FILE_SIZE_LIMIT)
        || is_cp_write_error_too_large(&stderr)
        || is_cp_copy_error_too_large(&stderr, tmp)
        || stderr.contains("File size limit exceeded")
}

/// `true` for a `cp: error writing '…': File too large` line; the phrase
/// alone (e.g. in a file name or another tool's message) does not count. The
/// line is not anchored at its start: `sudo -S` writes its password prompt to
/// stderr without a newline, so `cp`'s message can follow the prompt.
fn is_cp_write_error_too_large(stderr: &str) -> bool {
    stderr.lines().any(|line| {
        line.split_once("cp: error writing ")
            .is_some_and(|(_, rest)| rest.trim_end().ends_with(": File too large"))
    })
}

/// `true` for the copy-failure wording of GNU coreutils 9.x, which names source
/// and target (`cp: error copying '<src>' to '<tmp>': File too large`). `cp`
/// quotes names its own way (single quotes, a double-quoted name when it contains
/// a `'`, and in a C locale a non-ASCII byte as `'$'\303\251'` pieces), so the
/// target is not rebuilt: the line must end with the random ASCII suffix of our
/// temporary target, a closing quote and the error.
/// The suffix cannot occur in another tool's line or an unrelated path. Like
/// the write form it may follow the sudo prompt.
fn is_cp_copy_error_too_large(stderr: &str, tmp: &str) -> bool {
    let Some((_, suffix)) = tmp.rsplit_once('.') else {
        return false;
    };
    if suffix.is_empty() || !suffix.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return false;
    }
    ["'", "\"", "\u{2019}"].iter().any(|quote| {
        let tail = format!("{suffix}{quote}: File too large");
        stderr.lines().any(|line| {
            line.split_once("cp: error copying ")
                .is_some_and(|(_, rest)| rest.trim_end().ends_with(&tail))
        })
    })
}

/// Copies `path` to `backup` as root without ever overwriting or writing
/// through whatever already sits at the backup name or at the intermediate
/// names: `cp -p` into a file in a private directory that `mkdir` creates
/// exclusively at a random name next to `backup` (a failed `mkdir` fails the
/// backup and leaves that entry alone), then a hard link (`ln -n`, no `-f`, no
/// `-T`, which BSD and macOS lack) from the copy to `backup`, then removal of
/// the copy and its directory.
/// Every privileged step enters the private directory and checks that root owns
/// it and that group and other can neither read nor write it ([`ENTER_OWN_DIR`]); the copy
/// step also that it is empty, the link and the cleanup that the copy is a
/// regular file and no symlink. A directory that another user swaps in where
/// the parent allows renaming (or a symlink to a root-owned directory that
/// others may write to) fails these checks and is not written to, linked from
/// or cleaned. What guarantees that `backup` holds the copy is the `ln` inside
/// that checked directory; the SFTP check below reads the copy through its path
/// again and can only turn a swap into a failure. Only the final `rmdir` and
/// the `ln` target `backup` resolve a path again; `rmdir` removes nothing but
/// an empty directory, and `backup` is the name the user asked for.
/// `ln` without `-f` fails on an existing file or symlink and `-n` keeps it
/// from descending into a symlink to a directory. Without `-T` an existing
/// real directory is not refused but receives the link as an entry named like
/// the copy. So before `ln` the backup name must not exist over SFTP, and
/// after `ln` it must be a regular file (`lstat`, no symlink following) that
/// matches the copy in size, mode, owner, group and modification time
/// (SFTP has no inode, so this is the strongest identity check available).
/// Anything else, or a failed check, fails the backup, and a stray entry
/// inside a directory is removed. The copy and its directory are removed
/// whether or not the copy, the link or the checks succeeded (after a failed
/// `mkdir` or a foreign directory nothing is removed); the first error wins. An
/// entry whose removal fails is named in the error
/// (`SshError::LeftoverOnServer`), which keeps the code of the first error. The
/// copy is bounded by `old_size` (see [`privileged_copy_command`]); hitting
/// that bound fails with `SftpBackupSizeMismatch`. Needs a file system that
/// allows hard links; otherwise the backup, and with it the write, fails.
pub(super) async fn copy_to_backup_via_sudo(
    approval: &ApprovedFileWrite,
    session: &Session,
    path: &str,
    backup: &str,
    old_size: Option<u64>,
    password: &secrecy::SecretString,
) -> Result<(), SshError> {
    let id = Uuid::new_v4().simple();
    let dir = format!("{backup}.{id}");
    let name = format!("copy.{id}");
    let cp_cmd = under_posix_sh(&privileged_copy_command(path, &dir, &name, old_size));
    let copied = match run_privileged(approval, session, &cp_cmd, password).await {
        // Something else owns the directory name: report it and clean up nothing.
        Ok(output) if output.exit_code == Some(EXIT_PRIVATE_DIR_EXISTS) => {
            return Err(SshError::ChannelError(format!(
                "Backup aborted: could not create the private directory '{dir}' (it may already exist); the file was not changed"
            )));
        }
        // The directory is not ours any more: do not touch it again.
        Ok(output) if output.exit_code == Some(EXIT_PRIVATE_DIR_REPLACED) => {
            return Err(SshError::ChannelError(format!(
                "Backup aborted: the private directory '{dir}' was replaced by another user; the file was not changed"
            )));
        }
        Ok(output) if output.exit_code != Some(0) && hit_file_size_limit(&output, &name) => {
            Err(backup_size_mismatch(path))
        }
        Ok(output) => privileged_exit_result(&output),
        Err(e) => Err(e),
    };
    let mut stray = None;
    let linked = match copied {
        Ok(()) => match link_and_verify(approval, session, backup, &dir, &name, password).await {
            Ok(()) => Ok(()),
            Err((e, s)) => {
                stray = s;
                Err(e)
            }
        },
        Err(e) => Err(e),
    };
    let (removed, mut leftover) =
        remove_copy_and_dir(approval, session, &dir, &name, password).await;
    let stray_removed = match &stray {
        Some(stray) => {
            let cmd = under_posix_sh(&format!("sudo -S rm -f -- {}", shell_single_quote(stray)));
            execute_privileged(approval, session, &cmd, password).await
        }
        None => Ok(()),
    };
    // A failed removal must not vanish behind the error that came first: the
    // entry is still on the server, so the error names it and keeps its code.
    if let (Some(stray), Err(_)) = (stray, &stray_removed) {
        leftover.push(stray);
    }
    let first = linked.err().or(removed.err()).or(stray_removed.err());
    match first {
        None => Ok(()),
        Some(cause) if leftover.is_empty() => Err(cause),
        Some(cause) => Err(SshError::LeftoverOnServer {
            cause: Box::new(cause),
            paths: leftover,
        }),
    }
}

/// Removes the copy and its private directory in one privileged step. Returns
/// its result and the paths still on the server if it failed.
async fn remove_copy_and_dir(
    approval: &ApprovedFileWrite,
    session: &Session,
    dir: &str,
    name: &str,
    password: &secrecy::SecretString,
) -> (Result<(), SshError>, Vec<String>) {
    let cmd = under_posix_sh(&remove_copy_and_dir_command(dir, name));
    let result = execute_privileged(approval, session, &cmd, password).await;
    let leftover = match &result {
        Ok(()) => Vec::new(),
        Err(_) => vec![format!("{dir}/{name}"), dir.to_string()],
    };
    (result, leftover)
}

/// Removes the copy `$2` inside the private directory `$1` and then the
/// directory. A directory that does not exist is nothing to remove; one that
/// root does not own or that does not look like the private directory is left
/// alone and fails ([`ENTER_OWN_DIR`]), and so is a copy that is neither
/// missing nor a regular file.
fn remove_copy_and_dir_command(dir: &str, name: &str) -> String {
    format!(
        "sudo -S sh -c '[ -e \"$1\" ] || [ -L \"$1\" ] || exit 0; \
         here=$PWD; {ENTER_OWN_DIR} && \
         {{ {{ [ ! -e \"$2\" ] && [ ! -L \"$2\" ]; }} || {{ {COPY_IS_REGULAR_FILE}; }}; }} && \
         rm -f -- \"$2\" && cd -- \"$here\" && rmdir -- \"$1\"' sh {} {}",
        shell_single_quote(dir),
        shell_single_quote(name)
    )
}

/// The `ln` of the copy `$2` in the private directory `$1` to the backup name
/// `$3` (made absolute before entering), entered and checked like the other
/// steps ([`ENTER_OWN_DIR`]); the copy must be a regular file, so `ln` cannot
/// link a symlink or a foreign file under that name.
fn link_command(dir: &str, name: &str, backup: &str) -> String {
    format!(
        "sudo -S sh -c 'b=$3; case \"$b\" in /*) ;; *) b=$PWD/$b;; esac; \
         {ENTER_OWN_DIR} && {COPY_IS_REGULAR_FILE} && ln -n -- \"$2\" \"$b\"' sh {} {} {}",
        shell_single_quote(dir),
        shell_single_quote(name),
        shell_single_quote(backup)
    )
}

/// Checks that `backup` is free, links the copy to it and checks that the name
/// now holds that link. On failure the error comes with the path of an entry
/// that `ln` may have left inside a directory at `backup`, for the caller to
/// remove.
async fn link_and_verify(
    approval: &ApprovedFileWrite,
    session: &Session,
    backup: &str,
    dir: &str,
    name: &str,
    password: &secrecy::SecretString,
) -> Result<(), (SshError, Option<String>)> {
    let stray = format!("{backup}/{name}");
    // A successful `lstat` means something is there; a failure is the normal
    // "not found" (SFTP cannot tell it apart from other errors), and `ln -n`
    // refuses an existing file or symlink on its own.
    if lstat_backup(session, backup).await.is_ok() {
        return Err((
            SshError::ChannelError(format!(
                "Backup aborted: '{backup}' already exists; the file was not changed"
            )),
            None,
        ));
    }
    let ln_cmd = under_posix_sh(&link_command(dir, name, backup));
    execute_privileged(approval, session, &ln_cmd, password)
        .await
        .map_err(|e| (e, None))?;
    // `ln` ran, so the link may sit inside a directory: every failure from
    // here on names the possible stray entry.
    let copy = format!("{dir}/{name}");
    let verified = {
        let mut guard = session.lock_sftp().await;
        match guard.sftp_or_err() {
            Ok(sftp) => verify_link(sftp, backup, &copy).await,
            Err(e) => Err(e),
        }
    };
    verified.map_err(|e| (e, Some(stray)))
}

async fn lstat_backup(session: &Session, path: &str) -> Result<RemoteEntry, SshError> {
    let mut guard = session.lock_sftp().await;
    guard.sftp_or_err()?.lstat(path).await
}

/// `backup` and the copy `tmp` must both be regular files with the same
/// size, mode, owner, group and modification time; a missing file type or a
/// missing owner, group or modification time counts as a failure.
async fn verify_link(sftp: &mut dyn SftpSession, backup: &str, tmp: &str) -> Result<(), SshError> {
    let aborted = |why: String| {
        SshError::ChannelError(format!("Backup aborted: {why}; the file was not changed"))
    };
    let link = sftp.lstat(backup).await.map_err(|e| {
        aborted(format!(
            "could not verify that '{backup}' is a regular file ({e})"
        ))
    })?;
    if link.is_regular_file != Some(true) {
        return Err(aborted(format!(
            "'{backup}' already exists and is not a regular file"
        )));
    }
    let copy = sftp.lstat(tmp).await.map_err(|e| {
        aborted(format!(
            "could not verify that '{backup}' is the new backup copy ({e})"
        ))
    })?;
    let same = copy.is_regular_file == Some(true)
        && link.size == copy.size
        && link.permissions == copy.permissions
        && matches!((link.uid, copy.uid), (Some(a), Some(b)) if a == b)
        && matches!((link.gid, copy.gid), (Some(a), Some(b)) if a == b)
        && matches!((link.modified, copy.modified), (Some(a), Some(b)) if a == b);
    if same {
        Ok(())
    } else {
        Err(aborted(format!(
            "'{backup}' is not the backup copy that was just made (type, size, mode, owner, group or time differ or are unknown)"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue #1781: the limit is `old_size` plus one probe byte in whole
    /// blocks; the paths are single-quoted positional arguments.
    #[test]
    fn test_privileged_copy_command_has_limit_and_quotes_paths() {
        let cmd = privileged_copy_command(
            "/etc/it's a file",
            "/etc/it's a file.bak.1",
            "copy.1",
            Some(512),
        );
        assert_eq!(
            cmd,
            "sudo -S sh -c 'ulimit -f 2 && src=$3; case \"$src\" in /*) ;; *) src=$PWD/$src;; esac; \
             { mkdir -m 711 -- \"$1\" || exit 154; } && \
             { cd -P -- \"$1\" && [ -O . ] && [ -n \"$(find . -prune -type d -perm -700 ! -perm -004 ! -perm -002 ! -perm -040 ! -perm -020)\" ] && [ \"$(find . ! -name . -prune && echo x)\" = x ] || exit 155; } && \
             cp -p -- \"$src\" \"$2\"; exit $?' sh '/etc/it'\\''s a file.bak.1' 'copy.1' '/etc/it'\\''s a file'"
        );
        assert!(privileged_copy_command("/f", "/d", "t", Some(0)).contains("ulimit -f 1 &&"));
        assert!(privileged_copy_command("/f", "/d", "t", Some(511)).contains("ulimit -f 1 &&"));
    }

    /// Issue #1781: without a known size there is no `ulimit`; the copy still
    /// starts with the exclusive `mkdir` (issue #2029).
    #[test]
    fn test_privileged_copy_command_without_size_is_unbounded() {
        let cmd = privileged_copy_command("/f", "/d", "t", None);
        assert!(cmd.starts_with("sudo -S sh -c 'src=$3;"), "{cmd}");
        assert!(!cmd.contains("ulimit"), "{cmd}");
    }

    /// Restores `SIGXFSZ` to its default action: the test runner may have
    /// inherited it as ignored, and an ignored signal stays ignored across
    /// `exec`.
    #[cfg(unix)]
    #[expect(unsafe_code, reason = "libc::signal to restore SIGXFSZ to its default")]
    fn reset_sigxfsz() {
        // SAFETY: `signal` with `SIG_DFL` installs no handler code.
        unsafe {
            libc::signal(libc::SIGXFSZ, libc::SIG_DFL);
        }
    }

    /// Issue #1781: run the real shell command against an endless source with
    /// the inner `sh -c` script executed by `shell` (`sudo -S sh` is replaced
    /// by `shell`, so the `ulimit`/`cp` script itself runs in that shell): the copy stops at the limit and is
    /// recognised as such by the exit status alone (stderr is empty or
    /// locale-dependent, and a shell that execs `cp` would lose the status).
    /// The script relies on the default `SIGXFSZ` action, so `reset_sigxfsz`
    /// runs before spawning.
    #[cfg(unix)]
    fn run_endless_copy(shell: &[&str]) {
        let root = std::env::temp_dir().join(format!("smartssh-1781-{}", Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let dst = root.join("d").join("copy");
        let cmd = privileged_copy_command(
            "/dev/zero",
            root.join("d").to_str().unwrap(),
            "copy",
            Some(0),
        );
        let script = cmd.strip_prefix("sudo -S sh ").unwrap();
        let command = &mut std::process::Command::new("sh");
        command
            .arg("-c")
            .arg(format!("exec {} {script}", shell.join(" ")));
        reset_sigxfsz();
        let output = command.output().unwrap();
        let size = std::fs::metadata(&dst).map(|m| m.len()).unwrap_or(0);
        std::fs::remove_dir_all(&root).unwrap();
        let out = CommandOutput {
            stdout: output.stdout,
            stderr: Vec::new(),
            exit_code: output.status.code(),
            truncated: false,
        };
        assert_eq!(out.exit_code, Some(EXIT_FILE_SIZE_LIMIT), "{shell:?}");
        assert!(hit_file_size_limit(&out, "/t/x"), "{out:?}");
        assert!(size <= 1024, "copy not bounded: {size}");
    }

    const TMP: &str = "/t/x.bak.0123456789abcdef0123456789abcdef";

    fn hit_file_size_limit_t(o: &CommandOutput) -> bool {
        hit_file_size_limit(o, TMP)
    }

    #[test]
    fn test_hit_file_size_limit_detection() {
        let out = |code, err: &str| CommandOutput {
            stdout: Vec::new(),
            stderr: err.as_bytes().to_vec(),
            exit_code: code,
            truncated: false,
        };
        assert!(hit_file_size_limit_t(&out(Some(153), "")));
        assert!(hit_file_size_limit_t(&out(
            Some(1),
            "cp: error writing '/t/x': File too large\n"
        )));
        // sudo's prompt has no newline, so the message follows it on one line.
        assert!(hit_file_size_limit_t(&out(
            Some(1),
            "[sudo] password for u: cp: error writing '/t/x': File too large\n"
        )));
        assert!(!hit_file_size_limit_t(&out(
            Some(1),
            "tar: File too large for archive\n"
        )));
        assert!(!hit_file_size_limit_t(&out(
            Some(1),
            "cp: cannot stat 'File too large'"
        )));
        // GNU coreutils 9.x copy-failure wording, behind the sudo prompt.
        assert!(hit_file_size_limit_t(&out(
            Some(1),
            "[sudo] password for u: cp: error copying '/t/src' to '/t/x.bak.0123456789abcdef0123456789abcdef': File too large\n"
        )));
        assert!(!hit_file_size_limit_t(&out(
            Some(1),
            "cp: error copying '/t/src' to '/other': File too large\n"
        )));
        // Captured GNU cp 9.4 output (suffix replaced by a fixed one): plain,
        // `'` in the name (double-quoted), non-ASCII in a UTF-8 locale and in a
        // C locale (`$'\303\251'` pieces).
        for line in [
            "cp: error copying 'big' to 'a b.bak.0123456789abcdef0123456789abcdef': File too large\n",
            "cp: error copying 'big' to \"it's.bak.0123456789abcdef0123456789abcdef\": File too large\n",
            "cp: error copying 'big' to 'caf\u{e9}.bak.0123456789abcdef0123456789abcdef': File too large\n",
            "cp: error copying 'big' to 'caf'$'\\303\\251''.bak.0123456789abcdef0123456789abcdef': File too large\n",
            "cp: error copying 'src '$'\\303\\251'\\''q' to 'sub/caf '$'\\303\\251'\\''x $y.bak.0123456789abcdef0123456789abcdef': File too large\n",
            "cp: error copying \"src \u{e9}'q\" to 'sub/caf \u{e9}'\\''x $y.bak.0123456789abcdef0123456789abcdef': File too large\n",
        ] {
            assert!(hit_file_size_limit_t(&out(Some(1), line)), "{line}");
        }
        // A different suffix is another file.
        assert!(!hit_file_size_limit_t(&out(
            Some(1),
            "cp: error copying '/t/src' to '/t/x.bak.ffffffffffffffffffffffffffffffff': File too large\n"
        )));
    }

    #[cfg(unix)]
    #[test]
    fn test_privileged_copy_command_stops_an_endless_source_in_sh() {
        run_endless_copy(&["sh"]);
    }

    #[cfg(unix)]
    #[test]
    fn test_privileged_copy_command_stops_an_endless_source_in_bash_posix() {
        if std::process::Command::new("bash")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        run_endless_copy(&["bash", "--posix"]);
    }

    /// Issue #2029: runs the copy script in the real shell (without `sudo -S`)
    /// with `setup` preparing what already sits at the private directory name;
    /// returns the exit status and the scratch directory.
    #[cfg(unix)]
    fn run_copy_with_existing(
        setup: impl FnOnce(&std::path::Path, &std::path::Path),
    ) -> (Option<i32>, std::path::PathBuf) {
        let root = std::env::temp_dir().join(format!("smartssh-2029-{}", Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let (src, victim) = (root.join("src"), root.join("victim"));
        std::fs::write(&src, b"data").unwrap();
        std::fs::write(&victim, b"precious").unwrap();
        let dir = root.join("d");
        setup(&dir, &victim);
        let cmd = privileged_copy_command(
            src.to_str().unwrap(),
            dir.to_str().unwrap(),
            "copy",
            Some(4),
        );
        let script = cmd.strip_prefix("sudo -S sh ").unwrap();
        let status = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!("exec sh {script}"))
            .status()
            .unwrap();
        (status.code(), root)
    }

    /// Issue #2029: nothing may be written through an entry that already sits
    /// at the private directory name (symlink to a directory or to a file,
    /// directory, file); the script stops with the dedicated status.
    #[cfg(unix)]
    #[test]
    fn test_privileged_copy_command_refuses_existing_entries() {
        type Setup = fn(&std::path::Path, &std::path::Path);
        let cases: [(&str, Setup); 4] = [
            ("symlink to file", |d, v| {
                std::os::unix::fs::symlink(v, d).unwrap()
            }),
            ("symlink to dir", |d, v| {
                std::os::unix::fs::symlink(v.parent().unwrap(), d).unwrap()
            }),
            ("dir", |d, _| std::fs::create_dir(d).unwrap()),
            ("file", |d, _| std::fs::write(d, b"x").unwrap()),
        ];
        for (name, setup) in cases {
            let (code, root) = run_copy_with_existing(setup);
            assert_eq!(code, Some(EXIT_PRIVATE_DIR_EXISTS), "{name}");
            assert_eq!(std::fs::read(root.join("victim")).unwrap(), b"precious");
            assert!(!root.join("copy").exists(), "{name}");
            assert!(!root.join("victim").join("copy").exists(), "{name}");
            assert!(
                std::fs::symlink_metadata(root.join("d")).is_ok(),
                "{name}: the existing entry stays"
            );
            std::fs::remove_dir_all(&root).unwrap();
        }
    }

    /// Issue #2029: with a free name the copy lands in the new directory, which
    /// only its owner may write to.
    #[cfg(unix)]
    #[test]
    fn test_privileged_copy_command_copies_into_new_directory() {
        use std::os::unix::fs::PermissionsExt;
        let (code, root) = run_copy_with_existing(|_, _| {});
        assert_eq!(code, Some(0));
        assert_eq!(std::fs::read(root.join("d/copy")).unwrap(), b"data");
        let mode = std::fs::metadata(root.join("d"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o711);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Creates `dir` with the mode the copy step gives the private directory.
    #[cfg(unix)]
    fn make_private_dir(dir: &std::path::Path) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(dir).unwrap();
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o711)).unwrap();
    }

    /// Runs a privileged-step command line without `sudo -S` in the real shell.
    #[cfg(unix)]
    fn run_step(cmd: &str) -> Option<i32> {
        run_step_in(cmd, std::path::Path::new("/"))
    }

    #[cfg(unix)]
    fn run_step_in(cmd: &str, cwd: &std::path::Path) -> Option<i32> {
        let script = cmd.strip_prefix("sudo -S ").unwrap();
        std::process::Command::new("sh")
            .current_dir(cwd)
            .arg("-c")
            .arg(format!("exec {script}"))
            .status()
            .unwrap()
            .code()
    }

    /// A directory the current user does not own but may write to, standing in
    /// for one that another user swapped in for the private directory (root
    /// owns the real one): a root test run hands a scratch directory to
    /// `nobody`, anyone else uses the sticky `/tmp`.
    #[cfg(unix)]
    fn foreign_dir(scratch: &std::path::Path) -> std::path::PathBuf {
        use std::os::unix::fs::MetadataExt;
        let dir = scratch.join("foreign");
        std::fs::create_dir(&dir).unwrap();
        if std::fs::metadata(&dir).unwrap().uid() == 0 {
            std::os::unix::fs::chown(&dir, Some(65534), None).unwrap();
            dir
        } else {
            "/tmp".into()
        }
    }

    /// Issue #2029: the link and the cleanup step act only inside a directory
    /// owned by the user running them; in a replaced one nothing is linked and
    /// the planted entry is not removed. Without the check both would succeed
    /// on the planted file.
    #[cfg(unix)]
    #[test]
    fn test_privileged_steps_refuse_a_replaced_directory() {
        let root = std::env::temp_dir().join(format!("smartssh-2029-{}", Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let foreign = foreign_dir(&root);
        let name = format!("smartssh-2029-{}", Uuid::new_v4());
        let planted = foreign.join(&name);
        std::fs::write(&planted, b"x").unwrap();
        let backup = root.join("backup");
        let (d, b) = (foreign.to_str().unwrap(), backup.to_str().unwrap());
        assert_ne!(run_step(&link_command(d, &name, b)), Some(0));
        assert_ne!(run_step(&remove_copy_and_dir_command(d, &name)), Some(0));
        let (linked, kept) = (backup.exists(), planted.exists());
        std::fs::remove_file(&planted).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        assert!(!linked, "nothing linked in the foreign directory");
        assert!(kept, "the planted entry was not removed");
    }

    /// Issue #2029: a symlink swapped in for the private directory that points
    /// at a directory the user owns but others may write to (standing in for
    /// `/tmp`) passes the ownership check; the mode check stops all three
    /// steps. Without it the copy would be written into that directory, and the
    /// link made from and the removal done to a regular file planted there.
    #[cfg(unix)]
    #[test]
    fn test_privileged_steps_refuse_a_directory_with_the_wrong_mode() {
        use std::os::unix::fs::PermissionsExt;
        for mode in [0o777, 0o755, 0o770] {
            let root = std::env::temp_dir().join(format!("smartssh-2029-{}", Uuid::new_v4()));
            let wide = root.join("wide");
            std::fs::create_dir_all(&wide).unwrap();
            let src = root.join("src");
            std::fs::write(&src, b"data").unwrap();
            let swapped = root.join("d");
            std::os::unix::fs::symlink(&wide, &swapped).unwrap();
            std::fs::set_permissions(&wide, std::fs::Permissions::from_mode(mode)).unwrap();
            let (d, backup) = (swapped.to_str().unwrap(), root.join("backup"));
            let b = backup.to_str().unwrap();
            // `mkdir` already ran in the real flow: replace it by a no-op.
            let copy = privileged_copy_command(src.to_str().unwrap(), d, "copy", Some(4))
                .replace("mkdir -m 711 -- \"$1\"", "true");
            assert!(copy.contains("true ||"), "{copy}");
            let code = run_step(&copy);
            let copied = wide.join("copy").exists();
            // The copy step wrote nothing; now plant a regular file for the others.
            std::fs::write(wide.join("planted"), b"x").unwrap();
            let link = run_step(&link_command(d, "planted", b));
            let remove = run_step(&remove_copy_and_dir_command(d, "planted"));
            let (linked, kept) = (backup.exists(), wide.join("planted").exists());
            std::fs::set_permissions(&wide, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::remove_dir_all(&root).unwrap();
            assert_eq!(code, Some(EXIT_PRIVATE_DIR_REPLACED), "{mode:o}");
            assert!(!copied, "{mode:o}: nothing copied into the directory");
            assert_ne!(link, Some(0), "{mode:o}");
            assert_ne!(remove, Some(0), "{mode:o}");
            assert!(!linked && kept, "{mode:o}");
        }
    }

    /// Issue #2029: a directory with the right owner and mode that already
    /// holds an entry is not the one `mkdir` just made: nothing is copied into
    /// it, so the entry at the copy name is not written through.
    #[cfg(unix)]
    #[test]
    fn test_privileged_copy_command_refuses_a_non_empty_directory() {
        let root = std::env::temp_dir().join(format!("smartssh-2029-{}", Uuid::new_v4()));
        let dir = root.join("d");
        make_private_dir(&dir);
        let victim = root.join("victim");
        std::fs::write(&victim, b"precious").unwrap();
        std::os::unix::fs::symlink(&victim, dir.join("copy")).unwrap();
        let copy = privileged_copy_command(
            victim.to_str().unwrap(),
            dir.to_str().unwrap(),
            "copy",
            Some(8),
        )
        .replace("mkdir -m 711 -- \"$1\"", "true");
        let code = run_step(&copy);
        let data = std::fs::read(&victim).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(code, Some(EXIT_PRIVATE_DIR_REPLACED));
        assert_eq!(data, b"precious");
    }

    /// Issue #2029: in the own directory the link is made and the cleanup
    /// removes the copy and the directory; a directory that is gone is fine.
    #[cfg(unix)]
    #[test]
    fn test_privileged_steps_work_in_own_directory() {
        let root = std::env::temp_dir().join(format!("smartssh-2029-{}", Uuid::new_v4()));
        let dir = root.join("d");
        make_private_dir(&dir);
        std::fs::write(dir.join("copy"), b"x").unwrap();
        let (d, backup) = (dir.to_str().unwrap(), root.join("backup"));
        let b = backup.to_str().unwrap();
        assert_eq!(run_step(&link_command(d, "copy", b)), Some(0));
        assert_eq!(std::fs::read(&backup).unwrap(), b"x");
        assert_eq!(run_step(&remove_copy_and_dir_command(d, "copy")), Some(0));
        assert!(!dir.exists() && backup.exists());
        assert_eq!(run_step(&remove_copy_and_dir_command(d, "copy")), Some(0));
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Issue #2029: a symlink or a directory at the copy name inside an
    /// otherwise matching directory is neither linked nor removed.
    #[cfg(unix)]
    #[test]
    fn test_privileged_steps_refuse_a_copy_that_is_not_a_regular_file() {
        let root = std::env::temp_dir().join(format!("smartssh-2029-{}", Uuid::new_v4()));
        let dir = root.join("d");
        make_private_dir(&dir);
        let victim = root.join("victim");
        std::fs::write(&victim, b"x").unwrap();
        let d = dir.to_str().unwrap();
        let backup = root.join("backup");
        let b = backup.to_str().unwrap();
        for plant in [true, false] {
            let entry = dir.join("copy");
            if plant {
                std::os::unix::fs::symlink(&victim, &entry).unwrap();
            } else {
                std::fs::create_dir(&entry).unwrap();
            }
            assert_ne!(run_step(&link_command(d, "copy", b)), Some(0));
            assert_ne!(run_step(&remove_copy_and_dir_command(d, "copy")), Some(0));
            let (linked, kept) = (backup.exists(), std::fs::symlink_metadata(&entry).is_ok());
            assert!(!linked && kept, "symlink: {plant}");
            if plant {
                std::fs::remove_file(&entry).unwrap();
            } else {
                std::fs::remove_dir(&entry).unwrap();
            }
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Issue #2029: relative names work from the working directory of the
    /// shell: the link target is not resolved inside the private directory and
    /// the cleanup finds its way back out before it removes the directory.
    #[cfg(unix)]
    #[test]
    fn test_privileged_steps_accept_relative_paths() {
        let root = std::env::temp_dir().join(format!("smartssh-2029-{}", Uuid::new_v4()));
        make_private_dir(&root.join("d"));
        std::fs::write(root.join("d/copy"), b"x").unwrap();
        assert_eq!(
            run_step_in(&link_command("d", "copy", "backup"), &root),
            Some(0)
        );
        assert_eq!(std::fs::read(root.join("backup")).unwrap(), b"x");
        assert_eq!(
            run_step_in(&remove_copy_and_dir_command("d", "copy"), &root),
            Some(0)
        );
        let gone = !root.join("d").exists();
        std::fs::remove_dir_all(&root).unwrap();
        assert!(gone);
    }
}
