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
//! | `&>` | redirects both outputs | bash, BusyBox ash, ksh93, mksh (not their POSIX modes) | bash manual 3.6.4; mksh(1) "Input/output redirection" |
//! | `&>` | `&`, then `>` | dash, posh, `sh`, ksh93 and mksh in POSIX mode | POSIX XCU 2.9.3 "Asynchronous Lists" |
//! | `&>>` | appends both outputs | bash 4+, mksh (not its POSIX mode) | bash manual 3.6.5 |
//! | `&>>` | `&`, then `>>` | dash, posh, `sh`, ksh93 and mksh in POSIX mode | POSIX XCU 2.9.3 |
//! | `&>>` | syntax error | bash 3.2, BusyBox ash, ksh93 (not its POSIX mode) | observed; not in ksh93(1) |
//! | `\|&` | pipes both outputs | bash 4+ | bash manual 3.2.3 "Pipelines" |
//! | `\|&` | ends the list, starts a coprocess | ksh93, mksh | ksh93(1) "Coprocesses"; mksh(1) "Co-processes" |
//! | `\|&` | syntax error | bash 3.2, dash, posh, ash, `sh` | POSIX XCU 2.10 (no such operator) |
//! | `;&` | falls through | bash 4+, ksh93, mksh | bash manual 3.2.5.2 |
//! | `;&` | syntax error | bash 3.2, dash, posh, ash, `sh` | POSIX XCU 2.9.4 (`case`, no such terminator in the shells here); observed |
//! | `;;&` | tests the next patterns | bash 4+, mksh | bash manual 3.2.5.2 |
//! | `;;&` | syntax error | bash 3.2, dash, posh, ash, ksh93, `sh` | observed; not in POSIX XCU 2.9.4 |
//! | `[[` | test command of the shell | bash, ksh93, mksh | bash manual 3.2.5.2 |
//! | `[[` | ordinary command name | dash, posh, BusyBox ash, `sh` | POSIX XCU 2.4 (reserved words) |
//! | `((` | arithmetic command (also `for ((`) | bash, ksh93, mksh | bash manual 3.2.5.2 |
//! | `((` | two subshells | dash, posh, ash, `sh` | POSIX XCU 2.9.4 "Grouping Commands" |
//! | `function` | defines a function | bash, BusyBox ash, ksh93, mksh | bash manual 3.3 |
//! | `function` | ordinary command name | dash, posh, `sh` | POSIX XCU 2.4 (not a required reserved word) |
//! | `select` | loop | bash, ksh93, mksh | bash manual 3.2.5.2 |
//! | `select` | ordinary command name | dash, posh, ash, `sh` | POSIX XCU 2.4 (not a required reserved word) |
//! | `coproc` | starts a coprocess | bash 4+ | bash manual 3.2.6 |
//! | `coproc` | ordinary command name | bash 3.2, dash, posh, ash, ksh93, mksh, `sh` | not in POSIX XCU 2.4; ksh93(1), mksh(1) use `\|&` |
//! | `$'…'` | quoting with escapes | bash, BusyBox ash, ksh93, mksh | bash manual 3.1.2.4 |
//! | `$'…'` | `$`, then single quotes | dash, posh, `sh` | POSIX XCU 2.2 "Quoting"; observed |
//! | `$"…"` | translated string | bash, ksh93, mksh | bash manual 3.1.2.5; ksh93(1) "Quoting" |
//! | `$"…"` | `$`, then double quotes | dash, posh, ash, `sh` | POSIX XCU 2.2 "Quoting" |
//! | `$[…]` | arithmetic | bash | old form of `$((…))`, no longer in the bash manual; observed |
//! | `$[…]` | ordinary text | dash, posh, ash, ksh93, mksh, `sh` | POSIX XCU 2.6 (`$` before `[` is literal) |
//! | `{name}>` | descriptor in a variable | bash 4+ (4.0 is read like 4.1), ksh93 | bash manual 3.6 "Redirections" |
//! | `{name}>` | a word, then a redirection | bash 3.2, dash, posh, ash, mksh, `sh` | POSIX XCU 2.7 "Redirection" |
//! | `<<<` | here-string | bash, ksh93, mksh | bash manual 3.6.7 |
//! | `<<<` | syntax error | dash, posh, ash, `sh` | POSIX XCU 2.7 "Redirection" |
//! | `<(…)`, `>(…)` | process substitution | bash, BusyBox ash, ksh93 | bash manual 3.5.6 |
//! | `<(…)`, `>(…)` | syntax error | dash, posh, mksh, `sh` | POSIX XCU 2.6 (no such expansion) |
//! | `${ …;}`, `${\| …;}` | function substitution | bash 5.3, ksh93, mksh | bash 5.3 NEWS; mksh(1) "Substitution" |
//! | `${ …;}`, `${\| …;}` | syntax error | bash before 5.3, dash, posh, ash, `sh` | POSIX XCU 2.6.2 "Parameter Expansion" |
//! | `x@(…)`: a group behind `?*+@!` in a word | extended glob | bash (`extglob` on), ksh93, mksh | bash manual 3.5.8.1 |
//! | `x@(…)` | syntax error | dash, posh, ash, `sh` | POSIX XCU 2.10 "Shell Grammar" |
//! | `!(…)` where a command can start | a file name pattern as the command name; kept unread | ksh93, mksh | ksh93(1) "File Name Generation"; mksh(1) "File name patterns" |
//! | `!(…)` where a command can start | negated subshell | bash (`extglob` off), dash, posh, ash, `sh` | POSIX XCU 2.9.2 "Pipelines" |
//! | `$(…)`, `<(…)`: a `)` in a comment, here-document or `case` pattern | the substitution ends at the `)` that closes the list | all but bash 3.2 | POSIX XCU 2.6.3 "Command Substitution" |
//! | the same | kept unread | bash 3.2 (it counts parentheses without reading the commands) | observed; bash NEWS 4.0 |
//! | `$((…))` with an unquoted `}` or a double-quoted parenthesis | arithmetic | bash, dash, posh, ash, `sh` | POSIX XCU 2.6.4 "Arithmetic Expansion" |
//! | the same | kept unread: it can run the text as a command substitution | ksh93, mksh | observed with ksh93u+m |
//! | `time` | times the pipeline or compound command after it | bash, ksh93, mksh | bash manual 3.2.3 |
//! | `time` | ordinary command name (the utility) | dash, posh, ash, `sh` | POSIX XCU `time` |
//! | `namespace` | opens a name space; kept unread | ksh93 | ksh93(1) "Name Spaces" |
//! | `namespace` | ordinary command name | bash, dash, posh, ash, mksh, `sh` | POSIX XCU 2.4 (not a reserved word) |
//!
//! `$(<file)` reads a file in bash, ksh93 and mksh and is an empty command
//! with a redirection elsewhere: no dialect runs a command, so the tree is the
//! same for all of them and there is no table entry.
//!
//! "ksh93" and "mksh" in the other rows include their POSIX modes (`set -o
//! posix`, or run as `sh`), which read only `&>` and `&>>` differently.
//!
//! Every other place where the dialects differ is still kept unread by the
//! tokenizer or the parser (ADR 0179, ADR 0184); the code marks those with
//! `DIALECT`.

