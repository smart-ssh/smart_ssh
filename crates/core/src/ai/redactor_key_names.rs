//! Second redaction pass: values of whole secret key names, multi-word
//! passphrases and YAML block scalars (issue #1951, Spec 0095 A7/A8,
//! ADR 0179).
//!
//! The ordered rule list of the redactor (`built_in_patterns`) is not touched
//! by this pass. [`secret_spans`] runs on the **original** text, finds the byte
//! ranges to mask and leaves the replacement to the caller, which masks the
//! union of the rule list and these ranges (`terminal_escapes::redact_decoded`).
//! What the rule list masks therefore stays masked, whatever is found here, and
//! a rule here can never take the anchor of a rule of the list away.
//!
//! The ranges are values only. The key name stays readable (`SECRET_KEY=` +
//! placeholder); where the rule list already replaces the whole `key=value`
//! (a bare keyword such as `password=`), the part of the value that it missed
//! is added to its placeholder.
//!
//! - **Key names:** a credential keyword with any prefix or suffix, or a secret
//!   stem in front of `key` (`SECRET_KEY`, `"apiKey"`, `db_password`,
//!   `clientSecret`): one quoted value or one word on the line of the key.
//! - **Passphrases:** a password keyword (`password`, `passphrase`, …) with any
//!   prefix or suffix: a quoted value, or everything up to the end of the line
//!   (also when the value starts on a later line, as for the rule list).
//! - **Block scalars:** a key whose value is `|`, `|-`, `>`, `>+`, `|2`, … masks
//!   all following lines that are indented deeper than the key line.
//! - **Query parameters** whose value contains an `@` (Spec 0078, A1) for the
//!   same key names.
//! - The session literals (`with_extra_patterns`).

use std::sync::LazyLock;

use regex::Regex;

use super::keywords::{
    key_name_alternation, keyword_alternation, password_alternation, KEY_NAME_CHAR,
    SECRET_KEY_STEMS,
};
use super::terminal_escapes::Span;

/// A blank that is not a line break (any Unicode white space).
const HS: &str = r"[^\S\r\n]";
/// A value in quotes (up to the closing quote, never across a line break).
const QUOTED: &str = r#""[^"\r\n]*"|'[^'\r\n]*'"#;
/// An HTTP credential scheme with an optional `Authorization:` in front.
const AUTH_SCHEME: &str = r#"(?i:(?:Authorization['"]?[ \t]*[:=][ \t]*)?(?:Bearer|Basic|Digest))"#;
/// The token of an HTTP credential. It stops at a shell separator, so a
/// command that follows is not part of it.
const AUTH_TOKEN: &str = r#"[^\s;|&<>'"]+"#;
/// Block scalar header after the key (`|`, `|-`, `>+`, `|2`, optional
/// comment), up to and including the line break.
const BLOCK_HEADER: &str = r"(?P<h>[|>][0-9+-]*)[^\S\r\n]*(?:#[^\r\n]*)?(?P<eol>\r\n|\r|\n|\z)";

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).unwrap_or_else(|e| panic!("built-in pattern is valid: {e}"))
}

/// Key names that the keyword rule of the rule list does not match: a keyword
/// with a suffix (`password_file`, `tokenizer`) or a secret stem in front of
/// `key` (`SECRET_KEY`, `apiKey`). A keyword directly in front of the
/// separator (`db_password=`) is the rule list's; this pass only extends its
/// value (see [`PASSWORD_REST`]).
fn new_key_name() -> String {
    format!(
        "(?:{}){KEY_NAME_CHAR}+|(?:{SECRET_KEY_STEMS})[_-]?key",
        keyword_alternation()
    )
}

/// Value of a key name that is new to the rule list (group `v`): one quoted
/// value, an HTTP credential or one word on the line of the key. `k` is the
/// key.
static NAME_VALUE: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        r#"(?i)(?P<k>{})['"]?{HS}*[:=]{HS}*(?P<v>{QUOTED}|{AUTH_SCHEME}[ \t]+{AUTH_TOKEN}|\S+)"#,
        new_key_name()
    ))
});

/// Value of a password keyword with a suffix (`password_file`): a quoted value
/// or the rest of the line.
static PASSWORD_VALUE: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        r#"(?i)(?P<k>(?:{}){KEY_NAME_CHAR}+)['"]?{HS}*[:=]{HS}*(?P<v>{QUOTED}|\S[^\r\n]*)"#,
        password_alternation()
    ))
});

/// What follows the value that the rule list masks for a password keyword
/// (`password: correct horse battery`): the rest of the line (group `v`, from
/// the blank on). The keyword rule masks the first word or the quoted value
/// itself, also on a later line, so does this pattern find it.
static PASSWORD_REST: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        r#"(?i)(?:{})['"]?\s*[:=]\s*(?:{QUOTED}|\S+)(?P<v>{HS}[^\r\n]*)"#,
        password_alternation()
    ))
});

/// The token after an HTTP scheme behind any key name (group `v`, from the
/// blank on): the keyword rule masks the scheme word as the value and leaves
/// the token, which no Bearer/Basic rule can then find.
static AUTH_REST: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        r#"(?i)(?:{})['"]?{HS}*[:=]{HS}*{AUTH_SCHEME}(?P<v>[ \t]+{AUTH_TOKEN})"#,
        key_name_alternation()
    ))
});

