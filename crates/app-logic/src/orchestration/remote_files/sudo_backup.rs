//! The privileged backup copy of the sudo write fallback (Spec 0020, 4.3).

use uuid::Uuid;

use ssh_manager_core::ssh::elevated::sh_command_with_data_args;
use ssh_manager_core::ssh::{RemoteEntry, SftpSession, SshError};

use super::{backup_size_mismatch, execute_privileged, privileged_exit_result, run_privileged};
use crate::orchestration::approval::ApprovedFileWrite;
use crate::session::Session;

/// Exit status of the copy script for a source that is larger than the size
/// limit: what a POSIX shell reports for a child killed by `SIGXFSZ` (128 + 25),
/// which `RLIMIT_FSIZE` raises when `cat` writes past it. Where the signal is
/// ignored the script reports the same status itself.
const EXIT_FILE_SIZE_LIMIT: i32 = 153;

/// Bytes per block of the shell's `ulimit -f`. POSIX (and `dash`, and `bash`
/// in POSIX mode, which is how `sh` runs it) counts 512-byte blocks; a shell
/// counting 1024 bytes only makes the limit looser, never tighter.
const ULIMIT_BLOCK_BYTES: u64 = 512;

/// Exit status the copy script reports when `mkdir` of the private directory
/// failed, most likely because something already sits at its name. Nothing was
/// created then, so the cleanup must not touch that name.
const EXIT_PRIVATE_DIR_EXISTS: i32 = 154;

/// Exit status the copy script reports when the directory it entered is not
/// as `mkdir` just made it: not owned by root, readable or writable by group or
/// other, or not empty (or `find` could not tell), e.g. because another user
/// replaced it between `mkdir` and `cd`; or when what it opened at the copy
/// name is not a new regular file. The content is then not ours to judge, so
/// nothing is written and nothing is cleaned up.
const EXIT_PRIVATE_DIR_REPLACED: i32 = 155;

/// Shell prefix that enters the directory `$1` and proceeds only if the
/// directory entered is the kind of directory the copy step creates: owned by
/// the effective user (root under `sudo`), a real directory, and with the owner
/// holding rwx and group and other holding neither read nor write (`mkdir`
/// creates 711). Ownership alone does not prove that: another user can swap in a
/// symlink to a root-owned directory that others may write to (`/tmp`) and
/// plant entries there. `cd -P` resolves a symlink once, so the checked
/// directory is the one all following relative names refer to; the checks run
/// on `.`, not on a path that could be swapped again. They read the mode bits
/// only, so access granted beyond them (extended ACLs) is not seen.
const ENTER_OWN_DIR: &str = "cd -P -- \"$1\" && [ -O . ] && \
     [ -n \"$(find . -prune -type d -perm -700 ! -perm -004 ! -perm -002 ! -perm -040 ! -perm -020)\" ]";

/// Shell test that the directory entered holds nothing yet (`find` prints
/// every entry below `.` but not `.` itself). `find` printing nothing and then
/// `echo x` makes a failing `find` fail the test too.
const DIR_IS_EMPTY: &str = "[ \"$(find . ! -name . -prune && echo x)\" = x ]";

/// Shell test that the copy `$2` in the entered directory is a regular file and
/// not a symlink (`-f` follows links, so `-L` is tested too).
const COPY_IS_REGULAR_FILE: &str = "[ -f \"$2\" ] && [ ! -L \"$2\" ]";

/// Shell test that there is nothing at the copy name `$2`, or a regular file
/// that is not a symlink: what the cleanup may remove.
const COPY_IS_ABSENT_OR_REGULAR_FILE: &str =
    "{ { [ ! -e \"$2\" ] && [ ! -L \"$2\" ]; } || { [ -f \"$2\" ] && [ ! -L \"$2\" ]; }; }";

/// Shell test that file descriptor 3, just opened on the copy name, is a
/// regular file. The redirect that opens it runs under `set -C` (noclobber): it
/// creates the file exclusively and fails on an existing regular file and on a
/// symlink to one or to nothing. POSIX still lets it open what is not a regular
/// file (a device, a FIFO, also behind a symlink), so the descriptor itself is
/// checked before anything is written; `stat` without a file name is the BSD
/// way where `/dev/fd/3` does not exist (FreeBSD without `fdescfs`).
const OPENED_A_REGULAR_FILE: &str =
    "{ [ -f /dev/fd/3 ] || [ \"$(stat -f %HT <&3 2>/dev/null)\" = \"Regular File\" ]; }";

