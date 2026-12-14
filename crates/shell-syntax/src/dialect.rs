//! Shell dialects: which syntax a command is parsed as. Filled by later changes.

/// One shell dialect. No variants yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Dialect(());

/// A set of dialects. Empty until dialects exist.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct DialectSet(());
