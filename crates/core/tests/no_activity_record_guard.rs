//! Guard for issue #1506 (ADR 0161): the core keeps no activity record. Production
//! code never refers to the removed tables, columns or stores again.
//!
//! Excluded (shared helper `common/mod.rs`): the body of inline test modules,
//! `tests/` directories, `*_tests.rs`, `tests_*.rs`, `tests.rs`, `test_support*`
//! files and this file itself. SQL migrations are not Rust files and are not scanned.

mod common;

use common::{collect, is_test_file, production_code};
use std::path::Path;

const REMOVED: [&str; 6] = [
    "ledger_entries",
    "activity_sessions",
    "activity_session_id",
    "ledger_store",
    "activity_session_store",
    "record_query",
];

fn is_guard_test_file(name: &str) -> bool {
    is_test_file(name) || name == "no_activity_record_guard.rs"
}

fn offenders(src: &str) -> Vec<String> {
    let mut found = Vec::new();
    for (n, line) in src.lines().enumerate() {
        for word in REMOVED {
            if line.contains(word) {
                found.push(format!("{}: `{word}`", n + 1));
            }
        }
    }
    found
}

#[test]
fn test_production_code_does_not_refer_to_the_removed_activity_record() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    for sub in ["crates", "apps"] {
        collect(&root.join(sub), &mut files);
    }
    assert!(files.len() > 100, "scan found suspiciously few files");

    let mut violations = Vec::new();
    for file in files {
        let name = file.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if is_guard_test_file(name) {
            continue;
        }
        let src = std::fs::read_to_string(&file).expect("read source");
        for hit in offenders(&production_code(&src)) {
            violations.push(format!("{}:{hit}", file.display()));
        }
    }
    assert!(
        violations.is_empty(),
        "the core keeps no activity record (ADR 0161):\n{}",
        violations.join("\n")
    );
}

#[test]
fn test_offender_detection_finds_a_removed_name() {
    assert_eq!(
        offenders("let a = 1;\nSELECT * FROM ledger_entries;"),
        ["2: `ledger_entries`"]
    );
    assert!(offenders("let a = 1;").is_empty());
}
