//! Second redaction pass: values of whole secret key names, multi-word
//! passphrases and YAML block scalars (issue #1951, Spec 0095 A7/A8,
//! ADR 0180).
//!
//! The ordered rule list of the redactor (`built_in_patterns`) is not touched
//! by this pass. [`secret_spans`] runs on the **original** text, finds the byte
//! ranges to mask and leaves the replacement to the caller, which masks the
//! union of the rule list and these ranges (`terminal_escapes::redact_decoded`).
//! What the rule list masks therefore stays masked, whatever is found here, and
//! a rule here can never take the anchor of a rule of the list away.
//!
//! The ranges are values only. The key name stays readable (`SECRET_KEY=` +
//! placeholder), except where the rule list already replaces the whole
//! `key=value` (`db_password=`, `clientSecret:`): there the part of the value
//! that it missed is added to its placeholder. Text that a rule copies back
//! from a capture group (the head of `mysql -u root -p…`) is masked as well
//! when it holds such a value.
//!
//! - **Key names:** a credential keyword with a prefix or a suffix, or a
//!   secret stem in front of `key` (`SECRET_KEY`, `"apiKey"`, `db_password`,
//!   `clientSecret`; letters of any script): one quoted value or one word on
//!   the line of the key. A key inside the value of another key is found as
//!   well (`{"apiKey": {"clientSecret": "two words"}}`). A bare keyword is the
//!   rule list's.
//! - **Passphrases:** a password keyword (`password`, `passphrase`, …) with a
//!   prefix or suffix: a quoted value, or everything up to the end of the line
//!   (a bare keyword's rest of the line is [`PASSWORD_REST`], also when the
//!   value starts on a later line, as for the rule list).
//! - **Block scalars:** a key whose value is `|`, `|-`, `>`, `>+`, `|2`, … masks
//!   all following lines that are indented deeper than the key line.
//! - **Query parameters** whose value contains an `@` (Spec 0078, A1) for the
//!   same key names.
//! - The session literals (`with_extra_patterns`).

use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

use super::keywords::{
    key_name_alternation, keyword_alternation, password_alternation, KEY_NAME_CHAR,
    SECRET_KEY_STEMS,
};

/// A byte range that the second redaction pass masks (issue #1951, ADR 0180).
/// A `guard` is the byte of a name character glued to the left of the key: the
/// range counts only while the rule list left that byte readable. A key that
/// continues a token which the rule list masked (`…0123SECRETTAIL:` inside a
/// hash) is part of that token, not a key of its own.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Span {
    pub(crate) lo: usize,
    pub(crate) hi: usize,
    pub(crate) guard: Option<usize>,
}

impl Span {
    pub(crate) fn new(lo: usize, hi: usize) -> Self {
        Self::guarded(lo, hi, None)
    }

    pub(crate) fn guarded(lo: usize, hi: usize, guard: Option<usize>) -> Self {
        Self { lo, hi, guard }
    }
}

/// Finds the ranges of a text that the second redaction pass masks, on the
/// text it is given.
pub(crate) type SpanFinder<'a> = dyn Fn(&str) -> Vec<Span> + 'a;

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

/// A keyword with a name character on either side of it (`db_password`,
/// `password_file`, `clientSecret`). A bare keyword stays with the rule list,
/// whose documented limits (Spec 0078, A1) this pass does not move.
///
/// The pattern starts at the keyword, never at the prefix: a regex that began
/// with an unbounded name prefix would scan a long run of name characters again
/// for each keyword in it. A keyword with a suffix is group `a`; a bare one
/// as group `b`, which [`key_range`] accepts only behind a name character, and
/// then extends to the prefix, bounded by [`NAME_PREFIX_MAX`].
fn affixed(keywords: &str) -> String {
    format!("(?P<a>(?:{keywords}){KEY_NAME_CHAR}+)|(?P<b>{keywords})")
}

/// Longest name prefix in front of a keyword that belongs to the key.
const NAME_PREFIX_MAX: usize = 64;

/// A key name for [`NAME_VALUE`]: a keyword with an affix, or a secret stem in
/// front of `key` (`SECRET_KEY`, `apiKey`). The rule list matches some of
/// these as well; they are included on purpose, because where it fails (the
/// key sits inside the value of another key) this pass still finds them.
fn secret_name() -> String {
    let keywords = keyword_alternation();
    format!(
        "(?P<a>(?:{keywords}){KEY_NAME_CHAR}+)|(?:{SECRET_KEY_STEMS})[_-]?key|(?P<b>{keywords})"
    )
}

