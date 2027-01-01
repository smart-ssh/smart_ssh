//! Names that Windows does not treat as an ordinary file or folder name. A
//! pure rule, so it runs, and is tested, on every host. The data directory
//! check (Spec 0115) and the file browser (Spec 0054, part 4) both use it.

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_reserved_component() {
        for bad in [
            "CON",
            "con",
            "NUL",
            "nul.txt",
            "Aux",
            "PRN",
            "COM1",
            "com9",
            "LPT1",
            "lpt9.x",
            "NUL ",
            "CONIN$",
            "CONOUT$",
            "COM\u{b9}",
            "LPT\u{b2}",
            "a::$INDEX_ALLOCATION",
            "x:$I30:$INDEX_ALLOCATION",
            "dir:stream",
        ] {
            assert!(reserved_component(bad), "{bad}");
        }
        for ok in [
            "data", "COM0", "COM10", "CONSOLE", "nulled", "LPT", "a.nul", "com",
        ] {
            assert!(!reserved_component(ok), "{ok}");
        }
    }
}
