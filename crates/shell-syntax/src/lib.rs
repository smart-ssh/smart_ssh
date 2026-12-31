//! Shell syntax: tokenizer, parser and syntax tree with byte spans.
//!
//! One parser for the filter, the risk classifier and the display of commands
//! (ADR 0176). The crate has no normal or build dependency at all: no workspace crate, no
//! async runtime, no UI or SSH library, nothing that does I/O. `scripts/gate.sh
//! boundary` enforces this.
//!
//! # Tests, benchmark, fuzzing
//!
//! - `cargo test -p shell-syntax` runs the unit tests and `tests/`.
//! - `cargo bench -p shell-syntax --no-run` compiles `benches/`.
//! - `fuzz/` is a cargo-fuzz project with its own `[workspace]` table; the main
//!   workspace excludes it. Build it with
//!   `cd crates/shell-syntax/fuzz && cargo +nightly fuzz build`.

pub mod ast;
pub mod dialect;
mod lexer;
mod parser;
pub mod span;
pub mod token;

pub use dialect::{Dialect, DialectSet, Divergence, Reading};
pub use lexer::{Lexer, Mode, Tokenized};
#[cfg(any(test, feature = "work-counter"))]
pub use parser::parse_counting;
pub use parser::{parse, ParseOptions, DEFAULT_MAX_DEPTH};
pub use span::Span;

/// Entry point of the fuzz target: tokenizes and parses the input if it is text.
pub fn fuzz_entry(input: &[u8]) {
    if let Ok(text) = std::str::from_utf8(input) {
        let _ = Lexer::tokenize(text, DialectSet::BASH);
        let _ = parse(text, &ParseOptions::default());
    }
}
