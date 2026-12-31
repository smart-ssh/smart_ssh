//! Spec-Reviewer-Fund (Spec 0054, Review des Gesamtpakets, ERHÖHTE
//! Priorität): Zip-Slip über servergelieferte Dateinamen beim
//! rekursiven Ordner-Download/"Lokal öffnen". `download_recursive`/
//! `download_entry_to`/`sftp_open_for_editing` rufen `safe_local_segment`
//! jetzt vor jedem `PathBuf::join(entry.name)` auf — diese Tests prüfen
//! nur die reine Funktion (`std::path::Path::join`s Verhalten bei
//! `..`-Segmenten/absoluten Pfaden ist dokumentiertes, stabiles
//! Standardbibliotheks-Verhalten, kein separat zu beweisender Teil).
use super::*;

#[test]
fn test_accepts_a_plain_file_name() {
    assert!(safe_local_segment("readme.md").is_ok());
    assert!(safe_local_segment("nginx.conf.smartssh-backup-123").is_ok());
}

#[test]
fn test_rejects_parent_directory_traversal() {
    assert!(safe_local_segment("..").is_err());
    assert!(safe_local_segment("../etc/passwd").is_err());
    assert!(safe_local_segment("../../.zshrc").is_err());
}

#[test]
fn test_rejects_current_directory_segment() {
    assert!(safe_local_segment(".").is_err());
}

#[test]
fn test_rejects_an_embedded_separator() {
    assert!(safe_local_segment("a/b").is_err());
}

#[test]
fn test_rejects_an_absolute_path() {
    assert!(safe_local_segment("/etc/passwd").is_err());
    assert!(safe_local_segment("/Users/u/.ssh/authorized_keys").is_err());
}

/// Spec 0054, Teil 4: unter Windows benennt ein `:` einen Datenstrom.
#[test]
fn test_rejects_a_colon_on_windows_only() {
    for name in ["x.txt:y.lnk:$DATA", "a:b", "notes.txt:Zone.Identifier"] {
        assert!(!is_safe_local_segment(name, true), "{name}");
        // On Windows `a:` is a drive prefix, so the plain path check alone
        // already refuses `a:b` there.
        #[cfg(not(windows))]
        assert!(is_safe_local_segment(name, false), "{name}");
    }
    assert!(is_safe_local_segment("readme.md", true));
    #[cfg(windows)]
    assert!(safe_local_segment("x.txt:y.lnk:$DATA").is_err());
}

#[test]
fn test_rejects_every_ascii_control_character_with_its_own_code() {
    for byte in (0u8..0x20).chain([0x7f]) {
        let name = format!("a{}b.txt", byte as char);
        let err = safe_local_segment(&name).unwrap_err();
        assert_eq!(err.code, Some("SFTP_FILE_NAME_CONTROL_CHAR"), "{byte:#x}");
    }
    assert!(safe_local_segment("a\u{85}b").is_err());
}

#[test]
fn test_accepts_ordinary_names() {
    for name in [
        "my file.txt",
        "Größe.md",
        "a.b.c.tar.gz",
        ".bashrc",
        "日本語.txt",
    ] {
        assert!(safe_local_segment(name).is_ok(), "{name}");
    }
}

#[test]
fn test_control_character_message_names_the_file_with_the_character_spelled_out() {
    let err = safe_local_segment("a\nb\u{1b}c.txt").unwrap_err();
    assert_eq!(
        err.message,
        "File name with a control character refused: 'a\\nb\\u{1b}c.txt'"
    );
}

const ENDING_IN_DOT_OR_SPACE: [&str; 8] = [
    "report.",
    "report ",
    "report...",
    "report   ",
    "report. ",
    "report .",
    "report . . ",
    ".env.",
];

/// Every device name, lower and upper case, bare, with one and two
/// extensions, with spaces before the extension, and the superscript digits.
fn device_names() -> Vec<String> {
    let mut devices: Vec<String> = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"]
        .map(String::from)
        .into();
    for port in ["COM", "LPT"] {
        for number in ["1", "2", "3", "4", "5", "6", "7", "8", "9", "¹", "²", "³"] {
            devices.push(format!("{port}{number}"));
        }
    }
    let mut names = Vec::new();
    for device in devices {
        let mixed = format!("{}{}", &device[..1], device[1..].to_lowercase());
        for spelled in [device.clone(), device.to_lowercase(), mixed] {
            for suffix in ["", ".txt", ".tar.gz", " .txt", "   .txt"] {
                names.push(format!("{spelled}{suffix}"));
            }
        }
    }
    names
}

#[test]
fn test_windows_refuses_names_ending_in_a_dot_or_space() {
    for name in ENDING_IN_DOT_OR_SPACE {
        assert!(!is_safe_local_segment(name, true), "{name:?}");
    }
}

/// Callers join the whole name, not the segment the path parser sees: a name
/// with a separator of either kind is refused, even where the parser would
/// drop it.
#[test]
fn test_windows_refuses_a_separator_of_either_kind() {
    for name in [
        "report./",
        "report/",
        "report/.",
        "NUL/",
        "report\\",
        "report.\\",
        "a\\b",
        "a\\nul",
        "x\\..\\y",
    ] {
        assert!(!is_safe_local_segment(name, true), "{name:?}");
    }
}

#[test]
fn test_windows_refuses_every_device_name() {
    for name in device_names() {
        assert!(!is_safe_local_segment(&name, true), "{name:?}");
    }
}

#[test]
fn test_windows_accepts_names_that_only_resemble_a_device() {
    for name in [
        "console.txt",
        "com10.txt",
        "null.txt",
        "lpt.txt",
        ".env",
        "a.b.c",
        "com",
        "com0",
        "xcon",
        "a.con",
        " con",
        "日本語.txt",
        "a日",
    ] {
        assert!(is_safe_local_segment(name, true), "{name:?}");
    }
}

#[test]
fn test_other_systems_accept_the_names_windows_refuses() {
    for name in ENDING_IN_DOT_OR_SPACE {
        assert!(is_safe_local_segment(name, false), "{name:?}");
    }
    for name in device_names() {
        assert!(is_safe_local_segment(&name, false), "{name:?}");
    }
}

#[test]
fn test_the_refusal_names_the_reason_on_windows() {
    let _windows = ForceWindowsNameRules::new();
    let err = safe_local_segment("nul.txt").unwrap_err();
    assert_eq!(err.code, Some("SFTP_UNSAFE_FILE_NAME"));
    assert_eq!(
        err.message,
        "Windows cannot store a file under this name: 'nul.txt'"
    );
}
