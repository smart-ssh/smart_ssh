//! The `shell-syntax` tokenizer finds the same segments and the same word
//! boundaries at the top level as the current `shell_lexer` (issue #1986):
//! the segment texts, and the byte ranges of the blank-separated words.
//!
//! The inputs are the string literals of the filter test sources, kept in
//! `crates/shell-syntax/tests/data/filter-test-inputs.jsonl` (JSON strings,
//! one per line; input data only, no expected verdicts).

use shell_syntax::token::{Operator, PartKind, RedirectOp, Token, TokenKind, WordPart};
use shell_syntax::{DialectSet, Lexer};

use super::prefix_words::prefix_words;
use super::shell_lexer::{lex, scan_top_level_segments, CommentMode};

const INPUTS: &str = include_str!("../../../shell-syntax/tests/data/filter-test-inputs.jsonl");

fn inputs() -> Vec<String> {
    INPUTS
        .lines()
        .map(|line| serde_json::from_str(line).expect("a JSON string per line"))
        .collect()
}

/// Text without what the old lexer's canonical form rewrites: quotes,
/// backslashes, blanks and newlines (a carriage return stays: it is part of
/// its word).
fn squash(text: &str) -> String {
    text.chars()
        .filter(|c| !matches!(c, '\'' | '"' | '\\' | ' ' | '\t' | '\n'))
        .collect()
}

/// The old lexer's top-level segments, squashed.
fn old_segments(cmd: &str) -> Option<Vec<String>> {
    let lexed = lex(cmd, CommentMode::Strip)?;
    Some(
        scan_top_level_segments(&lexed, &lexed.top_level)
            .iter()
            .map(|segment| squash(segment))
            .collect(),
    )
}

/// What the new tokens show that explains a difference between the readings.
#[derive(Default)]
struct Features {
    heredoc: bool,
    comment: bool,
    ansi_c_escaped_quote: bool,
    fd_operator: bool,
    error: bool,
    /// A `<(…)`, `>(…)` or `${ …; }` in a word.
    substitution_form: bool,
}

fn scan_parts(parts: &[WordPart], input: &str, f: &mut Features) {
    for part in parts {
        match &part.kind {
            PartKind::AnsiCQuoted => {
                f.ansi_c_escaped_quote |= part
                    .span
                    .slice(input)
                    .is_some_and(|text| text.contains("\\'"));
            }
            PartKind::DoubleQuoted(inner) | PartKind::LocaleQuoted(inner) => {
                scan_parts(inner, input, f);
            }
            PartKind::ProcessSubstitution { tokens, .. }
            | PartKind::FunctionSubstitution { tokens, .. } => {
                f.substitution_form = true;
                scan_tokens(tokens, input, f);
            }
            PartKind::CommandSubstitution(tokens) | PartKind::Backticks { tokens, .. } => {
                scan_tokens(tokens, input, f);
            }
            _ => {}
        }
    }
}

fn scan_tokens(tokens: &[Token], input: &str, f: &mut Features) {
    for token in tokens {
        match &token.kind {
            TokenKind::HereDocBody(_) => f.heredoc = true,
            TokenKind::Comment => f.comment = true,
            TokenKind::Error(_) => f.error = true,
            TokenKind::Word(word) => scan_parts(&word.parts, input, f),
            TokenKind::Redirect(r) => {
                f.fd_operator |= matches!(
                    r.op,
                    RedirectOp::OutErr
                        | RedirectOp::AppendErr
                        | RedirectOp::DupOut
                        | RedirectOp::Clobber
                );
            }
            _ => {}
        }
    }
}

/// The new tokenizer's top-level segments, squashed: split at the operators
/// that separate commands and at newlines, without comments and here-document
/// bodies.
fn new_segments(input: &str) -> (Vec<String>, Features) {
    let tokens = Lexer::tokenize(input, DialectSet::BASH).tokens;
    let mut features = Features::default();
    scan_tokens(&tokens, input, &mut features);
    let mut segments = vec![String::new()];
    for token in &tokens {
        match &token.kind {
            TokenKind::Operator(
                Operator::AndIf
                | Operator::OrIf
                | Operator::Semi
                | Operator::DoubleSemi
                | Operator::SemiAmp
                | Operator::DoubleSemiAmp
                | Operator::Pipe
                | Operator::PipeAmp
                | Operator::Amp,
            )
            | TokenKind::Newline => segments.push(String::new()),
            TokenKind::Comment | TokenKind::HereDocBody(_) => {}
            _ => {
                let text = token.span.slice(input).unwrap_or("");
                segments
                    .last_mut()
                    .expect("one segment")
                    .push_str(&squash(text));
            }
        }
    }
    segments.retain(|segment| !segment.is_empty());
    (segments, features)
}

/// The byte ranges of the blank-separated words of the old reading, up to the
/// first comment or here-document body (which the old reading takes for
/// words).
fn old_word_ranges(cmd: &str, limit: usize) -> Vec<(usize, usize)> {
    prefix_words(cmd)
        .iter()
        .map(|word| (word.start, word.end))
        .take_while(|&(_, end)| end < limit)
        .collect()
}