/// Gives the copy the owner, group, mode and times of the source `$src` (what
/// `cp -p` would keep, without ACLs and extended attributes). `stat -c` is GNU
/// and BusyBox, `stat -f` is BSD and macOS. Where `/proc` has the shell's
/// descriptors, the changes go to the open file itself, whatever sits at the
/// name by then; elsewhere they go to the name with `-h`, which changes a
/// symlink instead of following it. The owner comes first because `chown`
/// clears the set-id bits.
const APPLY_SOURCE_ATTRIBUTES: &str = "a=$(stat -L -c \"%u:%g %a\" -- \"$src\" 2>/dev/null || \
     stat -L -f \"%u:%g %Mp%Lp\" -- \"$src\") && \
     if [ -d /proc/self/fd ]; then t=/proc/$$/fd/3 h=; else t=$2 h=-h; fi && \
     chown $h \"${a% *}\" \"$t\" && chmod $h \"${a#* }\" \"$t\" && touch $h -r \"$src\" \"$t\"";

/// The body of the privileged copy of the source `"$3"` to the name `"$2"`
/// inside the new directory `"$1"` (positional arguments of the command line,
/// see [`privileged_copy_command`]). `mkdir` creates the directory exclusively
/// (it fails on any existing entry, a symlink included, and never follows one);
/// with mode 711 the SFTP user may look up the known name but not create
/// anything. The script then enters and checks the directory
/// ([`ENTER_OWN_DIR`], [`DIR_IS_EMPTY`]), creates the copy exclusively in it
/// (`set -C`, `umask 077` to keep the content private,
/// [`OPENED_A_REGULAR_FILE`]), fills it with `cat` and applies the attributes
/// ([`APPLY_SOURCE_ATTRIBUTES`]). A failed `mkdir` ends the script with
/// [`EXIT_PRIVATE_DIR_EXISTS`], a failed check of the directory or of the new
/// file with [`EXIT_PRIVATE_DIR_REPLACED`]. The redirect is on a brace group,
/// not on `exec`: a failed `exec` redirect ends a POSIX shell at once, and the
/// script has to tell an entry already at the name (status 155) from a file it
/// could not create (the shell's status, cleaned up like any failure). A
/// relative source is made absolute first.
///
/// With a known `old_size` the copy runs under `ulimit -f` of `old_size` plus
/// one probe byte (rounded up to whole blocks), so a file that grew or is
/// endless cannot fill the disk; without one nothing bounds it. A `cat` that
/// fails after writing more than `old_size` bytes hit that limit, also where
/// `SIGXFSZ` is ignored and there is only an error message. The password stays
/// on stdin. The trailing `exit $?` hands the status of the last step to
/// `sudo`.
fn privileged_copy_body(old_size: Option<u64>) -> String {
    let (limit, too_large) = match old_size {
        Some(size) => (
            format!(
                "ulimit -f {} || exit $?; ",
                size.saturating_add(1).div_ceil(ULIMIT_BLOCK_BYTES)
            ),
            format!("[ $(($(wc -c <\"$2\"))) -gt {size} ] && exit {EXIT_FILE_SIZE_LIMIT}; "),
        ),
        None => (String::new(), String::new()),
    };
    format!(
        "sudo -S sh -c '{limit}src=$3; case \"$src\" in /*) ;; *) src=$PWD/$src;; esac; \
         {{ mkdir -m 711 -- \"$1\" || exit {EXIT_PRIVATE_DIR_EXISTS}; }} && \
         {{ {ENTER_OWN_DIR} && {DIR_IS_EMPTY} || exit {EXIT_PRIVATE_DIR_REPLACED}; }} && \
         set -C && umask 077 && o= && \
         {{ {OPENED_A_REGULAR_FILE} || exit {EXIT_PRIVATE_DIR_REPLACED}; o=1; \
         {{ cat -- \"$src\" >&3 || {{ s=$?; {too_large}exit $s; }}; }} && \
         {APPLY_SOURCE_ATTRIBUTES}; }} 3>\"$2\"; s=$?; \
         [ \"$o\" ] || {{ [ ! -e \"$2\" ] && [ ! -L \"$2\" ]; }} || exit {EXIT_PRIVATE_DIR_REPLACED}; exit $s' sh \"$1\" \"$2\" \"$3\""
    )
}

/// The command line of the privileged copy of `path` to `name` in the new
/// directory `dir`; all three travel as data ([`sh_command_with_data_args`]).
fn privileged_copy_command(path: &str, dir: &str, name: &str, old_size: Option<u64>) -> String {
    sh_command_with_data_args(&privileged_copy_body(old_size), &[dir, name, path])
}

