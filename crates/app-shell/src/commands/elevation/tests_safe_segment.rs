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
