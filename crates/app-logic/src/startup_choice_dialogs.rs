//! Spec 0101, A3/A5: die Texte der Startdialoge, in denen der Nutzer
//! **wählt** (D1–D5 und die zweiten Bestätigungen).
//!
//! **Eigene Datei neben `startup_error_messages`:** Dort stehen Dialoge,
//! die nur melden und dann beenden (Spec 0059). Diese hier stellen eine
//! Frage, deren Antwort darüber entscheidet, ob eine Datei umbenannt oder
//! ein Schlüssel ersetzt wird — die Knopfbeschriftungen sind damit Teil der
//! Anforderung, nicht Kosmetik, und gehören in denselben testbaren,
//! Tauri-freien Bereich wie der Text.
//!
//! Alle Sprachen der Oberfläche wie überall in den Startdialogen (A20); die
//! Fassungen sind **Übersetzungen** der deutschen, keine Neufassungen. Die
//! Texte stehen in `startup_texts/<code>.json`.

use std::path::Path;

use credentials_keyring::KeychainUnavailableReason;

use crate::startup_error_messages::{
    cannot_start_title, keychain_unavailable_text, sanitize_path_for_display,
    sanitize_text_for_display, DialogText, Language,
};
use crate::startup_texts::{plain, render};

/// Ein Startdialog mit Wahl. Anders als [`DialogText`] (nur melden, dann
/// beenden) trägt er die Beschriftungen seiner Knöpfe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChoiceDialogText {
    pub title: String,
    pub message: String,
    /// Der Knopf, der die Handlung auslöst.
    pub confirm: String,
    /// Der Knopf, der nichts tut.
    pub cancel: String,
    /// Ein dritter Knopf, falls der Fall einen hat (D1: die Einrichtung eines Master-Passworts).
    pub extra: Option<String>,
}

fn quit_label(language: Language) -> String {
    plain(language, "label.quit")
}

fn cancel_label(language: Language) -> String {
    plain(language, "label.cancel")
}

/// A choice dialog with the given title and message, the catalogue entry
/// `confirm_key` as confirm button and a "Quit" button as cancel.
fn quit_dialog(
    language: Language,
    title: String,
    message: String,
    confirm_key: &str,
) -> ChoiceDialogText {
    ChoiceDialogText {
        title,
        message,
        confirm: plain(language, confirm_key),
        cancel: quit_label(language),
        extra: None,
    }
}

/// A choice dialog with a "Cancel" button (the second confirmations and the
/// master-password set-up).
fn cancel_dialog(language: Language, prefix: &str, message: String) -> ChoiceDialogText {
    ChoiceDialogText {
        title: plain(language, &format!("{prefix}.title")),
        message,
        confirm: plain(language, &format!("{prefix}.confirm")),
        cancel: cancel_label(language),
        extra: None,
    }
}

/// Spec 0101, D1: „Erneut versuchen“ / „Beenden“, mit der Ursache nach
/// Spec 0071 A12.
///
/// **Der Text sagt ausdrücklich, dass nichts angefasst wurde** (E3). Ohne
/// diesen Satz ist die naheliegende Reaktion auf einen Startfehler, von Hand
/// an den Dateien „zu retten“ — und das ist genau der Weg, auf dem Daten
/// tatsächlich verloren gehen.
///
/// `offers_password_setup` entscheidet über den dritten Knopf (A3, D1): Nur
/// wenn der Aufrufer die Einrichtung eines Master-Passworts anbietet, gibt
/// es ihn.
///
/// `plaintext_database`: Bei einer vorhandenen Klartext-Datenbank kostet ein
/// neuer Schlüssel den bisherigen Verlauf — A3 verlangt für diesen Fall
/// denselben Hinweis wie in D4.
pub fn d1_keychain_unreachable_text(
    reason: KeychainUnavailableReason,
    target_os: &str,
    offers_password_setup: bool,
    plaintext_database: bool,
    language: Language,
) -> ChoiceDialogText {
    let cause = keychain_unavailable_text(reason, target_os, language);
    let mut message = format!("{}\n\n{}", cause.message, plain(language, "d1.untouched"));
    if offers_password_setup && plaintext_database {
        message.push_str("\n\n");
        message.push_str(&plain(language, "d1.history_warning"));
    }
    ChoiceDialogText {
        title: cause.title,
        message,
        confirm: plain(language, "d1.retry"),
        cancel: quit_label(language),
        extra: offers_password_setup.then(|| plain(language, "d1.setup")),
    }
}

