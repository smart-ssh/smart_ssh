//! Applying the redactor's rules to command output: the ordered rule list and
//! the second pass (issue #1951), then the absorbing of token fragments.

use regex::Regex;

use super::redactor::{PatternRule, REDACTED_PLACEHOLDER};

/// Wendet alle `patterns` nacheinander auf `data` an. Arbeitet auf einer
/// (ggf. verlustbehafteten) UTF-8-Interpretation der Bytes — Kommando-Output
/// ist praktisch immer Text, und selbst bei vereinzelten ungültigen
/// Byte-Sequenzen ist "durch Ersatzzeichen ersetzt, aber Secret trotzdem
/// erkannt" dem Fail-safe-Prinzip (Spec 0002 Abschnitt 1) angemessener als
/// die Redaction bei Nicht-UTF-8-Output ganz zu überspringen.
///
/// Zwei Durchgänge (Issue #1951, ADR 0179): `patterns` bleiben die geordnete
/// Regelliste, die bis dahin allein galt. Daneben findet
/// [`secret_spans`](super::redactor_key_names::secret_spans) auf dem
/// **Originaltext** die Werte ganzer Schlüsselnamen, mehrwortiger Passphrasen
/// und Blockskalare sowie die Literale; maskiert wird die Vereinigung beider.
/// Ein Fall, den die Liste maskiert, bleibt so maskiert, was auch immer der
/// zweite Durchgang tut.
pub(super) fn redact_bytes(data: &[u8], patterns: &[PatternRule], literals: &[Regex]) -> Vec<u8> {
    let rules = patterns.iter().map(|r| (&r.regex, r.replacement));
    let spans = |text: &str| super::redactor_key_names::secret_spans(text, literals);
    // Issue #1605: escape sequences are handled in `terminal_escapes`.
    let text = super::terminal_escapes::redact_decoded(data, rules, &spans, REDACTED_PLACEHOLDER);
    absorb_fragments_next_to_placeholders(&text).into_bytes()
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
        Regex::new(r"[A-Za-z0-9+/.~-]*\[REDACTED\][A-Za-z0-9+/=._~-]*")
            .expect("eingebautes Platzhalter-Muster ist gültig")
    });
    if !text.contains(REDACTED_PLACEHOLDER) {
        return text.to_string();
    }
    absorb.replace_all(text, REDACTED_PLACEHOLDER).into_owned()
}
