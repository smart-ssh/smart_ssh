//! POSIX ACL check for the data directory chain (Linux only, issue #1805).
//!
//! Owner and mode bits do not show a POSIX ACL that grants a named user or
//! group write access (`setfacl -m u:other:rwx`). The access ACL is read from
//! the `system.posix_acl_access` extended attribute; any named user or group
//! entry with effective write permission is refused (also one naming the
//! current user or root: the entry is not judged by who it names). Only
//! additional refusals: an object without that attribute, or on a filesystem without extended
//! attributes, is judged by owner and mode alone, as before. Any other read
//! failure, and an attribute that cannot be parsed, refuses (fail closed).
//! The data directory itself (the leaf) also has its default ACL
//! (`system.posix_acl_default`) read with the same rule, because files and
//! folders created inside it inherit that ACL. Default ACLs of ancestors and
//! of the pointer file are not evaluated (nothing is inherited from them into
//! the app's data). Not evaluated: non-POSIX (NFSv4) ACLs, macOS extended
//! ACLs. Sticky ancestors are skipped by the caller. See ADR 0169.

#[cfg(target_os = "linux")]
use std::path::Path;

/// Suffix of the refusal reason; the caller prepends the folder or file.
#[cfg(target_os = "linux")]
pub(crate) const REASON_ACL_WRITE: &str =
    "has a named ACL entry that grants write access (ACL not allowed)";

#[cfg(target_os = "linux")]
const XATTR_ACCESS: &std::ffi::CStr = c"system.posix_acl_access";
#[cfg(target_os = "linux")]
const XATTR_DEFAULT: &std::ffi::CStr = c"system.posix_acl_default";
#[cfg(target_os = "linux")]
const ACL_VERSION: u32 = 2;
#[cfg(target_os = "linux")]
const ACL_USER: u16 = 0x02;
#[cfg(target_os = "linux")]
const ACL_GROUP: u16 = 0x08;
#[cfg(target_os = "linux")]
const ACL_MASK: u16 = 0x10;
#[cfg(target_os = "linux")]
const ACL_WRITE: u16 = 0x02;

/// Pure rule for the value of `system.posix_acl_access`: a named user or
/// group entry whose permissions include write, and that the mask (if any)
/// does not cut back, is refused. Read-only named entries are accepted. A
/// value that is truncated or has an unknown version is refused.
#[cfg(target_os = "linux")]
pub(crate) fn acl_verdict(value: &[u8]) -> Result<(), &'static str> {
    const MALFORMED: &str = "has an ACL that cannot be read (ACL not allowed)";
    let (header, entries) = value.split_at_checked(4).ok_or(MALFORMED)?;
    let version = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
    if version != ACL_VERSION || entries.len() % 8 != 0 {
        return Err(MALFORMED);
    }
    let parsed: Vec<(u16, u16)> = entries
        .as_chunks::<8>()
        .0
        .iter()
        .map(|e| {
            (
                u16::from_le_bytes([e[0], e[1]]),
                u16::from_le_bytes([e[2], e[3]]),
            )
        })
        .collect();
    let mask = parsed
        .iter()
        .find(|(tag, _)| *tag == ACL_MASK)
        .map(|(_, perm)| *perm);
    let mask_allows_write = mask.is_none_or(|m| m & ACL_WRITE != 0);
    let named_writer = parsed
        .iter()
        .any(|(tag, perm)| matches!(*tag, ACL_USER | ACL_GROUP) && perm & ACL_WRITE != 0);
    if named_writer && mask_allows_write {
        return Err(REASON_ACL_WRITE);
    }
    Ok(())
}

/// Reads an ACL attribute (access or default) through `read` (a `getxattr` flavour that
/// fills the buffer and returns its length or the OS error). `Ok(None)`: no
/// ACL (`ENODATA`), or no extended attribute support (`ENOTSUP`). A buffer
/// that is too small (`ERANGE`) is grown (x8) while it is below 1 MiB; once that is reached, and on any
/// other error, it refuses.
#[cfg(target_os = "linux")]
pub(crate) fn read_acl(
    what: &str,
    read: impl Fn(*mut libc::c_void, usize) -> std::io::Result<usize>,
) -> Result<Option<Vec<u8>>, String> {
    let mut buf = vec![0u8; 256];
    loop {
        let err = match read(buf.as_mut_ptr().cast(), buf.len()) {
            Ok(n) => {
                buf.truncate(n);
                return Ok(Some(buf));
            }
            Err(err) => err,
        };
        match err.raw_os_error() {
            Some(libc::ENODATA | libc::ENOTSUP) => return Ok(None),
            Some(libc::ERANGE) if buf.len() < (1 << 20) => buf.resize(buf.len() * 8, 0),
            _ => return Err(format!("cannot read the ACL of {what}: {err}")),
        }
    }
}

