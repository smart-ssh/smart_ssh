//! The commands a segment runs behind shell syntax that precedes the command
//! word: reserved words (`! if then elif else while until do coproc time
//! case … in`), group and function openers (`(`, `{`, `name()`,
//! `function name`), case patterns and redirections. The engine evaluates
//! each of them as a command of its own, so a `Deny` rule, the hard
//! blacklist and the risk rating see it. They only ever add stricter
//! results: the segment itself keeps its own verdict (Spec 0002, 4.9).
//!
//! The module also builds the whole-command bash reading of `&>target`
//! (`add_ampersand_reading`), which POSIX segmentation cuts apart.

use super::engine::{
    as_kind, combine, FilterEngine, FILTER_NO_RULE_MATCHED, FILTER_SUBSTITUTION_TOO_DEEP,
};
use super::prefix_words::{normalize_blanks, prefix_words, PrefixWord};
use super::types::{Decision, EvaluationTrace, Rule, TraceKind};

/// The longest command (in bytes) whose commands behind shell syntax are read
/// (this module, the `&>` reading). The work of the readings grows faster
/// than the length of the text, so a longer command is not read this way: it
/// goes through the checks for text over the length limit instead (Spec 0002,
/// 4.7), which always ask for confirmation. 4 KB keeps the worst command
/// measured in review well under a second.
pub(crate) const ANALYSIS_MAX_BYTES: usize = 2048;

/// Whether `command` is short enough for the readings of this module.
pub(crate) fn within_analysis_limit(command: &str) -> bool {
    command.len() <= ANALYSIS_MAX_BYTES
}

/// Bounds the number of stripping steps for the bash reading of a segment and
/// for each piece of its POSIX `&>` reading. A reading that runs out of steps
/// is reported as [`InnerCommands::overflow`].
const MAX_STEPS: usize = 64;

/// Bounds the number of commands one segment yields; more are reported as
/// [`InnerCommands::overflow`].
const MAX_FORMS: usize = 8;

const SYNTAX_OVERFLOW_REASON: &str = "Das Kommando enthält mehr Shell-Syntax oder Kommandos, \
     als die Prüfung sicher auswertet";

/// The commands inside a segment (see the module doc).
#[derive(Debug, Default)]
pub(super) struct InnerCommands {
    pub(super) forms: Vec<InnerCommand>,
    /// More syntax (`MAX_STEPS`) or more commands (`MAX_FORMS`) than the
    /// bounds allow: part of the segment was not read, so a command hidden in
    /// it was not checked. The caller must not treat the segment as checked
    /// (the engine denies it, the risk rating is `Red`).
    pub(super) overflow: bool,
}

#[derive(Debug)]
pub(super) struct InnerCommand {
    /// The command, as text that differs from the segment.
    pub(super) text: String,
    /// Whether it is the segment's own command with syntax taken out (so a
    /// missing rule for it says nothing), as opposed to a command the
    /// segment may also start (the POSIX reading of `&>`).
    pub(super) same_command: bool,
}

impl<S: super::engine::PolicyStore> FilterEngine<S> {
    /// Adds the traces of the commands inside `segment` (see
    /// [`inner_commands`]) to `code_traces`, evaluated as commands of their
    /// own one level deeper. Syntax or commands beyond the bounds add a `Deny`
    /// trace, since the unread part could hide a command a `Deny` rule or the
    /// hard blacklist would stop. Only what makes the segment stricter
    /// counts: with a redirection taken out of `ls 2>/dev/null` no `Allow ls *`
    /// rule matches the command any more, which says nothing about the
    /// segment. So a "no rule matched" for the segment's own command is
    /// dropped; any other `Confirm` and every `Deny` stays. The segment's own
    /// `substitutions` are evaluated by the caller, so the commands read out
    /// of it do not descend into them again.
    pub(super) fn add_compound_traces(
        &self,
        segment: &str,
        substitutions: &[String],
        rules: &[Rule],
        depth: usize,
        code_traces: &mut Vec<EvaluationTrace>,
    ) {
        let inner = inner_commands(segment);
        code_traces.extend(inner.forms.iter().map(|form| {
            let mut trace = as_kind(
                self.evaluate_parsed_skipping(&form.text, rules, depth + 1, substitutions),
                TraceKind::EmbeddedCode,
            );
            if form.same_command
                && matches!(&trace.decision,
                        Decision::Confirm { code, .. } if code == FILTER_NO_RULE_MATCHED)
            {
                trace.decision = Decision::AutoExec;
            }
            trace
        }));
        if inner.overflow {
            code_traces.push(EvaluationTrace {
                decision: Decision::Deny {
                    reason: SYNTAX_OVERFLOW_REASON.to_string(),
                    code: FILTER_SUBSTITUTION_TOO_DEEP.to_string(),
                },
                matched_rule: None,
                matched_rule_origin: None,
                matched_hard_blacklist_entry: None,
                sub_command_traces: Vec::new(),
                kind: TraceKind::EmbeddedCode,
                segment_index: None,
                checks: Vec::new(),
            });
        }
    }
}

