// @vitest-environment node
// Issue #2055: `scripts/check-shell-syntax-io.mjs` fails on compile-time file or
// environment access that the clippy lints cannot see. The canaries run the real
// compiler (dep-info only) on each evading form.
import { execFileSync, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterAll, describe, expect, it } from "vitest";
import {
  findCfgViolations,
  findViolations,
  listCrateFiles,
} from "../../../../scripts/check-shell-syntax-io.mjs";

const SCRIPT = path.resolve(__dirname, "../../../../scripts/check-shell-syntax-io.mjs");
const work = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "io-canary-")));
const crate = path.join(work, "crates", "shell-syntax");
fs.mkdirSync(path.join(crate, "src"), { recursive: true });
fs.writeFileSync(path.join(crate, "src", "own.rs"), "pub const OWN: u8 = 1;\n");
fs.writeFileSync(path.join(crate, "src", "data.txt"), "x");
fs.writeFileSync(path.join(crate, "src", "own.txt"), "pub const T: u8 = 3;\n");
fs.mkdirSync(path.join(crate, "src", "a"));
fs.mkdirSync(path.join(work, "outside_dir", "sub"), { recursive: true });
fs.writeFileSync(path.join(work, "outside_dir", "own.rs"), "pub const O: u8 = 4;\n");
fs.writeFileSync(path.join(work, "out\u200bside.txt"), "z");
fs.writeFileSync(path.join(work, "outside.rs"), "pub const OUT: u8 = 2;\n");
fs.writeFileSync(path.join(work, "outside.txt"), "y");
fs.writeFileSync(path.join(work, "Cargo.toml"), '[workspace]\nmembers = ["crates/shell-syntax"]\nresolver = "2"\n');
fs.writeFileSync(
  path.join(crate, "Cargo.toml"),
  '[package]\nname = "shell-syntax"\nversion = "0.0.0"\nedition = "2021"\n[lib]\nname = "shell_syntax"\npath = "src/lib.rs"\n[features]\nwork-counter = []\n',
);
const skipOnWindows = process.platform === "win32"; // symlink privileges, file names with \n, \\ and :
const git = (...args: string[]) => execFileSync("git", args, { cwd: work, stdio: "ignore" });
git("init", "-q");
git("add", "-A");
const crateFiles = listCrateFiles(work);
afterAll(() => fs.rmSync(work, { recursive: true, force: true }));

/** Compiles `source` as crates/shell-syntax/src/lib.rs and returns the violations. */
function check(source: string): string[] {
  const lib = path.join(crate, "src", "lib.rs");
  fs.writeFileSync(lib, source);
  const dep = path.join(work, "out.d");
  execFileSync(
    "rustc",
    ["--edition", "2021", "--crate-type", "lib", "--emit", `dep-info=${dep}`, "crates/shell-syntax/src/lib.rs"],
    { cwd: work, env: { ...process.env, CARGO_PKG_NAME: "x" } },
  );
  // lib.rs itself is a crate file, whatever its content.
  const files = new Set(crateFiles.files).add(lib);
  return findViolations(fs.readFileSync(dep, "utf8"), { files, root: work });
}

