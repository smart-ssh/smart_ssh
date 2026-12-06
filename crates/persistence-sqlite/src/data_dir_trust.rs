//! Ownership and permission checks for a data directory override (issue
//! #1717, Spec 0115).
//!
//! The pointer file and the data directory it names hold everything of an
//! instance (database, host keys, settings, key wrapping file). They only
//! take effect when other local accounts cannot place or change them (a
//! group-writable data directory is accepted on Unix, with a logged warning).
//! Failures are returned as the human-readable reason of a
//! [`crate::DataDirError`]; nothing here falls back to another directory.

use std::path::Path;

/// Result of a successful data directory check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct DirTrust {
    /// Unix only: the directory is group-writable. Accepted (per-user groups
    /// with umask 002), but logged once as a warning after logging starts.
    pub group_writable: bool,
}

#[cfg(unix)]
const REASON_POINTER_FILE_MODIFIABLE: &str = "the pointer file can be modified by other users";
const REASON_POINTER_FILE_NOT_REGULAR: &str = "the pointer file is not a regular file";
const REASON_POINTER_FILE_SYMLINK: &str = "the pointer file is a symbolic link";
#[cfg(unix)]
const REASON_DIR_NOT_OWNED: &str = "the data directory is not owned by you";
#[cfg(unix)]
const REASON_DIR_MODIFIABLE: &str = "the data directory can be modified by other users";

/// Pure rule for a pointer file on Unix: owned by the current user or root,
/// and neither group- nor world-writable.
#[cfg(unix)]
pub(crate) fn pointer_file_verdict(
    owner_uid: u32,
    mode: u32,
    current_uid: u32,
) -> Result<(), &'static str> {
    if owner_uid != current_uid && owner_uid != 0 {
        return Err("the pointer file is not owned by you or root");
    }
    if mode & 0o022 != 0 {
        return Err(REASON_POINTER_FILE_MODIFIABLE);
    }
    Ok(())
}

/// Pure rule for an existing data directory on Unix: owned by the current
/// user and not world-writable. Group-writable is accepted and reported.
#[cfg(unix)]
pub(crate) fn data_dir_verdict(
    owner_uid: u32,
    mode: u32,
    current_uid: u32,
) -> Result<DirTrust, &'static str> {
    if owner_uid != current_uid {
        return Err(REASON_DIR_NOT_OWNED);
    }
    if mode & 0o002 != 0 {
        return Err(REASON_DIR_MODIFIABLE);
    }
    Ok(DirTrust {
        group_writable: mode & 0o020 != 0,
    })
}

/// Groups whose write access to a root-owned directory is trusted: root's own
/// group everywhere, plus the macOS `admin` group (gid 80), which owns e.g.
/// `/Applications` (root:admin 0775) on a stock system.
#[cfg(unix)]
const fn platform_admin_gids() -> &'static [u32] {
    if cfg!(target_os = "macos") {
        &[0, 80]
    } else {
        &[0]
    }
}

/// Pure rule for one ancestor directory on Unix: owned by the current user or
/// root; not world-writable and not group-writable unless the sticky bit is
/// set (then others cannot rename or remove entries they do not own, as in
/// `/tmp`). The sticky exception never helps a foreign owner (refused by the
/// owner rule first). A root-owned directory that is group-writable only by
/// one of `admin_gids` is trusted (members of that group are administrators).
#[cfg(unix)]
pub(crate) fn ancestor_verdict(
    owner_uid: u32,
    owner_gid: u32,
    mode: u32,
    current_uid: u32,
    admin_gids: &[u32],
) -> Result<(), &'static str> {
    if owner_uid != current_uid && owner_uid != 0 {
        return Err("is not owned by you or root");
    }
    if sticky(mode) {
        return Ok(());
    }
    if mode & 0o002 != 0 {
        return Err("can be modified by other users");
    }
    if mode & 0o020 != 0 && !(owner_uid == 0 && admin_gids.contains(&owner_gid)) {
        return Err("can be modified by other users");
    }
    Ok(())
}

#[cfg(unix)]
fn sticky(mode: u32) -> bool {
    mode & 0o1000 != 0
}

