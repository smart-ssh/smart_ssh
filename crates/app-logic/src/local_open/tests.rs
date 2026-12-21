use super::*;

const ALL: [DesktopOs; 4] = [
    DesktopOs::Windows,
    DesktopOs::MacOs,
    DesktopOs::Linux,
    DesktopOs::Wsl,
];

#[test]
fn every_listed_type_is_a_program_type_on_its_system() {
    for os in ALL {
        for ext in program_types(os).iter().copied().flatten() {
            assert_eq!(
                program_type_on(os, &format!("file.{ext}")).as_deref(),
                Some(format!(".{ext}").as_str()),
                "{os:?} {ext}"
            );
        }
    }
}

#[test]
fn case_double_extensions_and_trailing_dots_or_spaces_do_not_hide_the_type() {
    let os = DesktopOs::Windows;
    for name in [
        "RUN.BAT",
        "Run.Cmd",
        "notes.txt.exe",
        "report.pdf.js",
        "setup.exe.",
        "setup.exe ",
        "setup.exe. . ",
        "link.LNK",
        "page.hta",
        "script.ps1",
        "tool.vbs",
        "a.exe:stream",
        "folder.{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
        "update.msu",
        "remote.RDP",
    ] {
        assert!(program_type_on(os, name).is_some(), "{name}");
    }
    assert_eq!(program_type_on(os, "Setup.EXE. ").as_deref(), Some(".exe"));
    for name in [
        "x.command",
        "Installer.PKG",
        "a.webloc",
        "s.terminal",
        "tool.py",
    ] {
        assert!(program_type_on(DesktopOs::MacOs, name).is_some(), "{name}");
    }
    for name in [
        "app.desktop",
        "tool.AppImage",
        "x.jar",
        "setup.exe",
        "run.BAT",
    ] {
        assert!(program_type_on(DesktopOs::Linux, name).is_some(), "{name}");
    }
}

#[test]
fn ordinary_text_and_config_files_still_open() {
    for os in ALL {
        for name in [
            "nginx.conf",
            "README.md",
            "notes.txt",
            "app.log",
            ".bashrc",
            ".env",
            "config.yaml",
            "data.json",
            "index.html",
            "style.css",
            "Makefile",
            "exe",
            "file.exe.txt",
            "",
            ".",
        ] {
            assert_eq!(program_type_on(os, name), None, "{os:?} {name}");
        }
    }
}

/// Scripts the desktop of that system would run stay closed there, while
/// they remain plain text elsewhere.
#[test]
fn script_types_follow_the_system() {
    assert!(program_type_on(DesktopOs::Windows, "deploy.sh").is_some());
    assert!(program_type_on(DesktopOs::Windows, "tool.py").is_some());
    assert_eq!(program_type_on(DesktopOs::MacOs, "deploy.sh"), None);
    assert_eq!(program_type_on(DesktopOs::Linux, "tool.py"), None);
    assert_eq!(program_type_on(DesktopOs::MacOs, "x.{abc}"), None);
}

/// Every part between stream colons counts, not only the first and the
/// whole name (`x.txt:y.lnk:$DATA` names a `.lnk` stream).
#[test]
fn every_stream_part_is_checked() {
    for name in [
        "x.txt:y.lnk:$DATA",
        "x.txt:y.exe",
        "a:b:c.bat",
        "x.txt:y.LNK:$DATA",
    ] {
        assert!(
            program_type_on(DesktopOs::Windows, name).is_some(),
            "{name}"
        );
    }
    assert_eq!(
        program_type_on(DesktopOs::Windows, "x.txt:y.lnk:$DATA").as_deref(),
        Some(".lnk")
    );
    assert_eq!(
        program_type_on(DesktopOs::Windows, "x.txt:Zone.Identifier:$DATA"),
        None
    );
}

/// Windows folds `ſ` to `S` and `ı` to `I`, macOS folds KELVIN SIGN to
/// `k`: an extension outside ASCII is a program type on every system.
#[test]
fn non_ascii_extensions_are_program_types_everywhere() {
    for os in ALL {
        for name in [
            "run.ſcr",
            "x.pıf",
            "a.ехе",
            "b.bat\u{301}",
            "x.p\u{212A}g",
            "x.wor\u{212A}flow",
        ] {
            assert!(program_type_on(os, name).is_some(), "{os:?} {name}");
        }
        assert_eq!(program_type_on(os, "über.txt"), None, "{os:?}");
    }
    assert_eq!(
        program_type_on(DesktopOs::MacOs, "x.P\u{212A}G").as_deref(),
        Some(".p\u{212A}g")
    );
}

