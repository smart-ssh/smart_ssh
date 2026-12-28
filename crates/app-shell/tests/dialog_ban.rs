//! Issue #2271: a message dialog is built only in `native_dialog.rs` and
//! `startup_dialog.rs`. The ban is a clippy rule (`/clippy.toml`). The gate's
//! own clippy run can be silenced by an `allow`, a crate's `[lints]` table or
//! a nearer clippy config, so these tests do not rely on it: they run clippy
//! again with the two lints forced on, which nothing in the sources or
//! manifests can lower, and check that the gate's run reads the one root
//! config and the one workspace lint table.

#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::Command;

/// The only files that may build a message dialog, relative to the workspace
/// root.
const ALLOWED: [&str; 2] = [
    "crates/app-shell/src/native_dialog.rs",
    "crates/app-shell/src/startup_dialog.rs",
];

/// Compiled only with the feature `dialog-ban-fixture`. The second one has the
/// file name of an allowed module, at another path.
const FIXTURES: [&str; 2] = [
    "crates/app-shell/src/dialog_ban_fixture.rs",
    "crates/app-shell/src/dialog_ban_fixture/startup_dialog.rs",
];

const BANS: [&str; 2] = ["clippy::disallowed_methods", "clippy::disallowed_types"];

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

/// File and line of everything either ban reports in the workspace.
///
/// The target selection is the gate's (`--workspace --all-targets`), so the
/// dependencies it has already checked are reused.
fn forced_clippy_hits() -> Vec<(String, u64)> {
    let root = workspace_root();
    let mut command = Command::new(env!("CARGO"));
    command.args([
        "clippy",
        "--locked",
        "--message-format=json",
        "--workspace",
        "--all-targets",
        "--features",
        "app-shell/dialog-ban-fixture",
        "--",
    ]);
    for lint in BANS {
        command.args(["--force-warn", lint]);
    }
    let output = command
        // The root config, whatever lies next to a crate.
        .env("CLIPPY_CONF_DIR", &root)
        .current_dir(&root)
        .output()
        .expect("cargo clippy runs");
    assert!(
        output.status.success(),
        "cargo clippy failed, so not every crate was checked:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut hits = Vec::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let code = v["message"]["code"]["code"].as_str().unwrap_or("");
        if !BANS.contains(&code) {
            continue;
        }
        for span in v["message"]["spans"].as_array().into_iter().flatten() {
            if span["is_primary"].as_bool() == Some(true) {
                hits.push((
                    span["file_name"].as_str().unwrap().replace('\\', "/"),
                    span["line_start"].as_u64().unwrap(),
                ));
            }
        }
    }
    hits
}

/// Every construction in the fixtures is reported, although most of them carry
/// an `allow` or `expect`, and nothing outside the two allowed files is.
#[test]
fn test_message_dialogs_are_built_only_in_the_allowed_files() {
    let hits = forced_clippy_hits();
    // By the whole path: a file that merely has an allowed name is outside.
    let outside: Vec<_> = hits
        .iter()
        .filter(|(f, _)| !ALLOWED.contains(&f.as_str()))
        .collect();
    let mut constructions = 0;
    for fixture in FIXTURES {
        let source = std::fs::read_to_string(workspace_root().join(fixture)).unwrap();
        for (i, text) in source.lines().enumerate() {
            let line = i as u64 + 1;
            let constructs = [
                "app.dialog().message",
                "MessageDialogBuilder::new",
                "MessageDialog::new",
                "MessageDialog::default",
                "MessageDialog as Default",
            ]
            .iter()
            .any(|p| text.contains(p));
            if constructs {
                constructions += 1;
                assert!(
                    outside.iter().any(|(f, l)| f == fixture && *l == line),
                    "clippy did not report {fixture}:{line}: {text}\nreported: {hits:?}"
                );
            }
        }
    }
    assert!(constructions >= 10, "fixtures lost cases: {constructions}");
    // The allowed files are reported too: their `allow` does not apply here,
    // and the paths above are spelled the way clippy spells them.
    for allowed in ALLOWED {
        assert!(
            hits.iter().any(|(f, _)| f == allowed),
            "nothing reported in {allowed}: {hits:?}"
        );
    }
    let others: Vec<_> = outside
        .iter()
        .filter(|(f, _)| !FIXTURES.contains(&f.as_str()))
        .collect();
    assert!(
        others.is_empty(),
        "message dialog built outside the allowed modules: {others:?}"
    );
}

/// The manifests of all workspace members, as cargo sees them.
fn member_manifests() -> Vec<PathBuf> {
    let output = Command::new(env!("CARGO"))
        .args(["metadata", "--locked", "--no-deps", "--format-version=1"])
        .current_dir(workspace_root())
        .output()
        .expect("cargo metadata runs");
    assert!(output.status.success());
    let metadata: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let manifests: Vec<PathBuf> = metadata["packages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| PathBuf::from(p["manifest_path"].as_str().unwrap()))
        .collect();
    assert!(manifests.len() > 5);
    manifests
}

/// Clippy takes the first `clippy.toml` or `.clippy.toml` from a crate's
/// directory upwards, so any but the root one would replace the ban there.
#[test]
fn test_the_root_clippy_toml_is_the_only_one() {
    let root = workspace_root();
    assert!(root.join("clippy.toml").is_file());
    assert!(!root.join(".clippy.toml").exists());
    for manifest in member_manifests() {
        let dir = manifest.parent().unwrap().canonicalize().unwrap();
        for ancestor in dir.ancestors().take_while(|a| *a != root) {
            for name in ["clippy.toml", ".clippy.toml"] {
                let config = ancestor.join(name);
                assert!(!config.exists(), "{} hides the root one", config.display());
            }
        }
    }
}

/// A crate with its own `[lints]` table could allow the ban for all of its
/// code.
#[test]
fn test_every_member_inherits_exactly_the_workspace_lints() {
    let inherited: toml::Table = toml::from_str("workspace = true").unwrap();
    for manifest in member_manifests() {
        let text = std::fs::read_to_string(&manifest).unwrap();
        let parsed: toml::Table = toml::from_str(&text).unwrap();
        assert_eq!(
            parsed.get("lints").and_then(toml::Value::as_table),
            Some(&inherited),
            "{} must have `[lints] workspace = true` and nothing else",
            manifest.display()
        );
    }
}