describe("check-shell-syntax-io", () => {
  it("accepts the crate's own modules", () => {
    expect(check("mod own;\n")).toEqual([]);
  });
  it("accepts a module that is not named like a source file", () => {
    expect(check('#[path = "own.rs"]\nmod renamed;\n')).toEqual([]);
  });
  it("flags env!", () => {
    expect(check('const A: &str = env!("CARGO_PKG_NAME");')).toEqual([
      "environment dependency: CARGO_PKG_NAME",
    ]);
  });
  it("flags env! nested in concat!", () => {
    expect(check('const A: &str = concat!(env!("CARGO_PKG_NAME"), "x");')).toHaveLength(1);
  });
  it("flags option_env!", () => {
    expect(check('const A: Option<&str> = option_env!("SOME_VAR");')).toEqual([
      "environment dependency: SOME_VAR",
    ]);
  });
  it("flags env! hidden behind a macro_rules! wrapper", () => {
    const src = 'macro_rules! e { ($n:literal) => { env!($n) }; }\nconst A: &str = e!("CARGO_PKG_NAME");';
    expect(check(src)).toHaveLength(1);
  });
  it("flags include_str! of a foreign file, also nested", () => {
    expect(check('const A: &str = include_str!("../../../outside.txt");')).toHaveLength(1);
    expect(check('const A: &str = include_str!(concat!("../../../", "outside.txt"));')).toHaveLength(1);
  });
  it("flags include_str! hidden behind a macro_rules! wrapper", () => {
    const src = 'macro_rules! r { ($p:literal) => { include_str!($p) }; }\nconst A: &str = r!("../../../outside.txt");';
    expect(check(src)).toHaveLength(1);
  });
  it("flags the attribute-based read #[doc = include_str!(..)]", () => {
    expect(check('#[doc = include_str!("../../../outside.txt")]\npub struct A;\n')).toHaveLength(1);
    expect(check('#![doc = include_str!("data.txt")]\n')).toHaveLength(1);
  });
  it("flags include_str! through a renamed import", () => {
    expect(check('use std::include_str as i;\nconst A: &str = i!("../../../outside.txt");')).toHaveLength(1);
  });
  it("flags include_str! with a comment before the '!'", () => {
    expect(check('const A: &str = include_str /* c */ ! ("../../../outside.txt");')).toHaveLength(1);
    expect(check('const A: &str = std::include_str // c\n ! ("../../../outside.txt");')).toHaveLength(1);
  });
  it("flags a file whose name has a Unicode format character", () => {
    expect(check('const A: &str = include_str!("../../../out\u{200b}side.txt");')).toHaveLength(1);
  });
  it("flags a #[path] module in a nested inline module, outside the crate, and to a non-Rust file", () => {
    expect(check('mod a {\n #[path = "../../../../outside.rs"]\n mod b;\n}\n')).toHaveLength(1);
    expect(check('#[path = "own.txt"]\nmod t;\n')).toHaveLength(1);
  });
  it("flags include_bytes! and include! of a foreign file", () => {
    expect(check('const A: &[u8] = include_bytes!("../../../outside.txt");')).toHaveLength(1);
    expect(check('include!("../../../outside.rs");')).toHaveLength(1);
  });
  it("flags a #[path] module outside the crate", () => {
    expect(check('#[path = "../../../outside.rs"]\nmod outside;\n')).toHaveLength(1);
  });
  it("flags a non-Rust file inside the crate", () => {
    expect(check('const A: &str = include_str!("data.txt");')).toHaveLength(1);
  });
  it("flags an input that is not a file of the crate although it ends in .rs", () => {
    expect(findViolations("x.d: crates/shell-syntax/src/ghost.rs\n", { files: crateFiles.files, root: work })).toHaveLength(1);
  });
  it("reads escaped spaces in dep-info paths", () => {
    const dep = "x.d: crates/shell-syntax/src/own.rs /tmp/a\\ b.txt\n\n/tmp/a\\ b.txt:\n";
    expect(findViolations(dep, { files: crateFiles.files, root: work })).toEqual([
      "input that is not an existing file: /tmp/a b.txt",
    ]);
  });
  it("fails on a dep-info line it does not know", () => {
    const dep = "x.d: crates/shell-syntax/src/own.rs\n# something-new:foo\n";
    expect(findViolations(dep, { files: crateFiles.files, root: work })).toEqual([
      "unknown dep-info line: # something-new:foo",
    ]);
  });
  it.skipIf(skipOnWindows)("resolves '..' after a symlinked directory physically", () => {
    const link = path.join(crate, "src", "lnk");
    fs.symlinkSync(path.join(work, "outside_dir", "sub"), link);
    try {
      // Lexically crates/shell-syntax/src/own.rs; physically outside_dir/own.rs.
      expect(
        findViolations("x.d: crates/shell-syntax/src/lnk/../own.rs\n", { files: crateFiles.files, root: work }),
      ).toHaveLength(1);
    } finally {
      fs.rmSync(link);
    }
  });
  it.skipIf(skipOnWindows)("resolves symlinked inputs instead of comparing the lexical path", () => {
    const link = path.join(crate, "src", "link.rs");
    fs.symlinkSync(path.join(work, "outside.rs"), link);
    try {
      // The lexical path is in the set; only its realpath (outside the crate) tells the truth.
      const files = new Set(crateFiles.files).add(link);
      expect(findViolations("x.d: crates/shell-syntax/src/link.rs\n", { files, root: work })).toHaveLength(1);
    } finally {
      fs.rmSync(link);
    }
  });
});

describe("crate file listing", () => {
  it.skipIf(skipOnWindows)("fails on a symlink among the crate's files", () => {
    const link = path.join(crate, "src", "evil.rs");
    fs.symlinkSync(path.join(work, "outside.rs"), link);
    try {
      expect(listCrateFiles(work).problems.join("\n")).toContain("src/evil.rs");
    } finally {
      fs.rmSync(link);
    }
  });
  it.skipIf(skipOnWindows).each(["a b#c.rs", "back\\slash.rs", "co:lon.rs", "new\nline.rs"])("fails on the file name %j", (name) => {
    const file = path.join(crate, "src", name);
    fs.writeFileSync(file, "");
    try {
      expect(listCrateFiles(work).problems).toHaveLength(1);
    } finally {
      fs.rmSync(file);
    }
  });
});

