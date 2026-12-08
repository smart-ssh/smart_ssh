//! Start-up dialog texts for a host-key store that cannot be loaded: the old
//! file (Spec 0059) and the database (Issue #1719).

use std::path::Path;

use super::{cannot_start_title, sanitize_path_for_display, DialogText, Language};

/// Nicht einer der vier in Spec 0059 namentlich benannten Fälle, aber auf
/// demselben kritischen Pfad und derselben Fehlerklasse wie Fall 4
/// (Datenverzeichnis-Zugriffsproblem) — `DatabaseHostKeyStore::load` teilt
/// sich dasselbe Datenverzeichnis wie die SQLite-Datenbank (s.
/// `app_shell::run`) und hatte vor diesem Schritt ein eigenes, unbehandeltes
/// `.expect(...)`. Mit demselben Mechanismus geschlossen, statt eines
/// bekannten, dokumentierten Panics direkt neben den vier behobenen
/// Fällen.
///
/// Spec 0071, A11b/T11c: Die englische Fassung trägt die Sicherheitswarnung
/// **ebenso ausdrücklich** wie die deutsche. Dieser Text steht auf einem
/// Pfad, an dem ein Nutzer die gesamte TOFU-Pinning-Historie wegwirft; eine
/// abgeschwächte Übersetzung wäre hier kein Schönheitsfehler, sondern ein
/// Sicherheitsfehler.
pub fn legacy_host_key_file_failure_text(path: &Path, language: Language) -> DialogText {
    let path = sanitize_path_for_display(path);
    let message = match language {
        Language::De => format!(
            "Der Host-Key-Speicher von Smart SSH konnte nicht geladen werden (Datei \
             beschädigt oder Zugriffsproblem).\n\n\
             Bitte die Zugriffsrechte für dieses Verzeichnis prüfen. Ist die Datei \
             beschädigt, kann sie gelöscht werden — bereits bekannte Server-Fingerabdrücke \
             müssen dann beim nächsten Verbindungsaufbau erneut bestätigt werden. \
             Achtung: eine erneute Erstbestätigung bietet KEINEN Schutz vor einem seither \
             untergeschobenen Server — prüfe unbekannte Fingerabdrücke nach dem Löschen \
             gegen eine vertrauenswürdige Quelle (z. B. beim Serverbetreiber nachfragen), \
             statt sie blind zu bestätigen.\n\n\
             Datenpfad: {path}"
        ),
        Language::En => format!(
            "Smart SSH's host-key store could not be loaded (file damaged or access \
             problem).\n\n\
             Please check the access permissions for this directory. If the file is \
             damaged it can be deleted — already known server fingerprints then have to be \
             confirmed again on the next connection. Careful: confirming again offers NO \
             protection against a server that was swapped out in the meantime — after \
             deleting, check unknown fingerprints against a trustworthy source (for example \
             by asking the server operator) instead of confirming them blindly.\n\n\
             Data path: {path}"
        ),
    };
    DialogText {
        title: cannot_start_title(language).to_string(),
        message,
    }
}

