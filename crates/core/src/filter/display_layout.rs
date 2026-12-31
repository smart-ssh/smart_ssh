//! Display layout of a command (issue #1662, Spec 0002, section 4, item 8).
//!
//! Read-only view for the UI: how a command can be shown one independent
//! command per line. It uses the lexer of the filter engine and the same
//! top-level separators as the splitter (`;`, `&&`, `||`, `&`, newline), but
//! slices the *original* text and, unlike the splitter, does not split at `|`.
//! Nothing here is called from `FilterEngine::evaluate()` or any other
//! decision path.

use super::parser::{
    non_writing_redirection_len, opaque_encoding_reason, split_command, ParseResult,
};
use super::shell_lexer::{self, CommentMode};

/// One line of a display layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayLine {
    /// Trimmed slice of the original command.
    pub text: String,
    /// Separator that followed the line: `;`, `&&`, `||` or `&`. `None` for
    /// a newline and for the last line (unless it ends with `;` or `&`).
    pub operator: Option<String>,
}

/// A line as char range into the trimmed command (internal, for tests).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LineRange {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) operator: Option<&'static str>,
}

/// Splits `cmd` for display at top-level `;`, `&&`, `||`, `&` and newlines,
/// not at `|`/`|&`. `None` if the engine cannot split it safely, if it
/// contains encodings the engine flags as opaque (invisible Unicode, Unicode
/// whitespace, bidi controls, ANSI-C escapes), if the lexer rewrote anything
/// (escapes, continuations, comments, bad substitutions), if shells read a
/// part of it differently (words behind `&>target`), if it holds a
/// writing `&>`/`>&` redirection or an input `<&` duplication (not a
/// background `&`), or if the result is a single line.
pub fn display_layout(cmd: &str) -> Option<Vec<DisplayLine>> {
    let ranges = layout_ranges(cmd)?;
    let chars: Vec<char> = cmd.trim().chars().collect();
    Some(
        ranges
            .into_iter()
            .map(|r| DisplayLine {
                text: chars[r.start..r.end].iter().collect(),
                operator: r.operator.map(str::to_string),
            })
            .collect(),
    )
}

pub(super) fn layout_ranges(cmd: &str) -> Option<Vec<LineRange>> {
    // Line trimming would hide Unicode whitespace and bidi characters at a
    // line edge, so a command the engine flags as opaque is never reformatted.
    if opaque_encoding_reason(cmd).is_some() {
        return None;
    }
    if !matches!(split_command(cmd), ParseResult::Segments(_)) {
        return None;
    }
    let trimmed = cmd.trim();
    let lexed = shell_lexer::lex(trimmed, CommentMode::Strip)?;
    if lexed.escape
        || lexed.continuation
        || lexed.comment
        || lexed.escape_in_backticks
        || lexed.bad_substitution
        || lexed.canonical != trimmed
        || shell_lexer::shell_dependent_reason(trimmed).is_some()
    {
        return None;
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if lexed.top_level.len() != chars.len() {
        return None;
    }

    // (start, end, terminator) pieces, in order; `None` = newline or end.
    let mut pieces: Vec<(usize, usize, Option<&'static str>)> = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < chars.len() {
        if !lexed.top_level[i] {
            i += 1;
            continue;
        }
        let (op, len): (Option<&'static str>, usize) = match chars[i] {
            '\n' => (None, 1),
            '\r' => (
                None,
                if chars.get(i + 1) == Some(&'\n') {
                    2
                } else {
                    1
                },
            ),
            '&' if chars.get(i + 1) == Some(&'&') => (Some("&&"), 2),
            '&' if chars.get(i + 1) == Some(&'>')
                && non_writing_redirection_len(&chars, i + 1).is_some() =>
            {
                i += 1;
                continue;
            }
            '&' if i > 0
                && chars[i - 1] == '>'
                && non_writing_redirection_len(&chars, i - 1).is_some() =>
            {
                i += 1;
                continue;
            }
            // `|&` is a pipe, not a pipe followed by a background `&`. Not
            // when the `|` was already consumed by a `||` (`start == i`).
            '&' if i > 0 && start < i && chars[i - 1] == '|' && lexed.top_level[i - 1] => {
                i += 1;
                continue;
            }
            // `&>`, `&>>` and `>&` that are not the non-writing forms above
            // are redirections that write; showing them as a background `&`
            // plus a separate line would misrepresent the command.
            // `<&` duplicates an input descriptor (`cat <&3`), also not a background `&`.
            '&' if chars.get(i + 1) == Some(&'>')
                || (i > 0 && (chars[i - 1] == '>' || chars[i - 1] == '<')) =>
            {
                return None;
            }
            '&' => (Some("&"), 1),
            '|' if chars.get(i + 1) == Some(&'|') => (Some("||"), 2),
            ';' => (Some(";"), 1),
            _ => {
                i += 1;
                continue;
            }
        };
        pieces.push((start, i, op));
        i += len;
        start = i;
    }
    pieces.push((start, chars.len(), None));

    let last = pieces.len() - 1;
    let mut lines: Vec<LineRange> = Vec::new();
    for (idx, (s, e, op)) in pieces.into_iter().enumerate() {
        let (mut s, mut e) = (s, e);
        while s < e && chars[s].is_whitespace() {
            s += 1;
        }
        while e > s && chars[e - 1].is_whitespace() {
            e -= 1;
        }
        if s == e {
            // Blank line, or the line break after `;`/`&`/`&&`: skipped.
            // Any other empty command (`;;`, leading `;`) is not displayable.
            if op.is_none() {
                if idx == last {
                    // Trailing `;`/`&` is fine; a trailing `&&`/`||` is not.
                    if matches!(lines.last().and_then(|l| l.operator), Some("&&" | "||")) {
                        return None;
                    }
                }
                continue;
            }
            return None;
        }
        lines.push(LineRange {
            start: s,
            end: e,
            operator: op,
        });
    }
    if lines.len() < 2 {
        return None;
    }
    // Every line must itself be a command the engine can split (not just a
    // stray `|`), so display never shows what the engine does not see.
    for line in &lines {
        let text: String = chars[line.start..line.end].iter().collect();
        if !matches!(split_command(&text), ParseResult::Segments(_)) {
            return None;
        }
    }
    Some(lines)
}

#[cfg(test)]
mod tests;
