//! Swappable sudo password and redactor of a session (Issue #355).

use ssh_manager_core::sync::{read_tolerating_poison, write_tolerating_poison};
use std::ops::Range;
use std::sync::Arc;

use ssh_manager_core::ai::OutputRedactor;

/// Issue #355: the stored sudo password of a session. Behind a lock so a
/// reconnect can replace it together with the redactor.
pub struct SwappableSudoPassword(std::sync::RwLock<Option<Arc<secrecy::SecretString>>>);

impl SwappableSudoPassword {
    pub fn new(value: Option<secrecy::SecretString>) -> Self {
        Self(std::sync::RwLock::new(value.map(Arc::new)))
    }

    /// The current password; the `Arc` stays valid after a later replacement.
    pub fn get(&self) -> Option<Arc<secrecy::SecretString>> {
        read_tolerating_poison(&self.0).clone()
    }

    /// `true` if a sudo password is stored.
    pub fn is_some(&self) -> bool {
        self.get().is_some()
    }

    /// `true` if no sudo password is stored.
    pub fn is_none(&self) -> bool {
        self.get().is_none()
    }

    /// Installs the password read again on a reconnect (`None` clears it).
    pub(super) fn replace(&self, value: Option<secrecy::SecretString>) {
        *write_tolerating_poison(&self.0) = value.map(Arc::new);
    }
}

/// Issue #355: the redactor of a session. Behind a lock so a reconnect can
/// rebuild it with the sudo password read again from the keychain; every
/// reader sees either the old or the new redactor, never none.
pub struct SwappableRedactor {
    inner: std::sync::RwLock<Arc<dyn OutputRedactor>>,
    /// Issue #464: literal secret values inserted by an outgoing transform.
    /// They survive a reconnect (the swap only replaces `inner`) and are
    /// masked before the pattern-based redactor runs; what is found beyond
    /// that (issue #1956) is handed to it to mask on top, see
    /// [`mask_literals`]. Longest first.
    literal_secrets: std::sync::RwLock<Vec<Literal>>,
}

/// A session secret as the masking sees it.
///
/// The byte-exact match of `raw` in [`mask_in_turn`] is what masking did
/// before issue #1956, and the pattern rules run on its result. Everything
/// else a secret matches is masked on top (see [`mask_literals`]).
#[derive(Clone, PartialEq, Eq)]
struct Literal {
    /// As given.
    raw: Vec<u8>,
    /// What is matched across format characters in the text. A secret without
    /// format characters is its own visible form. One with format characters
    /// has one only with at least [`MIN_VISIBLE_BYTES`] visible bytes, at
    /// least half of it visible and no format character at its start or end:
    /// otherwise a few visible characters would be masked in many places.
    visible: Option<Vec<u8>>,
}

/// Fewest visible bytes a secret with format characters must keep to be
/// matched without them.
const MIN_VISIBLE_BYTES: usize = 4;

impl Literal {
    fn new(value: &[u8]) -> Self {
        let stripped = strip_format_chars(value).0;
        let skips = stripped.len() == value.len()
            || (stripped.len() >= MIN_VISIBLE_BYTES
                && stripped.len() * 2 >= value.len()
                && !edge_is_format_char(value));
        Self {
            raw: value.to_vec(),
            visible: (skips && !stripped.is_empty()).then_some(stripped),
        }
    }
}