/// The key name for [`QUERY_VALUE`], which has its own prefix: a keyword with
/// a suffix, or a secret stem in front of `key`.
fn query_name() -> String {
    format!(
        "(?:{}){KEY_NAME_CHAR}+|(?:{SECRET_KEY_STEMS})[_-]?key",
        keyword_alternation()
    )
}

/// Value of a secret key name (group `v`): one quoted value, an HTTP
/// credential or one word on the line of the key. `k` is the key.
static NAME_VALUE: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        r#"(?i)(?P<k>{})['"]?{HS}*[:=]{HS}*(?P<v>{QUOTED}|{AUTH_SCHEME}[ \t]+{AUTH_TOKEN}|\S+)"#,
        secret_name()
    ))
});

/// Value of a password keyword with any suffix (`password_file`): a quoted
/// value or the rest of the line.
static PASSWORD_VALUE: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        r#"(?i)(?P<k>{})['"]?{HS}*[:=]{HS}*(?P<v>{QUOTED}|\S[^\r\n]*)"#,
        affixed(password_alternation())
    ))
});

/// What follows the first word or the quoted value of a bare password keyword
/// (`password: correct horse battery`), which the rule list masks: the rest of
/// the line (group `v`, from the blank on). The value may also start on a later
/// line, as for the rule list.
static PASSWORD_REST: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        r#"(?i)(?:{})['"]?\s*[:=]\s*(?:{QUOTED}|\S+)(?P<v>{HS}[^\r\n]*)"#,
        password_alternation()
    ))
});

/// The token after an HTTP scheme behind any key name, bare keywords included
/// (group `v`, from the blank on): the keyword rule of the list masks the
/// scheme word as the value and leaves the token, which no Bearer/Basic rule
/// can then find.
static AUTH_REST: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        r#"(?i)(?:{})['"]?{HS}*[:=]{HS}*{AUTH_SCHEME}(?P<v>[ \t]+{AUTH_TOKEN})"#,
        key_name_alternation()
    ))
});