/// Issue #1719 (Spec 0101, A12.1): the trusted host keys live in the encrypted
/// database and reading or writing them failed. Unlike
/// [`legacy_host_key_file_failure_text`] there is no file to check or delete, so
/// the text names neither a file nor suggests deleting anything: the
/// fingerprints are still in the database and are not lost.
pub fn host_key_database_failure_text(db_path: &Path, language: Language) -> DialogText {
    let path = sanitize_path_for_display(db_path);
    let message = match language {
        Language::De => format!(
            "Die bekannten Server-Fingerabdrücke von Smart SSH konnten nicht aus der \
             verschlüsselten Datenbank gelesen werden.\n\n\
             Es wurde nichts gelöscht oder verändert. Prüfe, ob das Datenverzeichnis \
             erreichbar ist und genug Speicherplatz hat, und starte Smart SSH erneut. \
             Kommt derselbe Fehler wieder, nennt das Log die genaue Ursache; ein \
             Backup lässt sich über „Neu anfangen“ einspielen.\n\n\
             Datenpfad: {path}"
        ),
        Language::En => format!(
            "Smart SSH could not read its known server fingerprints from the encrypted \
             database.\n\n\
             Nothing was deleted or changed. Check that the data directory is reachable \
             and has enough free space, then start Smart SSH again. If the same error \
             comes back, the log names the exact cause; a backup can be restored through \
             \"Start over\".\n\n\
             Data path: {path}"
        ),
    };
    DialogText {
        title: cannot_start_title(language).to_string(),
        message,
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use persistence_sqlite::ConnectFailureKind;

    /// Issue #1719: a database failure names no file to delete and does not
    /// suggest deleting anything; the file text keeps its advice.
    #[test]
    fn test_1719_host_key_database_failure_text_has_no_file_advice() {
        let db = Path::new("/tmp/test/smart-ssh.db");
        for language in [Language::De, Language::En] {
            let text = host_key_database_failure_text(db, language);
            assert!(!text.message.contains("host_keys.json"), "{language:?}");
            assert!(!text.message.contains("gelöscht werden"), "{language:?}");
            assert!(!text.message.contains("can be deleted"), "{language:?}");
            assert!(text.message.contains("smart-ssh.db"), "{language:?}");
            let by_kind = db_connect_failure_text(
                &ConnectFailureKind::HostKeyDatabaseFailed,
                db,
                Path::new("/tmp/test/logs"),
                language,
            );
            assert_eq!(by_kind.message, text.message, "{language:?}");
            let file =
                legacy_host_key_file_failure_text(Path::new("/tmp/test/host_keys.json"), language);
            assert!(file.message.contains("host_keys.json"));
        }
    }

    /// spec-reviewer Lauf 4, Fund 9: Der Fehler zum Host-Key-Speicher nennt
    /// **dessen** Pfad, nicht den der Datenbank.
    ///
    /// Vorher nannte der Dialog den Datenbankpfad, obwohl er zum Löschen
    /// einer **anderen** Datei rät — „Ist die Datei beschädigt, kann sie
    /// gelöscht werden" hätte damit auf die Datenbank gezeigt.
    ///
    /// Geprüft wird außerdem, dass **beide** Sprachen durch dieselbe Stelle
    /// gehen und denselben Text wie der direkte Aufruf liefern: Der deutsche
    /// Weg nahm vorher nur `.message` aus einer zweiten Aufrufstelle. (Der
    /// Titel war dabei schon in beiden Fällen derselbe —
    /// `legacy_host_key_file_failure_text` nutzt selbst `cannot_start_title`.
    /// Insofern war nur der Pfad ein echter Fehler.)
    #[test]
    fn test_the_host_key_store_failure_names_its_own_file_in_both_languages() {
        // Der Pfad im Text ist ein echter Plattformpfad (`legacy_host_keys_path`
        // hängt mit `Path::join` an, auf Windows also mit `\\`). Die
        // Erwartung wird deshalb genauso gebaut — auf Linux/macOS ergibt das
        // wörtlich `/tmp/test/host_keys.json` wie bisher (Issue #4).
        let expected_host_keys = Path::new("/tmp/test").join("host_keys.json");
        let expected_display = expected_host_keys.display().to_string();
        for language in [Language::De, Language::En] {
            let text = db_connect_failure_text(
                &ConnectFailureKind::LegacyHostKeyFileUnreadable,
                Path::new("/tmp/test/smart-ssh.db"),
                Path::new("/tmp/test/logs"),
                language,
            );
            assert!(
                text.message.contains(&expected_display),
                "{language:?}: der Text muss die Datei nennen, die nicht zu laden war: {}",
                text.message
            );
            assert!(
                !text.message.contains("smart-ssh.db"),
                "{language:?}: der Dialog rät zum Löschen — er darf dabei nicht die \
                 Datenbank nennen: {}",
                text.message
            );
            let direct = legacy_host_key_file_failure_text(&expected_host_keys, language);
            assert_eq!(text.title, direct.title, "{language:?}");
            assert_eq!(
                text.message, direct.message,
                "{language:?}: beide Sprachen müssen durch dieselbe Stelle gehen"
            );
        }
    }

    /// Fund 9: Die Regel „`host_keys.json` neben der Datenbank" steht an
    /// einer Stelle — `app_shell::run` lädt denselben Pfad, den der
    /// Fehlertext nennt.
    #[test]
    fn test_the_host_key_store_lives_next_to_the_database() {
        assert_eq!(
            legacy_host_keys_path(Path::new("/tmp/test/smart-ssh.db")),
            Path::new("/tmp/test/host_keys.json")
        );
    }

    #[test]
    fn test_host_key_store_failure_message_mentions_the_path() {
        for language in [Language::De, Language::En] {
            let text =
                legacy_host_key_file_failure_text(Path::new("/tmp/test/host_keys.json"), language);
            assert!(text.message.contains("/tmp/test/host_keys.json"));
        }
    }

    /// spec-reviewer-Fund: das Löschen einer beschädigten Host-Key-Datei
    /// wirft die gesamte TOFU-Pinning-Historie weg — der Text muss das
    /// nicht nur technisch erwähnen, sondern als Risiko kennzeichnen,
    /// sonst wirkt ein anschließender MITM-Server wie ein harmloser "neuer
    /// Server, bitte bestätigen".
    #[test]
    fn test_host_key_store_failure_message_warns_about_deleting_the_file() {
        let text =
            legacy_host_key_file_failure_text(Path::new("/tmp/test/host_keys.json"), Language::De);
        assert!(
            text.message.to_lowercase().contains("kein")
                && text.message.to_lowercase().contains("schutz"),
            "muss ausdrücklich sagen, dass Löschen KEINEN Schutz vor einem untergeschobenen \
             Server bietet: {}",
            text.message
        );
    }

    /// Spec 0071, T11c: Die englische Fassung trägt dieselbe Warnung — und
    /// zwar ebenso ausdrücklich. Ohne diesen Test könnte eine EN-Übersetzung
    /// die "KEINEN Schutz"-Aussage zu einem beiläufigen Halbsatz abschwächen
    /// und niemandem fiele es auf; das Ergebnis wäre, dass ein
    /// englischsprachiger Nutzer einen untergeschobenen Server für einen
    /// harmlosen neuen Server hält.
    #[test]
    fn test_host_key_store_failure_message_warns_about_deleting_the_file_in_english_too() {
        let text =
            legacy_host_key_file_failure_text(Path::new("/tmp/test/host_keys.json"), Language::En);
        let lower = text.message.to_lowercase();
        assert!(
            lower.contains("no protection"),
            "die EN-Fassung muss die 'kein Schutz'-Warnung genauso deutlich tragen: {}",
            text.message
        );
        assert!(
            lower.contains("trustworthy source") || lower.contains("server operator"),
            "die EN-Fassung muss auch den Gegenschritt nennen (Fingerabdruck extern prüfen): {}",
            text.message
        );
    }
}
