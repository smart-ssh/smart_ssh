#!/usr/bin/env node
// ADR 0176 / issue #2055: the compile-time half of "shell-syntax does no I/O".
// The clippy lints in `crates/shell-syntax/clippy.toml` cannot see every spelling of
// `include_str!` / `env!` and friends, so this check asks the compiler instead:
// after `cargo check --all-targets` it reads the dep-info of every target of the
// crate and fails on an environment dependency (`# env-dep:` line: `env!`,
// `option_env!`) or an input file that is not a `.rs` file inside the crate
// (`include_str!`, `include_bytes!`, `include!`, whatever the spelling or nesting).
// Usage: node scripts/check-shell-syntax-io.mjs   (from the repository root)
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const CRATE_DIR = "crates/shell-syntax";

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
 * Returns the problems of one dep-info file: every environment dependency and every
 * input that is not a `.rs` file inside `crateDir`. Paths are taken relative to `root`.
 */
export function findViolations(depInfo, crateDir = CRATE_DIR, root = ".") {
  const problems = [];
  const crateAbs = path.resolve(root, crateDir) + path.sep;
  for (const line of depInfo.split("\n")) {
    if (line.startsWith("# env-dep:")) {
      problems.push(`environment dependency: ${line.slice("# env-dep:".length).split("=")[0]}`);
      continue;
    }
    if (line.startsWith("#") || line.trim() === "") continue;
    // `target: a b c` (first rule) or `a:` (empty rule per input); the target is not an input.
    const colon = line.search(/:(\s|$)/);
    const inputs = splitPrerequisites(colon === -1 ? line : line.slice(colon + 1));
    for (const input of inputs) {
      const abs = path.resolve(root, input);
      if (!abs.startsWith(crateAbs) || !abs.endsWith(".rs")) {
        problems.push(`input outside the crate's own Rust sources: ${input}`);
      }
    }
  }
  return [...new Set(problems)];
}

function main() {
  const target = fs.mkdtempSync(path.join(os.tmpdir(), "shell-syntax-io-"));
  const out = execFileSync(
    "cargo",
    ["check", "-p", "shell-syntax", "--all-targets", "--all-features", "--locked",
      "--target-dir", target, "--message-format=json"],
    { encoding: "utf8", maxBuffer: 1 << 28, stdio: ["ignore", "pipe", "inherit"] },
  );
  const crateAbs = path.resolve(CRATE_DIR) + path.sep;
  const depFiles = new Set();
  for (const line of out.split("\n")) {
    if (!line.startsWith("{")) continue;
    const msg = JSON.parse(line);
    if (msg.reason !== "compiler-artifact" || !msg.target.src_path.startsWith(crateAbs)) continue;
    for (const f of msg.filenames) {
      const stem = path.basename(f).replace(/\.[^.]+$/, "").replace(/^lib/, "");
      depFiles.add(path.join(path.dirname(f), `${stem}.d`));
    }
  }
  if (depFiles.size === 0) throw new Error("no dep-info found for shell-syntax");
  let failed = false;
  for (const file of depFiles) {
    for (const p of findViolations(fs.readFileSync(file, "utf8"))) {
      console.error(`::error::shell-syntax (${path.basename(file)}): ${p} (ADR 0176)`);
      failed = true;
    }
  }
  fs.rmSync(target, { recursive: true, force: true });
  if (failed) process.exit(1);
  console.log(`shell-syntax: ${depFiles.size} dep-info file(s), no environment or file dependency.`);
}

if (import.meta.url === `file://${process.argv[1]}`) main();
