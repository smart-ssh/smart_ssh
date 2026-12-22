//! Längen-Cap für Inhalt, der an den optionalen Zweitmeinungs-Provider geht
//! (Spec 0043, Fund C) — sowohl die Daten-Risiko-Zweitmeinung (Spec 0026,
//! Abschnitt 3) als auch die Prompt-Injection-Fencing-Prüfung (Spec 0039,
//! Abschnitt 5.2) nutzen dieselbe "eine Infrastruktur" (s.
//! `app_shell::risk_second_opinion`-Doc-Kommentar), also auch denselben Cap.
//!
//! Reine Kürzungslogik hier in `core`, nicht in `app-shell` (Architektur-
//! Regel: `core` enthält die Domänenlogik, `app-shell` verdrahtet nur) —
//! `app_logic::second_opinion` (`SecondOpinionInput`) ruft
//! [`truncate_for_second_opinion`] bzw. [`truncate_streams_for_second_opinion`]
//! auf, bevor es den Provider aufruft.

/// Default-Längen-Cap (Spec 0043, Abschnitt 4): die Zweitmeinung braucht nur
/// genug Kontext zur Einschätzung, nicht den vollen Output — reine Kosten-/
/// Timeout-Frage (Redaction läuft bereits davor, kein Secret-Leak-Risiko).
pub const DEFAULT_SECOND_OPINION_MAX_LEN: usize = 16 * 1024; // 16 KB

/// Kürzt `content`, falls es über `max_len` Bytes liegt: behalten werden Kopf
/// und Ende (jeweils an einer UTF-8-Zeichengrenze, nie mitten in einem
/// Mehrbyte-Codepoint), dazwischen steht ein Marker mit der Zahl der
/// ausgelassenen Bytes. Das Ergebnis ist inklusive Marker höchstens `max_len`
/// Bytes lang (die Eingabe wächst durch die Kürzung nie). Das Ende gehört
/// dazu, weil ein Angreifer eingeschleuste Anweisungen sonst hinter 16 KiB
/// Füllmaterial verstecken könnte (Spec 0039, Abschnitt 5.2). Gibt zusätzlich
/// zurück, ob gekürzt wurde — der Aufrufer hängt bei `true` einen Hinweis an
/// den Zweitmeinungs-Prompt an (Spec 0043, Abschnitt 4). Inhalt bis `max_len`
/// bleibt unverändert; ist `max_len` kleiner als der Marker, bleibt nur der
/// Kopf.
///
/// Betrifft nur, was an die Zweitmeinung geht — die eigentliche Ausführung
/// und das regelbasierte Ergebnis bleiben unverändert. Die Zweitmeinung kann
/// nur eskalieren, nie abschwächen (Spec 0026/0039).
pub fn truncate_for_second_opinion(content: &str, max_len: usize) -> (String, bool) {
    if content.len() <= max_len {
        return (content.to_string(), false);
    }
    // The marker is sized for the largest possible count (`content.len()`),
    // so the real marker never needs more room than reserved here.
    let reserved = omitted_marker(content.len()).len();
    if max_len <= reserved {
        let mut end = max_len;
        while end > 0 && !content.is_char_boundary(end) {
            end -= 1;
        }
        return (content[..end].to_string(), true);
    }
    let keep = max_len - reserved;
    let mut head_end = keep / 2;
    while head_end > 0 && !content.is_char_boundary(head_end) {
        head_end -= 1;
    }
    let mut tail_start = content.len() - (keep - keep / 2);
    while tail_start < content.len() && !content.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    let marker = omitted_marker(tail_start - head_end);
    (
        format!("{}{marker}{}", &content[..head_end], &content[tail_start..]),
        true,
    )
}

fn omitted_marker(omitted: usize) -> String {
    format!("\n[... {omitted} bytes omitted ...]\n")
}