/// Checks the parent chain of `path` (Unix; StrictModes-style): another user
/// who can rename a directory on the way could substitute their own content
/// below it. The path is walked one component at a time like `realpath`;
/// the checked directories are the resolved chain **and** every directory
/// (with its own ancestors) that holds a symbolic link on the way, since
/// whoever can write there can repoint the link. As all of them are trusted,
/// the unresolved `path` the caller keeps using leads to the checked
/// directory. `path` itself is checked by the caller. The reason names the
/// offending directory.
#[cfg(unix)]
pub(crate) fn check_ancestors(path: &Path, what: &str) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let (resolved, link_holders) =
        walk_path(path).map_err(|e| format!("cannot resolve {what}: {e}"))?;
    let uid = current_uid();
    let chain = link_holders
        .iter()
        .flat_map(|holder| holder.ancestors())
        .chain(resolved.ancestors().skip(1));
    for dir in chain {
        let meta = std::fs::symlink_metadata(dir).map_err(|e| {
            format!(
                "cannot read the parent directory {} of {what}: {e}",
                dir.display()
            )
        })?;
        ancestor_verdict(
            meta.uid(),
            meta.gid(),
            meta.mode(),
            uid,
            platform_admin_gids(),
        )
        .map_err(|why| format!("the parent directory {} of {what} {why}", dir.display()))?;
    }
    Ok(())
}

/// Resolves `path` component by component. Returns the resolved path and the
/// (resolved) directories that held a symbolic link followed on the way.
#[cfg(unix)]
fn walk_path(path: &Path) -> std::io::Result<(std::path::PathBuf, Vec<std::path::PathBuf>)> {
    use std::collections::VecDeque;
    use std::ffi::OsString;
    use std::path::{Component, PathBuf};
    const MAX_LINKS: usize = 40;
    let absolute = std::path::absolute(path)?;
    let mut pending: VecDeque<OsString> = VecDeque::new();
    let mut resolved = PathBuf::from("/");
    let mut holders: Vec<PathBuf> = Vec::new();
    let mut links = 0;
    let queue = |pending: &mut VecDeque<OsString>, p: &Path| {
        for c in p.components().rev() {
            match c {
                Component::RootDir => pending.push_front(OsString::from("/")),
                Component::CurDir | Component::Prefix(_) => {}
                Component::ParentDir => pending.push_front(OsString::from("..")),
                Component::Normal(n) => pending.push_front(n.to_owned()),
            }
        }
    };
    queue(&mut pending, &absolute);
    while let Some(name) = pending.pop_front() {
        if name == "/" {
            resolved = PathBuf::from("/");
        } else if name == ".." {
            resolved.pop();
        } else {
            let next = resolved.join(&name);
            if std::fs::symlink_metadata(&next)?.file_type().is_symlink() {
                links += 1;
                if links > MAX_LINKS {
                    return Err(std::io::Error::other("too many levels of symbolic links"));
                }
                holders.push(resolved.clone());
                queue(&mut pending, &std::fs::read_link(&next)?);
            } else {
                resolved = next;
            }
        }
    }
    Ok((resolved, holders))
}

#[cfg(unix)]
fn current_uid() -> u32 {
    // SAFETY: `getuid` has no preconditions and cannot fail.
    #[expect(unsafe_code, reason = "getuid(2) is infallible")]
    let uid = unsafe { libc::getuid() };
    uid
}

/// Reads the pointer file after checking it. `Ok(None)` when it does not
/// exist. A symbolic link or anything else that is not a regular file (e.g. a
/// FIFO, which would block the start-up) is refused. On Unix the checks run
/// on the opened handle (opened `O_NONBLOCK | O_NOFOLLOW`) so the file cannot
/// be swapped between check and read; on Windows the DACL is read by path. On
/// Unix the chain of parent directories is checked by path (see
/// [`check_ancestors`]).
pub(crate) fn read_pointer_file(path: &Path) -> Result<Option<String>, String> {
    use std::io::Read;
    let link_meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot read the pointer file: {e}")),
    };
    if link_meta.file_type().is_symlink() {
        return Err(REASON_POINTER_FILE_SYMLINK.to_owned());
    }
    if !link_meta.file_type().is_file() {
        return Err(REASON_POINTER_FILE_NOT_REGULAR.to_owned());
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    let mut file = match options.open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot read the pointer file: {e}")),
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = file
            .metadata()
            .map_err(|e| format!("cannot read the pointer file: {e}"))?;
        if !meta.is_file() {
            return Err(REASON_POINTER_FILE_NOT_REGULAR.to_owned());
        }
        if meta.dev() != link_meta.dev() || meta.ino() != link_meta.ino() {
            return Err(REASON_POINTER_FILE_MODIFIABLE.to_owned());
        }
        pointer_file_verdict(meta.uid(), meta.mode(), current_uid()).map_err(str::to_owned)?;
        check_ancestors(path, "the pointer file")?;
    }
    #[cfg(windows)]
    windows_dacl::check_trusted(path).map_err(|r| r.replace("{what}", "the pointer file"))?;
    let mut content = String::new();
    file.read_to_string(&mut content)
        .map_err(|e| format!("cannot read the pointer file: {e}"))?;
    Ok(Some(content))
}