/// Turns a `getxattr` return value into a length or the OS error (read right
/// after the call, before anything else can change `errno`).
#[cfg(target_os = "linux")]
fn xattr_result(n: isize) -> std::io::Result<usize> {
    usize::try_from(n).map_err(|_| std::io::Error::last_os_error())
}

/// Refuses `path` (a link is not followed) when it carries an ACL that grants
/// a named write entry. `what` names it in the reason.
#[cfg(target_os = "linux")]
pub(crate) fn check_path_acl(path: &Path, what: &str) -> Result<(), String> {
    check_path_xattr(path, XATTR_ACCESS, what)
}

/// Like [`check_path_acl`] for the default ACL of a directory, which files
/// and folders created inside it inherit. Same verdict and error mapping; the
/// reason says "default ACL".
#[cfg(target_os = "linux")]
pub(crate) fn check_path_default_acl(path: &Path, what: &str) -> Result<(), String> {
    check_path_xattr(path, XATTR_DEFAULT, &format!("{what} (default ACL)"))
}

#[cfg(target_os = "linux")]
fn check_path_xattr(path: &Path, name: &std::ffi::CStr, what: &str) -> Result<(), String> {
    use std::os::unix::ffi::OsStrExt;
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| format!("cannot read the ACL of {what}: path contains a NUL byte"))?;
    // SAFETY: `c_path` and `name` are NUL-terminated and outlive the
    // call; the buffer pointer and length come from a live `Vec`.
    #[expect(unsafe_code, reason = "lgetxattr(2) has no safe wrapper in std")]
    let value = read_acl(what, |buf, len| {
        // SAFETY: see above; the closure is only called while `c_path` lives.
        let n = unsafe { libc::lgetxattr(c_path.as_ptr(), name.as_ptr(), buf, len) };
        xattr_result(n)
    })?;
    judge(value, what)
}

/// Like [`check_path_acl`] for an open file (the object that was judged).
#[cfg(target_os = "linux")]
pub(crate) fn check_file_acl(file: &std::fs::File, what: &str) -> Result<(), String> {
    use std::os::fd::AsRawFd;
    let fd = file.as_raw_fd();
    // SAFETY: `fd` is open for the duration of the call; buffer as above.
    #[expect(unsafe_code, reason = "fgetxattr(2) has no safe wrapper in std")]
    let value = read_acl(what, |buf, len| {
        // SAFETY: see above; `fd` stays open while `file` is borrowed.
        let n = unsafe { libc::fgetxattr(fd, XATTR_ACCESS.as_ptr(), buf, len) };
        xattr_result(n)
    })?;
    judge(value, what)
}

#[cfg(target_os = "linux")]
fn judge(value: Option<Vec<u8>>, what: &str) -> Result<(), String> {
    match value {
        Some(v) => acl_verdict(&v).map_err(|why| format!("{what} {why}")),
        None => Ok(()),
    }
}

/// macOS and other Unix: ACLs are not evaluated (Spec 0115).
#[cfg(not(target_os = "linux"))]
pub(crate) fn check_path_acl(_path: &std::path::Path, _what: &str) -> Result<(), String> {
    Ok(())
}

/// macOS and other Unix: ACLs are not evaluated (Spec 0115).
#[cfg(not(target_os = "linux"))]
pub(crate) fn check_path_default_acl(_path: &std::path::Path, _what: &str) -> Result<(), String> {
    Ok(())
}

/// macOS and other Unix: ACLs are not evaluated (Spec 0115).
#[cfg(not(target_os = "linux"))]
pub(crate) fn check_file_acl(_file: &std::fs::File, _what: &str) -> Result<(), String> {
    Ok(())
}
