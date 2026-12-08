//! Issue #1714: production code in app-logic and app-shell never calls the
//! unbounded `SftpSession::read_file` for a remote file; use
//! `read_file_capped`, `read_file_chunked` or `read_range`.
//!
//! The scan works on comment-stripped text split into tokens (issue #1800), so
//! a call split over lines, an aliased import (`read_file as rf`) and
//! mentions in comments cannot fool it.
#![allow(clippy::unwrap_used)]

use std::path::Path;

fn production_sources(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            production_sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let in_tests_dir = path.components().any(|c| {
                let c = c.as_os_str().to_string_lossy();
                c == "tests" || c.ends_with("_tests") || c.starts_with("tests_")
            });
            if !in_tests_dir
                && name != "tests.rs"
                && !name.starts_with("tests_")
                && !name.ends_with("_tests.rs")
                && name != "test_support.rs"
            {
                out.push(path);
            }
        }
    }
}

/// Drops comments (line comments up to the newline, nested block comments, doc) and keeps
/// string and char literal contents out of the way, so that neither a
/// `read_file(` mention in a comment nor a `//` inside a string confuses the
/// token scan. Newlines are kept so that line numbers stay right.
fn strip_comments(src: &str) -> String {
    let b: Vec<char> = src.chars().collect();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        let next = b.get(i + 1).copied();
        if c == '/' && next == Some('/') {
            while i < b.len() && b[i] != '\n' {
                i += 1;
            }
        } else if c == '/' && next == Some('*') {
            let mut depth = 1;
            i += 2;
            while i < b.len() && depth > 0 {
                if b[i] == '/' && b.get(i + 1) == Some(&'*') {
                    depth += 1;
                    i += 2;
                } else if b[i] == '*' && b.get(i + 1) == Some(&'/') {
                    depth -= 1;
                    i += 2;
                } else {
                    if b[i] == '\n' {
                        out.push('\n');
                    }
                    i += 1;
                }
            }
            out.push(' ');
        } else if c == 'r' && matches!(next, Some('"') | Some('#')) && {
            let mut j = i + 1;
            while b.get(j) == Some(&'#') {
                j += 1;
            }
            b.get(j) == Some(&'"')
        } {
            // Raw string: r"..", r#".."#
            let mut hashes = 0;
            i += 1;
            while b[i] == '#' {
                hashes += 1;
                i += 1;
            }
            i += 1; // opening quote
            while i < b.len() {
                if b[i] == '"' && (0..hashes).all(|k| b.get(i + 1 + k) == Some(&'#')) {
                    i += 1 + hashes;
                    break;
                }
                if b[i] == '\n' {
                    out.push('\n');
                }
                i += 1;
            }
            out.push_str("\"\"");
        } else if c == '"' {
            i += 1;
            while i < b.len() && b[i] != '"' {
                if b[i] == '\\' {
                    i += 1;
                }
                if b.get(i) == Some(&'\n') {
                    out.push('\n');
                }
                i += 1;
            }
            i += 1;
            out.push_str("\"\"");
        } else if c == '\'' && b.get(i + 1) == Some(&'\\') {
            // Escaped char literal such as '\'' or '\n': skip the backslash and
            // the escaped character first, so an escaped quote is not taken
            // for the closing one ('\u{..}' continues to the closing quote).
            i += 3;
            while i < b.len() && b[i] != '\'' {
                i += 1;
            }
            i += 1;
            out.push_str("' '");
        } else if c == '\'' && b.get(i + 2) == Some(&'\'') {
            i += 3;
            out.push_str("' '");
        } else {
            out.push(c);
            i += 1;
        }
    }
    out
}

#[derive(Debug, PartialEq)]
enum Tok {
    Ident(String),
    Punct(char),
}

/// Splits comment-stripped text into identifiers and single punctuation
/// characters (whitespace, including newlines, disappears), with the line of
/// each token.
fn tokenize(text: &str) -> Vec<(Tok, usize)> {
    let mut toks = Vec::new();
    let mut line = 1;
    let mut ident = String::new();
    let mut ident_line = 1;
    let flush = |ident: &mut String, line: usize, toks: &mut Vec<(Tok, usize)>| {
        if !ident.is_empty() {
            toks.push((Tok::Ident(std::mem::take(ident)), line));
        }
    };
    for c in text.chars() {
        if c.is_alphanumeric() || c == '_' {
            if ident.is_empty() {
                ident_line = line;
            }
            ident.push(c);
            continue;
        }
        flush(&mut ident, ident_line, &mut toks);
        if c == '\n' {
            line += 1;
        } else if !c.is_whitespace() {
            toks.push((Tok::Punct(c), line));
        }
    }
    flush(&mut ident, ident_line, &mut toks);
    toks
}

