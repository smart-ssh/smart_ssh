// @vitest-environment node
//
// Issue #1772: `scripts/check-error-codes.mjs` keeps `KNOWN_ERROR_CODES` and the
// error codes of the Rust crates in sync. The failure cases run on small
// fixtures; the last block runs the check on the real repository.
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { describe, expect, it } from "vitest";
import {
  FRONTEND_ONLY,
  RUST_ONLY,
  checkRepo,
  findMismatches,
  parseCodeLists,
  parseFrontendCodes,
  parseStrConsts,
  parseTestCodes,
  parseWithCodeCalls,
} from "../../../../scripts/check-error-codes.mjs";

const REPO_ROOT = path.resolve(__dirname, "../../../..");

const RUST = `
pub const STORE_BUSY: &str = "STORE_BUSY";
impl E {
    // "COMMENTED_OUT"
    pub const CODES: &'static [&'static str] = &["A_ONE", STORE_BUSY, "A_TWO"];
}
`;
const FRONTEND = `
const KNOWN_ERROR_CODES = new Set<string>([
  // comment
  "A_ONE",
  "A_TWO",
  "STORE_BUSY",
]);
`;

const rustCodes = (src = RUST) =>
  parseCodeLists(src, parseStrConsts(src), "x.rs");
const run = (
  rust: string,
  frontend: string,
  mentioned: string[] = [],
  frontendOnly: Record<string, string> = {},
  rustOnly: Record<string, string> = {},
) => {
  const r = rustCodes(rust);
  return findMismatches({
    rust: r,
    mentioned: new Set([...r.map((c) => c.code), ...mentioned]),
    frontend: parseFrontendCodes(frontend),
    frontendOnly,
    rustOnly,
  });
};

describe("parsers", () => {
  it("reads code lists with literals and constants, ignoring comments", () => {
    expect(rustCodes().map((c) => c.code)).toEqual([
      "A_ONE",
      "STORE_BUSY",
      "A_TWO",
    ]);
  });
  it("reads the frontend set", () => {
    expect(parseFrontendCodes(FRONTEND).map((c) => c.code)).toEqual([
      "A_ONE",
      "A_TWO",
      "STORE_BUSY",
    ]);
  });
  it("reads literals and constants of the uniqueness test", () => {
    const src = `
      fn test_command_error_with_code_values_are_unique() {
        let codes = ["B_ONE", super::STORE_BUSY];
      }
      fn assert_unique() {}
      pub const STORE_BUSY: &str = "STORE_BUSY";`;
    expect(parseTestCodes(src, parseStrConsts(src)).map((c) => c.code)).toEqual(
      ["B_ONE", "STORE_BUSY"],
    );
  });
});

describe("with_code calls", () => {
  it("reads the second argument (literal or constant) of non-test calls only", () => {
    const src = `
      pub const C_CONST: &str = "C_CONST";
      fn f() {
        CommandError::with_code("msg, with comma", "W_LIT");
        CommandError::with_code(format!("x {}", (1, 2)), crate::error::C_CONST);
        // CommandError::with_code("m", "IN_COMMENT");
        CommandError::with_code(err.to_string(), code);
      }
      #[cfg(test)]
      mod tests { fn t() { CommandError::with_code("m", "TEST_ONLY"); } }`;
    const used = new Set<string>();
    const sites = { "x.rs::code": { reason: "r", codes: ["FROM_SITE"] } };
    expect(
      parseWithCodeCalls(src, parseStrConsts(src), "x.rs", sites, used).map((c) => c.code),
    ).toEqual(["W_LIT", "C_CONST", "FROM_SITE"]);
    expect([...used]).toEqual(["x.rs::code"]);
  });
  it("collects production calls that follow a test-only item, blanks test modules", () => {
    const src = `
      #[cfg(test)]
      use crate::test_support::helper;
      fn f() { CommandError::with_code("m", "AFTER_TEST_USE"); }
      #[cfg(test)]
      mod tests {
        fn t() { let s = r#"}"#; let c = '"'; CommandError::with_code("m", "TEST_ONLY"); }
      }
      fn g() { CommandError::with_code("m", "AFTER_MOD"); }`;
    expect(
      parseWithCodeCalls(src, parseStrConsts(src), "x.rs", {}).map((c) => c.code),
    ).toEqual(["AFTER_TEST_USE", "AFTER_MOD"]);
  });
  it("fails on a computed code whose call site is not listed", () => {
    const src = `fn f() { CommandError::with_code(msg, code); }`;
    expect(() => parseWithCodeCalls(src, new Map(), "x.rs", {})).toThrow(
      /computed code.*x\.rs::code/,
    );
  });
  it("fails on a with_code code that is neither in the frontend set nor in RUST_ONLY", () => {
    const problems = findMismatches({
      rust: [{ code: "W_LIT", where: "x.rs:1" }],
      mentioned: new Set(["W_LIT"]),
      frontend: [],
      frontendOnly: {},
      rustOnly: {},
    });
    expect(problems.map((p) => p.name)).toEqual(["W_LIT"]);
  });
  it("fails on a RUST_ONLY entry whose Rust code is gone", () => {
    const problems = findMismatches({
      rust: [],
      mentioned: new Set(),
      frontend: [],
      frontendOnly: {},
      rustOnly: { GONE: "r" },
    });
    expect(problems[0].kind).toMatch(/stale RUST_ONLY entry \(no such Rust code\)/);
  });
});

