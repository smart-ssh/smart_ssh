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
pub fn host_key_store_failure_text(path: &Path, language: Language) -> DialogText {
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
/// [`host_key_store_failure_text`] there is no file to check or delete, so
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
            let file = host_key_store_failure_text(Path::new("/tmp/test/host_keys.json"), language);
            assert!(file.message.contains("host_keys.json"));
        }
    }
}