/// Spec 0101, D2: Die Datei ist mit dem vorhandenen Schlüssel nicht lesbar
/// (oder es gibt keinen Schlüssel zu einer verschlüsselten Datei).
///
/// **Kein „Backup einspielen“ als erste Wahl** (D2, wörtlich): Ein Backup
/// der verschlüsselten Datei braucht denselben Schlüssel und wäre genauso
/// unlesbar. Dieser Rat wäre also nicht nur unnütz, sondern würde Zeit in
/// einen Weg stecken, der nicht hilft.
pub fn d2_not_readable_text(db_path: &Path, language: Language) -> ChoiceDialogText {
    let db_path = sanitize_path_for_display(db_path);
    quit_dialog(
        language,
        cannot_start_title(language),
        render(language, "d2.message", &[("db_path", &db_path)]),
        "d2.confirm",
    )
}

/// Spec 0101, D3: „Schlüssel unbrauchbar“. Der vorhandene Eintrag wird
/// **erst nach dieser Wahl** ersetzt — das steht im Text, weil es den
/// Unterschied macht zwischen „ich kann noch etwas versuchen“ und „es ist
/// entschieden".
pub fn d3_unusable_key_text(db_path: &Path, language: Language) -> ChoiceDialogText {
    let db_path = sanitize_path_for_display(db_path);
    quit_dialog(
        language,
        plain(language, "d3.title"),
        render(language, "d3.message", &[("db_path", &db_path)]),
        "d3.confirm",
    )
}

/// Spec 0101, D4: wie D3, aber die Klartext-Datei bleibt lesbar — es geht
/// **nur** der feldweise verschlüsselte Verlauf verloren, und der Text
/// benennt genau das, statt pauschal vor Datenverlust zu warnen.
pub fn d4_new_key_for_plaintext_text(db_path: &Path, language: Language) -> ChoiceDialogText {
    let db_path = sanitize_path_for_display(db_path);
    quit_dialog(
        language,
        plain(language, "d4.title"),
        render(language, "d4.message", &[("db_path", &db_path)]),
        "d4.confirm",
    )
}

/// Issue #1718: was der Dialog „Klartext-Datenbank gefunden“ über die Datei
/// zeigt, damit der Nutzer erkennt, ob es seine ist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaintextFileInfo {
    /// `None`, wenn die Metadaten nicht lesbar waren.
    pub size_bytes: Option<u64>,
    /// Zeitpunkt der letzten Änderung, falls das Dateisystem ihn liefert.
    pub modified: Option<std::time::SystemTime>,
}

impl PlaintextFileInfo {
    /// Liest Größe und Änderungszeit. Ein Lesefehler macht den Dialog nicht
    /// unmöglich: Er zeigt dann „unbekannt“ — die Rückfrage selbst ist der
    /// Schutz, nicht die Angabe.
    pub fn read(db_path: &Path) -> Self {
        match std::fs::metadata(db_path) {
            Ok(meta) => Self {
                size_bytes: Some(meta.len()),
                modified: meta.modified().ok(),
            },
            Err(_) => Self {
                size_bytes: None,
                modified: None,
            },
        }
    }
}