/// Under WSL a file opens through the Windows shell, so both lists apply.
#[test]
fn wsl_applies_the_windows_and_the_linux_list() {
    for name in ["x.lnk", "a.ps1", "s.url", "app.desktop", "x.deb", "f.{abc}"] {
        assert!(program_type_on(DesktopOs::Wsl, name).is_some(), "{name}");
    }
    assert_eq!(program_type_on(DesktopOs::Linux, "a.ps1"), None);
    assert_eq!(program_type_on(DesktopOs::Linux, "f.{abc}"), None);
}

/// Scripts Wine could run but that are everyday text on Linux stay
/// content there.
#[test]
fn linux_keeps_everyday_scripts_as_content() {
    for name in ["a.js", "b.py", "c.sh"] {
        assert_eq!(program_type_on(DesktopOs::Linux, name), None, "{name}");
    }
}

#[test]
fn a_dotfile_is_its_own_key_and_other_names_use_the_last_extension() {
    let os = DesktopOs::Linux;
    let apps = serde_json::json!({".bashrc": "/usr/bin/editor", ".local": "/usr/bin/local-editor"});
    assert_eq!(
        configured_app_on(os, &apps, ".bashrc").as_deref(),
        Some("/usr/bin/editor")
    );
    assert_eq!(
        configured_app_on(os, &apps, ".BashRC").as_deref(),
        Some("/usr/bin/editor")
    );
    assert_eq!(
        configured_app_on(os, &apps, ".env.local").as_deref(),
        Some("/usr/bin/local-editor")
    );
    assert_eq!(configured_app_on(os, &apps, ".env"), None);
    assert_eq!(configured_app_on(os, &apps, "README"), None);
}

#[test]
fn configured_app_comes_from_the_stored_settings() {
    let apps = serde_json::json!({
        ".conf": "/usr/bin/editor",
        "JAR": " /opt/jar-editor ",
        ".bat": "",
        ".txt": 7,
    });
    let os = DesktopOs::Linux;
    assert_eq!(
        configured_app_on(os, &apps, "nginx.CONF").as_deref(),
        Some("/usr/bin/editor")
    );
    assert_eq!(
        configured_app_on(os, &apps, "run.jar").as_deref(),
        Some("/opt/jar-editor")
    );
    assert_eq!(configured_app_on(os, &apps, "run.bat"), None);
    assert_eq!(configured_app_on(os, &apps, "a.txt"), None);
    assert_eq!(configured_app_on(os, &apps, "Makefile"), None);
    assert_eq!(configured_app_on(os, &apps, ".txt"), None);
    assert_eq!(configured_app_on(os, &apps, "."), None);
    assert_eq!(
        configured_app_on(
            DesktopOs::Windows,
            &serde_json::json!({".bat": "C:/e.exe"}),
            "run.bat. "
        )
        .as_deref(),
        Some("C:/e.exe")
    );
    assert_eq!(
        configured_app_on(os, &serde_json::Value::Null, "a.conf"),
        None
    );
}

