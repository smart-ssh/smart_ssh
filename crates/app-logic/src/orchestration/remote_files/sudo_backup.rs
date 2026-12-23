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

/// The privileged copy of `path` to `tmp`, a file inside the new directory
/// `dir`. `mkdir` creates the directory exclusively (it fails on any existing
/// entry, a symlink included, and never follows one), and only root can create
/// entries in it (mode 711: the SFTP user may look up the known name, nobody
/// else may create anything), so `cp -p` never writes through a pre-planted
/// entry. A failed `mkdir` ends the script with [`EXIT_PRIVATE_DIR_EXISTS`].
/// With a known `old_size` the copy runs under `ulimit -f` of `old_size` plus
/// one probe byte (rounded up to whole blocks), so a file that grew or is
/// endless cannot fill the disk; without one nothing bounds it. Paths are
/// passed as quoted positional arguments of `sh -c`; the password stays on
/// stdin. The trailing `exit $?` keeps the shell the parent of `cp` (bash would
/// otherwise exec it), so a `SIGXFSZ` death surfaces as exit status 153 rather
/// than as a signal exit without a code.
/// The caller runs it under [`under_posix_sh`], like every command here.
fn privileged_copy_command(path: &str, dir: &str, tmp: &str, old_size: Option<u64>) -> String {
    let (path, dir, tmp) = (
        shell_single_quote(path),
        shell_single_quote(dir),
        shell_single_quote(tmp),
    );
    let limit = match old_size {
        Some(size) => format!(
            "ulimit -f {} && ",
            size.saturating_add(1).div_ceil(ULIMIT_BLOCK_BYTES)
        ),
        None => String::new(),
    };
    format!(
        "sudo -S sh -c '{limit}{{ mkdir -m 711 -- \"$3\" || exit {EXIT_PRIVATE_DIR_EXISTS}; }} && cp -p -- \"$1\" \"$2\"; exit $?' sh {path} {tmp} {dir}"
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
/// exclusively at a random sibling name (a failed `mkdir` fails the backup
/// and leaves that entry alone), then a hard link (`ln -n`, no `-f`, no `-T`, which BSD and
/// macOS lack) from the copy to `backup`, then `rm -f` of the copy and `rmdir`
/// of its directory.
/// `ln` without `-f` fails on an existing file or symlink and `-n` keeps it
/// from descending into a symlink to a directory. Without `-T` an existing
/// real directory is not refused but receives the link as an entry named like
/// the sibling. So before `ln` the backup name must not exist over SFTP, and
/// after `ln` it must be a regular file (`lstat`, no symlink following) that
/// matches the sibling in size, mode, owner, group and modification time
/// (SFTP has no inode, so this is the strongest identity check available).
/// Anything else, or a failed check, fails the backup, and a stray entry
/// inside a directory is removed. The copy and its directory are removed
/// whether or not the copy, the link or the checks succeeded (after a failed
/// `mkdir` nothing is removed); the first error wins. An entry
/// whose removal fails is named in the error (`SshError::LeftoverOnServer`),
/// which keeps the code of the first error. The copy is bounded by `old_size`
/// (see [`privileged_copy_command`]); hitting that bound fails with
/// `SftpBackupSizeMismatch`. Needs a file system that allows hard links;
/// otherwise the backup, and with it the write, fails.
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
    let tmp = format!("{dir}/copy.{id}");
    let cp_cmd = under_posix_sh(&privileged_copy_command(path, &dir, &tmp, old_size));
    let copied = match run_privileged(approval, session, &cp_cmd, password).await {
        // Something else owns the directory name: report it and clean up nothing.
        Ok(output) if output.exit_code == Some(EXIT_PRIVATE_DIR_EXISTS) => {
            return Err(SshError::ChannelError(format!(
                "Backup aborted: could not create the private directory '{dir}' (it may already exist); the file was not changed"
            )));
        }
        Ok(output) if output.exit_code != Some(0) && hit_file_size_limit(&output, &tmp) => {
            Err(backup_size_mismatch(path))
        }
        Ok(output) => privileged_exit_result(&output),
        Err(e) => Err(e),
    };
    let mut stray = None;
    let linked = match copied {
        Ok(()) => match link_and_verify(approval, session, backup, &tmp, password).await {
            Ok(()) => Ok(()),
            Err((e, s)) => {
                stray = s;
                Err(e)
            }
        },
        Err(e) => Err(e),
    };
    let rm_cmd = under_posix_sh(&format!("sudo -S rm -f -- {}", shell_single_quote(&tmp)));
    let removed = execute_privileged(approval, session, &rm_cmd, password).await;
    // The directory is ours (`mkdir` created it); it is empty after the copy
    // was removed, and `rmdir` refuses anything else.
    let dir_removed = match &removed {
        Ok(()) => {
            let cmd = under_posix_sh(&format!("sudo -S rmdir -- {}", shell_single_quote(&dir)));
            execute_privileged(approval, session, &cmd, password).await
        }
        Err(_) => Ok(()),
    };
    let stray_removed = match &stray {
        Some(stray) => {
            let cmd = under_posix_sh(&format!("sudo -S rm -f -- {}", shell_single_quote(stray)));
            execute_privileged(approval, session, &cmd, password).await
        }
        None => Ok(()),
    };
    // A failed removal must not vanish behind the error that came first: the
    // entry is still on the server, so the error names it and keeps its code.
    let mut leftover = Vec::new();
    if removed.is_err() {
        leftover.push(tmp);
        leftover.push(dir);
    } else if dir_removed.is_err() {
        leftover.push(dir);
    }
    if let (Some(stray), Err(_)) = (stray, &stray_removed) {
        leftover.push(stray);
    }
    let first = linked
        .err()
        .or(removed.err())
        .or(dir_removed.err())
        .or(stray_removed.err());
    match first {
        None => Ok(()),
        Some(cause) if leftover.is_empty() => Err(cause),
        Some(cause) => Err(SshError::LeftoverOnServer {
            cause: Box::new(cause),
            paths: leftover,
        }),
    }
}

/// Checks that `backup` is free, links `tmp` to it and checks that the name
/// now holds that link. On failure the error comes with the path of an entry
/// that `ln` may have left inside a directory at `backup`, for the caller to
/// remove.
async fn link_and_verify(
    approval: &ApprovedFileWrite,
    session: &Session,
    backup: &str,
    tmp: &str,
    password: &secrecy::SecretString,
) -> Result<(), (SshError, Option<String>)> {
    let sibling_name = tmp.rsplit('/').next().unwrap_or(tmp);
    let stray = format!("{backup}/{sibling_name}");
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
    let ln_cmd = under_posix_sh(&format!(
        "sudo -S ln -n -- {} {}",
        shell_single_quote(tmp),
        shell_single_quote(backup)
    ));
    execute_privileged(approval, session, &ln_cmd, password)
        .await
        .map_err(|e| (e, None))?;
    // `ln` ran, so the link may sit inside a directory: every failure from
    // here on names the possible stray entry.
    let verified = {
        let mut guard = session.lock_sftp().await;
        match guard.sftp_or_err() {
            Ok(sftp) => verify_link(sftp, backup, tmp).await,
            Err(e) => Err(e),
        }
    };
    verified.map_err(|e| (e, Some(stray)))
}

async fn lstat_backup(session: &Session, path: &str) -> Result<RemoteEntry, SshError> {
    let mut guard = session.lock_sftp().await;
    guard.sftp_or_err()?.lstat(path).await
}

/// `backup` and the sibling `tmp` must both be regular files with the same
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
    let sibling = sftp.lstat(tmp).await.map_err(|e| {
        aborted(format!(
            "could not verify that '{backup}' is the new backup copy ({e})"
        ))
    })?;
    let same = sibling.is_regular_file == Some(true)
        && link.size == sibling.size
        && link.permissions == sibling.permissions
        && matches!((link.uid, sibling.uid), (Some(a), Some(b)) if a == b)
        && matches!((link.gid, sibling.gid), (Some(a), Some(b)) if a == b)
        && matches!((link.modified, sibling.modified), (Some(a), Some(b)) if a == b);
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
    /// blocks; both paths are single-quoted positional arguments.
    #[test]
    fn test_privileged_copy_command_has_limit_and_quotes_paths() {
        let cmd = privileged_copy_command(
            "/etc/it's a file",
            "/etc/it's a file.bak.1",
            "/etc/it's a file.bak.1/copy.1",
            Some(512),
        );
        assert_eq!(
            cmd,
            "sudo -S sh -c 'ulimit -f 2 && { mkdir -m 711 -- \"$3\" || exit 154; } && \
             cp -p -- \"$1\" \"$2\"; exit $?' sh '/etc/it'\\''s a file' \
             '/etc/it'\\''s a file.bak.1/copy.1' '/etc/it'\\''s a file.bak.1'"
        );
        assert!(privileged_copy_command("/f", "/d", "/d/t", Some(0)).contains("ulimit -f 1 &&"));
        assert!(privileged_copy_command("/f", "/d", "/d/t", Some(511)).contains("ulimit -f 1 &&"));
    }

    /// Issue #1781: without a known size there is no `ulimit`; the copy still
    /// starts with the exclusive `mkdir` (issue #2029).
    #[test]
    fn test_privileged_copy_command_without_size_is_unbounded() {
        assert_eq!(
            privileged_copy_command("/f", "/d", "/d/t", None),
            "sudo -S sh -c '{ mkdir -m 711 -- \"$3\" || exit 154; } && \
             cp -p -- \"$1\" \"$2\"; exit $?' sh '/f' '/d/t' '/d'"
        );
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
        let dir = std::env::temp_dir().join(format!("smartssh-1781-{}", Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let root = dir;
        let (dir, tmp) = (root.join("d"), root.join("d").join("copy"));
        let dst = tmp.clone();
        let cmd = privileged_copy_command(
            "/dev/zero",
            dir.to_str().unwrap(),
            tmp.to_str().unwrap(),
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
        let tmp = dir.join("copy");
        let cmd = privileged_copy_command(
            src.to_str().unwrap(),
            dir.to_str().unwrap(),
            tmp.to_str().unwrap(),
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

    /// Issue #2029: with a free name the copy lands in the new directory with
    /// the source's mode.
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
}
