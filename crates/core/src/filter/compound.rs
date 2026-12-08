//! The commands a segment runs behind shell syntax that precedes the command
//! word: reserved words (`! if then elif else while until do coproc time
//! case … in`), group and function openers (`(`, `{`, `name()`,
//! `function name`), case patterns and redirections. The engine evaluates
//! each of them as a command of its own, so a `Deny` rule, the hard
//! blacklist and the risk rating see it. They only ever add stricter
//! results: the segment itself keeps its own verdict (Spec 0002, 4.9).

use super::engine::{as_kind, FilterEngine, FILTER_HARD_BLACKLIST};
use super::prefix_words::{normalize_blanks, prefix_words, PrefixWord};
use super::types::{Decision, EvaluationTrace, Rule, TraceKind};

/// Bounds the number of stripping steps for one segment. Each form is
/// evaluated again, so a longer run of syntax is stripped over several
/// levels, up to the depth limit (where the engine denies).
const MAX_STEPS: usize = 64;

/// Bounds the number of commands one segment yields.
const MAX_FORMS: usize = 8;

impl<S: super::engine::PolicyStore> FilterEngine<S> {
    /// The traces of the commands inside `segment` (see [`inner_commands`]),
    /// evaluated as commands of their own one level deeper. Only what makes
    /// the segment stricter counts: with a redirection taken out of
    /// `ls 2>/dev/null` no `Allow ls *` rule matches the command any more,
    /// which says nothing about the segment.
    pub(super) fn compound_command_traces(
        &self,
        segment: &str,
        rules: &[Rule],
        depth: usize,
    ) -> Vec<EvaluationTrace> {
        inner_commands(segment)
            .iter()
            .map(|form| {
                let mut trace = as_kind(
                    self.evaluate_parsed_explained(form, rules, depth + 1),
                    TraceKind::EmbeddedCode,
                );
                trace.decision = match trace.decision {
                    Decision::Confirm { ref code, .. } if !code.contains(FILTER_HARD_BLACKLIST) => {
                        Decision::AutoExec
                    }
                    Decision::Confirm { .. } | Decision::Deny { .. } => trace.decision,
                    Decision::AutoExec => Decision::AutoExec,
                };
                trace
            })
            .collect()
    }
}

/// The commands inside `segment` (see the module doc), each as text that
/// differs from `segment`. Where bash and POSIX shells read `&>` and `&>>`
/// differently (one redirection operator, or `&` followed by `>`), the
/// text is also read the POSIX way, as two commands.
pub(super) fn inner_commands(segment: &str) -> Vec<String> {
    let original = normalize_blanks(segment);
    let mut forms = Vec::new();
    let pieces = split_at_ampersand_redirects(segment);
    for piece in &pieces {
        // A piece that starts with `>` is a redirection; `strip` reads it.
        if pieces.len() > 1 && !piece.starts_with('>') {
            add(&mut forms, &original, normalize_blanks(piece));
        }
        let mut steps = MAX_STEPS;
        strip(piece, &original, &mut steps, &mut forms);
    }
    forms
}

fn add(forms: &mut Vec<String>, original: &str, form: String) {
    if forms.len() < MAX_FORMS && !form.is_empty() && form != original && !forms.contains(&form) {
        forms.push(form);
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
fn strip(text: &str, original: &str, steps: &mut usize, forms: &mut Vec<String>) {
    let mut pending = vec![text];
    while let Some(mut text) = pending.pop() {
        while *steps > 0 {
            *steps -= 1;
            match strip_one(text, &mut pending) {
                Step::Next(rest) => text = rest,
                Step::Command(words) => {
                    add(forms, original, command_text(text, &words));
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
            let skipped = if word_at(2) == Some("()") { 3 } else { 2 };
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
    if is_name(word) && word_at(1) == Some("()") {
        return Step::Next(from(2));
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
