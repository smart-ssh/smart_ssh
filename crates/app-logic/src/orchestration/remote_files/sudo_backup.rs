//! The privileged backup copy of the sudo write fallback (Spec 0020, 4.3).

use uuid::Uuid;

use ssh_manager_core::ssh::elevated::sh_command_with_data_args;
use ssh_manager_core::ssh::{CommandOutput, RemoteEntry, SftpSession, SshError};

use super::{backup_size_mismatch, execute_privileged, privileged_exit_result, run_privileged};
use crate::orchestration::approval::ApprovedFileWrite;
use crate::session::Session;

/// Exit status a POSIX shell reports for a child killed by `SIGXFSZ`
/// (128 + 25), which is what `RLIMIT_FSIZE` raises when `cp` writes past it.
const EXIT_FILE_SIZE_LIMIT: i32 = 153;

/// Bytes per block of the shell's `ulimit -f`. POSIX (and `dash`, and `bash`
/// in POSIX mode, which is how `sh` runs it) counts 512-byte blocks; a shell
/// counting 1024 bytes only makes the limit looser, never tighter.
const ULIMIT_BLOCK_BYTES: u64 = 512;

/// The body of the privileged `cp -p` of `"$1"` to `"$2"` (the paths are
/// positional arguments of the command line, see
/// [`privileged_copy_command`]). With a known `old_size` it runs under
/// `ulimit -f` of `old_size` plus one probe byte (rounded up to whole blocks),
/// so a file that grew or is endless cannot fill the disk. The password stays
/// on stdin. The trailing `exit $?` keeps the shell the parent of `cp` (bash
/// would otherwise exec it), so a `SIGXFSZ` death surfaces as exit status 153
/// rather than as a signal exit without a code. Without a size nothing bounds
/// the copy and the command is plain `cp -p`.
fn privileged_copy_body(old_size: Option<u64>) -> String {
    match old_size {
        Some(size) => {
            let blocks = size.saturating_add(1).div_ceil(ULIMIT_BLOCK_BYTES);
            format!("sudo -S sh -c 'ulimit -f {blocks} && cp -p -- \"$1\" \"$2\"; exit $?' sh \"$1\" \"$2\"")
        }
        None => "sudo -S cp -p -- \"$1\" \"$2\"".to_string(),
    }
}

/// The command line of the privileged copy of `path` to `tmp`; both paths
/// travel as data ([`sh_command_with_data_args`]).
fn privileged_copy_command(path: &str, tmp: &str, old_size: Option<u64>) -> String {
    sh_command_with_data_args(&privileged_copy_body(old_size), &[path, tmp])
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
/// through whatever already sits at the backup name: `cp -p` to a random
/// sibling name, then a hard link (`ln -n`, no `-f`, no `-T`, which BSD and
/// macOS lack) from the sibling to `backup`, then `rm -f` of the sibling.
/// `ln` without `-f` fails on an existing file or symlink and `-n` keeps it
/// from descending into a symlink to a directory. Without `-T` an existing
/// real directory is not refused but receives the link as an entry named like
/// the sibling. So before `ln` the backup name must not exist over SFTP, and
/// after `ln` it must be a regular file (`lstat`, no symlink following) that
/// matches the sibling in size, mode, owner, group and modification time;
/// a value the server did not report counts as a mismatch (SFTP has no inode,
/// so this is the strongest identity check available).
/// Anything else, or a failed check, fails the backup, and a stray entry
/// inside a directory is removed. The sibling is removed whether or not the
/// copy, the link or the checks succeeded; the first error wins. An entry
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
    let tmp = format!("{backup}.{}", Uuid::new_v4().simple());
    let cp_cmd = privileged_copy_command(path, &tmp, old_size);
    let copied = match run_privileged(approval, session, &cp_cmd, password).await {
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
            Err(failure) => {
                stray = failure.stray;
                Err(failure.error)
            }
        },
        Err(e) => Err(e),
    };
    let removed = remove_via_sudo(approval, session, &tmp, password).await;
    let stray_removed = match &stray {
        Some(stray) => remove_via_sudo(approval, session, stray, password).await,
        None => Ok(()),
    };
    // A failed removal must not vanish behind the error that came first: the
    // entry is still on the server, so the error names it and keeps its code.
    let mut leftover = Vec::new();
    if removed.is_err() {
        leftover.push(tmp);
    }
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

/// `rm -f` of `path` as root; the path travels as data.
pub(super) async fn remove_via_sudo(
    approval: &ApprovedFileWrite,
    session: &Session,
    path: &str,
    password: &secrecy::SecretString,
) -> Result<(), SshError> {
    let cmd = sh_command_with_data_args("sudo -S rm -f -- \"$1\"", &[path]);
    execute_privileged(approval, session, &cmd, password).await
}

/// Why [`link_and_verify`] failed, with the path of an entry `ln` may have left
/// inside a directory at the backup name (`None` if `ln` did not run or
/// definitely failed).
struct LinkFailure {
    error: SshError,
    stray: Option<String>,
}

