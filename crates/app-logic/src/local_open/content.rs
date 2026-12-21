//! Type of an edit copy from its first bytes, for names whose extension does
//! not say that the desktop would run, install or follow the file. The
//! signatures are the ones the shared MIME database uses (offset, range and
//! bytes) for the types of the Linux program list, so the content check
//! recognises what the desktop recognises, and a few more program formats.

use std::io::Read;
use std::path::Path;

use super::DesktopOs;

/// Bytes read from the start of a copy; covers the farthest signature
/// (offset 256 plus its length).
const HEAD_LEN: usize = 512;

/// `bytes` at any offset from `start` to `start + range` (inclusive), and,
/// when `also` is set, those bytes at their fixed offset as well (a nested
/// match of the MIME database).
struct Signature {
    start: usize,
    range: usize,
    bytes: &'static [u8],
    also: Option<(usize, &'static [u8])>,
    kind: &'static str,
}

const fn at(start: usize, range: usize, bytes: &'static [u8], kind: &'static str) -> Signature {
    Signature {
        start,
        range,
        bytes,
        also: None,
        kind,
    }
}

const fn at_and(
    bytes: &'static [u8],
    also: (usize, &'static [u8]),
    kind: &'static str,
) -> Signature {
    Signature {
        start: 0,
        range: 0,
        bytes,
        also: Some(also),
        kind,
    }
}

const SIGNATURES: &[Signature] = &[
    // Programs: ELF (an AppImage is an ELF file whose bytes 8 to 10 are
    // `AI` and the type; the ELF signature covers both), DOS/Windows/PE, Mach-O, Java class.
    at(0, 0, b"\x7fELF", "ELF program"),
    at(0, 0, b"MZ", "Windows program"),
    at(0, 0, b"\xfe\xed\xfa\xce", "Mach-O program"),
    at(0, 0, b"\xfe\xed\xfa\xcf", "Mach-O program"),
    at(0, 0, b"\xce\xfa\xed\xfe", "Mach-O program"),
    at(0, 0, b"\xcf\xfa\xed\xfe", "Mach-O program"),
    at(0, 0, b"\xca\xfe\xba\xbe", "Mach-O or Java program"),
    // Encoded Windows scripts (`.jse`, `.vbe`).
    at(0, 0, b"#@~^", "Windows script"),
    // Packages and installers: Debian, RPM, Flatpak bundle.
    at_and(b"!<arch>", (8, b"debian"), "Debian package"),
    at(0, 0, b"\xed\xab\xee\xdb", "RPM package"),
    at(0, 0, b"xdg-app\0\x01\0\x89\xe5", "Flatpak bundle"),
    at(0, 0, b"flatpak\0\x01\0\x89\xe5", "Flatpak bundle"),
    at(0, 256, b"[Flatpak Ref]", "Flatpak reference"),
    at(0, 256, b"[Flatpak Repo]", "Flatpak repository"),
    // Shortcuts and entries the desktop follows or starts.
    at(
        0,
        0,
        b"L\0\0\0\x01\x14\x02\0\0\0\0\0\xc0\0\0\0\0\0\0F",
        "Windows shortcut",
    ),
    at(0, 32, b"[Desktop Entry]", "desktop entry"),
    at(0, 0, b"[Desktop Action", "desktop entry"),
    at(0, 0, b"[KDE Desktop Entry]", "desktop entry"),
    at(0, 0, b"# Config File", "desktop entry"),
    at(0, 0, b"# KDE Config File", "desktop entry"),
    at(1, 0, b"InternetShortcut", "internet shortcut"),
    at(1, 0, b"DEFAULT", "internet shortcut"),
    at(11, 0, b"BASEURL=", "internet shortcut"),
    at(0, 256, b"<jnlp", "Java Web Start file"),
    // Registry files.
    at(0, 0, b"REGEDIT", "registry file"),
    at(
        0,
        0,
        b"Windows Registry Editor Version 5.00",
        "registry file",
    ),
    at(
        0,
        0,
        b"\xff\xfeW\0i\0n\0d\0o\0w\0s\0 \0R\0e\0g\0i\0s\0t\0r\0y\0 \0E\0d\0i\0t\0o\0r\0",
        "registry file",
    ),
];

/// Extensions the shared MIME database maps by name to a type that is no
/// program (checked against its glob rules, one entry per extension; an
/// extension it has no rule for is not listed). A name ending in one of them
/// is read as that type by the desktop, so its content is not looked at.
#[rustfmt::skip]
const ORDINARY_EXTENSIONS: &[&str] = &[
    "txt", "md", "markdown", "rst", "csv", "tsv", "json", "xml", "html",
    "htm", "xhtml", "css", "scss", "yaml", "yml", "toml", "log", "sql",
    "tex", "rtf", "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "ods", "odp",
    "png", "jpg", "jpeg", "gif", "bmp", "svg", "webp", "ico", "tif", "tiff", "mp3", "mp4",
    "mkv", "avi", "mov", "wav", "ogg", "flac", "webm", "zip", "tar", "gz", "tgz", "bz2", "xz",
    "zst", "7z", "rar", "c", "h", "cc", "cpp", "hpp", "rs", "go", "java", "kt", "ts",
    "tsx", "js", "mjs", "py", "rb", "php", "pl", "lua", "sh", "diff",
    "patch", "gradle", "pem", "key", "pub",
];

/// Description of the program type `head` (the first bytes of a file) has, or
/// `None` for anything else, including an empty head. A byte order mark in
/// front of a text signature is skipped as well.
fn program_type_by_content(head: &[u8]) -> Option<String> {
    let without_mark = head.strip_prefix(b"\xef\xbb\xbf");
    [Some(head), without_mark]
        .into_iter()
        .flatten()
        .find_map(|head| {
            SIGNATURES
                .iter()
                .find(|s| {
                    let found = |at: usize, bytes: &[u8]| {
                        head.get(at..at + bytes.len())
                            .is_some_and(|window| window == bytes)
                    };
                    (s.start..=s.start + s.range).any(|at| found(at, s.bytes))
                        && s.also.is_none_or(|(at, bytes)| found(at, bytes))
                })
                .map(|s| s.kind.to_string())
        })
}

/// [`program_type_by_content`] of the first bytes `reader` gives. Only the
/// head is read; a read error is returned, so the caller refuses.
fn program_type_of_reader(reader: impl Read) -> std::io::Result<Option<String>> {
    let mut head = Vec::with_capacity(HEAD_LEN);
    reader.take(HEAD_LEN as u64).read_to_end(&mut head)?;
    Ok(program_type_by_content(&head))
}

/// Whether the content check applies to `file_name` on `os`: Linux and WSL
/// only (the other systems decide by the name), and unless the name, as the
/// desktop reads it, ends in an extension of [`ORDINARY_EXTENSIONS`]. The
/// Linux desktop matches the raw name (a trailing dot or space, or a stream
/// colon, leaves the glob rules unmatched), not the Windows-style
/// normalisation of `super::extension`.
fn content_decides(os: DesktopOs, file_name: &str) -> bool {
    if !matches!(os, DesktopOs::Linux | DesktopOs::Wsl) {
        return false;
    }
    let lower = file_name.to_ascii_lowercase();
    !ORDINARY_EXTENSIONS.iter().any(|ext| {
        lower
            .strip_suffix(ext)
            .is_some_and(|rest| rest.ends_with('.'))
    })
}

/// Description of the program type of the edit copy `file_name` at `path` on
/// `os`: the name decides first; on Linux and WSL a name that does not end in an ordinary extension is
/// judged by the first bytes of the copy as well.
/// `None` for an ordinary file, also when the content type cannot be told. A
/// read error is returned: the caller refuses.
pub fn program_type_of_copy_on(
    os: DesktopOs,
    file_name: &str,
    path: &Path,
) -> std::io::Result<Option<String>> {
    if let Some(by_name) = super::program_type_on(os, file_name) {
        return Ok(Some(by_name));
    }
    if !content_decides(os, file_name) {
        return Ok(None);
    }
    program_type_of_reader(std::fs::File::open(path)?)
}

/// [`program_type_of_copy_on`] for the system this build runs on.
pub fn program_type_of_copy(file_name: &str, path: &Path) -> std::io::Result<Option<String>> {
    program_type_of_copy_on(DesktopOs::current(), file_name, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_of_every_program_type_the_desktop_detects_is_a_program_type() {
        let mut lnk = b"L\0\0\0\x01\x14\x02\0\0\0\0\0\xc0\0\0\0\0\0\0F".to_vec();
        lnk.extend_from_slice(b"rest");
        let mut late_entry = vec![b' '; 32];
        late_entry.extend_from_slice(b"[Desktop Entry]\n");
        let mut late_jnlp = vec![b'\n'; 256];
        late_jnlp.extend_from_slice(b"<jnlp spec=\"1\">");
        let utf16_reg: Vec<u8> = b"\xff\xfe"
            .iter()
            .copied()
            .chain(
                "Windows Registry Editor Version 5.00"
                    .bytes()
                    .flat_map(|b| [b, 0]),
            )
            .collect();
        for head in [
            &b"\x7fELF\x02\x01\x01"[..],
            b"MZ\x90\x00",
            b"\xcf\xfa\xed\xfe\x07",
            b"\xca\xfe\xba\xbe\0\0",
            b"!<arch>\ndebian-binary   ",
            b"\xed\xab\xee\xdb\x03",
            b"[Desktop Entry]\nName=x\nExec=sh\n",
            b"!<arch>xdebian",
            b"\xef\xbb\xbf[Desktop Entry]\nExec=x",
            &late_entry,
            b"[Desktop Action Gallery]\nExec=x",
            b"[KDE Desktop Entry]\nExec=x",
            b"# Config File\n",
            b"# KDE Config File\n",
            b"[InternetShortcut]\nURL=file:///x",
            b"[DEFAULT]\nBASEURL=x",
            b"[Flatpak Ref]\nName=x",
            b"\n\n[Flatpak Repo]\nUrl=x",
            b"xdg-app\0\x01\0\x89\xe5rest",
            b"flatpak\0\x01\0\x89\xe5rest",
            b"#@~^AAAA",
            b"REGEDIT4\r\n",
            b"Windows Registry Editor Version 5.00\r\n",
            &utf16_reg,
            &late_jnlp,
            &lnk,
        ] {
            assert!(program_type_by_content(head).is_some(), "{head:?}");
        }
    }

    #[test]
    fn ordinary_and_empty_content_is_no_program_type() {
        let mut too_late = vec![b' '; 33];
        too_late.extend_from_slice(b"[Desktop Entry]\n");
        for head in [
            &b""[..],
            b"README\n\nThis project...",
            b"all:\n\ttrue\n",
            b"#!/bin/sh\necho hi\n",
            b"M",
            b"!<arch>\n",
            b"!<arch>\ndebia",
            b"!<arch>\nother",
            b"[section]\nkey=1\n",
            &too_late,
        ] {
            assert_eq!(program_type_by_content(head), None, "{head:?}");
        }
    }

    #[test]
    fn only_the_head_of_a_file_is_read_and_a_failing_read_is_an_error() {
        struct Failing;
        impl Read for Failing {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("read failed"))
            }
        }
        let mut data = vec![b'a'; 4096];
        data.extend_from_slice(b"\n\x7fELF");
        assert_eq!(program_type_of_reader(&data[..]).unwrap(), None);
        assert!(program_type_of_reader(&b"\x7fELF...."[..])
            .unwrap()
            .is_some());
        assert!(program_type_of_reader(Failing).is_err());
    }

    #[test]
    fn the_content_decides_on_linux_and_wsl_for_names_without_an_ordinary_extension() {
        for os in [DesktopOs::Linux, DesktopOs::Wsl] {
            for name in [
                "tool",
                "tool.",
                ".bashrc",
                "data.unknownext",
                "a.b.unknownext",
                // No glob rule in the MIME database.
                "a.ini",
                "x.conf",
                "a.jsx",
                "a.env",
                // Raw name: trailing dot, space or stream colon.
                "a.csv.",
                "a.csv ",
                "a.csv:b",
            ] {
                assert!(content_decides(os, name), "{os:?} {name}");
            }
            for name in ["a.csv", "NOTES.MD", "x.tar.gz", "a.txt"] {
                assert!(!content_decides(os, name), "{os:?} {name}");
            }
        }
        for os in [DesktopOs::Windows, DesktopOs::MacOs] {
            assert!(!content_decides(os, "tool"), "{os:?}");
        }
    }

    #[test]
    fn program_type_of_copy_follows_the_name_then_the_content() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, bytes: &[u8]| {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            path
        };
        let of = |os, name: &str, bytes: &[u8]| {
            program_type_of_copy_on(os, name, &write(name, bytes)).unwrap()
        };
        let elf = &b"\x7fELF\x02"[..];
        let mz = &b"MZ\x90"[..];
        assert!(of(DesktopOs::Linux, "tool", elf).is_some());
        assert!(of(DesktopOs::Wsl, "x.unknownext", elf).is_some());
        // The name alone is enough, whatever the content.
        assert_eq!(
            of(DesktopOs::Linux, "x.exe", b"text").as_deref(),
            Some(".exe")
        );
        // Ordinary names are not judged by content.
        assert_eq!(of(DesktopOs::Linux, "data.csv", mz), None);
        assert_eq!(of(DesktopOs::Linux, "notes.md", b"[Desktop Entry]\n"), None);
        // Other systems decide by the name only.
        assert_eq!(of(DesktopOs::Windows, "tool", elf), None);
        assert_eq!(of(DesktopOs::MacOs, "tool", elf), None);
        // Ordinary content and an empty file open.
        for name in ["README", "Makefile", "empty"] {
            assert_eq!(of(DesktopOs::Linux, name, b""), None);
        }
        assert_eq!(of(DesktopOs::Linux, "README", b"Read me\n"), None);
        // A copy that cannot be read is an error.
        assert!(
            program_type_of_copy_on(DesktopOs::Linux, "tool", &dir.path().join("none")).is_err()
        );
        // A name that is decided by its extension is not read at all.
        assert_eq!(
            program_type_of_copy_on(DesktopOs::Linux, "a.csv", &dir.path().join("none")).unwrap(),
            None
        );
    }
}
