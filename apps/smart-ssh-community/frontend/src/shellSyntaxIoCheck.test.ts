// @vitest-environment node
// Issue #2055: `scripts/check-shell-syntax-io.mjs` fails on compile-time file or
// environment access that the clippy lints cannot see. The canaries run the real
// compiler on each evading form. The command line canaries also run clippy with the
// crate's real `clippy.toml`.
import { execFileSync, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterAll, afterEach, beforeAll, describe, expect, it } from "vitest";
import {
  findViolations,
  listCrateFiles,
  missingTargets,
  SHIPPED_TARGETS,
} from "../../../../scripts/check-shell-syntax-io.mjs";

const SCRIPT = path.resolve(__dirname, "../../../../scripts/check-shell-syntax-io.mjs");
// `.native`, as the script resolves paths: on Windows only it expands the short (8.3)
// name of the temp directory, and `check` compares paths built from `work` with it.
const work = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "io-canary-")));
const crate = path.join(work, "crates", "shell-syntax");
fs.mkdirSync(path.join(crate, "src"), { recursive: true });
fs.writeFileSync(path.join(crate, "src", "own.rs"), "pub const OWN: u8 = 1;\n");
fs.writeFileSync(path.join(crate, "src", "data.txt"), "x");
fs.writeFileSync(path.join(crate, "src", "own.txt"), "pub const T: u8 = 3;\n");
fs.mkdirSync(path.join(crate, "src", "a"));
fs.mkdirSync(path.join(work, "outside_dir", "sub"), { recursive: true });
fs.writeFileSync(path.join(work, "outside_dir", "own.rs"), "pub const O: u8 = 4;\n");
fs.writeFileSync(path.join(work, "out\u200bside.txt"), "z");
fs.writeFileSync(path.join(work, "outside.rs"), "pub const OUT: u8 = 2;\n");
fs.writeFileSync(path.join(work, "outside.txt"), "y");
fs.writeFileSync(path.join(work, "Cargo.toml"), '[workspace]\nmembers = ["crates/shell-syntax"]\nresolver = "2"\n');
fs.writeFileSync(
  path.join(crate, "Cargo.toml"),
  '[package]\nname = "shell-syntax"\nversion = "0.0.0"\nedition = "2021"\n[lib]\nname = "shell_syntax"\npath = "src/lib.rs"\n[features]\nwork-counter = []\n',
);
fs.copyFileSync(
  path.resolve(__dirname, "../../../../crates/shell-syntax/clippy.toml"),
  path.join(crate, "clippy.toml"),
);
const rootManifest = fs.readFileSync(path.join(work, "Cargo.toml"), "utf8");
const TIMEOUT = 300_000;
const skipOnWindows = process.platform === "win32"; // symlink privileges, file names with \n, \\ and :
// The end-to-end tests check the shipped targets whose `rust-std` is installed.
const missing = missingTargets(SHIPPED_TARGETS);
const installed = SHIPPED_TARGETS.filter((t) => !missing.includes(t));
// Most canaries do not depend on the target: they build for this machine only, which
// keeps the file's run time down.
const host = /^host: (.+)$/m.exec(execFileSync("rustc", ["-vV"], { encoding: "utf8" }))![1].trim();
const git = (...args: string[]) => execFileSync("git", args, { cwd: work, stdio: "ignore" });
git("init", "-q");
git("add", "-A");
const crateFiles = listCrateFiles(work);
afterAll(() => fs.rmSync(work, { recursive: true, force: true, maxRetries: 5 }));

/** Compiles `source` as crates/shell-syntax/src/lib.rs and returns the violations. */
function check(source: string): string[] {
  const lib = path.join(crate, "src", "lib.rs");
  fs.writeFileSync(lib, source);
  const dep = path.join(work, "out.d");
  execFileSync(
    "rustc",
    ["--edition", "2021", "--crate-type", "lib", "--emit", `dep-info=${dep}`, "crates/shell-syntax/src/lib.rs"],
    { cwd: work, env: { ...process.env, CARGO_PKG_NAME: "x" } },
  );
  // lib.rs itself is a crate file, whatever its content.
  const files = new Set(crateFiles.files).add(lib);
  return findViolations(fs.readFileSync(dep, "utf8"), { files, root: work });
}

