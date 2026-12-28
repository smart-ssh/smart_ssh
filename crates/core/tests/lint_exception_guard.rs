//! Ratchet for the documented clippy exceptions (issue #896): production code
//! may carry at most `MAX_EXCEPTIONS` `#[expect(clippy::too_many_lines, ..)]` /
//! `#[expect(clippy::cognitive_complexity, ..)]` attributes. The number may
//! only fall: when a function is split and its attribute removed, lower the
//! constant in the same change.
//!
//! Excluded (shared helper `common/mod.rs`): the body of inline test modules,
//! `tests/` directories, `*_tests.rs`, `tests_*.rs`, `tests.rs` and
//! `test_support*` files. Test code uses inner `#![expect(..)]` or is not
//! counted.

mod common;

use common::{collect, is_test_file, production_code};
use std::path::Path;

/// Current number of production exceptions. May only be lowered.
const MAX_EXCEPTIONS: usize = 28;

const MARKERS: [&str; 2] = [
    "#[expect(clippy::too_many_lines",
    "#[expect(clippy::cognitive_complexity",
];

/// Counts exception attributes; every one must carry a `reason`.
fn count(src: &str) -> (usize, Vec<usize>) {
    let mut n = 0;
    let mut missing_reason = Vec::new();
    for (i, line) in src.lines().enumerate() {
        let t = line.trim_start();
        if MARKERS.iter().any(|m| t.starts_with(m)) {
            n += 1;
            if !t.contains("reason = \"") {
                missing_reason.push(i + 1);
            }
        }
    }
    (n, missing_reason)
}

#[test]
fn counter_detects_new_exceptions() {
    let src = "#[expect(clippy::too_many_lines, reason = \"x\")]\nfn a() {}\n\
               #[expect(clippy::cognitive_complexity)]\nfn b() {}\n\
               #[expect(clippy::large_futures, reason = \"x\")]\nfn c() {}\n";
    assert_eq!(count(src), (2, vec![3]));
    let tail = "fn p() {}\n#[cfg(test)]\nmod tests {\n#[expect(clippy::too_many_lines, reason = \"x\")]\nfn t() {}\n}\n";
    assert_eq!(count(&production_code(tail)).0, 0);
}

#[test]
fn exception_after_an_out_of_line_test_module_is_counted() {
    let src = "#[cfg(test)]\nmod tests;\n\n#[expect(clippy::too_many_lines, reason = \"x\")]\nfn big() {}\n";
    assert_eq!(count(&production_code(src)), (1, vec![]));
}

#[test]
fn exception_after_an_inline_test_module_in_the_middle_is_counted() {
    let src = "fn a() {}\n#[cfg(test)]\nmod tests {\n    #[expect(clippy::too_many_lines, reason = \"t\")]\n    fn t() {}\n}\n\n#[expect(clippy::cognitive_complexity, reason = \"x\")]\nfn big() {}\n";
    assert_eq!(count(&production_code(src)), (1, vec![]));
}

#[test]
fn production_exceptions_only_fall() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    collect(&root, &mut files);
    let mut total = 0;
    for path in files {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if is_test_file(name) {
            continue;
        }
        let src = std::fs::read_to_string(&path).expect("read source");
        let (n, missing) = count(&production_code(&src));
        assert!(
            missing.is_empty(),
            "{}: exception without `reason` at lines {missing:?}",
            path.display()
        );
        total += n;
    }
    assert!(
        total <= MAX_EXCEPTIONS,
        "{total} clippy::too_many_lines/cognitive_complexity exceptions in production code, \
         allowed {MAX_EXCEPTIONS}: split the function instead of adding an exception"
    );
    assert!(
        total >= MAX_EXCEPTIONS,
        "only {total} exceptions left (limit {MAX_EXCEPTIONS}): lower MAX_EXCEPTIONS in this test"
    );
}
