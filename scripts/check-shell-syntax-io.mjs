#!/usr/bin/env node
// ADR 0176 / issue #2055: "shell-syntax does no I/O", checked for every shipped build.
// Run-time calls: `cargo clippy` with the lints of `crates/shell-syntax/clippy.toml`.
// Inline assembly can embed a file and a foreign block can link a native library,
// neither of which dep-info lists, so unsafe code and unmarked foreign blocks are forbidden.
// Compile-time access: the lints cannot see every spelling of `include_str!` / `env!`
// and friends, so this check asks the compiler instead: it runs `cargo check` and reads
// rustc's dep-info of every target of the crate. It fails on an
// environment dependency (`# env-dep:` line: `env!`, `option_env!`) and on any input
// that is not a regular `.rs` file of the crate (tracked, or untracked and not ignored)
// (`include_str!`, `include_bytes!`, `include!`, `#[doc = include_str!(..)]`, whatever
// the spelling).
// Lints and dep-info only describe the configuration that was compiled, so both run for
// every shipped target triple, with dev and release profile, debug assertions on and
// off, every combination of the crate's features and all cargo targets. A missing
// `rust-std` fails the check (`rustup target add <triple>`); no linker is needed.
// Usage: node scripts/check-shell-syntax-io.mjs [--root <repo>]
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const CRATE_DIR = "crates/shell-syntax";

/** The target triples the product is built for (Windows, macOS, Linux, Android). */
export const SHIPPED_TARGETS = [
  "x86_64-unknown-linux-gnu",
  "x86_64-pc-windows-msvc",
  "aarch64-apple-darwin",
  "x86_64-apple-darwin",
  "aarch64-linux-android",
  "x86_64-linux-android",
];

/** The app is built from here, and Cargo reads the configs of it and of its parents. */
const APP_BUILD_DIRS = ["apps", "apps/smart-ssh-community"];

/**
 * The I/O bans of the crate's `clippy.toml`, and no unsafe code in any cargo target.
 * `-D warnings` keeps a ban that the source lowers to `warn` an error. Edition 2021
 * accepts a foreign block without `unsafe`, which `unsafe_code` does not report.
 */
const CLIPPY_LEVELS = [
  "-D",
  "clippy::disallowed_methods",
  "-D",
  "clippy::disallowed_types",
  "-D",
  "clippy::disallowed_macros",
  "-D",
  "warnings",
  "-F",
  "unsafe_code",
  "-F",
  "missing_unsafe_on_extern",
];

/** Above this the feature power set gets too large; the check then fails. */
const MAX_FEATURES = 4;