describe("check-shell-syntax-io", () => {
  it("accepts the crate's own modules", () => {
    expect(check("pub mod own;\n")).toEqual([]);
  });
  it("accepts a module that is not named like a source file", () => {
    expect(check('#[path = "own.rs"]\nmod renamed;\n')).toEqual([]);
  });
  it("flags env!", () => {
    expect(check('const A: &str = env!("CARGO_PKG_NAME");')).toEqual([
      "environment dependency: CARGO_PKG_NAME",
    ]);
  });
  it("flags env! nested in concat!", () => {
    expect(check('const A: &str = concat!(env!("CARGO_PKG_NAME"), "x");')).toHaveLength(1);
  });
  it("flags option_env!", () => {
    expect(check('const A: Option<&str> = option_env!("SOME_VAR");')).toEqual([
      "environment dependency: SOME_VAR",
    ]);
  });
  it("flags env! hidden behind a macro_rules! wrapper", () => {
    const src = 'macro_rules! e { ($n:literal) => { env!($n) }; }\nconst A: &str = e!("CARGO_PKG_NAME");';
    expect(check(src)).toHaveLength(1);
  });
  it("flags include_str! of a foreign file, also nested", () => {
    expect(check('const A: &str = include_str!("../../../outside.txt");')).toHaveLength(1);
    expect(check('const A: &str = include_str!(concat!("../../../", "outside.txt"));')).toHaveLength(1);
  });
  it("flags include_str! hidden behind a macro_rules! wrapper", () => {
    const src = 'macro_rules! r { ($p:literal) => { include_str!($p) }; }\nconst A: &str = r!("../../../outside.txt");';
    expect(check(src)).toHaveLength(1);
  });
  it("flags the attribute-based read #[doc = include_str!(..)]", () => {
    expect(check('#[doc = include_str!("../../../outside.txt")]\npub struct A;\n')).toHaveLength(1);
    expect(check('#![doc = include_str!("data.txt")]\n')).toHaveLength(1);
  });
  it("flags include_str! through a renamed import", () => {
    expect(check('use std::include_str as i;\nconst A: &str = i!("../../../outside.txt");')).toHaveLength(1);
  });
  it("flags include_str! with a comment before the '!'", () => {
    expect(check('const A: &str = include_str /* c */ ! ("../../../outside.txt");')).toHaveLength(1);
    expect(check('const A: &str = std::include_str // c\n ! ("../../../outside.txt");')).toHaveLength(1);
  });
  it("flags a file whose name has a Unicode format character", () => {
    expect(check('const A: &str = include_str!("../../../out\u{200b}side.txt");')).toHaveLength(1);
  });
  it("flags a #[path] module in a nested inline module, outside the crate, and to a non-Rust file", () => {
    expect(check('mod a {\n #[path = "../../../../outside.rs"]\n mod b;\n}\n')).toHaveLength(1);
    expect(check('#[path = "own.txt"]\nmod t;\n')).toHaveLength(1);
  });
  it("flags include_bytes! and include! of a foreign file", () => {
    expect(check('const A: &[u8] = include_bytes!("../../../outside.txt");')).toHaveLength(1);
    expect(check('include!("../../../outside.rs");')).toHaveLength(1);
  });
  it("flags a #[path] module outside the crate", () => {
    expect(check('#[path = "../../../outside.rs"]\nmod outside;\n')).toHaveLength(1);
  });
  it("flags a non-Rust file inside the crate", () => {
    expect(check('const A: &str = include_str!("data.txt");')).toHaveLength(1);
  });
  it("flags an input that is not a file of the crate although it ends in .rs", () => {
    const ghost = "crates/shell-syntax/src/ghost.rs";
    expect(findViolations(`x.d: ${ghost}\n\n${ghost}:\n`, { files: crateFiles.files, root: work })).toHaveLength(1);
  });
  // rustc writes the rule line(s), one `<input>:` line per input, then `# env-dep:` lines.
  const depInfo = (...inputs: string[]) =>
    `x.d: ${inputs.join(" ")}\n\n${inputs.map((i) => `${i}:\n`).join("")}`;
  const violations = (dep: string) => findViolations(dep, { files: crateFiles.files, root: work });
  it("reads escaped spaces in dep-info paths", () => {
    expect(violations(depInfo("crates/shell-syntax/src/own.rs", "/tmp/a\\ b.txt"))).toEqual([
      "input that is not an existing file: /tmp/a b.txt",
    ]);
  });
  it("flags an input with a space in its real path", () => {
    fs.writeFileSync(path.join(work, "a b.txt"), "x");
    expect(check('const A: &str = include_str!("../../../a b.txt");')).toEqual([
      expect.stringMatching(/^input that is not a Rust source file of the crate: .*a b\.txt$/),
    ]);
  });
  // A `split(/\s/)` would cut these into pieces that each name a crate file.
  it.each(["\u00a0", "\u2003", "\u2028", "\t", "\r"])("refuses the path character %j instead of splitting on it", (c) => {
    const own = "crates/shell-syntax/src/own.rs";
    expect(violations(depInfo(`${own}${c}${own}`))).toEqual([
      expect.stringContaining("input with an unsupported character in its path"),
    ]);
  });
  it.skipIf(skipOnWindows)("refuses a backslash, also before an escaped space", () => {
    const own = "crates/shell-syntax/src/own.rs";
    expect(violations(depInfo(`${own}\\\\ ${own}`))).toEqual([
      expect.stringContaining("input with an unsupported character in its path"),
    ]);
  });
  it("fails when a line break in a file name splits a path", () => {
    const own = "crates/shell-syntax/src/own.rs";
    // One input named `<own>:\n<own>`: every `<input>:` line looks fine, the rule line does not.
    const name = `${own}:\n${own}`;
    expect(violations(`x.d: ${name}\n\n${name}:\n`).join()).toContain("unknown dep-info line");
    expect(violations(`x.d: ${own} ${name}\n\n${own}:\n${name}:\n`).join()).toContain("unknown dep-info line");
  });
  it("fails on dep-info without inputs", () => {
    expect(violations("")).toEqual(["dep-info without a rule or without inputs"]);
  });
  it("fails on a dep-info line it does not know", () => {
    const dep = `${depInfo("crates/shell-syntax/src/own.rs")}# something-new:foo\n`;
    expect(violations(dep)).toEqual(["unknown dep-info line: # something-new:foo"]);
  });
  it("flags compile-time reads in attributes", () => {
    expect(check('#[cfg_attr(all(), doc = include_str!("../../../outside.txt"))]\npub struct A;\n')).toHaveLength(1);
    expect(check('#[doc = env!("CARGO_PKG_NAME")]\npub struct A;\n')).toEqual([
      "environment dependency: CARGO_PKG_NAME",
    ]);
  });
  it.skipIf(skipOnWindows)("resolves '..' after a symlinked directory physically", () => {
    const link = path.join(crate, "src", "lnk");
    fs.symlinkSync(path.join(work, "outside_dir", "sub"), link);
    try {
      // Lexically crates/shell-syntax/src/own.rs; physically outside_dir/own.rs.
      expect(
        findViolations("x.d: crates/shell-syntax/src/lnk/../own.rs\n\ncrates/shell-syntax/src/lnk/../own.rs:\n", { files: crateFiles.files, root: work }),
      ).toHaveLength(1);
    } finally {
      fs.rmSync(link);
    }
  });
  it.skipIf(skipOnWindows)("resolves symlinked inputs instead of comparing the lexical path", () => {
    const link = path.join(crate, "src", "link.rs");
    fs.symlinkSync(path.join(work, "outside.rs"), link);
    try {
      // The lexical path is in the set; only its realpath (outside the crate) tells the truth.
      const files = new Set(crateFiles.files).add(link);
      expect(findViolations("x.d: crates/shell-syntax/src/link.rs\n\ncrates/shell-syntax/src/link.rs:\n", { files, root: work })).toHaveLength(1);
    } finally {
      fs.rmSync(link);
    }
  });
});

