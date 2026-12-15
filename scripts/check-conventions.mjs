// Repository conventions guard (issue #858, AGENTS.md "Testing conventions"):
//  1. No new `*_tests.rs` files; the built-in list of existing ones may only shrink.
//  3. Every crate manifest under crates/ and apps/ inherits the workspace lint table (issue #890).
//  4. Every `shell-syntax` dependency resolves to `crates/shell-syntax` (issue #2064).
//  2. `LOCAL_SERVER_ID` / `local_server` must not appear in core/filter or core/risk.
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

/** Existing `*_tests.rs` files (repo-relative, forward slashes). Only ever remove entries. */
export const EXISTING_TESTS_RS = [
  "crates/app-logic/src/database_startup/instance_lock_tests.rs",
  "crates/app-shell/src/commands/sftp/local_path_tests.rs",
  "crates/app-shell/src/commands/sftp/revocation_tests.rs",
  "crates/app-shell/src/commands/sftp/size_limit_tests.rs",
  "crates/core/src/filter/adversarial_tests.rs",
  "crates/core/src/filter/property_tests.rs",
  "crates/core/src/risk/property_tests.rs",
];

export const GUARDED_DIRS = ["crates/core/src/filter", "crates/core/src/risk"];
export const FORBIDDEN_IDENTIFIERS = ["LOCAL_SERVER_ID", "local_server"];

const SKIP_DIRS = new Set(["target", "node_modules", ".git"]);

function walk(dir, out = []) {
  if (!fs.existsSync(dir)) return out;
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    if (SKIP_DIRS.has(entry.name)) continue;
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) walk(full, out);
    else out.push(full);
  }
  return out;
}

const rel = (root, file) => path.relative(root, file).split(path.sep).join("/");

const SHELL_SYNTAX_DIR = "crates/shell-syntax";

/**
 * The security-critical path list covers `crates/shell-syntax/`, but which
 * package is linked under the name `shell-syntax` is decided by manifest
 * entries outside it. Returns problems for entries of one manifest (`rel` is
 * its repo-relative path) that do not point at the in-repo crate: a `path`
 * that does not resolve to `crates/shell-syntax`, a `package = "…"` rename,
 * a registry/git source, or a form this check cannot read (fail closed).
 * `workspace = true` entries are fine; the root entry is checked itself.
 */
export function checkShellSyntaxEntries(rel, text) {
  const problems = [];
  const lines = text.split(/\r?\n/);
  const entries = [];
  let section = "";
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i].trim();
    const header = /^\[([^\]]+)\]/.exec(line);
    if (header) {
      section = header[1].trim();
      if (/(^|\.)["']?shell-syntax["']?$/.test(section) && /dependencies/.test(section)) {
        let body = "";
        for (let j = i + 1; j < lines.length && !lines[j].trim().startsWith("["); j++) body += lines[j] + "\n";
        entries.push({ line: i + 1, body });
      }
      continue;
    }
    if (/^["']?shell-syntax["']?\s*=/.test(line) && /dependencies/.test(section)) {
      entries.push({ line: i + 1, body: line.slice(line.indexOf("=") + 1) });
    } else if (/\bpackage\s*=\s*["']shell-syntax["']/.test(line)) {
      problems.push(`${rel}:${i + 1}: another dependency name is redirected to the \`shell-syntax\` package (issue #2064)`);
    }
  }
  const manifestDir = path.posix.dirname(rel);
  for (const { line, body } of entries) {
    const bad = (why) =>
      problems.push(
        `${rel}:${line}: \`shell-syntax\` dependency ${why}; it must be the in-repo \`${SHELL_SYNTAX_DIR}\` crate (issue #2064)`,
      );
    if (/\bpackage\s*=/.test(body)) {
      bad("sets `package`");
      continue;
    }
    if (/\b(git|registry|registry-index)\s*=/.test(body)) {
      bad("uses a git or registry source");
      continue;
    }
    const pathMatch = /\bpath\s*=\s*"([^"]*)"/.exec(body);
    if (pathMatch) {
      const resolved = path.posix.normalize(path.posix.join(manifestDir, pathMatch[1]));
      if (resolved !== SHELL_SYNTAX_DIR) bad(`has path \`${pathMatch[1]}\`, which is not that crate`);
    } else if (!/\bworkspace\s*=\s*true\b/.test(body)) {
      bad("has neither a `path` nor `workspace = true`");
    }
  }
  return problems;
}

export function checkConventions(root = REPO_ROOT, existing = EXISTING_TESTS_RS) {
  const problems = [];
  const crates = path.join(root, "crates");
  const found = walk(crates)
    .filter((f) => f.endsWith("_tests.rs"))
    .map((f) => rel(root, f));
  for (const f of found) {
    if (!existing.includes(f)) {
      problems.push(
        `${f}: new \`*_tests.rs\` file; use \`<module>/tests_<topic>.rs\` (AGENTS.md, Testing conventions)`,
      );
    }
  }
  for (const f of existing) {
    if (!fs.existsSync(path.join(root, f))) {
      problems.push(`${f}: listed in scripts/check-conventions.mjs but no longer exists; remove it from the list`);
    }
  }
  for (const dir of GUARDED_DIRS) {
    for (const file of walk(path.join(root, dir))) {
      if (!file.endsWith(".rs")) continue;
      const text = fs.readFileSync(file, "utf8");
      for (const id of FORBIDDEN_IDENTIFIERS) {
        if (text.includes(id)) {
          problems.push(
            `${rel(root, file)}: \`${id}\` must not appear in filter/risk code (AGENTS.md, "No special-casing the local pseudo-server")`,
          );
        }
      }
    }
  }
  for (const group of ["crates", "apps"]) {
    const groupDir = path.join(root, group);
    if (!fs.existsSync(groupDir)) continue;
    for (const entry of fs.readdirSync(groupDir, { withFileTypes: true })) {
      const manifest = path.join(groupDir, entry.name, "Cargo.toml");
      if (!entry.isDirectory() || !fs.existsSync(manifest)) continue;
      const text = fs.readFileSync(manifest, "utf8");
      if (!/^\[lints\]\s*\n\s*workspace\s*=\s*true\s*$/m.test(text)) {
        problems.push(`${rel(root, manifest)}: missing \`[lints]\\nworkspace = true\` (issue #890)`);
      }
    }
  }
  const manifests = [path.join(root, "Cargo.toml"), ...walk(crates), ...walk(path.join(root, "apps"))].filter(
    (f) => path.basename(f) === "Cargo.toml" && fs.existsSync(f),
  );
  for (const manifest of manifests) {
    problems.push(...checkShellSyntaxEntries(rel(root, manifest), fs.readFileSync(manifest, "utf8")));
  }
  return problems;
}

function main() {
  try {
    const problems = checkConventions();
    if (problems.length > 0) {
      console.error(`Convention check failed (${problems.length} problem(s)):`);
      for (const p of problems) console.error(`  - ${p}`);
      process.exitCode = 1;
      return;
    }
    console.log("Conventions ok.");
  } catch (err) {
    console.error(`Convention check failed to run: ${err.stack ?? err}`);
    process.exitCode = 1;
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main();
}
