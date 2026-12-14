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
    "kdelnk", "udeb", "ddeb", "dll", "cpl", "drv", "ocx", "sys", "efi", "lib",
    // The Flatpak alias type.
    "xdgapp",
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
/// (`python3.12`, `php8.2`, `perl5.38.2`) and, for the families in
/// [`LAUNCHER_PREFIXES`], a non-letter continuation (`wine-stable`); a name
/// that only begins like a listed one (`phpstorm`) does not match.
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
    "watch",
    "pkexec",
    "run0",
    "firejail",
    "jexec",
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
    "ocaml",
    "mono",
    "gjs",
    "jrunscript",
    "m4",
    "dc",
    "cmake",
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
    "batch",
    "crontab",
    "anacron",
    "launchctl",
    "systemd-run",
    // Further shells, multiplexers and process wrappers.
    "ion",
    "oil",
    "osh",
    "ysh",
    "rc",
    "es",
    "scsh",
    "posh",
    "oksh",
    "lksh",
    "sash",
    "tmux",
    "screen",
    "dtach",
    "abduco",
    "nsenter",
    "unshare",
    "chroot",
    "strace",
    "ltrace",
    "gdb",
    "lldb",
    "valgrind",
    // Further interpreters and runtimes.
    "pythonw",
    "py",
    "pyw",
    "rubyw",
    "phpdbg",
    "nodemon",
    "ipython",
    "bpython",
    "jupyter",
    "tsx",
    "ts-node",
    "npx",
    "bunx",
    "raku",
    "rakudo",
    "guile",
    "racket",
    "sbcl",
    "clisp",
    "octave",
    "gnuplot",
    "elixir",
    "escript",
    "erl",
    "bb",
    "clj",
    "clojure",
    "dart",
    "crystal",
    "nim",
    "r",
    "jruby",
    "jython",
    "rhino",
    "javaws",
    "php-cgi",
    "pwsh-preview",
    "powershell-preview",
    "wine-stable",
    "wine-staging",
    "wine-development",
    "wine-preloader",
    "wine64-preloader",
    "wineconsole",
    "winedbg",
    "winefile",
    "busybox-static",
    // Windows programs that run scripts, installers or other programs.
    "mmc",
    "hh",
    "msxsl",
    "odbcconf",
    "presentationhost",
    "ftp",
    "netsh",
    "sc",
    "control",
    "runas",
    "wuauclt",
    "xwizard",
    "ieexec",
    "msdt",
    "scriptrunner",
    "runscripthelper",
    "pubprn",
    "te",
    "tracker",
    "mavinject",
    "diskshadow",
    "esentutl",
    "expand",
    "extrac32",
    "makecab",
    "dnscmd",
    "dfsvc",
    "infdefaultinstall",
    "syncappvpublishingserver",
    "autohotkey",
    "pcwrun",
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
    "tabby",
    "sakura",
    "terminology",
    "qterminal",
    "cool-retro-term",
    "windowsterminal",
    "sensible-terminal",
    "xdg-terminal-exec",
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
    "dex",
    "appimagelauncher",
    "gdebi-gtk",
    // File managers: they open the file with the default application.
    "nautilus",
    "nemo",
    "dolphin",
    "thunar",
    "pcmanfm",
    "pcmanfm-qt",
    "caja",
    "konqueror",
    "krusader",
    "doublecmd",
    "spacefm",
    "pantheon-files",
    "files",
    "finder",
    "xplorer2",
    "totalcmd",
    "totalcmd64",
    "q-dir",
    "ranger",
    "mc",
    "nnn",
    "lf",
    "yazi",
    // macOS launcher, automation and installer apps.
    "automator",
    "shortcuts",
    "shortcuts events",
    "script editor",
    "system events",
    "alfred",
    "raycast",
    "launchbar",
    "quicksilver",
    "keyboard maestro",
    "keyboard maestro engine",
    "bettertouchtool",
    "hammerspoon",
    "installer",
    "archive utility",
    "disk utility",
    "dropzone",
    "jar launcher",
    "python launcher",
    "diskimagemounter",
    "keychain access",
];

