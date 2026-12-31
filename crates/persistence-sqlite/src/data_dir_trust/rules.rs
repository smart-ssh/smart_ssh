//! Pure decisions of the Windows parent-chain check (Spec 0115, ADR 0170).
//! They take plain values, so they run, and are tested, on every host; the
//! Windows code only feeds them what it read from the system.

/// ACE types that carry an allow right plus an optional object part.
const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
const ACCESS_ALLOWED_OBJECT_ACE_TYPE: u8 = 5;
const ACCESS_ALLOWED_CALLBACK_ACE_TYPE: u8 = 9;
const ACCESS_ALLOWED_CALLBACK_OBJECT_ACE_TYPE: u8 = 11;
const ACE_OBJECT_TYPE_PRESENT: u32 = 0x1;
const ACE_INHERITED_OBJECT_TYPE_PRESENT: u32 = 0x2;
const GUID_SIZE: usize = 16;
/// Header (4) + access mask (4).
const ACE_FIXED_PART: usize = 8;

/// How the DACL walk treats one ACE.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AceKind {
    /// Grants rights; the SID starts at this byte offset of the ACE.
    Allow { sid_offset: usize },
    /// Known to grant nothing (deny, audit, alarm, label, attribute, policy).
    NonGranting,
    /// Not a type this check knows: it cannot be judged, so it is refused.
    Unknown,
}

/// Classifies an ACE by its type byte. `object_flags` is the flags field of
/// an object ACE (read at offset 8). Plain (0) and callback (9) allow ACEs
/// carry the SID right after the mask; object ACEs (5, 11) carry flags and up
/// to two GUIDs first. Deny (1, 6, 10, 12), audit (2, 7, 13, 15), alarm
/// (3, 8, 14, 16) and the system ACEs 17..=21 (mandatory label, resource
/// attribute, scoped policy, process trust label, access filter) grant
/// nothing. The reserved compound allow type (4) and anything above 21 are
/// unknown.
pub(crate) fn classify_ace(ace_type: u8, object_flags: u32) -> AceKind {
    match ace_type {
        ACCESS_ALLOWED_ACE_TYPE | ACCESS_ALLOWED_CALLBACK_ACE_TYPE => AceKind::Allow {
            sid_offset: ACE_FIXED_PART,
        },
        ACCESS_ALLOWED_OBJECT_ACE_TYPE | ACCESS_ALLOWED_CALLBACK_OBJECT_ACE_TYPE => {
            let mut sid_offset = ACE_FIXED_PART + 4;
            if object_flags & ACE_OBJECT_TYPE_PRESENT != 0 {
                sid_offset += GUID_SIZE;
            }
            if object_flags & ACE_INHERITED_OBJECT_TYPE_PRESENT != 0 {
                sid_offset += GUID_SIZE;
            }
            AceKind::Allow { sid_offset }
        }
        1 | 2 | 3 | 6 | 7 | 8 | 10 | 12..=21 => AceKind::NonGranting,
        _ => AceKind::Unknown,
    }
}

/// Who an allow ACE names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PrincipalClass {
    /// The current user, Administrators, SYSTEM or TrustedInstaller.
    Trusted,
    /// Everyone, Authenticated Users, BUILTIN\Users, Guests, Anonymous,
    /// INTERACTIVE.
    Broad,
    /// Any other principal (a named user or group).
    Named,
}

/// ACE flag: the entry only applies to children of the folder, not to the
/// folder itself.
const ACE_INHERIT_ONLY: u8 = 0x08;

/// Which Windows rule applies to a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DaclRule {
    /// The data directory or the pointer file itself: any write right counts.
    Leaf,
    /// A folder on the way to it: only rights that let another user replace
    /// or take over the entries below count (delete the folder or one of its
    /// children, change the DACL or owner, generic write/all). "Create
    /// files/folders" (e.g. Users on `C:\`) does not touch existing entries.
    /// Inherit-only entries do not apply to the folder itself; what they
    /// grant on the next folder down shows in that folder's own DACL, which is
    /// checked too.
    Ancestor,
}

