//! Applying the redactor's rules to command output: the ordered rule list and
//! the second pass (issue #1951), then the absorbing of token fragments.

use regex::Regex;

use super::redactor::{PatternRule, REDACTED_PLACEHOLDER};

/// Applies all `patterns` in order to `data`. Works on a (possibly lossy)
/// UTF-8 reading of the bytes: command output is practically always text, and
/// "replaced by a substitute character, but the secret is still found" suits
/// the fail-safe principle (Spec 0002 section 1) better than skipping the
/// redaction for non-UTF-8 output.
///
/// Two passes (issue #1951, ADR 0180): `patterns` stay the ordered rule list
/// that applied alone before. Beside it,
/// [`secret_spans`](super::redactor_key_names::secret_spans) finds on the
/// **original text** the values of whole secret key names, multi-word
/// passphrases and block scalars, and the literals; the union of both is
/// masked. A case that the list masks stays masked whatever the second pass
/// does.
pub(super) fn redact_bytes(data: &[u8], patterns: &[PatternRule], literals: &[Regex]) -> Vec<u8> {
    let rules = patterns.iter().map(|r| (&r.regex, r.replacement));
    let spans = |text: &str| super::redactor_key_names::secret_spans(text, literals);
    // Issue #1605: escape sequences are handled in `terminal_escapes`.
    let text = super::terminal_escapes::redact_decoded(data, rules, &spans, REDACTED_PLACEHOLDER);
    absorb_fragments_next_to_placeholders(&text).into_bytes()
}

/// The rule list alone, without the second pass: what the redactor masked
/// before issue #1951. Tests compare the result with it.
#[cfg(test)]
pub(super) fn redact_rules_only(text: &str, patterns: &[PatternRule]) -> String {
    let mut text = text.to_string();
    for rule in patterns {
        text = rule.regex.replace_all(&text, rule.replacement).into_owned();
    }
    absorb_fragments_next_to_placeholders(&text)
}

/// Spec 0068 (dritte Review-Runde, ERHÖHT): hat ein Muster nur einen Teil
/// eines längeren Tokens ersetzt (z. B. ein zufälliges `AKIA…` mitten in
/// einem Base64-Wert, einen Provider-Key mitten in einem Bearer-Token),
/// nimmt jedes spätere Muster, dessen Wert-Klasse kein `[` kennt, den Rest
/// nicht mehr mit — er bliebe im Klartext. Deshalb zum Schluss: jeder
/// Platzhalter schluckt die direkt angrenzenden Token-Zeichen
/// (Base64/URL-sicher). Es entsteht dadurch nie eine neue Redaction ohne
/// vorhandenen Platzhalter; `:`/`@`/Leerzeichen/Quotes begrenzen, so
/// bleiben z. B. Nutzer und Host einer URL lesbar. Links davon zählen `_`
/// und `=` nicht (vierte Review-Runde): so bleiben Schlüsselnamen wie
/// `GITHUB_TOKEN=`/`DB_PASSWORD=` lesbar; ein Rest vor dem Treffer ist der
/// Anfang des Werts, nicht sein Geheimnis-Kern.
fn absorb_fragments_next_to_placeholders(text: &str) -> String {
    static ABSORB: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let absorb = ABSORB.get_or_init(|| {
        // Format characters (issue #1956) are invisible: a token that one
        // splits is still one token.
        let fmt = super::terminal_escapes::FORMAT_CLASS;
        Regex::new(&format!(
            r"[A-Za-z0-9+/.~{fmt}-]*\[REDACTED\][A-Za-z0-9+/=._~{fmt}-]*"
        ))
        .expect("eingebautes Platzhalter-Muster ist gültig")
    });
    if !text.contains(REDACTED_PLACEHOLDER) {
        return text.to_string();
    }
    absorb.replace_all(text, REDACTED_PLACEHOLDER).into_owned()
}
