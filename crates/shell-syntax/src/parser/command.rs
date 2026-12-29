//! Commands: simple commands with their assignments and redirections,
//! function definitions and coprocesses.

use super::list::CLOSING_WORDS;
use super::{Class, Parse, Parser};
use crate::ast::{
    AssignValue, Assignment, Command, Coproc, FunctionDef, HereDoc, Redirect, RedirectTarget,
    SimpleCommand,
};
use crate::lexer::{has_foreign_name_byte, is_name_byte};
use crate::span::Span;
use crate::token::{
    expands_again, hides_arithmetic_code, Operator, PartKind, RedirectOp, TokenKind, Word, WordPart,
};

/// What a simple command has read so far.
#[derive(Default)]
struct SimpleParts {
    assignments: Vec<Assignment>,
    words: Vec<Word>,
    redirects: Vec<Redirect>,
}

/// Words that start a compound command.
const COMPOUND_WORDS: &[&str] = &["if", "while", "until", "for", "select", "case", "[["];

impl Parser<'_, '_> {
    /// One command; the next token is its first. Every arm hands its result
    /// on without a `?`: each of those would add a command-sized temporary to
    /// this frame, which every nesting level of the input pays.
    pub(super) fn command(&mut self) -> Parse<Command> {
        match self.look(true) {
            Class::Word(Some(word)) if COMPOUND_WORDS.contains(&word) => {
                self.compound().map(Command::Compound)
            }
            Class::Word(Some("function")) => self.function_keyword(),
            Class::Word(Some("coproc")) => self.coproc(),
            Class::Word(Some(word)) if CLOSING_WORDS.contains(&word) => Err(self.fail()),
            Class::Word(_) | Class::Redirect => self.simple_command(),
            Class::Op(Operator::LBrace | Operator::LParen) => {
                self.compound().map(Command::Compound)
            }
            _ => Err(self.fail()),
        }
    }

    /// `[assignments] [words] [redirections]` in any order after the
    /// assignments; the first word may be a function name.
    ///
    /// The loop only looks at the next token; what is done with it is in
    /// [`Self::simple_item`]. Reading a token can recurse into a nested
    /// command, so this frame is paid once per nesting level: it holds no
    /// temporary of the items.
    fn simple_command(&mut self) -> Parse<Command> {
        let start = self.next_span().start;
        let mut parts = SimpleParts::default();
        loop {
            // Before the command word a `(` may follow (an array value, the
            // `()` of a function definition); the tokenizer refuses it later.
            let command_start = parts.words.is_empty()
                || (parts.words.len() == 1
                    && parts.assignments.is_empty()
                    && parts.redirects.is_empty());
            let class = self.look(command_start);
            if parts.words.len() == 1
                && parts.assignments.is_empty()
                && parts.redirects.is_empty()
                && class == Class::Op(Operator::LParen)
            {
                let name = parts.words.remove(0);
                return self.function_definition(name, start, false);
            }
            if !self.simple_item(class, &mut parts)? {
                break;
            }
        }
        Ok(Command::Simple(SimpleCommand {
            span: Span::new(start, self.last_end),
            assignments: parts.assignments,
            words: parts.words,
            redirects: parts.redirects,
        }))
    }

