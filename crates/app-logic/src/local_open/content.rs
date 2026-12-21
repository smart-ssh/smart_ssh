//! Type of an edit copy from its first bytes, for names whose extension does
//! not say that the desktop would run, install or follow the file.

use std::io::Read;
use std::path::Path;

/// Bytes read from the start of a copy; enough for every signature below.
const HEAD_LEN: usize = 512;

const SIGNATURES: &[(&[u8], &str)] = &[
    (b"\x7fELF", "ELF program"),
    (b"MZ", "Windows program"),
    (b"\xfe\xed\xfa\xce", "Mach-O program"),
    (b"\xfe\xed\xfa\xcf", "Mach-O program"),
    (b"\xce\xfa\xed\xfe", "Mach-O program"),
    (b"\xcf\xfa\xed\xfe", "Mach-O program"),
    (b"\xca\xfe\xba\xbe", "Mach-O or Java program"),
    (b"!<arch>\ndebian", "Debian package"),
    (b"\xed\xab\xee\xdb", "RPM package"),
    (
        b"L\0\0\0\x01\x14\x02\0\0\0\0\0\xc0\0\0\0\0\0\0F",
        "Windows shortcut",
    ),
];

/// Lines that make a text file a desktop entry or an internet shortcut.
const SECTION_LINES: &[(&str, &str)] = &[
    ("[desktop entry]", "desktop entry"),
    ("[internetshortcut]", "internet shortcut"),
];

/// Description of the program type `head` (the first bytes of a file) has, or
/// `None` for anything else, including an empty head.
pub fn program_type_by_content(head: &[u8]) -> Option<String> {
    if let Some((_, kind)) = SIGNATURES.iter().find(|(magic, _)| head.starts_with(magic)) {
        return Some((*kind).to_string());
    }
    let text = head.strip_prefix(b"\xef\xbb\xbf").unwrap_or(head);
    text.split(|b| matches!(b, b'\n' | b'\r')).find_map(|line| {
        let line = std::str::from_utf8(line).ok()?.trim().to_ascii_lowercase();
        SECTION_LINES
            .iter()
            .find(|(section, _)| *section == line)
            .map(|(_, kind)| (*kind).to_string())
    })
}

/// [`program_type_by_content`] of the first bytes of the file at `path`. Only
/// the head is read. A read error is returned, so the caller refuses.
pub fn program_type_of_file_content(path: &Path) -> std::io::Result<Option<String>> {
    let mut head = Vec::with_capacity(HEAD_LEN);
    std::fs::File::open(path)?
        .take(HEAD_LEN as u64)
        .read_to_end(&mut head)?;
    Ok(program_type_by_content(&head))
}
