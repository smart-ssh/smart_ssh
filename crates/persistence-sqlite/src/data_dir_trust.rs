//! Ownership and permission checks for a data directory override (issue
//! #1717, Spec 0115).
//!
//! The pointer file and the data directory it names hold everything of an
//! instance (database, host keys, settings, key wrapping file). They only
//! take effect when other local accounts cannot place or change them.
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

#[cfg(unix)]
fn current_uid() -> u32 {
    // SAFETY: `getuid` has no preconditions and cannot fail.
    #[expect(unsafe_code, reason = "getuid(2) is infallible")]
    let uid = unsafe { libc::getuid() };
    uid
}

/// Reads the pointer file after checking it. `Ok(None)` when it does not
/// exist. A symbolic link is refused; the checks run on the opened handle
/// so the file cannot be swapped between check and read.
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
    let mut file = match std::fs::File::open(path) {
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
        if meta.dev() != link_meta.dev() || meta.ino() != link_meta.ino() {
            return Err(REASON_POINTER_FILE_MODIFIABLE.to_owned());
        }
        pointer_file_verdict(meta.uid(), meta.mode(), current_uid()).map_err(str::to_owned)?;
    }
    #[cfg(windows)]
    windows_dacl::check_not_modifiable_by_broad_groups(path)
        .map_err(|r| r.replace("{what}", "the pointer file"))?;
    let mut content = String::new();
    file.read_to_string(&mut content)
        .map_err(|e| format!("cannot read the pointer file: {e}"))?;
    Ok(Some(content))
}

/// Checks an existing data directory (following a symbolic link to its
/// target, which is what the app will use).
pub(crate) fn check_data_dir(path: &Path) -> Result<DirTrust, String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::metadata(path).map_err(|e| format!("cannot read it: {e}"))?;
        data_dir_verdict(meta.uid(), meta.mode(), current_uid()).map_err(str::to_owned)
    }
    #[cfg(windows)]
    {
        windows_dacl::check_not_modifiable_by_broad_groups(path)
            .map_err(|r| r.replace("{what}", "the data directory"))?;
        Ok(DirTrust::default())
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Ok(DirTrust::default())
    }
}

/// Windows: the DACL must not grant write, modify, delete or ownership
/// rights to Everyone, Authenticated Users, BUILTIN\Users, Guests or
/// Anonymous. A missing DACL (full access for everyone) is refused too.
#[cfg(windows)]
#[allow(unsafe_code, reason = "Win32 security API calls")]
mod windows_dacl {
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use windows_sys::Win32::Foundation::{LocalFree, ERROR_SUCCESS};
    use windows_sys::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::{
        CreateWellKnownSid, EqualSid, GetAce, WinAnonymousSid, WinAuthenticatedUserSid,
        WinBuiltinGuestsSid, WinBuiltinUsersSid, WinWorldSid, ACL, DACL_SECURITY_INFORMATION,
        PSECURITY_DESCRIPTOR, SECURITY_MAX_SID_SIZE,
    };

    const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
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

    #[repr(C)]
    struct AceHeader {
        ace_type: u8,
        _flags: u8,
        _size: u16,
    }

    /// Layout of `ACCESS_ALLOWED_ACE`: header, access mask, then the SID.
    #[repr(C)]
    struct AllowedAce {
        header: AceHeader,
        mask: u32,
        sid_start: u32,
    }

    /// Frees the security descriptor returned by `GetNamedSecurityInfoW`.
    struct Descriptor(PSECURITY_DESCRIPTOR);
    impl Drop for Descriptor {
        fn drop(&mut self) {
            // SAFETY: allocated by `GetNamedSecurityInfoW`, freed exactly once.
            unsafe { LocalFree(self.0) };
        }
    }

    /// `{what}` in the error is replaced by the caller ("the data directory").
    pub(super) fn check_not_modifiable_by_broad_groups(path: &Path) -> Result<(), String> {
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: `wide` is NUL-terminated; out-pointers are valid locals.
        let status = unsafe {
            GetNamedSecurityInfoW(
                wide.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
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
            broad.push(sid);
        }
        // SAFETY: `dacl` is non-null and points into the live descriptor.
        let count = unsafe { (*dacl).AceCount };
        for index in 0..u32::from(count) {
            let mut ace: *mut core::ffi::c_void = std::ptr::null_mut();
            // SAFETY: `index < AceCount`.
            if unsafe { GetAce(dacl, index, &mut ace) } == 0 || ace.is_null() {
                return Err("cannot read the permissions of {what}".to_owned());
            }
            let ace = ace.cast::<AllowedAce>();
            // SAFETY: every ACE starts with the header; the allowed-ACE
            // layout is only read after checking the type.
            let (kind, mask, sid) = unsafe {
                (
                    (*ace).header.ace_type,
                    (*ace).mask,
                    std::ptr::addr_of_mut!((*ace).sid_start).cast::<core::ffi::c_void>(),
                )
            };
            if kind != ACCESS_ALLOWED_ACE_TYPE || mask & MODIFYING_RIGHTS == 0 {
                continue;
            }
            for broad_sid in &broad {
                // SAFETY: both pointers are valid SIDs.
                if unsafe { EqualSid(sid, broad_sid.as_ptr() as *mut core::ffi::c_void) } != 0 {
                    return Err("{what} can be modified by other users".to_owned());
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