    /// The token `class` of a simple command: a word (an assignment or an
    /// argument) or a redirection; `false` when it does not belong to the
    /// command. Whether a word is the name of a function definition is decided
    /// by the token after it, in the loop.
    #[inline(never)]
    fn simple_item(&mut self, class: Class<'_>, parts: &mut SimpleParts) -> Parse<bool> {
        match class {
            Class::Word(_) | Class::Op(Operator::LBrace | Operator::RBrace) => {
                if parts.words.is_empty() && self.next_word_has_continuation() {
                    let span = self.bump().token.span;
                    return Err(Self::ambiguous(span));
                }
                let word = self.bump_word();
                if parts.words.is_empty() {
                    if let Some(prefix) = self.split_assignment(&word)? {
                        parts.assignments.push(self.assignment(word, prefix)?);
                        return Ok(true);
                    }
                }
                parts.words.push(word);
                Ok(true)
            }
            Class::Redirect => {
                parts.redirects.push(self.redirect()?);
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// A redirection: the operator (with its descriptor) and the word after
    /// it, which for `<<` is the delimiter whose body is read later.
    #[inline(never)]
    pub(super) fn redirect(&mut self) -> Parse<Redirect> {
        let tok = self.bump();
        let TokenKind::Redirect(redirect) = tok.token.kind else {
            return Err(self.fail());
        };
        if !matches!(
            self.look(false),
            Class::Word(_) | Class::Op(Operator::LBrace | Operator::RBrace)
        ) {
            return Err(self.fail());
        }
        let target = self.bump_word();
        let end = target.span.end;
        if redirect.op == RedirectOp::DupOut && expands_again(&target.parts, self.input) {
            return Err(Self::ambiguous(Span::new(tok.token.span.start, end)));
        }
        let target = if matches!(
            redirect.op,
            RedirectOp::HereDoc | RedirectOp::HereDocStripTabs
        ) {
            RedirectTarget::HereDoc(HereDoc {
                delimiter: String::new(),
                quoted: false,
                strip_tabs: redirect.op == RedirectOp::HereDocStripTabs,
                body_span: Span::new(end, end),
                body: None,
                slot: tok.slot,
            })
        } else {
            RedirectTarget::Word(target)
        };
        Ok(Redirect {
            span: Span::new(tok.token.span.start, end),
            fd: redirect.fd,
            op: redirect.op,
            target,
        })
    }

    /// Redirections after the end of a compound command or a function body.
    pub(super) fn trailing_redirects(&mut self) -> Parse<Vec<Redirect>> {
        let mut redirects = Vec::new();
        while self.look(false) == Class::Redirect {
            redirects.push(self.redirect()?);
        }
        Ok(redirects)
    }

    // ---- assignments -----------------------------------------------------

    /// The offset (in the word) of the `]` that ends the subscript opened by
    /// the `[` at `open`; `Ok(None)` when there is none. The `]` is searched
    /// in the unquoted text of the word, expansions and quotes being skipped
    /// as units; an escape in the subscript makes the word unreadable,
    /// because its end depends on the shell.
    #[inline(never)]
    fn subscript_end(&self, word: &Word, open: usize) -> Parse<Option<usize>> {
        let Some(text) = word.span.slice(self.input) else {
            return Ok(None);
        };
        let (base, bytes) = (word.span.start, text.as_bytes());
        let mut at = open;
        let mut depth = 0usize;
        loop {
            if at >= bytes.len() {
                return Ok(None);
            }
            let part = word
                .parts
                .iter()
                .find(|p| p.span.start <= base + at && base + at < p.span.end);
            match part {
                Some(part)
                    if matches!(part.kind, PartKind::Escape | PartKind::LineContinuation) =>
                {
                    return Err(Self::ambiguous(word.span));
                }
                Some(part) if !matches!(part.kind, PartKind::Literal | PartKind::Glob) => {
                    at = part.span.end - base;
                    continue;
                }
                None => return Ok(None),
                Some(_) => {}
            }
            match bytes[at] {
                b'[' => depth += 1,
                b']' => {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(Some(at));
                    }
                }
                _ => {}
            }
            at += 1;
        }
    }

    /// An element `[subscript]=value` of an array literal: the shell
    /// evaluates the subscript as arithmetic, like that of an assignment.
    #[inline(never)]
    fn check_element_subscript(&self, word: &Word) -> Parse<()> {
        let Some(close) = (if word
            .span
            .slice(self.input)
            .is_some_and(|t| t.starts_with('['))
        {
            self.subscript_end(word, 0)?
        } else {
            None
        }) else {
            return Ok(());
        };
        let base = word.span.start;
        match clip_parts(&word.parts, Span::new(base + 1, base + close)) {
            Some(parts) if !hides_arithmetic_code(&parts, self.input) => Ok(()),
            _ => Err(Self::ambiguous(word.span)),
        }
    }

    /// Splits `name=`, `name+=` or `name[index]=` off the start of a word:
    /// `(name, index, append, end of the operator)`, offsets in the input.
    /// `Ok(None)` is no assignment. A name that only some shells take (with a
    /// `.` or a non-ASCII character, or all digits) followed by `=`, `+=` or
    /// `[` makes the word ambiguous. The `]` that ends a subscript is searched
    /// in the unquoted text of the word, expansions and quotes being skipped
    /// as units; an escape in the subscript makes the word unreadable,
    /// because its end depends on the shell.
    #[inline(never)]
    fn split_assignment(&self, word: &Word) -> Parse<Option<Prefix>> {
        let Some(text) = word.span.slice(self.input) else {
            return Ok(None);
        };
        let name_len = text.bytes().take_while(|&b| is_name_byte(b)).count();
        if name_len == 0 {
            return Ok(None);
        }
        let base = word.span.start;
        let bytes = text.as_bytes();
        // DIALECT: zsh assigns to `1=x` (a positional parameter), zsh and
        // ksh93 to `é=x`; bash runs such a word as a command.
        let name = &bytes[..name_len];
        if has_foreign_name_byte(name) || name.iter().all(u8::is_ascii_digit) {
            let rest = &text[name_len..];
            if rest.starts_with(['=', '[']) || rest.starts_with("+=") {
                return Err(Self::ambiguous(word.span));
            }
            return Ok(None);
        }
        if bytes[0].is_ascii_digit() {
            return Ok(None);
        }
        let mut at = name_len;
        let mut index = None;
        if bytes.get(at) == Some(&b'[') {
            let Some(close) = self.subscript_end(word, at)? else {
                return Ok(None);
            };
            index = Some(Span::new(base + at + 1, base + close));
            at = close + 1;
        }
        let append = bytes.get(at) == Some(&b'+');
        let equals = at + usize::from(append);
        if bytes.get(equals) != Some(&b'=') {
            return Ok(None);
        }
        // The `=` must be unquoted text of the word.
        let equals_at = base + equals;
        let Some(part) = word
            .parts
            .iter()
            .find(|p| p.span.start <= equals_at && equals_at < p.span.end)
        else {
            return Ok(None);
        };
        if part.kind != PartKind::Literal {
            return Ok(None);
        }
        let index = match index {
            Some(span) => match clip_parts(&word.parts, span) {
                // The shell evaluates the subscript of an indexed array as
                // arithmetic.
                Some(parts) if hides_arithmetic_code(&parts, self.input) => {
                    return Err(Self::ambiguous(word.span));
                }
                Some(parts) => Some(parts),
                None => return Ok(None),
            },
            None => None,
        };
        let value = Span::new(equals_at + 1, word.span.end);
        let Some(value_parts) = clip_parts(&word.parts, value) else {
            return Ok(None);
        };
        Ok(Some(Prefix {
            name: Span::new(base, base + name_len),
            index,
            append,
            value_parts,
            value,
        }))
    }

    /// The assignment `word` starts; an array value is read from the tokens
    /// that follow.
    #[inline(never)]
    fn assignment(&mut self, word: Word, prefix: Prefix) -> Parse<Assignment> {
        let start = word.span.start;
        let array = prefix.value.is_empty()
            && self.look(true) == Class::Op(Operator::LParen)
            && self.next_span().start == word.span.end;
        let value = if array {
            self.array_value()?
        } else {
            AssignValue::Word(Word {
                span: prefix.value,
                parts: prefix.value_parts,
            })
        };
        let end = match &value {
            AssignValue::Word(word) => word.span.end,
            AssignValue::Array { span, .. } => span.end,
        };
        Ok(Assignment {
            span: Span::new(start, end),
            name: prefix.name,
            index: prefix.index,
            append: prefix.append,
            value,
        })
    }

    /// `( element… )`, the next token being the `(`.
    #[inline(never)]
    fn array_value(&mut self) -> Parse<AssignValue> {
        let open = self.bump().token.span;
        let mut elements = Vec::new();
        loop {
            match self.look(false) {
                Class::Newline => {
                    self.bump();
                }
                Class::Word(_) | Class::Op(Operator::LBrace | Operator::RBrace) => {
                    let element = self.bump_word();
                    self.check_element_subscript(&element)?;
                    elements.push(element);
                }
                Class::Op(Operator::RParen) => {
                    let close = self.bump().token.span;
                    return Ok(AssignValue::Array {
                        span: Span::new(open.start, close.end),
                        elements,
                    });
                }
                _ => return Err(self.fail()),
            }
        }
    }

    // ---- functions and coprocesses ----------------------------------------

    /// `function name [()] body`; the next token is `function`.
    #[inline(never)]
    fn function_keyword(&mut self) -> Parse<Command> {
        let start = self.bump().token.span.start;
        // In command position, so that a `(` glued to the name is read.
        if !matches!(self.look(true), Class::Word(_)) {
            return Err(self.fail());
        }
        let name = self.bump_word();
        if self.look(true) == Class::Op(Operator::LParen) {
            return self.function_definition(name, start, true);
        }
        self.function_body(name, start, true)
    }

    /// The `()` after the name, which is the next token, then the body.
    #[inline(never)]
    fn function_definition(&mut self, name: Word, start: usize, keyword: bool) -> Parse<Command> {
        self.bump();
        if self.look(false) != Class::Op(Operator::RParen) {
            return Err(self.fail());
        }
        self.bump();
        self.function_body(name, start, keyword)
    }

    #[inline(never)]
    fn function_body(&mut self, name: Word, start: usize, keyword: bool) -> Parse<Command> {
        if name.plain_text(self.input).is_none() {
            return Err(self.fail());
        }
        self.skip_newlines(true);
        let body = Box::new(self.compound_without_redirects()?);
        let redirects = self.trailing_redirects()?;
        Ok(Command::FunctionDef(FunctionDef {
            span: Span::new(start, self.last_end),
            name,
            keyword,
            body,
            redirects,
        }))
    }

    /// `coproc [name] command`; the next token is `coproc`. The word after it
    /// is the name only when a compound command follows it.
    #[inline(never)]
    fn coproc(&mut self) -> Parse<Command> {
        let start = self.bump().token.span.start;
        let mut name = None;
        let first = self.look(true);
        if matches!(first, Class::Word(_)) && !self.starts_compound(first) {
            let second = self.look_second(true);
            if self.next_word_text().is_some_and(is_name) && self.starts_compound(second) {
                name = Some(self.bump_word());
            }
        }
        let command = self.nest(|this| this.command())?;
        Ok(Command::Coproc(Coproc {
            span: Span::new(start, self.last_end),
            name,
            command: Box::new(command),
        }))
    }

    fn next_word_text(&self) -> Option<&str> {
        match &self.buf.front()?.token.kind {
            TokenKind::Word(word) => word.span.slice(self.input),
            _ => None,
        }
    }

    pub(super) fn starts_compound(&self, class: Class<'_>) -> bool {
        match class {
            Class::Word(Some(word)) => COMPOUND_WORDS.contains(&word),
            Class::Op(Operator::LBrace | Operator::LParen) => true,
            _ => false,
        }
    }
}

/// `name`, `name+`, `name[index]` before the `=` of an assignment.
struct Prefix {
    name: Span,
    index: Option<Vec<WordPart>>,
    append: bool,
    /// The text after the `=` and its parts.
    value: Span,
    value_parts: Vec<WordPart>,
}

/// A name of a variable, a function or a loop: letters, digits and `_`, not
/// starting with a digit.
pub(super) fn is_name(text: &str) -> bool {
    !text.is_empty()
        && !text.as_bytes()[0].is_ascii_digit()
        && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// The parts of a word inside `range`; a literal across a border is cut. A
/// part of another kind across it makes the word no assignment.
fn clip_parts(parts: &[WordPart], range: Span) -> Option<Vec<WordPart>> {
    let mut clipped = Vec::new();
    for part in parts {
        if part.span.end <= range.start || part.span.start >= range.end {
            continue;
        }
        if part.span.start >= range.start && part.span.end <= range.end {
            clipped.push(part.clone());
        } else if part.kind == PartKind::Literal {
            clipped.push(WordPart {
                kind: PartKind::Literal,
                span: Span::new(
                    part.span.start.max(range.start),
                    part.span.end.min(range.end),
                ),
            });
        } else {
            return None;
        }
    }
    Some(clipped)
}