impl<S: super::engine::PolicyStore> FilterEngine<S> {
    /// Where bash reads `&>target` (and `&>>target`) as one redirection but
    /// POSIX shells read `&` and `>target`, the segmenter ends the segment at
    /// the `&` (unless the target is `/dev/null`), so the command after the
    /// redirection is no longer seen with the words before it. Adds the trace
    /// of `command` with every such redirection taken out (the bash reading,
    /// wherever the operator stands and whatever its target is) to `trace`, so
    /// a `Deny` rule or the hard blacklist bites on it. Only what makes the
    /// command stricter counts, as in [`Self::add_compound_traces`].
    pub(super) fn add_ampersand_reading(
        &self,
        command: &str,
        rules: &[Rule],
        depth: usize,
        read: &[String],
        trace: &mut EvaluationTrace,
    ) {
        let Some(reading) = without_ampersand_redirects(command) else {
            return;
        };
        let skip = reading_skip(command, read);
        let mut extra = as_kind(
            self.evaluate_parsed_skipping(&reading, rules, depth + 1, &skip),
            TraceKind::EmbeddedCode,
        );
        if matches!(&extra.decision,
                Decision::Confirm { code, .. } if code == FILTER_NO_RULE_MATCHED)
        {
            extra.decision = Decision::AutoExec;
        }
        trace.decision = combine(trace.decision.clone(), extra.decision.clone());
        trace.sub_command_traces.push(extra);
    }
}

/// The substitutions the `&>` reading of `command` does not descend into: the
/// ones in `read`, and the ones of `command` itself where its split returned
/// segments, which evaluated them. Text the split did not read (ambiguous) is
/// checked by its fragments and codes only, so the reading has to descend
/// into its substitutions.
fn reading_skip(command: &str, read: &[String]) -> Vec<String> {
    let mut skip = read.to_vec();
    if matches!(
        super::parser::split_command(command),
        super::parser::ParseResult::Segments(_)
    ) {
        skip.extend(super::parser::strip_substitutions(command).1);
    }
    skip
}

/// The command list of the subshell (`( ... )`) or group (`{ ...`, the
/// closing `}` is a segment of its own) that `literal` starts with: up to
/// the last closing bracket, or to the end without one. `None` for any
/// other segment or an empty list.
pub(super) fn group_body(literal: &str) -> Option<&str> {
    let literal = literal.trim();
    let body = if let Some(rest) = literal.strip_prefix('(') {
        &rest[..rest.rfind(')').unwrap_or(rest.len())]
    } else {
        let rest = literal
            .strip_prefix('{')
            .filter(|rest| rest.starts_with(char::is_whitespace))?;
        &rest[..rest.rfind('}').unwrap_or(rest.len())]
    };
    Some(body).filter(|body| !body.trim().is_empty())
}

/// `command` with every unquoted `&>target` and `&>>target` taken out, if it
/// has one (the bash reading, see [`FilterEngine::add_ampersand_reading`]).
/// An operator that is part of `&&>`, `|&>` or `>&>` is not one, and one
/// without a target word is left as it is.
pub(super) fn without_ampersand_redirects(command: &str) -> Option<String> {
    let chars: Vec<char> = command.chars().collect();
    let mut out = String::with_capacity(command.len());
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut found = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if escaped {
            escaped = false;
        } else {
            match (quote, c) {
                (Some(q), c) if c == q => quote = None,
                (Some('\''), _) => {}
                (_, '\\') => escaped = true,
                (Some(_), _) => {}
                (None, '\'' | '"') => quote = Some(c),
                (None, '&')
                    if chars.get(i + 1) == Some(&'>')
                        && !matches!(i.checked_sub(1).map(|p| chars[p]), Some('&' | '|' | '>')) =>
                {
                    let mut end = i + 2;
                    if chars.get(end) == Some(&'>') {
                        end += 1;
                    }
                    while chars.get(end).is_some_and(|c| matches!(c, ' ' | '\t')) {
                        end += 1;
                    }
                    if let Some(after) = skip_word(&chars, end) {
                        out.push(' ');
                        found = true;
                        i = after;
                        continue;
                    }
                }
                _ => {}
            }
        }
        out.push(c);
        i += 1;
    }
    found.then_some(out)
}

