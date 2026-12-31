//! Issue #2271: a message dialog is built only in `native_dialog.rs` and
//! `startup_dialog.rs`. The ban is a clippy rule (`/clippy.toml`). The gate's
//! own clippy run can be silenced by an `allow`, a crate's `[lints]` table or
//! a nearer clippy config, so these tests do not rely on it: they run clippy
//! again with the two lints forced on, which no `allow`, lint table or clippy
//! config file can lower, both with the fixtures and without them, and check
//! that the gate's run reads the root config, or the one nested config that
//! repeats all of it, and the one workspace lint table. A build script could
//! still change clippy's settings for its own crate through the environment,
//! so the forced runs also fail when one sets a variable that configures
//! clippy.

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

/// Not canonicalized: it is the working directory of the nested cargo runs,
/// and canonicalizing changes its spelling on Windows (`\\?\`).
fn workspace_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
}

/// Proves that the ban reports what it should: the fixtures are compiled.
const WITH_FIXTURES: &[&str] = &[
    "--all-targets",
    "--features",
    "app-shell/dialog-ban-fixture",
];

/// Without the fixture feature code can be compiled that the run above never
/// sees: the gate's targets, and the library and binary targets alone (no test
/// targets, so no features that only dev-dependencies turn on).
const WITHOUT_FIXTURES: [&[&str]; 2] = [&["--all-targets"], &[]];

/// The variables configuring clippy that build scripts set for the compilation
/// of their crate (`cargo:rustc-env`), from cargo's JSON messages. Such a
/// variable (`CLIPPY_ARGS`, `CLIPPY_CONF_DIR`, ...) replaces what this file
/// passes to clippy. Windows ignores the case of variable names.
fn clippy_variables_set_by_build_scripts(messages: &[serde_json::Value]) -> Vec<String> {
    let mut set = Vec::new();
    for v in messages
        .iter()
        .filter(|v| v["reason"] == "build-script-executed")
    {
        for pair in v["env"].as_array().into_iter().flatten() {
            let name = pair[0].as_str().unwrap_or("");
            if name.to_ascii_uppercase().starts_with("CLIPPY_") {
                set.push(format!("{name} ({})", v["package_id"]));
            }
        }
    }
    set
}

/// Cargo's JSON messages from its stdout. Fails if a build script configured
/// clippy, because then the lints reported may not be the ones asked for.
fn cargo_messages(stdout: &str) -> Vec<serde_json::Value> {
    let messages: Vec<serde_json::Value> = stdout
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    let overridden = clippy_variables_set_by_build_scripts(&messages);
    assert!(
        overridden.is_empty(),
        "a build script configures clippy, so the ban may be off for its crate: {overridden:?}"
    );
    messages
}