/// One shell dialect. Versions of a shell are distinct where they read text
/// differently, except that bash 4.0 is read like 4.1 and later although it
/// has no `{name}>`.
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
    /// ksh93 outside its POSIX mode.
    Ksh93,
    /// mksh outside its POSIX mode.
    Mksh,
    /// ksh93 in POSIX mode.
    Ksh93Posix,
    /// mksh in POSIX mode.
    MkshPosix,
}

impl Dialect {
    /// All dialects, in bit order.
    pub const ALL: [Dialect; 9] = [
        Dialect::Bash32,
        Dialect::Bash5,
        Dialect::Bash53,
        Dialect::Posix,
        Dialect::Ash,
        Dialect::Ksh93,
        Dialect::Mksh,
        Dialect::Ksh93Posix,
        Dialect::MkshPosix,
    ];

    const fn bit(self) -> u16 {
        1 << self as u8
    }
}

/// A set of dialects a command is read as.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct DialectSet(u16);

impl DialectSet {
    pub const EMPTY: DialectSet = DialectSet(0);
    pub const BASH32: DialectSet = DialectSet::only(Dialect::Bash32);
    pub const BASH5: DialectSet = DialectSet::only(Dialect::Bash5);
    pub const BASH53: DialectSet = DialectSet::only(Dialect::Bash53);
    pub const POSIX: DialectSet = DialectSet::only(Dialect::Posix);
    pub const ASH: DialectSet = DialectSet::only(Dialect::Ash);
    /// ksh93 in either mode.
    pub const KSH93: DialectSet =
        DialectSet::only(Dialect::Ksh93).union(DialectSet::only(Dialect::Ksh93Posix));
    /// mksh in either mode.
    pub const MKSH: DialectSet =
        DialectSet::only(Dialect::Mksh).union(DialectSet::only(Dialect::MkshPosix));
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
    /// `[[`
    DoubleBracket,
    /// `((` at the start of a command, and `for ((`.
    DoubleParen,
    /// The `function` keyword.
    FunctionKeyword,
    /// The `select` keyword.
    Select,
    /// The `coproc` keyword.
    Coproc,
    /// `$'…'`
    AnsiCQuote,
    /// `$"…"`
    LocaleQuote,
    /// `$[…]`
    BracketArithmetic,
    /// `{name}` before a redirection operator.
    NamedDescriptor,
    /// `<<<`
    HereString,
    /// `<(…)` and `>(…)`
    ProcessSubstitution,
    /// `${ …;}` and `${| …;}`
    FunctionSubstitution,
    /// `?(…)`, `*(…)`, `+(…)`, `@(…)` and `!(…)` in a word.
    ExtendedGlob,
    /// `!(…)` where a command can start.
    NegatedGroup,
    /// A `$(…)`, `<(…)` or `>(…)` whose end bash 3.2 finds elsewhere.
    SubstitutionEnd,
    /// The `time` reserved word before a pipeline.
    TimeKeyword,
    /// The `namespace` keyword of ksh93.
    Namespace,
    /// An unquoted `}` or a double-quoted parenthesis in a `$((…))`.
    ArithmeticFallback,
}

