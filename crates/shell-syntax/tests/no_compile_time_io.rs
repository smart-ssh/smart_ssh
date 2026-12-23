//! Source guard for ADR 0176. The clippy lints in `clippy.toml` do not see a
//! compile-time file or environment macro that sits inside another built-in
//! macro which expands its arguments eagerly (`concat!(env!("X"), "y")`), and
//! `concat!` itself cannot be listed because `proptest!` expands to it. So the
//! crate's own sources may not name these macros at all.

#![allow(
    clippy::disallowed_methods,
    clippy::disallowed_macros,
    reason = "this guard reads the crate's own sources (ADR 0176)"
)]

use std::path::{Path, PathBuf};

const MACROS: [&str; 5] = [
    "include_str",
    "include_bytes",
    "include",
    "env",
    "option_env",
];

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("read the source directory") {
        let path = entry.expect("read a directory entry").path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Byte offsets of `name!` (optionally `name !`) used as a macro call.
fn names_macro(source: &str, name: &str) -> bool {
    source.match_indices(name).any(|(at, _)| {
        let before_ok = source[..at]
            .chars()
            .next_back()
            .is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
        let after = source[at + name.len()..].trim_start();
        before_ok && after.starts_with('!') && !after.starts_with("!=")
    })
}

fn offenders(sources: &[(&str, &str)]) -> Vec<String> {
    let mut found = Vec::new();
    for (label, source) in sources {
        for name in MACROS {
            if names_macro(source, name) {
                found.push(format!("{label}: {name}!"));
            }
        }
    }
    found
}

#[test]
fn detects_nested_and_plain_uses() {
    let planted = [
        ("a", r#"const A: &str = concat!(env!("HOME"), "x");"#),
        ("b", r#"const B: &str = include_str!(concat!("a", "b"));"#),
        ("c", r#"const C: Option<&str> = option_env ! ("X");"#),
        ("d", "let envelope = 1; let x = a != b; // environ"),
    ];
    let found = offenders(&planted);
    assert_eq!(found, ["a: env!", "b: include_str!", "c: option_env!"]);
}

// The one place that reads files at test time; it only reads this crate's sources.
#[allow(
    clippy::disallowed_methods,
    reason = "source guard reads the crate's own files (ADR 0176)"
)]
#[test]
fn crate_sources_use_no_compile_time_io_macros() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    for dir in ["src", "tests", "benches", "fuzz/fuzz_targets"] {
        let dir = root.join(dir);
        if dir.is_dir() {
            rust_files(&dir, &mut files);
        }
    }
    assert!(!files.is_empty());
    let loaded: Vec<(String, String)> = files
        .iter()
        .filter(|p| !p.ends_with("tests/no_compile_time_io.rs"))
        .map(|p| (p.display().to_string(), std::fs::read_to_string(p).unwrap()))
        .collect();
    let refs: Vec<(&str, &str)> = loaded
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    assert_eq!(offenders(&refs), Vec::<String>::new());
}
