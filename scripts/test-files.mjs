// One definition of "test file" for the repository scripts (issue #2019).
//
// Union of the former check-file-size and check-threat-model-note rules:
//  - any path below a `tests/` directory,
//  - Rust test modules: `tests.rs`, `tests_*.rs`, `*_tests.rs` and the shared
//    helper files in RUST_TEST_HELPERS,
//  - `*.test.ts(x)` and `*.spec.ts(x)`,
//  - anything below an `e2e/` directory.
// The security-path check deliberately keeps a stricter, separate predicate
// (`isSecurityTestFile` in check-threat-model-note.mjs, which stays
// self-contained because CI runs a base-branch copy of it): there a test-named
// module under `src/` is production code.

const RUST_TEST_HELPERS = new Set(["test_support.rs", "test_events.rs", "test_keys.rs", "test_server.rs"]);

/** Whether a repo-relative path (forward slashes) is a test file. */
export function isTestFile(rel) {
  const segs = rel.split("/");
  const base = segs[segs.length - 1];
  const dirs = segs.slice(0, -1);
  if (dirs.includes("tests") || dirs.includes("e2e")) return true;
  if (/\.(test|spec)\.tsx?$/.test(base)) return true;
  if (base.endsWith(".rs")) {
    return base === "tests.rs" || RUST_TEST_HELPERS.has(base) || /^tests_.*\.rs$/.test(base) || /_tests\.rs$/.test(base);
  }
  return false;
}
