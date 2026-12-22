//! POSIX and NFSv4 ACL check for the data directory chain (Linux only, issues
//! #1805, #1926).
//!
//! Owner and mode bits do not show a POSIX ACL that grants a named user or
//! group write access (`setfacl -m u:other:rwx`). The access ACL is read from
//! the `system.posix_acl_access` extended attribute; any named user or group
//! entry with effective write permission is refused (also one naming the
//! current user or root: the entry is not judged by who it names). An object
//! without that attribute, or on a filesystem without extended attributes, is
//! judged by owner and mode alone, as before. Any other read failure, and an
//! attribute that cannot be parsed, refuses (fail closed). Where the filesystem
//! has no POSIX ACLs (`ENOTSUP`, e.g. NFS), the NFSv4 ACL in `system.nfs4_acl`
//! is read instead (issue #1926): an ALLOW entry that grants write, append,
//! delete-child, delete, write-ACL or write-owner to any principal but `OWNER@`
//! is refused (`GROUP@` and `EVERYONE@` count as others). An object without
//! that attribute is judged by owner and mode alone; any other read failure and
//! a value that cannot be parsed refuses (fail closed). The data directory
//! itself (the leaf) also has its default ACL (`system.posix_acl_default`) read
//! with the POSIX rule for named entries, because files and folders created
//! inside it inherit that ACL; its base entries replace the umask, so an
//! `other::` entry with write is refused and a writing `group::` entry that
//! the mask does not cut back counts as group-writable. ACL entries on content
//! already inside the directory are not judged (`setfacl -R -b <dir>` removes
//! them). NFSv4 has no separate default ACL. Default ACLs of ancestors and
//! of the pointer file are not evaluated (nothing is inherited from them into
//! the app's data). Not evaluated: macOS extended ACLs. Sticky ancestors are
//! skipped by the caller. See ADR 0169.

#[cfg(target_os = "linux")]
use std::path::Path;

/// Suffix of the refusal reason; the caller prepends the folder or file.
#[cfg(target_os = "linux")]
pub(crate) const REASON_ACL_WRITE: &str =
    "has a named ACL entry that grants write access (ACL not allowed)";

/// Suffix of the refusal reason for an NFSv4 ACL.
#[cfg(target_os = "linux")]
pub(crate) const REASON_NFS4_ACL_WRITE: &str =
    "has an NFSv4 ACL entry that grants write access to another principal (ACL not allowed)";

#[cfg(target_os = "linux")]
const XATTR_ACCESS: &std::ffi::CStr = c"system.posix_acl_access";
#[cfg(target_os = "linux")]
const XATTR_DEFAULT: &std::ffi::CStr = c"system.posix_acl_default";
#[cfg(target_os = "linux")]
const NFS4_XATTR_NAME: &std::ffi::CStr = c"system.nfs4_acl";
#[cfg(target_os = "linux")]
const ACL_VERSION: u32 = 2;
#[cfg(target_os = "linux")]
const ACL_USER: u16 = 0x02;
#[cfg(target_os = "linux")]
const ACL_GROUP_OBJ: u16 = 0x04;
#[cfg(target_os = "linux")]
const ACL_OTHER: u16 = 0x20;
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

/// Suffix of the refusal reason for a default ACL whose `other::` entry grants
/// write: everything the app creates inside would be writable for others.
#[cfg(target_os = "linux")]
pub(crate) const REASON_DEFAULT_ACL_OTHER_WRITE: &str =
    "has a default ACL entry that makes new files and folders writable for other users (ACL not allowed)";

/// Pure rule for the value of `system.posix_acl_default`. Unlike the access
/// ACL, whose base entries mirror the mode bits, the base entries of a default
/// ACL replace the umask for everything created inside the directory, so they
/// are judged here: an `other::` entry with write is refused, a `group::`
/// entry with write that the mask (if any) does not cut back is reported as
/// `Ok(true)` (group-writable, like the mode bits). Named entries follow
/// [`acl_verdict`].
#[cfg(target_os = "linux")]
pub(crate) fn default_acl_verdict(value: &[u8]) -> Result<bool, &'static str> {
    acl_verdict(value)?;
    // `acl_verdict` has validated the header and the entry framing.
    let parsed: Vec<(u16, u16)> = value[4..]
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
    let writes = |tag: u16| {
        parsed
            .iter()
            .any(|(t, perm)| *t == tag && perm & ACL_WRITE != 0)
    };
    if writes(ACL_OTHER) {
        return Err(REASON_DEFAULT_ACL_OTHER_WRITE);
    }
    let mask_allows_write = parsed
        .iter()
        .find(|(t, _)| *t == ACL_MASK)
        .is_none_or(|(_, perm)| perm & ACL_WRITE != 0);
    Ok(writes(ACL_GROUP_OBJ) && mask_allows_write)
}

