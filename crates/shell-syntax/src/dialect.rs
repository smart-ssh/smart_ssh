//! Shell dialects: which syntax a command is parsed as, and where the dialects
//! read the same text differently.
//!
//! The parser asks [`readings`] at a divergence point. When the readings agree
//! for the dialects it is following, it goes on with that reading; otherwise it
//! reads the enclosing list element once per group and joins the results in an
//! [`Alt`](crate::ast::Alt) node (ADR 0192).
//!
//! # Divergence points the parser handles
//!
//! | Point | Reading | Dialects | Reference |
//! |---|---|---|---|
//! | `&>` | redirects both outputs | bash, BusyBox ash, ksh93, mksh | bash manual 3.6.4; mksh(1) "Input/output redirection" |
//! | `&>` | `&`, then `>` | dash, posh, `sh` | POSIX XCU 2.9.3 "Asynchronous Lists" |
//! | `&>>` | appends both outputs | bash 4+, mksh | bash manual 3.6.5 |
//! | `&>>` | `&`, then `>>` | dash, posh, `sh` | POSIX XCU 2.9.3 |
//! | `&>>` | syntax error | bash 3.2, BusyBox ash, ksh93 | observed; not in ksh93(1) |
//! | `\|&` | pipes both outputs | bash 4+ | bash manual 3.2.3 "Pipelines" |
//! | `\|&` | ends the list, starts a coprocess | ksh93, mksh | ksh93(1) "Coprocesses"; mksh(1) "Co-processes" |
//! | `\|&` | syntax error | bash 3.2, dash, posh, ash, `sh` | POSIX XCU 2.10 (no such operator) |
//! | `;&` | falls through | bash 4+, ksh93, mksh | bash manual 3.2.5.2 |
//! | `;&` | syntax error | bash 3.2, dash, posh, ash, `sh` | |
//! | `;;&` | tests the next patterns | bash 4+, mksh | bash manual 3.2.5.2 |
//! | `;;&` | syntax error | bash 3.2, dash, posh, ash, ksh93, `sh` | |
//!
//! Every other place where the dialects differ is still kept unread by the
//! tokenizer or the parser (ADR 0179, ADR 0184); the code marks those with
//! `DIALECT`.

/// One shell dialect. Versions of a shell are distinct where they read text
/// differently.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Dialect {
    /// bash 3.2.
    Bash32,
    /// bash 4.0 to 5.2.
    Bash5,
    /// bash 5.3 and later (function substitutions).
    Bash53,
    /// dash, posh and a plain `sh`.
    Posix,
    /// BusyBox ash.
    Ash,
    Ksh93,
    Mksh,
}

impl Dialect {
    /// All dialects, in bit order.
    pub const ALL: [Dialect; 7] = [
        Dialect::Bash32,
        Dialect::Bash5,
        Dialect::Bash53,
        Dialect::Posix,
        Dialect::Ash,
        Dialect::Ksh93,
        Dialect::Mksh,
    ];

    const fn bit(self) -> u8 {
        1 << self as u8
    }
}

/// A set of dialects a command is read as.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct DialectSet(u8);

impl DialectSet {
    pub const EMPTY: DialectSet = DialectSet(0);
    pub const BASH32: DialectSet = DialectSet::only(Dialect::Bash32);
    pub const BASH5: DialectSet = DialectSet::only(Dialect::Bash5);
    pub const BASH53: DialectSet = DialectSet::only(Dialect::Bash53);
    pub const POSIX: DialectSet = DialectSet::only(Dialect::Posix);
    pub const ASH: DialectSet = DialectSet::only(Dialect::Ash);
    pub const KSH93: DialectSet = DialectSet::only(Dialect::Ksh93);
    pub const MKSH: DialectSet = DialectSet::only(Dialect::Mksh);
    /// Every bash version.
    pub const BASH: DialectSet = Self::BASH32.union(Self::BASH5).union(Self::BASH53);
    /// Every dialect a remote `sh`, `bash`, `dash`, `ash`, `ksh`, `mksh` or
    /// `posh` can be (Spec 0002 §5).
    pub const ALL_POSIX_LIKE: DialectSet = Self::BASH
        .union(Self::POSIX)
        .union(Self::ASH)
        .union(Self::KSH93)
        .union(Self::MKSH);

    pub const fn only(dialect: Dialect) -> DialectSet {
        DialectSet(dialect.bit())
    }