/// Checks an existing data directory (following a symbolic link to its
/// target, which is what the app will use). On Unix its parent chain is
/// checked by path too (see [`check_ancestors`]).
pub(crate) fn check_data_dir(path: &Path) -> Result<DirTrust, String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::metadata(path).map_err(|e| format!("cannot read it: {e}"))?;
        let trust =
            data_dir_verdict(meta.uid(), meta.mode(), current_uid()).map_err(str::to_owned)?;
        check_ancestors(path, "the data directory")?;
        Ok(trust)
    }
    #[cfg(windows)]
    {
        windows_dacl::check_trusted(path).map_err(|r| r.replace("{what}", "the data directory"))?;
        Ok(DirTrust::default())
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Ok(DirTrust::default())
    }
}

/// Windows: the owner must be the current user (or Administrators, SYSTEM,
/// TrustedInstaller), and the DACL must not grant write,
/// modify, delete or ownership rights to Everyone, Authenticated Users,
/// BUILTIN\Users, Guests or Anonymous. A missing DACL (full access for
/// everyone) is refused too. The owner matters because an owner can always
/// rewrite the DACL, and another user could create the file or directory
/// with a narrow DACL that names no broad group.
#[cfg(windows)]
#[allow(unsafe_code, reason = "Win32 security API calls")]
pub(crate) mod windows_dacl {
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, ERROR_SUCCESS, HANDLE};
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSidToSidW, GetNamedSecurityInfoW, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{
        CreateWellKnownSid, EqualSid, GetAce, GetTokenInformation, TokenUser, WinAnonymousSid,
        WinAuthenticatedUserSid, WinBuiltinAdministratorsSid, WinBuiltinGuestsSid,
        WinBuiltinUsersSid, WinLocalSystemSid, WinWorldSid, ACL, DACL_SECURITY_INFORMATION,
        OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_MAX_SID_SIZE, TOKEN_QUERY,
        TOKEN_USER,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    /// SID of NT SERVICE\TrustedInstaller.
    const TRUSTED_INSTALLER_SID: &str =
        "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";

    const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
    const ACCESS_ALLOWED_OBJECT_ACE_TYPE: u8 = 5;
    const ACCESS_ALLOWED_CALLBACK_ACE_TYPE: u8 = 9;
    const ACCESS_ALLOWED_CALLBACK_OBJECT_ACE_TYPE: u8 = 11;
    const ACE_OBJECT_TYPE_PRESENT: u32 = 0x1;
    const ACE_INHERITED_OBJECT_TYPE_PRESENT: u32 = 0x2;
    const GUID_SIZE: usize = 16;
    /// Header (4) + access mask (4).
    const ACE_FIXED_PART: usize = 8;
    const FILE_WRITE_DATA: u32 = 0x0002;
    const FILE_APPEND_DATA: u32 = 0x0004;
    const FILE_DELETE_CHILD: u32 = 0x0040;
    const DELETE: u32 = 0x0001_0000;
    const WRITE_DAC: u32 = 0x0004_0000;
    const WRITE_OWNER: u32 = 0x0008_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const GENERIC_ALL: u32 = 0x1000_0000;
    const MODIFYING_RIGHTS: u32 = FILE_WRITE_DATA
        | FILE_APPEND_DATA
        | FILE_DELETE_CHILD
        | DELETE
        | WRITE_DAC
        | WRITE_OWNER
        | GENERIC_WRITE
        | GENERIC_ALL;

    /// Pure rule for the owner: the current token user, or Administrators,
    /// SYSTEM or TrustedInstaller (an elevated process creates files owned by
    /// Administrators; those principals can change any ACL anyway).
    pub(crate) fn owner_verdict(
        owner_is_current_user: bool,
        owner_is_system_principal: bool,
    ) -> Result<(), &'static str> {
        if owner_is_current_user || owner_is_system_principal {
            Ok(())
        } else {
            Err("{what} is not owned by you")
        }
    }

    /// Byte offset of the SID inside an access-allowed ACE of the given type,
    /// or `None` for ACE types that grant nothing (deny, audit, ...).
    /// `object_flags` is the flags field of an object ACE (read at offset 8).
    /// Plain (0) and callback (9) ACEs carry the SID right after the mask;
    /// object ACEs (5, 11) carry flags and up to two GUIDs first.
    pub(crate) fn allow_ace_sid_offset(ace_type: u8, object_flags: u32) -> Option<usize> {
        match ace_type {
            ACCESS_ALLOWED_ACE_TYPE | ACCESS_ALLOWED_CALLBACK_ACE_TYPE => Some(ACE_FIXED_PART),
            ACCESS_ALLOWED_OBJECT_ACE_TYPE | ACCESS_ALLOWED_CALLBACK_OBJECT_ACE_TYPE => {
                let mut offset = ACE_FIXED_PART + 4;
                if object_flags & ACE_OBJECT_TYPE_PRESENT != 0 {
                    offset += GUID_SIZE;
                }
                if object_flags & ACE_INHERITED_OBJECT_TYPE_PRESENT != 0 {
                    offset += GUID_SIZE;
                }
                Some(offset)
            }
            _ => None,
        }
    }

    /// Frees the security descriptor returned by `GetNamedSecurityInfoW`.
    struct Descriptor(PSECURITY_DESCRIPTOR);
    impl Drop for Descriptor {
        fn drop(&mut self) {
            // SAFETY: allocated by `GetNamedSecurityInfoW`, freed exactly once.
            unsafe { LocalFree(self.0) };
        }
    }

    /// Frees a SID allocated by `ConvertStringSidToSidW`.
    struct LocalSid(PSID);
    impl Drop for LocalSid {
        fn drop(&mut self) {
            // SAFETY: allocated by `ConvertStringSidToSidW`, freed exactly once.
            unsafe { LocalFree(self.0) };
        }
    }

    fn well_known_sid(kind: i32) -> Result<Vec<u8>, String> {
        let mut sid = vec![0u8; SECURITY_MAX_SID_SIZE as usize];
        let mut size = sid.len() as u32;
        // SAFETY: `sid` has `size` bytes.
        let ok = unsafe {
            CreateWellKnownSid(
                kind,
                std::ptr::null_mut(),
                sid.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if ok == 0 {
            return Err("cannot read the permissions of {what}".to_owned());
        }
        Ok(sid)
    }

    fn sid_eq(a: PSID, b: &[u8]) -> bool {
        // SAFETY: both pointers are valid SIDs.
        unsafe { EqualSid(a, b.as_ptr() as PSID) != 0 }
    }

    /// Runs `f` with the SID of the user of the current process token.
    fn with_current_user_sid<T>(f: impl FnOnce(PSID) -> T) -> Result<T, String> {
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: out-pointer is a valid local.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err("cannot read the permissions of {what}".to_owned());
        }
        let mut needed = 0u32;
        // SAFETY: a zero-length query only reports the needed size.
        unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed) };
        // `u64` elements keep the buffer aligned for `TOKEN_USER`.
        let mut buf = vec![0u64; (needed as usize).div_ceil(8).max(1)];
        // SAFETY: `buf` has at least `needed` bytes.
        let ok = unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                buf.as_mut_ptr().cast(),
                needed,
                &mut needed,
            )
        };
        // SAFETY: `token` was opened above and is closed once.
        unsafe { CloseHandle(token) };
        if ok == 0 {
            return Err("cannot read the permissions of {what}".to_owned());
        }
        // SAFETY: on success the buffer starts with a `TOKEN_USER`.
        let sid = unsafe { (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid };
        Ok(f(sid))
    }

    fn owner_is_system_principal(owner: PSID) -> Result<bool, String> {
        for kind in [WinBuiltinAdministratorsSid, WinLocalSystemSid] {
            if sid_eq(owner, &well_known_sid(kind)?) {
                return Ok(true);
            }
        }
        let wide: Vec<u16> = TRUSTED_INSTALLER_SID
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let mut sid: PSID = std::ptr::null_mut();
        // SAFETY: `wide` is NUL-terminated; out-pointer is a valid local.
        if unsafe { ConvertStringSidToSidW(wide.as_ptr(), &mut sid) } == 0 {
            return Err("cannot read the permissions of {what}".to_owned());
        }
        let sid = LocalSid(sid);
        // SAFETY: both pointers are valid SIDs.
        Ok(unsafe { EqualSid(owner, sid.0) } != 0)
    }

    /// `{what}` in the error is replaced by the caller ("the data directory",
    /// "the pointer file").
    pub(super) fn check_trusted(path: &Path) -> Result<(), String> {
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut owner: PSID = std::ptr::null_mut();
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: `wide` is NUL-terminated; out-pointers are valid locals.
        let status = unsafe {
            GetNamedSecurityInfoW(
                wide.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | OWNER_SECURITY_INFORMATION,
                &mut owner,
                std::ptr::null_mut(),
                &mut dacl,
                std::ptr::null_mut(),
                &mut descriptor,
            )
        };
        if status != ERROR_SUCCESS {
            return Err(format!(
                "cannot read the permissions of {{what}} (error {status})"
            ));
        }
        let _guard = Descriptor(descriptor);
        if owner.is_null() {
            return Err("{what} is not owned by you".to_owned());
        }
        let is_current = with_current_user_sid(|me| sid_eq_ptr(owner, me))?;
        let is_system = if is_current {
            false
        } else {
            owner_is_system_principal(owner)?
        };
        owner_verdict(is_current, is_system).map_err(str::to_owned)?;
        if dacl.is_null() {
            return Err("{what} can be modified by other users".to_owned());
        }
        let mut broad: Vec<Vec<u8>> = Vec::new();
        for kind in [
            WinWorldSid,
            WinAuthenticatedUserSid,
            WinBuiltinUsersSid,
            WinBuiltinGuestsSid,
            WinAnonymousSid,
        ] {
            broad.push(well_known_sid(kind)?);
        }
        // SAFETY: `dacl` is non-null and points into the live descriptor.
        let count = unsafe { (*dacl).AceCount };
        for index in 0..u32::from(count) {
            let mut ace: *mut core::ffi::c_void = std::ptr::null_mut();
            // SAFETY: `index < AceCount`.
            if unsafe { GetAce(dacl, index, &mut ace) } == 0 || ace.is_null() {
                return Err("cannot read the permissions of {what}".to_owned());
            }
            let ace = ace.cast::<u8>().cast_const();
            // SAFETY: every ACE starts with a 4-byte header (type, flags,
            // size); the size is checked before reading further.
            let (kind, size) = unsafe {
                (
                    ace.read(),
                    usize::from(ace.add(2).cast::<u16>().read_unaligned()),
                )
            };
            if size < ACE_FIXED_PART {
                return Err("cannot read the permissions of {what}".to_owned());
            }
            // SAFETY: `size >= 8`, so the mask is inside the ACE.
            let mask = unsafe { ace.add(4).cast::<u32>().read_unaligned() };
            let flags = if size >= ACE_FIXED_PART + 4 {
                // SAFETY: inside the ACE (checked by `size`).
                unsafe { ace.add(ACE_FIXED_PART).cast::<u32>().read_unaligned() }
            } else {
                0
            };
            let Some(sid_offset) = allow_ace_sid_offset(kind, flags) else {
                continue;
            };
            if mask & MODIFYING_RIGHTS == 0 {
                continue;
            }
            // A modifying allow ACE whose SID does not fit cannot be judged.
            if sid_offset + 8 > size {
                return Err("cannot read the permissions of {what}".to_owned());
            }
            // SAFETY: the SID starts inside the ACE.
            let sid = unsafe { ace.add(sid_offset) }
                .cast_mut()
                .cast::<core::ffi::c_void>();
            if broad.iter().any(|b| sid_eq(sid, b)) {
                return Err("{what} can be modified by other users".to_owned());
            }
        }
        Ok(())
    }

    fn sid_eq_ptr(a: PSID, b: PSID) -> bool {
        // SAFETY: both pointers are valid SIDs.
        unsafe { EqualSid(a, b) != 0 }
    }
}

#[cfg(test)]
mod tests;