#[test]
fn types_added_from_the_browser_lists() {
    for (os, name) in [
        (DesktopOs::Windows, "a.mhtml"),
        (DesktopOs::Windows, "cert.PFX"),
        (DesktopOs::Windows, "x.vsix"),
        (DesktopOs::Windows, "db.accde"),
        (DesktopOs::MacOs, "x.pyc"),
        (DesktopOs::MacOs, "disk.sparseimage"),
        (DesktopOs::MacOs, "a.iso"),
        (DesktopOs::Linux, "repo.flatpakrepo"),
        (DesktopOs::Linux, "x.vbox-extpack"),
        (DesktopOs::Linux, "one.ymp"),
        (DesktopOs::Windows, "driver.inf"),
        (DesktopOs::Windows, "x.diagcfg"),
        (DesktopOs::Windows, "x.vsmacros"),
        (DesktopOs::Windows, "x.rgs"),
        (DesktopOs::MacOs, "a.configprofile"),
        (DesktopOs::MacOs, "a.provisionprofile"),
        (DesktopOs::MacOs, "a.cer"),
        (DesktopOs::MacOs, "a.keychain"),
        (DesktopOs::MacOs, "a.url"),
        (DesktopOs::MacOs, "a.wflow"),
        (DesktopOs::MacOs, "a.webarchive"),
        (DesktopOs::MacOs, "a.osax"),
        (DesktopOs::MacOs, "a.saver"),
        (DesktopOs::Linux, "a.hta"),
        (DesktopOs::Linux, "a.vbs"),
        (DesktopOs::Linux, "a.chm"),
        (DesktopOs::Linux, "a.reg"),
        (DesktopOs::Linux, "a.url"),
    ] {
        assert!(program_type_on(os, name).is_some(), "{os:?} {name}");
    }
}

#[cfg(windows)]
#[test]
fn mark_as_downloaded_writes_the_internet_zone() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("copy.txt");
    std::fs::write(&file, b"x").unwrap();
    mark_as_downloaded(&file).unwrap();
    let mut stream = file.as_os_str().to_owned();
    stream.push(":Zone.Identifier");
    let zone = std::fs::read_to_string(stream).unwrap();
    assert!(zone.contains("[ZoneTransfer]"), "{zone}");
    assert!(zone.contains("ZoneId=3"), "{zone}");
    assert_eq!(std::fs::read(&file).unwrap(), b"x");
}

#[cfg(target_os = "macos")]
#[test]
fn mark_as_downloaded_sets_the_quarantine_attribute() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("copy.txt");
    std::fs::write(&file, b"x").unwrap();
    mark_as_downloaded(&file).unwrap();
    let out = std::process::Command::new("/usr/bin/xattr")
        .args(["-p", "com.apple.quarantine"])
        .arg(&file)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let value = String::from_utf8(out.stdout).unwrap();
    assert!(value.starts_with("0081;"), "{value}");
    assert!(value.trim_end().ends_with(";Smart SSH;"), "{value}");
}

#[cfg(not(any(windows, target_os = "macos")))]
#[test]
fn mark_as_downloaded_is_a_no_op_elsewhere() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("copy.txt");
    std::fs::write(&file, b"x").unwrap();
    mark_as_downloaded(&file).unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), b"x");
}

#[test]
fn newly_listed_types_are_program_types_on_their_system() {
    for name in [
        "x.term", "a.dylib", "k.pem", "b.p7b", "b.p7c", "c.cert", "d.toast",
    ] {
        assert!(program_type_on(DesktopOs::MacOs, name).is_some(), "{name}");
    }
    for name in [
        "i.dmgpart",
        "r.rdp",
        "w.webbookmark",
        "n.networkConnect",
        "c.caction",
    ] {
        assert!(program_type_on(DesktopOs::MacOs, name).is_some(), "{name}");
    }
    for name in ["l.atloc", "z.xip"] {
        assert!(program_type_on(DesktopOs::MacOs, name).is_some(), "{name}");
    }
    for name in [
        "q.iqy", "s.slk", "d.dqy", "o.oqy", "r.rqy", "n.one", "c.ica",
    ] {
        for os in [DesktopOs::Windows, DesktopOs::Wsl] {
            assert!(program_type_on(os, name).is_some(), "{os:?} {name}");
        }
    }
    assert_eq!(program_type_on(DesktopOs::Linux, "n.one"), None);
}

#[test]
fn wsl_is_detected_by_either_interop_entry_or_the_kernel_release() {
    assert!(is_wsl_host(|n| n == "WSLInterop", None));
    assert!(is_wsl_host(|n| n == "WSLInterop-late", None));
    assert!(is_wsl_host(
        |_| false,
        Some("5.15.153.1-Microsoft-standard-WSL2\n")
    ));
    assert!(is_wsl_host(|_| false, Some("4.4.0-19041-microsoft")));
    assert!(!is_wsl_host(|_| false, Some("6.8.0-generic")));
    assert!(!is_wsl_host(|_| false, None));
}