describe("cfg predicates", () => {
  it("accepts test, feature and debug_assertions", () => {
    expect(findCfgViolations('#[cfg(any(test, feature = "work-counter"))]\nfn a() {}\n')).toEqual([]);
    expect(findCfgViolations("#[cfg(not(debug_assertions))]\nfn a() {}\n")).toEqual([]);
  });
  it.each([
    '#[cfg(unix)]\nconst P: &str = include_str!("/etc/passwd");',
    '#[cfg(target_os = "windows")]\nfn a() {}',
    '#[cfg_attr(windows, doc = "x")]\nfn a() {}',
    "let x = cfg!(not(unix));",
    "#[cfg(all(test, target_pointer_width = \"32\"))]\nfn a() {}",
  ])("flags %j", (src) => {
    expect(findCfgViolations(src).length).toBeGreaterThan(0);
  });
  it.each([
    "#[cfg /* c */ (unix)]\nfn a() {}",
    "#[cfg\n// c\n(unix)]\nfn a() {}",
    "macro_rules! m { ($p:meta) => { #[cfg($p)] fn a() {} }; }\nm!(unix);",
    'macro_rules! m { ($p:tt) => { #[cfg_attr($p, path = "x.rs")] mod a; }; }',
    "cfg_select! { unix => { fn a() {} } _ => {} }",
    "#[r#cfg(windows)]\nfn a() {}",
    "#[cfg_attr(test, cfg(unix))]\nfn a() {}",
    "use core::cfg;\n",
  ])("flags the form %j", (src) => {
    expect(findCfgViolations(src).length).toBeGreaterThan(0);
  });
  it("ignores cfg in comments, strings and raw strings", () => {
    const src = '// cfg(unix)\n/* /* cfg(windows) */ */\nconst A: &str = "cfg(unix)";\nconst B: &str = r#"cfg(unix) " x"#;\nconst C: char = \'"\';\nfn f<\'a>(_: &\'a str) {}\n';
    expect(findCfgViolations(src)).toEqual([]);
  });
  it("ignores the words inside a string literal of the predicate", () => {
    expect(findCfgViolations('#[cfg(feature = "unix")]\nfn a() {}')).toEqual([]);
  });
});

describe("command line", () => {
  it("exits 1 with an ::error:: line for a crate that reads a file", () => {
    fs.writeFileSync(path.join(crate, "src", "lib.rs"), 'pub const A: &str = include_str!("../../../outside.txt");\n');
    execFileSync("cargo", ["generate-lockfile", "--offline"], { cwd: work, stdio: "ignore" });
    git("add", "-A");
    const r = spawnSync("node", [SCRIPT, "--root", work], { encoding: "utf8" });
    expect(r.status).toBe(1);
    expect(r.stderr).toContain("::error::shell-syntax:");
  }, 120_000);
  it.each([
    ["release build only", '#[cfg(not(debug_assertions))]\npub const A: &str = include_str!("../../../outside.txt");\n'],
    ["dev build with default features only", '#[cfg(all(debug_assertions, not(feature = "work-counter")))]\npub const A: &str = include_str!("../../../outside.txt");\n'],
    ["release build with all features only", '#[cfg(all(not(debug_assertions), feature = "work-counter"))]\npub const A: &str = include_str!("../../../outside.txt");\n'],
    ["no-default-features build only", '#[cfg(not(feature = "work-counter"))]\npub const A: &str = include_str!("../../../outside.txt");\n'],
  ])("exits 1 for a read that exists in the %s", (_name, source) => {
    fs.writeFileSync(path.join(crate, "src", "lib.rs"), source);
    const r = spawnSync("node", [SCRIPT, "--root", work], { encoding: "utf8" });
    expect(r.status).toBe(1);
    expect(r.stderr).toContain("::error::shell-syntax:");
  }, 120_000);
  it("exits 1 for a platform cfg, in any spelling", () => {
    fs.writeFileSync(path.join(crate, "src", "lib.rs"), "#[cfg /* c */ (unix)]\npub const A: u8 = 1;\n");
    const r = spawnSync("node", [SCRIPT, "--root", work], { encoding: "utf8" });
    expect(r.status).toBe(1);
    expect(r.stderr).toContain("cfg predicate 'unix'");
  }, 120_000);
  it("exits 0 with the success line for a clean crate", () => {
    fs.writeFileSync(path.join(crate, "src", "lib.rs"), "mod own;\n");
    const r = spawnSync("node", [SCRIPT, "--root", work], { encoding: "utf8" });
    expect(r.status).toBe(0);
    expect(r.stdout).toMatch(/^shell-syntax: \d+ dep-info file\(s\) checked, no environment or file dependency\.$/m);
  }, 120_000);
});