/// Copies `path` to `backup` as root without ever overwriting or writing
/// through whatever already sits at the backup name or at the intermediate
/// names: an exclusively created file in a private directory that `mkdir`
/// creates exclusively at a random name next to `backup` (a failed `mkdir`
/// fails the backup and leaves that entry alone; see [`privileged_copy_body`]), then a hard link (`ln -n`, no `-f`, no
/// `-T`, which BSD and macOS lack) from the copy to `backup`, then removal of
/// the copy and its directory.
/// Every privileged step enters the private directory and checks that root owns
/// it and that group and other can neither read nor write it ([`ENTER_OWN_DIR`]);
/// the copy step also that it is empty, the link and the cleanup that the copy
/// is a regular file and no symlink. A directory that another user swaps in
/// where the parent allows renaming (or a symlink to a root-owned directory
/// that others may write to) fails these checks and is not written to, linked
/// from or cleaned. The checks read mode bits only: where access is granted
/// beyond them, the copy is still created exclusively, but an entry added to
/// the directory later could be linked or removed. The SFTP check below reads
/// the copy through its path again and can only turn a swap into a failure.
/// Only the final `rmdir` and the `ln` target `backup` resolve a path again;
/// `rmdir` removes nothing but an empty directory, and `backup` is the name the
/// user asked for.
/// `ln` without `-f` fails on an existing file or symlink and `-n` keeps it
/// from descending into a symlink to a directory. Without `-T` an existing
/// real directory is not refused but receives the link as an entry named like
/// the copy. So before `ln` the backup name must not exist over SFTP, and
/// after `ln` it must be a regular file (`lstat`, no symlink following) that
/// matches the copy in size, mode, owner, group and modification time;
/// a value the server did not report counts as a mismatch (SFTP has no inode,
/// so this is the strongest identity check available).
/// Anything else, or a failed check, fails the backup, and a stray entry
/// inside a directory is removed. The copy and its directory are removed
/// whether or not the copy, the link or the checks succeeded (after a failed
/// `mkdir` or a failed check of the directory or of the new file nothing is
/// removed); the first error wins. An
/// entry whose removal fails is named in the error
/// (`SshError::LeftoverOnServer`), which keeps the code of the first error. The
/// copy is bounded by `old_size` (see [`privileged_copy_body`]); hitting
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
    let cp_cmd = privileged_copy_command(path, &dir, &name, old_size);
    let copied = match run_privileged(approval, session, &cp_cmd, password).await {
        // Something else owns the directory name: report it and clean up nothing.
        Ok(output) if output.exit_code == Some(EXIT_PRIVATE_DIR_EXISTS) => {
            return Err(SshError::ChannelError(format!(
                "Backup aborted: could not create the private directory '{dir}' (it may already exist); the file was not changed"
            )));
        }
        // Not as it was just made: do not touch it again.
        Ok(output) if output.exit_code == Some(EXIT_PRIVATE_DIR_REPLACED) => {
            return Err(SshError::ChannelError(format!(
                "Backup aborted: the private directory '{dir}' is not as it was just created (replaced, wrong mode or not empty); the file was not changed"
            )));
        }
        Ok(output) if output.exit_code == Some(EXIT_FILE_SIZE_LIMIT) => {
            Err(backup_size_mismatch(path))
        }
        Ok(output) => privileged_exit_result(&output),
        Err(e) => Err(e),
    };
    let mut stray = None;
    let linked = match copied {
        Ok(()) => match link_and_verify(approval, session, backup, &dir, &name, password).await {
            Ok(()) => Ok(()),
            Err(failure) => {
                stray = failure.stray;
                Err(failure.error)
            }
        },
        Err(e) => Err(e),
    };
    let (removed, mut leftover) =
        remove_copy_and_dir(approval, session, &dir, &name, password).await;
    let stray_removed = match &stray {
        Some(stray) => remove_via_sudo(approval, session, stray, password).await,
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
/// its result and the paths that may still be on the server if it failed.
async fn remove_copy_and_dir(
    approval: &ApprovedFileWrite,
    session: &Session,
    dir: &str,
    name: &str,
    password: &secrecy::SecretString,
) -> (Result<(), SshError>, Vec<String>) {
    let cmd = remove_copy_and_dir_command(dir, name);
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
fn remove_copy_and_dir_body() -> String {
    format!(
        "sudo -S sh -c '[ -e \"$1\" ] || [ -L \"$1\" ] || exit 0; \
         here=$PWD; {ENTER_OWN_DIR} && {COPY_IS_ABSENT_OR_REGULAR_FILE} && \
         rm -f -- \"$2\" && cd -- \"$here\" && rmdir -- \"$1\"' sh \"$1\" \"$2\""
    )
}

fn remove_copy_and_dir_command(dir: &str, name: &str) -> String {
    sh_command_with_data_args(&remove_copy_and_dir_body(), &[dir, name])
}

/// The `ln` of the copy `$2` in the private directory `$1` to the backup name
/// `$3` (made absolute before entering), entered and checked like the other
/// steps ([`ENTER_OWN_DIR`]); the copy must be a regular file, so `ln` cannot
/// link a symlink or a foreign file under that name.
fn link_body() -> String {
    format!(
        "sudo -S sh -c 'b=$3; case \"$b\" in /*) ;; *) b=$PWD/$b;; esac; \
         {ENTER_OWN_DIR} && {COPY_IS_REGULAR_FILE} && ln -n -- \"$2\" \"$b\"' sh \"$1\" \"$2\" \"$3\""
    )
}

fn link_command(dir: &str, name: &str, backup: &str) -> String {
    sh_command_with_data_args(&link_body(), &[dir, name, backup])
}

/// `rm -f` of `path` as root; the path travels as data.
async fn remove_via_sudo(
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
) -> Result<(), LinkFailure> {
    let stray = format!("{backup}/{name}");
    // A successful `lstat` means something is there; a failure is the normal
    // "not found" (SFTP cannot tell it apart from other errors), and `ln -n`
    // refuses an existing file or symlink on its own.
    if lstat_backup(session, backup).await.is_ok() {
        return Err(LinkFailure::without_stray(SshError::ChannelError(format!(
            "Backup aborted: '{backup}' already exists; the file was not changed"
        ))));
    }
    let ln_cmd = link_command(dir, name, backup);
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
    let copy = format!("{dir}/{name}");
    let verified = {
        let mut guard = session.lock_sftp().await;
        match guard.sftp_or_err() {
            Ok(sftp) => verify_link(sftp, backup, &copy).await,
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

/// `backup` and the copy at `copy_path` must both be regular files with the same
/// size, mode, owner, group and modification time; a missing file type, size,
/// owner, group or modification time counts as a failure.
async fn verify_link(
    sftp: &mut dyn SftpSession,
    backup: &str,
    copy_path: &str,
) -> Result<(), SshError> {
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
    let copy = sftp.lstat(copy_path).await.map_err(|e| {
        aborted(format!(
            "could not verify that '{backup}' is the new backup copy ({e})"
        ))
    })?;
    let same = copy.is_regular_file == Some(true)
        && link.size_reported
        && copy.size_reported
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
    /// blocks; the paths are positional arguments, never part of the text.
    #[test]
    fn test_privileged_copy_body_has_limit_and_takes_paths_as_arguments() {
        let body = privileged_copy_body(Some(512));
        assert!(
            body.starts_with("sudo -S sh -c 'ulimit -f 2 || exit $?; src=$3;"),
            "{body}"
        );
        assert!(body.ends_with("sh \"$1\" \"$2\" \"$3\""), "{body}");
        assert!(privileged_copy_body(Some(0)).contains("ulimit -f 1 ||"));
        assert!(privileged_copy_body(Some(511)).contains("ulimit -f 1 ||"));
        let wire = privileged_copy_command(
            "/etc/it's a file",
            "/etc/it's a file.bak.1",
            "copy.1",
            Some(512),
        );
        assert!(
            !wire.contains("it's") && !wire.contains("file.bak"),
            "{wire}"
        );
    }

    /// Issue #1781: without a known size there is no `ulimit`; the copy still
    /// starts with the exclusive `mkdir` (issue #2029).
    #[test]
    fn test_privileged_copy_body_without_size_is_unbounded() {
        let body = privileged_copy_body(None);
        assert!(body.starts_with("sudo -S sh -c 'src=$3;"), "{body}");
        assert!(!body.contains("ulimit"), "{body}");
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

    /// A scratch directory with a `bin` directory in front of `PATH` that holds
    /// a stand-in `sudo` (drops `-S` and runs the rest) and whatever stubs a
    /// test adds; removed on drop.
    #[cfg(unix)]
    struct Scratch {
        root: std::path::PathBuf,
    }

    #[cfg(unix)]
    impl Scratch {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!("smartssh-2029-{}", Uuid::new_v4()));
            std::fs::create_dir_all(root.join("bin")).unwrap();
            let scratch = Self { root };
            scratch.stub("sudo", "#!/bin/sh\nshift\nexec \"$@\"\n");
            scratch
        }

        fn stub(&self, name: &str, text: &str) {
            use std::os::unix::fs::PermissionsExt;
            let file = self.root.join("bin").join(name);
            std::fs::write(&file, text).unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        fn path(&self, name: &str) -> std::path::PathBuf {
            self.root.join(name)
        }

        fn str(&self, name: &str) -> String {
            self.path(name).to_str().unwrap().to_string()
        }

        /// Runs a command line as the SSH exec channel would, in this
        /// directory; returns the exit status.
        fn run(&self, line: &str) -> Option<i32> {
            reset_sigxfsz();
            std::process::Command::new("/bin/sh")
                .current_dir(&self.root)
                .arg("-c")
                .arg(line)
                .env(
                    "PATH",
                    format!(
                        "{}:{}",
                        self.root.join("bin").display(),
                        std::env::var("PATH").unwrap()
                    ),
                )
                .output()
                .unwrap()
                .status
                .code()
        }

        /// The copy of `src` into the new directory `d`.
        fn copy(&self, src: &str, size: u64) -> Option<i32> {
            self.run(&privileged_copy_command(
                src,
                &self.str("d"),
                "copy",
                Some(size),
            ))
        }

        /// The copy step on a directory `d` that already exists: `mkdir` and,
        /// unless `check_empty`, the emptiness check are taken out, standing in
        /// for an entry that appears after them.
        fn copy_into_existing(&self, src: &str, check_empty: bool) -> Option<i32> {
            let mut body = privileged_copy_body(Some(64)).replace("mkdir -m 711 -- \"$1\"", "true");
            assert!(body.contains("true ||"), "{body}");
            if !check_empty {
                body = body.replace(&format!(" && {DIR_IS_EMPTY}"), "");
                assert!(!body.contains("! -name ."), "{body}");
            }
            self.run(&sh_command_with_data_args(
                &body,
                &[&self.str("d"), "copy", src],
            ))
        }
    }

    #[cfg(unix)]
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    /// Creates `dir` with the mode the copy step gives the private directory.
    #[cfg(unix)]
    fn make_private_dir(dir: &std::path::Path) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(dir).unwrap();
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o711)).unwrap();
    }

    #[cfg(unix)]
    fn has_program(name: &str) -> bool {
        std::env::split_paths(&std::env::var_os("PATH").unwrap()).any(|p| p.join(name).exists())
    }

    /// The shells that may be `sh` on a server; `None` is the system's own.
    #[cfg(unix)]
    fn shells() -> Vec<Option<&'static str>> {
        let mut shells = vec![None];
        for (program, call) in [
            ("bash", "bash --posix"),
            ("busybox", "busybox sh"),
            ("mksh", "mksh"),
        ] {
            if has_program(program) {
                shells.push(Some(call));
            }
        }
        shells
    }

    /// A scratch directory in which `sh` is `shell`.
    #[cfg(unix)]
    fn scratch_for(shell: Option<&str>) -> Scratch {
        let scratch = Scratch::new();
        if let Some(shell) = shell {
            let path = std::env::var("PATH").unwrap();
            let program = shell.split(' ').next().unwrap();
            let full = std::env::split_paths(&path)
                .map(|p| p.join(program))
                .find(|p| p.exists())
                .unwrap();
            let args = &shell[program.len()..];
            scratch.stub(
                "sh",
                &format!("#!/bin/sh\nexec {}{args} \"$@\"\n", full.display()),
            );
        }
        scratch
    }

    /// Issue #1781: an endless source stops at the limit with the exit status
    /// that stands for it, also where `SIGXFSZ` is ignored and `cat` only gets
    /// an error.
    #[cfg(unix)]
    #[test]
    fn test_privileged_copy_command_stops_an_endless_source() {
        for shell in shells() {
            for prefix in ["", "trap \"\" XFSZ; "] {
                let scratch = scratch_for(shell);
                let line = privileged_copy_command("/dev/zero", &scratch.str("d"), "copy", Some(0));
                let code = scratch.run(&format!("{prefix}{line}"));
                let size = std::fs::metadata(scratch.path("d/copy")).map(|m| m.len());
                assert_eq!(code, Some(EXIT_FILE_SIZE_LIMIT), "{shell:?} {prefix}");
                assert!(size.unwrap() <= 1024, "{shell:?} {prefix}: not bounded");
            }
        }
    }

    /// Issue #2029: a `cat` that fails for another reason is not reported as
    /// the size limit, and nothing later runs.
    #[cfg(unix)]
    #[test]
    fn test_privileged_copy_command_reports_other_read_failures() {
        let scratch = Scratch::new();
        assert_eq!(scratch.copy(&scratch.str("missing"), 4), Some(1));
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
            let scratch = Scratch::new();
            std::fs::write(scratch.path("src"), b"data").unwrap();
            std::fs::write(scratch.path("victim"), b"precious").unwrap();
            setup(&scratch.path("d"), &scratch.path("victim"));
            let code = scratch.copy(&scratch.str("src"), 4);
            assert_eq!(code, Some(EXIT_PRIVATE_DIR_EXISTS), "{name}");
            assert_eq!(std::fs::read(scratch.path("victim")).unwrap(), b"precious");
            assert!(!scratch.path("copy").exists(), "{name}");
            assert!(
                std::fs::symlink_metadata(scratch.path("d")).is_ok(),
                "{name}: the existing entry stays"
            );
        }
    }

    /// Issue #2029: an entry at the copy name itself is never written to, even
    /// if it appears after the directory was checked: a file, a symlink to a
    /// file or to nothing, and a symlink to a device (which `set -C` alone
    /// would open).
    #[cfg(unix)]
    #[test]
    fn test_privileged_copy_command_does_not_write_through_the_copy_name() {
        use std::os::unix::fs::symlink;
        for shell in shells() {
            for case in ["file", "symlink to file", "dangling", "device"] {
                let scratch = scratch_for(shell);
                make_private_dir(&scratch.path("d"));
                std::fs::write(scratch.path("src"), b"data").unwrap();
                std::fs::write(scratch.path("victim"), b"precious").unwrap();
                let entry = scratch.path("d/copy");
                match case {
                    "file" => std::fs::write(&entry, b"precious").unwrap(),
                    "symlink to file" => symlink(scratch.path("victim"), &entry).unwrap(),
                    "dangling" => symlink(scratch.path("nowhere"), &entry).unwrap(),
                    _ => symlink("/dev/null", &entry).unwrap(),
                }
                let code = scratch.copy_into_existing(&scratch.str("src"), false);
                // The status that leaves the directory and its entry alone.
                assert_eq!(code, Some(EXIT_PRIVATE_DIR_REPLACED), "{shell:?} {case}");
                assert_eq!(std::fs::read(scratch.path("victim")).unwrap(), b"precious");
                assert!(!scratch.path("nowhere").exists(), "{shell:?} {case}");
                if case == "file" {
                    assert_eq!(std::fs::read(&entry).unwrap(), b"precious");
                }
            }
        }
    }

    /// Issue #2029: a copy that cannot be created, with nothing at its name, is
    /// an ordinary failure, so the directory is still cleaned up.
    #[cfg(unix)]
    #[test]
    fn test_privileged_copy_command_reports_a_failed_create_as_ordinary_failure() {
        for shell in shells() {
            let scratch = scratch_for(shell);
            std::fs::write(scratch.path("src"), b"data").unwrap();
            let code = scratch.run(&privileged_copy_command(
                &scratch.str("src"),
                &scratch.str("d"),
                "missing/copy",
                Some(4),
            ));
            assert!(matches!(code, Some(1 | 2)), "{shell:?}: {code:?}");
        }
    }

    /// Issue #2029: a relative source is read from where the script started,
    /// not from inside the private directory.
    #[cfg(unix)]
    #[test]
    fn test_privileged_copy_command_reads_a_relative_source() {
        let scratch = Scratch::new();
        std::fs::write(scratch.path("src"), b"data").unwrap();
        assert_eq!(scratch.copy("src", 4), Some(0));
        assert_eq!(std::fs::read(scratch.path("d/copy")).unwrap(), b"data");
    }

    /// Issue #2029: without `/proc` the attributes go to the copy name with
    /// `-h`, so a symlink there is changed itself and not followed. The branch
    /// is forced, and the stubs record what they are given.
    #[cfg(unix)]
    #[test]
    fn test_privileged_copy_command_without_proc_does_not_follow_the_name() {
        let scratch = Scratch::new();
        std::fs::write(scratch.path("src"), b"data").unwrap();
        scratch.stub("stat", "#!/bin/sh\necho 1234:5678 640\n");
        for tool in ["chown", "chmod", "touch"] {
            scratch.stub(
                tool,
                &format!(
                    "#!/bin/sh\necho {tool} \"$@\" >> '{}'\n",
                    scratch.str("log")
                ),
            );
        }
        let body = privileged_copy_body(Some(4)).replace("/proc/self/fd", "/nonexistent");
        assert!(body.contains("-d /nonexistent"), "{body}");
        let code = scratch.run(&sh_command_with_data_args(
            &body,
            &[&scratch.str("d"), "copy", &scratch.str("src")],
        ));
        assert_eq!(code, Some(0));
        let src = scratch.str("src");
        assert_eq!(
            std::fs::read_to_string(scratch.path("log")).unwrap(),
            format!("chown -h 1234:5678 copy\nchmod -h 640 copy\ntouch -h -r {src} copy\n")
        );
    }

    /// Issue #2029: a FIFO at the copy name is opened by `set -C` once somebody
    /// reads it, but receives nothing.
    #[cfg(unix)]
    #[test]
    fn test_privileged_copy_command_writes_nothing_into_a_fifo() {
        for shell in shells() {
            let scratch = scratch_for(shell);
            make_private_dir(&scratch.path("d"));
            std::fs::write(scratch.path("src"), b"secret").unwrap();
            let status = std::process::Command::new("mkfifo")
                .arg(scratch.path("d/copy"))
                .status()
                .unwrap();
            assert!(status.success());
            let mut reader = std::process::Command::new("cat")
                .arg(scratch.path("d/copy"))
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let code = scratch.copy_into_existing(&scratch.str("src"), false);
            // A script that never opened the FIFO leaves the reader waiting.
            if code != Some(EXIT_PRIVATE_DIR_REPLACED) {
                let _ = reader.kill();
            }
            let read = reader.wait_with_output().unwrap().stdout;
            assert_eq!(code, Some(EXIT_PRIVATE_DIR_REPLACED), "{shell:?}");
            assert!(read.is_empty(), "{shell:?}: {read:?}");
        }
    }

    /// Issue #2029: the copy has the content, mode (set-id and sticky bits
    /// included), owner, group and modification time of the source, in a
    /// directory only its owner may write to; also with a `BusyBox` userland.
    #[cfg(unix)]
    #[test]
    fn test_privileged_copy_command_keeps_the_source_attributes() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let mut userlands = vec![false];
        if has_program("busybox") {
            userlands.push(true);
        }
        for busybox in userlands {
            for mode in [0o640, 0o400, 0o4751] {
                let scratch = Scratch::new();
                if busybox {
                    for applet in [
                        "cat", "chmod", "chown", "find", "mkdir", "stat", "touch", "wc",
                    ] {
                        scratch.stub(
                            applet,
                            &format!("#!/bin/sh\nexec busybox {applet} \"$@\"\n"),
                        );
                    }
                }
                let src = scratch.path("src");
                std::fs::write(&src, b"data").unwrap();
                let past = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
                std::fs::File::options()
                    .write(true)
                    .open(&src)
                    .unwrap()
                    .set_modified(past)
                    .unwrap();
                // Only root can give the source to somebody else.
                if std::fs::metadata(&src).unwrap().uid() == 0 {
                    std::os::unix::fs::chown(&src, Some(65534), Some(65534)).unwrap();
                }
                std::fs::set_permissions(&src, std::fs::Permissions::from_mode(mode)).unwrap();
                assert_eq!(scratch.copy(&scratch.str("src"), 4), Some(0), "{mode:o}");
                let (a, b) = (
                    std::fs::metadata(&src).unwrap(),
                    std::fs::metadata(scratch.path("d/copy")).unwrap(),
                );
                assert_eq!(std::fs::read(scratch.path("d/copy")).unwrap(), b"data");
                assert_eq!(b.mode() & 0o7777, mode, "busybox {busybox}");
                assert_eq!((b.uid(), b.gid()), (a.uid(), a.gid()));
                assert_eq!(b.modified().unwrap(), past, "busybox {busybox}");
                let dir = std::fs::metadata(scratch.path("d")).unwrap();
                assert_eq!(dir.mode() & 0o777, 0o711);
            }
        }
    }

    /// Issue #2029: the owner and group that `stat` reports for the source are
    /// what `chown` is given, and a failing `chown` fails the copy.
    #[cfg(unix)]
    #[test]
    fn test_privileged_copy_command_hands_the_source_owner_to_chown() {
        let scratch = Scratch::new();
        std::fs::write(scratch.path("src"), b"data").unwrap();
        scratch.stub("stat", "#!/bin/sh\necho 1234:5678 640\n");
        scratch.stub(
            "chown",
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nexit 7\n",
                scratch.str("chown.log")
            ),
        );
        assert_eq!(scratch.copy(&scratch.str("src"), 4), Some(7));
        let log = std::fs::read_to_string(scratch.path("chown.log")).unwrap();
        // Without `/proc` (macOS) the name is changed, with `-h` first.
        let expected = if std::path::Path::new("/proc/self/fd").is_dir() {
            "1234:5678\n"
        } else {
            "-h\n1234:5678\ncopy\n"
        };
        assert!(log.starts_with(expected), "{log}");
    }

    /// Issue #2029: a `find` that fails does not count as an empty directory.
    #[cfg(unix)]
    #[test]
    fn test_privileged_copy_command_fails_when_find_fails() {
        let scratch = Scratch::new();
        std::fs::write(scratch.path("src"), b"data").unwrap();
        scratch.stub(
            "find",
            "#!/bin/sh\ncase \"$*\" in *-perm*) echo . ;; *) exit 1 ;; esac\n",
        );
        assert_eq!(
            scratch.copy(&scratch.str("src"), 4),
            Some(EXIT_PRIVATE_DIR_REPLACED)
        );
        assert!(!scratch.path("d/copy").exists());
    }

    /// Issue #2029: a directory that the user running the steps does not own is
    /// refused by the ownership check alone. The stub `find` accepts any mode
    /// and reports no entries, so nothing else can stop the steps. A root test
    /// run hands a scratch directory to `nobody`, anyone else uses `/tmp`.
    #[cfg(unix)]
    #[test]
    fn test_privileged_steps_refuse_a_foreign_directory() {
        use std::os::unix::fs::MetadataExt;
        let scratch = Scratch::new();
        scratch.stub(
            "find",
            "#!/bin/sh\ncase \"$*\" in *-perm*) echo . ;; esac\n",
        );
        let own = scratch.path("foreign");
        std::fs::create_dir(&own).unwrap();
        let foreign = if std::fs::metadata(&own).unwrap().uid() == 0 {
            std::os::unix::fs::chown(&own, Some(65534), None).unwrap();
            own
        } else {
            std::path::PathBuf::from("/tmp")
        };
        let name = format!("smartssh-2029-{}", Uuid::new_v4());
        let planted = foreign.join(&name);
        let d = foreign.to_str().unwrap();
        std::fs::write(scratch.path("src"), b"data").unwrap();
        let body = privileged_copy_body(Some(4)).replace("mkdir -m 711 -- \"$1\"", "true");
        let copy = scratch.run(&sh_command_with_data_args(
            &body,
            &[d, &name, &scratch.str("src")],
        ));
        let copied = planted.exists();
        std::fs::write(&planted, b"x").unwrap();
        let link = scratch.run(&link_command(d, &name, &scratch.str("backup")));
        let remove = scratch.run(&remove_copy_and_dir_command(d, &name));
        let kept = planted.exists();
        std::fs::remove_file(&planted).unwrap();
        assert_eq!(copy, Some(EXIT_PRIVATE_DIR_REPLACED));
        assert!(!copied, "nothing copied into the foreign directory");
        assert_ne!(link, Some(0));
        assert_ne!(remove, Some(0));
        assert!(!scratch.path("backup").exists() && kept);
    }

    /// Issue #2029: a symlink swapped in for the private directory that points
    /// at a directory the user owns but group or others have access to
    /// (standing in for `/tmp`) passes the ownership check; the mode check
    /// stops all three steps.
    #[cfg(unix)]
    #[test]
    fn test_privileged_steps_refuse_a_directory_with_the_wrong_mode() {
        use std::os::unix::fs::PermissionsExt;
        for mode in [0o777, 0o755, 0o770] {
            let scratch = Scratch::new();
            let wide = scratch.path("wide");
            std::fs::create_dir(&wide).unwrap();
            std::fs::write(scratch.path("src"), b"data").unwrap();
            std::os::unix::fs::symlink(&wide, scratch.path("d")).unwrap();
            std::fs::set_permissions(&wide, std::fs::Permissions::from_mode(mode)).unwrap();
            let code = scratch.copy_into_existing(&scratch.str("src"), true);
            let copied = wide.join("copy").exists();
            // The copy step wrote nothing; now plant a regular file for the others.
            std::fs::write(wide.join("copy"), b"x").unwrap();
            let d = scratch.str("d");
            let link = scratch.run(&link_command(&d, "copy", &scratch.str("backup")));
            let remove = scratch.run(&remove_copy_and_dir_command(&d, "copy"));
            assert_eq!(code, Some(EXIT_PRIVATE_DIR_REPLACED), "{mode:o}");
            assert!(!copied, "{mode:o}: nothing copied into the directory");
            assert_ne!(link, Some(0), "{mode:o}");
            assert_ne!(remove, Some(0), "{mode:o}");
            assert!(!scratch.path("backup").exists() && wide.join("copy").exists());
        }
    }

    /// Issue #2029: a directory with the right owner and mode that already
    /// holds an entry is not the one `mkdir` just made: nothing is written.
    #[cfg(unix)]
    #[test]
    fn test_privileged_copy_command_refuses_a_non_empty_directory() {
        let scratch = Scratch::new();
        make_private_dir(&scratch.path("d"));
        std::fs::write(scratch.path("d/other"), b"x").unwrap();
        std::fs::write(scratch.path("src"), b"data").unwrap();
        let code = scratch.copy_into_existing(&scratch.str("src"), true);
        assert_eq!(code, Some(EXIT_PRIVATE_DIR_REPLACED));
        assert!(!scratch.path("d/copy").exists());
    }

    /// Issue #2029: in the own directory the link is made and the cleanup
    /// removes the copy and the directory; a directory that is gone is fine.
    /// Relative names work from the working directory of the shell.
    #[cfg(unix)]
    #[test]
    fn test_privileged_steps_work_in_own_directory() {
        for shell in shells() {
            let scratch = scratch_for(shell);
            make_private_dir(&scratch.path("d"));
            std::fs::write(scratch.path("d/copy"), b"x").unwrap();
            assert_eq!(scratch.run(&link_command("d", "copy", "backup")), Some(0));
            assert_eq!(std::fs::read(scratch.path("backup")).unwrap(), b"x");
            let remove = remove_copy_and_dir_command("d", "copy");
            assert_eq!(scratch.run(&remove), Some(0), "{shell:?}");
            assert!(!scratch.path("d").exists() && scratch.path("backup").exists());
            assert_eq!(scratch.run(&remove), Some(0), "{shell:?}");
        }
    }

    /// Issue #2029: a symlink or a directory at the copy name inside an
    /// otherwise matching directory is neither linked nor removed.
    #[cfg(unix)]
    #[test]
    fn test_privileged_steps_refuse_a_copy_that_is_not_a_regular_file() {
        for symlink in [true, false] {
            let scratch = Scratch::new();
            make_private_dir(&scratch.path("d"));
            std::fs::write(scratch.path("victim"), b"x").unwrap();
            let entry = scratch.path("d/copy");
            if symlink {
                std::os::unix::fs::symlink(scratch.path("victim"), &entry).unwrap();
            } else {
                std::fs::create_dir(&entry).unwrap();
            }
            assert_ne!(scratch.run(&link_command("d", "copy", "backup")), Some(0));
            assert_ne!(
                scratch.run(&remove_copy_and_dir_command("d", "copy")),
                Some(0)
            );
            let kept = std::fs::symlink_metadata(&entry).is_ok();
            assert!(
                !scratch.path("backup").exists() && kept,
                "symlink: {symlink}"
            );
        }
    }
}
