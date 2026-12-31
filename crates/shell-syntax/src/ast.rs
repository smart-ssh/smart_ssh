//! Syntax tree: the nodes the parser produces, each carrying a [`Span`].
//!
//! Every construct the shell can run a command from is a node. What the parser
//! does not model is an explicit [`Opaque`] node, never a silent gap. Words
//! are the tokenizer's [`Word`]s: their parts hold the substitutions as
//! parsed trees ([`PartKind::CommandSubstitutionTree`] and friends).
//!
//! Spans are byte ranges into the parsed text and nest: a node's span lies
//! inside its parent's. A [`List`] ends before its terminator, a [`Compound`]
//! includes its trailing redirections.

mod simple;
pub(crate) mod walk;

pub use simple::{NodeKind, SimpleCommandRef, SimpleCommands};

use std::sync::Arc;

use crate::dialect::DialectSet;
use crate::span::Span;
use crate::token::{LexError, RedirectFd, RedirectOp, Word, WordPart};

/// A list of complete commands: the input, or the body of a compound command
/// or a substitution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    pub span: Span,
    /// The dialects this list was read as.
    pub dialects: DialectSet,
    pub lists: Vec<List>,
    /// A compound body that declares here-documents, whose bodies may still
    /// have to be attached to it.
    pub(crate) here_documents: bool,
}

impl Program {
    /// Every simple command, including those inside compound bodies,
    /// function bodies, substitutions, here-document bodies and the branches
    /// of alternatives (a command in several branches is listed once per
    /// branch), each with its dialects and the kinds of the nodes around it.
    /// The order is that of the tree: the
    /// commands of a here-document body come right after their command
    /// (`cat <<E; x` with the body `$(b)` gives `cat`, `b`, `x`).
    pub fn simple_commands(&self) -> SimpleCommands<'_> {
        SimpleCommands::new(self)
    }
}

/// Pipelines joined by `&&` and `||`, with the terminator that follows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct List {
    /// From the first pipeline to the end of the last one (no terminator).
    pub span: Span,
    pub first: Pipeline,
    pub rest: Vec<AndOrTail>,
    pub terminator: Option<Terminator>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AndOrTail {
    pub op: AndOrOp,
    pub op_span: Span,
    pub pipeline: Pipeline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AndOrOp {
    /// `&&`
    And,
    /// `||`
    Or,
}

/// `;`, `&` or an unquoted newline after a list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Terminator {
    pub kind: TerminatorKind,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminatorKind {
    Semi,
    /// `&`: the list runs in the background.
    Amp,
    Newline,
}

/// `[time [-p]] [!] command [| command]…`; `time` and `!` may come in either
/// order and repeat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pipeline {
    pub span: Span,
    pub prefixes: Vec<PipelinePrefix>,
    /// At least one, except for a lone `time`.
    pub commands: Vec<Command>,
    /// `pipes[i]` joins `commands[i]` and `commands[i + 1]`.
    pub pipes: Vec<PipeOp>,
}

