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
/// name is not a new regular file, or the `/proc` path of the open copy is not
/// the file at the copy name. The content is then not ours to judge, so
/// nothing is written and nothing is cleaned up.
const EXIT_PRIVATE_DIR_REPLACED: i32 = 155;

/// Exit status the copy script reports when the source has an access control
/// list that the copy would not keep (with `/proc`: `cp` is not GNU's or
/// failed; without: any listed list), or, without `/proc`, when the name the
/// list was looked up under no longer is the open source.
const EXIT_ACL_NOT_KEPT: i32 = 97;

/// Shell prefix that enters the directory `$1` and proceeds only if the
/// directory entered is the kind of directory the copy step creates: owned by
/// the effective user (root under `sudo`), a real directory, and with the owner
/// holding rwx and group and other holding neither read nor write (`mkdir`
/// creates 700 and the copy step opens it to 711 when it is done). Ownership
/// alone does not prove that: another user can swap in a symlink to a
/// root-owned directory that others may write to (`/tmp`) and plant entries
/// there. `cd -P` resolves a symlink once, so the checked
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

/// The step before the copy (descriptor 3) is filled: it takes over the access
/// control list of the source (descriptor 4), or fails with
/// [`EXIT_ACL_NOT_KEPT`] where the list would be lost.
///
/// Where `/proc` has the shell's descriptors (Linux), `cp --attributes-only` is
/// tried between the two, which sets the mode and the list; `chmod` alone would
/// turn a list into wider group access, because the group bits of a file with a
/// list are its mask. It runs while the copy is still empty, because some
/// versions of GNU `cp` truncate the destination. A source with a list is only
/// accepted if that `cp` is GNU's and succeeded. The path under `/proc` must be
/// the file at the copy name `$2`, else the script ends with
/// [`EXIT_PRIVATE_DIR_REPLACED`]. Without a list a `cp` that
/// cannot do this is fine, `chmod` sets the mode later
/// ([`APPLY_SOURCE_ATTRIBUTES`]). `BusyBox` `ls` shows no list, so there it is
/// lost. The mode is then narrowed to 600 until the copy is complete. A list
/// the copy inherited from a parent directory is not removed where the source
/// has none.
///
/// Elsewhere (BSD, macOS) a source with a list is refused: `ls -e` prints the
/// entries on macOS, and `ls` marks a list with `+` after the mode elsewhere
/// (FreeBSD has no `-e`; macOS may show `@` instead of `+`). `ls` needs the
/// name, so the name must still be the open source afterwards. A name that is
/// swapped away and back between the two is not noticed.
fn keep_or_refuse_source_acl() -> String {
    format!(
        "if [ -d /proc/self/fd ]; then t=/proc/$$/fd/3 r=/proc/$$/fd/4; \
         [ \"$t\" -ef \"$2\" ] || exit {EXIT_PRIVATE_DIR_REPLACED}; \
         l=$(ls -ldL -- \"$r\") || exit $?; \
         cp --attributes-only --preserve=mode \"$r\" \"$t\" 2>/dev/null; c=$?; \
         case ${{l%% *}} in *+*) [ $c = 0 ] && cp --version | grep -q \"GNU coreutils\" || exit {EXIT_ACL_NOT_KEPT};; esac; \
         chmod 600 \"$t\"; \
         else l=$(ls -ldLe -- \"$src\" 2>/dev/null || ls -ldL -- \"$src\") || exit $?; \
         case ${{l%% *}} in *+*) exit {EXIT_ACL_NOT_KEPT};; esac; \
         ! printf \"%s\\n\" \"$l\" | grep -q \"^ [0-9][0-9]*: \" || exit {EXIT_ACL_NOT_KEPT}; \
         [ \"$(stat -L -f %d:%i -- \"$src\")\" = \"$(stat -f %d:%i <&4)\" ] || exit {EXIT_ACL_NOT_KEPT}; fi"
    )
}

/// Gives the filled copy (descriptor 3, name `$2`) the owner, group, mode and
/// modification time of the source, all read from descriptor 4, so from the
/// same file as the content even if the name `$src` was replaced meanwhile.
///
/// Where `/proc` has the shell's descriptors, the changes go to the open copy
/// itself (`$t` and `$r`, set by [`keep_or_refuse_source_acl`]). On a copy
/// with an access control list `chmod` with the source's mode restores the
/// source's mask.
///
/// Elsewhere the changes go to the copy name with `-h`, which changes a symlink
/// instead of following it; the time is kept to the second. `stat -f` without a
/// file name reads standard input.
///
/// The owner comes before the mode because `chown` clears the set-id bits.
const APPLY_SOURCE_ATTRIBUTES: &str = "if [ -d /proc/self/fd ]; then \
     a=$(stat -L -c \"%u:%g %a\" \"$r\") && \
     chown \"${a% *}\" \"$t\" && chmod \"${a#* }\" \"$t\" && touch -r \"$r\" \"$t\"; \
     else a=$(stat -f \"%u:%g %Mp%Lp\" <&4) && \
     m=$(TZ=UTC0 stat -f %Sm -t %Y%m%d%H%M.%S <&4) && \
     chown -h \"${a% *}\" \"$2\" && chmod -h \"${a#* }\" \"$2\" && TZ=UTC0 touch -h -t \"$m\" \"$2\"; fi";