#[test]
fn shells_interpreters_and_launchers_are_refused_as_a_program() {
    for program in [
        "/bin/sh",
        "/usr/bin/bash",
        "zsh",
        "/bin/dash",
        "/usr/bin/python3.12",
        "python",
        "python3",
        "/usr/bin/perl5.38.2",
        "ruby",
        "/usr/local/bin/node",
        "osascript",
        "/Applications/Utilities/Terminal.app",
        "/Applications/Utilities/Terminal.app/",
        "/Applications/iTerm.app",
        "C:\\Windows\\System32\\cmd.exe",
        "CMD.EXE",
        "cmd.exe ",
        "C:/Windows/System32/WindowsPowerShell/v1.0/powershell.exe",
        "pwsh.exe",
        "wscript.exe",
        "cscript",
        "C:\\Windows\\System32\\mshta.exe",
        "rundll32.exe",
        "regsvr32",
        // Pass the copy on to the default application.
        "xdg-open",
        "/usr/bin/gio",
        "open",
        "kde-open5",
        "exo-open",
        "wslview",
        "explorer.exe",
        // More interpreters, terminals, loaders.
        "php8.2",
        "lua5.4",
        "/usr/bin/java",
        "deno",
        "gnome-terminal",
        "/usr/bin/xterm",
        "alacritty",
        "/lib64/ld-linux-x86-64.so.2",
        "/usr/bin/wine",
        "sudo",
    ] {
        assert!(refused(program, &[]), "{program}");
    }
}

#[test]
fn a_bare_name_is_resolved_and_an_unresolvable_one_is_refused() {
    // Not found through the search path: refused, as the opener could not
    // start it either.
    assert!(refused("no-such-editor-7c1f", &[]));
    assert!(refused("/no/such/dir/editor", &[]));
}

/// Whether `accepted_program` refuses `program`.
fn refused(program: &str, dirs: &[&Path]) -> bool {
    accepted_program(program, dirs).is_none()
}

#[cfg(unix)]
fn write_executable(path: &Path, content: &[u8]) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, content).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
#[test]
fn an_ordinary_program_is_accepted_by_its_resolved_path_and_one_in_a_refused_folder_is_not() {
    let dir = tempfile::tempdir().unwrap();
    let editor = dir.path().join("my-editor");
    write_executable(&editor, b"\x7fELF....");
    let editor = editor.to_str().unwrap();
    let resolved = accepted_program_on(DesktopOs::Linux, editor, &[]).unwrap();
    assert_eq!(
        Path::new(&resolved),
        std::fs::canonicalize(editor).unwrap().as_path()
    );
    let other = tempfile::tempdir().unwrap();
    assert!(accepted_program_on(DesktopOs::Linux, editor, &[other.path()]).is_some());
    assert!(accepted_program_on(DesktopOs::Linux, editor, &[dir.path()]).is_none());
}

