# ADR 0176 — Shell syntax in its own crate

## Status

Accepted · Issue: #1984 (epic #1983)

## Context

The filter, the risk classifier and the display of commands each look at shell text with their own splitting code. The filter rebuild replaces this with one tokenizer and one syntax tree. That parser must be testable and fuzzable in seconds, and it must not be able to reach I/O or the rest of the workspace by accident.

## Decision

- New crate `crates/shell-syntax` (package `shell-syntax`). `ssh-manager-core` depends on it; it depends on nothing.
- Allowed normal dependencies: none for now. Never a workspace crate, tokio, futures, async-trait, tauri, russh, reqwest or anything doing I/O. `scripts/gate.sh boundary` treats this as an allow list: it fails on every line of the `cargo tree -e normal` output (all features, all targets) other than `shell-syntax` itself, on every OS.
- Public API: spans (`Span`, byte ranges), tokens, a syntax tree whose nodes carry spans, and dialects (`Dialect`, `DialectSet`). The lexer and parser modules are private; callers use functions of the crate. Only `Span` and empty dialect types exist yet.
- Test layout: inline unit tests, `tests/` for integration tests, `benches/` (criterion without default features; license and sources pass `cargo deny`), and `fuzz/` as a cargo-fuzz project with its own `[workspace]` table, excluded from the main workspace so normal builds need no nightly toolchain. The fuzz project sits inside the crate so the crate stays self-contained. Its `Cargo.lock` is committed and `libfuzzer-sys` is pinned to an exact version; the `dependency-audit` job runs `cargo deny` (licenses, sources, bans) and `cargo audit` against that manifest and lockfile as well. `libfuzzer-sys` is licensed `(MIT OR Apache-2.0) AND NCSA`, so `deny.toml` carries an `NCSA` exception for that crate only (#2056).
- Evaluation of rules on the syntax tree moves to `crates/command-filter` once the old filter engine is gone; `shell-syntax` stays purely syntactic.

## Consequences

- One parser serves filter, risk and display; a compile-time boundary keeps it free of runtime and I/O dependencies.
- Embedders that mirror the workspace dependency table need the new `shell-syntax` pin line when they update to a core version containing this crate.
