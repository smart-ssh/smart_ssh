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
  checkMappings,
  checkRepo,
  collectStrConsts,
  findMismatches,
  parseCodeLists,
  parseFrontendCodes,
  parseMappedCodes,
  parseCallerCodes,
  parseStrConsts,
  parseTestCodes,
  parseWithCodeCalls,
} from "../../../../scripts/check-error-codes.mjs";

const REPO_ROOT = path.resolve(__dirname, "../../../..");

const copyRepo = (edits: Record<string, (text: string) => string>) => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "error-codes-"));
  try {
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
    for (const [rel, edit] of Object.entries(edits)) {
      const p = path.join(root, rel);
      const before = fs.readFileSync(p, "utf8");
      const after = edit(before);
      expect(after).not.toBe(before);
      fs.writeFileSync(p, after);
    }
    return spawnSync(
      "node",
      [path.join(REPO_ROOT, "scripts/check-error-codes.mjs"), "--root", root],
      { encoding: "utf8", timeout: 60_000 },
    );
  } finally {
    // Also when an edit or assertion above throws; retries cover a briefly locked file (Windows).
    fs.rmSync(root, {
      recursive: true,
      force: true,
      maxRetries: 5,
      retryDelay: 100,
    });
  }
};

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
  it("collects .or_code arguments and skips the helper's own definition", () => {
    const src = `
      pub const C_CONST: &str = "C_CONST";
      pub trait ResultCodeExt<T> { fn or_code(self, code: &'static str) -> CommandResult<T>; }
      impl<T, E> ResultCodeExt<T> for Result<T, E> {
        fn or_code(self, code: &'static str) -> CommandResult<T> {
          self.map_err(|err| CommandError::with_code(err.to_string(), code))
        }
      }
      fn f() {
        a().or_code("O_LIT")?;
        b().or_code(crate::C_CONST)?;
      }`;
    expect(
      parseWithCodeCalls(src, parseStrConsts(src), "x.rs", {}).map((c) => c.code),
    ).toEqual(["O_LIT", "C_CONST"]);
  });
  it("fails on a computed .or_code argument that is not listed", () => {
    const src = `fn f() { a().or_code(pick()); }`;
    expect(() => parseWithCodeCalls(src, parseStrConsts(""), "x.rs", {})).toThrow(
      /or_code.*computed code.*x\.rs::pick\(\)/,
    );
  });
  it("fails on a computed code whose call site is not listed", () => {
    const src = `fn f() { CommandError::with_code(msg, code); }`;
    expect(() => parseWithCodeCalls(src, parseStrConsts(""), "x.rs", {})).toThrow(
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

describe("computed-site mapping functions", () => {
  const src = `
    pub const K_CODE: &str = "K_CODE";
    fn map(err: E) -> CommandError {
      tracing::warn!("a message, not a code");
      let code = match err {
        E::A => "M_ONE",
        E::B => K_CODE,
        _ => "m_fallback",
      };
      CommandError::with_code(err.to_string(), code)
    }`;
  const consts = parseStrConsts(src);
  const files = [{ file: "x.rs", src }];
  const entry = (codes: string[]) => ({
    "x.rs::code": { reason: "r", codes, mapping: { file: "x.rs", fn: "map" } },
  });
  it("reads the literals and constants of the mapping function", () => {
    expect([...parseMappedCodes(src, "map", consts, "x.rs")].sort()).toEqual([
      "K_CODE",
      "M_ONE",
      "m_fallback",
    ]);
  });
  it("passes when the list equals the mapping function", () => {
    expect(checkMappings(files, consts, entry(["M_ONE", "K_CODE", "m_fallback"]))).toEqual([]);
  });
  it("fails when the function hands out a code the list lacks", () => {
    const problems = checkMappings(files, consts, entry(["M_ONE", "K_CODE"]));
    expect(problems.map((p) => p.name)).toEqual(["m_fallback"]);
    expect(problems[0].kind).toMatch(/does not list it/);
  });
  it("fails when the list names a code the function does not hand out", () => {
    const problems = checkMappings(files, consts, entry(["M_ONE", "K_CODE", "m_fallback", "WRONG"]));
    expect(problems.map((p) => p.name)).toEqual(["WRONG"]);
    expect(problems[0].kind).toMatch(/does not hand out/);
  });
  it("fails when the mapping function is gone", () => {
    const sites = { "x.rs::code": { reason: "r", codes: [], mapping: { file: "x.rs", fn: "gone" } } };
    expect(() => checkMappings(files, consts, sites)).toThrow(/exactly one `fn gone`/);
  });
});

describe("computed-site caller arguments", () => {
  const src = `
    fn pick(a: u8, code: &'static str) -> Result<(), CommandError> {
      Err(CommandError::with_code("m", code))
    }
    fn user() {
      pick(1, "C_ONE")?;
      pick(2, K_TWO)?;
    }
    pub const K_TWO: &str = "C_TWO";
    #[cfg(test)]
    mod tests {
      fn t() { pick(3, "C_TEST_ONLY"); }
    }`;
  const consts = parseStrConsts(src);
  const files = [{ file: "x.rs", src }];
  const entry = (codes: string[]) => ({
    "x.rs::code": { reason: "r", codes, callers: { fn: "pick", arg: 1 } },
  });
  it("reads the code argument of the non-test calls", () => {
    expect([...parseCallerCodes(src, "pick", 1, consts, "x.rs")].sort()).toEqual(["C_ONE", "C_TWO"]);
  });
  it("passes when the list equals the caller codes", () => {
    expect(checkMappings(files, consts, entry(["C_ONE", "C_TWO"]))).toEqual([]);
  });
  it("fails when a caller literal was renamed", () => {
    const renamed = [{ file: "x.rs", src: src.replace('"C_ONE"', '"C_RENAMED"') }];
    const problems = checkMappings(renamed, consts, entry(["C_ONE", "C_TWO"]));
    expect(problems.map((p) => p.name).sort()).toEqual(["C_ONE", "C_RENAMED"]);
  });
  it("fails on a stale list entry", () => {
    const problems = checkMappings(files, consts, entry(["C_ONE", "C_TWO", "C_STALE"]));
    expect(problems.map((p) => p.name)).toEqual(["C_STALE"]);
    expect(problems[0].kind).toMatch(/no call of `pick` passes/);
  });
  it("fails on a computed caller argument", () => {
    expect(() => parseCallerCodes(src.replace('"C_ONE"', "some_var"), "pick", 1, consts, "x.rs")).toThrow(
      /not a string literal/,
    );
  });
});

describe("constants of one name", () => {
  const file = (name: string, value: string) => ({
    file: `crates/${name}.rs`,
    src: `pub const SAME: &str = "${value}";`,
  });
  const lookedUp = (files: { file: string; src: string }[]) => {
    const consts = collectStrConsts(files);
    consts.resolve("SAME");
    return consts.clashes();
  };
  it("fails when a looked-up name has two values, naming both files", () => {
    const problems = lookedUp([file("a", "ONE"), file("b", "TWO")]);
    expect(problems).toHaveLength(1);
    expect(problems[0].name).toBe("SAME");
    expect(problems[0].kind).toContain("crates/a.rs");
    expect(problems[0].kind).toContain("crates/b.rs");
  });
  it("passes when the values are equal", () => {
    expect(lookedUp([file("a", "ONE"), file("b", "ONE")])).toEqual([]);
  });
  it("ignores a clash nobody resolves", () => {
    const consts = collectStrConsts([file("a", "ONE"), file("b", "TWO")]);
    expect(consts.clashes()).toEqual([]);
  });
  it("fails on a copy of the repo where a code constant is defined twice", () => {
    const res = copyRepo({
      "crates/app-shell/src/commands/master_password.rs": (t) =>
        `${t}\npub const MASTER_PASSWORD_REJECTED_CODE: &str = "OTHER_VALUE";\n`,
    });
    expect(res.status).toBe(1);
    expect(res.stderr).toContain("MASTER_PASSWORD_REJECTED_CODE");
    expect(res.stderr).toContain("different values");
  }, 90_000);
});

describe("delegating arms", () => {
  const src = `
    fn map(e: E) -> &'static str {
        match e {
            E::A => "X_ONE",
            E::B => { "X_TWO" }
            E::C => X_THREE,
        }
    }
    const X_THREE: &str = "X_THREE";`;
  const consts = parseStrConsts(src);
  it("reads literal, block and constant arms", () => {
    expect([...parseMappedCodes(src, "map", consts, "x.rs")].sort()).toEqual([
      "X_ONE",
      "X_THREE",
      "X_TWO",
    ]);
  });
  it("fails on an arm that delegates, naming arm and function", () => {
    const delegating = src.replace('E::A => "X_ONE"', "E::A => inner.code()");
    expect(() => parseMappedCodes(delegating, "map", consts, "x.rs")).toThrow(
      /`fn map`.*`inner\.code\(\)`/,
    );
  });
  it("reports the file line of a delegating arm", () => {
    const delegating = src.replace('E::A => "X_ONE"', "E::A => inner.code()");
    expect(() => parseMappedCodes(delegating, "map", consts, "x.rs")).toThrow(/^x\.rs:4: /);
    const block = src.replace('{ "X_TWO" }', "{ other::code(&e) }");
    expect(() => parseMappedCodes(block, "map", consts, "x.rs")).toThrow(/^x\.rs:5: /);
  });
  it("fails on a delegating arm in a block", () => {
    const delegating = src.replace('{ "X_TWO" }', "{ other::code(&e) }");
    expect(() => parseMappedCodes(delegating, "map", consts, "x.rs")).toThrow(
      /other::code/,
    );
  });
  it("fails on a copy of the repo where a real mapping function delegates", () => {
    const res = copyRepo({
      "crates/app-shell/src/speech_models.rs": (t) =>
        t.replace(
          'ModelManagerError::Io => "speech_model_io",',
          "ModelManagerError::Io => other_code(&err),",
        ),
    });
    expect(res.status).toBe(1);
    expect(res.stderr).toContain("manager_error");
    expect(res.stderr).toContain("other_code(&err)");
  }, 90_000);
});

describe("entries without mapping or callers", () => {
  it("fails when such an entry lists codes", () => {
    const site = { "x.rs::err.code()": { reason: "r", codes: ["SOME_CODE"] } };
    const problems = checkMappings([], parseStrConsts(""), site);
    expect(problems).toHaveLength(1);
    expect(problems[0].kind).toMatch(/neither `mapping` nor `callers`/);
    expect(problems[0].name).toBe("SOME_CODE");
  });
  it("passes with an empty list", () => {
    expect(
      checkMappings([], parseStrConsts(""), {
        "x.rs::err.code()": { reason: "r", codes: [] },
      }),
    ).toEqual([]);
  });
});

describe("messages and lines of code lists", () => {
  it("names the calls, not the callee, for a callers entry", () => {
    const src = 'fn pick(a: u8, c: &str) {}\nfn t() { pick(1, "C_ONE"); }';
    const site = {
      "x.rs::code": {
        reason: "r",
        codes: ["C_STALE"],
        callers: { fn: "pick", arg: 1 },
      },
    };
    const problems = checkMappings([{ file: "x.rs", src }], parseStrConsts(""), site);
    expect(problems.map((p) => p.kind).join("\n")).toMatch(
      /a call of `pick` passes this code/,
    );
    expect(problems.map((p) => p.kind).join("\n")).toMatch(
      /no call of `pick` passes/,
    );
    expect(problems.map((p) => p.kind).join("\n")).not.toMatch(/hands out/);
  });
  it("reports an item of a multi-line list at its own line", () => {
    const src = [
      "pub const CODES: &[&str] = &[",
      '    "A_ONE",',
      '    "A_TWO",',
      "",
      '    "A_THREE",',
      "];",
    ].join("\n");
    const lines = Object.fromEntries(
      parseCodeLists(src, parseStrConsts(""), "x.rs").map((c) => [c.code, c.where]),
    );
    expect(lines).toEqual({
      A_ONE: "x.rs:2",
      A_TWO: "x.rs:3",
      A_THREE: "x.rs:5",
    });
  });
  it("reports a repeated item at its own line", () => {
    const src =
      'pub const CODES: &[&str] = &[\n    "A",\n    "B",\n    "A",\n];';
    expect(parseCodeLists(src, parseStrConsts(""), "x.rs").map((c) => c.where)).toEqual([
      "x.rs:2",
      "x.rs:3",
      "x.rs:4",
    ]);
  });
  it("fails on a CODES array type or static instead of skipping it", () => {
    expect(() =>
      parseCodeLists(
        'pub const CODES: [&str; 1] = ["A_ONE"];',
        parseStrConsts(""),
        "x.rs",
      ),
    ).toThrow(/x\.rs:1.*unsupported/);
    expect(() =>
      parseCodeLists(
        'pub static CODES: &[&str] = &["A_ONE"];',
        parseStrConsts(""),
        "x.rs",
      ),
    ).toThrow(/unsupported/);
  });
  it("still skips a plain string item named like a list", () => {
    expect(
      parseCodeLists(
        'const PREVIOUS_CODES: &str = "en de";',
        parseStrConsts(""),
        "x.rs",
      ),
    ).toEqual([]);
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
  }, 60_000);
  it("fails on a copy of the repo where a Rust code has no frontend entry", () => {
    const rel = "crates/core/src/ai/error_codes.rs";
    const res = copyRepo({
      [rel]: (t) => t.replace('"AI_AUTH_FAILED",', '"AI_AUTH_FAILED",\n        "AI_BRAND_NEW",'),
    });
    expect(res.status).toBe(1);
    expect(res.stderr).toContain("AI_BRAND_NEW");
    expect(res.stderr).toContain(`${rel}:`);
  }, 90_000);
  it("fails on a copy of the repo where an .or_code code is not covered", () => {
    const res = copyRepo({
      "crates/app-shell/src/commands/terminal.rs": (t) =>
        t.replaceAll("TERMINAL_CHANNEL_CLOSED", "TERMINAL_CHANNEL_RENAMED"),
    });
    expect(res.status).toBe(1);
    expect(res.stderr).toContain("TERMINAL_CHANNEL_RENAMED");
    expect(res.stderr).toContain("TERMINAL_CHANNEL_CLOSED");
  }, 90_000);
  it("fails on a copy of the repo where a mapping function gets a new arm", () => {
    const res = copyRepo({
      "crates/app-shell/src/commands/backup.rs": (t) =>
        t.replace('_ => "BACKUP_FAILED",', 'BackupOpError::VerificationFailed2 => "BACKUP_BRAND_NEW",\n        _ => "BACKUP_FAILED",'),
    });
    expect(res.status).toBe(1);
    expect(res.stderr).toContain("BACKUP_BRAND_NEW");
    expect(res.stderr).toMatch(/does not list it/);
  }, 90_000);
});