/// Outcome of reading one ACL attribute.
#[cfg(target_os = "linux")]
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum AclRead {
    /// The attribute value.
    Value(Vec<u8>),
    /// The object has no such attribute (`ENODATA`).
    Absent,
    /// The filesystem does not support this kind of ACL (`ENOTSUP`).
    Unsupported,
}

/// Reads an ACL attribute through `read` (a `getxattr` flavour that fills the
/// buffer and returns its length or the OS error). A buffer that is too small
/// (`ERANGE`) is grown (x8) while it is below 1 MiB; once that is reached, and
/// on any error other than `ENODATA`/`ENOTSUP`, it refuses.
#[cfg(target_os = "linux")]
pub(crate) fn read_acl(
    what: &str,
    read: impl Fn(*mut libc::c_void, usize) -> std::io::Result<usize>,
) -> Result<AclRead, String> {
    let mut buf = vec![0u8; 256];
    loop {
        let err = match read(buf.as_mut_ptr().cast(), buf.len()) {
            Ok(n) => {
                buf.truncate(n);
                return Ok(AclRead::Value(buf));
            }
            Err(err) => err,
        };
        match err.raw_os_error() {
            Some(libc::ENODATA) => return Ok(AclRead::Absent),
            Some(libc::ENOTSUP) => return Ok(AclRead::Unsupported),
            Some(libc::ERANGE) if buf.len() < (1 << 20) => buf.resize(buf.len() * 8, 0),
            _ => return Err(format!("cannot read the ACL of {what}: {err}")),
        }
    }
}

// NFSv4 ACE access mask bits (RFC 7530 §6.2.1.3.1) that change the object.
#[cfg(target_os = "linux")]
const NFS4_ACE_ALLOW: u32 = 0;
#[cfg(target_os = "linux")]
const NFS4_WRITE_MASK: u32 = 0x0000_0002 // WRITE_DATA / ADD_FILE
    | 0x0000_0004 // APPEND_DATA / ADD_SUBDIRECTORY
    | 0x0000_0040 // DELETE_CHILD
    | 0x0001_0000 // DELETE (the object itself: rename-and-substitute, ADR 0170)
    | 0x0004_0000 // WRITE_ACL
    | 0x0008_0000; // WRITE_OWNER
#[cfg(target_os = "linux")]
const NFS4_MAX_ACES: usize = 1024;
#[cfg(target_os = "linux")]
const NFS4_MAX_WHO: usize = 1024;

/// Pure rule for the XDR value of `system.nfs4_acl` (count, then per ACE type,
/// flag, access mask and the padded principal name, all big endian): an ALLOW
/// ACE with a write-class right for a principal other than `OWNER@` is
/// refused; DENY, audit and alarm ACEs and read-only ACEs are accepted. A
/// truncated or oversized value, trailing bytes and a non-UTF-8 name are
/// refused.
#[cfg(target_os = "linux")]
pub(crate) fn nfs4_acl_verdict(value: &[u8]) -> Result<(), &'static str> {
    const MALFORMED: &str = "has an ACL that cannot be read (ACL not allowed)";
    fn take<'a>(rest: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
        let (head, tail) = rest.split_at_checked(n)?;
        *rest = tail;
        Some(head)
    }
    fn word(rest: &mut &[u8]) -> Option<u32> {
        take(rest, 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }
    let mut rest = value;
    let count = usize::try_from(word(&mut rest).ok_or(MALFORMED)?).map_err(|_| MALFORMED)?;
    if count > NFS4_MAX_ACES {
        return Err(MALFORMED);
    }
    let mut writer = false;
    for _ in 0..count {
        let (ace_type, _flag, mask) =
            (|| Some((word(&mut rest)?, word(&mut rest)?, word(&mut rest)?)))().ok_or(MALFORMED)?;
        let len = usize::try_from(word(&mut rest).ok_or(MALFORMED)?).map_err(|_| MALFORMED)?;
        if len > NFS4_MAX_WHO {
            return Err(MALFORMED);
        }
        let who = take(&mut rest, len).ok_or(MALFORMED)?;
        take(&mut rest, (4 - len % 4) % 4).ok_or(MALFORMED)?;
        std::str::from_utf8(who).map_err(|_| MALFORMED)?;
        if ace_type == NFS4_ACE_ALLOW && mask & NFS4_WRITE_MASK != 0 && who != b"OWNER@" {
            writer = true;
        }
    }
    if !rest.is_empty() {
        return Err(MALFORMED);
    }
    if writer {
        return Err(REASON_NFS4_ACL_WRITE);
    }
    Ok(())
}

