# ADR 0176 — Shell syntax in its own crate

## Status

Accepted · Issue: #1984 (epic #1983)

## Context

The filter, the risk classifier and the display of commands each look at shell text with their own splitting code. The filter rebuild replaces this with one tokenizer and one syntax tree. That parser must be testable and fuzzable in seconds, and it must not be able to reach I/O or the rest of the workspace by accident.

## Decision

- New crate `crates/shell-syntax` (package `shell-syntax`). `ssh-manager-core` depends on it; it depends on nothing.
- Allowed normal dependencies: none for now. Never a workspace crate, tokio, futures, async-trait, tauri, russh, reqwest or anything doing I/O. `scripts/gate.sh boundary` treats this as an allow list: it fails on every line of the `cargo tree -e normal` output (all features, all targets) other than `shell-syntax` itself, on every OS.
- No I/O inside the crate: `crates/shell-syntax/clippy.toml` lists `disallowed-methods` and `disallowed-types` for `std::fs`, `std::net`, `std::process`, `std::env`, the standard streams (`std::io::stdin/stdout/stderr` and the `print!` family of macros) and thread spawning. The gate's `cargo clippy --workspace --all-targets -- -D warnings` therefore fails on such a call in `src/`, tests and benches; clippy reads only the nearest `clippy.toml`, so the file repeats the workspace settings and the app crates are unaffected. A test or bench that really needs one allows that single lint with a reason. The crate has no build script: `scripts/gate.sh boundary` fails on a `build.rs` or on a `custom-build` target in `cargo metadata` (so every spelling of the manifest `build` key is seen; a failing `cargo metadata` fails the step). Compile-time file and environment access (`include_str!`, `include_bytes!`, `include!`, `env!`, `option_env!`), the `std::os::unix` file-system and socket APIs, thread waiting and inspection (`park*`, `yield_now`, `current`), the parallelism query, backtrace capture and `parent_id` are listed too. Clippy does not see those macros when they sit inside a built-in macro that expands its arguments eagerly (`concat!(env!(..))`), and a source-text check misses spellings and module layouts the compiler still accepts; so `scripts/gate.sh boundary` also runs `scripts/check-shell-syntax-io.mjs`, which builds the crate (dev with all features and targets, release with default features, release with no default features) and reads rustc's dep-info of every target: any `# env-dep:` entry (`env!`, `option_env!`), an unknown `#` line, or any input that is not, after `realpath`, a regular `.rs` file of `crates/shell-syntax/` (tracked, or untracked and not ignored) (`include_str!`, `include_bytes!`, `include!`, `#[doc = include_str!(..)]` of a foreign or non-Rust file) fails the stage. Symlinks and file names with a control character, backslash, colon or `#` among the crate's files fail too (dep-info cannot represent them unambiguously), and so does every `cfg` predicate other than `test`, `feature` and `debug_assertions`, because dep-info only describes the compiled configuration. The gate requires the script's success line. The fuzz project is its own workspace and is not covered. Chosen over `#![no_std]` + `alloc`, which would keep `std` collections and `String` out of the parser design before it exists; revisit later.
- Public API: spans (`Span`, byte ranges), tokens, a syntax tree whose nodes carry spans, and dialects (`Dialect`, `DialectSet`). The lexer and parser modules are private; callers use functions of the crate. Only `Span` and empty dialect types exist yet.
- Test layout: inline unit tests, `tests/` for integration tests, `benches/` (criterion without default features; license and sources pass `cargo deny`), and `fuzz/` as a cargo-fuzz project with its own `[workspace]` table, excluded from the main workspace so normal builds need no nightly toolchain. The fuzz project sits inside the crate so the crate stays self-contained.
- Evaluation of rules on the syntax tree moves to `crates/command-filter` once the old filter engine is gone; `shell-syntax` stays purely syntactic.

## Consequences

- One parser serves filter, risk and display; a compile-time boundary keeps it free of runtime and I/O dependencies.
- Embedders that mirror the workspace dependency table need the new `shell-syntax` pin line when they update to a core version containing this crate.
