//! "Open locally" (Spec 0054, part 4): which edit copies the system's
//! default application may open, and the download mark on the copy. A file
//! from a server is content to edit, never a program to start: types the
//! desktop would run, install or follow (scripts, executables, shortcuts)
//! only open with an application the user set for that type.

use std::path::Path;

/// Desktop system whose default-application rules apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopOs {
    Windows,
    MacOs,
    Linux,
}

impl DesktopOs {
    pub fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            Self::Linux
        }
    }
}

/// Extensions the Windows shell runs, installs or follows when opened.
#[rustfmt::skip]
const WINDOWS_PROGRAM_TYPES: &[&str] = &[
    "ade", "adp", "app", "appref-ms", "application", "appx", "appxbundle", "bas", "bat",
    "bash", "chm", "cmd", "com", "cpl", "diagcab", "exe", "gadget", "hlp",
    "hta", "ins", "isp", "jar", "jnlp", "js", "jse", "library-ms", "lnk", "mcf",
    "mde", "msc", "msh", "msh1", "msh1xml", "msh2", "msh2xml", "mshxml", "msi", "msix",
    "msixbundle", "msp", "mst", "ocx", "pif", "pl", "ps1", "ps1xml", "ps2", "ps2xml",
    "psc1", "psc2", "psd1", "psm1", "py", "pyc", "pyo", "pyw", "pyz", "pyzw", "rb", "rbw",
    "reg", "scf", "scr", "sct", "search-ms", "settingcontent-ms", "sh", "shb", "shs",
    "url", "vb", "vbe", "vbs", "vhd", "vhdx", "website", "ws", "wsc", "wsf", "wsh", "xbap",
    "xll", "iso", "img", "msu", "appinstaller", "vsto", "rdp", "wsb", "theme", "themepack",
    "deskthemepack", "searchconnector-ms", "ahk", "au3", "tcl",
    "appcontent-ms", "its", "mht", "mhtml", "cer", "crt", "der", "p7b", "pfx", "p12",
    "sst", "ppkg", "vsix", "contact", "wab", "mcl", "accda", "accde", "accdr", "mda",
    "mdb", "mdz", "mam", "maq", "mar", "mat", "maf",
];

/// Extensions macOS runs, installs or follows when opened with the default
/// application.
#[rustfmt::skip]
const MACOS_PROGRAM_TYPES: &[&str] = &[
    "action", "app", "applescript", "command", "dmg", "fileloc", "inetloc",
    "jar", "mobileconfig", "mpkg", "pkg", "prefpane", "scpt", "scptd", "terminal", "tool",
    "webloc", "workflow", "py", "pyw", "jnlp", "shortcut", "afploc", "ftploc", "mailloc",
    "newsloc", "pyc", "pyo", "ipa", "img", "iso", "cdr", "sparseimage", "smi",
];

/// Extensions Linux desktops run, install or follow when opened with the
/// default application (Windows programs too: Wine registers itself for
/// them).
#[rustfmt::skip]
const LINUX_PROGRAM_TYPES: &[&str] = &[
    "appimage", "bin", "deb", "desktop", "flatpak", "flatpakref", "jar", "rpm", "run",
    "snap", "exe", "msi", "com", "bat", "cmd", "lnk", "scr", "pif", "jnlp",
    "flatpakrepo", "ymp", "vbox-extpack",
];

fn program_types(os: DesktopOs) -> &'static [&'static str] {
    match os {
        DesktopOs::Windows => WINDOWS_PROGRAM_TYPES,
        DesktopOs::MacOs => MACOS_PROGRAM_TYPES,
        DesktopOs::Linux => LINUX_PROGRAM_TYPES,
    }
}

/// Last extension of `name` as the desktop sees it: lower case, trailing
/// dots and spaces dropped (Windows drops them from file names).
fn extension(name: &str) -> Option<String> {
    let trimmed = name.trim_end_matches(['.', ' ']);
    let (_, ext) = trimmed.rsplit_once('.')?;
    (!ext.is_empty()).then(|| ext.to_ascii_lowercase())
}

/// `Some(".ext")` when a file called `file_name` would be run, installed or
/// followed by the default application of `os`; `None` for ordinary
/// content. Only the last extension counts (`notes.txt.exe` is a program),
/// case and trailing dots or spaces do not matter, and every part between
/// stream colons (`a.txt:b.lnk:$DATA`) is checked on its own too. On
/// Windows an extension with characters outside ASCII counts as a program
/// type: the shell folds case with rules (`ſ` → `S`, `ı` → `I`) that a
/// plain list cannot follow.
pub fn program_type_on(os: DesktopOs, file_name: &str) -> Option<String> {
    std::iter::once(file_name)
        .chain(file_name.split(':'))
        .find_map(|name| {
            extension(name)
                .filter(|ext| {
                    program_types(os).contains(&ext.as_str())
                        || (os == DesktopOs::Windows
                            // A class id as extension (`name.{…}`) lets the
                            // Windows shell pick any registered handler.
                            && (ext.starts_with('{') || !ext.is_ascii()))
                })
                .map(|ext| format!(".{ext}"))
        })
}

/// [`program_type_on`] for the system this build runs on.
pub fn program_type(file_name: &str) -> Option<String> {
    program_type_on(DesktopOs::current(), file_name)
}

/// Value of the macOS quarantine attribute: downloaded, by this app, now.
#[cfg(target_os = "macos")]
fn quarantine_value() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("0081;{now:08x};Smart SSH;")
}

/// Marks the local copy at `path` as downloaded from another computer, like
/// a browser does: `Zone.Identifier` (internet zone) on Windows,
/// `com.apple.quarantine` on macOS. The system then treats the copy with
/// the same caution as a download. Nothing on other systems.
pub fn mark_as_downloaded(path: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        let mut stream = path.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        std::fs::write(stream, "[ZoneTransfer]\r\nZoneId=3\r\n")
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStrExt;
        let c_path = std::ffi::CString::new(path.as_os_str().as_bytes())
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
        let value = quarantine_value();
        // SAFETY: `c_path` and the attribute name are valid NUL-terminated
        // strings and `value` a valid buffer of `value.len()` bytes; all
        // outlive the call, which only reads them.
        #[expect(unsafe_code, reason = "setxattr(2) for com.apple.quarantine")]
        let rc = unsafe {
            libc::setxattr(
                c_path.as_ptr(),
                c"com.apple.quarantine".as_ptr(),
                value.as_ptr().cast(),
                value.len(),
                0,
                0,
            )
        };
        if rc == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = path;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