/// Lines (1-based) at which `source` calls `read_file`, directly or through a
/// name it was imported as (`read_file as rf`). `read_file_capped` and other
/// longer names are different identifiers; a `fn read_file(` definition is
/// not a call.
fn unbounded_read_file_calls(source: &str) -> Vec<usize> {
    let toks = tokenize(&strip_comments(source));
    let mut names = vec!["read_file".to_string()];
    for w in toks.windows(3) {
        if let (Tok::Ident(a), Tok::Ident(as_kw), Tok::Ident(alias)) = (&w[0].0, &w[1].0, &w[2].0) {
            if a == "read_file" && as_kw == "as" && alias != "_" {
                names.push(alias.clone());
            }
        }
    }
    let mut hits = Vec::new();
    for (i, (tok, line)) in toks.iter().enumerate() {
        let Tok::Ident(name) = tok else { continue };
        if !names.contains(name) {
            continue;
        }
        let is_definition = i > 0 && toks[i - 1].0 == Tok::Ident("fn".into());
        let is_call = matches!(toks.get(i + 1), Some((Tok::Punct('('), _)));
        if is_call && !is_definition {
            hits.push(*line);
        }
    }
    hits
}

#[test]
fn no_production_call_of_the_unbounded_read_file() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    production_sources(&root.join("app-logic/src"), &mut files);
    production_sources(&root.join("app-shell/src"), &mut files);
    assert!(!files.is_empty(), "no production sources found");
    let mut hits = Vec::new();
    for f in files {
        // The elevated wrapper forwards the trait method (revocation
        // check per operation); it is the one allowed call.
        if f.ends_with("elevation/sftp_impl.rs") {
            continue;
        }
        let text = std::fs::read_to_string(&f).unwrap();
        for line in unbounded_read_file_calls(&text) {
            hits.push(format!("{}:{}", f.display(), line));
        }
    }
    assert!(
        hits.is_empty(),
        "unbounded read_file called in production code: {hits:?}"
    );
}

#[test]
fn scanner_detects_a_call_split_over_lines() {
    assert_eq!(
        unbounded_read_file_calls("let x = s\n    .read_file\n    (path)\n    .await;"),
        vec![2]
    );
    assert_eq!(
        unbounded_read_file_calls("SftpSession::read_file(&s, p)"),
        vec![1]
    );
}

#[test]
fn scanner_detects_an_aliased_call() {
    let src = "use x::SftpSession::read_file as rf;\nfn f() {\n    rf(&s, p);\n}";
    assert_eq!(unbounded_read_file_calls(src), vec![3]);
    let braced = "use x::{read_file as rf, other};\nfn f() { rf (p); }";
    assert_eq!(unbounded_read_file_calls(braced), vec![2]);
}

#[test]
fn scanner_ignores_comments_and_strings() {
    let src = "// s.read_file(p)\n/// calls `read_file(` unbounded\n/* a.read_file(\n x) /* nested */ */\n//! read_file(\nlet m = \"read_file(\";\nlet r = r#\"x.read_file(\"#;";
    assert!(unbounded_read_file_calls(src).is_empty());
    // A comment marker inside a string does not hide a later call.
    assert_eq!(
        unbounded_read_file_calls("let u = \"http://x\"; s.read_file(p);"),
        vec![1]
    );
}

#[test]
fn scanner_ignores_longer_names_and_definitions() {
    let src = "s.read_file_capped(p, 1);\ns.read_file_chunked(p);\nfn read_file(p: &str) {}\nlet read_file_x = 1;";
    assert!(unbounded_read_file_calls(src).is_empty());
}

#[test]
fn scanner_survives_escaped_quote_char_literals() {
    // An escaped quote char literal followed by a `"` char literal must not
    // open a fake string that swallows a later call.
    let a = "let q = ['\\'','\"'];\ns.read_file(p);";
    assert_eq!(unbounded_read_file_calls(a), vec![2]);
    let b = "match c { '\\''|'\"' => 1, _ => 2 };\ns.read_file(p);";
    assert_eq!(unbounded_read_file_calls(b), vec![2]);
    let c = "let n = '\\n'; let u = '\\u{41}'; s.read_file(p);";
    assert_eq!(unbounded_read_file_calls(c), vec![1]);
}