/// Name prefixes of launchers that come in versions or variants
/// (`python3.12`, `iTerm2.app`, `ld-linux-x86-64.so.2`, `wine-stable`). A name
/// matches when it is the prefix alone or the prefix followed by something
/// that is not a letter (`php8.2`, `wine64`, `php-cgi`), so ordinary editors
/// whose names merely begin like an interpreter (`phpstorm`, `rubymine`) stay
/// usable. Variants that continue with a letter are listed in
/// [`LAUNCHER_PROGRAMS`] (`pythonw`, `nodejs`, `javaw`).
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
    "wish",
    "qemu",
];

/// Whether `name` is `prefix` alone or `prefix` followed by a non-letter.
fn has_launcher_prefix(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix)
        .is_some_and(|rest| !rest.starts_with(|c: char| c.is_alphabetic()))
}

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

/// `name` without the build variants distributions append to a program
/// name: `-static` (`bash-static`), `.distrib` (`sh.distrib`) and an
/// architecture suffix (`perl5.38-x86_64-linux-gnu`), cut at the first
/// `-<arch>` segment. A segment is an architecture when it is a listed token
/// alone, followed by a non-letter (`arm64`, `x86_64_v2`) or by ISA/ABI
/// letters (`armv7hl`, `riscv64gc`, `aarch64be`), so
/// `code-x86_64-editor` is cut but `armadillo` or `-armor` is not.
fn without_build_suffix(name: &str) -> String {
    const ARCHS: &[&str] = &[
        "x86_64",
        "x86",
        "x64",
        "x32",
        "amd64",
        "aarch64",
        "arm64",
        "arm",
        "armv5",
        "armv5tel",
        "armv6",
        "armv6l",
        "armv7",
        "armv7l",
        "armv8",
        "armv8l",
        "armhf",
        "armel",
        "armeb",
        "i386",
        "i486",
        "i586",
        "i686",
        "riscv32",
        "riscv64",
        "ppc",
        "ppc64",
        "ppc64le",
        "powerpc",
        "powerpc64",
        "powerpc64le",
        "s390",
        "s390x",
        "mips",
        "mipsel",
        "mips64",
        "mips64el",
        "loongarch64",
        "sparc",
        "sparc64",
        "ia64",
    ];
    // ISA/ABI/endianness letters distributions append to an architecture
    // (`armv7hl`, `armv8a`, `aarch64be`, `riscv64gc`, `riscv64imac`).
    const ARCH_LETTERS: &[&str] = &[
        "hnl", "hfp", "imafdc", "imac", "ima", "hf", "hl", "el", "eb", "be", "le", "sf", "gc",
        "gcv", "a", "e", "l", "v",
    ];
    fn only_arch_letters(mut rest: &str) -> bool {
        while !rest.is_empty() {
            let Some(next) = ARCH_LETTERS.iter().find_map(|l| rest.strip_prefix(l)) else {
                return false;
            };
            rest = next;
        }
        true
    }
    let is_arch = |segment: &str| {
        ARCHS.iter().any(|arch| {
            segment.strip_prefix(arch).is_some_and(|rest| {
                let letters = rest
                    .split(|c: char| !c.is_alphabetic())
                    .next()
                    .unwrap_or("");
                !rest.starts_with(|c: char| c.is_alphabetic()) || only_arch_letters(letters)
            })
        })
    };
    let mut cut = name.len();
    for (i, _) in name.match_indices('-') {
        let segment = name[i + 1..].split(['-', '.']).next().unwrap_or("");
        if is_arch(segment) {
            cut = i;
            break;
        }
    }
    let name = &name[..cut];
    let name = name.strip_suffix("-static").unwrap_or(name);
    name.strip_suffix(".distrib").unwrap_or(name).to_string()
}

