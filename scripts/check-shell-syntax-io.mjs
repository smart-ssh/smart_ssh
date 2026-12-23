#!/usr/bin/env node
// ADR 0176 / issue #2055: the compile-time half of "shell-syntax does no I/O".
// The clippy lints in `crates/shell-syntax/clippy.toml` cannot see every spelling of
// `include_str!` / `env!` and friends, so this check asks the compiler instead: it runs
// `cargo check` and reads the dep-info of every target of the crate. It fails on an
// environment dependency (`# env-dep:` line: `env!`, `option_env!`) and on any input
// that is not a regular `.rs` file of the crate (tracked, or untracked and not ignored) (`include_str!`,
// `include_bytes!`, `include!`, `#[doc = include_str!(..)]`, whatever the spelling).
// Dep-info only describes the configuration that was compiled, so the check runs every
// profile (dev, release) with every feature set (default, none, all) and all targets, and
// refuses every `cfg` predicate other than `test`, `feature` and `debug_assertions`:
// platform-specific code cannot hide an include from the host build (the Windows and
// macOS standard libraries are not available to a Linux gate, so this part reads the
// source after comments and literals are blanked, see `findCfgViolations`).
// Usage: node scripts/check-shell-syntax-io.mjs [--root <repo>]
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const CRATE_DIR = "crates/shell-syntax";

/** `cargo check` configurations; dep-info differs per profile and feature set. */
const CONFIGURATIONS = [];
for (const profile of [[], ["--release"]]) {
  for (const features of [[], ["--no-default-features"], ["--all-features"]]) {
    CONFIGURATIONS.push([...profile, "--all-targets", ...features]);
  }
}

/** Crate file names the dep-info format cannot carry unambiguously. */
const UNSAFE_NAME = /[\u0000-\u001f\u007f\\:#]/;
const ALLOWED_CFG_WORDS = new Set(["all", "any", "not", "test", "feature", "debug_assertions"]);

/**
 * Lists the crate's files (tracked, plus untracked and not ignored, so a new module is
 * checked before it is added). Returns the realpaths of its regular files and the
 * problems: symlinks, non-regular entries and names that dep-info cannot represent.
 */
export function listCrateFiles(root = REPO_ROOT, crateDir = CRATE_DIR) {
  const problems = [];
  const files = new Set();
  const listing = execFileSync(
    "git",
    ["ls-files", "-z", "--cached", "--others", "--exclude-standard", "--", crateDir],
    { cwd: root, encoding: "utf8", maxBuffer: 1 << 26 },
  );
  for (const rel of listing.split("\0")) {
    if (!rel) continue;
    if (UNSAFE_NAME.test(rel)) {
      problems.push(`crate path with a control character, backslash, colon or '#': ${JSON.stringify(rel)}`);
      continue;
    }
    const abs = path.resolve(root, rel);
    let st;
    try {
      st = fs.lstatSync(abs);
    } catch {
      continue; // deleted in the working tree, not an input
    }
    if (!st.isFile()) {
      problems.push(`crate path is not a regular file (symlink?): ${rel}`);
      continue;
    }
    files.add(fs.realpathSync.native(abs));
  }
  return { files, problems };
}

/** Splits the prerequisites of a Makefile-style dep-info rule (`\ ` escapes a space). */
function splitPrerequisites(text) {
  const files = [];
  let cur = "";
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (c === "\\" && text[i + 1] === " ") {
      cur += " ";
      i++;
    } else if (/\s/.test(c)) {
      if (cur) files.push(cur);
      cur = "";
    } else {
      cur += c;
    }
  }
  if (cur) files.push(cur);
  return files;
}

/**
 * Returns the problems of one dep-info file: every environment dependency, every
 * unknown `#` line and every input that is not a `.rs` file of `files` (the output of
 * `listCrateFiles`). Inputs are resolved against `root` by the operating system
 * (`realpath(3)`), not lexically: `link/..` leaves the directory the link points to.
 */
