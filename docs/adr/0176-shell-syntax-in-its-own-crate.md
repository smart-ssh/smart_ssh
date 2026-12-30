# ADR 0176 — Shell syntax in its own crate

## Status

Accepted · Issue: #1984 (epic #1983)

## Context

The filter, the risk classifier and the display of commands each look at shell text with their own splitting code. The filter rebuild replaces this with one tokenizer and one syntax tree. That parser must be testable and fuzzable in seconds, and it must not be able to reach I/O or the rest of the workspace by accident.

## Decision

- New crate `crates/shell-syntax` (package `shell-syntax`). `ssh-manager-core` depends on it; it depends on nothing.
- Allowed normal and build dependencies: none for now (dev-dependencies such as criterion are allowed). Never a workspace crate, tokio, futures, async-trait, tauri, russh, reqwest or anything doing I/O. `scripts/gate.sh boundary` treats this as an allow list: it runs `cargo tree --manifest-path crates/shell-syntax/Cargo.toml -e normal,build` (all features, all targets), so a renamed package cannot dodge it, and fails on every line other than the root crate itself, on every OS. A failing `cargo tree` or a `grep` error (exit status above 1) fails the stage instead of passing. The expected root path is anchored to the repository root: the workspace manifest, read from inside the crate, must be the manifest of the directory the gate runs in, and the first tree line must be exactly `<name> v<version> (<repository root>/crates/shell-syntax)`.
- No I/O inside the crate, enforced in two halves:
  - Calls: `crates/shell-syntax/clippy.toml` lists `disallowed-methods`, `disallowed-types` and `disallowed-macros` for `std::fs`, `std::net`, `std::process`, `std::env`, the standard streams and the `print!` family, the path metadata methods, the `std::os::unix` file-system and socket APIs, thread spawning, waiting and inspection (`park*`, `yield_now`, `current`), the parallelism query, backtrace capture, `parent_id`, and `include_str!`, `include_bytes!`, `include!`, `env!` and `option_env!`. The gate's `cargo clippy --workspace --all-targets -- -D warnings` therefore fails on them in `src/`, tests and benches. Clippy reads only the nearest `clippy.toml`, so the file repeats every setting and ban of the root file, including its dialog bans; `crates/app-shell/tests/dialog_ban.rs` permits no other nested config and fails when this one lacks or changes a root entry. The app crates are unaffected. A test or bench that really needs one allows that single lint with a reason.
  - Compile time: Clippy does not see those macros when a built-in macro expands them (`concat!(env!(..))`), so `scripts/gate.sh boundary` also runs `scripts/check-shell-syntax-io.mjs`, which reads rustc's dep-info. It fails on any `# env-dep:` entry, on a line of an unknown form, and on any input that is not, after `realpath(3)` of the path as written, a regular `.rs` file of `crates/shell-syntax/` (tracked, or untracked and not ignored). It also fails on symlinks and unrepresentable file names among the crate's files, on a cargo target rooted outside the crate, with `required-features` or missing from a build, and on more than four features.
  - Dep-info describes only what was compiled, so the check compiles each shipped target (`x86_64-unknown-linux-gnu`, `x86_64-pc-windows-msvc`, `aarch64-apple-darwin`, `x86_64-apple-darwin`, `aarch64-linux-android`, `x86_64-linux-android`) with all cargo targets, in the dev and release profile, with debug assertions forced on and off, and with every combination of features, using the rustflags of `.cargo/config*`. This needs `rust-std` of these targets (`rustup target add`, no linker); CI installs it, and the check fails when it is missing. A new shipped platform is added to `SHIPPED_TARGETS` and to the CI toolchain step.
  - Not covered: code that no shipped build compiles (other target triples, `cfg(doc)`, `cfg(miri)`, `cfg(clippy)`, doctests) and the fuzz project, which is its own workspace.
- The crate has no build script: `scripts/gate.sh boundary` fails on a `build.rs` or on a `custom-build` target in `cargo metadata` (so every spelling of the manifest `build` key is seen; a failing `cargo metadata` fails the step).
- Lints were chosen over `#![no_std]` + `alloc`, which would keep `std` collections and `String` out of the parser design before it exists; revisit later.
- Public API: spans (`Span`, byte ranges), tokens, a syntax tree whose nodes carry spans, and dialects (`Dialect`, `DialectSet`). The lexer and parser modules are private; callers use functions of the crate. Only `Span` and empty dialect types exist yet.
- Test layout: inline unit tests, `tests/` for integration tests, `benches/` (criterion without default features; license and sources pass `cargo deny`), and `fuzz/` as a cargo-fuzz project with its own `[workspace]` table, excluded from the main workspace so normal builds need no nightly toolchain. The fuzz project sits inside the crate so the crate stays self-contained. Its `Cargo.lock` is committed and `libfuzzer-sys` is pinned to an exact version; the `dependency-audit` job runs `cargo deny` (licenses, sources, bans) and `cargo audit` against that manifest and lockfile as well. `libfuzzer-sys` is licensed `(MIT OR Apache-2.0) AND NCSA`, so `deny.toml` carries an `NCSA` exception for that crate only (#2056).
- Evaluation of rules on the syntax tree moves to `crates/command-filter` once the old filter engine is gone; `shell-syntax` stays purely syntactic.

## Consequences

- One parser serves filter, risk and display; a compile-time boundary keeps it free of runtime and I/O dependencies.
- Embedders that mirror the workspace dependency table need the new `shell-syntax` pin line when they update to a core version containing this crate.