describe("failure cases", () => {
  it("passes when both sides agree", () => {
    expect(run(RUST, FRONTEND)).toEqual([]);
  });
  it("fails on a Rust code without a frontend entry", () => {
    const rust = RUST.replace('"A_TWO"]', '"A_TWO", "A_NEW"]');
    const problems = run(rust, FRONTEND);
    expect(problems).toHaveLength(1);
    expect(problems[0]).toMatchObject({ name: "A_NEW", where: "x.rs:5" });
    expect(problems[0].kind).toMatch(/missing in KNOWN_ERROR_CODES/);
  });
  it("fails on a frontend entry no Rust file names", () => {
    const problems = run(
      RUST,
      FRONTEND.replace('"A_TWO",', '"A_TWO",\n  "A_STALE",'),
    );
    expect(problems).toHaveLength(1);
    expect(problems[0]).toMatchObject({ name: "A_STALE" });
    expect(problems[0].kind).toMatch(/not named by any Rust file/);
  });
  it("accepts a frontend entry that Rust names outside the code lists", () => {
    expect(
      run(RUST, FRONTEND.replace('"A_TWO",', '"A_TWO",\n  "A_DIRECT",'), [
        "A_DIRECT",
      ]),
    ).toEqual([]);
  });
  it("accepts allow-listed codes on either side", () => {
    expect(
      run(
        RUST,
        FRONTEND.replace('  "A_TWO",\n', ""),
        [],
        {},
        { A_TWO: "reason" },
      ),
    ).toEqual([]);
    expect(
      run(RUST, FRONTEND.replace('"A_TWO",', '"A_TWO",\n  "A_FRONT",'), [], {
        A_FRONT: "reason",
      }),
    ).toEqual([]);
  });
  it("fails on a stale allow-list entry", () => {
    const bothSides = run(RUST, FRONTEND, [], {}, { A_ONE: "reason" });
    expect(bothSides.map((p) => p.name)).toEqual(["A_ONE"]);
    expect(bothSides[0].kind).toMatch(/stale RUST_ONLY/);
    const nowhere = run(RUST, FRONTEND, [], { GONE: "reason" });
    expect(nowhere.map((p) => p.name)).toEqual(["GONE"]);
    expect(nowhere[0].kind).toMatch(/stale FRONTEND_ONLY/);
    const named = run(
      RUST,
      FRONTEND.replace('"A_TWO",', '"A_TWO",\n  "A_X",'),
      ["A_X"],
      { A_X: "reason" },
    );
    expect(named.map((p) => p.name)).toEqual(["A_X"]);
  });
});

describe("the repository", () => {
  it("has no mismatch, and every allow-list entry has a reason", () => {
    expect(checkRepo(REPO_ROOT).problems).toEqual([]);
    for (const reason of [
      ...Object.values(FRONTEND_ONLY),
      ...Object.values(RUST_ONLY),
    ]) {
      expect(reason.trim()).not.toBe("");
    }
  });
  it("fails on a copy of the repo where a Rust code has no frontend entry", () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), "error-codes-"));
    try {
      const rel = "crates/core/src/ai/error_codes.rs";
      const feRel = "apps/smart-ssh-community/frontend/src/api/errorCodes.ts";
      fs.cpSync(path.join(REPO_ROOT, "crates"), path.join(root, "crates"), {
        recursive: true,
        filter: (src) =>
          fs.statSync(src).isDirectory()
            ? !/[\\/](target|node_modules)$/.test(src)
            : src.endsWith(".rs"),
      });
      fs.mkdirSync(path.dirname(path.join(root, feRel)), { recursive: true });
      fs.copyFileSync(path.join(REPO_ROOT, feRel), path.join(root, feRel));
      const p = path.join(root, rel);
      fs.writeFileSync(
        p,
        fs
          .readFileSync(p, "utf8")
          .replace(
            '"AI_AUTH_FAILED",',
            '"AI_AUTH_FAILED",\n        "AI_BRAND_NEW",',
          ),
      );
      const res = spawnSync(
        "node",
        [path.join(REPO_ROOT, "scripts/check-error-codes.mjs"), "--root", root],
        { encoding: "utf8" },
      );
      expect(res.status).toBe(1);
      expect(res.stderr).toContain("AI_BRAND_NEW");
      expect(res.stderr).toContain(`${rel}:`);
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  });
});
