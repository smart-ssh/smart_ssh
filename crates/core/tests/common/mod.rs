//! Shared helpers of the source-scan guards (`lint_exception_guard`,
//! `lock_poison_guard`, `no_activity_record_guard`): file discovery and the
//! split between production and test code. One copy, so the guards cannot
//! drift apart again (issue #1773).
//!
//! Test code is the body of an inline test module (`#[cfg(test)] mod name { … }`,
//! wherever it sits in the file) and the declaration line of an out-of-line one
//! (`#[cfg(test)] mod name;`); code after either is production code. Test files
//! are skipped by [`is_test_file`] and the `tests/` directories by [`collect`].

#![allow(dead_code)] // every guard uses a different subset

use std::path::{Path, PathBuf};

/// Collects all `.rs` files below `dir`, except build output, `tests/`
/// directories, fixtures and SQL migrations.
pub fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("read dir") {
        let path = entry.expect("dir entry").path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if path.is_dir() {
            if matches!(
                name,
                "target" | "node_modules" | "tests" | "fixtures" | ".git" | "migrations"
            ) {
                continue;
            }
            collect(&path, out);
        } else if name.ends_with(".rs") {
            out.push(path);
        }
    }
}

/// Files that are test code as a whole.
pub fn is_test_file(name: &str) -> bool {
    name == "tests.rs"
        || name.ends_with("_tests.rs")
        || name.starts_with("tests_")
        || name.starts_with("test_support")
}

fn is_test_cfg(line: &str) -> bool {
    line.starts_with("#[cfg(") && line.contains("test") && !line.contains("not(test")
}

/// Net change of the brace depth on one line, ignoring braces in comments,
/// string literals and char literals. `in_block_comment` carries `/* … */`
/// across lines. Raw and multi-line strings are not tracked: the sources in
/// this repository do not put unbalanced braces in them.
fn brace_delta(line: &str, in_block_comment: &mut bool) -> i32 {
    let chars: Vec<char> = line.chars().collect();
    let (mut i, mut delta) = (0, 0);
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if *in_block_comment {
            if c == '*' && next == Some('/') {
                *in_block_comment = false;
                i += 1;
            }
        } else if c == '/' && next == Some('/') {
            break;
        } else if c == '/' && next == Some('*') {
            *in_block_comment = true;
            i += 1;
        } else if c == '"' {
            i += 1;
            while i < chars.len() && chars[i] != '"' {
                if chars[i] == '\\' {
                    i += 1;
                }
                i += 1;
            }
        } else if c == '\'' {
            // Char literal (`'{'`, `'\''`) as opposed to a lifetime (`'a`).
            let close = if next == Some('\\') { i + 3 } else { i + 2 };
            if chars.get(close) == Some(&'\'') {
                i = close;
            }
        } else if c == '{' {
            delta += 1;
        } else if c == '}' {
            delta -= 1;
        }
        i += 1;
    }
    delta
}

fn is_mod_line(line: &str) -> bool {
    line.starts_with("mod ") || (line.starts_with("pub") && line.contains(" mod "))
}

/// The source with all test-module code blanked out. Every line keeps its
/// position, so line numbers of a hit in the result are those of the file.
pub fn production_code(src: &str) -> String {
    let lines: Vec<&str> = src.lines().collect();
    let mut keep = vec![true; lines.len()];
    let mut i = 0;
    while i < lines.len() {
        if !is_test_cfg(lines[i].trim()) {
            i += 1;
            continue;
        }
        // Past further attributes and blank lines: is it a module?
        let Some(mod_at) = (i + 1..lines.len())
            .find(|&j| !lines[j].trim().is_empty() && !lines[j].trim().starts_with("#["))
            .filter(|&j| is_mod_line(lines[j].trim()))
        else {
            i += 1;
            continue;
        };
        let mut end = mod_at;
        if !lines[mod_at].trim_end().ends_with(';') {
            // Inline module: up to the line where its braces are matched.
            let (mut depth, mut opened, mut in_block) = (0, false, false);
            for (j, line) in lines.iter().enumerate().skip(mod_at) {
                depth += brace_delta(line, &mut in_block);
                opened |= line.contains('{');
                end = j;
                if opened && depth <= 0 {
                    break;
                }
            }
        }
        for k in &mut keep[i..=end] {
            *k = false;
        }
        i = end + 1;
    }
    let mut out = String::with_capacity(src.len());
    for (line, keep) in lines.iter().zip(keep) {
        if keep {
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

#[test]
fn inline_test_module_at_the_end_is_excluded() {
    let src =
        "fn p() {}\n#[cfg(test)]\nmod tests {\n    fn t() { let x = \"}\"; }\n}\nfn after() {}\n";
    let prod = production_code(src);
    assert!(prod.contains("fn p()") && prod.contains("fn after()"));
    assert!(!prod.contains("fn t()"));
    // The `}` inside the string must not end the module early.
    assert_eq!(prod.lines().filter(|l| l.trim() == "}").count(), 0);
}

#[test]
fn out_of_line_test_module_excludes_only_its_declaration() {
    let src = "#[cfg(test)]\nmod runtime_assumptions;\n\nfn run() {}\nfn more() {}\n";
    let prod = production_code(src);
    assert!(!prod.contains("runtime_assumptions"));
    assert!(prod.contains("fn run()") && prod.contains("fn more()"));
}

#[test]
fn code_after_an_inline_test_module_in_the_middle_is_production() {
    let src = "fn a() {}\n#[cfg(test)]\n#[allow(unused)]\nmod tests {\n    fn t() {\n        if true { /* { */ }\n        let _c = '{';\n    }\n}\nfn after() {}\n";
    let prod = production_code(src);
    assert!(prod.contains("fn a()") && prod.contains("fn after()"));
    assert!(!prod.contains("fn t()") && !prod.contains("mod tests"));
    // Line numbers are preserved.
    assert_eq!(prod.lines().position(|l| l.contains("fn after()")), Some(9));
}

#[test]
fn brace_on_the_next_line_and_non_module_cfg_test_items() {
    let src = "#[cfg(test)]\nmod tests\n{\n    fn t() {}\n}\nfn p() {}\n#[cfg(test)]\nfn only_test() {}\n";
    let prod = production_code(src);
    assert!(!prod.contains("fn t()") && prod.contains("fn p()"));
    // Only modules are excluded; a `#[cfg(test)]` function stays visible.
    assert!(prod.contains("fn only_test()"));
}