/// Judges the ACL of one object. `read` is a `getxattr` flavour taking the
/// attribute name. The POSIX ACL `posix_name` decides; only where the
/// filesystem lacks POSIX ACLs (`ENOTSUP`) and `nfs4_fallback` is set is the
/// NFSv4 ACL read, where `ENODATA` and `ENOTSUP` mean no ACL.
#[cfg(target_os = "linux")]
pub(crate) fn check_acl_with(
    what: &str,
    posix_name: &std::ffi::CStr,
    nfs4_fallback: bool,
    read: impl Fn(&std::ffi::CStr, *mut libc::c_void, usize) -> std::io::Result<usize>,
) -> Result<(), String> {
    let fail = |why: &str| format!("{what} {why}");
    match read_acl(what, |b, l| read(posix_name, b, l))? {
        AclRead::Value(v) => acl_verdict(&v).map_err(fail),
        AclRead::Absent => Ok(()),
        AclRead::Unsupported if !nfs4_fallback => Ok(()),
        AclRead::Unsupported => match read_acl(what, |b, l| read(NFS4_XATTR_NAME, b, l))? {
            AclRead::Value(v) => nfs4_acl_verdict(&v).map_err(fail),
            AclRead::Absent | AclRead::Unsupported => Ok(()),
        },
    }
}

/// Turns a `getxattr` return value into a length or the OS error (read right
/// after the call, before anything else can change `errno`).
#[cfg(target_os = "linux")]
fn xattr_result(n: isize) -> std::io::Result<usize> {
    usize::try_from(n).map_err(|_| std::io::Error::last_os_error())
}

/// The raw `lgetxattr(2)` shape the path entry points read through; tests
/// substitute a fake to see which attributes an entry point consults.
#[cfg(target_os = "linux")]
type PathGetXattr = fn(&std::ffi::CStr, &std::ffi::CStr, *mut libc::c_void, usize) -> isize;
/// Same for `fgetxattr(2)` on an open file descriptor.
#[cfg(target_os = "linux")]
type FdGetXattr = fn(std::os::fd::RawFd, &std::ffi::CStr, *mut libc::c_void, usize) -> isize;

#[cfg(target_os = "linux")]
#[expect(unsafe_code, reason = "lgetxattr(2) has no safe wrapper in std")]
fn sys_lgetxattr(
    path: &std::ffi::CStr,
    name: &std::ffi::CStr,
    buf: *mut libc::c_void,
    len: usize,
) -> isize {
    // SAFETY: both names are NUL-terminated and outlive the call; the buffer
    // pointer and length come from a live `Vec` of the caller.
    unsafe { libc::lgetxattr(path.as_ptr(), name.as_ptr(), buf, len) }
}

#[cfg(target_os = "linux")]
#[expect(unsafe_code, reason = "fgetxattr(2) has no safe wrapper in std")]
fn sys_fgetxattr(
    fd: std::os::fd::RawFd,
    name: &std::ffi::CStr,
    buf: *mut libc::c_void,
    len: usize,
) -> isize {
    // SAFETY: `fd` is open for the duration of the call (the caller borrows
    // the file); the name is NUL-terminated; buffer as above.
    unsafe { libc::fgetxattr(fd, name.as_ptr(), buf, len) }
}

