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
    /// Linux under WSL: opening a file goes to the Windows shell, so the
    /// Windows rules apply as well as the Linux ones.
    Wsl,
}

impl DesktopOs {
    pub fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::MacOs
        } else if running_in_wsl() {
            Self::Wsl
        } else {
            Self::Linux
        }
    }
}

/// WSL sets `WSL_DISTRO_NAME` and registers the Windows interop handler
/// (`WSLInterop`, or `WSLInterop-late` on newer WSL2); its kernel release
/// names Microsoft.
fn running_in_wsl() -> bool {
    std::env::var_os("WSL_DISTRO_NAME").is_some()
        || is_wsl_host(
            |name| Path::new("/proc/sys/fs/binfmt_misc").join(name).exists(),
            std::fs::read_to_string("/proc/sys/kernel/osrelease")
                .ok()
                .as_deref(),
        )
}

/// WSL test on the host's facts: whether a binfmt_misc entry exists and the
/// kernel release string.
fn is_wsl_host(binfmt_entry_exists: impl Fn(&str) -> bool, osrelease: Option<&str>) -> bool {
    binfmt_entry_exists("WSLInterop")
        || binfmt_entry_exists("WSLInterop-late")
        || osrelease.is_some_and(|r| r.to_ascii_lowercase().contains("microsoft"))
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
    "inf", "diagcfg", "diagpkg", "xnk", "mad", "mag", "mas", "mau", "mav", "maw", "mdt",
    "mdw", "vsmacros", "ops", "prf", "grp", "hpj", "cnt", "chi", "u3p", "rgs",
    "iqy", "slk", "dqy", "oqy", "rqy", "one", "ica",
];

/// Extensions macOS runs, installs or follows when opened with the default
/// application.
#[rustfmt::skip]
const MACOS_PROGRAM_TYPES: &[&str] = &[
    "action", "app", "applescript", "command", "dmg", "fileloc", "inetloc",
    "jar", "mobileconfig", "mpkg", "pkg", "prefpane", "scpt", "scptd", "terminal", "tool",
    "webloc", "workflow", "py", "pyw", "jnlp", "shortcut", "afploc", "ftploc", "mailloc",
    "newsloc", "pyc", "pyo", "ipa", "img", "iso", "cdr", "sparseimage", "smi",
    "configprofile", "provisionprofile", "cer", "crt", "der", "p12", "pfx", "keychain",
    "url", "wflow", "webarchive", "safariextz", "crx", "definition", "osax", "saver",
    "term", "dylib", "pem", "p7b", "p7c", "cert", "toast", "dmgpart", "rdp", "webbookmark",
    "networkconnect", "caction", "atloc", "xip",
];

/// Extensions Linux desktops run, install or follow when opened with the
/// default application (Windows programs too: Wine registers itself for
/// them). Scripts that Wine could also run (`.js`, `.py`, `.sh`) are left
/// out: they are everyday text files to edit on Linux.
#[rustfmt::skip]
const LINUX_PROGRAM_TYPES: &[&str] = &[
    "appimage", "bin", "deb", "desktop", "flatpak", "flatpakref", "jar", "rpm", "run",
    "snap", "exe", "msi", "com", "bat", "cmd", "lnk", "scr", "pif", "jnlp",
    "flatpakrepo", "ymp", "vbox-extpack",
    "hta", "vbs", "vbe", "jse", "wsf", "wsh", "chm", "msp", "url", "reg",
    // Further extensions the shared MIME database maps to the types above:
    // desktop entries, Debian packages, Windows library and control-panel types.
    "kdelnk", "udeb", "ddeb", "dll", "cpl", "drv", "ocx", "sys", "efi",
];

fn program_types(os: DesktopOs) -> &'static [&'static [&'static str]] {
    match os {
        DesktopOs::Windows => &[WINDOWS_PROGRAM_TYPES],
        DesktopOs::MacOs => &[MACOS_PROGRAM_TYPES],
        DesktopOs::Linux => &[LINUX_PROGRAM_TYPES],
        DesktopOs::Wsl => &[LINUX_PROGRAM_TYPES, WINDOWS_PROGRAM_TYPES],
    }
}