export function findViolations(depInfo, { files, root = REPO_ROOT } = {}) {
  const problems = [];
  for (const line of depInfo.split("\n")) {
    if (line.startsWith("# env-dep:")) {
      problems.push(`environment dependency: ${line.slice("# env-dep:".length).split("=")[0]}`);
      continue;
    }
    if (line.startsWith("#")) {
      problems.push(`unknown dep-info line: ${line}`);
      continue;
    }
    if (line.trim() === "") continue;
    // `target: a b c` (first rule) or `a:` (empty rule per input); the target is not an input.
    const colon = line.search(/:(\s|$)/);
    const inputs = splitPrerequisites(colon === -1 ? line : line.slice(colon + 1));
    for (const input of inputs) {
      let real;
      try {
        real = fs.realpathSync.native(path.isAbsolute(input) ? input : `${path.resolve(root)}${path.sep}${input}`);
      } catch {
        problems.push(`input that is not an existing file: ${input}`);
        continue;
      }
      if (!files.has(real) || !real.endsWith(".rs")) {
        problems.push(`input that is not a Rust source file of the crate: ${input}`);
      }
    }
  }
  return [...new Set(problems)];
}

/** Replaces comments, string literals and char literals with spaces (same length). */
function blankNonCode(src) {
  let out = "";
  let i = 0;
  const blank = (from, to) => {
    out += src.slice(from, to).replace(/[^\n]/g, " ");
  };
  while (i < src.length) {
    const rest = src.slice(i);
    let m;
    if (rest.startsWith("//")) {
      const e = src.indexOf("\n", i);
      const to = e === -1 ? src.length : e;
      blank(i, to);
      i = to;
    } else if (rest.startsWith("/*")) {
      let depth = 0;
      let j = i;
      do {
        if (src.startsWith("/*", j)) (depth++, (j += 2));
        else if (src.startsWith("*/", j)) (depth--, (j += 2));
        else j++;
      } while (depth > 0 && j < src.length);
      blank(i, j);
      i = j;
    } else if ((m = /^b?r(#*)"/.exec(rest)) && !/[A-Za-z0-9_]/.test(src[i - 1] ?? "")) {
      const close = `"${m[1]}`;
      const e = src.indexOf(close, i + m[0].length);
      const to = e === -1 ? src.length : e + close.length;
      blank(i, to);
      i = to;
    } else if (src[i] === '"') {
      let j = i + 1;
      while (j < src.length && src[j] !== '"') j += src[j] === "\\" ? 2 : 1;
      blank(i, Math.min(j + 1, src.length));
      i = Math.min(j + 1, src.length);
    } else if ((m = /^'(?:\\(?:u\{[0-9a-fA-F_]*\}|x[0-9a-fA-F]{2}|.)|[^\\'\n])'/u.exec(rest))) {
      blank(i, i + m[0].length);
      i += m[0].length;
    } else {
      out += src[i++];
    }
  }
  return out;
}

/**
 * Returns the `cfg` predicates of `source` that use anything but `test`, `feature`,
 * `debug_assertions`. The scan runs on the code with comments and literals blanked, so a
 * comment between `cfg` and `(` changes nothing; a predicate built from a macro fragment
 * (`$p`), `cfg_select!` and `cfg_match!` are refused, because the predicate they use is
 * not in the text.
 */
export function findCfgViolations(source) {
  const code = blankNonCode(source);
  const problems = [];
  for (const m of code.matchAll(/(?<![A-Za-z0-9_])(?:r#)?(cfg_select|cfg_match|cfg_attr|cfg)(?![A-Za-z0-9_])\s*(!?)\s*(\()?/g)) {
    const name = m[1];
    if (name === "cfg_select" || name === "cfg_match") {
      problems.push(`'${name}' (the predicate is not in the text)`);
      continue;
    }
    if (!m[3]) {
      // A bare `cfg` token (a macro argument, a re-export): its use cannot be followed.
      problems.push(`'${name}' used without a predicate`);
      continue;
    }
    let depth = 1;
    let i = m.index + m[0].length;
    const start = i;
    let predicateEnd = -1;
    for (; i < code.length && depth > 0; i++) {
      const c = code[i];
      if (c === "(") depth++;
      else if (c === ")") depth--;
      else if (c === "," && depth === 1 && predicateEnd === -1) predicateEnd = i;
    }
    const predicate = code.slice(start, name === "cfg_attr" && predicateEnd !== -1 ? predicateEnd : i - 1);
    if (predicate.includes("$")) problems.push(`cfg predicate built from a macro fragment: ${predicate.trim()}`);
    for (const w of predicate.match(/[A-Za-z_][A-Za-z0-9_]*/g) ?? []) {
      if (!ALLOWED_CFG_WORDS.has(w)) problems.push(`cfg predicate '${w}' (only test, feature, debug_assertions are allowed)`);
    }
  }
  return [...new Set(problems)];
}

/** Dep-info files of the crate's targets in the `cargo check --message-format=json` output. */
function depInfoFiles(cargoJson, crateRealDir) {
  const depFiles = new Set();
  for (const line of cargoJson.split("\n")) {
    if (!line.startsWith("{")) continue;
    const msg = JSON.parse(line);
    if (msg.reason !== "compiler-artifact") continue;
    let src;
    try {
      src = fs.realpathSync.native(msg.target.src_path);
    } catch {
      continue;
    }
    if (!src.startsWith(crateRealDir + path.sep)) continue;
    for (const f of msg.filenames) {
      const stem = path.basename(f).replace(/\.[^.]+$/, "").replace(/^lib/, "");
      depFiles.add(path.join(path.dirname(f), `${stem}.d`));
    }
  }
  return depFiles;
}

/** Runs the whole check; returns `{ problems, depInfoCount }`. Throws when it cannot run. */
export function runCheck(root = REPO_ROOT) {
  const crateRealDir = fs.realpathSync.native(path.resolve(root, CRATE_DIR));
  const { files, problems } = listCrateFiles(root);
  for (const file of files) {
    if (!file.endsWith(".rs")) continue;
    for (const p of findCfgViolations(fs.readFileSync(file, "utf8"))) {
      problems.push(`${path.relative(crateRealDir, file)}: ${p}`);
    }
  }
  const target = fs.mkdtempSync(path.join(os.tmpdir(), "shell-syntax-io-"));
  let depInfoCount = 0;
  try {
    for (const flags of CONFIGURATIONS) {
      const out = execFileSync(
        "cargo",
        ["check", "-p", "shell-syntax", ...flags, "--locked", "--target-dir", target, "--message-format=json"],
        { cwd: root, encoding: "utf8", maxBuffer: 1 << 28, stdio: ["ignore", "pipe", "inherit"] },
      );
      const depFiles = depInfoFiles(out, crateRealDir);
      if (depFiles.size === 0) throw new Error(`no dep-info found for shell-syntax (${flags.join(" ")})`);
      for (const file of depFiles) {
        depInfoCount++;
        for (const p of findViolations(fs.readFileSync(file, "utf8"), { files, root })) {
          problems.push(`${path.basename(file)} (${flags.join(" ")}): ${p}`);
        }
      }
    }
  } finally {
    fs.rmSync(target, { recursive: true, force: true });
  }
  return { problems: [...new Set(problems)], depInfoCount };
}

function main() {
  const i = process.argv.indexOf("--root");
  const root = i === -1 ? REPO_ROOT : path.resolve(process.argv[i + 1]);
  let result;
  try {
    result = runCheck(root);
  } catch (e) {
    console.error(`::error::shell-syntax compile-time I/O check could not run: ${e.message} (ADR 0176)`);
    process.exit(1);
  }
  for (const p of result.problems) console.error(`::error::shell-syntax: ${p} (ADR 0176)`);
  if (result.problems.length > 0) process.exit(1);
  console.log(
    `shell-syntax: ${result.depInfoCount} dep-info file(s) checked, no environment or file dependency.`,
  );
}

if (path.resolve(process.argv[1] ?? "") === fileURLToPath(import.meta.url)) main();