describe("crate file listing", () => {
  it.skipIf(skipOnWindows)("fails on a symlink among the crate's files", () => {
    const link = path.join(crate, "src", "evil.rs");
    fs.symlinkSync(path.join(work, "outside.rs"), link);
    try {
      expect(listCrateFiles(work).problems.join("\n")).toContain("src/evil.rs");
    } finally {
      fs.rmSync(link);
    }
  });
  it.skipIf(skipOnWindows).each(["a b#c.rs", "back\\slash.rs", "co:lon.rs", "new\nline.rs"])("fails on the file name %j", (name) => {
    const file = path.join(crate, "src", name);
    fs.writeFileSync(file, "");
    try {
      expect(listCrateFiles(work).problems).toHaveLength(1);
    } finally {
      fs.rmSync(file);
    }
  });
});

describe("command line", () => {
  const src = (...p: string[]) => path.join(crate, ...p);
  const read = 'include_str!("../../../outside.txt")';
  const manifest = fs.readFileSync(src("Cargo.toml"), "utf8");
  // `main` of the script, restricted to installed targets.
  const run = (targets = [host]) =>
    spawnSync(
      "node",
      [
        "-e",
        "const [root, t, s] = process.argv.slice(1); import(require('node:url').pathToFileURL(s)).then((m) => m.main(['--root', root], { targets: t.split(',') }))",
        // Not argv[1]: the script would take itself for the started program.
        work,
        targets.join(","),
        SCRIPT,
      ],
      { encoding: "utf8" },
    );
  const lockfile = () => execFileSync("cargo", ["generate-lockfile", "--offline"], { cwd: work, stdio: "ignore" });
  const add: string[] = [];
  const write = (rel: string, content: string) => {
    fs.mkdirSync(path.dirname(src(rel)), { recursive: true });
    fs.writeFileSync(src(rel), content);
    add.push(src(rel));
  };
  const expectViolation = (message = "::error::shell-syntax:", targets?: string[]) => {
    const r = run(targets);
    expect(r.stderr).toContain(message);
    expect(r.status).toBe(1);
  };
  beforeAll(() => {
    fs.writeFileSync(src("src", "lib.rs"), "pub mod own;\n");
    lockfile();
  }, TIMEOUT);
  afterEach(() => {
    for (const f of add.splice(0)) fs.rmSync(f, { force: true });
    fs.writeFileSync(src("Cargo.toml"), manifest);
    fs.writeFileSync(src("src", "lib.rs"), "pub mod own;\n");
    lockfile();
  }, TIMEOUT);

  it("has rust-std of every shipped target in CI", () => {
    if (process.env.CI) expect(missing).toEqual([]);
    expect(installed.length).toBeGreaterThan(0);
  });
  it("exits 0 with the success line for a clean crate, built for every installed target", () => {
    const r = run(installed);
    expect(r.status).toBe(0);
    expect(r.stdout).toMatch(/^shell-syntax: \d+ dep-info file\(s\) checked, no environment or file dependency\.$/m);
  }, TIMEOUT);
  it.each([
    ["build with debug assertions", `#[cfg(debug_assertions)]\npub const A: &str = ${read};\n`],
    ["build without debug assertions", `#[cfg(not(debug_assertions))]\npub const A: &str = ${read};\n`],
    ["build with the feature", `#[cfg(feature = "work-counter")]\npub const A: &str = ${read};\n`],
    ["build without the feature", `#[cfg(not(feature = "work-counter"))]\npub const A: &str = ${read};\n`],
    ["test build", `#[cfg(test)]\nconst A: &str = ${read};\n`],
  ])("exits 1 for a read that exists in the %s", (_name, source) => {
    fs.writeFileSync(src("src", "lib.rs"), source);
    expectViolation();
  }, TIMEOUT);
  /** The `cfg` predicate that holds for `triple` only, among the shipped targets. */
  const onlyFor = (triple: string) => {
    const [arch] = triple.split("-");
    const os = triple.includes("windows") ? "windows" : triple.includes("android") ? "android" : triple.includes("apple") ? "macos" : "linux";
    return `all(target_os = "${os}", target_arch = "${arch}")`;
  };
  // One case per shipped target; a target without rust-std is skipped (CI has all).
  for (const triple of SHIPPED_TARGETS) {
    it.skipIf(!installed.includes(triple))(`exits 1 for a read that only exists for ${triple}`, () => {
      write("src/lib.rs", `#[cfg(${onlyFor(triple)})]\npub const A: &str = ${read};\n`);
      expectViolation("input that is not a Rust source file of the crate", [...new Set([host, triple])]);
    }, TIMEOUT);
  }
  // Run-time calls leave no trace in dep-info; only clippy on that configuration sees them.
  const call = 'pub fn f() { let _ = std::fs::read("x"); }';
  const rejected = "clippy rejects the crate";
  it.each([
    ["only without debug assertions", () => `#[cfg(not(debug_assertions))]\n${call}\n`],
    ["only without the feature", () => `#[cfg(not(feature = "work-counter"))]\n${call}\n`],
    ["only with the feature", () => `#[cfg(feature = "work-counter")]\n${call}\n`],
  ])("exits 1 for a banned call that exists %s", (_name, source) => {
    write("src/lib.rs", source());
    expectViolation(rejected);
  }, TIMEOUT);
  // Needs the standard library of a second target (CI has all).
  it.skipIf(!installed.some((t) => t !== host))("exits 1 for a banned call that exists only for another target", () => {
    const other = installed.filter((t) => t !== host).at(-1)!;
    write("src/lib.rs", `#[cfg(${onlyFor(other)})]\n${call}\n`);
    expectViolation(rejected, [host, other]);
  }, TIMEOUT);
  // A lint attribute in the source sets the level over the command line's `-D`.
  it.each([
    ["the crate", `#![warn(clippy::disallowed_methods)]\n${call}\n`],
    ["the crate, by lint group", `#![warn(clippy::style)]\n#![warn(clippy::all)]\n${call}\n`],
    ["the item", `#[warn(clippy::disallowed_methods)]\n${call}\n`],
  ])("exits 1 for a banned call that the source lowers to a warning on %s", (_name, source) => {
    write("src/lib.rs", source);
    const r = run();
    expect(r.stderr).toContain("disallowed method `std::fs::read`");
    expect(r.stderr).toContain(rejected);
    expect(r.status).toBe(1);
  }, TIMEOUT);
  it.skipIf(!installed.includes("x86_64-pc-windows-msvc"))("names the banned Windows symlink functions", () => {
    write(
      "src/lib.rs",
      `#[cfg(windows)]
pub fn f() {
    let _ = std::os::windows::fs::symlink_file("a", "b");
    let _ = std::os::windows::fs::symlink_dir("a", "b");
}\n`,
    );
    const r = run([host, "x86_64-pc-windows-msvc"]);
    expect(r.status).toBe(1);
    for (const name of ["symlink_file", "symlink_dir"]) {
      expect(r.stderr).toContain(`disallowed method \`std::os::windows::fs::${name}\``);
    }
  }, TIMEOUT);
  it.each([
    ["std::fs::set_times", 'pub fn f(t: std::fs::FileTimes) { let _ = std::fs::set_times("x", t); }'],
    ["std::fs::set_times_nofollow", 'pub fn f(t: std::fs::FileTimes) { let _ = std::fs::set_times_nofollow("x", t); }'],
    ["std::io::pipe", "pub fn f() { let _ = std::io::pipe(); }"],
    ["std::io::PipeReader", "pub fn f(_: std::io::PipeReader) {}"],
    ["std::io::PipeWriter", "pub fn f(_: std::io::PipeWriter) {}"],
  ])("exits 1 for %s", (_name, source) => {
    write("src/lib.rs", `${source}\n`);
    expectViolation(rejected);
  }, TIMEOUT);
  it("names every banned file method, the terminal query and dbg!", () => {
    const methods = ["set_times", "set_modified", "set_permissions", "lock", "lock_shared", "try_lock", "try_lock_shared", "unlock"];
    write(
      "src/lib.rs",
      `#[allow(clippy::disallowed_types)]
pub fn f(f: &std::fs::File, t: std::fs::FileTimes, m: std::time::SystemTime, p: std::fs::Permissions) {
    let _ = f.set_times(t);
    let _ = f.set_modified(m);
    let _ = f.set_permissions(p);
    let _ = f.lock();
    let _ = f.lock_shared();
    let _ = f.try_lock();
    let _ = f.try_lock_shared();
    let _ = f.unlock();
    let _ = std::io::IsTerminal::is_terminal(f);
    dbg!();
}\n`,
    );
    const r = run();
    expect(r.status).toBe(1);
    for (const method of methods) expect(r.stderr).toContain(`disallowed method \`std::fs::File::${method}\``);
    expect(r.stderr).toContain("disallowed method `std::io::IsTerminal::is_terminal`");
    expect(r.stderr).toContain("disallowed macro `std::dbg`");
  }, TIMEOUT);
  it.each([
    ["inline assembly", "#[allow(unsafe_code)]\npub fn f() { unsafe { std::arch::asm!(\"\") } }\n"],
    ["global assembly", "#![allow(unsafe_code)]\nstd::arch::global_asm!(\"\");\n"],
  ])("exits 1 for %s although the source allows unsafe code", (_name, source) => {
    write("src/lib.rs", source);
    expectViolation(rejected);
  }, TIMEOUT);
  // Without `unsafe` on the block, `unsafe_code` does not report it in this edition.
  const unmarked = "extern blocks should be unsafe";
  const overruled = "incompatible with previous forbid";
  it.each([
    ["a foreign block", 'extern "C" {}\n', unmarked],
    ["a foreign block that links a library", '#[link(name = "m")]\nextern "C" {}\n', unmarked],
    ["a foreign block from a macro", 'macro_rules! m { () => { extern "C" {} }; }\nm!();\n', unmarked],
    ["an unsafe foreign block that the source allows", '#[allow(unsafe_code)]\n#[link(name = "m")]\nunsafe extern "C" {}\n', overruled],
    ["a foreign block that the source allows", '#[allow(missing_unsafe_on_extern)]\nextern "C" {}\n', overruled],
  ])("exits 1 for %s", (_name, source, message) => {
    write("src/lib.rs", source);
    const r = run();
    expect(r.stderr).toContain(message);
    expect(r.stderr).toContain(rejected);
    expect(r.status).toBe(1);
  }, TIMEOUT);
  it.each([
    // The override leaves both profiles with the same value; the other one is checked too.
    ["without debug assertions", "release", true, "not(debug_assertions)"],
    ["with debug assertions", "dev", false, "debug_assertions"],
  ])("checks the build %s although a package override removes it", (_name, profile, value, predicate) => {
    fs.appendFileSync(path.join(work, "Cargo.toml"), `[profile.${profile}.package.shell-syntax]\ndebug-assertions = ${value}\n`);
    try {
      write("src/lib.rs", `#[cfg(${predicate})]\npub const A: &str = ${read};\n`);
      expectViolation();
    } finally {
      fs.writeFileSync(path.join(work, "Cargo.toml"), rootManifest);
    }
  }, TIMEOUT);
  // Only the profile sets the panic strategy, so this cfg tells the two profiles apart.
  it.each([
    ["release", "abort"],
    ["dev", "abort"],
  ])("exits 1 for a read that exists in the %s profile only", (profile, strategy) => {
    fs.appendFileSync(path.join(work, "Cargo.toml"), `[profile.${profile}]\npanic = "${strategy}"\n`);
    try {
      write("src/lib.rs", `#[cfg(panic = "${strategy}")]\npub const A: &str = ${read};\n`);
      expectViolation();
    } finally {
      fs.writeFileSync(path.join(work, "Cargo.toml"), rootManifest);
    }
  }, TIMEOUT);
  it("fails when there are too many features to combine", () => {
    fs.writeFileSync(src("Cargo.toml"), manifest.replace("work-counter = []", "work-counter = []\na = []\nb = []\nc = []\nd = []"));
    lockfile();
    expectViolation("could not run: more than 4 features");
  }, TIMEOUT);
  it("checks every combination of features", () => {
    fs.writeFileSync(src("Cargo.toml"), manifest.replace("work-counter = []", "work-counter = []\nother = []"));
    lockfile();
    for (const predicate of [
      'all(feature = "other", not(feature = "work-counter"))',
      'all(feature = "other", feature = "work-counter")',
    ]) {
      write("src/lib.rs", `#[cfg(${predicate})]\npub const A: &str = ${read};\n`);
      expectViolation();
    }
  }, TIMEOUT);
  // Each of these variables would replace the flags of the config or add to them, and so
  // could hide code from the checked builds.
  it.each([
    "RUSTFLAGS",
    "CARGO_ENCODED_RUSTFLAGS",
    "CARGO_BUILD_RUSTFLAGS",
    `CARGO_TARGET_${host.toUpperCase().replaceAll("-", "_")}_RUSTFLAGS`,
  ])("compiles with the rustflags of .cargo/config, not those of %s", (variable) => {
    write("../../.cargo/config.toml", '[build]\nrustflags = ["--cfg", "feature=\\"undeclared\\""]\n');
    write("src/lib.rs", `#[cfg(all(feature = "undeclared", not(hide_read)))]\npub const A: &str = ${read};\n`);
    const before = process.env[variable];
    process.env[variable] = "--cfg=hide_read";
    try {
      expectViolation();
    } finally {
      if (before === undefined) delete process.env[variable];
      else process.env[variable] = before;
    }
  }, TIMEOUT);
  it("lints with the crate's clippy.toml, not the one CLIPPY_CONF_DIR names", () => {
    write("src/lib.rs", `${call}\n`);
    write("../../empty-conf/clippy.toml", "");
    const before = process.env.CLIPPY_CONF_DIR;
    process.env.CLIPPY_CONF_DIR = path.join(work, "empty-conf");
    try {
      expectViolation(rejected);
    } finally {
      if (before === undefined) delete process.env.CLIPPY_CONF_DIR;
      else process.env.CLIPPY_CONF_DIR = before;
    }
  }, TIMEOUT);
  it.each([
    "apps/.cargo/config.toml",
    "apps/smart-ssh-community/.cargo/config.toml",
    "apps/smart-ssh-community/.cargo/config",
    "crates/.cargo/Config.toml",
  ])("exits 1 for the cargo config %s below the root", (rel) => {
    write(`../../${rel}`, "");
    expectViolation(`cargo config below the repository root, which the checked builds would not read: ${rel}`);
  }, TIMEOUT);
  it("exits 1 for a git-ignored cargo config of the app build", () => {
    write("../../.gitignore", "config.toml\n");
    write("../../apps/smart-ssh-community/.cargo/config.toml", "");
    expectViolation("cargo config below the repository root");
  }, TIMEOUT);
  it("exits 1 for a read in a debugger_visualizer attribute", () => {
    write("src/lib.rs", '#![debugger_visualizer(gdb_script_file = "../../../outside.txt")]\n');
    expectViolation("input that is not a Rust source file of the crate");
  }, TIMEOUT);
  it("exits 1 for a read in a module in a tests/ directory inside src/", () => {
    write("src/tests/mod.rs", 'pub const A: &str = include_str!("../../../../outside.txt");\n');
    write("src/lib.rs", "#[cfg(test)]\nmod tests;\n");
    expectViolation("input that is not a Rust source file of the crate");
  }, TIMEOUT);
  it.each([
    ["integration test", "tests/t.rs"],
    ["module under tests/", "tests/t/main.rs"],
    ["bench", "benches/b.rs"],
    ["example", "examples/e.rs"],
  ])("exits 1 for a read in an %s", (_name, rel) => {
    write(rel, `const _A: &str = include_str!("${"../".repeat(rel.split("/").length + 1)}outside.txt");\nfn main() {}\n`);
    expectViolation();
  }, TIMEOUT);
  it("exits 1 for a cargo target rooted outside the crate", () => {
    fs.writeFileSync(path.join(work, "outside_lib.rs"), "");
    fs.writeFileSync(src("Cargo.toml"), manifest.replace('path = "src/lib.rs"', 'path = "../../outside_lib.rs"'));
    expectViolation("is rooted outside the crate");
  }, TIMEOUT);
  it.each([
    ["is never compiled", '[[test]]\nname = "t"\ntest = false\n', "was not compiled for"],
    ["has required-features", '[[test]]\nname = "t"\nrequired-features = ["work-counter"]\n', "has required-features"],
  ])("exits 1 for a cargo target that %s", (_name, table, message) => {
    write("tests/t.rs", "");
    fs.appendFileSync(src("Cargo.toml"), table);
    expectViolation(message);
  }, TIMEOUT);
  it("exits 1 when the standard library of a target is missing", () => {
    const r = spawnSync(
      "node",
      [
        "-e",
        "import(require('node:url').pathToFileURL(process.argv[2])).then((m) => m.main(['--root', process.argv[1]], { targets: ['mips64-unknown-linux-muslabi64'] }))",
        work,
        SCRIPT,
      ],
      { encoding: "utf8" },
    );
    expect(r.status).toBe(1);
    expect(r.stderr).toContain("rustup target add mips64-unknown-linux-muslabi64");
  }, TIMEOUT);
});

