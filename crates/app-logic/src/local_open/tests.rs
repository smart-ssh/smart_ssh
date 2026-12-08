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