    pub const fn contains(self, dialect: Dialect) -> bool {
        self.0 & dialect.bit() != 0
    }

    pub const fn union(self, other: DialectSet) -> DialectSet {
        DialectSet(self.0 | other.0)
    }

    pub const fn intersection(self, other: DialectSet) -> DialectSet {
        DialectSet(self.0 & other.0)
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn is_subset_of(self, other: DialectSet) -> bool {
        self.0 & !other.0 == 0
    }

    pub fn iter(self) -> impl Iterator<Item = Dialect> {
        Dialect::ALL.into_iter().filter(move |d| self.contains(*d))
    }
}

/// A place where the dialects read the same text differently.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Divergence {
    /// `&>`
    AmpGreat,
    /// `&>>`
    AmpDoubleGreat,
    /// `|&`
    PipeAmp,
    /// `;&`
    SemiAmp,
    /// `;;&`
    DoubleSemiAmp,
}

/// How a divergence point is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reading {
    /// The operator of the extension (a redirection, a pipe, a `case`
    /// terminator).
    Extension,
    /// The `&` of a background list; what follows is read after it.
    Background,
    /// `|&` of the Korn shells: the list ends and runs as a coprocess.
    Coprocess,
    /// The shell refuses the text.
    SyntaxError,
}

const NEW_BASH: DialectSet = DialectSet::BASH5.union(DialectSet::BASH53);
const KSH: DialectSet = DialectSet::KSH93.union(DialectSet::MKSH);
const AMP_GREAT: DialectSet = DialectSet::BASH.union(DialectSet::ASH).union(KSH);
const APPEND: DialectSet = NEW_BASH.union(DialectSet::MKSH);
const FALL: DialectSet = NEW_BASH.union(KSH);
const NOT_AMP_GREAT: DialectSet = rest(AMP_GREAT);
const NOT_APPEND: DialectSet = rest(APPEND);
const NOT_FALL: DialectSet = rest(FALL);
const APPEND_REFUSED: DialectSet = rest(APPEND.union(DialectSet::POSIX));
const PIPE_REFUSED: DialectSet = rest(NEW_BASH.union(KSH));

/// Every POSIX-like dialect outside `of`.
const fn rest(of: DialectSet) -> DialectSet {
    DialectSet(DialectSet::ALL_POSIX_LIKE.0 & !of.0)
}

impl Divergence {
    pub const ALL: [Divergence; 5] = [
        Divergence::AmpGreat,
        Divergence::AmpDoubleGreat,
        Divergence::PipeAmp,
        Divergence::SemiAmp,
        Divergence::DoubleSemiAmp,
    ];

    /// The readings of this point; the sets partition
    /// [`DialectSet::ALL_POSIX_LIKE`].
    fn table(self) -> &'static [(DialectSet, Reading)] {
        use Reading::{Background, Coprocess, Extension, SyntaxError};
        match self {
            Divergence::AmpGreat => &[(AMP_GREAT, Extension), (NOT_AMP_GREAT, Background)],
            Divergence::AmpDoubleGreat => &[
                (APPEND, Extension),
                (DialectSet::POSIX, Background),
                (APPEND_REFUSED, SyntaxError),
            ],
            Divergence::PipeAmp => &[
                (NEW_BASH, Extension),
                (KSH, Coprocess),
                (PIPE_REFUSED, SyntaxError),
            ],
            Divergence::SemiAmp => &[(FALL, Extension), (NOT_FALL, SyntaxError)],
            Divergence::DoubleSemiAmp => &[(APPEND, Extension), (NOT_APPEND, SyntaxError)],
        }
    }
}

/// The readings of `point` among `dialects`: non-empty, disjoint sets that
/// together are `dialects`.
pub fn readings(
    point: Divergence,
    dialects: DialectSet,
) -> impl Iterator<Item = (DialectSet, Reading)> {
    point.table().iter().filter_map(move |(set, reading)| {
        let set = set.intersection(dialects);
        (!set.is_empty()).then_some((set, *reading))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_readings_partition_every_set() {
        for point in Divergence::ALL {
            for bits in 1..=DialectSet::ALL_POSIX_LIKE.0 {
                let set = DialectSet(bits);
                let mut seen = DialectSet::EMPTY;
                for (part, _) in readings(point, set) {
                    assert!(seen.intersection(part).is_empty(), "{point:?} {set:?}");
                    seen = seen.union(part);
                }
                assert_eq!(seen, set, "{point:?}");
            }
        }
    }
}
