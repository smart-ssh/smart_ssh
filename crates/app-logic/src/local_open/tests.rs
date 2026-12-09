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
    assert_eq!(configured_app_on(os, &apps, ".conf"), None);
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
        assert!(is_refused_program(program, &[]), "{program}");
    }
}

#[test]
fn a_bare_name_is_resolved_and_an_unresolvable_one_is_refused() {
    // Not found through the search path: refused, as the opener could not
    // start it either.
    assert!(is_refused_program("no-such-editor-7c1f", &[]));
    assert!(is_refused_program("/no/such/dir/editor", &[]));
}

#[test]
fn an_ordinary_existing_program_is_accepted_and_one_in_an_app_folder_is_not() {
    let dir = tempfile::tempdir().unwrap();
    let editor = dir.path().join("my-editor");
    std::fs::write(&editor, "x").unwrap();
    let editor = editor.to_str().unwrap();
    assert!(!is_refused_program(editor, &[]));
    let other = tempfile::tempdir().unwrap();
    assert!(!is_refused_program(editor, &[other.path()]));
    assert!(is_refused_program(editor, &[dir.path()]));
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
    assert!(is_refused_program(link.to_str().unwrap(), &[]));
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
    ] {
        assert!(program_type_on(DesktopOs::Linux, name).is_some(), "{name}");
    }
}