/// How a divergence point is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reading {
    /// The operator of the extension (a redirection, a pipe, a `case`
    /// terminator).
    Extension,
    /// The `&` of a background list; what follows is read after it.
    Background,
    /// The text is ordinary words and operators, without the extension.
    Plain,
    /// `|&` of the Korn shells: the list ends and runs as a coprocess.
    Coprocess,
    /// The shell refuses the text.
    SyntaxError,
}

const NEW_BASH: DialectSet = DialectSet::BASH5.union(DialectSet::BASH53);
const KSH: DialectSet = DialectSet::KSH93.union(DialectSet::MKSH);
const KSH_POSIX: DialectSet =
    DialectSet::only(Dialect::Ksh93Posix).union(DialectSet::only(Dialect::MkshPosix));
const AMP_GREAT: DialectSet = DialectSet::BASH
    .union(DialectSet::ASH)
    .union(DialectSet::only(Dialect::Ksh93))
    .union(DialectSet::only(Dialect::Mksh));
const NEW_BASH_PLAIN_MKSH: DialectSet = NEW_BASH.union(DialectSet::only(Dialect::Mksh));
const NEW_BASH_MKSH: DialectSet = NEW_BASH.union(DialectSet::MKSH);
const NEW_BASH_KSH: DialectSet = NEW_BASH.union(KSH);
const NOT_AMP_GREAT: DialectSet = rest(AMP_GREAT);
const NOT_NEW_BASH_MKSH: DialectSet = rest(NEW_BASH_MKSH);
const NOT_NEW_BASH_KSH: DialectSet = rest(NEW_BASH_KSH);
const BACKGROUND: DialectSet = DialectSet::POSIX.union(KSH_POSIX);
const APPEND_REFUSED: DialectSet = rest(NEW_BASH_PLAIN_MKSH.union(BACKGROUND));
const PIPE_REFUSED: DialectSet = rest(NEW_BASH.union(KSH));

const BASH_KSH: DialectSet = DialectSet::BASH.union(KSH);
const BASH_ASH_KSH: DialectSet = BASH_KSH.union(DialectSet::ASH);
const NAMED_FD: DialectSet = NEW_BASH.union(DialectSet::KSH93);
const PROCESS: DialectSet = DialectSet::BASH
    .union(DialectSet::KSH93)
    .union(DialectSet::ASH);
const FUNSUB: DialectSet = DialectSet::BASH53.union(KSH);
const NOT_BASH32: DialectSet = rest(DialectSet::BASH32);
const NOT_KSH93: DialectSet = rest(DialectSet::KSH93);
const NOT_KSH: DialectSet = rest(KSH);
const NOT_BASH_KSH: DialectSet = rest(BASH_KSH);
const NOT_BASH_ASH_KSH: DialectSet = rest(BASH_ASH_KSH);
const NOT_NEW_BASH: DialectSet = rest(NEW_BASH);
const NOT_BASH: DialectSet = rest(DialectSet::BASH);
const NOT_NAMED_FD: DialectSet = rest(NAMED_FD);
const NOT_PROCESS: DialectSet = rest(PROCESS);
const NOT_FUNSUB: DialectSet = rest(FUNSUB);