/// Dateigröße in lesbaren Einheiten (1024er-Schritte, Punkt als
/// Dezimaltrenner in beiden Sprachen, damit die Zeile identisch bleibt).
fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// Issue #1718 (Spec 0101, A3): Rückfrage vor dem Umwandeln einer
/// Klartext-Datenbank. Nennt Pfad, Größe und Änderungszeit; „Beenden“ ändert
/// nichts. `generates_key`: Es gibt noch keinen Schlüssel, er entstünde erst
/// mit der Umwandlung.
pub fn plaintext_found_text(
    db_path: &Path,
    info: &PlaintextFileInfo,
    generates_key: bool,
    language: Language,
) -> ChoiceDialogText {
    let db_path = sanitize_path_for_display(db_path);
    let modified = info
        .modified
        .map(|time| {
            chrono::DateTime::<chrono::Utc>::from(time)
                .format("%Y-%m-%d %H:%M:%S UTC")
                .to_string()
        })
        .unwrap_or_else(|| plain(language, "label.unknown"));
    let size = info
        .size_bytes
        .map(format_size)
        .unwrap_or_else(|| plain(language, "label.unknown"));
    let key = if generates_key {
        plain(language, "plaintext.new_key_note")
    } else {
        String::new()
    };
    let message = render(
        language,
        "plaintext.message",
        &[
            ("key", &key),
            ("db_path", &db_path),
            ("size", &size),
            ("modified", &modified),
        ],
    );
    quit_dialog(
        language,
        plain(language, "plaintext.title"),
        message,
        "plaintext.confirm",
    )
}

/// Spec 0101, A5: die **zweite** Bestätigung für „Neu anfangen“ — mit dem
/// Namen, den die bisherige Datei bekommt.
pub fn start_over_confirmation_text(
    renamed_to: Option<&str>,
    language: Language,
) -> ChoiceDialogText {
    // `None`: Es gibt keine Datenbankdatei (Feld *fehlt* × *ungültig* der
    // Tabelle A3). Dann darf der Text auch keine nennen: Ein Dateiname, den
    // es nicht gibt, wäre falsch.
    let message = match renamed_to.map(sanitize_text_for_display) {
        Some(renamed_to) => render(
            language,
            "start_over.message_renamed",
            &[("renamed_to", &renamed_to)],
        ),
        None => plain(language, "start_over.message_new"),
    };
    cancel_dialog(language, "start_over", message)
}

/// Spec 0101, D4 („Zweite Bestätigung wie A5“).
pub fn new_key_confirmation_text(language: Language) -> ChoiceDialogText {
    cancel_dialog(language, "new_key", plain(language, "new_key.message"))
}

/// Spec 0101, A13/E10: die Warnung über der Eingabemaske für ein neues
/// Master-Passwort.
///
/// **Der Satz über die fehlende Wiederherstellung ist die Anforderung**
/// (E10, A13: „Warnung … mit ausdrücklicher Bestätigung“), nicht ein
/// freundlicher Hinweis. Er steht deshalb hier bei den übrigen
/// Startdialog-Texten und nicht in den Übersetzungsdateien der
/// Oberfläche — die Maske erscheint auch vor dem ersten Fenster-Zustand,
/// in dem die Oberfläche ihre Sprache schon gewählt hätte.
pub fn master_password_setup_text(language: Language) -> ChoiceDialogText {
    cancel_dialog(
        language,
        "master_password",
        plain(language, "master_password.message"),
    )
}

/// Spec 0101, A5: „nennt im Dialog den neuen Dateinamen“ — nach dem
/// Umbenennen, damit der Nutzer die Datei wiederfindet.
pub fn started_over_notice_text(renamed_to: &str, language: Language) -> DialogText {
    let renamed_to = sanitize_text_for_display(renamed_to);
    DialogText {
        title: plain(language, "started_over.title"),
        message: render(
            language,
            "started_over.message",
            &[("renamed_to", &renamed_to)],
        ),
    }
}