/// The index after the shell word that starts at `chars[start]` (up to an
/// unquoted blank or control operator), or `None` for an empty word.
fn skip_word(chars: &[char], start: usize) -> Option<usize> {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut i = start;
    while let Some(&c) = chars.get(i) {
        if escaped {
            escaped = false;
        } else {
            match (quote, c) {
                (Some(q), c) if c == q => quote = None,
                (Some('\''), _) => {}
                (_, '\\') => escaped = true,
                (Some(_), _) => {}
                (None, '\'' | '"') => quote = Some(c),
                (None, c)
                    if c.is_whitespace()
                        || matches!(c, ';' | '|' | '&' | '(' | ')' | '<' | '>') =>
                {
                    break;
                }
                _ => {}
            }
        }
        i += 1;
    }
    (i > start).then_some(i)
}

/// Whether one of `segments` (as [`super::segment_command`] returns them,
/// which includes the commands inside each) has more syntax or commands than
/// [`inner_commands`] reads. Each segment is checked on its own, so the
/// nested levels count as well.
pub(crate) fn exceeds_syntax_bounds(segments: &[String]) -> bool {
    segments
        .iter()
        .any(|segment| inner_commands(segment).overflow)
}

/// The commands inside `segment` (see the module doc). Where bash and POSIX
/// shells read `&>` and `&>>` differently (one redirection operator, or `&`
/// followed by `>`), the text is also read the POSIX way, as two commands.
pub(super) fn inner_commands(segment: &str) -> InnerCommands {
    let original = normalize_blanks(segment);
    let spaced = space_redirection_operators(segment);
    let mut result = InnerCommands::default();
    // The bash reading (and the only one without `&>`): the whole segment,
    // with its redirections taken out wherever they stand.
    let mut steps = MAX_STEPS;
    strip(&spaced, &original, &mut steps, true, &mut result);
    let pieces = split_at_ampersand_redirects(&spaced);
    if pieces.len() > 1 {
        // The POSIX reading: the first piece is the segment's own command;
        // the later ones start with `>` and can be followed by a command of
        // their own.
        for (index, piece) in pieces.iter().enumerate() {
            let same_command = index == 0;
            // A piece that starts with `>` is a redirection; `strip` reads it.
            if !piece.starts_with('>') {
                add(
                    &mut result,
                    &original,
                    normalize_blanks(piece),
                    same_command,
                );
            }
            let mut steps = MAX_STEPS;
            strip(piece, &original, &mut steps, same_command, &mut result);
        }
    }
    result
}

/// `text` with a blank in front of every unquoted redirection operator that
/// is attached to the word before it (`rm>f -rf` reads `rm >f -rf`), so the
/// operator is a word of its own. A file descriptor (`2>f`), `{fd}>f`, a
/// process substitution (`<(x)`) and anything inside a substitution stay as
/// they are.
fn space_redirection_operators(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut backtick = false;
    // The closers of the substitutions we are inside, and whether the
    // innermost level is a `${…}` parameter expansion.
    let mut closers: Vec<(char, bool)> = Vec::new();
    let mut word_start = 0;
    let mut previous: Option<char> = None;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let mut attached = false;
        if escaped {
            escaped = false;
        } else {
            match (quote, c) {
                (Some(q), c) if c == q => quote = None,
                (Some('\''), _) => {}
                (_, '\\') => escaped = true,
                (Some(_), _) => {}
                (None, '\'' | '"') => quote = Some(c),
                (None, '`') => backtick = !backtick,
                _ => {}
            }
            if quote.is_none() && !backtick {
                let in_parameter = closers.last().is_some_and(|(_, parameter)| *parameter);
                match c {
                    // Inside `${…}` a bare `(` or `{` is text; only `$(`,
                    // `<(`, `>(` and `${` open a level there.
                    '(' if in_parameter && !matches!(previous, Some('$' | '<' | '>')) => {}
                    '(' if !closers.is_empty() || matches!(previous, Some('$' | '<' | '>')) => {
                        closers.push((')', false));
                    }
                    '{' if matches!(previous, Some('$')) => closers.push(('}', true)),
                    '{' if in_parameter => {}
                    '{' if !closers.is_empty() => closers.push(('}', false)),
                    ')' | '}' if closers.last().map(|(closer, _)| closer) == Some(&c) => {
                        closers.pop();
                    }
                    '<' | '>' if closers.is_empty() && chars.peek() != Some(&'(') => {
                        let word = &out[word_start..];
                        attached = !word.is_empty()
                            && !matches!(previous, Some('<' | '>' | '&' | '|'))
                            && !word.chars().all(|w| w.is_ascii_digit())
                            && !(word.starts_with('{')
                                && word.ends_with('}')
                                && is_name(&word[1..word.len() - 1]));
                    }
                    _ => {}
                }
            }
        }
        if attached {
            out.push(' ');
            word_start = out.len();
        }
        if c.is_whitespace() {
            word_start = out.len() + c.len_utf8();
        }
        out.push(c);
        previous = Some(c);
    }
    out
}

