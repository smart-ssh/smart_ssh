// @vitest-environment node
// Issue #2055: `scripts/check-shell-syntax-io.mjs` fails on compile-time file or
// environment access that the clippy lints cannot see. The canaries run the real
// compiler (dep-info only) on each evading form.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { describe, expect, it } from "vitest";
import { findViolations } from "../../../../scripts/check-shell-syntax-io.mjs";

const work = fs.mkdtempSync(path.join(os.tmpdir(), "io-canary-"));
const crate = path.join(work, "crates", "shell-syntax");
fs.mkdirSync(path.join(crate, "src"), { recursive: true });
fs.writeFileSync(path.join(crate, "src", "own.rs"), "pub const OWN: u8 = 1;\n");
fs.writeFileSync(path.join(crate, "src", "data.txt"), "x");
fs.writeFileSync(path.join(work, "outside.rs"), "pub const OUT: u8 = 2;\n");
fs.writeFileSync(path.join(work, "outside.txt"), "y");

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
  return findViolations(fs.readFileSync(dep, "utf8"), "crates/shell-syntax", work);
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
  it("reads escaped spaces in dep-info paths", () => {
    const dep = "x.d: crates/shell-syntax/src/lib.rs /tmp/a\\ b.txt\n\n/tmp/a\\ b.txt:\n";
    expect(findViolations(dep, "crates/shell-syntax", work)).toEqual([
      "input outside the crate's own Rust sources: /tmp/a b.txt",
    ]);
  });
});