/// File and line of everything either ban reports in the workspace, for one
/// selection of targets and features.
///
/// With `--all-targets` the selection is the gate's, so the dependencies it
/// has already checked are reused.
fn forced_clippy_hits(selection: &[&str]) -> Vec<(String, u64)> {
    let root = workspace_root();
    let mut command = Command::new(env!("CARGO"));
    command
        .args(["clippy", "--locked", "--message-format=json", "--workspace"])
        .args(selection)
        .arg("--");
    for lint in BANS {
        command.args(["--force-warn", lint]);
    }
    let output = command
        // The root config, whatever lies next to a crate.
        .env("CLIPPY_CONF_DIR", root)
        .current_dir(root)
        .output()
        .expect("cargo clippy runs");
    let messages = cargo_messages(&String::from_utf8_lossy(&output.stdout));
    // With JSON messages the compiler's errors are on stdout, not stderr.
    let errors: String = messages
        .iter()
        .filter(|v| v["message"]["level"] == "error")
        .filter_map(|v| v["message"]["rendered"].as_str())
        .collect();
    assert!(
        output.status.success(),
        "cargo clippy {selection:?} failed, so not every crate was checked:\n{errors}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut hits = Vec::new();
    for v in messages {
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

/// The hits outside the allowed files, by the whole path: a file that merely
/// has an allowed name is outside. Fails if an allowed file is not reported:
/// then the run did not check it, or spells paths differently, or its `allow`
/// applied.
fn outside_the_allowed_files(hits: &[(String, u64)]) -> Vec<&(String, u64)> {
    for allowed in ALLOWED {
        assert!(
            hits.iter().any(|(f, _)| f == allowed),
            "nothing reported in {allowed}: {hits:?}"
        );
    }
    hits.iter()
        .filter(|(f, _)| !ALLOWED.contains(&f.as_str()))
        .collect()
}

/// Every construction in the fixtures is reported, although most of them carry
/// an `allow` or `expect`, and nothing outside the two allowed files is, with
/// or without the fixtures.
#[test]
fn test_message_dialogs_are_built_only_in_the_allowed_files() {
    let hits = forced_clippy_hits(WITH_FIXTURES);
    let outside = outside_the_allowed_files(&hits);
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
    let others: Vec<_> = outside
        .iter()
        .filter(|(f, _)| !FIXTURES.contains(&f.as_str()))
        .collect();
    assert!(
        others.is_empty(),
        "message dialog built outside the allowed modules: {others:?}"
    );

    for selection in WITHOUT_FIXTURES {
        let hits = forced_clippy_hits(selection);
        let outside = outside_the_allowed_files(&hits);
        assert!(
            outside.is_empty(),
            "message dialog built outside the allowed modules (clippy {selection:?}): {outside:?}"
        );
    }
}

/// The message has the shape of cargo's `build-script-executed`.
#[test]
#[should_panic(expected = "a build script configures clippy")]
fn test_cargo_output_with_a_build_script_that_configures_clippy_is_rejected() {
    cargo_messages(
        r#"{"reason":"build-script-executed","package_id":"a","env":[["CLIPPY_ARGS",""]]}"#,
    );
}

#[test]
fn test_every_clippy_variable_of_a_build_script_is_found() {
    let message = |name: &str| {
        serde_json::json!({
            "reason": "build-script-executed",
            "package_id": "some-crate",
            "env": [["SOME_HASH", "abc"], [name, ""]],
        })
    };
    for name in [
        "CLIPPY_ARGS",
        "CLIPPY_CONF_DIR",
        "clippy_args",
        "CLIPPY_NEW",
    ] {
        assert_eq!(
            clippy_variables_set_by_build_scripts(&[message(name)]),
            [format!("{name} (\"some-crate\")")]
        );
    }
    assert!(clippy_variables_set_by_build_scripts(&[message("NOT_CLIPPY_ARGS")]).is_empty());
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

/// The one crate with a clippy config of its own (ADR 0176: its I/O bans).
const NESTED_CONFIG: &str = "crates/shell-syntax/clippy.toml";

/// What of the root clippy config `nested` lacks or changes: every setting has
/// to be there with the same value, and every entry of a list as it is.
fn missing_from_nested_config(root: &toml::Table, nested: &toml::Table) -> Vec<String> {
    let mut missing = Vec::new();
    for (key, value) in root {
        match (value, nested.get(key)) {
            (toml::Value::Array(entries), Some(toml::Value::Array(there))) => missing.extend(
                entries
                    .iter()
                    .filter(|entry| !there.contains(entry))
                    .map(|entry| format!("{key}: {entry}")),
            ),
            (_, there) if there == Some(value) => {}
            _ => missing.push(format!("{key} = {value}")),
        }
    }
    missing
}

/// Clippy takes the first `clippy.toml` or `.clippy.toml` from a crate's
/// directory upwards, so any but the root one replaces the ban there. Only
/// [`NESTED_CONFIG`] may exist, and it has to repeat the whole root config.
#[test]
fn test_the_only_nested_clippy_config_repeats_the_root_one() {
    let root = workspace_root().canonicalize().unwrap();
    assert!(root.join("clippy.toml").is_file());
    assert!(!root.join(".clippy.toml").exists());
    let nested = root.join(NESTED_CONFIG);
    for manifest in member_manifests() {
        let dir = manifest.parent().unwrap().canonicalize().unwrap();
        for ancestor in dir.ancestors().take_while(|a| *a != root) {
            for name in ["clippy.toml", ".clippy.toml"] {
                let config = ancestor.join(name);
                assert!(
                    config == nested || !config.exists(),
                    "{} hides the root one",
                    config.display()
                );
            }
        }
    }
    let table = |path: &Path| -> toml::Table {
        toml::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    };
    let missing = missing_from_nested_config(&table(&root.join("clippy.toml")), &table(&nested));
    assert!(
        missing.is_empty(),
        "{NESTED_CONFIG} weakens the root config: {missing:#?}"
    );
}

#[test]
fn test_a_nested_config_that_drops_or_changes_a_root_entry_is_reported() {
    let table = |text: &str| -> toml::Table { toml::from_str(text).unwrap() };
    let root = table("limit = 1\nflag = true\nbans = [{ path = \"a\" }, { path = \"b\" }]");
    let superset = table(
        "limit = 1\nflag = true\nextra = 2\nbans = [{ path = \"c\" }, { path = \"b\" }, { path = \"a\" }]",
    );
    assert!(missing_from_nested_config(&root, &superset).is_empty());
    for (nested, lacking) in [
        ("limit = 2\nflag = true\nbans = [{ path = \"a\" }, { path = \"b\" }]", "limit"),
        ("limit = 1\nbans = [{ path = \"a\" }, { path = \"b\" }]", "flag"),
        ("limit = 1\nflag = true\nbans = [{ path = \"a\" }]", "bans"),
        (
            "limit = 1\nflag = true\nbans = [{ path = \"a\" }, { path = \"b\", allow-invalid = true }]",
            "bans",
        ),
        ("limit = 1\nflag = true", "bans"),
    ] {
        let missing = missing_from_nested_config(&root, &table(nested));
        assert_eq!(missing.len(), 1, "{nested}: {missing:?}");
        assert!(missing[0].starts_with(lacking), "{nested}: {missing:?}");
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
