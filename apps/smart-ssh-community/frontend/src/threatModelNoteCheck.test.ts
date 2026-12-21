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
const run = (files: string[], body = "", tmUpdated = true) =>
  findThreatModelProblems(files, body, prefixes, tmUpdated);
const script = path.resolve(__dirname, "../../../../scripts/check-threat-model-note.mjs");
const cli = (files: Buffer | string, body = "x") => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "tmn-"));
  fs.writeFileSync(path.join(dir, "files"), files);
  fs.writeFileSync(path.join(dir, "body"), body);
  return spawnSync("node", [script, "--changed-files", path.join(dir, "files"), "--body-file", path.join(dir, "body")], {
    encoding: "utf8",
  });
};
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
  it("a listed but not updated THREAT-MODEL.md is no update", () => {
    expect(run([SEC, "THREAT-MODEL.md"], "", false)).not.toBeNull();
    expect(run([SEC, "THREAT-MODEL.md"], "", true)).toBeNull();
  });
  it("CLI rejects a newline-separated list (fail closed)", () => {
    const r = cli("README.md\ncrates/core/src/filter/engine.rs\n");
    expect(r.status).toBe(1);
    expect(r.stderr).toContain("NUL");
  });
  const WORKFLOW_DIFF_ARGS = (base: string): string[] => {
    const wf = fs.readFileSync(path.resolve(__dirname, "../../../../.github/workflows/threat-model-note.yml"), "utf8");
    const line = wf.split("\n").find((l) => l.includes("git diff"));
    expect(line).toContain("--name-only --no-renames -z");
    expect(line).toContain("...HEAD");
    return ["diff", "--name-only", "--no-renames", "-z", `${base}...HEAD`];
  };
  it("real `git diff --no-renames -z` output with a rename and a non-ASCII name", () => {
    const repo = fs.mkdtempSync(path.join(os.tmpdir(), "tmn-git-"));
    const git = (...a: string[]) => {
      const r = spawnSync("git", ["-c", "core.quotepath=on", "-C", repo, ...a], { encoding: "buffer" });
      expect(r.status, a.join(" ")).toBe(0);
      return r.stdout;
    };
    git("init", "-q");
    git("config", "user.email", "t@example.com");
    git("config", "user.name", "t");
    fs.mkdirSync(path.join(repo, "crates/core/src/filter"), { recursive: true });
    fs.mkdirSync(path.join(repo, "a-docs"), { recursive: true });
    fs.writeFileSync(path.join(repo, "crates/core/src/filter/engine.rs"), "fn a() { /* long enough content */ }\n".repeat(5));
    fs.writeFileSync(path.join(repo, "crates/core/src/filter/ä.rs"), "x\n");
    git("add", ".");
    git("commit", "-qm", "base");
    git("branch", "base");
    git("mv", "crates/core/src/filter/engine.rs", "a-docs/engine.rs");
    git("commit", "-qam", "move out");
    // Same arguments as the workflow step; the destination sorts before
    // `crates/`, so git lists the new path first and the old one last.
    const diffArgs = WORKFLOW_DIFF_ARGS("base");
    const list = git(...diffArgs);
    expect(list.toString("utf8")).toBe("a-docs/engine.rs\0crates/core/src/filter/engine.rs\0");
    const r = cli(list);
    expect(r.status).toBe(1);
    expect(r.stderr).toContain("crates/core/src/filter/engine.rs");
    git("mv", "crates/core/src/filter/ä.rs", "a-docs/ä.rs");
    git("commit", "-qam", "move ä");
    const r2 = cli(git(...diffArgs));
    expect(r2.stderr).toContain("filter/ä.rs");
  });
  it("CLI: THREAT-MODEL.md listed without --threat-model-updated yes is no update; bad value fails closed", () => {
    const list = `${SEC}\0THREAT-MODEL.md\0`;
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "tmn-"));
    const files = path.join(dir, "files");
    const body = path.join(dir, "body");
    fs.writeFileSync(files, list);
    fs.writeFileSync(body, "x");
    const go = (...extra: string[]) =>
      spawnSync("node", [script, "--changed-files", files, "--body-file", body, ...extra], { encoding: "utf8" });
    expect(go().status).toBe(1);
    expect(go("--threat-model-updated", "no").status).toBe(1);
    expect(go("--threat-model-updated", "yes").status).toBe(0);
    const bad = go("--threat-model-updated", "true");
    expect(bad.status).toBe(1);
    expect(bad.stderr).toContain("--threat-model-updated");
  });
  // Git for Windows runs with core.filemode=false and the step is a bash script
  // for the Linux runner; the test drives it through bash and POSIX paths.
  it.skipIf(process.platform === "win32")("workflow step: decides from git in the PR checkout, not from the script's tree", () => {
    const wf = fs.readFileSync(path.resolve(__dirname, "../../../../.github/workflows/threat-model-note.yml"), "utf8");
    const anchor = "name: Check THREAT-MODEL.md note\n";
    expect(wf).toContain(anchor);
    const step = wf.split(anchor).pop()!.split("run: |\n").pop()!.replace(/^ {10}/gm, "");
    const root = path.resolve(__dirname, "../../../../");
    // The script lives in its own tree; the checkout (cwd) has none of it.
    const scriptTree = fs.mkdtempSync(path.join(os.tmpdir(), "tmn-script-"));
    fs.mkdirSync(path.join(scriptTree, "scripts"));
    fs.mkdirSync(path.join(scriptTree, ".github"));
    fs.copyFileSync(script, path.join(scriptTree, "scripts/check-threat-model-note.mjs"));
    fs.copyFileSync(path.join(root, ".github/security-paths.txt"), path.join(scriptTree, ".github/security-paths.txt"));
    const repo = fs.mkdtempSync(path.join(os.tmpdir(), "tmn-wf-"));
    // The workflow's `base/` checkout (untracked, so git ignores it for the diff).
    fs.cpSync(scriptTree, path.join(repo, "base"), { recursive: true });
    const git = (...a: string[]) => {
      const r = spawnSync("git", ["-C", repo, ...a], { encoding: "utf8" });
      expect(r.status, a.join(" ")).toBe(0);
    };
    const wfRun = (body: string) =>
      spawnSync("bash", ["-eo", "pipefail", "-c", step], {
        cwd: repo,
        encoding: "utf8",
        env: { ...process.env, PR_BODY: body, BASE_REF: "main", RUNNER_TEMP: fs.mkdtempSync(path.join(os.tmpdir(), "tmn-rt-")) },
      });
    // PR-side copies that would wave everything through: the step must not run them.
    fs.mkdirSync(path.join(repo, "scripts"));
    fs.mkdirSync(path.join(repo, ".github"));
    fs.writeFileSync(path.join(repo, "scripts/check-threat-model-note.mjs"), "process.exit(0);\n");
    fs.writeFileSync(path.join(repo, ".github/security-paths.txt"), "# emptied\n");
    git("init", "-q");
    git("config", "user.email", "t@example.com");
    git("config", "user.name", "t");
    fs.mkdirSync(path.join(repo, "crates/core/src/filter"), { recursive: true });
    fs.writeFileSync(path.join(repo, "crates/core/src/filter/engine.rs"), "a\n");
    fs.writeFileSync(path.join(repo, "THREAT-MODEL.md"), "model\n");
    git("add", ".");
    git("commit", "-qm", "base");
    git("update-ref", "refs/remotes/origin/main", "HEAD");
    const reset = () => git("reset", "-q", "--hard", "origin/main");
    const touchSec = () => {
      fs.writeFileSync(path.join(repo, "crates/core/src/filter/engine.rs"), "b\n");
      git("commit", "-qam", "sec");
    };
    // Only the mode of the document changes: listed by git, no content change.
    touchSec();
    git("update-index", "--chmod=+x", "THREAT-MODEL.md");
    git("commit", "-qm", "mode");
    expect(wfRun("x").status, "mode-only change").toBe(1);
    // Document deleted.
    reset();
    touchSec();
    git("rm", "-q", "THREAT-MODEL.md");
    git("commit", "-qm", "rm");
    expect(wfRun("x").status, "deleted").toBe(1);
    // Real content update.
    reset();
    touchSec();
    fs.writeFileSync(path.join(repo, "THREAT-MODEL.md"), "model\nmore\n");
    git("commit", "-qam", "tm");
    const ok = wfRun("x");
    expect(ok.status, ok.stderr).toBe(0);
    // Without a document change nor a note it fails; with the note it passes.
    reset();
    touchSec();
    expect(wfRun("x").status).toBe(1);
    expect(wfRun("Threat model: no change – nothing relevant here").status).toBe(0);
    // Executable on the base, the PR only turns it back into a regular file:
    // the ls-tree guard passes, so only the non-zero content diff rejects it.
    reset();
    git("update-index", "--chmod=+x", "THREAT-MODEL.md");
    fs.chmodSync(path.join(repo, "THREAT-MODEL.md"), 0o755);
    git("commit", "-qm", "base exec");
    git("update-ref", "refs/remotes/origin/main", "HEAD");
    touchSec();
    git("update-index", "--chmod=-x", "THREAT-MODEL.md");
    git("commit", "-qm", "mode back");
    expect(wfRun("x").status, "mode-only change from executable base").toBe(1);
    // The document's path at HEAD is not a regular blob: the ls-tree guard
    // rejects it although git reports an added/modified path with a content diff.
    const replaceDoc = (kind: string) => {
      reset();
      touchSec();
      git("rm", "-q", "THREAT-MODEL.md");
      if (kind === "directory") {
        fs.mkdirSync(path.join(repo, "THREAT-MODEL.md"));
        fs.writeFileSync(path.join(repo, "THREAT-MODEL.md/x.md"), "new content\n");
        git("add", "THREAT-MODEL.md/x.md");
      } else if (kind === "symlink") {
        fs.symlinkSync("crates/core/src/filter/engine.rs", path.join(repo, "THREAT-MODEL.md"));
        git("add", "THREAT-MODEL.md");
      } else {
        const head = spawnSync("git", ["-C", repo, "rev-parse", "HEAD"], { encoding: "utf8" }).stdout.trim();
        git("update-index", "--add", "--cacheinfo", `160000,${head},THREAT-MODEL.md`);
      }
      git("commit", "-qm", kind);
    };
    for (const kind of ["directory", "symlink", "gitlink"]) {
      replaceDoc(kind);
      expect(wfRun("x").status, `${kind} at the document's path`).toBe(1);
    }
  }, 60_000);
  // On macOS the temp dir is reached through the /var -> /private/var symlink:
  // node resolves import.meta.url but not argv[1], so main() used to be skipped.
  it.skipIf(process.platform === "win32")("CLI: runs the check when started through a symlinked directory", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "tmn-link-"));
    const real = path.join(dir, "real");
    fs.mkdirSync(path.join(real, "scripts"), { recursive: true });
    fs.mkdirSync(path.join(real, ".github"));
    fs.copyFileSync(script, path.join(real, "scripts/check-threat-model-note.mjs"));
    fs.copyFileSync(path.resolve(path.dirname(script), "../.github/security-paths.txt"), path.join(real, ".github/security-paths.txt"));
    fs.symlinkSync(real, path.join(dir, "link"));
    const files = path.join(dir, "files");
    const body = path.join(dir, "body");
    fs.writeFileSync(files, `${SEC}\0`);
    fs.writeFileSync(body, "x");
    const r = spawnSync("node", [path.join(dir, "link/scripts/check-threat-model-note.mjs"), "--changed-files", files, "--body-file", body], { encoding: "utf8" });
    expect(r.status).toBe(1);
    expect(r.stderr).toContain(SEC);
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