/// The same for the new tokens: runs of tokens with no blank between them.
fn new_word_ranges(input: &str, limit: usize) -> Vec<(usize, usize)> {
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for token in Lexer::tokenize(input, DialectSet::BASH).tokens {
        if token.span.start >= limit
            || matches!(
                token.kind,
                TokenKind::Newline
                    | TokenKind::Comment
                    | TokenKind::HereDocBody(_)
                    | TokenKind::Error(_)
            )
        {
            continue;
        }
        match ranges.last_mut() {
            Some(last) if last.1 == token.span.start => last.1 = token.span.end,
            _ => ranges.push((token.span.start, token.span.end)),
        }
    }
    ranges.retain(|&(_, end)| end < limit);
    ranges
}

/// Where the old reading stops being comparable: the first comment or
/// here-document body of the new tokens.
fn comparable_limit(input: &str) -> usize {
    Lexer::tokenize(input, DialectSet::BASH)
        .tokens
        .iter()
        .find(|t| {
            matches!(
                t.kind,
                TokenKind::Comment | TokenKind::HereDocBody(_) | TokenKind::Error(_)
            )
        })
        .map_or(input.len() + 1, |t| t.span.start)
}

/// Why `old` and `new` may differ for `input`: every difference between the
/// two readings is listed here with its reason, and each reason must occur.
const REASONS: &[&str] = &[
    "here-document bodies are read as bodies, not as commands",
    "a comment inside a substitution stays in the text of its word",
    "the old canonical form writes `\\'` in `$'…'` as `\\x27`",
    "the tokenizer ends with an Error token (unterminated quote or substitution) where the old lexer accepts the text",
    "the old segment scanner splits at the `&` of `>&…` and `&>…` and at the `|` of `>|` (the filter strips those redirections before segmenting); the tokenizer reads each as one operator",
];

fn known_difference(features: &Features) -> Option<&'static str> {
    if features.heredoc {
        return Some(REASONS[0]);
    }
    if features.comment {
        return Some(REASONS[1]);
    }
    if features.ansi_c_escaped_quote {
        return Some(REASONS[2]);
    }
    if features.error {
        return Some(REASONS[3]);
    }
    if features.fd_operator {
        return Some(REASONS[4]);
    }
    None
}

#[test]
fn top_level_segments_equal_the_current_lexer() {
    let mut unexplained = Vec::new();
    let mut seen = [0usize; REASONS.len()];
    let mut compared = 0usize;
    for input in inputs() {
        // The new tokenizer reports an error where the old lexer returns `None`.
        let Some(old) = old_segments(&input) else {
            continue;
        };
        compared += 1;
        let (new, features) = new_segments(&input);
        if old == new {
            continue;
        }
        match known_difference(&features) {
            Some(reason) => {
                let at = REASONS.iter().position(|r| *r == reason).unwrap_or(0);
                seen[at] += 1;
            }
            None => unexplained.push(format!("{input:?}\n   old {old:?}\n   new {new:?}")),
        }
    }
    assert!(compared > 1000, "only {compared} inputs compared");
    assert!(
        unexplained.is_empty(),
        "{} differences without a reason:\n{}",
        unexplained.len(),
        unexplained
            .iter()
            .take(40)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
    for (reason, count) in REASONS.iter().zip(seen) {
        assert!(count > 0, "stale reason: {reason}");
    }
}

/// Why the word boundaries may differ (each must occur).
const WORD_REASONS: &[&str] = &[
    "the old word splitter does not read `<(…)`, `>(…)` and `${ …; }` as one word; the shell does (blanks and `;` inside them separate nothing)",
    "the old word splitter does not start a comment after an operator or inside a substitution, so it reads a quote in the comment as a quote",
    "the old word splitter returns a line continuation between words as a word of its own; for the shell it is blank space",
];

/// The words the tokenizer finds are the words the old reading finds, byte
/// range for byte range, wherever the old lexer accepts the input and both
/// stop at the same comment or here-document body.
#[test]
fn word_boundaries_equal_the_current_lexer() {
    let mut differing = Vec::new();
    let mut seen = [0usize; WORD_REASONS.len()];
    let mut compared = 0usize;
    for input in inputs() {
        if lex(&input, CommentMode::Strip).is_none() {
            continue;
        }
        let limit = comparable_limit(&input);
        let (old, new) = (
            old_word_ranges(&input, limit),
            new_word_ranges(&input, limit),
        );
        compared += 1;
        if old != new {
            let mut features = Features::default();
            scan_tokens(
                &Lexer::tokenize(&input, DialectSet::BASH).tokens,
                &input,
                &mut features,
            );
            let continuation_word = old.iter().any(|&(a, b)| {
                input
                    .get(a..b)
                    .is_some_and(|w| !w.is_empty() && w.replace("\\\n", "").is_empty())
            });
            if features.substitution_form {
                seen[0] += 1;
                continue;
            }
            if features.comment {
                seen[1] += 1;
                continue;
            }
            if continuation_word {
                seen[2] += 1;
                continue;
            }
            let show = |ranges: &[(usize, usize)]| {
                ranges
                    .iter()
                    .map(|&(a, b)| input.get(a..b).unwrap_or("?").to_string())
                    .collect::<Vec<_>>()
            };
            differing.push(format!(
                "{input:?}\n   old {:?}\n   new {:?}",
                show(&old),
                show(&new)
            ));
        }
    }
    assert!(compared > 1000, "only {compared} inputs compared");
    for (reason, count) in WORD_REASONS.iter().zip(seen) {
        assert!(count > 0, "stale reason: {reason}");
    }
    assert!(
        differing.is_empty(),
        "{} word boundary differences:\n{}",
        differing.len(),
        differing
            .iter()
            .take(40)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}