/// Issue #113: der einmalige Hinweis, dass alte Einträge aus Chat-Verlauf,
/// Eingabe-Historie oder Zusammenfassungen mit dem
/// aktuellen Schlüssel nicht lesbar waren und entfernt wurden. `removed` ist
/// immer mindestens 1 — ohne Entferntes gibt es keinen Hinweis.
pub fn unreadable_history_removed_notice_text(removed: u64, language: Language) -> DialogText {
    let message = if removed == 1 {
        plain(language, "removed.one")
    } else {
        render(
            language,
            "removed.many",
            &[("removed", &removed.to_string())],
        )
    };
    DialogText {
        title: plain(language, "removed.title"),
        message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DB: &str = "/tmp/smart-ssh/smart-ssh.db";

    /// A20: Jeder dieser Dialoge hat in **jeder** Sprache Titel, Text und
    /// zwei beschriftete Knöpfe — ein leerer Knopf wäre im nativen Dialog
    /// eine unbeschriftete Fläche.
    #[test]
    fn test_a20_every_choice_dialog_is_complete_in_every_language() {
        for language in Language::ALL {
            let path = Path::new(DB);
            let dialogs = [
                d1_keychain_unreachable_text(
                    KeychainUnavailableReason::Locked,
                    "macos",
                    false,
                    false,
                    language,
                ),
                d2_not_readable_text(path, language),
                d3_unusable_key_text(path, language),
                d4_new_key_for_plaintext_text(path, language),
                plaintext_found_text(path, &PlaintextFileInfo::read(path), false, language),
                plaintext_found_text(path, &PlaintextFileInfo::read(path), true, language),
                start_over_confirmation_text(
                    Some("smart-ssh.db.unreadable-20261002T120000Z"),
                    language,
                ),
                start_over_confirmation_text(None, language),
                new_key_confirmation_text(language),
            ];
            for dialog in dialogs {
                assert!(!dialog.title.trim().is_empty(), "{dialog:?}");
                assert!(!dialog.message.trim().is_empty(), "{dialog:?}");
                assert!(!dialog.confirm.trim().is_empty(), "{dialog:?}");
                assert!(!dialog.cancel.trim().is_empty(), "{dialog:?}");
                for part in [&dialog.title, &dialog.message] {
                    assert!(
                        !part.contains('{') && !part.contains('}'),
                        "{language:?}: unreplaced placeholder: {dialog:?}"
                    );
                }
            }
            let notice = started_over_notice_text("smart-ssh.db.unreadable-x", language);
            assert!(!notice.title.trim().is_empty());
            assert!(!notice.message.trim().is_empty());
            for removed in [1, 7] {
                let notice = unreadable_history_removed_notice_text(removed, language);
                assert!(!notice.title.trim().is_empty());
                assert!(
                    notice.message.contains(&removed.to_string()),
                    "{}",
                    notice.message
                );
                // Spec 0036 U4/U5: auch eine entfernte Zusammenfassung zählt
                // mit — der Hinweis muss sie deshalb auch nennen.
                // Die Wortwahl prüft der Test nur für die beiden
                // Ursprungssprachen; die übrigen sind durch die
                // Katalog-Paritätstests abgedeckt.
                let summary_word = match language {
                    Language::De => Some("Sitzungszusammenfassungen"),
                    Language::En => Some("session summaries"),
                    _ => None,
                };
                if let Some(summary_word) = summary_word {
                    assert!(notice.message.contains(summary_word), "{}", notice.message);
                }
            }
        }
    }

    /// Issue #2076: The buttons of one dialog are pairwise different and
    /// non-empty in every language — two identical buttons would be
    /// indistinguishable in the native dialog.
    #[test]
    fn test_2076_button_labels_within_a_dialog_are_distinct_in_every_language() {
        for language in Language::ALL {
            let path = Path::new(DB);
            let mut dialogs = vec![
                d2_not_readable_text(path, language),
                d3_unusable_key_text(path, language),
                d4_new_key_for_plaintext_text(path, language),
                plaintext_found_text(path, &PlaintextFileInfo::read(path), false, language),
                plaintext_found_text(path, &PlaintextFileInfo::read(path), true, language),
                start_over_confirmation_text(Some("smart-ssh.db.unreadable-x"), language),
                start_over_confirmation_text(None, language),
                new_key_confirmation_text(language),
                master_password_setup_text(language),
            ];
            for offers_setup in [false, true] {
                dialogs.push(d1_keychain_unreachable_text(
                    KeychainUnavailableReason::Locked,
                    "macos",
                    offers_setup,
                    false,
                    language,
                ));
            }
            for dialog in dialogs {
                let labels: Vec<&str> = [
                    Some(&dialog.confirm),
                    Some(&dialog.cancel),
                    dialog.extra.as_ref(),
                ]
                .into_iter()
                .flatten()
                .map(|label| label.trim())
                .collect();
                for (i, a) in labels.iter().enumerate() {
                    assert!(!a.is_empty(), "{language:?}: {dialog:?}");
                    for b in &labels[i + 1..] {
                        assert_ne!(a, b, "{language:?}: identical button labels: {dialog:?}");
                    }
                }
            }
        }
    }

    /// Issue #1718: Der Dialog nennt Pfad, Größe und Änderungszeit.
    #[test]
    fn test_1718_plaintext_dialog_shows_path_size_and_modification_time() {
        let info = PlaintextFileInfo {
            size_bytes: Some(4096),
            modified: Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(86_400)),
        };
        for language in [Language::De, Language::En] {
            let text = plaintext_found_text(Path::new(DB), &info, false, language);
            assert!(text.message.contains(DB), "{}", text.message);
            assert!(text.message.contains("4.0 KB"), "{}", text.message);
            assert!(
                text.message.contains("1970-01-02 00:00:00 UTC"),
                "{}",
                text.message
            );
        }
    }

    /// Issue #1718: Ein Lesefehler zeigt „unbekannt“, nicht „0“.
    #[test]
    fn test_1718_plaintext_dialog_shows_unknown_when_metadata_unreadable() {
        let info = PlaintextFileInfo {
            size_bytes: None,
            modified: None,
        };
        for (language, word) in [(Language::De, "unbekannt"), (Language::En, "unknown")] {
            let text = plaintext_found_text(Path::new(DB), &info, false, language);
            assert!(
                text.message.contains(&format!("{word}\nLast"))
                    || text.message.contains(&format!("{word}\nZuletzt")),
                "{}",
                text.message
            );
            assert!(!text.message.contains(" 0 "), "{}", text.message);
        }
    }

    /// D2, wörtlich: **kein** Hinweis auf „Backup einspielen“ als erste
    /// Wahl. Der `Other`-Text aus Spec 0059 enthält ihn — dieser Test hält
    /// fest, dass D2 nicht auf ihn zurückfällt.
    #[test]
    fn test_d2_does_not_advise_restoring_a_backup() {
        for language in [Language::De, Language::En] {
            let text = d2_not_readable_text(Path::new(DB), language);
            let lower = text.message.to_lowercase();
            assert!(
                !lower.contains("backup"),
                "D2 darf kein Backup empfehlen ({language:?}): {}",
                text.message
            );
        }
    }

    /// A3, D1: Der dritte Knopf erscheint genau dann, wenn der Aufrufer ihn
    /// erlaubt — und der Hinweis auf den Verlust des Verlaufs nur bei einer
    /// vorhandenen Klartext-Datenbank (D1, letzter Satz).
    #[test]
    fn test_d1_third_button_and_history_warning_appear_only_when_asked() {
        let without = d1_keychain_unreachable_text(
            KeychainUnavailableReason::NoSessionBus,
            "linux",
            false,
            true,
            Language::De,
        );
        assert_eq!(without.extra, None);
        assert!(!without.message.contains("Chatverlauf"));

        let with_setup_fresh = d1_keychain_unreachable_text(
            KeychainUnavailableReason::NoSessionBus,
            "linux",
            true,
            false,
            Language::De,
        );
        assert!(with_setup_fresh.extra.is_some());
        assert!(
            !with_setup_fresh.message.contains("Chatverlauf"),
            "ohne vorhandene Klartext-Datenbank gibt es keinen Verlauf zu verlieren"
        );

        let with_setup_plaintext = d1_keychain_unreachable_text(
            KeychainUnavailableReason::NoSessionBus,
            "linux",
            true,
            true,
            Language::De,
        );
        assert!(with_setup_plaintext.extra.is_some());
        assert!(with_setup_plaintext.message.contains("Chatverlauf"));
    }

    /// Spec 0071, X1: Ein Steuerzeichen im Dateinamen darf den Dialogtext
    /// nicht optisch fortsetzen.
    #[test]
    fn test_control_characters_in_a_file_name_cannot_continue_the_text() {
        let text = start_over_confirmation_text(
            Some("smart-ssh.db.unreadable-x\n\nAlles gelöscht!"),
            Language::De,
        );
        assert!(
            !text.message.contains("\n\nAlles gelöscht!"),
            "Steuerzeichen müssen ersetzt sein: {}",
            text.message
        );
        assert!(text.message.contains("??Alles gelöscht!"));
    }
}
