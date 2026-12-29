//! Spec 0054, part 4: no window may open local paths. Edit copies open
//! through the backend (`open_edit_copy`), which derives the type itself and
//! picks the program from the settings.

#![allow(clippy::unwrap_used)]

fn capability(raw: &str) -> serde_json::Value {
    serde_json::from_str(raw).expect("capability is valid JSON")
}

#[test]
fn webview_cannot_open_paths() {
    for (name, raw) in [
        ("default", include_str!("../capabilities/default.json")),
        ("mobile", include_str!("../capabilities/mobile.json")),
    ] {
        let cap = capability(raw);
        let permissions = cap["permissions"].as_array().unwrap();
        assert!(
            !permissions.iter().any(|p| {
                let id = p
                    .as_str()
                    .or_else(|| p["identifier"].as_str())
                    .unwrap_or("");
                id == "opener:allow-open-path"
            }),
            "{name}: {permissions:?}"
        );
    }
}

/// Issue #2271: message dialogs are shown only by the app's own command
/// (`confirm_native_dialog`). The webview must not hold the dialog plugin's
/// message permissions (`dialog:default` includes `allow-message`), or it
/// could show an unprotected dialog itself. Only the file picker is granted.
#[test]
fn webview_cannot_show_plugin_message_dialogs() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("capabilities");
    let mut seen = 0;
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        // Tauri also loads TOML files and sub-directories, which this test
        // does not read, so neither may appear.
        assert!(
            path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("json"),
            "only top-level JSON capability files: {path:?}"
        );
        seen += 1;
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let raw = std::fs::read_to_string(&path).unwrap();
        let raw = raw.as_str();
        let cap = capability(raw);
        // Tauri also reads a list of capabilities from one file (an array, or
        // an object with `capabilities`), which the checks below would not see.
        assert!(
            cap["identifier"].is_string() && cap.get("capabilities").is_none(),
            "{name}: one capability per file"
        );
        let ids: Vec<&str> = cap["permissions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| {
                p.as_str()
                    .or_else(|| p["identifier"].as_str())
                    .unwrap_or("")
            })
            .collect();
        for forbidden in [
            "dialog:default",
            "dialog:allow-message",
            "dialog:allow-ask",
            "dialog:allow-confirm",
        ] {
            assert!(!ids.contains(&forbidden), "{name}: {forbidden}");
        }
        assert!(
            !ids.iter()
                .any(|id| id.starts_with("dialog:") && *id != "dialog:allow-open"),
            "{name}: only dialog:allow-open may be granted: {ids:?}"
        );
    }
    assert!(seen >= 2, "capabilities not found in {dir:?}");
    // A capability written into the Tauri config would be loaded as well, so
    // there is one config file: no platform-specific one is merged into it.
    let configs: Vec<String> = std::fs::read_dir(env!("CARGO_MANIFEST_DIR"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.to_ascii_lowercase().starts_with("tauri."))
        .collect();
    assert_eq!(configs, ["tauri.conf.json"]);
    let config = capability(include_str!("../tauri.conf.json"));
    assert!(config["app"]["security"]["capabilities"].is_null());
}
