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
            PartKind::CommandSubstitution(tokens) | PartKind::Backticks(tokens) => {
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

/// The same for the new tokens: runs of tokens with no blank between them,
/// and the number of `Word` tokens that directly follow another `Word` token
/// (a word the tokenizer split, which no shell does).
fn new_word_ranges(input: &str, limit: usize) -> (Vec<(usize, usize)>, usize) {
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut split_words = 0usize;
    let mut previous_word_end = None;
    for token in Lexer::tokenize(input, DialectSet::BASH).tokens {
        let is_word = matches!(token.kind, TokenKind::Word(_));
        if token.span.start < limit && is_word && previous_word_end == Some(token.span.start) {
            split_words += 1;
        }
        previous_word_end = is_word.then_some(token.span.end);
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
    (ranges, split_words)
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

/// The reasons a difference between the readings is accepted. Each excused
/// input is listed with its reason in `filter-test-differences.jsonl`; the
/// tests below compare that list with the differences they find, in both
/// directions, so a new difference (or a fixed one) fails until the list says
/// so.
const REASONS: &[(&str, &str)] = &[
    (
        "heredoc",
        "here-document bodies are read as bodies, not as commands",
    ),
    (
        "comment",
        "the old reading keeps a comment inside a substitution in the text of its word (and reads a quote in it as a quote)",
    ),
    (
        "ansi-c-quote",
        "the old canonical form writes `\\'` in `$'…'` as `\\x27`",
    ),
    (
        "error",
        "the tokenizer ends with an Error token (unterminated quote or substitution, or a refused form) where the old lexer accepts the text",
    ),
    (
        "fd-operator",
        "the old segment scanner splits at the `&` of `>&…` and `&>…` and at the `|` of `>|` (the filter strips those redirections before segmenting); the tokenizer reads each as one operator",
    ),
    (
        "substitution-form",
        "the old word splitter does not read `<(…)`, `>(…)` and `${ …; }` as one word; the shell does",
    ),
    (
        "continuation-word",
        "the old word splitter returns a line continuation between words as a word of its own; for the shell it is blank space",
    ),
];

const DIFFERENCES: &str =
    include_str!("../../../shell-syntax/tests/data/filter-test-differences.jsonl");

/// One excused input: `kind` is `segments` or `words`.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, serde::Deserialize, serde::Serialize)]
struct Excused {
    kind: String,
    reason: String,
    input: String,
}

/// The excused inputs of one kind, from the data file.
fn listed(kind: &str) -> Vec<Excused> {
    let mut list: Vec<Excused> = DIFFERENCES
        .lines()
        .map(|line| serde_json::from_str(line).expect("an excused input per line"))
        .filter(|e: &Excused| e.kind == kind)
        .collect();
    for excused in &list {
        assert!(
            REASONS.iter().any(|(key, _)| *key == excused.reason),
            "unknown reason {:?}",
            excused.reason
        );
    }
    list.sort();
    list
}

/// Fails with the differences between the found and the listed inputs. With
/// `UPDATE_FILTER_DIFFERENCES` set it prints the found ones as lines for the
/// data file instead.
fn assert_listed(kind: &str, mut found: Vec<Excused>) {
    found.sort();
    let listed = listed(kind);
    if found != listed {
        let lines: Vec<String> = found
            .iter()
            .map(|e| serde_json::to_string(e).expect("serializable"))
            .collect();
        let missing: Vec<_> = found.iter().filter(|e| !listed.contains(e)).collect();
        let stale: Vec<_> = listed.iter().filter(|e| !found.contains(e)).collect();
        panic!(
            "{kind}: unlisted differences: {missing:#?}\nlisted but gone: {stale:#?}\nall found:\n{}",
            lines.join("\n")
        );
    }
}

/// The reason a difference is accepted for, by what the tokens show.
fn segment_reason(features: &Features) -> Option<&'static str> {
    if features.heredoc {
        Some("heredoc")
    } else if features.comment {
        Some("comment")
    } else if features.ansi_c_escaped_quote {
        Some("ansi-c-quote")
    } else if features.error {
        Some("error")
    } else if features.fd_operator {
        Some("fd-operator")
    } else {
        None
    }
}

#[test]
fn top_level_segments_equal_the_current_lexer() {
    let mut unexplained = Vec::new();
    let mut found = Vec::new();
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
        match segment_reason(&features) {
            Some(reason) => found.push(Excused {
                kind: "segments".into(),
                reason: reason.into(),
                input,
            }),
            None => unexplained.push(format!("{input:?}\n   old {old:?}\n   new {new:?}")),
        }
    }
    assert!(compared > 1000, "only {compared} inputs compared");
    assert!(
        unexplained.is_empty(),
        "{} differences without a reason:\n{}",
        unexplained.len(),
        unexplained.join("\n")
    );
    assert_listed("segments", found);
}

/// The words the tokenizer finds are the words the old reading finds, byte
/// range for byte range, wherever the old lexer accepts the input and both
/// stop at the same comment or here-document body; and the tokenizer never
/// splits a word in two (no `Word` token starts where another ends).
#[test]
fn word_boundaries_equal_the_current_lexer() {
    let mut unexplained = Vec::new();
    let mut found = Vec::new();
    let mut compared = 0usize;
    for input in inputs() {
        if lex(&input, CommentMode::Strip).is_none() {
            continue;
        }
        let limit = comparable_limit(&input);
        let old = old_word_ranges(&input, limit);
        let (new, split_words) = new_word_ranges(&input, limit);
        compared += 1;
        assert_eq!(split_words, 0, "a word split in two: {input:?}");
        if old == new {
            continue;
        }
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
        let reason = if features.substitution_form {
            Some("substitution-form")
        } else if features.comment {
            Some("comment")
        } else if continuation_word {
            Some("continuation-word")
        } else {
            None
        };
        match reason {
            Some(reason) => found.push(Excused {
                kind: "words".into(),
                reason: reason.into(),
                input,
            }),
            None => {
                let show = |ranges: &[(usize, usize)]| {
                    ranges
                        .iter()
                        .map(|&(a, b)| input.get(a..b).unwrap_or("?").to_string())
                        .collect::<Vec<_>>()
                };
                unexplained.push(format!(
                    "{input:?}\n   old {:?}\n   new {:?}",
                    show(&old),
                    show(&new)
                ));
            }
        }
    }
    assert!(compared > 1000, "only {compared} inputs compared");
    assert!(
        unexplained.is_empty(),
        "{} word boundary differences:\n{}",
        unexplained.len(),
        unexplained.join("\n")
    );
    assert_listed("words", found);
}