/// Pure rule for one allow ACE of a folder's DACL held by a broad principal:
/// whether it makes the folder untrusted under `rule`. `mask` is the ACE's
/// access mask, `ace_flags` its flags byte.
pub(crate) fn broad_allow_ace_refuses(rule: DaclRule, ace_flags: u8, mask: u32) -> bool {
    const FILE_WRITE_DATA: u32 = 0x0002;
    const FILE_APPEND_DATA: u32 = 0x0004;
    const FILE_DELETE_CHILD: u32 = 0x0040;
    const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
    const DELETE: u32 = 0x0001_0000;
    const WRITE_DAC: u32 = 0x0004_0000;
    const WRITE_OWNER: u32 = 0x0008_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const GENERIC_ALL: u32 = 0x1000_0000;
    let replace =
        FILE_DELETE_CHILD | DELETE | WRITE_DAC | WRITE_OWNER | GENERIC_WRITE | GENERIC_ALL;
    match rule {
        DaclRule::Leaf => {
            mask & (replace | FILE_WRITE_DATA | FILE_APPEND_DATA | FILE_WRITE_ATTRIBUTES) != 0
        }
        DaclRule::Ancestor => ace_flags & ACE_INHERIT_ONLY == 0 && mask & replace != 0,
    }
}

/// Whether an allow ACE of `class` makes a folder untrusted under `rule`. A
/// broad principal is judged by `rule`; a named principal only on a chain
/// folder (`Ancestor`), by the same rights: it may be a group as large as the
/// broad ones, and resolving group membership is not attempted. For a named
/// principal the leaf rule does not apply (the leaf is judged by owner and
/// broad principals only).
pub(crate) fn allow_ace_refuses(
    rule: DaclRule,
    class: PrincipalClass,
    ace_flags: u8,
    mask: u32,
) -> bool {
    match (class, rule) {
        (PrincipalClass::Trusted, _) => false,
        (PrincipalClass::Broad, rule) => broad_allow_ace_refuses(rule, ace_flags, mask),
        (PrincipalClass::Named, DaclRule::Ancestor) => {
            broad_allow_ace_refuses(DaclRule::Ancestor, ace_flags, mask)
        }
        (PrincipalClass::Named, DaclRule::Leaf) => false,
    }
}

const RESERVED_DEVICE_NAMES: [&str; 4] = ["CON", "PRN", "AUX", "NUL"];

/// Whether a path component names a DOS device or an NTFS stream, which
/// Windows maps to something other than the file or folder the name suggests:
/// `CON`, `PRN`, `AUX`, `NUL`, `CONIN$`, `CONOUT$`, `COM1`..`COM9`,
/// `LPT1`..`LPT9` (also with the superscript digits and with an extension or
/// trailing spaces, e.g. `nul.txt`), and any name with a `:` (stream syntax,
/// including `::$INDEX_ALLOCATION` and `:$I30:$INDEX_ALLOCATION`).
pub fn reserved_component(name: &str) -> bool {
    if name.contains(':') {
        return true;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ')
        .to_uppercase();
    if RESERVED_DEVICE_NAMES.contains(&stem.as_str()) || stem == "CONIN$" || stem == "CONOUT$" {
        return true;
    }
    for prefix in ["COM", "LPT"] {
        if let Some(rest) = stem.strip_prefix(prefix) {
            let mut chars = rest.chars();
            if let (Some(c), None) = (chars.next(), chars.next()) {
                if matches!(c, '1'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}') {
                    return true;
                }
            }
        }
    }
    false
}

fn is_separator(c: char) -> bool {
    matches!(c, '\\' | '/')
}

/// Splits a prefix that starts with two separators (of either kind, as Win32
/// accepts both) into its first component and the rest.
fn after_double_separator(prefix: &str) -> Option<(&str, &str)> {
    let mut chars = prefix.chars();
    match (chars.next(), chars.next()) {
        (Some(a), Some(b)) if is_separator(a) && is_separator(b) => {
            let rest = &prefix[2..];
            Some(rest.split_once(is_separator).unwrap_or((rest, "")))
        }
        _ => None,
    }
}

/// Whether a prefix is the device namespace (`\\.\`, in any mix of `\` and
/// `/`), which reaches devices instead of folders.
pub(crate) fn device_namespace_prefix(prefix: &str) -> bool {
    after_double_separator(prefix).is_some_and(|(first, _)| first == ".")
}