/// The body of the privileged copy of the source `"$3"` to the name `"$2"`
/// inside the new directory `"$1"` (positional arguments of the command line,
/// see [`privileged_copy_command`]). `mkdir` creates the directory exclusively
/// (it fails on any existing entry, a symlink included, and never follows one)
/// with mode 700, so nobody else can reach the copy while it is filled, also
/// where a default access control list of the parent overrides the umask. The
/// script then enters and checks the directory ([`ENTER_OWN_DIR`],
/// [`DIR_IS_EMPTY`]), opens the source once (descriptor 4; content, owner,
/// group, mode and time are read from it), creates the copy exclusively (`set -C`,
/// `umask 077`, [`OPENED_A_REGULAR_FILE`]), takes over or refuses the access
/// control list ([`keep_or_refuse_source_acl`]), fills the copy with `cat`,
/// applies the attributes ([`APPLY_SOURCE_ATTRIBUTES`]) and only then opens the
/// directory to 711, so that the SFTP user may look up the known name but not create
/// anything. A failed `mkdir` ends the script with
/// [`EXIT_PRIVATE_DIR_EXISTS`], a failed check of the directory or of the new
/// file with [`EXIT_PRIVATE_DIR_REPLACED`]. The redirects are on a brace group,
/// not on `exec`: a failed `exec` redirect ends a POSIX shell at once, and the
/// script has to tell an entry already at the name (status 155) from a file it
/// could not create (the shell's status, cleaned up like any failure). The
/// source is opened before the copy, so one that cannot be opened creates no
/// copy; the cleanup removes the directory. A relative source is made absolute
/// first.
///
/// With a known `old_size` the copy runs under `ulimit -f` of `old_size` plus
/// one probe byte (rounded up to whole blocks), so a file that grew or is
/// endless cannot fill the disk; without one nothing bounds it. A `cat` that
/// fails after writing more than `old_size` bytes hit that limit, also where
/// `SIGXFSZ` is ignored and there is only an error message. The password stays
/// on stdin. The trailing `exit $s` hands the status of the redirected group
/// to `sudo`, unless the check for an entry at the copy name exits first.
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
    let keep_acl = keep_or_refuse_source_acl();
    format!(
        "sudo -S sh -c '{limit}src=$3; case \"$src\" in /*) ;; *) src=$PWD/$src;; esac; \
         {{ mkdir -m 700 -- \"$1\" || exit {EXIT_PRIVATE_DIR_EXISTS}; }} && \
         {{ {ENTER_OWN_DIR} && {DIR_IS_EMPTY} || exit {EXIT_PRIVATE_DIR_REPLACED}; }} && \
         set -C && umask 077 && o= && \
         {{ {OPENED_A_REGULAR_FILE} || exit {EXIT_PRIVATE_DIR_REPLACED}; o=1; \
         {{ {keep_acl}; }} && \
         {{ cat <&4 >&3 || {{ s=$?; {too_large}exit $s; }}; }} && \
         {APPLY_SOURCE_ATTRIBUTES} && chmod 711 .; }} 4<\"$src\" 3>\"$2\"; s=$?; \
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
/// the copy and its directory. The copy gets the source's owner, group, mode
/// and modification time ([`APPLY_SOURCE_ATTRIBUTES`]); where an access
/// control list that `ls` shows cannot be kept, the backup fails.
/// The copy, link and cleanup steps enter the private directory and check that
/// root owns it and that group and other can neither read nor write it
/// ([`ENTER_OWN_DIR`]); the copy step also that it is empty, the link that the
/// copy is a regular file and no symlink, the cleanup that it is that or
/// missing. A swapped-in directory that fails these checks is not written to,
/// linked from or cleaned; another root-owned, empty directory of that mode is
/// not detected. The checks read mode bits only: where access is granted
/// beyond them, the copy is still created exclusively, but an entry added to
/// the directory later could be linked or removed. The SFTP check below reads
/// the copy through its path again; it compares attributes, not content.
/// The final `rmdir`, the `ln` target `backup` and the removal of a stray link
/// resolve a path again; `rmdir` removes nothing but an empty directory, and
/// `backup` is the name the user asked for.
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
    let copy_cmd = privileged_copy_command(path, &dir, &name, old_size);
    let copied = match run_privileged(approval, session, &copy_cmd, password).await {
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
        Ok(output) if output.exit_code == Some(EXIT_ACL_NOT_KEPT) => {
            Err(SshError::ChannelError(format!(
                "Backup aborted: '{path}' has an access control list that the backup copy cannot keep (or it was replaced during the copy); the file was not changed"
            )))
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
    // entry may still be on the server, so the error names it and keeps its code.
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
/// steps ([`ENTER_OWN_DIR`]); the copy must be a regular file and no symlink;
/// its owner and identity are not checked.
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
mod tests;
