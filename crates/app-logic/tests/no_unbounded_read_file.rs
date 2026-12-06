//! Issue #1714: production code in app-logic and app-shell never calls the
#![allow(clippy::unwrap_used)]
//! unbounded `SftpSession::read_file` for a remote file; use
//! `read_file_capped`, `read_file_chunked` or `read_range`.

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

#[test]
fn no_production_call_of_the_unbounded_read_file() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    production_sources(&root.join("app-logic/src"), &mut files);
    production_sources(&root.join("app-shell/src"), &mut files);
    let mut hits = Vec::new();
    for f in files {
        let text = std::fs::read_to_string(&f).unwrap();
        for (i, line) in text.lines().enumerate() {
            // The elevated wrapper forwards the trait method (revocation
            // check per operation); it is the one allowed call.
            if (line.contains(".read_file(") || line.contains("::read_file("))
                && !f.ends_with("elevation/sftp_impl.rs")
            {
                hits.push(format!("{}:{}", f.display(), i + 1));
            }
        }
    }
    assert!(
        hits.is_empty(),
        "unbounded read_file called in production code: {hits:?}"
    );
}
