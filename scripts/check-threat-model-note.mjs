// Issue #864: a pull request that touches a security-critical path
// (.github/security-paths.txt) must change THREAT-MODEL.md or carry the line
// `Threat model: no change – <reason>` in its description.
//
// Usage: node scripts/check-threat-model-note.mjs --body-file <file> \
//          [--changed-files <file>]   (NUL-separated paths, default: stdin;
//          from `git diff --name-only --no-renames -z`) \
//          [--threat-model-updated yes|no]   (default: no)
//        node scripts/check-threat-model-note.mjs --print-format
//          prints the list format this script reads (`changed-files-nul`) and
//          exits; the workflow uses it to refuse a base branch whose script
//          predates that format.
//
// `--threat-model-updated yes` is the caller's statement, computed from git in
// the pull request checkout, that THREAT-MODEL.md is a regular file with a
// content change (status A/M, non-zero diff). A listing alone is no update:
// with `--no-renames` a deletion or move is listed too.
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

// En dash or hyphen; the reason needs at least 10 characters.
export const NOTE_RE = /^Threat model: no change [–-] \S.{9,}/m;

export function parseSecurityPaths(text) {
  return text
    .split(/\r?\n/)
    .map((l) => l.trim())
    .filter((l) => l !== "" && !l.startsWith("#"));
}

export function isTestFile(file) {
  const base = file.split("/").pop() ?? "";
  return (
    file.split("/").slice(0, -1).includes("tests") ||
    base === "tests.rs" ||
    /^tests_.*\.rs$/.test(base) ||
    /_tests\.rs$/.test(base) ||
    /\.test\.tsx?$/.test(base)
  );
}

/**
 * Test code inside a security-critical prefix (stricter than `isTestFile`,
 * which other scripts use for non-security purposes): only a crate's top-level
 * `tests/` folder (`crates/<name>/tests/…`) and `*.test.ts(x)` files. Files
 * named `tests.rs`, `tests_*.rs` or `*_tests.rs` under `src/` are production
 * modules here.
 */
export function isSecurityTestFile(file) {
  const f = file.toLowerCase();
  return /^crates\/[^/]+\/tests\//.test(f) || /\.test\.tsx?$/.test(f);
}

/** Removes HTML comments (rendered invisibly); an unterminated one hides the rest. */
function stripHtmlComments(text) {
  return text.replace(/<!--[\s\S]*?(?:-->|$)/g, "");
}

/**
 * Returns null when fine, else { matches, message }. `threatModelUpdated` says
 * whether THREAT-MODEL.md really received a content change in this pull
 * request (decided by the caller from git, see the CLI header); listing it in
 * `changedFiles` alone does not count.
 */
export function findThreatModelProblems(changedFiles, body, prefixes, threatModelUpdated = false) {
  const files = changedFiles.filter((f) => f !== "");
  const lowerPrefixes = prefixes.map((p) => p.toLowerCase());
  const matches = files.filter(
    (f) => !isSecurityTestFile(f) && lowerPrefixes.some((p) => f.toLowerCase().startsWith(p)),
  );
  if (matches.length === 0) return null;
  if (files.includes("THREAT-MODEL.md") && threatModelUpdated) return null;
  if (NOTE_RE.test(stripHtmlComments((body ?? "").replace(/\r\n/g, "\n")))) return null;
  return {
    matches,
    message:
      "This pull request touches security-critical paths:\n" +
      matches.map((m) => `  - ${m}`).join("\n") +
      "\nFix it in one of two ways:\n" +
      "  1. update THREAT-MODEL.md in this pull request, or\n" +
      "  2. add a line to the description: `Threat model: no change – <reason>` (reason of at least 10 characters), then edit/save the description to re-run.",
  };
}

export function loadSecurityPaths(root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..")) {
  return parseSecurityPaths(fs.readFileSync(path.join(root, ".github", "security-paths.txt"), "utf8"));
}

function arg(name) {
  const i = process.argv.indexOf(name);
  return i >= 0 ? process.argv[i + 1] : undefined;
}

export const LIST_FORMAT = "changed-files-nul";

function main() {
  if (process.argv.includes("--print-format")) {
    console.log(LIST_FORMAT);
    return;
  }
  try {
    const changedFile = arg("--changed-files");
    const bodyFile = arg("--body-file");
    const raw = fs.readFileSync(changedFile ?? 0, "utf8");
    // `git diff -z` terminates every path with NUL; a non-empty list without
    // one is the old newline format and would otherwise pass as one odd name.
    if (raw !== "" && !raw.includes("\0")) {
      throw new Error("changed-files list is not NUL-separated (use `git diff --name-only --no-renames -z`)");
    }
    const changed = raw.split("\0");
    const body = bodyFile ? fs.readFileSync(bodyFile, "utf8") : "";
    const updatedArg = arg("--threat-model-updated") ?? "no";
    if (updatedArg !== "yes" && updatedArg !== "no") {
      throw new Error(`--threat-model-updated must be "yes" or "no", got "${updatedArg}"`);
    }
    const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
    const problem = findThreatModelProblems(
      changed,
      body,
      loadSecurityPaths(root),
      updatedArg === "yes",
    );
    if (problem) {
      console.error(problem.message);
      process.exitCode = 1;
      return;
    }
    console.log("threat-model note ok.");
  } catch (err) {
    console.error(`threat-model note check failed: ${err.stack ?? err}`);
    process.exitCode = 1;
  }
}

// Node reports `import.meta.url` with symlinks resolved, `process.argv[1]` as
// given; compare real paths, or a symlinked location (macOS /var -> /private/var)
// would skip main() and exit 0 without checking anything.
if (process.argv[1] && fs.realpathSync(process.argv[1]) === fs.realpathSync(fileURLToPath(import.meta.url))) {
  main();
}