/// Whether the file name in `path`, or an application bundle further up the
/// path, is a listed launcher.
fn is_launcher_name(path: &str) -> bool {
    let listed = |name: &str| {
        let name = without_build_suffix(name);
        let name = name.as_str();
        // `python3.12`, `lua5.4`, `tclsh-8.6`, `Alfred 5`, `luajit-2.1.0-beta3`:
        // the listed name plus a version suffix, also a pre-release one.
        let mut unversioned = name;
        loop {
            unversioned = unversioned.trim_end_matches(|c: char| {
                c.is_ascii_digit() || matches!(c, '.' | '-' | '_' | ' ')
            });
            match ["alpha", "beta", "rc", "pre"]
                .iter()
                .find_map(|tag| unversioned.strip_suffix(tag))
            {
                Some(rest) if rest.ends_with(['.', '-', '_']) => unversioned = rest,
                _ => break,
            }
        }
        LAUNCHER_PROGRAMS.contains(&name)
            || LAUNCHER_PROGRAMS.contains(&unversioned)
            || LAUNCHER_PREFIXES
                .iter()
                .any(|p| has_launcher_prefix(name, p))
    };
    listed(&launcher_base_name(path))
        // An application bundle further up the path (`X.app/Contents/MacOS/x`).
        || path
            .split(['/', '\\'])
            .filter(|part| part.to_ascii_lowercase().ends_with(".app"))
            .any(|part| listed(&launcher_base_name(part)))
}

/// The file `program` leads to: a path as given, a bare name through the
/// search path. On Windows a bare name is tried with the `PATHEXT`
/// extensions, on macOS also as an application in the application folders.
/// This is this app's own lookup; the opener is given the result, not the
/// raw setting, so it does not resolve the name again by rules of its own.
/// `None` when nothing is found.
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

/// Whether the file `real` (resolved, existing) is the kind of program that
/// may be set for a file type on `os`: on Windows an `.exe` or `.com` file
/// (no batch file, script or shortcut), on macOS an application bundle
/// (`.app`), on Linux an executable file that is not a script run by a
/// listed launcher (see [`is_native_executable`]). Under WSL a program of
/// either kind.
fn is_program_file(os: DesktopOs, real: &Path) -> bool {
    match os {
        DesktopOs::Windows => is_windows_program(real),
        DesktopOs::MacOs => is_app_bundle(real),
        DesktopOs::Linux => is_native_executable(real),
        DesktopOs::Wsl => is_native_executable(real) || is_windows_program(real),
    }
}

fn is_windows_program(real: &Path) -> bool {
    real.is_file()
        && real
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "exe" | "com"))
}

fn is_app_bundle(real: &Path) -> bool {
    real.is_dir()
        && real
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("app"))
}

/// Shells that may run a wrapper script (the launchers of VS Code, LibreOffice
/// or Flatpak apps are shell scripts that pass their arguments on to the real
/// program). Every other `#!` interpreter is refused.
const WRAPPER_SHELLS: &[&str] = &["sh", "bash", "dash", "ash", "zsh", "ksh", "mksh"];

/// Whether `real` (resolved) is a listed shell that is a program of its own,
/// not itself a `#!` script. Judged by the file's name, not the name it was
/// reached by.
fn is_wrapper_shell_file(real: &Path) -> bool {
    use std::io::Read;
    if !WRAPPER_SHELLS.contains(&launcher_base_name(&real.to_string_lossy()).as_str()) {
        return false;
    }
    let Ok(mut file) = std::fs::File::open(real) else {
        return false;
    };
    let mut head = [0u8; 2];
    file.read_exact(&mut head).is_ok() && head != *b"#!"
}