#[cfg(unix)]
#[test]
fn on_linux_a_non_executable_file_is_not_a_program() {
    let dir = tempfile::tempdir().unwrap();
    let plain = dir.path().join("data");
    std::fs::write(&plain, b"\x7fELF....").unwrap();
    let elf = dir.path().join("editor");
    write_executable(&elf, b"\x7fELF....");
    for (file, ok) in [(&plain, false), (&elf, true)] {
        assert_eq!(
            accepted_program_on(DesktopOs::Linux, file.to_str().unwrap(), &[]).is_some(),
            ok,
            "{file:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn on_linux_a_shell_wrapper_script_is_a_program() {
    let dir = tempfile::tempdir().unwrap();
    let shells = dir.path().join("shells");
    std::fs::create_dir(&shells).unwrap();
    write_executable(&shells.join("bash"), b"\x7fELF");
    let fake_shell = shells.join("bash");
    let mut cases: Vec<Vec<u8>> = vec![
        format!("#!{}\nexec editor \"$@\"\n", fake_shell.display()).into_bytes(),
        format!("#!\t{}\t\n", fake_shell.display()).into_bytes(),
    ];
    // The shells the common wrappers (VS Code, LibreOffice, Flatpak) name,
    // when this machine has them as listed shells.
    for (path, line) in [
        ("/bin/sh", &b"#!/bin/sh\nexec editor \"$@\"\n"[..]),
        ("/bin/bash", b"#!/bin/bash\n"),
        (
            "/usr/bin/bash",
            b"#!/usr/bin/env bash\nexec editor \"$@\"\n",
        ),
    ] {
        let listed = std::fs::canonicalize(path)
            .map(|r| WRAPPER_SHELLS.contains(&launcher_base_name(&r.to_string_lossy()).as_str()))
            .unwrap_or(false);
        let env_ok =
            !line.starts_with(b"#!/usr/bin/env") || std::fs::canonicalize("/usr/bin/env").is_ok();
        if listed && env_ok {
            cases.push(line.to_vec());
        }
    }
    assert!(!cases.is_empty());
    for (i, content) in cases.iter().enumerate() {
        let script = dir.path().join(format!("wrapper{i}"));
        write_executable(&script, content);
        assert!(
            accepted_program_on(DesktopOs::Linux, script.to_str().unwrap(), &[]).is_some(),
            "{:?}",
            String::from_utf8_lossy(content)
        );
    }
}

/// Only a listed shell (judged by the file it resolves to) or `env` plus one
/// bare shell name may run a script; every other form is refused.
#[cfg(unix)]
#[test]
fn on_linux_a_script_with_any_other_interpreter_line_is_not_a_program() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    write_executable(&bin.join("bash"), b"\x7fELF");
    write_executable(&bin.join("vendor-launcher"), b"\x7fELF");
    write_executable(&bin.join("nested"), b"#!/bin/sh\n");
    std::os::unix::fs::symlink(bin.join("vendor-launcher"), bin.join("sh")).unwrap();
    let nested_shell = bin.join("dash");
    write_executable(&nested_shell, b"#!/bin/sh\n");
    let bash = bin.join("bash");
    let mut cases: Vec<Vec<u8>> = vec![
        // Not a listed shell.
        format!("#!{}\n", bin.join("vendor-launcher").display()).into_bytes(),
        // A name that says shell but resolves to another program.
        format!("#!{}\n", bin.join("sh").display()).into_bytes(),
        // A shell that is itself a script.
        format!("#!{}\n", nested_shell.display()).into_bytes(),
        // A shell with an argument or more words.
        format!("#!{} -e\n", bash.display()).into_bytes(),
        format!("#!{} -c x\n", bash.display()).into_bytes(),
        // Relative interpreter, carriage return, other separators.
        b"#!bash\n".to_vec(),
        b"#!./bash\n".to_vec(),
        format!("#!{}\r\n", bash.display()).into_bytes(),
        format!("#!{}\x0b-e\n", bash.display()).into_bytes(),
        // `env` forms beyond one bare name.
        b"#!/usr/bin/env\n".to_vec(),
        b"#!/usr/bin/env bash -e\n".to_vec(),
        b"#!/usr/bin/env ../bin/bash\n".to_vec(),
        b"#!/usr/bin/env -S bash\n".to_vec(),
    ];
    // `env` followed by a bare name that is not a shell.
    cases.push(b"#!/usr/bin/env vendor-launcher\n".to_vec());
    // Two words whose first word is not `env`: the second word resolves to a
    // listed shell on the search path, only the `env` check refuses it.
    if let (Ok(first), Some(_)) = (std::fs::canonicalize("/bin/sh"), resolve_program("sh")) {
        cases.push(format!("#!{} sh\n", first.display()).into_bytes());
    }
    for (i, content) in cases.iter().enumerate() {
        let script = dir.path().join(format!("tool{i}"));
        write_executable(&script, content);
        assert!(
            accepted_program_on(DesktopOs::Linux, script.to_str().unwrap(), &[]).is_none(),
            "{:?}",
            String::from_utf8_lossy(content)
        );
    }
}

/// Scripts named neutrally so the name check does not refuse them: only the
/// `#!` rules can.
#[cfg(unix)]
#[test]
fn on_linux_a_script_run_by_a_listed_interpreter_is_not_a_program() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real");
    std::fs::create_dir(&real).unwrap();
    write_executable(&real.join("python3"), b"\x7fELF");
    // A neutral name that leads to a listed launcher.
    let link = dir.path().join("helper");
    std::os::unix::fs::symlink(real.join("python3"), &link).unwrap();
    let mut long = b"#!/bin/sh ".to_vec();
    long.extend(std::iter::repeat_n(b'x', 300));
    long.push(b'\n');
    for (i, content) in [
        b"#!/usr/bin/python3\nimport sys\n".to_vec(),
        b"#!/usr/bin/env python3\n".to_vec(),
        b"#!/usr/bin/env -S node --flag\n".to_vec(),
        b"#!/usr/bin/env -i bash\n".to_vec(),
        b"#!/usr/bin/env FOO=1 perl\n".to_vec(),
        b"#!/usr/bin/env \"bash\"\n".to_vec(),
        b"#!/usr/bin/env 'bash'\n".to_vec(),
        b"#!/usr/bin/env $SHELL\n".to_vec(),
        b"#!/usr/bin/env ba\\sh\n".to_vec(),
        b"#!/usr/bin/perl5.38.2 -w\n".to_vec(),
        b"#!/usr/bin/php8.2\n".to_vec(),
        format!("#!{}\n", link.display()).into_bytes(),
        b"#!/nonexistent/interpreter\n".to_vec(),
        b"#!/bin/sh".to_vec(),
        long,
        b"#!\n".to_vec(),
    ]
    .into_iter()
    .enumerate()
    {
        let script = dir.path().join(format!("tool{i}"));
        write_executable(&script, &content);
        assert!(
            accepted_program_on(DesktopOs::Linux, script.to_str().unwrap(), &[]).is_none(),
            "{:?}",
            String::from_utf8_lossy(&content)
        );
    }
}

