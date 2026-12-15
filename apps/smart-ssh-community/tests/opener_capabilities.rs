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