/// Whether a `#!` line (without its newline) names a shell to run a wrapper
/// script. The line is read as raw bytes split on space and tab. Accepted are
/// exactly two forms, everything else is refused:
/// - an absolute path that resolves to a listed shell, and nothing more;
/// - an absolute path that resolves to `env`, plus exactly one bare word
///   (no path, no option, no `NAME=value`) that the search path resolves to a
///   listed shell.
fn is_accepted_shebang(line: &[u8]) -> bool {
    let words: Vec<&[u8]> = line
        .split(|b| matches!(b, b' ' | b'\t'))
        .filter(|w| !w.is_empty())
        .collect();
    let Some(first) = words.first().and_then(|w| std::str::from_utf8(w).ok()) else {
        return false;
    };
    if !first.starts_with('/') {
        return false;
    }
    let Ok(real) = std::fs::canonicalize(first) else {
        return false;
    };
    match words.len() {
        1 => is_wrapper_shell_file(&real),
        2 => {
            if launcher_base_name(&real.to_string_lossy()) != "env" {
                return false;
            }
            let Ok(name) = std::str::from_utf8(words[1]) else {
                return false;
            };
            if name.starts_with('-')
                || name.contains(|c: char| {
                    !(c.is_ascii_alphanumeric() || matches!(c, '_' | '+' | '.'))
                })
            {
                return false;
            }
            resolve_program(name).is_some_and(|shell| is_wrapper_shell_file(&shell))
        }
        _ => false,
    }
}

/// An executable regular file. A script (`#!` line) counts only when its
/// interpreter line passes [`is_accepted_shebang`]: a wrapper script is an
/// ordinary program, but a script run by `python`, `perl`, `node` or any other
/// non-shell interpreter hands the copy to that interpreter.
fn is_native_executable(real: &Path) -> bool {
    use std::io::{BufRead, BufReader, Read};
    let Ok(meta) = std::fs::metadata(real) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 == 0 {
            return false;
        }
    }
    if !meta.is_file() {
        return false;
    }
    let Ok(file) = std::fs::File::open(real) else {
        return false;
    };
    let mut reader = BufReader::new(file);
    let mut head = [0u8; 2];
    if reader.read_exact(&mut head).is_err() {
        return false;
    }
    if head != *b"#!" {
        return true;
    }
    let mut line = Vec::new();
    // The kernel reads 256 bytes including `#!`; a line without its newline
    // in that window is cut off, so what it runs cannot be judged.
    if reader.take(254).read_until(b'\n', &mut line).is_err() || line.last() != Some(&b'\n') {
        return false;
    }
    line.pop();
    is_accepted_shebang(&line)
}

/// Value the opener is given for a program the user set for a file type, or
/// `None` when `program` (a path or bare name) may not be used as one. It is
/// refused when it is a shell, script interpreter, terminal, loader,
/// scheduler or a program that hands the file to the default application
/// (file managers, launcher apps); when it cannot be found; when the file it
/// leads to is not a program of the kind [`is_program_file`] describes; or
/// when it lies in one of `refused_dirs` (the app's own folders and the
/// download folder, where a program could be planted).
///
/// The name that was set and the file it resolves to are both judged, and the
/// resolved path is what the caller must pass on: the opener would otherwise
/// resolve the raw setting by its own rules on Windows and macOS. This is a
/// deny list and cannot be complete: a program that is not listed and runs
/// what it is given is not caught (see THREAT-MODEL.md).
pub fn accepted_program(program: &str, refused_dirs: &[&Path]) -> Option<String> {
    accepted_program_on(DesktopOs::current(), program, refused_dirs)
}

/// [`accepted_program`] for `os`.
fn accepted_program_on(os: DesktopOs, program: &str, refused_dirs: &[&Path]) -> Option<String> {
    let program = program.trim();
    if is_launcher_name(program) {
        return None;
    }
    let real = resolve_program(program)?;
    if is_launcher_name(&real.to_string_lossy())
        || !is_program_file(os, &real)
        || refused_dirs.iter().any(|dir| {
            let dir = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
            real.starts_with(dir)
        })
    {
        return None;
    }
    Some(without_verbatim_prefix(&real))
}

/// `path` as a string without the `\\?\` prefix `canonicalize` adds on
/// Windows, which the shell does not take for a program.
fn without_verbatim_prefix(path: &Path) -> String {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => rest.to_string(),
        _ => text.into_owned(),
    }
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