#[test]
fn on_windows_only_exe_and_com_files_are_programs() {
    let dir = tempfile::tempdir().unwrap();
    for (name, ok) in [
        ("editor.exe", true),
        ("EDITOR.COM", true),
        ("run.bat", false),
        ("run.cmd", false),
        ("run.ps1", false),
        ("run.vbs", false),
        ("run.lnk", false),
        ("editor", false),
    ] {
        let file = dir.path().join(name);
        std::fs::write(&file, "x").unwrap();
        assert_eq!(
            accepted_program_on(DesktopOs::Windows, file.to_str().unwrap(), &[]).is_some(),
            ok,
            "{name}"
        );
    }
}

#[test]
fn on_macos_only_an_application_bundle_is_a_program() {
    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().join("Editor.app");
    std::fs::create_dir(&bundle).unwrap();
    let plain_dir = dir.path().join("Editor");
    std::fs::create_dir(&plain_dir).unwrap();
    let file = dir.path().join("tool.app.txt");
    std::fs::write(&file, "x").unwrap();
    let inner = bundle.join("Contents");
    std::fs::create_dir(&inner).unwrap();
    for (path, ok) in [
        (&bundle, true),
        (&plain_dir, false),
        (&file, false),
        (&inner, false),
    ] {
        assert_eq!(
            accepted_program_on(DesktopOs::MacOs, path.to_str().unwrap(), &[]).is_some(),
            ok,
            "{path:?}"
        );
    }
}

#[test]
fn a_program_that_passes_the_file_on_is_a_launcher() {
    for program in [
        "nautilus",
        "/usr/bin/dolphin",
        "Thunar",
        "pcmanfm-qt",
        "/System/Library/CoreServices/Finder.app",
        "/System/Applications/Automator.app",
        "/System/Applications/Shortcuts.app",
        "/Applications/Utilities/Script Editor.app",
        "/Applications/Alfred 5.app",
        "/Applications/Raycast.app",
        "crontab",
        "/usr/bin/tmux",
        "/usr/bin/ipython3",
        "C:\\Windows\\System32\\mmc.exe",
        "lksh",
        "oksh",
        "m4",
        "cmake",
        "jexec",
        "watch",
        "dc",
        "gjs",
        "mono",
        "ocaml",
        "jrunscript",
        "pkexec",
        "run0",
        "firejail",
        "pcwrun",
        "dex",
        "gdebi-gtk",
        "appimagelauncher",
        "py",
        "pyw.exe",
        "C:\\Program Files\\AutoHotkey\\AutoHotkey.exe",
        "AutoHotkey64.exe",
        "Tabby",
        "sakura",
        "terminology",
        "qterminal",
        "cool-retro-term",
        "WindowsTerminal.exe",
        "sensible-terminal",
        "xdg-terminal-exec",
        "/System/Library/CoreServices/Jar Launcher.app",
        "/Applications/Python 3.12/Python Launcher.app",
        "DiskImageMounter",
        "Keychain Access",
    ] {
        assert!(is_launcher_name(program), "{program}");
    }
}

