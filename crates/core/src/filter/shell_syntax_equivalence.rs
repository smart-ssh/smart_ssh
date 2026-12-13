//! The `shell-syntax` tokenizer finds the same segments and word boundaries
//! at the top level as the current `shell_lexer` (issue #1986).
//!
//! The inputs are the string literals of the filter test sources, kept in
//! `crates/shell-syntax/tests/data/filter-test-inputs.jsonl` (JSON strings,
//! one per line; input data only, no expected verdicts).

use shell_syntax::token::{Operator, TokenKind};
use shell_syntax::{DialectSet, Lexer};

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

/// The new tokenizer's top-level segments, squashed: split at the operators
/// that separate commands and at newlines, without comments and here-document
/// bodies.
fn new_segments(input: &str) -> (Vec<String>, bool) {
    let tokens = Lexer::tokenize(input, DialectSet::BASH).tokens;
    let mut segments = vec![String::new()];
    let mut heredoc = false;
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
            TokenKind::Comment => {}
            TokenKind::HereDocBody(_) => heredoc = true,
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
    (segments, heredoc)
}

/// Why `old` and `new` may differ for `input`: every difference between the
/// two readings is listed here with its reason, and each reason must occur.
const REASONS: &[&str] = &[
    "here-document bodies are read as bodies, not as commands",
    "a comment inside a substitution stays in the text of its word",
    "the old canonical form writes `\\'` in `$'…'` as `\\x27`",
    "the old segment scanner splits at the `&` of `>&…` and `&>…` and at the `|` of `>|` (the filter strips those redirections before segmenting); the tokenizer reads each as one operator",
];

fn known_difference(input: &str, heredoc: bool) -> Option<&'static str> {
    if heredoc {
        return Some(REASONS[0]);
    }
    if input.contains('#') {
        return Some(REASONS[1]);
    }
    if input.contains("$'") && input.contains("\\'") {
        return Some(REASONS[2]);
    }
    if input.contains(">&") || input.contains("&>") || input.contains(">|") {
        return Some(REASONS[3]);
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
        let (new, heredoc) = new_segments(&input);
        if old == new {
            continue;
        }
        match known_difference(&input, heredoc) {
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
