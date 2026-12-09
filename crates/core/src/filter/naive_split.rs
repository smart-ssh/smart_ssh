//! The pieces of text the parser does not split (ambiguous) or does not read
//! (over the length limit) that Deny rules and the hard blacklist are
//! matched against: the naive split at `;`, `&`, `|` and newlines (quotes
//! not honoured), the quote-aware split of a cleaned copy, and the commands
//! inside those pieces.

/// What of text over the length `limit` is checked, with work bounded by a
/// multiple of `limit` however long the text is.
pub(crate) struct OverlongParts<'a> {
    /// The text without the blanks and the comment at its end
    /// ([`fitting_head`]), if that fits the limit: it is evaluated in full.
    pub(crate) head: Option<&'a str>,
    /// Pieces matched without parsing: the naive fragments of the rest of
    /// the text (all of it without a head), the segments of its quote-aware
    /// split ([`quoted_split_segments`]) and the commands inside them
    /// ([`inner_pieces`]), each cut to `limit` bytes.
    pub(crate) pieces: Vec<String>,
}

pub(crate) fn overlong_parts(command: &str, limit: usize) -> OverlongParts<'_> {
    overlong_parts_with_head_limit(command, limit, limit)
}

/// [`overlong_parts`] where the head has to fit `head_limit` (at most
/// `limit`) bytes, not `limit`. Text the head would not take is part of the
/// pieces.
pub(crate) fn overlong_parts_with_head_limit(
    command: &str,
    limit: usize,
    head_limit: usize,
) -> OverlongParts<'_> {
    let head = fitting_head(command, head_limit.min(limit));
    let (rest, max_pieces) = match head {
        Some(head) => (&command[head.len()..], (limit - head.len()) / 2),
        None => (command, limit / 2),
    };
    let max_scan = limit.saturating_mul(4);
    let scanned = &rest[..rest.floor_char_boundary(max_scan)];
    let mut naive = naive_text_fragments(rest, limit, max_scan).into_iter();
    let mut quoted = quoted_split_segments(scanned)
        .into_iter()
        .map(|mut segment| {
            segment.truncate(segment.floor_char_boundary(limit));
            segment
        });
    // Alternating, so neither split can use up the budget before the other
    // has been read from the start.
    let roots = std::iter::from_fn(|| match (naive.next(), quoted.next()) {
        (None, None) => None,
        (a, b) => Some(a.into_iter().chain(b)),
    })
    .flatten();
    OverlongParts {
        head,
        pieces: with_inner_pieces(roots, limit, max_pieces, true),
    }
}

/// `command` without the blanks and the comment at its end, which the shell
/// does not run, if that is at most `limit` bytes. The comment has to start
/// on the last line that is neither blank nor a comment line, or be the
/// first of those, and the lexer has to read its `#` as the start of a
/// comment. Not for text with a here-doc, whose lines are data.
fn fitting_head(command: &str, limit: usize) -> Option<&str> {
    const MAX_TRIES: usize = 8;
    let trimmed = command.trim_end();
    if trimmed.len() <= limit {
        return Some(trimmed).filter(|head| !head.is_empty());
    }
    if command.contains("<<") {
        return None;
    }
    let mut line_start = trimmed.len();
    let mut comment_lines_from = None;
    let mut code_found = false;
    for (index, line) in trimmed.rsplit('\n').enumerate() {
        line_start -= line.len() + usize::from(index > 0);
        let code = line.trim_start();
        if !code.is_empty() && !code.starts_with('#') {
            code_found = true;
            break;
        }
        if !code.is_empty() {
            comment_lines_from = Some(line_start + (line.len() - code.len()));
        }
    }
    if !code_found {
        return None;
    }
    let code_line = &trimmed[line_start..];
    let code_line = &code_line[..code_line.find('\n').unwrap_or(code_line.len())];
    let in_line = code_line
        .match_indices('#')
        .map(|(offset, _)| line_start + offset)
        .filter(|&at| trimmed[..at].ends_with(char::is_whitespace));
    for at in in_line.chain(comment_lines_from).take(MAX_TRIES) {
        let head = command[..at].trim_end();
        if head.len() > limit {
            break;
        }
        if !head.is_empty() && starts_comment_after(head) {
            return Some(head);
        }
    }
    None
}