impl Pipeline {
    /// Whether an odd number of `!` negates the status.
    pub fn negated(&self) -> bool {
        self.prefixes
            .iter()
            .filter(|prefix| prefix.kind == PrefixKind::Bang)
            .count()
            % 2
            == 1
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PipelinePrefix {
    pub kind: PrefixKind,
    /// The word (for `time -p` it includes the option).
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrefixKind {
    /// `!`
    Bang,
    /// `time`; `posix` with `-p`.
    Time { posix: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PipeOp {
    /// `|&` also pipes standard error.
    pub with_stderr: bool,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Simple(SimpleCommand),
    Compound(Compound),
    FunctionDef(FunctionDef),
    Coproc(Coproc),
    Opaque(Opaque),
    Alt(Alt),
}

/// What the dialects read differently: a stretch of a list, or one command of a
/// list. For a stretch it is the only command of a list without a terminator
/// and each branch holds the lists (with their terminators) as its dialects
/// read them; for a command it stands in that command's place and each branch
/// holds one list with the one command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alt {
    pub span: Span,
    /// The sets of the branches partition the set of the enclosing program.
    pub branches: Vec<(DialectSet, Program)>,
}

impl Command {
    pub fn span(&self) -> Span {
        match self {
            Command::Simple(node) => node.span,
            Command::Compound(node) => node.span,
            Command::FunctionDef(node) => node.span,
            Command::Coproc(node) => node.span,
            Command::Opaque(node) => node.span,
            Command::Alt(node) => node.span,
        }
    }
}

/// A command the parser does not model: a syntax error or a form the
/// tokenizer refuses. The span runs from where the construct starts to where
/// the parser resumes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opaque {
    pub reason: OpaqueReason,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpaqueReason {
    /// A token that fits no position of the grammar (`)` or `fi` without its
    /// opener, a word after the end of a compound command, a missing name).
    UnexpectedToken,
    /// The input ended inside a construct (`if` without `fi`).
    UnexpectedEnd,
    /// More nesting than [`ParseOptions::max_depth`](crate::ParseOptions)
    /// allows. For a compound command the parse resumes after it; for a
    /// substitution it does not: this node then covers the rest of the input.
    TooDeep,
    /// The text cannot be read (an unterminated quote or here-document, or a
    /// form the tokenizer refuses, ADR 0179), or a subscript or array value
    /// leaves open where the next command starts (parser, ADR 0184). It swallows the rest
    /// of the input: nothing after it is read.
    Unreadable(LexError),
    /// A form the shells read differently, or whose meaning depends on values
    /// at run time (ADR 0184): the text is kept unread, and the input after
    /// it is read on.
    Ambiguous,
}

/// `NAME=value… word… redirection…` in the order of the input; the
/// redirections keep their place between and after the words (compare the
/// spans).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimpleCommand {
    pub span: Span,
    pub assignments: Vec<Assignment>,
    pub words: Vec<Word>,
    pub redirects: Vec<Redirect>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assignment {
    pub span: Span,
    pub name: Span,
    /// The parts of `[…]` after the name.
    pub index: Option<Vec<WordPart>>,
    /// `+=`
    pub append: bool,
    pub value: AssignValue,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssignValue {
    /// The word after `=` (empty for `a=`).
    Word(Word),
    /// `a=(x y)`: the elements (`[1]=x` stays one word).
    Array { span: Span, elements: Vec<Word> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Redirect {
    /// From the descriptor to the end of the target.
    pub span: Span,
    pub fd: Option<RedirectFd>,
    pub op: RedirectOp,
    pub target: RedirectTarget,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RedirectTarget {
    Word(Word),
    HereDoc(HereDoc),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HereDoc {
    /// The delimiter without quotes.
    pub delimiter: String,
    pub quoted: bool,
    pub strip_tabs: bool,
    /// The lines of the body, without the delimiter line.
    pub body_span: Span,
    /// The parts of the body (text and expansions); `None` when the delimiter
    /// is quoted, because the body is then taken literally.
    pub body: Option<Vec<WordPart>>,
    /// Which `<<` of the parsed text this is (its body is read later).
    pub(crate) slot: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Compound {
    pub span: Span,
    pub kind: CompoundKind,
    /// Redirections after the end of the command.
    pub redirects: Vec<Redirect>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompoundKind {
    /// `{ …; }`
    BraceGroup(Arc<Program>),
    /// `( … )`
    Subshell(Arc<Program>),
    /// `if` / `elif` branches and the optional `else`.
    If {
        branches: Vec<IfBranch>,
        else_body: Option<Arc<Program>>,
    },
    While {
        condition: Arc<Program>,
        body: Arc<Program>,
    },
    Until {
        condition: Arc<Program>,
        body: Arc<Program>,
    },
    /// `for name [in words]; do …; done`; `items` is `None` without `in`.
    For {
        name: Span,
        items: Option<Vec<Word>>,
        body: Arc<Program>,
    },
    /// `for ((init; cond; step)); do …; done`; `header` is the text between
    /// the parentheses with its nested substitutions.
    ArithFor { header: Word, body: Arc<Program> },
    Select {
        name: Span,
        items: Option<Vec<Word>>,
        body: Arc<Program>,
    },
    Case {
        subject: Word,
        clauses: Vec<CaseClause>,
    },
    /// `[[ … ]]`: the plain words between the brackets (an operator that
    /// groups or combines, `&&`, `||`, `(`, `)`, `<` and `>`, makes the
    /// command opaque, because the POSIX shells read it as a command
    /// boundary; so does a newline). No command runs inside except through
    /// the substitutions in them. Arithmetic operands that can run a command
    /// through a subscript or an expansion that hides code (ADR 0184) make
    /// the command opaque, too.
    Test(Vec<Word>),
    /// `(( … ))`: the expression with its nested substitutions. Only an
    /// expression without letters or subscripts, and without text that hides
    /// code (ADR 0184), is read; the POSIX shells
    /// read `((` as two subshells, and a subscript is evaluated by the shell.
    Arithmetic(Word),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IfBranch {
    /// From `if` or `elif` to the end of the body.
    pub span: Span,
    pub condition: Arc<Program>,
    pub body: Arc<Program>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaseClause {
    /// From the first pattern to the end of the terminator.
    pub span: Span,
    pub patterns: Vec<Word>,
    pub body: Arc<Program>,
    /// `None` for the last clause without one.
    pub terminator: Option<CaseTerminator>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaseTerminator {
    pub kind: CaseTerminatorKind,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaseTerminatorKind {
    /// `;;`
    Break,
    /// `;&`: run the next body too.
    FallThrough,
    /// `;;&`: test the next patterns.
    Continue,
}

/// `name() body` or `function name [()] body`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionDef {
    pub span: Span,
    pub name: Word,
    /// Written with the `function` keyword.
    pub keyword: bool,
    pub body: Box<Compound>,
    /// Redirections after the body.
    pub redirects: Vec<Redirect>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Coproc {
    pub span: Span,
    pub name: Option<Word>,
    pub command: Box<Command>,
}