// The step of `scripts/gate.sh` itself, run with a `node` that only records its call.
describe.skipIf(skipOnWindows)("gate.sh boundary step", () => {
  const gate = fs.readFileSync(path.resolve(__dirname, "../../../../scripts/gate.sh"), "utf8");
  const start = gate.indexOf('  step "shell-syntax does no I/O in any shipped build');
  const body = gate.slice(start, gate.indexOf("\n}\n", start));
  const success = "shell-syntax: 3 dep-info file(s) checked, no environment or file dependency.";
  const runStep = (output: string, status: number) =>
    spawnSync(
      "bash",
      [
        "-c",
        `set -euo pipefail\nstep() { :; }\nnode() { echo "called: $*" >&2; printf '%s\\n' "$OUT"; return "$STATUS"; }\n${body}\necho passed`,
      ],
      { encoding: "utf8", env: { ...process.env, OUT: output, STATUS: String(status) } },
    );

  it("runs the script and passes on its success line", () => {
    const r = runStep(success, 0);
    expect(r.stderr).toContain("called: scripts/check-shell-syntax-io.mjs");
    expect(r.stdout).toContain("passed");
    expect(r.status).toBe(0);
  });
  it.each([
    ["the script fails", success, 1],
    ["the script prints no success line", "nothing checked", 0],
  ])("fails when %s", (_name, output, status) => {
    const r = runStep(output, status);
    expect(r.stdout).not.toContain("passed");
    expect(r.status).not.toBe(0);
  });
  it("is part of the boundary stage", () => {
    const stage = gate.indexOf("stage_boundary() {");
    expect(stage).toBeGreaterThan(-1);
    expect(start).toBeGreaterThan(stage);
    expect(gate.slice(stage, start)).not.toContain("\n}\n");
  });
});