/// Refuses `path` (a link is not followed) when its access ACL grants a
/// named write entry. On a filesystem without POSIX ACLs (e.g. NFS) the
/// NFSv4 ACL is judged instead, which also refuses a writing `GROUP@` or
/// `EVERYONE@`. `what` names it in the reason.
#[cfg(target_os = "linux")]
pub(crate) fn check_path_acl(path: &Path, what: &str) -> Result<(), String> {
    check_path_acl_via(path, what, sys_lgetxattr)
}

#[cfg(target_os = "linux")]
pub(crate) fn check_path_acl_via(
    path: &Path,
    what: &str,
    getxattr: PathGetXattr,
) -> Result<(), String> {
    check_path_xattr(path, XATTR_ACCESS, true, what, getxattr)
}

/// Like [`check_path_acl`] for the default ACL of a directory, which files
/// and folders created inside it inherit, judged by [`default_acl_verdict`]:
/// `Ok(true)` means group-writable. The reason says "default ACL"; there is no
/// NFSv4 fallback, because the NFSv4 ACL of the object is the access list and
/// is read by [`check_path_acl`].
#[cfg(target_os = "linux")]
pub(crate) fn check_path_default_acl(path: &Path, what: &str) -> Result<bool, String> {
    check_path_default_acl_via(path, what, sys_lgetxattr)
}

#[cfg(target_os = "linux")]
pub(crate) fn check_path_default_acl_via(
    path: &Path,
    what: &str,
    getxattr: PathGetXattr,
) -> Result<bool, String> {
    use std::os::unix::ffi::OsStrExt;
    let what = format!("{what} (default ACL)");
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| format!("cannot read the ACL of {what}: path contains a NUL byte"))?;
    match read_acl(&what, |b, l| {
        xattr_result(getxattr(&c_path, XATTR_DEFAULT, b, l))
    })? {
        AclRead::Value(v) => default_acl_verdict(&v).map_err(|why| format!("{what} {why}")),
        AclRead::Absent | AclRead::Unsupported => Ok(false),
    }
}

#[cfg(target_os = "linux")]
fn check_path_xattr(
    path: &Path,
    posix_name: &std::ffi::CStr,
    nfs4_fallback: bool,
    what: &str,
    getxattr: PathGetXattr,
) -> Result<(), String> {
    use std::os::unix::ffi::OsStrExt;
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| format!("cannot read the ACL of {what}: path contains a NUL byte"))?;
    check_acl_with(what, posix_name, nfs4_fallback, |attr, buf, len| {
        xattr_result(getxattr(&c_path, attr, buf, len))
    })
}

/// Like [`check_path_acl`] for an open file (the object that was judged).
#[cfg(target_os = "linux")]
pub(crate) fn check_file_acl(file: &std::fs::File, what: &str) -> Result<(), String> {
    check_file_acl_via(file, what, sys_fgetxattr)
}

#[cfg(target_os = "linux")]
pub(crate) fn check_file_acl_via(
    file: &std::fs::File,
    what: &str,
    getxattr: FdGetXattr,
) -> Result<(), String> {
    use std::os::fd::AsRawFd;
    let fd = file.as_raw_fd();
    check_acl_with(what, XATTR_ACCESS, true, |attr, buf, len| {
        xattr_result(getxattr(fd, attr, buf, len))
    })
}

/// macOS and other Unix: ACLs are not evaluated (Spec 0115).
#[cfg(not(target_os = "linux"))]
pub(crate) fn check_path_acl(_path: &std::path::Path, _what: &str) -> Result<(), String> {
    Ok(())
}

/// macOS and other Unix: ACLs are not evaluated (Spec 0115).
#[cfg(not(target_os = "linux"))]
pub(crate) fn check_path_default_acl(_path: &std::path::Path, _what: &str) -> Result<bool, String> {
    Ok(false)
}

/// macOS and other Unix: ACLs are not evaluated (Spec 0115).
#[cfg(not(target_os = "linux"))]
pub(crate) fn check_file_acl(_file: &std::fs::File, _what: &str) -> Result<(), String> {
    Ok(())
}