/// Query parameter with an `@` in the value (Spec 0078, A1) for a new key
/// name (group `v`; `sep` ends where the key starts, `k` is the key).
static QUERY_VALUE: LazyLock<Regex> = LazyLock::new(|| {
    let name = KEY_NAME_CHAR;
    regex(&format!(
        r#"(?i)(?P<sep>\?(?:[^\s,;"'#?@&]*&)*){name}*(?P<k>{})=(?P<v>'[^'\r\n]*@[^'\r\n]*'|"[^"\r\n]*@[^"\r\n]*"|[^&#\s,;"']*@[^&#\s,;"']*)"#,
        new_key_name()
    ))
});

/// Key whose value is a block scalar header (group `h`, the header token).
static BLOCK_SCALAR: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        r#"(?i)(?:{})['"]?{HS}*[:=]{HS}*{BLOCK_HEADER}"#,
        key_name_alternation()
    ))
});

/// `true` if `line` (without its line break) ends in a block scalar header
/// behind a key that [`secret_spans`] masks the body of. Escape sequences have
/// to be removed from `line` first.
pub(super) fn ends_in_block_header(line: &str) -> bool {
    BLOCK_SCALAR.is_match(line)
}

/// The ranges of `text` to mask, in no particular order, possibly
/// overlapping. `literals` are the session's own literals.
pub(super) fn secret_spans(text: &str, literals: &[Regex]) -> Vec<Span> {
    let mut spans = Vec::new();
    for re in [&*NAME_VALUE, &*PASSWORD_VALUE] {
        for caps in re.captures_iter(text) {
            if let (Some(k), Some(v)) = (caps.name("k"), caps.name("v")) {
                spans.push(Span::guarded(
                    v.start(),
                    v.end(),
                    glued_left(text, k.start()),
                ));
            }
        }
    }
    for re in [&*PASSWORD_REST, &*AUTH_REST] {
        for caps in re.captures_iter(text) {
            if let Some(v) = caps.name("v") {
                spans.push(Span::new(v.start(), v.end()));
            }
        }
    }
    query_spans(text, &mut spans);
    block_scalar_spans(text, &mut spans);
    for re in literals {
        spans.extend(
            re.find_iter(text)
                .filter(|m| !m.is_empty())
                .map(|m| Span::new(m.start(), m.end())),
        );
    }
    spans.retain(|s| s.lo < s.hi);
    spans
}

/// The guard byte of a key at `key`: the name character glued to its left, if
/// any. A key that continues a token (`…3SECRET_KEY:`) is not a key of its own
/// when the rule list masked that token; see [`Span`].
fn glued_left(text: &str, key: usize) -> Option<usize> {
    let at = key.checked_sub(1)?;
    text.as_bytes()
        .get(at)
        .is_some_and(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        .then_some(at)
}

/// A match of [`QUERY_VALUE`] covers one parameter of the chain behind `?`
/// (the last one that fits); the search continues in front of it for the
/// parameters before.
fn query_spans(text: &str, spans: &mut Vec<Span>) {
    if !text.contains('?') {
        return;
    }
    let mut end = text.len();
    while let Some(caps) = QUERY_VALUE.captures(&text[..end]) {
        let (Some(v), Some(sep), Some(k)) = (caps.name("v"), caps.name("sep"), caps.name("k"))
        else {
            break;
        };
        spans.push(Span::guarded(
            v.start(),
            v.end(),
            glued_left(text, k.start()),
        ));
        end = sep.end();
    }
}

/// The header token and all following lines that are indented deeper than the
/// key line, up to the first line that is not (blank lines belong to the body
/// only when a deeper line follows). Indentation counts spaces and tabs alike.
fn block_scalar_spans(text: &str, spans: &mut Vec<Span>) {
    let mut covered = 0;
    for caps in BLOCK_SCALAR.captures_iter(text) {
        let (Some(whole), Some(h)) = (caps.get(0), caps.name("h")) else {
            continue;
        };
        if h.start() < covered {
            continue;
        }
        let line_start = text[..h.start()].rfind(['\n', '\r']).map_or(0, |p| p + 1);
        let key_indent =
            indent_of(text[line_start..].split(['\n', '\r']).next().unwrap_or("")).unwrap_or(0);
        let mut end = h.end();
        let mut pos = whole.end();
        while pos < text.len() {
            let line_end = text[pos..]
                .find(['\n', '\r'])
                .map_or(text.len(), |p| pos + p);
            match indent_of(&text[pos..line_end]) {
                None => {}
                Some(indent) if indent > key_indent => end = line_end,
                Some(_) => break,
            }
            pos = line_end;
            if text[pos..].starts_with("\r\n") {
                pos += 2;
            } else if pos < text.len() {
                pos += 1;
            }
        }
        spans.push(Span::new(h.start(), end));
        covered = end;
    }
}

/// Number of leading blanks of a line, `None` for a blank line.
fn indent_of(line: &str) -> Option<usize> {
    let indent = line
        .bytes()
        .take_while(|b| matches!(b, b' ' | b'\t'))
        .count();
    (indent < line.len()).then_some(indent)
}