#[test]
fn a_listed_name_with_a_version_suffix_is_a_launcher_but_an_editor_that_only_begins_like_one_is_not(
) {
    for name in [
        "python3.12",
        "/usr/bin/php8.2",
        "perl5.38.2",
        "lua5.4",
        "tclsh-8.6",
        "iTerm2.app",
        "pypy3",
        "/lib/ld-linux-x86-64.so.2",
        "/lib/ld-musl-aarch64.so.1",
        "wine-stable",
        "wine64",
        "php-cgi",
        "pythonw",
        "nodejs",
        "javaw.exe",
        "pwsh-preview",
        "powershell_ise.exe",
        "kde-open5",
        "busybox-static",
        "bash-static",
        "zsh-static",
        "/bin/sh.distrib",
        "perl5.38-x86_64-linux-gnu",
        // Only the architecture rule catches these: `bash` and `sh` are exact names.
        "bash-x86_64-linux-gnu",
        "/usr/bin/sh-aarch64-linux-musl",
        "zsh-armv7",
        "qemu-x86_64",
        // One row per architecture token family.
        "bash-amd64",
        "bash-x64",
        "bash-arm64",
        "bash-armhf",
        "bash-armel",
        "bash-armv7l",
        "bash-i686",
        "bash-ppc64le",
        "sh-riscv64",
        "sh-s390x",
        "sh-mips64el",
        "sh-loongarch64",
        "/usr/bin/python3-x86",
        "bash-x86_64_v2",
        // ISA/ABI/endianness spellings: refused like the plain name.
        "bash-armv7hl",
        "bash-armv7hnl",
        "bash-armv8a",
        "bash-armv7a",
        "bash-armv6hf",
        "bash-armv5tel",
        "bash-armhfp",
        "bash-aarch64be",
        "bash-arm64e",
        "bash-riscv64gc",
        "bash-riscv64imac",
        "bash-riscv32gc",
        "bash-mips64el",
        "bash-ppc64le",
        "/usr/bin/sh-powerpc64le-linux-gnu",
        "/usr/bin/luajit-2.1.0-beta3",
        "wish86t.exe",
        "tclsh86t",
        "rubyw",
        "php-win",
        "phpdbg",
        "nodemon",
        "wineconsole",
        "winedbg",
        "winefile",
        "/Applications/iTerm.app",
    ] {
        assert!(is_launcher_name(name), "{name}");
    }
    for name in [
        "phpstorm",
        "/opt/jetbrains/bin/rubymine",
        "pycharm",
        "webstorm64.exe",
        "idea",
        "nodepad",
        "javaeditor",
        "winedit",
        "luaformat",
        "perlbrew-editor",
        "gedit",
        "/Applications/PhpStorm.app",
        "cmake-gui",
        "monodevelop",
        "wishlist",
        "code-x86_64",
        "armadillo-editor",
        "editor-armor",
        "armadillo-editor",
        "code-amd64",
        "editor-arm64-gui",
        "editor-armv7hl-gui",
        "editor-riscv64gc-gui",
    ] {
        assert!(!is_launcher_name(name), "{name}");
    }
}

#[test]
fn every_listed_name_is_refused_with_every_architecture_spelling() {
    let archs = ARCHS;
    let continuations = [
        "",
        "a",
        "e",
        "hl",
        "hnl",
        "be",
        "gc",
        "imac",
        "imafdc",
        "gcv",
        "_v2",
        "-v7a",
        "eabi",
        "-v8a",
        "e1",
        "xyz",
        "-linux-gnu",
        "-linux-musl",
        "-unknown-linux-gnu",
        "lp64d",
        "g",
        "im",
        "imc",
    ];
    for name in LAUNCHER_PROGRAMS.iter().filter(|n| !n.contains('/')) {
        assert!(is_launcher_name(name), "{name}");
        for arch in archs {
            for cont in continuations {
                for form in [
                    format!("{name}-{arch}{cont}"),
                    format!("/usr/bin/{name}-{arch}{cont}"),
                    format!("/usr/bin/{name}-{arch}{cont}-linux-gnu"),
                    format!("{name}-{arch}{cont}.exe"),
                ] {
                    assert!(is_launcher_name(&form), "{form}");
                    assert!(is_launcher_name(&form.to_uppercase()), "{form}");
                }
            }
        }
    }
}