/// Whether the lexer reads a `#` after `head` and a blank as a comment.
fn starts_comment_after(head: &str) -> bool {
    use super::shell_lexer::{lex, CommentMode};
    let with_hash = format!("{head} #");
    match (
        lex(head, CommentMode::Strip),
        lex(&with_hash, CommentMode::Strip),
    ) {
        (Some(plain), Some(hashed)) => plain.canonical.trim_end() == hashed.canonical.trim_end(),
        _ => false,
    }
}

/// The segments of `text` as the shell splits it (quotes honoured), read
/// from a copy without what makes the parser give up on it: control
/// characters become blanks, here-doc and here-string operators are
/// removed. A carriage return is kept: the shell reads it as part of a
/// word. Empty if that copy does not lex either.
pub(super) fn quoted_split_segments(text: &str) -> Vec<String> {
    let cleaned: String = text
        .chars()
        .map(|c| match c {
            '\x00'..='\x08' | '\x0b' | '\x0c' | '\x0e'..='\x1f' | '\x7f' => ' ',
            c => c,
        })
        .collect::<String>()
        .replace("<<<", "   ")
        .replace("<<", "  ");
    super::shell_lexer::lexed_segments(cleaned.trim())
        .unwrap_or_default()
        .iter()
        .flat_map(|segment| {
            let normalized = super::parser::normalize_whitespace(segment);
            let blanks_only = super::prefix_words::normalize_blanks(segment);
            let keep_blanks = blanks_only != normalized;
            [Some(normalized), keep_blanks.then_some(blanks_only)]
        })
        .flatten()
        .filter(|segment| !segment.is_empty())
        .collect()
}

/// `roots` and, for each, the commands the shell runs inside it
/// ([`inner_pieces`], split naively and searched again down to the
/// substitution depth cap), in that order, without repeats: at most
/// `max_pieces` pieces of at most `max_len` bytes. With `unclosed_tails`,
/// for text cut off before its end, the text after a quote, substitution or
/// bracket a piece leaves open ([`unclosed_tail`]) counts as inside it too.
pub(super) fn with_inner_pieces(
    roots: impl IntoIterator<Item = String>,
    max_len: usize,
    max_pieces: usize,
    unclosed_tails: bool,
) -> Vec<String> {
    let mut pieces = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for root in roots {
        let mut stack = vec![(root, 0)];
        while let Some((piece, depth)) = stack.pop() {
            if pieces.len() >= max_pieces {
                return pieces;
            }
            if !seen.insert(piece.clone()) {
                continue;
            }
            if depth < super::parser::MAX_SUBSTITUTION_DEPTH {
                let mut inner = inner_pieces(&piece);
                if unclosed_tails {
                    inner.extend(unclosed_tail(&piece).map(str::to_string));
                }
                let inner = inner
                    .iter()
                    .flat_map(|code| naive_text_fragments(code, max_len, usize::MAX))
                    .collect::<Vec<_>>();
                stack.extend(inner.into_iter().rev().map(|code| (code, depth + 1)));
            }
            pieces.push(piece);
        }
    }
    pieces
}

/// The commands the shell runs inside `piece`: the contents of its command
/// substitutions, the code of a `-c` style call or of `eval`, and the body
/// of a subshell or group it starts with.
fn inner_pieces(piece: &str) -> Vec<String> {
    use super::parser;
    let mut inner = parser::strip_substitutions(piece).1;
    if let Some(parser::ProgramSource::Code(codes)) = parser::program_source(piece) {
        inner.extend(codes);
    }
    inner.extend(parser::eval_code(piece));
    let body = piece
        .trim_start_matches(|c: char| c == '(' || c == '{' || c.is_whitespace())
        .trim_end_matches(|c: char| c == ')' || c == '}' || c == ';' || c.is_whitespace());
    if body.len() != piece.len() && !body.is_empty() {
        inner.push(body.to_string());
    }
    inner
}

