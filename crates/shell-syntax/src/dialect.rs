//! Shell dialects: which syntax a command is parsed as.
//!
//! The tokenizer implements the bash reading only. Some places where dialects
//! diverge are marked `DIALECT` in `lexer/` (function substitutions, extended
//! globs); sub-issue #1988 walks the whole tokenizer for the rest, so the
//! markers are a starting point, not a complete list.

/// One shell dialect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Dialect {
    Bash,
}

impl Dialect {
    const fn bit(self) -> u8 {
        match self {
            Dialect::Bash => 1,
        }
    }
}

/// A set of dialects a command is read as.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct DialectSet(u8);

impl DialectSet {
    /// The bash reading.
    pub const BASH: DialectSet = DialectSet(Dialect::Bash.bit());

    pub const fn contains(self, dialect: Dialect) -> bool {
        self.0 & dialect.bit() != 0
    }
}
