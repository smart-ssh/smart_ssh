//! Längen-Cap für Inhalt, der an den optionalen Zweitmeinungs-Provider geht
//! (Spec 0043, Fund C) — sowohl die Daten-Risiko-Zweitmeinung (Spec 0026,
//! Abschnitt 3) als auch die Prompt-Injection-Fencing-Prüfung (Spec 0039,
//! Abschnitt 5.2) nutzen dieselbe "eine Infrastruktur" (s.
//! `app_shell::risk_second_opinion`-Doc-Kommentar), also auch denselben Cap.
//!
//! Reine Kürzungslogik hier in `core`, nicht in `app-shell` (Architektur-
//! Regel: `core` enthält die Domänenlogik, `app-shell` verdrahtet nur) —
//! `app_shell::risk_second_opinion::{fetch_second_opinion,
//! fetch_injection_check}` rufen [`truncate_for_second_opinion`] auf, bevor
//! sie den Provider aufrufen.

/// Default-Längen-Cap (Spec 0043, Abschnitt 4): die Zweitmeinung braucht nur
/// genug Kontext zur Einschätzung, nicht den vollen Output — reine Kosten-/
/// Timeout-Frage (Redaction läuft bereits davor, kein Secret-Leak-Risiko).
pub const DEFAULT_SECOND_OPINION_MAX_LEN: usize = 16 * 1024; // 16 KB

/// Kürzt `content`, falls es über `max_len` Bytes liegt: behalten werden die
/// ersten und die letzten `max_len / 2` Bytes (jeweils an einer UTF-8-
/// Zeichengrenze, nie mitten in einem Mehrbyte-Codepoint), dazwischen steht
/// ein Marker mit der Zahl der ausgelassenen Bytes. Das Ende gehört dazu,
/// weil ein Angreifer eingeschleuste Anweisungen sonst hinter 16 KiB
/// Füllmaterial verstecken könnte (Spec 0039, Abschnitt 5.2). Gibt zusätzlich
/// zurück, ob gekürzt wurde — der Aufrufer hängt bei `true` einen Hinweis an
/// den Zweitmeinungs-Prompt an (Spec 0043, Abschnitt 4). Inhalt bis `max_len`
/// bleibt unverändert.
///
/// Betrifft nur, was an die Zweitmeinung geht — die eigentliche Ausführung
/// und das regelbasierte Ergebnis bleiben unverändert. Die Zweitmeinung kann
/// nur eskalieren, nie abschwächen (Spec 0026/0039).
pub fn truncate_for_second_opinion(content: &str, max_len: usize) -> (String, bool) {
    if content.len() <= max_len {
        return (content.to_string(), false);
    }
    let mut head_end = max_len / 2;
    while head_end > 0 && !content.is_char_boundary(head_end) {
        head_end -= 1;
    }
    let mut tail_start = content.len() - (max_len - max_len / 2);
    while tail_start < content.len() && !content.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    let omitted = tail_start - head_end;
    (
        format!(
            "{}\n[... {omitted} bytes omitted ...]\n{}",
            &content[..head_end],
            &content[tail_start..]
        ),
        true,
    )
}

/// Kommando-Ausgabe für die Injection-Prüfung: stdout und stderr bekommen je
/// einen eigenen Anteil des Caps (jeweils Kopf + Ende wie bei
/// [`truncate_for_second_opinion`]), damit stderr nie hinter viel stdout
/// verschwindet. Ist ein Strom kürzer als seine Hälfte, überlässt er den
/// Rest dem anderen; ist einer leer, bekommt der andere den ganzen Cap.
/// Das Ergebnis hat das Format `stdout + "\n" + stderr`, wie es die
/// Prüfung bisher bekam.
pub fn truncate_streams_for_second_opinion(
    stdout: &str,
    stderr: &str,
    max_len: usize,
) -> (String, bool) {
    let half = max_len / 2;
    let (out_budget, err_budget) = if stdout.len() + stderr.len() <= max_len {
        (max_len, max_len)
    } else if stderr.len() <= half {
        (max_len - stderr.len(), max_len)
    } else if stdout.len() <= half {
        (max_len, max_len - stdout.len())
    } else {
        (half, half)
    };
    let (out, out_cut) = truncate_for_second_opinion(stdout, out_budget);
    let (err, err_cut) = truncate_for_second_opinion(stderr, err_budget);
    (format!("{out}\n{err}"), out_cut || err_cut)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_content_under_cap_is_unchanged() {
        let (truncated, was_truncated) = truncate_for_second_opinion("short", 100);
        assert_eq!(truncated, "short");
        assert!(!was_truncated);
    }

    #[test]
    fn test_content_over_cap_keeps_head_and_tail_with_omitted_marker() {
        let content = format!("{}{}{}", "H".repeat(50), "M".repeat(100), "T".repeat(50));
        let (truncated, was_truncated) = truncate_for_second_opinion(&content, 100);
        assert!(was_truncated);
        assert_eq!(
            truncated,
            format!(
                "{}\n[... 100 bytes omitted ...]\n{}",
                "H".repeat(50),
                "T".repeat(50)
            )
        );
    }

    /// Spec 0043: mehrbytige Zeichen an beiden Schnittstellen werden nie
    /// geteilt (alle Offsets 0..4 gegen die Grenzen).
    #[test]
    fn test_truncation_never_splits_a_multi_byte_utf8_character() {
        for pad in 0..4 {
            let content = format!("{}{}{}", "€".repeat(40), "A".repeat(pad), "€".repeat(40));
            for cap in [50, 51, 52, 53, 100] {
                let (truncated, was_truncated) = truncate_for_second_opinion(&content, cap);
                assert!(was_truncated);
                assert!(truncated.len() <= cap + 40);
                assert!(truncated.contains("bytes omitted"));
            }
        }
    }

    #[test]
    fn test_streams_stderr_is_checked_even_with_huge_stdout() {
        let stdout = "o".repeat(40 * 1024);
        let (text, cut) = truncate_streams_for_second_opinion(&stdout, &"e".repeat(200), 16 * 1024);
        assert!(cut);
        assert!(text.ends_with(&"e".repeat(200)));
        assert!(text.len() <= 16 * 1024 + 100);
    }

    #[test]
    fn test_streams_both_large_get_half_each() {
        let (text, _) = truncate_streams_for_second_opinion(
            &"o".repeat(40_000),
            &format!("{}END", "e".repeat(40_000)),
            1000,
        );
        assert!(text.contains("oooo"));
        assert!(text.ends_with("eeeEND"));
        assert!(text.len() < 1200);
    }

    #[test]
    fn test_streams_under_cap_are_joined_unchanged() {
        let (text, cut) = truncate_streams_for_second_opinion("out", "err", 100);
        assert_eq!(text, "out\nerr");
        assert!(!cut);
    }
}