/** Crate file names the dep-info format cannot carry unambiguously. */
const UNSAFE_NAME = /[\u0000-\u001f\u007f\\:#]/;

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

/**
 * Splits dep-info into the inputs, one per `<path>:` line rustc writes for each of them
 * (every space in such a path is escaped as `\ `, so nothing has to be tokenized), the
 * names of the environment dependencies and the problems with the format. Each rule
 * line (`<output>: <inputs>`) must end with exactly those inputs, so a line break inside
 * a file name cannot turn one path into several.
 */
function parseDepInfo(depInfo) {
  const escaped = [];
  const rules = [];
  const problems = [];
  for (const line of depInfo.split("\n")) {
    if (line === "") continue;
    if (line.startsWith("# env-dep:")) {
      problems.push(`environment dependency: ${line.slice("# env-dep:".length).split("=")[0]}`);
    } else if (line.startsWith("#")) {
      problems.push(`unknown dep-info line: ${line}`);
    } else if (line.endsWith(":") && !/(?<!\\) /.test(line)) {
      escaped.push(line.slice(0, -1));
    } else {
      rules.push(line);
    }
  }
  const list = `: ${escaped.join(" ")}`;
  if (escaped.length === 0 || rules.length === 0) problems.push("dep-info without a rule or without inputs");
  for (const rule of rules) {
    if (!rule.endsWith(list)) problems.push(`unknown dep-info line: ${rule}`);
  }
  return { inputs: escaped.map((p) => p.replace(/\\ /g, " ")), problems };
}

/**
 * Returns the problems of one dep-info file: every environment dependency, every
 * line of an unknown form and every input that is not a `.rs` file of `files` (the
 * output of `listCrateFiles`). Inputs are resolved against `root` by the operating
 * system (`realpath(3)`), not lexically: `link/..` leaves the directory the link points
 * to. Control characters, non-ASCII whitespace and (where it is not the separator) a
 * backslash are refused in any input.
 */
export function findViolations(depInfo, { files, root = REPO_ROOT } = {}) {
  const { inputs, problems } = parseDepInfo(depInfo);
  for (const input of inputs) {
    if (/[\u0000-\u001f\u007f]|(?! )\s/.test(input) || (path.sep !== "\\" && input.includes("\\"))) {
      problems.push(`input with an unsupported character in its path: ${JSON.stringify(input)}`);
      continue;
    }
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
  return [...new Set(problems)];
}

/**
 * The crate as Cargo reads it: package id, its cargo targets and its feature names.
 * Problems: a target rooted outside the crate, a build script, `required-features`
 * (such a target would be missing from some configurations).
 */
function readPackage(root, crateRealDir) {
  const meta = JSON.parse(
    execFileSync("cargo", ["metadata", "--no-deps", "--format-version", "1", "--locked"], {
      cwd: root,
      encoding: "utf8",
      maxBuffer: 1 << 26,
      stdio: ["ignore", "pipe", "inherit"],
    }),
  );
  const manifest = path.join(crateRealDir, "Cargo.toml");
  const pkg = meta.packages.find((p) => fs.realpathSync.native(p.manifest_path) === manifest);
  if (!pkg) throw new Error(`no package with the manifest ${manifest}`);
  const problems = [];
  for (const t of pkg.targets) {
    if (!fs.realpathSync.native(t.src_path).startsWith(crateRealDir + path.sep)) {
      problems.push(`cargo target '${t.name}' is rooted outside the crate: ${t.src_path}`);
    }
    if (t.kind.includes("custom-build")) problems.push("the crate has a build script");
    if (t["required-features"]?.length) problems.push(`cargo target '${t.name}' has required-features`);
  }
  const features = Object.keys(pkg.features);
  if (features.length > MAX_FEATURES) {
    throw new Error(`more than ${MAX_FEATURES} features; the feature combinations are not all checked`);
  }
  return { id: pkg.id, name: pkg.name, targets: pkg.targets, features, problems };
}

/** `cargo check` / `cargo clippy` flags for every profile x debug assertions x feature combination. */
function configurations({ name, features }) {
  const featureSets = features.reduce((sets, f) => [...sets, ...sets.map((set) => [...set, f])], [[]]);
  const result = [];
  for (const profile of [[], ["--release"]]) {
    for (const assertions of [true, false]) {
      for (const set of featureSets) {
        // A package override beats every other profile setting of the manifest.
        const overrides = ["dev", "release", "test", "bench"].flatMap((p) => [
          "--config",
          `profile.${p}.package."${name}".debug-assertions=${assertions}`,
        ]);
        result.push({
          label: [...profile, `debug-assertions=${assertions}`, `features=${set.join(",")}`].join(" "),
          flags: [...profile, ...overrides, "--no-default-features", ...(set.length ? ["--features", set.join(",")] : [])],
        });
      }
    }
  }
  return result;
}

/** The triples of `targets` whose standard library is not installed. */
export function missingTargets(targets, root = REPO_ROOT) {
  return targets.filter((triple) => {
    const libdir = execFileSync("rustc", ["--print", "target-libdir", "--target", triple], {
      cwd: root,
      encoding: "utf8",
    }).trim();
    return !fs.existsSync(libdir) || !fs.readdirSync(libdir).some((f) => /^libcore-.*\.rlib$/.test(f));
  });
}

/**
 * The dep-info files of one `cargo check --message-format=json` run over `targets`.
 * Every cargo target of the package must have produced one for every triple.
 */
function depInfoFiles(cargoJson, pkg, targets) {
  const depFiles = new Set();
  const seen = new Set();
  for (const line of cargoJson.split("\n")) {
    if (!line.startsWith("{")) continue;
    const msg = JSON.parse(line);
    if (msg.reason !== "compiler-artifact" || msg.package_id !== pkg.id) continue;
    for (const f of msg.filenames) {
      const triple = f.split(/[\\/]/).find((part) => targets.includes(part));
      seen.add(`${triple} ${msg.target.name} ${msg.target.kind.join(",")}`);
      const stem = path.basename(f).replace(/\.[^.]+$/, "").replace(/^lib/, "");
      depFiles.add(path.join(path.dirname(f), `${stem}.d`));
    }
  }
  for (const triple of targets) {
    for (const t of pkg.targets) {
      if (!seen.has(`${triple} ${t.name} ${t.kind.join(",")}`)) {
        throw new Error(`cargo target '${t.name}' was not compiled for ${triple}`);
      }
    }
  }
  return depFiles;
}

/**
 * Fails on a cargo config that could apply to a shipped build but not to the builds
 * checked here, which run from the repository root: the app is built from a directory
 * below it, and Cargo also reads the configs of that directory and its parents.
 */
export function nestedCargoConfigs(root = REPO_ROOT) {
  const names = ["**/.cargo", "**/.cargo/config", "**/.cargo/config.toml"];
  const listed = execFileSync(
    "git",
    ["ls-files", "-z", "--cached", "--others", "--exclude-standard", "--", ...names.map((n) => `:(icase,glob)${n}`)],
    { cwd: root, encoding: "utf8", maxBuffer: 1 << 26 },
  ).split("\0");
  // The directories of the app build are also looked at on disk, ignored files included.
  const onDisk = APP_BUILD_DIRS.flatMap((dir) => [`${dir}/.cargo/config`, `${dir}/.cargo/config.toml`]).filter((rel) =>
    fs.existsSync(path.join(root, rel)),
  );
  // `**/` also matches the repository root, whose config every checked build reads.
  return [...new Set([...listed, ...onDisk])].filter((rel) => rel && !/^\.cargo(\/|$)/i.test(rel));
}

/** The environment of the checked builds: nothing that replaces the configured rustflags or lint settings. */
function buildEnv(env) {
  const replaced = /^(RUSTFLAGS|CARGO_ENCODED_RUSTFLAGS|CARGO_BUILD_RUSTFLAGS|CARGO_TARGET_.+_RUSTFLAGS|CLIPPY_CONF_DIR)$/i;
  return Object.fromEntries(Object.entries(env).filter(([name]) => !replaced.test(name)));
}

/** Runs the whole check; returns `{ problems, depInfoCount }`. Throws when it cannot run. */
export function runCheck(root = REPO_ROOT, { targets = SHIPPED_TARGETS } = {}) {
  const crateRealDir = fs.realpathSync.native(path.resolve(root, CRATE_DIR));
  const { files, problems } = listCrateFiles(root);
  for (const rel of nestedCargoConfigs(root)) {
    problems.push(`cargo config below the repository root, which the checked builds would not read: ${rel}`);
  }
  const pkg = readPackage(root, crateRealDir);
  // Such a package cannot be checked completely, so it is not compiled at all.
  if (pkg.problems.length > 0) return { problems: [...problems, ...pkg.problems], depInfoCount: 0 };
  const missing = missingTargets(targets, root);
  if (missing.length > 0) {
    throw new Error(`rust-std is missing; run: rustup target add ${missing.join(" ")}`);
  }
  // The checked builds use the rustflags of the root `.cargo/config*`, like a release
  // build; a variable of the calling shell would replace them.
  const env = buildEnv(process.env);
  const target = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "shell-syntax-io-")));
  let depInfoCount = 0;
  try {
    for (const { label, flags } of configurations(pkg)) {
      const args = [
        "-p",
        pkg.name,
        "--all-targets",
        ...targets.flatMap((t) => ["--target", t]),
        ...flags,
        "--locked",
        "--target-dir",
        target,
      ];
      // Dep-info comes from `cargo check`: clippy adds its own config to it.
      const out = execFileSync("cargo", ["check", ...args, "--message-format=json"], {
        cwd: root,
        env,
        encoding: "utf8",
        maxBuffer: 1 << 28,
        stdio: ["ignore", "pipe", "inherit"],
      });
      for (const file of depInfoFiles(out, pkg, targets)) {
        depInfoCount++;
        for (const p of findViolations(fs.readFileSync(file, "utf8"), { files, root })) {
          problems.push(`${path.basename(file)} (${label}): ${p}`);
        }
      }
      try {
        execFileSync("cargo", ["clippy", ...args, "--", ...CLIPPY_LEVELS], {
          cwd: root,
          env,
          stdio: ["ignore", "ignore", "inherit"],
        });
      } catch {
        problems.push(`clippy rejects the crate (${label}), see its output above`);
      }
    }
  } finally {
    fs.rmSync(target, { recursive: true, force: true, maxRetries: 5 });
  }
  return { problems: [...new Set(problems)], depInfoCount };
}

/** `options` is for the tests; the command line always checks `SHIPPED_TARGETS`. */
export function main(argv = process.argv, options = {}) {
  const i = argv.indexOf("--root");
  const root = i === -1 ? REPO_ROOT : path.resolve(argv[i + 1]);
  let result;
  try {
    result = runCheck(root, options);
  } catch (e) {
    console.error(`::error::shell-syntax I/O check could not run: ${e.message} (ADR 0176)`);
    process.exit(1);
  }
  for (const p of result.problems) console.error(`::error::shell-syntax: ${p} (ADR 0176)`);
  if (result.problems.length > 0) process.exit(1);
  console.log(
    `shell-syntax: ${result.depInfoCount} dep-info file(s) checked, no environment or file dependency.`,
  );
}

if (path.resolve(process.argv[1] ?? "") === fileURLToPath(import.meta.url)) main();