fn is_program_extension(os: DesktopOs, ext: &str) -> bool {
    program_types(os).iter().any(|list| list.contains(&ext))
        // Systems fold case beyond ASCII (Windows `ſ` → `S`, macOS
        // KELVIN SIGN → `k`), which no list can follow.
        || !ext.is_ascii()
        // A class id as extension (`name.{…}`) lets the Windows shell pick
        // any registered handler.
        || (matches!(os, DesktopOs::Windows | DesktopOs::Wsl) && ext.starts_with('{'))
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
/// stream colons (`a.txt:b.lnk:$DATA`) is checked on its own too. An
/// extension with characters outside ASCII counts as a program type on
/// every system: their case folding goes beyond what a list can follow.
pub fn program_type_on(os: DesktopOs, file_name: &str) -> Option<String> {
    std::iter::once(file_name)
        .chain(file_name.split(':'))
        .find_map(|name| {
            extension(name)
                .filter(|ext| is_program_extension(os, ext))
                .map(|ext| format!(".{ext}"))
        })
}

/// The program the user set (Settings › Files) for the type of
/// `file_name`, looked up in `apps` (the stored `fileTypeDefaultApps`
/// object: extension with leading dot → program path). A program type is
/// looked up under the extension [`program_type_on`] reports; any other
/// file under its last extension, in lower case.
pub fn configured_app_on(
    os: DesktopOs,
    apps: &serde_json::Value,
    file_name: &str,
) -> Option<String> {
    let key = program_type_on(os, file_name).or_else(|| {
        let dot = file_name.rfind('.').filter(|&i| i > 0)?;
        Some(file_name[dot..].to_lowercase())
    })?;
    apps.as_object()?.iter().find_map(|(stored, program)| {
        let stored = stored.trim().to_lowercase();
        let stored = if stored.starts_with('.') {
            stored
        } else {
            format!(".{stored}")
        };
        let program = program.as_str()?.trim();
        (stored == key && !program.is_empty()).then(|| program.to_string())
    })
}

/// Programs that interpret, launch or hand on whatever they are given: set
/// as the program for a file type they would turn an edit copy into a
/// program run, or pass it on to the default application. Compared by file
/// name without directory, case, a launcher suffix and a trailing version
/// (`python3.12`, `php8.2`, `perl5.38.2`).
const LAUNCHER_PROGRAMS: &[&str] = &[
    // Shells.
    "sh",
    "bash",
    "zsh",
    "dash",
    "ash",
    "ksh",
    "mksh",
    "pdksh",
    "csh",
    "tcsh",
    "fish",
    "rbash",
    "yash",
    "elvish",
    "nu",
    "xonsh",
    "busybox",
    "toybox",
    "env",
    "sudo",
    "doas",
    "su",
    "nohup",
    "xargs",
    "exec",
    "command",
    "time",
    "nice",
    "setsid",
    "timeout",
    "flock",
    "script",
    // Interpreters and runtimes.
    "perl",
    "ruby",
    "irb",
    "node",
    "nodejs",
    "deno",
    "bun",
    "python",
    "pypy",
    "php",
    "lua",
    "luajit",
    "tclsh",
    "wish",
    "expect",
    "awk",
    "gawk",
    "mawk",
    "nawk",
    "java",
    "javaw",
    "jshell",
    "dotnet",
    "osascript",
    "jjs",
    "groovy",
    "scala",
    "kotlin",
    "julia",
    "rscript",
    "ghc",
    "runghc",
    "swift",
    "cscript",
    "wscript",
    "mshta",
    "powershell",
    "powershell_ise",
    "pwsh",
    "cmd",
    "wsl",
    "wine",
    "wine64",
    "wineserver",
    "msiexec",
    "rundll32",
    "regsvr32",
    "regsvr",
    "installutil",
    "regasm",
    "regsvcs",
    "msbuild",
    "cmstp",
    "bitsadmin",
    "certutil",
    "forfiles",
    "pcalua",
    "wmic",
    "conhost",
    "start",
    "explorer",
    "wt",
    "winrs",
    "schtasks",
    "at",
    // Terminal emulators: they run what they are given.
    "terminal",
    "xterm",
    "uxterm",
    "rxvt",
    "urxvt",
    "st",
    "alacritty",
    "kitty",
    "wezterm",
    "tilix",
    "terminator",
    "konsole",
    "foot",
    "ghostty",
    "guake",
    "yakuake",
    "lxterminal",
    "mate-terminal",
    "gnome-terminal",
    "xfce4-terminal",
    "x-terminal-emulator",
    "iterm",
    "iterm2",
    "hyper",
    "warp",
    // Dynamic loaders.
    "ld",
    "ld.so",
    "ld-linux",
    "dyld",
    "ld64",
    // Programs that pass the file on to the default application.
    "open",
    "xdg-open",
    "gio",
    "gvfs-open",
    "gnome-open",
    "kde-open",
    "kde-open5",
    "kde-open6",
    "kioclient",
    "kioclient5",
    "kioclient6",
    "exo-open",
    "mimeopen",
    "run-mailcap",
    "see",
    "sensible-browser",
    "x-www-browser",
    "www-browser",
    "wslview",
    "wsl-open",
    "xdg-email",
    "shellexecute",
    "cygstart",
];

/// Name prefixes of launchers that come in versions or variants
/// (`python3.12`, `iTerm2.app`, `ld-linux-x86-64.so.2`, `wine-stable`).
const LAUNCHER_PREFIXES: &[&str] = &[
    "python",
    "pypy",
    "iterm",
    "perl",
    "ruby",
    "php",
    "lua",
    "ld-linux",
    "ld.so",
    "ld-musl",
    "wine",
    "powershell",
    "pwsh",
    "node",
    "java",
    "tclsh",
    "kde-open",
    "kioclient",
    "busybox",
];

/// Lower-case last path part of `path` without a launcher suffix.
fn launcher_base_name(path: &str) -> String {
    let base = path
        .rsplit(['/', '\\'])
        .find(|p| !p.trim().is_empty())
        .unwrap_or("");
    // Windows drops trailing dots and spaces from names.
    let mut name = base.trim_end_matches(['.', ' ']).to_ascii_lowercase();
    for suffix in [".exe", ".com", ".bat", ".cmd", ".app"] {
        if let Some(stem) = name.strip_suffix(suffix) {
            name = stem.trim_end_matches(['.', ' ']).to_string();
            break;
        }
    }
    name
}

fn is_launcher_name(path: &str) -> bool {
    let name = launcher_base_name(path);
    // `python3.12`, `lua5.4`, `tclsh-8.6`: the name without its version.
    let unversioned = name
        .trim_end_matches(|c: char| c.is_ascii_digit() || matches!(c, '.' | '-' | '_'))
        .to_string();
    LAUNCHER_PROGRAMS.contains(&name.as_str())
        || LAUNCHER_PROGRAMS.contains(&unversioned.as_str())
        || LAUNCHER_PREFIXES.iter().any(|p| name.starts_with(p))
        // An application bundle further up the path (`X.app/Contents/MacOS/x`).
        || path
            .split(['/', '\\'])
            .filter(|part| part.to_ascii_lowercase().ends_with(".app"))
            .any(|part| {
                let bundle = launcher_base_name(part);
                LAUNCHER_PROGRAMS.contains(&bundle.as_str())
                    || LAUNCHER_PREFIXES.iter().any(|p| bundle.starts_with(p))
            })
}

/// The file the opener starts for `program`: a path as given, a bare name
/// through the search path (and, on macOS, the application folders), as the
/// opener does. `None` when nothing is found.
fn resolve_program(program: &str) -> Option<std::path::PathBuf> {
    let dirs = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    resolve_program_in(program, dirs)
}

/// [`resolve_program`] with the search path given.
fn resolve_program_in(
    program: &str,
    mut dirs: Vec<std::path::PathBuf>,
) -> Option<std::path::PathBuf> {
    if program.contains(['/', '\\']) {
        return std::fs::canonicalize(program).ok();
    }
    let mut names = vec![program.to_string()];
    if cfg!(windows) {
        let exts = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
        names.extend(
            exts.split(';')
                .filter(|e| !e.is_empty())
                .map(|e| format!("{program}{e}")),
        );
    }
    if cfg!(target_os = "macos") {
        dirs.extend(
            [
                "/Applications",
                "/System/Applications",
                "/Applications/Utilities",
            ]
            .map(std::path::PathBuf::from),
        );
        if let Some(home) = std::env::var_os("HOME") {
            dirs.push(std::path::PathBuf::from(home).join("Applications"));
        }
        names.push(format!("{program}.app"));
    }
    dirs.iter()
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
        .find_map(|candidate| std::fs::canonicalize(candidate).ok())
}

/// Whether `program` (a path or bare name set as the program for a file
/// type) may not be used as one: it is a shell, script interpreter,
/// terminal, loader or a program that hands the file to the default
/// application, it cannot be found, or it lies in one of `app_dirs` (the
/// app's own folders, where a program could be planted). The program is
/// resolved as the opener will start it and the file it leads to is judged
/// as well as the name that was set.
pub fn is_refused_program(program: &str, app_dirs: &[&Path]) -> bool {
    let program = program.trim();
    if is_launcher_name(program) {
        return true;
    }
    let Some(real) = resolve_program(program) else {
        return true;
    };
    is_launcher_name(&real.to_string_lossy())
        || app_dirs.iter().any(|dir| {
            let dir = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
            real.starts_with(dir)
        })
}

/// [`configured_app_on`] for the system this build runs on.
pub fn configured_app(apps: &serde_json::Value, file_name: &str) -> Option<String> {
    configured_app_on(DesktopOs::current(), apps, file_name)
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
