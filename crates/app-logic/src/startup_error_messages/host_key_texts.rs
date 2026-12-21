//! Start-up dialog texts for a host-key store that cannot be loaded: the old
//! file (Spec 0059) and the database (Issue #1719).

use std::path::Path;

use crate::startup_texts::render;

use super::{cannot_start_title, sanitize_path_for_display, DialogText, Language};

/// Text für eine alte `host_keys.json`, die sich für den einmaligen Umzug in
/// die Datenbank (Spec 0101, A12.1) nicht lesen ließ. Nicht einer der vier in
/// Spec 0059 namentlich benannten Fälle, aber auf demselben kritischen Pfad
/// und derselben Fehlerklasse wie Fall 4 (Datenverzeichnis-Zugriffsproblem):
/// Die Datei liegt im selben Datenverzeichnis wie die SQLite-Datenbank.
///
/// Spec 0071, A11b/T11c: Jede Fassung trägt die Sicherheitswarnung
/// **ebenso ausdrücklich** wie die deutsche. Dieser Text steht auf einem
/// Pfad, an dem ein Nutzer die gesamte TOFU-Pinning-Historie wegwirft; eine
/// abgeschwächte Übersetzung wäre hier kein Schönheitsfehler, sondern ein
/// Sicherheitsfehler.
pub fn legacy_host_key_file_failure_text(path: &Path, language: Language) -> DialogText {
    let path = sanitize_path_for_display(path);
    let message = render(language, "host_key.legacy", &[("path", &path)]);
    DialogText {
        title: cannot_start_title(language),
        message,
    }
}

/// Issue #1719 (Spec 0101, A12.1): the trusted host keys live in the encrypted
/// database and reading or writing them failed. Unlike
/// [`legacy_host_key_file_failure_text`] there is no file to check or delete, so
/// the text names neither a file nor suggests deleting anything. It is also
/// shown when completing the host keys of an imported backup fails (Spec 0109,
/// I5), so it names reading or saving, not only reading.
pub fn host_key_database_failure_text(db_path: &Path, language: Language) -> DialogText {
    let path = sanitize_path_for_display(db_path);
    let message = render(language, "host_key.database", &[("path", &path)]);
    DialogText {
        title: cannot_start_title(language),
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

    /// Spec 0109, I5: the same dialog is shown when completing the pending host
    /// keys of an import fails (decode or write), so its first sentence must name
    /// reading **or** saving as the failed step in every language. The stems are
    /// the words for "read" and "save/write" in each language.
    #[test]
    fn host_key_database_failure_text_names_reading_or_saving_in_every_language() {
        let stems: [(Language, &str, &str); 25] = [
            (Language::De, "Lesen", "Speichern"),
            (Language::En, "reading", "saving"),
            (Language::Es, "leer", "guardar"),
            (Language::Fr, "lecture", "enregistrement"),
            (Language::It, "lettura", "salvataggio"),
            (Language::Cs, "čtení", "ukládání"),
            (Language::Pl, "odczytu", "zapisu"),
            (Language::Ru, "чтении", "сохранении"),
            (Language::Uk, "читання", "збереження"),
            (Language::Nl, "lezen", "opslaan"),
            (Language::PtBr, "ler", "salvar"),
            (Language::Ja, "読み取り", "保存"),
            (Language::Ko, "읽거나", "저장"),
            (Language::ZhHans, "读取", "保存"),
            (Language::Da, "læsning", "lagring"),
            (Language::Fi, "lukiessaan", "tallentaessaan"),
            (Language::Nb, "lesing", "lagring"),
            (Language::Sv, "läsning", "sparande"),
            (Language::Id, "membaca", "menyimpan"),
            (Language::Vi, "đọc", "lưu"),
            (Language::Hi, "पढ़ने", "सहेजने"),
            (Language::Tr, "okurken", "kaydederken"),
            (Language::El, "ανάγνωση", "αποθήκευση"),
            (Language::Hu, "olvasásakor", "mentésekor"),
            (Language::Ro, "citirea", "salvarea"),
        ];
        let db = Path::new("/tmp/test/smart-ssh.db");
        for (language, read, save) in stems {
            let message = host_key_database_failure_text(db, language).message;
            let first = message.split("\n\n").next().unwrap();
            assert!(first.contains(read), "{language:?}: {first}");
            assert!(first.contains(save), "{language:?}: {first}");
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
