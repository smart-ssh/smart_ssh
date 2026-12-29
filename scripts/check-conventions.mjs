// Repository conventions guard (issue #858, AGENTS.md "Testing conventions"):
//  1. No new `*_tests.rs` files; the built-in list of existing ones may only shrink.
//  2. `LOCAL_SERVER_ID` / `local_server` must not appear in core/filter or core/risk.
//  3. Every crate manifest under crates/ and apps/ inherits the workspace lint table (issue #890).
//  4. The `shell_syntax` library is provided only by `crates/shell-syntax`, per `cargo metadata` (issue #2064).
import fs from "node:fs";
import { execFileSync } from "node:child_process";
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
const SHELL_SYNTAX_LIB = "shell_syntax";

/**
 * The security-critical path list covers `crates/shell-syntax/`, but which
 * package is linked as the `shell_syntax` library is decided by manifest
 * entries outside it. This reads Cargo's own resolution (`cargo metadata`
 * output) instead of the manifest text, so every spelling Cargo accepts
 * (inherited, renamed, table form, patched, other key) is judged by what it
 * resolves to: no package other than `crates/shell-syntax` may provide the
 * `shell_syntax` library, and every resolved dependency under that crate name
 * must be that package; `crates/shell-syntax` must be a workspace member.
 * Metadata is read with `--all-features` so optional
 * dependencies are covered too.
 */
export function checkShellSyntaxMetadata(metadata, root = REPO_ROOT) {
  const problems = [];
  const expectedManifest = path.posix.join(root.split(path.sep).join("/"), SHELL_SYNTAX_DIR, "Cargo.toml");
  const norm = (p) => String(p).split(path.sep).join("/");
  const expected = metadata.packages.find((p) => norm(p.manifest_path) === expectedManifest);
  if (!expected || !metadata.workspace_members.includes(expected.id)) {
    problems.push(`\`${SHELL_SYNTAX_DIR}\` is not a workspace member (issue #2064)`);
    return problems;
  }
  const byId = new Map(metadata.packages.map((p) => [p.id, p]));
  for (const pkg of metadata.packages) {
    const providesLib = pkg.targets.some(
      (t) => t.name.replace(/-/g, "_") === SHELL_SYNTAX_LIB && t.kind.some((k) => /lib|proc-macro/.test(k)),
    );
    if (providesLib && pkg.id !== expected.id) {
      problems.push(
        `package \`${pkg.name}\` (${norm(pkg.manifest_path)}) provides the \`${SHELL_SYNTAX_LIB}\` library; only \`${SHELL_SYNTAX_DIR}\` may (issue #2064)`,
      );
    }
  }
  // Declared dependencies, whatever features enable them: an optional or
  // target-specific entry that only a non-default feature turns on is still
  // judged by where it points.
  const expectedDir = expectedManifest.slice(0, -"/Cargo.toml".length);
  for (const pkg of metadata.packages) {
    if (!metadata.workspace_members.includes(pkg.id)) continue;
    for (const dep of pkg.dependencies ?? []) {
      const linkedAs = (dep.rename ?? dep.name).replace(/-/g, "_");
      if (linkedAs !== SHELL_SYNTAX_LIB) continue;
      if (!dep.path || norm(dep.path) !== expectedDir) {
        problems.push(
          `\`${pkg.name}\` declares a \`${SHELL_SYNTAX_LIB}\` dependency that does not point at the in-repo \`${SHELL_SYNTAX_DIR}\` crate (issue #2064)`,
        );
      }
    }
  }
  for (const node of metadata.resolve?.nodes ?? []) {
    for (const dep of node.deps ?? []) {
      if (dep.name === SHELL_SYNTAX_LIB && dep.pkg !== expected.id) {
        const dependant = byId.get(node.id)?.name ?? node.id;
        const target = byId.get(dep.pkg)?.name ?? dep.pkg;
        problems.push(
          `\`${dependant}\` links \`${SHELL_SYNTAX_LIB}\` from package \`${target}\`, not the in-repo \`${SHELL_SYNTAX_DIR}\` crate (issue #2064)`,
        );
      }
    }
  }
  return problems;
}

function readCargoMetadata(root) {
  const out = execFileSync("cargo", ["metadata", "--locked", "--all-features", "--format-version", "1"], {
    cwd: root,
    encoding: "utf8",
    maxBuffer: 256 * 1024 * 1024,
  });
  return JSON.parse(out);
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
  // Only a real workspace has a resolution to read (the unit tests use bare trees).
  if (fs.existsSync(path.join(root, "Cargo.toml"))) {
    problems.push(...checkShellSyntaxMetadata(readCargoMetadata(root), root));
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
