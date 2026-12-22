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
    /// masked before the pattern-based redactor runs. Stored without Unicode
    /// format characters where the match skips them in the text as well
    /// (issue #1956, see [`Literal`]).
    literal_secrets: std::sync::RwLock<Vec<Literal>>,
}

/// A session secret as the masking sees it.
#[derive(Clone, PartialEq, Eq)]
struct Literal {
    /// Without its Unicode format characters (invisible; issue #1956) if
    /// `skips_format_chars`, else as given.
    bytes: Vec<u8>,
    /// Format characters in the text between its bytes are part of the match.
    /// Not set for a secret that would be too short or mostly invisible once
    /// they are removed: it would be masked wherever those few characters
    /// appear. That secret keeps the byte-exact match it always had.
    skips_format_chars: bool,
}

/// Fewest visible bytes a secret with format characters must keep to be
/// matched without them.
const MIN_VISIBLE_BYTES: usize = 4;

impl Literal {
    fn new(value: &[u8]) -> Self {
        let stripped = without_format_chars(value);
        // A secret without format characters is its own stripped form.
        let skips_format_chars = stripped.len() == value.len()
            || (stripped.len() >= MIN_VISIBLE_BYTES
                && stripped.len() * 2 >= value.len()
                && !edge_is_format_char(value));
        Self {
            bytes: if skips_format_chars {
                stripped
            } else {
                value.to_vec()
            },
            skips_format_chars,
        }
    }

    /// True for a secret that is nothing but format characters.
    fn is_format_only(&self) -> bool {
        !self.skips_format_chars && without_format_chars(&self.bytes).is_empty()
    }

    /// Length of the prefix of `text` that spells this secret, if there is
    /// one. With `skips_format_chars`, format characters between its bytes
    /// are part of the match, so one inside a secret does not hide it (issue
    /// #1956); none of them is taken in front of the first or behind the last
    /// byte.
    fn match_len(&self, text: &[u8]) -> Option<usize> {
        if !self.skips_format_chars {
            return text.starts_with(&self.bytes).then_some(self.bytes.len());
        }
        let mut at = 0;
        for (n, byte) in self.bytes.iter().enumerate() {
            if n > 0 {
                loop {
                    let skip = ssh_manager_core::ai::format_char_len(text.get(at..)?);
                    if skip == 0 {
                        break;
                    }
                    at += skip;
                }
            }
            if text.get(at) != Some(byte) {
                return None;
            }
            at += 1;
        }
        Some(at)
    }
}

/// Sorts so that a secret that contains another is masked whole: longest
/// first, as before, but a secret of format characters only goes last. It can
/// be longer than a visible secret whose text it would cut apart, and it
/// cannot contain one.
fn sort_for_masking(known: &mut [Literal]) {
    known.sort_by_key(|k| (k.is_format_only(), std::cmp::Reverse(k.bytes.len())));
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
            if !value.bytes.is_empty() && !fresh.contains(&value) {
                fresh.push(value);
            }
        }
        sort_for_masking(&mut fresh);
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
            if !value.bytes.is_empty() && !known.contains(&value) {
                known.push(value);
            }
        }
        sort_for_masking(&mut known);
    }

    /// Replaces every literal secret in `bytes` with the redaction placeholder.
    fn mask_literals(&self, bytes: &[u8]) -> Vec<u8> {
        let known = read_tolerating_poison(&self.literal_secrets);
        let placeholder = ssh_manager_core::ai::REDACTED_PLACEHOLDER.as_bytes();
        let mut out = bytes.to_vec();
        for secret in known.iter() {
            let mut next = Vec::with_capacity(out.len());
            let mut i = 0;
            while i < out.len() {
                if let Some(len) = secret.match_len(&out[i..]) {
                    next.extend_from_slice(placeholder);
                    i += len;
                } else {
                    next.push(out[i]);
                    i += 1;
                }
            }
            out = next;
        }
        out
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
        self.current().redact(&masked)
    }

    fn redact_text(&self, text: &str) -> String {
        let masked = String::from_utf8_lossy(&self.mask_literals(text.as_bytes())).into_owned();
        self.current().redact_text(&masked)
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

    #[test]
    fn test_session_secret_with_format_characters_matches_plain_text() {
        let r = swappable("zq-\u{200B}session-secret");
        assert_eq!(r.redact_text("a=zq-session-secret b"), "a=[REDACTED] b");
        assert_eq!(
            r.redact_text("a=zq-session-secre b"),
            "a=zq-session-secre b"
        );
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
