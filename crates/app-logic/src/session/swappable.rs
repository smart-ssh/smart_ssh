//! Swappable sudo password and redactor of a session (Issue #355).

use ssh_manager_core::sync::{read_tolerating_poison, write_tolerating_poison};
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
    /// masked before the pattern-based redactor runs (issue #1956: matches
    /// across format characters in the text follow it, see [`Literal`]).
    literal_secrets: std::sync::RwLock<Vec<Literal>>,
}

/// A session secret as the masking sees it.
///
/// The byte-exact match of `raw` is what masking did before issue #1956; the
/// pattern rules run on the text with only those matches masked. A secret
/// that has format characters between visible bytes (or none) is also
/// matched across format characters in the text, on top of the pattern
/// result (see `SwappableRedactor::mask_across_format_chars`).
#[derive(Clone, PartialEq, Eq)]
struct Literal {
    /// As given.
    raw: Vec<u8>,
    /// The secret without its Unicode format characters, when it is matched
    /// across format characters in the text: at least [`MIN_VISIBLE_BYTES`]
    /// visible bytes, at least half of it visible, and no format character
    /// at its start or end. Otherwise matching without them would mask a few
    /// visible characters wherever they appear and remove the anchors the
    /// pattern rules need. Nothing but format characters has no visible part
    /// and stays byte-exact.
    visible: Option<Vec<u8>>,
}

/// Fewest visible bytes a secret with format characters must keep to be
/// matched without them.
const MIN_VISIBLE_BYTES: usize = 4;

impl Literal {
    fn new(value: &[u8]) -> Self {
        let stripped = without_format_chars(value);
        let skips = stripped.len() == value.len()
            || (stripped.len() >= MIN_VISIBLE_BYTES
                && stripped.len() * 2 >= value.len()
                && !edge_is_format_char(value));
        Self {
            raw: value.to_vec(),
            visible: (skips && !stripped.is_empty()).then_some(stripped),
        }
    }

    /// Length of the prefix of `text` that spells this secret byte for byte.
    fn exact_len(&self, text: &[u8]) -> Option<usize> {
        text.starts_with(&self.raw).then_some(self.raw.len())
    }

    /// Length of the prefix of `text` that spells the visible part of this
    /// secret with at least one format character in between, none in front of
    /// the first or behind the last byte.
    fn skipping_len(&self, text: &[u8]) -> Option<usize> {
        #[cfg(test)]
        SKIPPING_COMPARISONS.with(|n| n.set(n.get() + 1));
        let visible = self.visible.as_deref()?;
        // The text needs at least every visible byte (a literal of repeated
        // bytes would otherwise be compared at each start near the end).
        if text.len() < visible.len() {
            return None;
        }
        let mut at = 0;
        let mut skipped = false;
        for (n, byte) in visible.iter().enumerate() {
            if n > 0 {
                loop {
                    let skip = ssh_manager_core::ai::format_char_len(text.get(at..)?);
                    if skip == 0 {
                        break;
                    }
                    at += skip;
                    skipped = true;
                }
            }
            if text.get(at) != Some(byte) {
                return None;
            }
            at += 1;
        }
        skipped.then_some(at)
    }
}