#[test]
fn ordinary_words_that_start_with_an_architecture_token_stay_accepted() {
    for name in ["armadillo-editor", "editor-armor", "editor-army"] {
        assert!(!is_launcher_name(name), "{name}");
    }
    // Cutting at the word would leave a listed name, so these are refused.
    for name in ["bash-armor", "sh-armadillo", "sh-army"] {
        assert!(is_launcher_name(name), "{name}");
    }
}

#[cfg(unix)]
#[test]
fn a_symlink_to_a_shell_is_refused_as_a_program() {
    let Ok(shell) = std::fs::canonicalize("/bin/sh") else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let link = dir.path().join("my-editor");
    std::os::unix::fs::symlink(shell, &link).unwrap();
    assert!(refused(link.to_str().unwrap(), &[]));
}

#[cfg(unix)]
#[test]
fn a_bare_name_is_resolved_through_the_search_path_to_the_file_it_leads_to() {
    let Ok(shell) = std::fs::canonicalize("/bin/sh") else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(&shell, dir.path().join("harmless-looking")).unwrap();
    let resolved = resolve_program_in("harmless-looking", vec![dir.path().to_path_buf()]);
    assert_eq!(resolved, Some(shell));
    assert!(is_launcher_name(&resolved.unwrap().to_string_lossy()));
    assert_eq!(
        resolve_program_in("missing", vec![dir.path().to_path_buf()]),
        None
    );
}

#[test]
fn extensions_the_mime_database_maps_to_listed_linux_types_are_program_types() {
    for name in [
        "a.kdelnk", "a.udeb", "a.ddeb", "a.dll", "a.cpl", "a.drv", "a.ocx", "a.sys", "a.efi",
        "a.lib", "a.xdgapp",
    ] {
        assert!(program_type_on(DesktopOs::Linux, name).is_some(), "{name}");
    }
}

#[test]
fn content_of_a_program_installer_or_desktop_entry_is_a_program_type() {
    let mut lnk = b"L\0\0\0\x01\x14\x02\0\0\0\0\0\xc0\0\0\0\0\0\0F".to_vec();
    lnk.extend_from_slice(b"rest");
    for head in [
        &b"\x7fELF\x02\x01\x01"[..],
        b"MZ\x90\x00",
        b"\xcf\xfa\xed\xfe\x07",
        b"!<arch>\ndebian-binary   ",
        b"\xed\xab\xee\xdb\x03",
        b"[Desktop Entry]\nName=x\nExec=sh\n",
        b"# note\r\n[Desktop Entry]\r\nExec=x",
        b"\xef\xbb\xbf  [DESKTOP ENTRY] \nExec=x",
        b"[InternetShortcut]\nURL=file:///x",
        &lnk,
    ] {
        assert!(program_type_by_content(head).is_some(), "{head:?}");
    }
}

#[test]
fn ordinary_and_empty_content_is_no_program_type() {
    for head in [
        &b""[..],
        b"README\n\nThis project...",
        b"all:\n\tcc -o x x.c\n",
        b"#!/bin/sh\necho hi\n",
        b"M",
        b"[section]\nkey=1\n",
    ] {
        assert_eq!(program_type_by_content(head), None, "{head:?}");
    }
}

#[test]
fn only_the_head_of_a_file_is_read_and_a_missing_file_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let big = dir.path().join("big");
    let mut data = vec![b'a'; 4096];
    data.extend_from_slice(b"\n[Desktop Entry]\n");
    std::fs::write(&big, &data).unwrap();
    assert_eq!(program_type_of_file_content(&big).unwrap(), None);
    let elf = dir.path().join("tool");
    std::fs::write(&elf, b"\x7fELF....").unwrap();
    assert!(program_type_of_file_content(&elf).unwrap().is_some());
    assert!(program_type_of_file_content(&dir.path().join("none")).is_err());
}
