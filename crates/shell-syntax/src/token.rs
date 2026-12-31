//! Tokens: the units the lexer produces, each carrying a [`Span`].
//!
//! Spans are byte ranges into the lexed text and always fall on character
//! boundaries. Tokens plus the blanks (space, tab) and line continuations
//! between them cover the input exactly.

use std::sync::Arc;

use crate::ast::Program;
use crate::dialect::DialectSet;
use crate::Span;

/// One token of the command text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenKind {
    /// A word with its quoted and expanded parts.
    Word(Word),
    /// A control operator or a bracket.
    Operator(Operator),
    /// A redirection operator with its optional leading descriptor.
    Redirect(Redirect),
    /// An unquoted newline.
    Newline,
    /// A `#` comment, up to (not including) the newline.
    Comment,
    /// The body of a here-document, read after the newline that ends the line
    /// with its `<<`.
    HereDocBody(HereDocBody),
    /// Something the tokenizer cannot read; the span runs to the end of the
    /// input. After it only [`TokenKind::Eof`] follows.
    Error(LexError),
    /// The end of the input (empty span at the end).
    Eof,
}

/// A word: parts in order, together covering `span`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Word {
    pub span: Span,
    pub parts: Vec<WordPart>,
}

impl Word {
    /// The text of the word if it consists of unquoted literal text only
    /// (what reserved words such as `case` or `esac` need).
    pub fn plain_text<'a>(&self, input: &'a str) -> Option<&'a str> {
        self.parts
            .iter()
            .all(|part| matches!(part.kind, PartKind::Literal))
            .then(|| self.span.slice(input))
            .flatten()
    }
}

/// A part of a word with its own span.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WordPart {
    pub kind: PartKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PartKind {
    /// Unquoted text without special meaning (also quoted-context text).
    Literal,
    /// `'…'`.
    SingleQuoted,
    /// `"…"` with the parts inside.
    DoubleQuoted(Vec<WordPart>),
    /// `$'…'`.
    AnsiCQuoted,
    /// A stretch of a word, or a whole here-document body, that the dialects
    /// read differently without ending it elsewhere (ADR 0192): one list of
    /// parts per reading, empty where a reading has none. The sets partition
    /// the set of the enclosing program. Only the parser returns it.
    Alternative(Vec<(DialectSet, Vec<WordPart>)>),
    /// `$"…"` with the parts inside.
    LocaleQuoted(Vec<WordPart>),
    /// A backslash and the character it escapes.
    Escape,
    /// A backslash followed by a newline.
    LineContinuation,
    /// `$name`, `$1`, `$@`, … or `${…}`.
    Parameter(Parameter),
    /// `$(…)`; the tokens inside, without the closing parenthesis.
    CommandSubstitution(Vec<Token>),
    /// `` `…` `` without a backslash inside; the tokens inside. With a
    /// backslash the tokenizer reports [`LexError::EscapedBackticks`].
    Backticks(Vec<Token>),
    /// `$((…))`; the parts of the expression. The parser also reads `$[…]`
    /// this way (its span starts with `$[`).
    Arithmetic(Vec<WordPart>),
    /// `<(…)` (`input`) or `>(…)`; the tokens inside.
    ProcessSubstitution { input: bool, tokens: Vec<Token> },
    /// `$(…)` read by the parser: the commands inside, as a tree. The
    /// tokenizer alone ([`Lexer::tokenize`](crate::Lexer::tokenize)) returns
    /// [`PartKind::CommandSubstitution`] instead.
    CommandSubstitutionTree(Arc<Program>),
    /// `` `…` `` read by the parser: the commands inside (after the shell
    /// removed the backslashes), as a tree with spans into the input.
    BackticksTree(Arc<Program>),
    /// `<(…)` or `>(…)` read by the parser.
    ProcessSubstitutionTree { input: bool, program: Arc<Program> },
    /// `${ …; }` (the value is the output) or `${| …; }` (`reply`: the value
    /// is `REPLY`), read by the parser only.
    FunctionSubstitutionTree { reply: bool, program: Arc<Program> },
    /// `~` or `~user` at the start of a word.
    Tilde,
    /// One of `*`, `?`, `[`.
    Glob,
    /// One of `{`, `}` and, inside braces, `,`.
    BraceExpansion,
}

