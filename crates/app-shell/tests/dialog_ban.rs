//! Issue #2271: a message dialog is built only in `native_dialog.rs` and
//! `startup_dialog.rs`. The ban is a clippy rule (`/clippy.toml`); these
//! tests show that a direct construction really fails clippy and that no
//! other source file silences the rule.

#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::Command;

const FIXTURE: &str = "dialog_ban_fixture.rs";
const ALLOWED_IN: [&str; 2] = ["native_dialog.rs", "startup_dialog.rs"];

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if path.is_dir() {
            if name != "target" && name != "node_modules" && name != ".git" {
                rust_files(&path, out);
            }
        } else if name.ends_with(".rs") || name == "Cargo.toml" || name == "clippy.toml" {
            out.push(path);
        }
    }
}

/// Every construction in the fixture is reported, and nothing else in the
/// crate is: clippy runs the way CI runs it, with the fixture compiled in.
#[test]
fn test_direct_message_dialog_construction_fails_clippy() {
    let output = Command::new(env!("CARGO"))
        .args([
            "clippy",
            "--locked",
            "--message-format=json",
            "-p",
            "app-shell",
            "--lib",
            "--features",
            "dialog-ban-fixture",
            "--",
            "-D",
            "warnings",
        ])
        .current_dir(workspace_root())
        .output()
        .expect("cargo clippy runs");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut hits: Vec<(String, String, u64)> = Vec::new();
    for line in stdout.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let Some(code) = v["message"]["code"]["code"].as_str() else {
            continue;
        };
        if !code.starts_with("clippy::disallowed_") {
            continue;
        }
        for span in v["message"]["spans"].as_array().into_iter().flatten() {
            if span["is_primary"].as_bool() == Some(true) {
                hits.push((
                    code.to_string(),
                    span["file_name"].as_str().unwrap_or("").to_string(),
                    span["line_start"].as_u64().unwrap_or(0),
                ));
            }
        }
    }
    let fixture_lines: Vec<(&str, u64)> = hits
        .iter()
        .filter(|(_, file, _)| file.ends_with(FIXTURE))
        .map(|(code, _, line)| (code.as_str(), *line))
        .collect();
    let source = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join(FIXTURE),
    )
    .unwrap();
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
            assert!(
                fixture_lines.iter().any(|(_, l)| *l == line),
                "clippy did not report fixture line {line}: {text}\nreported: {hits:?}"
            );
        }
    }
    let others: Vec<_> = hits
        .iter()
        .filter(|(_, f, _)| !f.ends_with(FIXTURE))
        .collect();
    assert!(
        others.is_empty(),
        "message dialog built outside the allowed modules: {others:?}"
    );
}

/// The rule is silenced only in the two allowed modules, and no source
/// names the lint or one of the common groups in a single-line `allow`/`expect`
/// (a multi-line attribute is not detected; the clippy test above is the
/// backstop for code that is compiled).
#[test]
fn test_no_other_source_allows_the_dialog_ban() {
    let mut files = Vec::new();
    rust_files(&workspace_root(), &mut files);
    assert!(files.len() > 50);
    for path in files {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if name == "dialog_ban.rs" {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        for (i, line) in text.lines().enumerate() {
            let t = line.trim_start();
            if t.starts_with("//") {
                continue;
            }
            let silences = [
                "disallowed_methods",
                "disallowed_types",
                "clippy::style",
                "clippy::all",
                "clippy::restriction",
            ]
            .iter()
            .any(|p| line.contains(p));
            if !silences {
                continue;
            }
            let is_allow =
                line.contains("allow(") || line.contains("expect(") || name == "Cargo.toml";
            if name == "Cargo.toml" || is_allow {
                assert!(
                    ALLOWED_IN.contains(&name.as_str()),
                    "{}:{} silences the message dialog ban: {line}",
                    path.display(),
                    i + 1
                );
            }
        }
    }
}