/// Calls of the format-skipping comparison on this thread (tests only).
#[cfg(test)]
thread_local! {
    static SKIPPING_COMPARISONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Merges the matches `find` reports at each start position (the longest
/// length there, and whether one of them is byte-exact) into runs: matches
/// that overlap are one run, so a secret that cuts another apart leaves no
/// visible rest of it. Each run is replaced with the redaction placeholder;
/// with `exact_runs_only`, a run without a byte-exact match is left as it is.
fn mask_runs(
    bytes: &[u8],
    exact_runs_only: bool,
    find: impl Fn(&[u8]) -> Option<(usize, bool)>,
) -> Vec<u8> {
    let placeholder = ssh_manager_core::ai::REDACTED_PLACEHOLDER.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    // Copied up to here.
    let mut copied = 0;
    // The run being merged: start, end, has a byte-exact match.
    let mut run: Option<(usize, usize, bool)> = None;
    let mut flush = |run: Option<(usize, usize, bool)>, out: &mut Vec<u8>| {
        if let Some((start, end, _)) = run.filter(|&(_, _, exact)| exact || !exact_runs_only) {
            out.extend_from_slice(&bytes[copied..start]);
            out.extend_from_slice(placeholder);
            copied = end;
        }
    };
    for start in 0..bytes.len() {
        let Some((len, exact)) = find(&bytes[start..]) else {
            continue;
        };
        let end = start + len;
        match &mut run {
            Some((_, run_end, run_exact)) if start < *run_end => {
                *run_end = (*run_end).max(end);
                *run_exact |= exact;
            }
            _ => flush(run.replace((start, end, exact)), &mut out),
        }
    }
    flush(run, &mut out);
    out.extend_from_slice(&bytes[copied..]);
    out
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

/// `value` without its Unicode format characters.
fn without_format_chars(value: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(value.len());
    let mut i = 0;
    while i < value.len() {
        let skip = ssh_manager_core::ai::format_char_len(&value[i..]);
        if skip == 0 {
            out.push(value[i]);
            i += 1;
        } else {
            i += skip;
        }
    }
    out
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
    }

    /// What the pattern rules get to see: every literal secret that appears
    /// byte for byte, as before issue #1956, is replaced with the redaction
    /// placeholder. A match across format characters that overlaps one of
    /// them joins its run, so no visible rest of either is left; one that
    /// overlaps none stays for [`Self::mask_across_format_chars`], since
    /// masking it here could cover the anchor of a pattern rule.
    fn mask_literals(&self, bytes: &[u8]) -> Vec<u8> {
        let known = read_tolerating_poison(&self.literal_secrets);
        let skipping = has_format_char(bytes);
        mask_runs(bytes, true, |text| {
            let exact = known.iter().filter_map(|s| s.exact_len(text)).max();
            let skips = skipping
                .then(|| known.iter().filter_map(|s| s.skipping_len(text)).max())
                .flatten();
            let len = exact.max(skips)?;
            Some((len, exact.is_some()))
        })
    }

    /// Replaces the secrets that appear in `bytes` with format characters
    /// between their visible bytes. Runs on the result of the pattern rules.
    /// Text without a format character costs one scan.
    fn mask_across_format_chars(&self, bytes: &[u8]) -> Vec<u8> {
        if !has_format_char(bytes) {
            return bytes.to_vec();
        }
        let known = read_tolerating_poison(&self.literal_secrets);
        mask_runs(bytes, false, |text| {
            let len = known.iter().filter_map(|s| s.skipping_len(text)).max()?;
            Some((len, false))
        })
    }
}

impl OutputRedactor for SwappableRedactor {
    fn redact(
        &self,
        output: &ssh_manager_core::ssh::CommandOutput,
    ) -> ssh_manager_core::ssh::CommandOutput {
        let masked = ssh_manager_core::ssh::CommandOutput {
            stdout: self.mask_literals(&output.stdout),
            stderr: self.mask_literals(&output.stderr),
            exit_code: output.exit_code,
            truncated: output.truncated,
        };
        let redacted = self.current().redact(&masked);
        ssh_manager_core::ssh::CommandOutput {
            stdout: self.mask_across_format_chars(&redacted.stdout),
            stderr: self.mask_across_format_chars(&redacted.stderr),
            ..redacted
        }
    }

    fn redact_text(&self, text: &str) -> String {
        let masked = String::from_utf8_lossy(&self.mask_literals(text.as_bytes())).into_owned();
        let redacted = self.current().redact_text(&masked);
        String::from_utf8_lossy(&self.mask_across_format_chars(redacted.as_bytes())).into_owned()
    }
}

impl AsRef<dyn OutputRedactor> for SwappableRedactor {
    fn as_ref(&self) -> &(dyn OutputRedactor + 'static) {
        self
    }
}

#[cfg(test)]
mod format_char_tests {
    use super::*;
    use secrecy::SecretString;
    use ssh_manager_core::ai::DefaultOutputRedactor;

    /// Redacts nothing: what is masked came from the session secrets.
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
    }

    fn swappable(secret: &str) -> SwappableRedactor {
        let r = SwappableRedactor::new(Box::new(DefaultOutputRedactor::new()));
        r.add_secret_values(&[SecretString::from(secret.to_string())]);
        r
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
        // The first byte-exact secret is longer than the visible one by
        // stored length (14 > 11); the second by stored length (9 > 8) but
        // not by raw length (11): whichever is masked first cuts the other
        // apart. The third is nested inside the other, which must not
        // shorten the run.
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

    /// Text without a format character is scanned once and only compared
    /// byte for byte: a format-skipping secret never starts a comparison.
    #[test]
    fn test_text_without_format_characters_is_only_scanned() {
        assert!(!has_format_char("plain ascii and ünïcode".as_bytes()));
        assert!(has_format_char("a\u{200B}b".as_bytes()));
        let r = swappable("zq-session-secret-42");
        // A long text repeating the secret's prefix: the result is the
        // pattern result, and the skipping view never runs.
        let text = "zq-session-secret-4 ".repeat(2000);
        let before = SKIPPING_COMPARISONS.with(|n| n.get());
        assert_eq!(r.mask_across_format_chars(text.as_bytes()), text.as_bytes());
        assert_eq!(r.mask_literals(text.as_bytes()), text.as_bytes());
        assert_eq!(SKIPPING_COMPARISONS.with(|n| n.get()), before);
        // With a format character the comparison does run.
        let with = format!("{text}\u{200B}");
        r.mask_literals(with.as_bytes());
        assert!(SKIPPING_COMPARISONS.with(|n| n.get()) > before);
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

    /// A secret of format characters only does not cut the text of a longer
    /// secret that contains it apart, whatever order they were added in.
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

        /// What the byte-exact list of before masked stays masked, whatever the
        /// secrets are made of (format characters only, mostly, or not at all)
        /// and in whichever order they come: every secret in the text, as given,
        /// is replaced whole.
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
}