fn add(result: &mut InnerCommands, original: &str, text: String, same_command: bool) {
    if text.is_empty() || text == original || result.forms.iter().any(|form| form.text == text) {
        return;
    }
    if result.forms.len() < MAX_FORMS {
        result.forms.push(InnerCommand { text, same_command });
    } else {
        result.overflow = true;
    }
}

/// Splits `text` at every unquoted `&>` into the text before it and the
/// text from its `>` on (the POSIX reading of `cmd &>file other`).
fn split_at_ampersand_redirects(text: &str) -> Vec<&str> {
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if escaped {
            escaped = false;
            continue;
        }
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('\''), _) => {}
            (_, '\\') => escaped = true,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '&') if chars.peek().is_some_and(|(_, next)| *next == '>') => {
                pieces.push(&text[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    pieces.push(&text[start..]);
    pieces
}

fn raw<'a>(text: &'a str, word: &PrefixWord) -> &'a str {
    &text[word.start..word.end]
}

/// Strips the leading syntax of `text` step by step and adds the command
/// that is left. Where a word can be read two ways (`(a)` as a group or as
/// a case pattern), both readings are followed. A loop, not recursion: a
/// long run of openers must not use the stack.
fn strip(
    text: &str,
    original: &str,
    steps: &mut usize,
    same_command: bool,
    result: &mut InnerCommands,
) {
    let mut pending = vec![text];
    while let Some(mut text) = pending.pop() {
        loop {
            if *steps == 0 {
                result.overflow = true;
                return;
            }
            *steps -= 1;
            match strip_one(text, &mut pending) {
                Step::Next(rest) => text = rest,
                Step::Command(words) => {
                    add(result, original, command_text(text, &words), same_command);
                    break;
                }
                Step::Stop => break,
            }
        }
    }
}

enum Step<'a> {
    /// The text after one piece of leading syntax.
    Next(&'a str),
    /// No leading syntax is left; these are the words of the command.
    Command(Vec<PrefixWord>),
    /// Nothing to evaluate (empty, or syntax that is not modelled).
    Stop,
}

/// Removes one piece of leading syntax from `text`; a second reading of the
/// same word is pushed on `pending`.
fn strip_one<'a>(text: &'a str, pending: &mut Vec<&'a str>) -> Step<'a> {
    let words = prefix_words(text);
    let Some(first) = words.first() else {
        return Step::Stop;
    };
    let word = raw(text, first);
    // From word `n` on, as text (empty past the last word).
    let from = |n: usize| words.get(n).map_or("", |w| &text[w.start..]);
    let word_at = |n: usize| words.get(n).map(|w| raw(text, w));

    let pattern_word = word.strip_prefix('(').unwrap_or(word);
    if let Some(close) = closing_parenthesis(pattern_word) {
        // `x)` and `(a|b)` end a case pattern. Only a word that starts with
        // `(` can also be a whole group (`(ls)`); every other word with a
        // closing `)` is a pattern, so a run of patterns is read one way.
        let offset = first.start + (word.len() - pattern_word.len()) + close + 1;
        if word.starts_with('(') {
            pending.push(&text[offset..]);
        } else {
            return Step::Next(&text[offset..]);
        }
    }

    match word {
        "!" | "then" | "else" | "elif" | "if" | "while" | "until" | "do" | "{" | ";;" => {
            return Step::Next(from(1));
        }
        "time" => {
            let skipped = if matches!(word_at(1), Some("-p" | "--")) {
                2
            } else {
                1
            };
            if word_at(skipped).is_some_and(|w| w.starts_with('-')) {
                return Step::Stop;
            }
            return Step::Next(from(skipped));
        }
        "coproc" => {
            // `coproc NAME { … }` names the coprocess; `coproc cmd` does not.
            let named = word_at(2).is_some_and(|w| {
                w.starts_with(['{', '(']) || matches!(w, "if" | "while" | "until" | "case")
            });
            return Step::Next(from(if named { 2 } else { 1 }));
        }
        "case" => {
            return if word_at(2) == Some("in") {
                Step::Next(from(3))
            } else {
                Step::Stop
            };
        }
        "function" => {
            let skipped = match (word_at(2), word_at(3)) {
                (Some("()"), _) => 3,
                (Some("("), Some(")")) => 4,
                _ => 2,
            };
            return Step::Next(from(skipped));
        }
        _ => {}
    }
    if word.starts_with('(') {
        return Step::Next(&text[first.start + 1..]);
    }
    if let Some(len) = function_head_len(word) {
        return Step::Next(&text[first.start + len..]);
    }
    if is_name(word) {
        // `name ()` and `name ( )`.
        match (word_at(1), word_at(2)) {
            (Some("()"), _) => return Step::Next(from(2)),
            (Some("("), Some(")")) => return Step::Next(from(3)),
            _ => {}
        }
    }
    if let Some(needs_target) = redirection(word) {
        return Step::Next(from(1 + usize::from(needs_target)));
    }
    Step::Command(words)
}