/// Query parameter with an `@` in the value (Spec 0078, A1) for a secret key
/// name (group `v`; `sep` ends where the key starts, `k` is the key).
static QUERY_VALUE: LazyLock<Regex> = LazyLock::new(|| {
    let name = KEY_NAME_CHAR;
    regex(&format!(
        r#"(?i)(?P<sep>\?(?:[^\s,;"'#?@&]*&)*){name}*(?P<k>{})=(?P<v>'[^'\r\n]*@[^'\r\n]*'|"[^"\r\n]*@[^"\r\n]*"|[^&#\s,;"']*@[^&#\s,;"']*)"#,
        query_name()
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
/// behind a key that [`secret_spans`] masks the body of. `line` is one view of
/// the text, with or without its escape sequences; the caller judges each view
/// on its own.
pub(super) fn ends_in_block_header(line: &str) -> bool {
    BLOCK_SCALAR.is_match(line)
}

/// The ranges of `text` to mask, in no particular order, possibly
/// overlapping. `literals` are the session's own literals.
pub(super) fn secret_spans(text: &str, literals: &[Regex]) -> Vec<Span> {
    let mut spans = Vec::new();
    name_value_spans(text, &mut spans);
    let mut pos = 0;
    let mut line = LineBudget::new(NESTED_SCAN_BUDGET);
    while let Some(caps) = PASSWORD_VALUE.captures_at(text, pos) {
        let (Some(k), Some(v)) = (caps.name("k"), caps.name("v")) else {
            break;
        };
        let line_end = line.enter(text, k.start());
        let Some(key) = key_range(text, &caps) else {
            let (work, next) = charge_bare_keyword(&mut line, &k, &v, line_end, &mut spans);
            #[cfg(test)]
            work_count::add(work);
            #[cfg(not(test))]
            let _ = work;
            pos = next;
            continue;
        };
        // The rest of the line contains a nested key's value, too.
        spans.push(Span::guarded(v.start(), v.end(), guard(text, key)));
        pos = v.end();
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

/// Values of [`NAME_VALUE`] up to this length are searched again for a key
/// inside them; longer ones are masked as a whole without that search.
const NESTED_SCAN_LIMIT: usize = 4096;

/// Upper bound of the work that [`name_value_spans`] and the bare-keyword loop of
/// [`secret_spans`] each spend on one line, in
/// bytes of values searched again plus [`MATCH_COST`] per key. The budget of a
/// line is this, but at most [`BUDGET_PER_LINE_BYTE`] times the length of the
/// line itself (but at least [`LINE_BUDGET_FLOOR`]), counted from the first key on that line, so the decision at a
/// position depends neither on text that comes later nor on how much text the
/// view starts with: the live view redacts a window of the output and shows
/// what the final result shows. Once it is used up, the rest of the line of the
/// key is masked as a whole without the search (fail closed). Together with
/// [`NESTED_SCAN_LIMIT`] this bounds the work on crafted output of repeated
/// keys to a constant per byte of text, however the text is cut into lines.
const NESTED_SCAN_BUDGET: usize = 32 * 1024;

/// The budget of a line is at most this many times its length (plus
/// [`MATCH_COST`]; see [`LINE_BUDGET_FLOOR`] for short lines), so many short lines of repeated keys cost no more than one
/// long line.
const BUDGET_PER_LINE_BYTE: usize = 2;

/// ...but at least this much, so that a few bare keywords on an ordinary short
/// line (a request line with `token=`, `password=` and `secret=`) do not use
/// it up and get the harmless rest of the line masked. The work per line stays
/// a constant, so it is still a constant per byte of text.
const LINE_BUDGET_FLOOR: usize = 512;

/// What one key match costs, on top of the length of its value: finding the
/// key, walking back over its name prefix and checking its guard are work even
/// when the value is short.
const MATCH_COST: usize = 64;

/// The spans of [`NAME_VALUE`]. A one-word value may contain the key of a
/// nested object (`{"apiKey":{"clientSecret":"two words"}}`), whose own value
/// reaches further than that word, so the search continues behind each key
/// instead of behind its value, as long as the limits above allow it.
fn name_value_spans(text: &str, spans: &mut Vec<Span>) {
    let searched = name_value_spans_with(text, spans, NESTED_SCAN_BUDGET);
    #[cfg(test)]
    work_count::add(searched);
    #[cfg(not(test))]
    let _ = searched;
}

/// The work of the nested search over all calls of one test thread, so a test
/// of a longer run (the live view redacts the same lines again and again) can
/// count it instead of timing it.
#[cfg(test)]
pub(super) mod work_count {
    use std::cell::Cell;

    thread_local! {
        static SEARCHED: Cell<usize> = const { Cell::new(0) };
    }

    pub(in crate::ai) fn add(searched: usize) {
        SEARCHED.with(|c| c.set(c.get() + searched));
    }

    /// Returns the total length searched again since the last call and resets it.
    pub(in crate::ai) fn take() -> usize {
        SEARCHED.with(|c| c.replace(0))
    }
}

/// The search budget of the line that the current key is on, see
/// [`NESTED_SCAN_BUDGET`]; the line and its budget are set up at the first key
/// on it.
struct LineBudget {
    cap: usize,
    line_end: usize,
    left: usize,
}

impl LineBudget {
    fn new(cap: usize) -> Self {
        Self {
            cap,
            line_end: 0,
            left: 0,
        }
    }

    /// Makes the budget that of the line of `at`; the end of that line.
    fn enter(&mut self, text: &str, at: usize) -> usize {
        if at >= self.line_end {
            self.line_end = text[at..].find(['\r', '\n']).map_or(text.len(), |p| at + p);
            self.left = self.cap.min(
                ((self.line_end - at) * BUDGET_PER_LINE_BYTE + MATCH_COST).max(LINE_BUDGET_FLOOR),
            );
        }
        self.line_end
    }

    /// Charges `cost`; `false` (and nothing charged) if the line's budget does
    /// not cover it.
    fn charge(&mut self, cost: usize) -> bool {
        match self.left.checked_sub(cost) {
            Some(left) => {
                self.left = left;
                true
            }
            None => false,
        }
    }
}

/// A bare keyword (`token=`, `password=`) is the rule list's, but the search
/// for keys behind it reads its value again and again, so it is charged like
/// any key. Returns the work of the visit, counted whether or not the budget
/// covers it, and where the search goes on. With the budget used up the rest of
/// the line is masked and the search jumps to its end (fail closed).
fn charge_bare_keyword(
    line: &mut LineBudget,
    k: &regex::Match<'_>,
    v: &regex::Match<'_>,
    line_end: usize,
    spans: &mut Vec<Span>,
) -> (usize, usize) {
    let cost = v.end() - k.end() + MATCH_COST;
    if line.charge(cost) {
        (cost, k.end())
    } else {
        spans.push(Span::new(v.start(), line_end));
        (cost, line_end)
    }
}

/// [`name_value_spans`] with the budget of each line given. Returns the total
/// length of the values that were searched again, which tests count.
fn name_value_spans_with(text: &str, spans: &mut Vec<Span>, line_budget: usize) -> usize {
    let mut pos = 0;
    let mut searched = 0;
    let mut line = LineBudget::new(line_budget);
    while let Some(caps) = NAME_VALUE.captures_at(text, pos) {
        let (Some(k), Some(v)) = (caps.name("k"), caps.name("v")) else {
            break;
        };
        let line_end = line.enter(text, k.start());
        let inner = v.end() - k.end() + MATCH_COST;
        let Some(key) = key_range(text, &caps) else {
            let (work, next) = charge_bare_keyword(&mut line, &k, &v, line_end, spans);
            searched += work;
            pos = next;
            continue;
        };
        let guard = guard(text, key);
        spans.push(Span::guarded(v.start(), v.end(), guard));
        if inner - MATCH_COST > NESTED_SCAN_LIMIT {
            pos = v.end();
        } else if !line.charge(inner) {
            // Budget used up: the rest of the line may hold further keys, mask
            // it all. The guard belongs to the key's value alone: a later key
            // is not covered by the key glued to a token that the rule list
            // masked. The rest starts at the first delimiter inside the value,
            // because a value that runs to the end of the line leaves nothing
            // behind it, yet may hold the later keys.
            let rest = text[v.start()..v.end()]
                .char_indices()
                .find(|&(_, c)| !is_name_char(c))
                .map_or(v.end(), |(i, _)| v.start() + i);
            spans.push(Span::new(rest, line_end));
            pos = line_end;
        } else {
            searched += inner;
            pos = k.end();
        }
    }
    searched
}

/// The first keyword or secret stem of a key name: what the name is built
/// around, with a prefix in front of it that the rule list may have taken.
static NAME_CORE: LazyLock<Regex> =
    LazyLock::new(|| regex(&format!("(?i){}|{SECRET_KEY_STEMS}", keyword_alternation())));

/// One character of a key name, the class the key regexes use.
static NAME_CHAR: LazyLock<Regex> = LazyLock::new(|| regex(&format!("^{KEY_NAME_CHAR}$")));

fn is_name_char(c: char) -> bool {
    NAME_CHAR.is_match(c.encode_utf8(&mut [0; 4]))
}

/// The range of the key of a match of [`NAME_VALUE`] or [`PASSWORD_VALUE`]
/// (group `k`), with the name prefix in front of the keyword; `None` for a
/// bare keyword, which is the rule list's. The prefix is at most
/// [`NAME_PREFIX_MAX`] characters of the run of name characters.
fn key_range(text: &str, caps: &regex::Captures<'_>) -> Option<Range<usize>> {
    let k = caps.name("k")?;
    let bare = caps.name("b").is_some();
    if !bare && caps.name("a").is_none() {
        // A secret stem in front of `key` has no prefix.
        return Some(k.range());
    }
    let prefix = text[..k.start()]
        .char_indices()
        .rev()
        .take(NAME_PREFIX_MAX)
        .take_while(|&(_, c)| is_name_char(c))
        .last();
    match prefix {
        Some((at, _)) => Some(at..k.end()),
        None if bare => None,
        None => Some(k.range()),
    }
}

/// The guard byte of the key `k`, see [`Span`]: a key that continues a token
/// (`…3SECRET_KEY:`, `$…0123SECRETTAIL:`) is not a key of its own when the rule
/// list masked that token. A key at the start of the text, after a blank or
/// after an opening bracket, quote, comma, semicolon, `&`, `?`, `<` or `|` is a
/// key of its own (`secret: {db_token: abc}` masks `abc}` although the rule
/// list masked the key as the value of `secret`). Otherwise the guard is the
/// name character glued to the left of the key's keyword, inside the name or in
/// front of it. Other punctuation in front of the keyword starts a key of its
/// own: a rule may mask the name as the tail of its token
/// (`AccountKey=abc+apiKey: v`) and leave the value, which stays masked.
fn guard(text: &str, k: Range<usize>) -> Option<usize> {
    let before = text[..k.start].chars().next_back()?;
    if before.is_whitespace() || "{[(,;&?\"'<|".contains(before) {
        return None;
    }
    let core = NAME_CORE.find(&text[k.clone()]).map_or(0, |m| m.start());
    let at = k.start + core;
    let c = text[..at].chars().next_back()?;
    is_name_char(c).then(|| at - c.len_utf8())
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
        spans.push(Span::guarded(v.start(), v.end(), guard(text, k.range())));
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
pub(super) fn indent_of(line: &str) -> Option<usize> {
    let indent = line
        .bytes()
        .take_while(|b| matches!(b, b' ' | b'\t'))
        .count();
    (indent < line.len()).then_some(indent)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spans_with(text: &str, budget: usize) -> Vec<Span> {
        let mut spans = Vec::new();
        name_value_spans_with(text, &mut spans, budget);
        spans
    }

    fn masked(text: &str, spans: &[Span]) -> String {
        let mut out = text.to_string();
        for s in spans {
            out.replace_range(s.lo..s.hi, &"#".repeat(s.hi - s.lo));
        }
        out
    }

    /// One line of `apiKey=` repeated: every key is a key of its own and its
    /// value holds all the keys behind it.
    fn repeated_keys_line() -> String {
        format!("{}\n", "apiKey=".repeat(580))
    }

    /// With the budget of the line used up, the rest of that line is masked
    /// (and no further), and a decision at a position does not change when text
    /// is appended behind it.
    #[test]
    fn test_used_up_budget_masks_to_the_end_of_the_line() {
        let text = r#"{"apiKey":{"apiKey":{"apiKey":{"signing_key":"two words"}}}} tail
next line"#;
        let spans = spans_with(text, 10);
        let out = masked(text, &spans);
        assert!(!out.contains("words"), "{out}");
        assert!(!out.contains("tail"), "{out}");
        assert!(out.ends_with("#\nnext line"), "{out}");
        let longer = format!("{text}\n{}", "x ".repeat(1000));
        let spans_longer = spans_with(&longer, 10);
        let in_text: Vec<_> = spans_longer.iter().filter(|s| s.hi <= text.len()).collect();
        assert_eq!(in_text.len(), spans.len());
        assert!(in_text
            .iter()
            .zip(&spans)
            .all(|(a, b)| (a.lo, a.hi) == (b.lo, b.hi)));
    }

    /// Only the value of the key carries its guard. The rest of the line is
    /// masked without one: a key glued to a token that the rule list masked
    /// does not cover the later keys of the line.
    #[test]
    fn test_used_up_budget_guards_the_value_but_not_the_rest_of_the_line() {
        let text = "x_apiKey=LEAKX1 signing_key=two words";
        let spans = spans_with(text, 3);
        let value = spans.iter().find(|s| s.lo == 9).expect("value span");
        assert!(value.guard.is_some());
        let rest = spans
            .iter()
            .find(|s| s.hi == text.len())
            .expect("rest span");
        assert_eq!((rest.lo, rest.guard), (value.hi, None), "{spans:?}");
    }

    /// Three bare keywords on an ordinary short line do not use up its budget
    /// (the cost of each is the rest of the line plus [`MATCH_COST`], more than
    /// twice the line together): no span masks the rest of the line as a whole.
    #[test]
    fn test_bare_keywords_on_a_short_line_keep_the_budget() {
        let text = "x token=a password=b secret=c apikey=d tail";
        let mut spans = Vec::new();
        name_value_spans_with(text, &mut spans, NESTED_SCAN_BUDGET);
        assert!(spans.iter().all(|s| s.hi < text.len()), "{spans:?}");
    }

    /// The budget counts from the start of each line: it depends neither on
    /// the lines in front (the live view starts at an arbitrary line) nor on
    /// the length of the text. The work (values searched again plus the cost
    /// per key) is counted: every line of the same shape does the same work,
    /// at most [`BUDGET_PER_LINE_BYTE`] times its length plus one key (for lines
    /// longer than the floor, [`LINE_BUDGET_FLOOR`]).
    #[test]
    fn test_nested_search_work_is_counted_per_line() {
        let line = repeated_keys_line();
        let one = name_value_spans_with(&line, &mut Vec::new(), NESTED_SCAN_BUDGET);
        assert!(one > line.len() / 2, "{one}");
        assert!(
            one <= BUDGET_PER_LINE_BYTE * line.len() + MATCH_COST,
            "{one}"
        );
        let text = line.repeat(40);
        let mut spans = Vec::new();
        assert_eq!(
            name_value_spans_with(&text, &mut spans, NESTED_SCAN_BUDGET),
            40 * one
        );
        assert!(!masked(&text, &spans).contains("apiKey=apiKey"));
        // Behind a short first line the same line searches the same amount.
        let behind = format!("a\n{line}");
        assert_eq!(
            name_value_spans_with(&behind, &mut Vec::new(), NESTED_SCAN_BUDGET),
            one
        );
    }

    /// Many short lines of repeated keys (about 680 bytes each) cost no more
    /// than their length allows: the budget of a line is bound by the line,
    /// not only by the cap of 32 KB, so 1500 such lines are charged in
    /// proportion to their length, not 1500 times the budget of one long line.
    /// Counted, not timed; the sum is about 15 times the bound with the cap
    /// alone.
    #[test]
    fn test_short_lines_of_repeated_keys_cost_in_proportion_to_their_length() {
        let text = format!("{}\n", "apiKey=".repeat(97)).repeat(1500);
        assert!(text.len() > 1_000_000);
        let mut spans = Vec::new();
        let searched = name_value_spans_with(&text, &mut spans, NESTED_SCAN_BUDGET);
        let bound = 3 * text.len();
        assert!(searched <= bound, "{searched} > {bound}");
        assert!(!masked(&text, &spans).contains("apiKey=apiKey"));
    }

    /// Every key match is charged, not only the length of its value: keys with
    /// short values (`apiKey= apiKey= …`) search little again, yet each one is
    /// work, so the number of matches in a line is bound by its budget.
    #[test]
    fn test_every_key_match_is_charged() {
        let text = format!("{}\n", "apiKey= ".repeat(5000));
        let mut spans = Vec::new();
        name_value_spans_with(&text, &mut spans, NESTED_SCAN_BUDGET);
        let keys = spans
            .iter()
            .filter(|s| s.hi - s.lo == "apiKey=".len())
            .count();
        // Not tied to the constants: at most one key in 20 bytes.
        assert!(keys <= text.len() / 20, "{keys}");
    }

    /// A key glued to a token that the rule list masked guards its own value
    /// only. When its value runs to the end of the line and the budget is used
    /// up, the rest of the line is masked from the first delimiter inside the
    /// value, without the guard.
    #[test]
    fn test_used_up_budget_masks_keys_inside_a_value_that_runs_to_the_line_end() {
        let text = "x_apiKey=A,signing_key=\"twowords\"";
        let spans = spans_with(text, 3);
        let at = text.find(',').expect("delimiter");
        assert!(
            spans
                .iter()
                .any(|s| s.guard.is_none() && s.lo <= at && s.hi == text.len()),
            "{spans:?}"
        );
    }

    /// Short minified JSON is searched in full whether the text is short or
    /// has a long tail.
    #[test]
    fn test_budget_does_not_depend_on_the_length_of_the_text() {
        let json = r#"{"apiKey":{"apiKey":{"apiKey":{"apiKey":{"signing_key":"two words"}}}}}"#;
        for text in [json.to_string(), format!("{json}\n{}", "z".repeat(100_000))] {
            let mut spans = Vec::new();
            name_value_spans(&text, &mut spans);
            assert!(!masked(&text, &spans).contains("words"));
        }
    }

    /// The name prefix in front of a keyword that belongs to the key is cut at
    /// [`NAME_PREFIX_MAX`] characters: the walk back over a long run of name
    /// characters is bounded, so it never scans the same run again for each
    /// keyword in it.
    #[test]
    fn test_name_prefix_walk_is_bounded() {
        let text = format!("{}_password=x", "a".repeat(10_000));
        let caps = NAME_VALUE.captures(&text).expect("a key");
        let key = key_range(&text, &caps).expect("a key range");
        let k = caps.name("k").expect("group k");
        assert_eq!(key.end, k.end());
        assert!(k.start() - key.start <= NAME_PREFIX_MAX, "{key:?}");
    }
}