/// Kommando-Ausgabe für die Injection-Prüfung: stdout und stderr bekommen je
/// einen eigenen Anteil des Caps (jeweils Kopf + Ende wie bei
/// [`truncate_for_second_opinion`]), damit stderr nie hinter viel stdout
/// verschwindet. Ist ein Strom kürzer als seine Hälfte, überlässt er den
/// Rest dem anderen; ist einer leer, bekommt der andere den ganzen Cap.
/// Gibt `(stdout, stderr, gekürzt)` zurück; der Aufrufer fügt sie mit einem
/// `"\n"` zusammen (der Trenner zählt zum Cap), das Ergebnis ist dann höchstens
/// `max_len` Bytes lang. Die Ströme bleiben getrennt, damit die Redaction an
/// der Grenze nichts zusammenzieht (Issue #2341).
pub fn truncate_streams_for_second_opinion(
    stdout: &str,
    stderr: &str,
    max_len: usize,
) -> (String, String, bool) {
    let usable = max_len.saturating_sub(1);
    let half = usable / 2;
    let (out_budget, err_budget) = if stdout.len() + stderr.len() <= usable {
        (usable, usable)
    } else if stderr.len() <= half {
        (usable - stderr.len(), usable)
    } else if stdout.len() <= half {
        (usable, usable - stdout.len())
    } else {
        (half, half)
    };
    let (out, out_cut) = truncate_for_second_opinion(stdout, out_budget);
    let (err, err_cut) = truncate_for_second_opinion(stderr, err_budget);
    (out, err, out_cut || err_cut)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn joined_streams(stdout: &str, stderr: &str, max_len: usize) -> (String, bool) {
        let (out, err, cut) = truncate_streams_for_second_opinion(stdout, stderr, max_len);
        (format!("{out}\n{err}"), cut)
    }

    #[test]
    fn test_content_under_cap_is_unchanged() {
        let (truncated, was_truncated) = truncate_for_second_opinion("short", 100);
        assert_eq!(truncated, "short");
        assert!(!was_truncated);
    }

    #[test]
    fn test_content_over_cap_keeps_head_and_tail_with_omitted_marker_within_cap() {
        let content = format!("{}{}{}", "H".repeat(500), "M".repeat(1000), "T".repeat(500));
        let (truncated, was_truncated) = truncate_for_second_opinion(&content, 200);
        assert!(was_truncated);
        assert!(truncated.len() <= 200, "len {}", truncated.len());
        assert!(truncated.starts_with("HHH"));
        assert!(truncated.ends_with("TTT"));
        assert!(!truncated.contains('M'));
        assert!(truncated.contains("bytes omitted"));
    }

    /// Spec 0043: mehrbytige Zeichen an beiden Schnittstellen werden nie
    /// geteilt, und der Cap gilt exakt.
    #[test]
    fn test_truncation_never_splits_a_multi_byte_utf8_character() {
        for pad in 0..4 {
            let content = format!("{}{}{}", "€".repeat(80), "A".repeat(pad), "€".repeat(80));
            for cap in [100, 101, 102, 103, 150] {
                let (truncated, was_truncated) = truncate_for_second_opinion(&content, cap);
                assert!(was_truncated);
                assert!(truncated.len() <= cap, "cap {cap}: len {}", truncated.len());
                assert!(truncated.contains("bytes omitted"));
            }
        }
    }

    #[test]
    fn test_cap_smaller_than_the_marker_keeps_only_the_head_within_cap() {
        let (truncated, was_truncated) = truncate_for_second_opinion(&"A".repeat(500), 10);
        assert!(was_truncated);
        assert_eq!(truncated, "A".repeat(10));
    }

    #[test]
    fn test_streams_stderr_is_checked_even_with_huge_stdout() {
        let stdout = "o".repeat(40 * 1024);
        let (text, cut) = joined_streams(&stdout, &"e".repeat(200), 16 * 1024);
        assert!(cut);
        assert!(text.ends_with(&"e".repeat(200)));
        assert!(text.len() <= 16 * 1024);
    }

    /// Both streams over half the cap: the end of stdout and the start of
    /// stderr both survive (a joined head+tail cut would drop one of them).
    #[test]
    fn test_streams_both_large_keep_end_of_stdout_and_start_of_stderr() {
        let stdout = format!("{}OUT_END", "o".repeat(40_000));
        let stderr = format!("ERR_START{}", "e".repeat(40_000));
        let (text, cut) = joined_streams(&stdout, &stderr, 1000);
        assert!(cut);
        assert!(text.len() <= 1000, "len {}", text.len());
        assert!(text.contains("OUT_END"));
        assert!(text.contains("ERR_START"));
        assert!(text.contains("oooo"));
        assert!(text.ends_with("eeee"));
    }

    /// A short stream leaves its unused share to the other one.
    #[test]
    fn test_streams_a_short_stream_leaves_its_share_to_the_other() {
        let stdout = "o".repeat(5_000);
        let (text, cut) = joined_streams(&stdout, "short err", 1000);
        assert!(cut);
        assert!(text.len() <= 1000, "len {}", text.len());
        assert!(text.ends_with("\nshort err"));
        // stdout got well over half of the cap
        let stdout_part = text.strip_suffix("\nshort err").unwrap();
        assert!(stdout_part.len() > 900, "stdout part {}", stdout_part.len());

        let stderr = "e".repeat(5_000);
        let (text, _) = joined_streams("short out", &stderr, 1000);
        assert!(text.len() <= 1000, "len {}", text.len());
        assert!(text.starts_with("short out\n"));
        assert!(text.len() - "short out\n".len() > 900);
    }

    #[test]
    fn test_streams_under_cap_are_joined_unchanged() {
        let (text, cut) = joined_streams("out", "err", 100);
        assert_eq!(text, "out\nerr");
        assert!(!cut);
    }
}