/// A parameter expansion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parameter {
    pub braced: bool,
    /// `${#name}` or `${!name}`.
    pub prefix: ParamPrefix,
    /// The name, the digits or the special parameter character.
    pub name: Span,
    /// The parts of `[…]` after the name.
    pub subscript: Option<Vec<WordPart>>,
    pub op: Option<ParamOp>,
    /// The parts after the operator, up to the closing brace.
    pub arg: Vec<WordPart>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamPrefix {
    None,
    /// `${#name}`.
    Length,
    /// `${!name}`.
    Indirect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParamOp {
    pub kind: ParamOpKind,
    /// The operator text (`:-`, `##`, `@Q`, …).
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamOpKind {
    /// `-` / `:-`.
    UseDefault,
    /// `=` / `:=`.
    AssignDefault,
    /// `?` / `:?`.
    ErrorIfUnset,
    /// `+` / `:+`.
    UseAlternative,
    /// `:` (substring).
    Substring,
    /// `#` / `##`.
    TrimPrefix,
    /// `%` / `%%`.
    TrimSuffix,
    /// `/`, `//`, `/#`, `/%`.
    Replace,
    /// `^` / `^^`.
    UpperCase,
    /// `,` / `,,`.
    LowerCase,
    /// `@` and one letter.
    Transform,
    /// `*` (or `@`) after `${!prefix`.
    PrefixNames,
}

/// Control operators and brackets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operator {
    /// `&&`
    AndIf,
    /// `||`
    OrIf,
    /// `;`
    Semi,
    /// `;;`
    DoubleSemi,
    /// `;&`
    SemiAmp,
    /// `;;&`
    DoubleSemiAmp,
    /// `&`
    Amp,
    /// `|`
    Pipe,
    /// `|&`
    PipeAmp,
    /// `(`
    LParen,
    /// `)`
    RParen,
    /// A word that is exactly `{`: a reserved-word candidate.
    LBrace,
    /// A word that is exactly `}`: a reserved-word candidate.
    RBrace,
    /// `))` that ends an arithmetic command ([`Mode::Arithmetic`](crate::lexer::Mode)).
    DoubleRParen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Redirect {
    pub op: RedirectOp,
    /// The descriptor before the operator (`2` in `2>`, `{fd}` in `{fd}>`).
    pub fd: Option<RedirectFd>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedirectFd {
    /// Digits.
    Number(Span),
    /// The name between the braces of `{name}`.
    Name(Span),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedirectOp {
    /// `<`
    In,
    /// `>`
    Out,
    /// `>>`
    Append,
    /// `>|`
    Clobber,
    /// `<>`
    ReadWrite,
    /// `<&`
    DupIn,
    /// `>&`
    DupOut,
    /// `&>`
    OutErr,
    /// `&>>`
    AppendErr,
    /// `<<`
    HereDoc,
    /// `<<-`
    HereDocStripTabs,
    /// `<<<`
    HereString,
}

/// The body of a here-document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HereDocBody {
    /// The body lines without the delimiter line.
    pub content: Span,
    /// The delimiter line (the token's span ends after its newline).
    pub delimiter_line: Span,
    /// The delimiter the body was read for, without quotes.
    pub delimiter: String,
    /// The delimiter was quoted: the body is taken literally.
    pub quoted: bool,
    /// Expansions in the body (empty when `quoted`).
    pub parts: Vec<WordPart>,
}

/// Why the tokenizer produced an [`TokenKind::Error`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LexError {
    /// The dialects read the text here differently: the parser reads the
    /// enclosing list element once per reading. It never stays in a tree.
    DialectSplit,
    /// The dialects being followed refuse the operator or a part of a word.
    /// The input after it is read on.
    DialectSyntax,
    UnterminatedSingleQuote,
    UnterminatedDoubleQuote,
    UnterminatedAnsiC,
    UnterminatedBackticks,
    /// `$(`, `<(`, `>(`.
    UnterminatedSubstitution,
    /// `${` without its `}`.
    UnterminatedParameter,
    /// An unterminated `$((` (a `((` command and the `$[` form are refused,
    /// not read).
    UnterminatedArithmetic,
    UnterminatedHereDoc,
    /// The input ends with a lone backslash.
    TrailingBackslash,
    /// A `${` that is neither a parameter expansion nor a function
    /// substitution (`${a;rm;}`, `${a|b}`): bash reports "bad substitution".
    InvalidParameter,
    /// More than the supported number of nested substitutions or quotes.
    NestingTooDeep,
    /// A `\<newline>` inside an operator, a `$`-form or a reserved word. The
    /// shell removes it before it recognizes the token; the tokenizer reads
    /// tokens as written, so it refuses the input instead of reading another
    /// command than the shell runs.
    LineContinuation,
    /// A construct whose end the tokenizer cannot find with the shell's rules
    /// inside a nested list (`((…))`, `[[ … ]]`, extended glob groups,
    /// `function` and `coproc`), that bash reads depending on options, or an
    /// arithmetic text (`$((…))`, `$[…]`, a substring offset or length or a
    /// subscript of `${…}`) that hides a command in an expansion or a quoted
    /// value; a subscripted descriptor name `{name[…]}`; a `{name}`
    /// descriptor or a `$name` with a `.` (descriptor only) or a non-ASCII
    /// character, which only some shells take; and, from the parser, a
    /// subscript or array element whose end the shells see differently and
    /// text glued to an array value (ADR 0184).
    AmbiguousConstruct,
    /// A here-document delimiter whose text the tokenizer cannot compute as
    /// the shell does (`$'\n'` escapes, expansions inside the word).
    AmbiguousHereDocDelimiter,
    /// A backtick substitution with a backslash inside. The shell removes the
    /// backslashes before it reads the command, so the text has other byte
    /// offsets than the input. The tokenizer alone refuses it instead of
    /// returning a part without tokens; the parser decodes it (ADR 0184).
    EscapedBackticks,
}

impl LexError {
    /// The errors that say "the tokenizer refuses to read this input" (as
    /// opposed to "the input is incomplete").
    pub fn is_refusal(self) -> bool {
        matches!(
            self,
            LexError::NestingTooDeep
                | LexError::LineContinuation
                | LexError::AmbiguousConstruct
                | LexError::AmbiguousHereDocDelimiter
                | LexError::EscapedBackticks
        )
    }
}

/// A position the evaluation must treat with care (it feeds the Confirm floor).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Flag {
    pub pos: usize,
    pub kind: FlagKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FlagKind {
    /// A control character other than tab and newline (also carriage return).
    Control,
    /// A whitespace character outside ASCII.
    NonAsciiWhitespace,
    /// An invisible format character (zero-width, bidi control, BOM, …).
    InvisibleFormat,
}

/// Whether `parts`, which the shell evaluates as arithmetic, can hide a
/// command from the tree (ADR 0184). The value of an expansion is evaluated
/// again, and a subscript in it can run a command that no static text shows.
/// So the text must hold no more than digits, names, operators and plain
/// variable references: an expansion other than `$name`, `${name}`, `${#name}`
/// or an arithmetic expansion (read and checked itself) hides code, and so do
/// quoted or escaped text with a `[`, `$` or backtick, and a `$'…'` string
/// with a backslash escape (`$'\x5b'` is a `[` that the text does not show).
/// Every arithmetic context asks this one question: the operands of `${…}`,
/// subscripts, `$((…))`, `$[…]`, `((…))`, `for ((…))` and `[[ … -eq … ]]`.
pub(crate) fn hides_arithmetic_code(parts: &[WordPart], input: &str) -> bool {
    hides_code(parts, input, false)
}

fn hides_code(parts: &[WordPart], input: &str, quoted: bool) -> bool {
    parts.iter().any(|part| match &part.kind {
        PartKind::Parameter(parameter) => match parameter.prefix {
            // The length is a number. A subscript was checked when it was read.
            ParamPrefix::Length => parameter.op.is_some(),
            ParamPrefix::None => parameter.subscript.is_some() || parameter.op.is_some(),
            ParamPrefix::Indirect => true,
        },
        PartKind::DoubleQuoted(inner) | PartKind::LocaleQuoted(inner) => {
            hides_code(inner, input, true)
        }
        PartKind::AnsiCQuoted => part
            .span
            .slice(input)
            // Without the `$'` that opens it.
            .is_none_or(|text| text.contains('\\') || has_code_byte(text.get(2..).unwrap_or(""))),
        PartKind::SingleQuoted | PartKind::Escape => {
            part.span.slice(input).is_none_or(has_code_byte)
        }
        PartKind::Literal => quoted && part.span.slice(input).is_none_or(has_code_byte),
        // Refused when it was read, unless its text is plain itself.
        PartKind::Arithmetic(_) => false,
        PartKind::Alternative(branches) => branches
            .iter()
            .any(|(_, parts)| hides_code(parts, input, quoted)),
        PartKind::LineContinuation
        | PartKind::Tilde
        | PartKind::Glob
        | PartKind::BraceExpansion => false,
        _ => true,
    })
}

/// Whether the target of `>&` could run a command when the shell expands it a
/// second time (bash 3.2 and 5.2 do so for a target that is no descriptor).
/// `false` only for literal, quoted and escaped text without `$`, backtick,
/// `<` or `>` (`$'…'` also without a backslash), `~` and line continuations.
/// `<` and `>` count alone: the second expansion performs process
/// substitution, and `<(` can be split over two parts.
pub(crate) fn expands_again(parts: &[WordPart], input: &str) -> bool {
    let holds_code = |text: &str| text.contains(['$', '`', '<', '>']);
    parts.iter().any(|part| match &part.kind {
        PartKind::Literal | PartKind::SingleQuoted | PartKind::Escape => {
            part.span.slice(input).is_none_or(holds_code)
        }
        PartKind::DoubleQuoted(inner) | PartKind::LocaleQuoted(inner) => {
            expands_again(inner, input)
        }
        PartKind::AnsiCQuoted => part
            .span
            .slice(input)
            // Without the `$'` that opens it.
            .and_then(|text| text.get(2..))
            .is_none_or(|text| text.contains('\\') || holds_code(text)),
        PartKind::Alternative(branches) => branches
            .iter()
            .any(|(_, parts)| expands_again(parts, input)),
        PartKind::Tilde | PartKind::LineContinuation => false,
        _ => true,
    })
}

fn has_code_byte(text: &str) -> bool {
    text.bytes().any(|b| matches!(b, b'[' | b'$' | b'`'))
}
