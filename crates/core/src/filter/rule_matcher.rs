//! The compiled matcher of a user rule pattern (Spec 0002, section 2).
//!
//! `globset` matches bytes, so its `?` and classes do not cover a character
//! outside ASCII. `Deny` and `Confirm` rules therefore also match with a
//! second regex that reads the same glob character by character. It is only
//! ever added to the byte matcher (OR), so these rules match everything the
//! byte matcher matches. `Allow` rules use the byte matcher alone.

use globset::Glob;
use regex::{Regex, RegexBuilder};

use super::pattern::CompiledPattern;

#[derive(Debug)]
pub(super) struct RuleMatcher {
    bytes: CompiledPattern,
    /// Only for a glob with `?` or a class; every other glob reads the same
    /// text either way.
    chars: Option<Regex>,
}

impl RuleMatcher {
    /// For a pattern that needs no character-wise reading (regex, exact).
    pub(super) fn plain(compiled: CompiledPattern) -> Self {
        Self {
            bytes: compiled,
            chars: None,
        }
    }

    /// A glob that did not compile never matches.
    pub(super) fn glob(built: Result<Glob, globset::Error>) -> Self {
        let Ok(glob) = built else {
            return Self::plain(CompiledPattern::Invalid);
        };
        let has_wildcard = glob.glob().contains(['?', '[']);
        Self {
            chars: has_wildcard.then(|| char_regex(glob.regex())).flatten(),
            bytes: CompiledPattern::Glob(glob.compile_matcher()),
        }
    }

    /// The byte matcher alone, as `Allow` rules need it.
    pub(super) fn matches_bytes(&self, text: &str) -> bool {
        self.bytes.matches(text)
    }

    /// For `Deny` and `Confirm` rules only: bytes or characters.
    pub(super) fn matches_restrictive(&self, text: &str) -> bool {
        self.matches_bytes(text) || self.matches_chars(text)
    }

    fn matches_chars(&self, text: &str) -> bool {
        let Some(chars) = &self.chars else {
            return false;
        };
        // `globset` reads `\` in the text as `/` on Windows.
        if cfg!(windows) {
            chars.is_match(&text.replace('\\', "/"))
        } else {
            chars.is_match(text)
        }
    }
}

/// `globset`'s own regex of a glob, switched from bytes to characters, so
/// that classes, braces and escapes are read exactly as by the byte matcher.
///
/// `globset` writes the regex with the flag `(?-u)` and every byte outside
/// ASCII as `\xNN`; both are undone here. `None` if the text is not of that
/// form or does not compile (a glob with thousands of wildcards can exceed the
/// size limit of the `regex` crate); the byte matcher then stands alone.
fn char_regex(source: &str) -> Option<Regex> {
    let mut rest = source.strip_prefix("(?-u)")?;
    let mut out = String::with_capacity(rest.len());
    let mut bytes = Vec::new();
    while let Some(c) = rest.chars().next() {
        if let Some(hex) = rest.strip_prefix("\\x") {
            bytes.push(u8::from_str_radix(hex.get(..2)?, 16).ok()?);
            rest = &hex[2..];
            continue;
        }
        // The end of a run of escaped bytes: whole UTF-8 characters, none of
        // which has a meaning in a regex.
        out.push_str(std::str::from_utf8(&bytes).ok()?);
        bytes.clear();
        // Any other escape is taken over as a pair, so that `\\x41` stays a
        // backslash followed by `x41`.
        let len = match c {
            '\\' => 1 + rest[1..].chars().next()?.len_utf8(),
            _ => c.len_utf8(),
        };
        out.push_str(&rest[..len]);
        rest = &rest[len..];
    }
    out.push_str(std::str::from_utf8(&bytes).ok()?);
    RegexBuilder::new(&out)
        .dot_matches_new_line(true)
        .build()
        .ok()
}