describe("check-threat-model-note: rules come from the checked-out script's tree", () => {
  it("a PR that drops a prefix is still judged by the base copy of the path list", () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), "tmn-"));
    try {
      const repo = path.resolve(__dirname, "../../../..");
      for (const [src, dst] of [
        ["scripts/check-threat-model-note.mjs", "base/scripts/check-threat-model-note.mjs"],
        [".github/security-paths.txt", "base/.github/security-paths.txt"],
        [".github/security-paths.txt", "pr/.github/security-paths.txt"],
      ]) {
        fs.mkdirSync(path.dirname(path.join(root, dst)), { recursive: true });
        fs.copyFileSync(path.join(repo, src), path.join(root, dst));
      }
      // The PR head drops every prefix; the workflow runs base/scripts/…, which reads base/.github/….
      fs.writeFileSync(path.join(root, "pr/.github/security-paths.txt"), "# emptied\n");
      fs.writeFileSync(path.join(root, "changed.txt"), "crates/core/src/filter/engine.rs\0.github/security-paths.txt\0");
      fs.writeFileSync(path.join(root, "body.txt"), "no note");
      const r = spawnSync(
        process.execPath,
        [path.join(root, "base/scripts/check-threat-model-note.mjs"), "--changed-files", path.join(root, "changed.txt"), "--body-file", path.join(root, "body.txt")],
        { encoding: "utf8" },
      );
      expect(r.status).toBe(1);
      expect(r.stderr).toContain("crates/core/src/filter/engine.rs");
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  });
  it.skipIf(process.platform === "win32")("workflow step fails closed on an old base script and on symlinks in base/", () => {
    const wf = fs.readFileSync(path.resolve(__dirname, "../../../../.github/workflows/threat-model-note.yml"), "utf8");
    const step = wf.split("name: Check THREAT-MODEL.md note\n").pop()!.split("run: |\n").pop()!.replace(/^ {10}/gm, "");
    const root = path.resolve(__dirname, "../../../../");
    const mkRepo = () => {
      const repo = fs.mkdtempSync(path.join(os.tmpdir(), "tmn-fc-"));
      const git = (...a: string[]) => expect(spawnSync("git", ["-C", repo, ...a], { encoding: "utf8" }).status).toBe(0);
      git("init", "-q");
      git("config", "user.email", "t@example.com");
      git("config", "user.name", "t");
      fs.mkdirSync(path.join(repo, "crates/core/src/filter"), { recursive: true });
      fs.writeFileSync(path.join(repo, "crates/core/src/filter/engine.rs"), "a\n");
      git("add", ".");
      git("commit", "-qm", "base");
      git("update-ref", "refs/remotes/origin/main", "HEAD");
      fs.writeFileSync(path.join(repo, "crates/core/src/filter/engine.rs"), "b\n");
      git("commit", "-qam", "sec");
      return repo;
    };
    const install = (dir: string, scriptText: string) => {
      fs.mkdirSync(path.join(dir, "scripts"), { recursive: true });
      fs.mkdirSync(path.join(dir, ".github"), { recursive: true });
      fs.writeFileSync(path.join(dir, "scripts/check-threat-model-note.mjs"), scriptText);
      fs.copyFileSync(path.join(root, ".github/security-paths.txt"), path.join(dir, ".github/security-paths.txt"));
    };
    const exec = (repo: string) =>
      spawnSync("bash", ["-eo", "pipefail", "-c", step], {
        cwd: repo,
        encoding: "utf8",
        env: { ...process.env, PR_BODY: "x", BASE_REF: "main", RUNNER_TEMP: fs.mkdtempSync(path.join(os.tmpdir(), "tmn-rt-")) },
      });
    const current = fs.readFileSync(script, "utf8");
    // Sanity: a current base script judges the security-path change (red, no note).
    let repo = mkRepo();
    install(path.join(repo, "base"), current);
    let r = exec(repo);
    expect(r.status, r.stderr).toBe(1);
    expect(r.stdout + r.stderr).not.toContain("does not read");
    // A base script from before the NUL list format (stand-in: splits on
    // newlines, so the probe list is one non-security path) exits 0 on it.
    // Must be refused, not trusted.
    const oldScript = [
      'import fs from "node:fs";',
      'const i = process.argv.indexOf("--changed-files");',
      'const files = fs.readFileSync(process.argv[i + 1], "utf8").split("\\n");',
      'const hit = files.some((f) => f.startsWith("crates/core/src/filter/"));',
      'if (hit) { console.error("This pull request touches security-critical paths:\\n  - " + files.join(",")); process.exit(1); }',
      'console.log("threat-model note ok.");',
      "",
    ].join("\n");
    repo = mkRepo();
    install(path.join(repo, "base"), oldScript);
    r = exec(repo);
    expect(r.status).toBe(1);
    expect(r.stdout + r.stderr).toContain("does not read the NUL-separated");
    // A script that exits 0 without a verdict is refused too.
    repo = mkRepo();
    install(path.join(repo, "base"), 'console.log("threat-model note ok.");\n');
    r = exec(repo);
    expect(r.status).toBe(1);
    expect(r.stdout + r.stderr).toContain("does not read the NUL-separated");
    // base itself, the script, its folder and the path list as symlinks.
    const target = fs.mkdtempSync(path.join(os.tmpdir(), "tmn-target-"));
    install(target, current);
    repo = mkRepo();
    fs.symlinkSync(target, path.join(repo, "base"));
    r = exec(repo);
    expect(r.status).toBe(1);
    expect(r.stdout + r.stderr).toContain("is a symlink");
    for (const [what, link] of [
      ["script", "scripts/check-threat-model-note.mjs"],
      ["scripts dir", "scripts"],
      ["path list", ".github/security-paths.txt"],
      [".github dir", ".github"],
    ] as const) {
      repo = mkRepo();
      install(path.join(repo, "base"), current);
      const p = path.join(repo, "base", link);
      fs.rmSync(p, { recursive: true });
      fs.symlinkSync(path.join(target, link), p);
      r = exec(repo);
      expect(r.status, what).toBe(1);
      expect(r.stdout + r.stderr, what).toContain("is a symlink");
    }
  }, 60_000);
  it("the workflow runs the script from the base checkout", () => {
    const wf = fs.readFileSync(path.resolve(__dirname, "../../../../.github/workflows/threat-model-note.yml"), "utf8");
    expect(wf).toContain("script=base/scripts/check-threat-model-note.mjs");
    expect(wf).toContain('node "$script" \\');
    expect(wf).toContain("ref: ${{ github.base_ref }}");
  });
});
