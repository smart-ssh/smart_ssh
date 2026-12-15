// @vitest-environment node
//
// Issue #864: `scripts/check-threat-model-note.mjs` requires a THREAT-MODEL.md
// change or a reasoned "no change" line for PRs touching security-critical paths.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { describe, expect, it } from "vitest";
import {
  findThreatModelProblems,
  loadSecurityPaths,
} from "../../../../scripts/check-threat-model-note.mjs";

const prefixes = loadSecurityPaths();
const run = (files: string[], body = "") => findThreatModelProblems(files, body, prefixes);
const SEC = "crates/core/src/filter/engine.rs";

describe("check-threat-model-note", () => {
  it("fails: security path, no update, no note", () => {
    const r = run([SEC, "README.md"], "Some description");
    expect(r).not.toBeNull();
    expect(r!.matches).toEqual([SEC]);
    expect(r!.message).toContain(SEC);
    expect(r!.message).toContain("THREAT-MODEL.md");
  });
  it("passes: THREAT-MODEL.md changed", () => {
    expect(run([SEC, "THREAT-MODEL.md"])).toBeNull();
  });
  it("passes: valid note (en dash and hyphen)", () => {
    expect(run([SEC], "x\nThreat model: no change – only refactoring of names")).toBeNull();
    expect(run([SEC], "Threat model: no change - only refactoring of names\r\n")).toBeNull();
  });
  it("fails: note with empty or too short reason", () => {
    expect(run([SEC], "Threat model: no change – ")).not.toBeNull();
    expect(run([SEC], "Threat model: no change –")).not.toBeNull();
    expect(run([SEC], "Threat model: no change – short")).not.toBeNull();
  });
  it("fails: note not at line start", () => {
    expect(run([SEC], "see Threat model: no change – only refactoring of names")).not.toBeNull();
  });
  it("passes: only test files under a security path", () => {
    expect(
      run([
        "crates/ssh-transport/tests/integration.rs",
        "apps/smart-ssh-community/frontend/src/components/HostKeyDialog.test.tsx",
      ]),
    ).toBeNull();
  });
  it("shell-syntax: source needs the note, its test files do not", () => {
    expect(run(["crates/shell-syntax/src/lexer.rs"])).not.toBeNull();
    expect(run(["crates/shell-syntax/tests/span_smoke.rs"])).toBeNull();
  });
  it("production-named test modules under src/ count as production code", () => {
    expect(run(["crates/shell-syntax/src/parser/tests.rs"])).not.toBeNull();
    expect(run(["crates/core/src/filter/tests.rs"])).not.toBeNull();
    expect(run(["crates/core/src/filter/tests_extra.rs"])).not.toBeNull();
    expect(run(["crates/core/src/risk/engine_tests.rs"])).not.toBeNull();
  });
  it("matches prefixes case-insensitively", () => {
    expect(run(["CRATES/Shell-Syntax/src/lexer.rs"])).not.toBeNull();
  });
  it("non-ASCII names are matched", () => {
    const r = run(["crates/shell-syntax/src/lexer_ä.rs"]);
    expect(r!.matches).toEqual(["crates/shell-syntax/src/lexer_ä.rs"]);
  });
  it("both sides of a rename are checked (--no-renames lists old and new path)", () => {
    const r = run(["crates/core/src/filter/a.rs", "docs/a.rs"]);
    expect(r!.matches).toEqual(["crates/core/src/filter/a.rs"]);
  });
  it("a note inside an HTML comment does not count", () => {
    const note = "Threat model: no change – only refactoring of names";
    expect(run([SEC], `<!-- ${note} -->`)).not.toBeNull();
    expect(run([SEC], `<!--\n${note}\n-->`)).not.toBeNull();
    expect(run([SEC], `<!-- unterminated\n${note}`)).not.toBeNull();
    expect(run([SEC], `<!-- c -->\n${note}`)).toBeNull();
  });
  it("CLI reads NUL-separated file lists", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "tmn-"));
    const files = path.join(dir, "files");
    const body = path.join(dir, "body");
    fs.writeFileSync(files, "README.md\0crates/shell-syntax/src/lexer_ä.rs\0");
    fs.writeFileSync(body, "x");
    const script = path.resolve(__dirname, "../../../../scripts/check-threat-model-note.mjs");
    const r = spawnSync("node", [script, "--changed-files", files, "--body-file", body], { encoding: "utf8" });
    expect(r.status).toBe(1);
    expect(r.stderr).toContain("lexer_ä.rs");
  });
  it("passes: no security path", () => {
    expect(run(["README.md", "crates/app-shell/src/lib.rs"])).toBeNull();
  });
  it("shipped security-paths.txt parses and every path exists", () => {
    expect(prefixes.length).toBeGreaterThan(10);
    const root = path.resolve(__dirname, "../../../..");
    for (const p of prefixes) {
      const dir = path.dirname(path.join(root, p));
      const exists =
        fs.existsSync(path.join(root, p)) ||
        (fs.existsSync(dir) && fs.readdirSync(dir).some((f) => path.join(dir, f).startsWith(path.join(root, p))));
      expect(exists, p).toBe(true);
    }
  });
});