impl LinkFailure {
    fn without_stray(error: SshError) -> Self {
        Self { error, stray: None }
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
) -> Result<(), LinkFailure> {
    let sibling_name = tmp.rsplit('/').next().unwrap_or(tmp);
    let stray = format!("{backup}/{sibling_name}");
    // A successful `lstat` means something is there; a failure is the normal
    // "not found" (SFTP cannot tell it apart from other errors), and `ln -n`
    // refuses an existing file or symlink on its own.
    if lstat_backup(session, backup).await.is_ok() {
        return Err(LinkFailure::without_stray(SshError::ChannelError(format!(
            "Backup aborted: '{backup}' already exists; the file was not changed"
        ))));
    }
    let ln_cmd = sh_command_with_data_args("sudo -S ln -n -- \"$1\" \"$2\"", &[tmp, backup]);
    // Only an `ln` that definitely failed (a non-zero exit status) placed
    // nothing; with no exit status or a transport error it may have linked
    // inside a directory, so the stray path is returned for removal.
    let ln_error = match run_privileged(approval, session, &ln_cmd, password).await {
        Ok(output) => match privileged_exit_result(&output) {
            Ok(()) => None,
            Err(e) if output.exit_code.is_some() => return Err(LinkFailure::without_stray(e)),
            Err(e) => Some(e),
        },
        Err(e) => Some(e),
    };
    if let Some(error) = ln_error {
        return Err(LinkFailure {
            error,
            stray: Some(stray),
        });
    }
    // `ln` ran, so the link may sit inside a directory: every failure from
    // here on names the possible stray entry.
    let verified = {
        let mut guard = session.lock_sftp().await;
        match guard.sftp_or_err() {
            Ok(sftp) => verify_link(sftp, backup, tmp).await,
            Err(e) => Err(e),
        }
    };
    verified.map_err(|error| LinkFailure {
        error,
        stray: Some(stray),
    })
}

async fn lstat_backup(session: &Session, path: &str) -> Result<RemoteEntry, SshError> {
    let mut guard = session.lock_sftp().await;
    guard.sftp_or_err()?.lstat(path).await
}

/// `backup` and the sibling `tmp` must both be regular files with the same
/// size, mode, owner, group and modification time; a missing file type, size,
/// owner, group or modification time counts as a failure.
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
        && link.size_reported
        && sibling.size_reported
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
    /// blocks; both paths are positional arguments, never part of the text.
    #[test]
    fn test_privileged_copy_body_has_limit_and_takes_paths_as_arguments() {
        assert_eq!(
            privileged_copy_body(Some(512)),
            "sudo -S sh -c 'ulimit -f 2 && cp -p -- \"$1\" \"$2\"; exit $?' sh \"$1\" \"$2\""
        );
        assert!(privileged_copy_body(Some(0)).contains("ulimit -f 1 &&"));
        assert!(privileged_copy_body(Some(511)).contains("ulimit -f 1 &&"));
        let wire = privileged_copy_command("/etc/it's a file", "/etc/it's a file.bak.1", Some(512));
        assert!(!wire.contains("it's") && !wire.contains("file"), "{wire}");
    }

    /// Issue #1781: without a known size the command stays a plain `cp -p`.
    #[test]
    fn test_privileged_copy_body_without_size_is_unbounded() {
        assert_eq!(privileged_copy_body(None), "sudo -S cp -p -- \"$1\" \"$2\"");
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

    /// Issue #1781: run the real command line against an endless source with
    /// a stand-in `sudo` that drops `-S` and runs the rest; with `shim`, `sh`
    /// resolves to that shell, so the inner `ulimit`/`cp` script itself runs
    /// in it: the copy stops at the limit and is recognised as such by the
    /// exit status alone (stderr is empty or locale-dependent, and a shell
    /// that execs `cp` would lose the status). The script relies on the
    /// default `SIGXFSZ` action, so `reset_sigxfsz` runs before spawning.
    #[cfg(unix)]
    fn run_endless_copy(shim: Option<&str>) {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("smartssh-1781-{}", Uuid::new_v4()));
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let script = |name: &str, text: &str| {
            let file = bin.join(name);
            std::fs::write(&file, text).unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        script("sudo", "#!/bin/sh\nshift\nexec \"$@\"\n");
        if let Some(shell) = shim {
            script("sh", &format!("#!/bin/sh\nexec {shell} \"$@\"\n"));
        }
        let dst = dir.join("copy");
        let cmd = privileged_copy_command("/dev/zero", dst.to_str().unwrap(), Some(0));
        reset_sigxfsz();
        let output = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(&cmd)
            .env(
                "PATH",
                format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
            )
            .output()
            .unwrap();
        let size = std::fs::metadata(&dst).map(|m| m.len()).unwrap_or(0);
        std::fs::remove_dir_all(&dir).unwrap();
        let out = CommandOutput {
            stdout: output.stdout,
            stderr: Vec::new(),
            exit_code: output.status.code(),
            truncated: false,
        };
        assert_eq!(out.exit_code, Some(EXIT_FILE_SIZE_LIMIT), "{shim:?}");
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
        run_endless_copy(None);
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
        run_endless_copy(Some("bash --posix"));
    }
}