// Byte comparisons of the literal search on this thread (tests only).
#[cfg(test)]
thread_local! {
    static COMPARISONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn same_byte(a: u8, b: u8) -> bool {
    #[cfg(test)]
    COMPARISONS.with(|n| n.set(n.get() + 1));
    a == b
}

/// Start of every occurrence of `needle` in `hay`, overlapping ones included,
/// ascending. Linear in both lengths (Knuth-Morris-Pratt), whatever the text
/// repeats. An empty needle occurs nowhere.
fn occurrences(hay: &[u8], needle: &[u8]) -> Vec<usize> {
    let mut found = Vec::new();
    if needle.is_empty() || hay.len() < needle.len() {
        return found;
    }
    // Per prefix of the needle: the longest shorter prefix that also ends it.
    let mut fall = vec![0usize; needle.len()];
    let mut k = 0;
    for i in 1..needle.len() {
        while k > 0 && !same_byte(needle[i], needle[k]) {
            k = fall[k - 1];
        }
        if same_byte(needle[i], needle[k]) {
            k += 1;
        }
        fall[i] = k;
    }
    let mut k = 0;
    for (i, &byte) in hay.iter().enumerate() {
        while k > 0 && !same_byte(byte, needle[k]) {
            k = fall[k - 1];
        }
        if same_byte(byte, needle[k]) {
            k += 1;
        }
        if k == needle.len() {
            found.push(i + 1 - k);
            k = fall[k - 1];
        }
    }
    found
}

/// Every range of `text` that some secret matches: byte for byte, or its
/// visible part with at least one format character in between (none in front
/// of the first or behind the last byte). Overlapping matches are one range,
/// so a secret that cuts another apart leaves no visible rest of it. Sorted.
fn literal_ranges(text: &[u8], known: &[Literal]) -> Vec<Range<usize>> {
    if known.is_empty() {
        return Vec::new();
    }
    // The text without its format characters, built only if it has one.
    let stripped = has_format_char(text).then(|| strip_format_chars(text));
    // Per start position, the furthest end of a match beginning there.
    let mut reach = vec![0usize; text.len()];
    for literal in known {
        for start in occurrences(text, &literal.raw) {
            reach[start] = reach[start].max(start + literal.raw.len());
        }
        let (Some((view, at)), Some(visible)) = (&stripped, &literal.visible) else {
            continue;
        };
        for i in occurrences(view, visible) {
            let (start, end) = (at[i], at[i + visible.len() - 1] + 1);
            // Without a format character in between, this is the visible text
            // as it stands: only a byte-exact match (above) masks that.
            if end - start > visible.len() {
                reach[start] = reach[start].max(end);
            }
        }
    }
    let mut runs: Vec<Range<usize>> = Vec::new();
    for (start, &end) in reach.iter().enumerate().filter(|(_, &end)| end > 0) {
        match runs.last_mut() {
            Some(run) if start < run.end => run.end = run.end.max(end),
            _ => runs.push(start..end),
        }
    }
    runs
}

/// The masking of before issue #1956: one secret after the other (`known` is
/// longest first), each replaced byte for byte in the result of the previous
/// ones.
fn mask_in_turn(text: &[u8], known: &[Literal]) -> InTurn {
    let placeholder = ssh_manager_core::ai::REDACTED_PLACEHOLDER.as_bytes();
    let mut out = text.to_vec();
    let mut origin: Vec<(usize, usize)> = (0..text.len()).map(|i| (i, i + 1)).collect();
    let mut replaced = vec![false; text.len()];
    for literal in known {
        let len = literal.raw.len();
        let found = occurrences(&out, &literal.raw);
        if found.is_empty() {
            continue;
        }
        let mut next = Vec::with_capacity(out.len());
        let mut next_origin = Vec::with_capacity(origin.len());
        let mut copied = 0;
        for start in found {
            // Left to right, one that overlaps the previous one is skipped.
            if start < copied {
                continue;
            }
            next.extend_from_slice(&out[copied..start]);
            next_origin.extend_from_slice(&origin[copied..start]);
            copied = start + len;
            let whole = origin[start..copied]
                .iter()
                .fold((usize::MAX, 0), |(lo, hi), o| (lo.min(o.0), hi.max(o.1)));
            replaced[whole.0..whole.1].fill(true);
            next.extend_from_slice(placeholder);
            next_origin.extend(std::iter::repeat_n(whole, placeholder.len()));
        }
        next.extend_from_slice(&out[copied..]);
        next_origin.extend_from_slice(&origin[copied..]);
        (out, origin) = (next, next_origin);
    }
    InTurn {
        text: out,
        origin,
        replaced,
    }
}

/// Result of [`mask_in_turn`].
struct InTurn {
    text: Vec<u8>,
    /// Per byte of `text`: the range of the input it stands for.
    origin: Vec<(usize, usize)>,
    /// Per byte of the input: replaced by a placeholder.
    replaced: Vec<bool>,
}

/// What the pattern rules get to see (the result of [`mask_in_turn`]) and the
/// ranges of it that are to be masked on top: those standing for a part of a
/// match ([`literal_ranges`]) that the result still shows. The two are a union
/// on the positions of `text`, so what is masked on top takes no anchor away
/// from a pattern rule.
fn mask_literals(text: &[u8], known: &[Literal]) -> (Vec<u8>, Vec<Range<usize>>) {
    let runs = literal_ranges(text, known);
    if runs.is_empty() {
        return (text.to_vec(), Vec::new());
    }
    let in_turn = mask_in_turn(text, known);
    // A match that is not fully replaced yet: mark all of it in the result,
    // the placeholders inside it included, so it becomes one.
    let mut open = vec![false; text.len()];
    for run in runs {
        if in_turn.replaced[run.clone()].contains(&false) {
            open[run].fill(true);
        }
    }
    let mut marked: Vec<Range<usize>> = Vec::new();
    for (i, &(lo, hi)) in in_turn.origin.iter().enumerate() {
        if !open[lo..hi].contains(&true) {
            continue;
        }
        match marked.last_mut() {
            Some(last) if last.end == i => last.end = i + 1,
            _ => marked.push(i..i + 1),
        }
    }
    (in_turn.text, marked)
}

/// True if `bytes` contains a Unicode format character.
fn has_format_char(bytes: &[u8]) -> bool {
    // Every format character is multi-byte, so ASCII is skipped quickly.
    (0..bytes.len())
        .any(|i| bytes[i] >= 0x80 && ssh_manager_core::ai::format_char_len(&bytes[i..]) > 0)
}

/// True if `value` starts or ends with a format character: the match takes
/// none in front of the first or behind the last byte, so the secret could not
/// spell itself.
fn edge_is_format_char(value: &[u8]) -> bool {
    let last = std::str::from_utf8(value)
        .ok()
        .and_then(|s| s.chars().next_back());
    ssh_manager_core::ai::format_char_len(value) > 0
        || last.is_some_and(|c| {
            let mut buf = [0; 4];
            ssh_manager_core::ai::format_char_len(c.encode_utf8(&mut buf).as_bytes()) > 0
        })
}

/// `value` without its Unicode format characters, and per byte of that its
/// position in `value`.
fn strip_format_chars(value: &[u8]) -> (Vec<u8>, Vec<usize>) {
    let mut out = Vec::with_capacity(value.len());
    let mut at = Vec::with_capacity(value.len());
    let mut i = 0;
    while i < value.len() {
        let skip = ssh_manager_core::ai::format_char_len(&value[i..]);
        if skip == 0 {
            out.push(value[i]);
            at.push(i);
            i += 1;
        } else {
            i += skip;
        }
    }
    (out, at)
}

impl SwappableRedactor {
    /// Starts with `redactor` and an empty literal secret set.
    pub fn new(redactor: Box<dyn OutputRedactor>) -> Self {
        Self {
            inner: std::sync::RwLock::new(Arc::from(redactor)),
            literal_secrets: std::sync::RwLock::new(Vec::new()),
        }
    }

    fn current(&self) -> Arc<dyn OutputRedactor> {
        read_tolerating_poison(&self.inner).clone()
    }

    /// Swaps the pattern-based redactor; the literal secret set stays.
    pub(super) fn replace(&self, redactor: Box<dyn OutputRedactor>) {
        *write_tolerating_poison(&self.inner) = Arc::from(redactor);
    }

    /// Issue #635: replaces the pattern-based redactor **and** the literal
    /// secret set with exactly `secrets` (empty values ignored). Only the
    /// extension rebuild path calls this; every other swap (reconnect) keeps
    /// the literal set add-only. Text stored already redacted is not touched.
    pub(super) fn replace_with_literals(
        &self,
        redactor: Box<dyn OutputRedactor>,
        secrets: &[secrecy::SecretString],
    ) {
        use secrecy::ExposeSecret;
        // Build the complete new set first, then install it with a single
        // assignment under one write guard: a concurrent reader sees either
        // the old or the new set, never an empty one (no fail-open window).
        let mut fresh: Vec<Literal> = Vec::new();
        for secret in secrets {
            let value = Literal::new(secret.expose_secret().as_bytes());
            if !value.raw.is_empty() && !fresh.contains(&value) {
                fresh.push(value);
            }
        }
        // Longest first, so a secret that contains another is masked whole.
        fresh.sort_by_key(|k| std::cmp::Reverse(k.raw.len()));
        let mut known = write_tolerating_poison(&self.literal_secrets);
        *known = fresh;
        drop(known);
        self.replace(redactor);
    }

    /// Issue #464: from now on `secrets` are masked wherever this redactor
    /// runs (live output, result, ledger, history, logs). Called before the
    /// command that uses them starts, so its own output is already covered.
    /// Empty values are ignored (they would match everywhere).
    pub fn add_secret_values(&self, secrets: &[secrecy::SecretString]) {
        use secrecy::ExposeSecret;
        let mut known = write_tolerating_poison(&self.literal_secrets);
        for secret in secrets {
            let value = Literal::new(secret.expose_secret().as_bytes());
            if !value.raw.is_empty() && !known.contains(&value) {
                known.push(value);
            }
        }
        // Longest first, so a secret that contains another is masked whole.
        known.sort_by_key(|k| std::cmp::Reverse(k.raw.len()));
    }

    /// [`mask_literals`] with the current secret set.
    fn mask_literals(&self, bytes: &[u8]) -> (Vec<u8>, Vec<Range<usize>>) {
        mask_literals(bytes, &read_tolerating_poison(&self.literal_secrets))
    }
}

impl OutputRedactor for SwappableRedactor {
    fn redact(
        &self,
        output: &ssh_manager_core::ssh::CommandOutput,
    ) -> ssh_manager_core::ssh::CommandOutput {
        let (stdout, stdout_marked) = self.mask_literals(&output.stdout);
        let (stderr, stderr_marked) = self.mask_literals(&output.stderr);
        let masked = ssh_manager_core::ssh::CommandOutput {
            stdout,
            stderr,
            exit_code: output.exit_code,
            truncated: output.truncated,
        };
        let inner = self.current();
        if stdout_marked.is_empty() && stderr_marked.is_empty() {
            return inner.redact(&masked);
        }
        ssh_manager_core::ssh::CommandOutput {
            stdout: inner.redact_marked(&masked.stdout, &stdout_marked),
            stderr: inner.redact_marked(&masked.stderr, &stderr_marked),
            ..masked
        }
    }

    fn redact_text(&self, text: &str) -> String {
        let (masked, marked) = self.mask_literals(text.as_bytes());
        let inner = self.current();
        if marked.is_empty() {
            return inner.redact_text(&String::from_utf8_lossy(&masked));
        }
        String::from_utf8_lossy(&inner.redact_marked(&masked, &marked)).into_owned()
    }

    fn redact_display_text(
        &self,
        text: &str,
        reshape: &dyn Fn(char) -> Option<char>,
        known: &[&[u8]],
    ) -> String {
        let literals = read_tolerating_poison(&self.literal_secrets).clone();
        let mut all: Vec<&[u8]> = literals.iter().map(|l| l.raw.as_slice()).collect();
        all.extend_from_slice(known);
        self.current().redact_display_text(text, reshape, &all)
    }
}

impl AsRef<dyn OutputRedactor> for SwappableRedactor {
    fn as_ref(&self) -> &(dyn OutputRedactor + 'static) {
        self
    }
}

#[cfg(test)]
mod tests {
    use secrecy::SecretString;
    use ssh_manager_core::ai::DefaultOutputRedactor;

    use super::*;

    /// Issue #2362: the session's redactor keeps the escape-aware redaction of
    /// provider texts and masks an added literal that only shows once the control
    /// characters are dropped, or that holds one itself.
    #[test]
    fn test_display_text_redaction_masks_split_and_multiline_secrets() {
        let redactor = SwappableRedactor::new(Box::new(DefaultOutputRedactor::new()));
        redactor.add_secret_values(&[
            SecretString::from("plain-secret-42".to_string()),
            SecretString::from("first-line\r\nsecond-line".to_string()),
        ]);
        let display = |text: &str| redactor.redact_display_text(text, &Some, &[]);
        assert_eq!(
            display("a AKIAABCD\u{1b}[31mEFGHIJKLMNOP b"),
            "a [REDACTED] b"
        );
        assert_eq!(display("a plain-\u{0}secret\r-42\u{7} b"), "a [REDACTED] b");
        assert_eq!(display("a first-line\r\nsecond-line b"), "a [REDACTED] b");
        assert_eq!(
            redactor.redact_display_text(
                "a plain-\u{202e}secret-42 b",
                &|c| Some(c).filter(|&c| c != '\u{202e}'),
                &[]
            ),
            "a [REDACTED] b"
        );
    }

    /// Issue #2362: an added value is masked whatever its size. Compiled into a
    /// pattern, this one would exceed the pattern size limit.
    #[test]
    fn test_display_text_redaction_masks_a_very_large_secret() {
        let secret = "q7".repeat(600_000);
        let redactor = SwappableRedactor::new(Box::new(DefaultOutputRedactor::new()));
        redactor.add_secret_values(&[SecretString::from(secret.clone())]);
        for text in [
            format!("a {secret} b"),
            format!("a {}\u{1b}[31m{} b", &secret[..10], &secret[10..]),
        ] {
            let shown = redactor.redact_display_text(&text, &Some, &[]);
            assert!(
                !shown.contains("q7q7"),
                "secret left, {} bytes",
                shown.len()
            );
            assert!(shown.starts_with("a [REDACTED]"), "{}", &shown[..20]);
        }
    }

    /// Issue #2362: an added value that an escape sequence splits is masked
    /// also where a rule copies the text around its own match back as readable.
    #[test]
    fn test_display_text_redaction_masks_a_split_secret_in_a_copied_part() {
        let redactor = SwappableRedactor::new(Box::new(DefaultOutputRedactor::new()));
        redactor.add_secret_values(&[SecretString::from("sessionvalue42".to_string())]);
        let text = "postgres://session\u{1b}[31mvalue42:pw1234@host/db";
        let shown = redactor.redact_display_text(text, &Some, &[]);
        assert!(!shown.contains("value42"), "{shown:?}");
        assert!(!shown.contains("pw1234"), "{shown:?}");
    }

    /// Issue #2362: an added value that also stands inside the placeholder is
    /// not searched a second time in masked text. That would break the
    /// placeholder up and leave the token characters next to it readable.
    #[test]
    fn test_display_text_redaction_does_not_search_known_values_in_placeholders() {
        let redactor = SwappableRedactor::new(Box::new(DefaultOutputRedactor::new()));
        redactor.add_secret_values(&[SecretString::from("ACT".to_string())]);
        let text = "x Zm9vACTcXV4 y";
        let shown = redactor.redact_display_text(text, &Some, &[]);
        assert!(
            !shown.contains("Zm9v") && !shown.contains("cXV4"),
            "{shown:?}"
        );
        // The same as two plain redactions of the text.
        assert_eq!(shown, redactor.redact_text(&redactor.redact_text(text)));
    }
}

#[cfg(test)]
mod format_char_tests {
    use super::*;
    use secrecy::SecretString;
    use ssh_manager_core::ai::DefaultOutputRedactor;

    /// Has no patterns: what is masked came from the session secrets.
    struct PassThrough;

    impl OutputRedactor for PassThrough {
        fn redact(
            &self,
            output: &ssh_manager_core::ssh::CommandOutput,
        ) -> ssh_manager_core::ssh::CommandOutput {
            output.clone()
        }
        fn redact_text(&self, text: &str) -> String {
            text.to_string()
        }
        fn redact_marked(&self, data: &[u8], marked: &[Range<usize>]) -> Vec<u8> {
            let mut out = Vec::new();
            let mut copied = 0;
            for range in marked {
                out.extend_from_slice(&data[copied..range.start]);
                out.extend_from_slice(b"[REDACTED]");
                copied = range.end;
            }
            out.extend_from_slice(&data[copied..]);
            out
        }
    }

    /// One [`DefaultOutputRedactor`] for all property cases: compiling its
    /// patterns for each would dominate the run.
    struct Shared;

    fn default_redactor() -> &'static DefaultOutputRedactor {
        static REDACTOR: std::sync::OnceLock<DefaultOutputRedactor> = std::sync::OnceLock::new();
        REDACTOR.get_or_init(DefaultOutputRedactor::new)
    }

    impl OutputRedactor for Shared {
        fn redact(
            &self,
            output: &ssh_manager_core::ssh::CommandOutput,
        ) -> ssh_manager_core::ssh::CommandOutput {
            default_redactor().redact(output)
        }
        fn redact_text(&self, text: &str) -> String {
            default_redactor().redact_text(text)
        }
        fn redact_marked(&self, data: &[u8], marked: &[Range<usize>]) -> Vec<u8> {
            default_redactor().redact_marked(data, marked)
        }
    }

    fn swappable(secret: &str) -> SwappableRedactor {
        let r = SwappableRedactor::new(Box::new(DefaultOutputRedactor::new()));
        r.add_secret_values(&[SecretString::from(secret.to_string())]);
        r
    }

    /// Issue #1956: the display form of provider texts (issue #2362) masks a
    /// session secret that a format character splits.
    #[test]
    fn test_display_text_masks_a_session_secret_split_by_format_characters() {
        let r = swappable("zq-session-secret-42");
        for c in ['\u{200B}', '\u{AD}', '\u{2060}', '\u{FEFF}', '\u{202E}'] {
            let text = format!("a zq-session{c}-secret-42 b");
            let shown = r.redact_display_text(&text, &Some, &[]);
            assert_eq!(shown, "a [REDACTED] b", "{c:?}");
        }
    }

    /// Issue #1956: a format character inside a session secret does not hide
    /// it, in the output and in plain text; neighbours stay readable.
    #[test]
    fn test_session_secret_split_by_format_characters_is_masked() {
        let r = swappable("zq-session-secret-42");
        for c in ['\u{200B}', '\u{AD}', '\u{202E}', '\u{FEFF}', '\u{61C}'] {
            let text = format!("a=zq-{c}session-secret{c}-42 b=keep");
            assert_eq!(r.redact_text(&text), "a=[REDACTED] b=keep", "{c:?}");
            let out = ssh_manager_core::ssh::CommandOutput {
                stdout: text.clone().into_bytes(),
                stderr: text.into_bytes(),
                exit_code: Some(0),
                truncated: false,
            };
            let red = r.redact(&out);
            assert_eq!(red.stdout, b"a=[REDACTED] b=keep", "{c:?}");
            assert_eq!(red.stderr, b"a=[REDACTED] b=keep", "{c:?}");
        }
    }

    /// A secret with a format character inside is matched in the text with
    /// format characters, wherever they sit, but not as the plain visible
    /// text alone: that would mask the text everywhere and remove the anchors
    /// the pattern rules need.
    #[test]
    fn test_secret_with_format_characters_needs_one_in_the_text() {
        let r = swappable("zq-\u{200B}session-secret");
        let plain = DefaultOutputRedactor::new().redact_text("a=zq-session-secret b");
        assert_eq!(r.redact_text("a=zq-session-secret b"), plain);
        assert_eq!(
            r.redact_text("a=zq-\u{200B}session-secret b"),
            "a=[REDACTED] b"
        );
        assert_eq!(
            r.redact_text("a=zq-session-\u{AD}secret b"),
            "a=[REDACTED] b"
        );
        let r = swappable("password\u{200B}x");
        let text = "password=hunter2value";
        assert_eq!(
            r.redact_text(text),
            DefaultOutputRedactor::new().redact_text(text)
        );
    }

    /// Each rule that keeps a secret byte-exact decides alone: the secret
    /// fails only that rule, and the boundary case that passes it skips
    /// format characters. A skipping secret is masked with a format character
    /// at another place in the text, a byte-exact one is not.
    #[test]
    fn test_each_byte_exact_rule_decides_alone() {
        // (secret failing only one rule, text with another format character
        // inside, secret just passing that rule, same text for it)
        let cases = [
            // fewer than 4 visible bytes / exactly 4
            ("ab\u{200B}c", "a\u{AD}bc", "ab\u{200B}cd", "a\u{AD}bcd"),
            // under half visible (10 < 11) / exactly half (12 >= 12)
            (
                "abc\u{200B}\u{200B}de",
                "ab\u{AD}cde",
                "abc\u{200B}\u{200B}def",
                "ab\u{AD}cdef",
            ),
            // starts with a format character / the same inside
            (
                "\u{200B}abcdef",
                "ab\u{AD}cdef",
                "x\u{200B}abcdef",
                "xa\u{AD}bcdef",
            ),
            // ends with a format character / the same inside
            (
                "abcdef\u{200B}",
                "ab\u{AD}cdef",
                "abcdef\u{200B}x",
                "ab\u{AD}cdefx",
            ),
        ];
        for (exact, exact_text, skips, skips_text) in cases {
            assert!(
                Literal::new(exact.as_bytes()).visible.is_none(),
                "{exact:?}"
            );
            assert!(
                Literal::new(skips.as_bytes()).visible.is_some(),
                "{skips:?}"
            );
            let plain = |t: &str| DefaultOutputRedactor::new().redact_text(t);
            let text = format!("k {exact_text} k");
            assert_eq!(
                swappable(exact).redact_text(&text),
                plain(&text),
                "{exact:?}"
            );
            let text = format!("k {skips_text} k");
            assert_eq!(
                swappable(skips).redact_text(&text),
                "k [REDACTED] k",
                "{skips:?}"
            );
        }
    }

    /// A byte-exact secret does not cut a secret that skips format
    /// characters apart, whatever its stored or raw length and whichever was
    /// added first: the overlapping matches are masked as one run.
    #[test]
    fn test_overlapping_secrets_are_masked_as_one_run() {
        let zw = "\u{200B}";
        // (byte-exact secret, secret that skips format characters, text).
        // (1) The byte-exact secret is the longer one (14 bytes against 11),
        // so it is replaced first. (2) It is nested inside the other, which
        // must not shorten the run. (3) It is shorter (9 bytes against 11, 8
        // of them visible) and crosses the other's end only in the text.
        let cases = [
            (
                format!("ef{}", zw.repeat(4)),
                "abcdef-gh12".to_string(),
                format!("k abcdef{}-gh12 k", zw.repeat(4)),
            ),
            (
                "de".to_string(),
                "abcdefgh12".to_string(),
                "k abcdefgh12 k".to_string(),
            ),
            (
                format!("fgh{zw}{zw}"),
                format!("abcd{zw}efgh"),
                format!("k abcd{zw}efgh{zw}{zw} k"),
            ),
        ];
        for (exact, skips, text) in cases {
            for flip in [false, true] {
                // A pass-through inner redactor: only the session secrets
                // mask, nothing hides a visible rest.
                let r = SwappableRedactor::new(Box::new(PassThrough));
                let mut set = vec![
                    SecretString::from(exact.clone()),
                    SecretString::from(skips.clone()),
                ];
                if flip {
                    set.reverse();
                }
                r.add_secret_values(&set);
                assert_eq!(r.redact_text(&text), "k [REDACTED] k", "{exact:?} {flip}");
            }
        }
    }

    /// A secret matched across a format character must not take away the
    /// anchor a pattern rule needs: the pattern rules see what they saw with
    /// byte-exact matches only, the format-skipping matches come on top.
    #[test]
    fn test_skipping_match_does_not_cover_a_pattern_anchor() {
        let r = swappable("password\u{200B}:");
        let text = "x password\u{AD}: hunter2value y";
        let plain = DefaultOutputRedactor::new().redact_text(text);
        assert!(!plain.contains("hunter2value"), "{plain:?}");
        let shown = r.redact_text(text);
        assert!(!shown.contains("hunter2value"), "{shown:?}");
        // A skipping match elsewhere is masked on top of the pattern result.
        let both = r.redact_text("pw=zzz password\u{200B}\u{AD}: end");
        assert!(!both.contains("password"), "{both:?}");
    }

    /// The search costs a fixed number of comparisons per byte, also where
    /// the text repeats a secret's prefix, with and without a format
    /// character.
    #[test]
    fn test_search_is_linear_in_the_text() {
        let secret = format!("{}b", "a".repeat(2000));
        let r = swappable(&secret);
        for text in [
            "a".repeat(40_000),
            format!("{}\u{200B}", "a".repeat(40_000)),
        ] {
            let before = COMPARISONS.with(|n| n.get());
            assert_eq!(r.mask_literals(text.as_bytes()).0, text.as_bytes());
            let spent = COMPARISONS.with(|n| n.get()) - before;
            // At most 2 comparisons per byte of text or needle, twice (the
            // table and the scan), for the exact and the stripped search.
            assert!(spent < 6 * (text.len() + secret.len()), "{spent}");
        }
    }

    /// A match across a format character that starts before a byte-exact one
    /// and ends inside it, or the other way round, is masked as one range.
    #[test]
    fn test_skipping_and_exact_matches_that_overlap_are_one_range() {
        for (skips, exact, text) in [
            ("abcdef", "efghij", "k abc\u{200B}defghij k"),
            ("efghij", "abcdef", "k abcdefgh\u{200B}ij k"),
        ] {
            let r = SwappableRedactor::new(Box::new(PassThrough));
            r.add_secret_values(&[
                SecretString::from(skips.to_string()),
                SecretString::from(exact.to_string()),
            ]);
            assert_eq!(r.redact_text(text), "k [REDACTED] k", "{text:?}");
        }
    }

    /// The pattern rules see byte-exact replacements in turn only: overlapping
    /// secrets whose merged range covers a key name do not take the value's
    /// anchor away, and a secret the pattern rules would cut or drop a format
    /// character from is still masked.
    #[test]
    fn test_ranges_on_top_take_nothing_from_the_pattern_rules() {
        let r = swappable("zz-long-prefix-pass");
        r.add_secret_values(&[SecretString::from("passwd".to_string())]);
        r.add_secret_values(&[SecretString::from("wd=".to_string())]);
        let text = "zz-long-prefix-passwd=hunter2value y";
        let shown = r.redact_text(text);
        assert!(!shown.contains("hunter2value"), "{shown:?}");
        assert!(!shown.contains("passwd"), "{shown:?}");
        // The pattern rules mask a part of the split secret; its rest goes too.
        let r = swappable("password=zq1 tailpart");
        let shown = r.redact_text("password=z\u{200B}q1 tailpart\nend");
        assert_eq!(shown, "[REDACTED]\nend");
        // The same for command output, stdout and stderr, behind invalid UTF-8.
        let out = ssh_manager_core::ssh::CommandOutput {
            stdout: b"\xff password=z\xe2\x80\x8bq1 tailpart\nend".to_vec(),
            stderr: "password=z\u{200B}q1 tailpart\nend".into(),
            exit_code: Some(3),
            truncated: true,
        };
        let red = r.redact(&out);
        assert_eq!(red.stdout, "\u{FFFD} [REDACTED]\nend".as_bytes());
        assert_eq!(red.stderr, b"[REDACTED]\nend");
        assert_eq!((red.exit_code, red.truncated), (Some(3), true));
    }

    #[test]
    fn test_session_secret_of_format_characters_only_is_still_masked() {
        let r = swappable("\u{200B}\u{FEFF}");
        assert_eq!(r.redact_text("a \u{200B}\u{FEFF} b"), "a [REDACTED] b");
        assert_eq!(r.redact_text("a \u{200B} b"), "a \u{200B} b");
        let r = SwappableRedactor::new(Box::new(DefaultOutputRedactor::new()));
        r.replace_with_literals(
            Box::new(DefaultOutputRedactor::new()),
            &[SecretString::from("\u{200B}\u{200B}".to_string())],
        );
        assert_eq!(r.redact_text("x \u{200B}\u{200B} y"), "x [REDACTED] y");
    }

    #[test]
    fn test_format_characters_next_to_a_session_secret_are_dropped() {
        let r = swappable("zq-session-secret-42");
        assert_eq!(
            r.redact_text("\u{200B}zq-session-secret-42\u{200B}"),
            "[REDACTED]"
        );
        assert_eq!(
            r.redact_text("a\u{200B}b zq-session-secret-42"),
            "a\u{200B}b [REDACTED]"
        );
    }

    /// A secret of format characters only, found inside another secret's match
    /// in the text, does not cut that match apart, whatever order they were
    /// added in.
    #[test]
    fn test_format_only_secret_does_not_cut_a_longer_secret_apart() {
        for flip in [false, true] {
            let r = SwappableRedactor::new(Box::new(DefaultOutputRedactor::new()));
            let mut set = vec![
                SecretString::from("\u{200B}\u{200B}".to_string()),
                SecretString::from("zq 1x".to_string()),
            ];
            if flip {
                set.reverse();
            }
            r.add_secret_values(&set);
            assert_eq!(
                r.redact_text("a=zq\u{200B}\u{200B} 1x b"),
                "a=[REDACTED] b",
                "{flip}"
            );
            assert_eq!(r.redact_text("x \u{200B}\u{200B} y"), "x [REDACTED] y");
        }
    }

    /// A secret with fewer than four visible bytes, a mostly invisible one, or
    /// one that starts or ends with a format character keeps the byte-exact
    /// match it had: it does not mask its few visible characters elsewhere,
    /// which would remove the anchors the pattern rules need.
    #[test]
    fn test_short_or_mostly_invisible_secret_stays_byte_exact() {
        for secret in [
            "\u{200B}a\u{200B}",
            "a\u{200B}b",
            "p\u{200B}w",
            "\u{200B}\u{200B}\u{200B}ab\u{200B}",
        ] {
            let r = swappable(secret);
            let text = "ab password=hunter2value pw\n-----BEGIN PRIVATE KEY-----\nabcdwpMIIE\n-----END PRIVATE KEY-----";
            let plain = DefaultOutputRedactor::new().redact_text(text);
            assert_eq!(r.redact_text(text), plain, "{secret:?}");
            assert_eq!(
                r.redact_text(&format!("k {secret} k")),
                "k [REDACTED] k",
                "{secret:?}"
            );
        }
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(40))]

        /// Secrets that cross or nest are masked as one run, with nothing of
        /// either left visible, whichever was added first and whatever the
        /// secrets are made of. The inner redactor passes everything through,
        /// so only the run merging can hide a rest.
        #[test]
        fn overlapping_session_secrets_are_masked_as_one_run(
            pieces in proptest::collection::vec(
                proptest::sample::select(vec!["a", "b", "zq", "secret", "\u{200B}", "\u{AD}", "\u{FEFF}"]), 2..9),
            cut in (0usize..8, 1usize..9),
            nested in proptest::bool::ANY,
            flip in proptest::bool::ANY,
        ) {
            use secrecy::SecretString;
            let n = pieces.len();
            let (i, j) = (cut.0 % (n - 1), 1 + cut.0 % (n - 1));
            let (i, j) = if nested { (i.min(n - 1), (i + 1 + cut.1 % (n - i)).min(n)) } else { (i, j.max(i + 1)) };
            let whole = pieces.concat();
            let (first, second) = if nested {
                (whole.clone(), pieces[i..j].concat())
            } else {
                (pieces[..j].concat(), pieces[i..].concat())
            };
            let mut set = vec![SecretString::from(first.clone()), SecretString::from(second.clone())];
            if flip { set.reverse(); }
            let r = SwappableRedactor::new(Box::new(PassThrough));
            r.add_secret_values(&set);
            proptest::prop_assert_eq!(
                r.redact_text(&format!("pre {whole} post")),
                "pre [REDACTED] post",
                "{:?} {:?}", first, second
            );
        }

        /// Secrets that appear in the text as given are each replaced whole,
        /// whatever they are made of and in whichever order they come.
        #[test]
        fn session_secrets_are_masked_whole_when_they_appear_as_given(
            first in proptest::collection::vec(
                proptest::sample::select(vec!["a", "b", "zq", "secret", "\u{200B}", "\u{AD}", "\u{FEFF}"]), 1..8),
            second in proptest::collection::vec(
                proptest::sample::select(vec!["a", "b", "zq", "secret", "\u{200B}", "\u{AD}", "\u{FEFF}"]), 1..8),
        ) {
            use secrecy::SecretString;
            let (first, second) = (first.concat(), second.concat());
            let r = SwappableRedactor::new(Box::new(ssh_manager_core::ai::DefaultOutputRedactor::new()));
            r.add_secret_values(&[SecretString::from(first.clone()), SecretString::from(second.clone())]);
            let shown = r.redact_text(&format!("pre {first} mid {second} post"));
            proptest::prop_assert_eq!(&shown, "pre [REDACTED] mid [REDACTED] post", "{:?} {:?}", first, second);
        }
    }

    /// Secrets and text are drawn independently from these, so matches across
    /// format characters, byte-exact ones and pattern matches all cross.
    const PIECES: [&str; 12] = [
        "a",
        "b",
        "zq",
        "pass",
        "word",
        "=",
        " ",
        "\n",
        "password=",
        "hunter2value",
        "\u{200B}",
        "\u{AD}",
    ];

    /// Byte-exact masking as `develop` does it, then the pattern rules.
    fn byte_exact_only(secrets: &[String], text: &str) -> String {
        let mut sorted: Vec<&String> = secrets.iter().filter(|s| !s.is_empty()).collect();
        sorted.sort_by_key(|s| std::cmp::Reverse(s.len()));
        let mut out = text.to_string();
        for secret in sorted {
            out = out.replace(secret.as_str(), "[REDACTED]");
        }
        default_redactor().redact_text(&out)
    }

    /// What of `shown` is readable, without placeholders and format characters.
    fn readable(shown: &str) -> Vec<char> {
        let text = shown.replace("[REDACTED]", "");
        let (bytes, _) = strip_format_chars(text.as_bytes());
        String::from_utf8_lossy(&bytes).chars().collect()
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(400))]

        /// Never less masked than byte-exact literal masking: what stays
        /// readable is a part of what stays readable there.
        #[test]
        fn never_less_masked_than_byte_exact_masking(
            secrets in proptest::collection::vec(
                proptest::collection::vec(proptest::sample::select(PIECES.to_vec()), 1..5), 1..4),
            text in proptest::collection::vec(proptest::sample::select(PIECES.to_vec()), 0..16),
        ) {
            let secrets: Vec<String> = secrets.iter().map(|s| s.concat()).collect();
            let text = text.concat();
            let r = SwappableRedactor::new(Box::new(Shared));
            r.add_secret_values(
                &secrets.iter().map(|s| SecretString::from(s.clone())).collect::<Vec<_>>());
            let (shown, before) = (r.redact_text(&text), byte_exact_only(&secrets, &text));
            let mut rest = readable(&before).into_iter();
            for c in readable(&shown) {
                proptest::prop_assert!(
                    rest.any(|b| b == c),
                    "{:?} {:?}: {:?} vs {:?}", secrets, text, shown, before
                );
            }
        }

        /// Without pattern rules, exactly the bytes are masked that some
        /// secret matches, checked by trying every start position.
        #[test]
        fn masks_every_match_a_search_from_each_position_finds(
            secrets in proptest::collection::vec(
                proptest::collection::vec(proptest::sample::select(vec![
                    "a", "b", "zq", "\u{200B}", "\u{AD}"]), 1..5), 1..4),
            text in proptest::collection::vec(
                proptest::sample::select(vec!["a", "b", "zq", "c", "\u{200B}", "\u{AD}"]), 0..20),
        ) {
            let secrets: Vec<String> = secrets.iter().map(|s| s.concat()).collect();
            let text = text.concat();
            let bytes = text.as_bytes();
            let mut expected = vec![false; bytes.len()];
            for secret in &secrets {
                let visible = Literal::new(secret.as_bytes()).visible;
                for start in 0..bytes.len() {
                    if bytes[start..].starts_with(secret.as_bytes()) {
                        expected[start..start + secret.len()].fill(true);
                    }
                    let Some(visible) = &visible else { continue };
                    for end in start + visible.len() + 1..=bytes.len() {
                        let part = &bytes[start..end];
                        let (stripped, at) = strip_format_chars(part);
                        if &stripped == visible
                            && at.first() == Some(&0)
                            && at.last() == Some(&(part.len() - 1))
                        {
                            expected[start..end].fill(true);
                        }
                    }
                }
            }
            let r = SwappableRedactor::new(Box::new(PassThrough));
            r.add_secret_values(
                &secrets.iter().map(|s| SecretString::from(s.clone())).collect::<Vec<_>>());
            // Every visible byte of the input outside a match stays, and no
            // other (the alphabet has no byte of the placeholder).
            let kept: Vec<u8> = bytes.iter().zip(&expected)
                .filter(|(_, masked)| !**masked).map(|(b, _)| *b).collect();
            let shown = r.redact_text(&text).replace("[REDACTED]", "");
            proptest::prop_assert_eq!(
                strip_format_chars(shown.as_bytes()).0,
                strip_format_chars(&kept).0,
                "{:?} {:?}", secrets, text
            );
        }
    }
}