/// Whether a link target is drive-relative (`C:foo`, `C:`): it depends on the
/// current folder of that drive, which differs per process, so it cannot be
/// resolved to one folder.
pub(crate) fn drive_relative_target(target: &str) -> bool {
    let mut chars = target.chars();
    match (chars.next(), chars.next(), chars.next()) {
        (Some(letter), Some(':'), third) if letter.is_ascii_alphabetic() => {
            !matches!(third, Some('\\' | '/'))
        }
        _ => false,
    }
}

/// The DOS device name a path prefix goes through (`C:`, `\\?\D:`,
/// `\\?\Volume{GUID}`), exactly as Windows opens it, if any. The decision is
/// on the kind of the prefix, and only these kinds are accepted: a drive
/// (`C:`), a verbatim drive (`\\?\C:`), a plain verbatim name
/// (`\\?\Volume{GUID}`: letters, digits, `_`, `-`, `{`, `}`, passed to the
/// object manager unchanged) and a UNC share (`\\server\share`,
/// `\\?\UNC\server\share`, the only kinds that name no DOS device and return
/// `Ok(None)`). Every other kind is refused, in particular any prefix that
/// starts with two separators and then `?` but is not spelled exactly
/// `\\?\` (Windows does not treat it as verbatim, so it would be queried
/// under another name), the device namespace (`\\.\`, also refused earlier
/// by callers), a drive-relative or otherwise malformed drive and an empty
/// name.
pub(crate) fn prefix_dos_device_name(prefix: &str) -> Result<Option<String>, String> {
    let refuse = |why: &str| Err(format!("the path prefix {prefix} {why}"));
    let Some((first, rest)) = after_double_separator(prefix) else {
        return if is_drive(prefix) {
            Ok(Some(prefix.to_owned()))
        } else {
            refuse("is not a drive, a verbatim name or a UNC share")
        };
    };
    if first == "?" {
        let Some(name) = prefix.strip_prefix("\\\\?\\") else {
            return refuse("mixes verbatim and forward slashes");
        };
        if let Some(share) = name
            .get(..4)
            .filter(|p| p.eq_ignore_ascii_case("UNC\\"))
            .and_then(|_| name.get(4..))
        {
            return if is_server_share(share) {
                Ok(None)
            } else {
                refuse("is not a UNC share")
            };
        }
        let plain = !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '{' | '}'));
        return if is_drive(name) || plain {
            Ok(Some(name.to_owned()))
        } else {
            refuse("names no plain DOS device")
        };
    }
    if first == "." {
        return refuse("names a device");
    }
    if is_server_share(&prefix[2..]) && !first.is_empty() && !rest.is_empty() {
        Ok(None)
    } else {
        refuse("is not a UNC share")
    }
}

fn is_drive(text: &str) -> bool {
    let mut chars = text.chars();
    matches!(
        (chars.next(), chars.next(), chars.next()),
        (Some(l), Some(':'), None) if l.is_ascii_alphabetic()
    )
}

/// `server<sep>share`, both non-empty, nothing after.
fn is_server_share(text: &str) -> bool {
    let mut parts = text.split(is_separator);
    matches!(
        (parts.next(), parts.next(), parts.next()),
        (Some(server), Some(share), None) if !server.is_empty() && !share.is_empty()
    )
}

/// Whether the DOS device target of a name (`QueryDosDevice`) is exactly a
/// local volume device (`\Device\HarddiskVolume3`). A `subst` drive
/// (`\??\C:\folder`), a mapped network drive (`\Device\LanmanRedirector\…`,
/// `\Device\Mup\…`), a folder below a volume device
/// (`\Device\HarddiskVolume3\folder`) and anything else is an alias whose real
/// folder is not the one the walk would judge.
pub(crate) fn drive_target_is_local_volume(target: &str) -> bool {
    const LOCAL: &str = "\\device\\harddiskvolume";
    target
        .get(..LOCAL.len())
        .filter(|p| p.eq_ignore_ascii_case(LOCAL))
        .and_then(|_| target.get(LOCAL.len()..))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}