/// The text after the outermost quote, command substitution, backtick or
/// bracket that `piece` opens and does not close, as the shell reads quotes
/// and backslash escapes; `None` if everything is closed. In a piece of
/// over-long text the closing part may lie past what is checked, while the
/// shell still runs what is inside.
fn unclosed_tail(piece: &str) -> Option<&str> {
    #[derive(PartialEq)]
    enum Open {
        Single,
        Double,
        Backtick,
        Paren,
    }
    let mut stack: Vec<(Open, usize)> = Vec::new();
    let mut chars = piece.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let top = stack.last().map(|(open, _)| open);
        if top == Some(&Open::Single) {
            if c == '\'' {
                stack.pop();
            }
            continue;
        }
        let in_double = top == Some(&Open::Double);
        match c {
            '\\' => {
                chars.next();
            }
            '\'' if !in_double => stack.push((Open::Single, at + 1)),
            '"' if in_double => {
                stack.pop();
            }
            '"' => stack.push((Open::Double, at + 1)),
            '`' if top == Some(&Open::Backtick) => {
                stack.pop();
            }
            '`' => stack.push((Open::Backtick, at + 1)),
            '$' if chars.peek().is_some_and(|&(_, next)| next == '(') => {
                chars.next();
                stack.push((Open::Paren, at + 2));
            }
            '(' if !in_double => stack.push((Open::Paren, at + 1)),
            ')' if top == Some(&Open::Paren) => {
                stack.pop();
            }
            _ => {}
        }
    }
    let (_, from) = stack.first()?;
    Some(piece[*from..].trim()).filter(|tail| !tail.is_empty())
}

/// The naive split behind [`super::parser::ambiguous_text_fragments`], without asking the
/// parser first: only the first `max_scan` bytes of `command` are read, each
/// fragment is cut to `max_len` bytes, and repeated fragments are dropped. A line continuation
/// (backslash-newline outside single quotes) joins its lines first, as in
/// the shell; the fragments of the text as written are kept as well, so
/// joining never removes a fragment.
pub(super) fn naive_text_fragments(command: &str, max_len: usize, max_scan: usize) -> Vec<String> {
    let scanned = &command[..command.floor_char_boundary(max_scan)];
    let joined = join_line_continuations(scanned);
    // Issue #1208: a fragment with a non-ASCII space is also kept with only
    // ASCII blanks normalised, since the shell does not split at a no-break
    // space (`FOO=x<NBSP>ls reboot` runs `reboot`). Text with a carriage
    // return is split both ways: at the `\r`, as a display shows it, and
    // with the `\r` inside a word, as the shell reads it.
    let split = |text: &str| -> Vec<String> {
        let at_cr = text.split([';', '&', '|', '\n', '\r']);
        let shell = text
            .contains('\r')
            .then(|| text.split([';', '&', '|', '\n']));
        at_cr
            .chain(shell.into_iter().flatten())
            .flat_map(|fragment| {
                let normalized = super::parser::normalize_whitespace(fragment);
                let blanks_only = super::prefix_words::normalize_blanks(fragment);
                let keep_blanks = blanks_only != normalized;
                [Some(normalized), keep_blanks.then_some(blanks_only)]
            })
            .flatten()
            .map(|mut fragment| {
                fragment.truncate(fragment.floor_char_boundary(max_len));
                fragment
            })
            .filter(|fragment| !fragment.is_empty())
            .collect()
    };
    let mut fragments = split(&joined);
    if joined != scanned {
        fragments.extend(split(scanned));
    }
    let mut seen = std::collections::HashSet::new();
    fragments.retain(|fragment| seen.insert(fragment.clone()));
    fragments
}

/// Removes every backslash-newline outside single quotes (a line
/// continuation), tracking quotes and backslash escapes the way the shell
/// reads them. Linear in the length of `text`.
pub(super) fn join_line_continuations(text: &str) -> String {
    if !text.contains("\\\n") {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    let (mut single, mut double) = (false, false);
    while let Some(c) = chars.next() {
        match c {
            '\\' if !single => match chars.next() {
                Some('\n') => {}
                Some(next) => {
                    out.push(c);
                    out.push(next);
                }
                None => out.push(c),
            },
            '\'' if !double => {
                single = !single;
                out.push(c);
            }
            '"' if !single => {
                double = !double;
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}