/// The command in `text`: its words without redirections and without
/// trailing closers of the constructs around it (`)`, `}`, `fi`, `done`,
/// `esac`, `;;`).
fn command_text(text: &str, words: &[PrefixWord]) -> String {
    let mut kept: Vec<&str> = Vec::new();
    let mut i = 0;
    while let Some(word) = words.get(i) {
        let word = raw(text, word);
        i += 1;
        match redirection(word) {
            Some(needs_target) => i += usize::from(needs_target),
            None => kept.push(word),
        }
    }
    while kept
        .last()
        .is_some_and(|w| matches!(*w, ")" | "}" | "fi" | "done" | "esac" | ";;"))
    {
        kept.pop();
    }
    if let Some(last) = kept.last_mut() {
        if let Some(close) = closing_parenthesis(last) {
            if last[close..].chars().all(|c| c == ')') {
                *last = &last[..close];
            }
        }
    }
    kept.retain(|w| !w.is_empty());
    kept.join(" ")
}

/// Byte offset of the first `)` in `word` that no `(` in it opens, outside
/// quotes (`x)`, `a|b)`, the `)` closing a group, but not `$(x)`).
fn closing_parenthesis(word: &str) -> Option<usize> {
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (i, c) in word.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('\''), _) => {}
            (_, '\\') => escaped = true,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '(') => depth += 1,
            (None, ')') if depth == 0 => return Some(i),
            (None, ')') => depth -= 1,
            _ => {}
        }
    }
    None
}

fn is_name(word: &str) -> bool {
    word.chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '-' | '+'))
}

/// The length of `name()` at the start of `word` (`f(){`), if it is one.
fn function_head_len(word: &str) -> Option<usize> {
    let name = word.split_once("()")?.0;
    is_name(name).then(|| name.len() + 2)
}

/// Whether `word` is a redirection (`>f`, `2>>f`, `<f`, `n<>f`, `>&2`,
/// `2>&1`, `&>f`, `&>>f`, `<<<w`, `<<EOF`, `{fd}>f`, `>|f`): `Some(true)` if
/// its target is the next word, `Some(false)` if the word has it. A process
/// substitution (`<(x)`) is an argument, not a redirection.
fn redirection(word: &str) -> Option<bool> {
    let mut rest = word;
    let mut ampersand = false;
    if let Some(after) = rest.strip_prefix('&') {
        ampersand = true;
        rest = after;
    } else if let Some(after) = rest.strip_prefix('{') {
        let (name, after) = after.split_once('}')?;
        if !is_name(name) {
            return None;
        }
        rest = after;
    } else {
        rest = rest.trim_start_matches(|c: char| c.is_ascii_digit());
    }
    let op = ["<<<", "<<-", "<<", "<>", "<&", ">>", ">&", ">|", ">", "<"]
        .into_iter()
        .find(|op| rest.starts_with(op))?;
    if ampersand && !op.starts_with('>') {
        return None;
    }
    let target = &rest[op.len()..];
    if target.starts_with('(') {
        return None;
    }
    Some(target.is_empty())
}

#[cfg(test)]
mod tests {
    use super::reading_skip;

    #[test]
    fn test_reading_skip_holds_the_substitutions_of_split_text_only() {
        let read = vec!["id".to_string()];
        let split = reading_skip("echo $(ls) &>/tmp/o", &read);
        assert_eq!(split, ["id", "ls"]);
        // A control character makes the text ambiguous: not split, so its
        // substitutions were not evaluated by the split.
        let ambiguous = reading_skip("echo $(ls) &>/tmp/o \u{1}", &read);
        assert_eq!(ambiguous, ["id"]);
    }
}