/// Every POSIX-like dialect outside `of`.
const fn rest(of: DialectSet) -> DialectSet {
    DialectSet(DialectSet::ALL_POSIX_LIKE.0 & !of.0)
}

impl Divergence {
    pub const ALL: [Divergence; 23] = [
        Divergence::AmpGreat,
        Divergence::AmpDoubleGreat,
        Divergence::PipeAmp,
        Divergence::SemiAmp,
        Divergence::DoubleSemiAmp,
        Divergence::DoubleBracket,
        Divergence::DoubleParen,
        Divergence::FunctionKeyword,
        Divergence::Select,
        Divergence::Coproc,
        Divergence::AnsiCQuote,
        Divergence::LocaleQuote,
        Divergence::BracketArithmetic,
        Divergence::NamedDescriptor,
        Divergence::HereString,
        Divergence::ProcessSubstitution,
        Divergence::FunctionSubstitution,
        Divergence::ExtendedGlob,
        Divergence::NegatedGroup,
        Divergence::SubstitutionEnd,
        Divergence::TimeKeyword,
        Divergence::Namespace,
        Divergence::ArithmeticFallback,
    ];

    /// The readings of this point; the sets partition
    /// [`DialectSet::ALL_POSIX_LIKE`].
    fn table(self) -> &'static [(DialectSet, Reading)] {
        use Reading::{Background, Coprocess, Extension, Plain, SyntaxError};
        match self {
            Divergence::AmpGreat => &[(AMP_GREAT, Extension), (NOT_AMP_GREAT, Background)],
            Divergence::AmpDoubleGreat => &[
                (NEW_BASH_PLAIN_MKSH, Extension),
                (BACKGROUND, Background),
                (APPEND_REFUSED, SyntaxError),
            ],
            Divergence::PipeAmp => &[
                (NEW_BASH, Extension),
                (KSH, Coprocess),
                (PIPE_REFUSED, SyntaxError),
            ],
            Divergence::SemiAmp => &[(NEW_BASH_KSH, Extension), (NOT_NEW_BASH_KSH, SyntaxError)],
            Divergence::DoubleSemiAmp => {
                &[(NEW_BASH_MKSH, Extension), (NOT_NEW_BASH_MKSH, SyntaxError)]
            }
            Divergence::DoubleBracket
            | Divergence::DoubleParen
            | Divergence::Select
            | Divergence::LocaleQuote
            | Divergence::TimeKeyword => &[(BASH_KSH, Extension), (NOT_BASH_KSH, Plain)],
            Divergence::FunctionKeyword | Divergence::AnsiCQuote => {
                &[(BASH_ASH_KSH, Extension), (NOT_BASH_ASH_KSH, Plain)]
            }
            Divergence::Coproc => &[(NEW_BASH, Extension), (NOT_NEW_BASH, Plain)],
            Divergence::BracketArithmetic => &[(DialectSet::BASH, Extension), (NOT_BASH, Plain)],
            Divergence::NamedDescriptor => &[(NAMED_FD, Extension), (NOT_NAMED_FD, Plain)],
            Divergence::HereString | Divergence::ExtendedGlob => {
                &[(BASH_KSH, Extension), (NOT_BASH_KSH, SyntaxError)]
            }
            Divergence::Namespace => &[(DialectSet::KSH93, Extension), (NOT_KSH93, Plain)],
            Divergence::SubstitutionEnd => {
                &[(NOT_BASH32, Extension), (DialectSet::BASH32, SyntaxError)]
            }
            Divergence::NegatedGroup => &[(KSH, Extension), (NOT_KSH, Plain)],
            Divergence::ArithmeticFallback => &[(KSH, SyntaxError), (NOT_KSH, Plain)],
            Divergence::ProcessSubstitution => &[(PROCESS, Extension), (NOT_PROCESS, SyntaxError)],
            Divergence::FunctionSubstitution => &[(FUNSUB, Extension), (NOT_FUNSUB, SyntaxError)],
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

/// Whether one of `dialects` looks for the end of a `$(…)` without reading
/// the commands in it (bash 3.2).
pub(crate) fn ends_substitutions_unread(dialects: DialectSet) -> bool {
    readings(Divergence::SubstitutionEnd, dialects)
        .any(|(_, reading)| reading == Reading::SyntaxError)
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
