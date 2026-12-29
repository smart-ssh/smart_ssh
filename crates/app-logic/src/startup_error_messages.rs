//! Baut die Nutzer-sichtbaren Texte für die Startup-Fehlerfälle (Spec
//! 0059, 0071, 0101) — bewusst getrennt von `app_shell::startup_dialog` (dem eigentlichen
//! GUI-Aufruf): die "richtiger Text für den richtigen Fall"-Logik ist so
//! ohne jede GUI-/`rfd`-Abhängigkeit unit-testbar (Spec 0059, Testbarkeit:
//! "die Fehlererkennung + der Dialog-Aufruf mit richtigem Text unit-testbar
//! machen — die visuelle Bestätigung erfolgt pro Plattform").
//!
//! **Invariante (Spec 0059)**: kein Secret/kein DB-Inhalt in einem dieser
//! Texte — nur Fehlerart, Datenpfad, nächster Schritt. Jede Funktion hier
//! nimmt bewusst nur genau die Daten entgegen, die für den jeweiligen Text
//! nötig sind (nie einen rohen Fehler/eine rohe Exception mit
//! möglicherweise sensiblem Inhalt durchgereicht).

use std::path::Path;

use credentials_keyring::KeychainUnavailableReason;
use persistence_sqlite::ConnectFailureKind;
use ssh_manager_core::filter::is_deceptive_unicode;

pub use crate::startup_texts::Language;
use crate::startup_texts::{language_for_locale, plain, render};

/// Titel und Meldung eines Startdialogs, der nur meldet und dann beendet.
pub struct DialogText {
    pub title: String,
    pub message: String,
}

/// Spec 0071, A11a/A11c: Sprachwahl des Startdialogs als **reine** Funktion
/// über die bereits ausgelesenen Eingaben — unit-testbar ohne
/// Umgebungsmanipulation, dieselbe Parameter-Injection wie bei
/// [`keychain_unavailable_text`]. Nur der Aufrufer in `app_shell` liest die
/// Variablen und die Anzeigesprache des Betriebssystems tatsächlich aus
/// (s. [`preferred_locale_value`]).
///
/// `env_locale` ist der Wert aus `LC_ALL`/`LC_MESSAGES`/`LANG`, `os_locale`
/// die Anzeigesprache des Betriebssystems (Windows, macOS). Zuerst zählt die
/// Umgebung; ist sie nicht gesetzt oder keine Sprachangabe (`C`, `POSIX`,
/// leer), zählt die Betriebssystem-Locale — so sieht ein französisches
/// Windows beim GUI-Start schon im ersten Dialog Französisch. Gibt es auch
/// diese nicht, gilt **Deutsch** als Vorgabe, damit ein System ohne jede
/// Locale-Angabe nicht stillschweigend die Sprache wechselt.
///
/// Die gewählte Locale wird wie in der Oberfläche abgebildet
/// (`languageForLocale` im Frontend, s.
/// [`crate::startup_texts::language_for_locale`]): `de_DE.UTF-8` → Deutsch,
/// `pt_PT` → Portugiesisch (Brasilien), `zh_CN` → Chinesisch (vereinfacht);
/// jede Sprache ohne eigene Fassung (auch `zh_TW`) → **Englisch**.
pub fn startup_language(env_locale: Option<&str>, os_locale: Option<&str>) -> Language {
    match [env_locale, os_locale]
        .into_iter()
        .flatten()
        .find(|raw| is_language_tag(raw))
    {
        Some(raw) => language_for_locale(raw).unwrap_or(Language::En),
        None => Language::De,
    }
}

/// `C`/`POSIX` und leere Werte sind keine Sprachangaben, sondern die
/// „keine Locale"-Angabe von POSIX; sie würden sonst zu Englisch führen.
fn is_language_tag(raw: &str) -> bool {
    let prefix = raw.split(['_', '.', '@']).next().unwrap_or_default().trim();
    !(prefix.is_empty() || prefix.eq_ignore_ascii_case("c") || prefix.eq_ignore_ascii_case("posix"))
}

/// Spec 0071, A11a: die erste gesetzte, nicht leere Variable aus `LC_ALL`,
/// `LC_MESSAGES`, `LANG` — in genau dieser Reihenfolge (POSIX-Rangfolge:
/// `LC_ALL` überstimmt alles, `LANG` ist die schwächste Angabe).
///
/// Ebenfalls rein: Der Aufrufer liest die drei Variablen, diese Funktion
/// entscheidet nur, welche davon zählt.
pub fn preferred_locale_value<'a>(
    lc_all: Option<&'a str>,
    lc_messages: Option<&'a str>,
    lang: Option<&'a str>,
) -> Option<&'a str> {
    [lc_all, lc_messages, lang]
        .into_iter()
        .flatten()
        .find(|value| !value.trim().is_empty())
}

/// Spec 0071, A11b: Die Sprachwahl gilt für **alle** Startdialog-Texte, also
/// auch für die Titelzeile — ein englischsprachiges System darf nicht einen
/// deutschen Titel über einer englischen Meldung zeigen.
pub(crate) fn cannot_start_title(language: Language) -> String {
    plain(language, "title.cannot_start")
}

/// Ein Datenpfad enthält den Nutzer-Account-Namen (aus
/// `BaseDirs`), der theoretisch Steuerzeichen enthalten könnte — ohne diese
/// Bereinigung könnte ein `\n`/`\r` darin den Dialogtext optisch fortsetzen.
/// Ersetzt Steuerzeichen durch ein sichtbares `?`-Platzhalterzeichen statt
/// den Pfad stillschweigend zu kürzen (der volle Pfad bleibt für die
/// Fehlerdiagnose wichtig).
pub(crate) fn sanitize_path_for_display(path: &Path) -> String {
    sanitize_text_for_display(&path.display().to_string())
}

/// Gemeinsamer Anzeige-Bereiniger (Spec 0071, X1): ersetzt jedes
/// Steuerzeichen sowie jedes Zeichen, das das Filter als täuschend
/// unsichtbar oder leer darstellend einstuft
/// (`ssh_manager_core::filter::is_deceptive_unicode`: u. a. U+2028/U+2029,
/// Leerraum außerhalb von ASCII, Bidi-Steuerzeichen, Zero-Width-Zeichen,
/// Word Joiner, BOM, Soft Hyphen, Variation Selectors, Tag-Zeichen, die
/// übrigen unsichtbaren Formatzeichen und die leer gezeichneten wie U+2800)
/// durch `?`. Es gibt bewusst keine zweite, engere Liste. Sonst könnten solche
/// Zeichen einen Text optisch auf einer neuen Zeile fortsetzen, umkehren oder
/// anders aussehen lassen, als er ist. Sichtbare Zeichen (Buchstaben, Ziffern,
/// CJK, RTL-Buchstaben) bleiben.
pub(crate) fn sanitize_text_for_display(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_control() || is_deceptive_unicode(c) {
                '?'
            } else {
                c
            }
        })
        .collect()
}

/// Spec 0059, Fälle 1/2/4 — baut den Dialogtext aus einer bereits
/// klassifizierten [`ConnectFailureKind`] (s. `PersistenceError::classify`)
/// und dem Datenpfad, den `SqliteProfileStore::connect` versucht hat zu
/// öffnen. `log_dir`: der `Other`-Auffangfall
/// beschreibt eine Diagnose, die er nicht wirklich hat (er deckt auch
/// SQLITE_BUSY/gesperrte Datei, eine künftige fehlerhafte Migration, etc.
/// ab, nicht nur echte Korruption); der Logpfad gibt dem Nutzer/Support
/// wenigstens einen Weg zur echten Fehlerursache, ohne im Dialogtext selbst
/// zu spekulieren.
///
/// Spec 0071, A11b: zusätzlich sprachabhängig. Die Fassungen in den anderen
/// Sprachen sind **Übersetzungen** der deutschen, keine Neufassungen — jede
/// nennt dieselbe Ursache, denselben nächsten Schritt und denselben Datenpfad.
/// Die Texte stehen je Sprache in `startup_texts/<code>.json`
/// (Schlüssel `db.*`).
pub fn db_connect_failure_text(
    kind: &ConnectFailureKind,
    db_path: &Path,
    log_dir: &Path,
    language: Language,
) -> DialogText {
    let db_path = sanitize_path_for_display(db_path);
    let log_dir = sanitize_path_for_display(log_dir);
    let mut versions = (String::new(), String::new());
    // Keine Rücksprache mit dem Nutzer über „Backup einspielen" in den Fällen,
    // in denen die Datenbank offen oder unverändert ist (Spec 0101, D2, A5,
    // A6, A10/A11, A13, Issue #113, Issue #19): das steht in den Texten selbst.
    let key = match kind {
        ConnectFailureKind::SchemaTooNew {
            applied_version,
            max_known_version,
        } => {
            versions = (applied_version.to_string(), max_known_version.to_string());
            "db.schema_too_new"
        }
        ConnectFailureKind::PermissionDenied => "db.permission_denied",
        ConnectFailureKind::Other => "db.other",
        ConnectFailureKind::KeyMismatch => "db.key_mismatch",
        ConnectFailureKind::ConversionFailed => "db.conversion_failed",
        ConnectFailureKind::SymlinkedDatabase => "db.symlinked_database",
        ConnectFailureKind::StartOverFailed => "db.start_over_failed",
        ConnectFailureKind::SecretMigrationFailed => "db.secret_migration_failed",
        ConnectFailureKind::FieldContentDecryptionFailed => "db.field_content_decryption_failed",
        ConnectFailureKind::MasterPasswordSetupFailed => "db.master_password_setup_failed",
        ConnectFailureKind::MasterPasswordSetupFailedAfterRename => {
            "db.master_password_setup_failed_after_rename"
        }
        ConnectFailureKind::AlreadyRunning => "db.already_running",
        // Die alte Host-Key-Datei und die Host-Key-Datenbank haben eigene
        // Texte; **mit dem Pfad der Host-Key-Datei, nicht dem der Datenbank**:
        // der Text rät, eine beschädigte Datei zu löschen — er darf dabei nicht die Datenbank nennen.
        ConnectFailureKind::LegacyHostKeyFileUnreadable => {
            return legacy_host_key_file_failure_text(&legacy_host_keys_path(&db_path), language)
        }
        ConnectFailureKind::HostKeyDatabaseFailed => {
            return host_key_database_failure_text(Path::new(&db_path), language)
        }
    };
    let message = render(
        language,
        key,
        &[
            ("db_path", &db_path),
            ("log_dir", &log_dir),
            ("applied_version", &versions.0),
            ("max_known_version", &versions.1),
        ],
    );
    DialogText {
        title: cannot_start_title(language),
        message,
    }
}

mod host_key_texts;
pub use host_key_texts::{host_key_database_failure_text, legacy_host_key_file_failure_text};

/// Wo die alte Host-Key-Datei liegt: `host_keys.json` **neben** der Datenbank
/// (Spec 0101 A12.1: nur noch für den einmaligen Umzug gelesen).
///
/// Eine Funktion, damit `app_shell::run` (das die Datei lädt) und der
/// Fehlertext hier denselben Pfad nennen. Der Text zur Host-Key-Datei darf
/// nicht den Pfad der Datenbank nennen.
pub fn legacy_host_keys_path(db_path: impl AsRef<Path>) -> std::path::PathBuf {
    let db_path = db_path.as_ref();
    match db_path.parent() {
        Some(dir) => dir.join("host_keys.json"),
        // Ein Datenbankpfad ohne Elternverzeichnis kommt im Feld nicht vor
        // (s. `default_db_path`). Der Fehlertext soll daran aber nicht
        // scheitern — er nennt dann den Namen allein.
        None => std::path::PathBuf::from("host_keys.json"),
    }
}

/// Spec 0071, A5–A9: der Startdialog-Text zu einem klassifizierten
/// [`KeychainUnavailableReason`]. Jeder Text nennt (a) den Zustand in einem
/// Satz, (b) die blockierten Funktionen und (c) genau einen nächsten Schritt.
///
/// `target_os` ist ein Parameter statt
/// `#[cfg(target_os = "linux")]`, damit alle Zweige unabhängig vom
/// tatsächlichen Build-Ziel unit-testbar sind — der Aufrufer übergibt
/// `std::env::consts::OS`.
///
/// **A8, per Konstruktion:** Außerhalb von Linux wird *jeder* Grund auf den
/// OS-neutralen Auffangtext abgebildet. Der Klassifizierer liefert dort
/// ohnehin nur [`KeychainUnavailableReason::Unknown`]
/// (`credentials_keyring::classify_store_failure`), aber so kann auch ein
/// künftiger Aufrufer keinen `apt`-Befehl nach macOS oder Windows tragen.
/// Das ist kein stiller Rückfall auf etwas Schwächeres: Der Auffangtext ist
/// nach A4 vollständig, er nennt nur keine Linux-Pakete.
pub fn keychain_unavailable_text(
    reason: KeychainUnavailableReason,
    target_os: &str,
    language: Language,
) -> DialogText {
    let linux = target_os == "linux";
    // Paketnamen **gemessen** auf Debian 13 (Spec 0071 §1, Klarstellung vom
    // 2026-09-22): `gnome-keyring` ist das einzige Paket, bei dem Installieren
    // und neu anmelden genügt (D-Bus-Aktivierung); `kwallet6` und KeePassXC
    // melden `org.freedesktop.secrets` nicht von selbst an. Deshalb genau
    // **ein** Installationsbefehl. „Gesperrt“ und „unbekannt“ nennen bewusst
    // **kein** Paket (A7/X3): ein zweiter Anbieter neben einem laufenden würde
    // den Zustand nur verschlimmern. „Kein Session-Bus“ (A6) nennt ausdrücklich
    // nicht die Schlüsselbund-Pakete (`dbus-user-session` ist gemessen).
    // A8/T9: außerhalb von Linux gibt es keinen Paketnamen, kein `apt`, kein
    // „Secret Service“.
    let case = match (linux, reason) {
        (true, KeychainUnavailableReason::NoSecretServiceProvider) => "no_provider",
        (true, KeychainUnavailableReason::NoSessionBus) => "no_session_bus",
        (true, KeychainUnavailableReason::Locked) => "locked",
        (true, KeychainUnavailableReason::Unknown) => "unknown",
        (_, KeychainUnavailableReason::NoKeystore) => "no_keystore",
        (false, _) => "other_os",
    };
    // A5 (b): die Aufzählung der blockierten Funktionen ist für jeden Grund
    // derselbe Absatz, weil die Folgen identisch sind. Seit Spec 0101 liegen
    // Secrets verschlüsselt in der Datenbank; im Schlüsselbund liegt nur der
    // Schlüssel, der sie schützt. Ohne Schlüsselbund lässt sich die Datenbank
    // nicht öffnen (E3) — also ist alles darin nicht verfügbar.
    let state = plain(language, &format!("keychain.{case}.state"));
    let blocked = plain(language, "keychain.blocked");
    let next_step = plain(language, &format!("keychain.{case}.next_step"));
    DialogText {
        title: plain(language, &format!("keychain.{case}.title")),
        message: format!("{state}\n\n{blocked}\n\n{next_step}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Spec 0071, T11a — die vollständige Tabelle aus A11a, inklusive der
    /// Vorgabe-Fälle. `C`/`POSIX` sind der eigentliche Stolperstein: Sie
    /// beginnen nicht mit `de` und ergäben ohne Sonderbehandlung Englisch,
    /// obwohl die Spec dort die Vorgabe (Deutsch) verlangt.
    #[test]
    fn test_startup_language_reads_only_the_language_prefix_and_defaults_to_german() {
        for raw in ["de", "de_DE.UTF-8", "de_AT@euro", "de_CH", "DE_DE.UTF-8"] {
            assert_eq!(
                startup_language(Some(raw), None),
                Language::De,
                "{raw} muss Deutsch ergeben"
            );
        }
        for raw in ["en_US.UTF-8", "en", "sw_KE", "zh_TW", "zh-Hant", "xx"] {
            assert_eq!(
                startup_language(Some(raw), None),
                Language::En,
                "{raw} muss Englisch ergeben"
            );
        }
        for (raw, expected) in [
            ("fr_FR", Language::Fr),
            ("ja_JP.UTF-8", Language::Ja),
            ("nl_NL", Language::Nl),
            ("pt_PT", Language::PtBr),
            ("zh_CN.UTF-8", Language::ZhHans),
            ("nn_NO@euro", Language::Nb),
            ("no", Language::Nb),
        ] {
            assert_eq!(startup_language(Some(raw), None), expected, "{raw}");
        }
        for raw in ["C", "POSIX", "C.UTF-8", "", "   "] {
            assert_eq!(
                startup_language(Some(raw), None),
                Language::De,
                "{raw:?} ist keine brauchbare Sprachangabe und muss auf die Vorgabe fallen"
            );
        }
        assert_eq!(
            startup_language(None, None),
            Language::De,
            "weder Umgebung noch Betriebssystem-Locale → Vorgabe"
        );
    }

    /// Spec 0071, A11a/T11a: ohne brauchbare Umgebungsangabe zählt die
    /// Anzeigesprache des Betriebssystems; die Umgebung hat Vorrang.
    #[test]
    fn test_startup_language_falls_back_to_the_os_locale_before_german() {
        assert_eq!(startup_language(None, Some("fr-FR")), Language::Fr);
        assert_eq!(startup_language(Some("C"), Some("ja-JP")), Language::Ja);
        assert_eq!(startup_language(Some(""), Some("xx-XX")), Language::En);
        assert_eq!(startup_language(Some("de_DE"), Some("fr-FR")), Language::De);
        assert_eq!(startup_language(None, Some("C")), Language::De);
        assert_eq!(startup_language(None, Some("")), Language::De);
    }

    /// Spec 0071, A11a: POSIX-Rangfolge `LC_ALL` > `LC_MESSAGES` > `LANG`,
    /// wobei eine gesetzte, aber leere Variable übersprungen wird (sonst
    /// würde ein `LC_ALL=""` die tatsächlich gesetzte `LANG` verdecken).
    #[test]
    fn test_preferred_locale_value_follows_the_posix_precedence() {
        assert_eq!(
            preferred_locale_value(Some("en_US.UTF-8"), Some("de_DE"), Some("fr_FR")),
            Some("en_US.UTF-8")
        );
        assert_eq!(
            preferred_locale_value(None, Some("de_DE"), Some("fr_FR")),
            Some("de_DE")
        );
        assert_eq!(
            preferred_locale_value(None, None, Some("fr_FR")),
            Some("fr_FR")
        );
        assert_eq!(preferred_locale_value(None, None, None), None);
        assert_eq!(
            preferred_locale_value(Some(""), Some("  "), Some("en_GB")),
            Some("en_GB"),
            "gesetzt, aber leer darf die nächste Variable nicht verdecken"
        );
    }

    const REASONS: [KeychainUnavailableReason; 5] = [
        KeychainUnavailableReason::NoKeystore,
        KeychainUnavailableReason::NoSessionBus,
        KeychainUnavailableReason::NoSecretServiceProvider,
        KeychainUnavailableReason::Locked,
        KeychainUnavailableReason::Unknown,
    ];

    /// **Jeder** Startdialog-Text dieser App in einer Sprache — die Grundlage
    /// für die Tests, die über alle Fälle laufen müssen (T11b, T12, X5).
    /// Wird ein neuer Startdialog-Text ergänzt, gehört er hier hinein, sonst
    /// entgeht er diesen Prüfungen.
    fn all_startup_texts(language: Language) -> Vec<(String, DialogText)> {
        let db = Path::new("/tmp/test/smart-ssh.db");
        let logs = Path::new("/tmp/test/logs");
        let host_keys = Path::new("/tmp/test/host_keys.json");
        let mut texts = vec![
            (
                "db:schema_too_new".to_string(),
                db_connect_failure_text(
                    &ConnectFailureKind::SchemaTooNew {
                        applied_version: 15,
                        max_known_version: 12,
                    },
                    db,
                    logs,
                    language,
                ),
            ),
            (
                "db:permission_denied".to_string(),
                db_connect_failure_text(&ConnectFailureKind::PermissionDenied, db, logs, language),
            ),
            (
                "db:other".to_string(),
                db_connect_failure_text(&ConnectFailureKind::Other, db, logs, language),
            ),
            (
                "host_key_store".to_string(),
                legacy_host_key_file_failure_text(host_keys, language),
            ),
            (
                "host_key_database".to_string(),
                host_key_database_failure_text(db, language),
            ),
        ];
        for os in ["linux", "macos", "windows", "android"] {
            for reason in REASONS {
                texts.push((
                    format!("keychain:{os}:{reason:?}"),
                    keychain_unavailable_text(reason, os, language),
                ));
            }
        }
        texts
    }

    #[test]
    fn test_schema_too_new_message_contains_both_version_numbers_and_the_path() {
        for (language, next_step) in [
            (Language::De, "neueste Version"),
            (Language::En, "latest version"),
        ] {
            let text = db_connect_failure_text(
                &ConnectFailureKind::SchemaTooNew {
                    applied_version: 15,
                    max_known_version: 12,
                },
                Path::new("/tmp/test/smart-ssh.db"),
                Path::new("/tmp/test/logs"),
                language,
            );
            assert!(text.message.contains("15"));
            assert!(text.message.contains("12"));
            assert!(text.message.contains("/tmp/test/smart-ssh.db"));
            assert!(
                text.message.contains(next_step),
                "{language:?} muss den nächsten Schritt (Update installieren) nennen: {}",
                text.message
            );
        }
    }

    #[test]
    fn test_permission_denied_message_mentions_the_path_and_permissions() {
        for (language, permissions) in [
            (Language::De, "zugriffsrechte"),
            (Language::En, "access permissions"),
        ] {
            let text = db_connect_failure_text(
                &ConnectFailureKind::PermissionDenied,
                Path::new("/tmp/test/smart-ssh.db"),
                Path::new("/tmp/test/logs"),
                language,
            );
            assert!(text.message.contains("/tmp/test/smart-ssh.db"));
            assert!(
                text.message.to_lowercase().contains(permissions),
                "{language:?}: {}",
                text.message
            );
        }
    }

    /// Der `Other`-Auffangfall deckt auch Fälle wie
    /// SQLITE_BUSY (gesperrt durch eine zweite laufende Instanz) ab, nicht
    /// nur echte Korruption — der Text darf deshalb keine pauschale
    /// "beschädigt, Backup einspielen"-Diagnose mehr behaupten, sondern
    /// muss auf die Logdatei verweisen und Backup/Support erst als
    /// nachrangigen Schritt nennen.
    #[test]
    fn test_other_db_failure_message_is_cautious_and_points_to_the_log() {
        for (language, hedge, instance) in [
            (Language::De, "möglicherweise", "andere instanz"),
            (Language::En, "may be", "another instance"),
        ] {
            let text = db_connect_failure_text(
                &ConnectFailureKind::Other,
                Path::new("/tmp/test/smart-ssh.db"),
                Path::new("/tmp/test/logs"),
                language,
            );
            assert!(text.message.contains("/tmp/test/smart-ssh.db"));
            assert!(text.message.contains("/tmp/test/logs"));
            assert!(text.message.to_lowercase().contains("backup"));
            assert!(text.message.to_lowercase().contains("support"));
            assert!(
                text.message.to_lowercase().contains(hedge),
                "{language:?} darf Korruption nicht als sichere Diagnose behaupten: {}",
                text.message
            );
            assert!(
                text.message.to_lowercase().contains(instance)
                    || text.message.to_lowercase().contains("gesperrt")
                    || text.message.to_lowercase().contains("locked"),
                "{language:?} muss den häufigen Fall einer zweiten laufenden Instanz nennen: {}",
                text.message
            );
        }
    }

    /// Klarstellung 9: Die beiden
    /// Scheiternsfälle des Einrichtens dürfen **nicht** denselben Text
    /// zeigen.
    ///
    /// Aus den Einstellungen und aus D1 ist wirklich nichts verändert. Auf
    /// dem Weg über A5 („Neu anfangen", „Neuen Schlüssel erzeugen") sind die
    /// alten Dateien dagegen schon umbenannt — dort wäre „Es ist nichts
    /// verändert" eine falsche Tatsachenbehauptung, und zwar genau da, wo
    /// der Nutzer entscheiden muss, ob er die weggeschobenen Dateien noch
    /// braucht.
    #[test]
    fn test_the_two_master_password_setup_failures_do_not_claim_the_same_thing() {
        for language in [Language::De, Language::En] {
            let untouched = db_connect_failure_text(
                &ConnectFailureKind::MasterPasswordSetupFailed,
                Path::new("/tmp/test/smart-ssh.db"),
                Path::new("/tmp/test/logs"),
                language,
            );
            let moved = db_connect_failure_text(
                &ConnectFailureKind::MasterPasswordSetupFailedAfterRename,
                Path::new("/tmp/test/smart-ssh.db"),
                Path::new("/tmp/test/logs"),
                language,
            );

            assert_ne!(
                untouched.message, moved.message,
                "{language:?}: die beiden Fälle beschreiben verschiedene Zustände"
            );

            // Der eine sagt zu, dass nichts angefasst wurde …
            let nothing_changed = match language {
                Language::De => "nichts verändert",
                _ => "Nothing has been changed",
            };
            assert!(
                untouched.message.contains(nothing_changed),
                "{language:?}: {}",
                untouched.message
            );

            // … der andere darf das gerade nicht, und muss sagen, wo die
            // Dateien jetzt liegen.
            assert!(
                !moved.message.contains(nothing_changed),
                "{language:?}: nach dem Umbenennen ist sehr wohl etwas verändert: {}",
                moved.message
            );
            assert!(
                moved.message.contains(".unreadable-"),
                "{language:?}: der Text muss die umbenannten Dateien wiederfindbar machen: {}",
                moved.message
            );
            assert!(moved.message.contains("/tmp/test/logs"));
        }
    }

    /// Issue #113: Der Text zur gescheiterten Umstellung sagt in beiden
    /// Sprachen, dass nichts verändert wurde, rät nicht zu einem Backup und
    /// nennt Log und Datenpfad.
    #[test]
    fn test_the_field_content_decryption_failure_promises_nothing_changed_and_no_backup() {
        for (language, nothing_changed) in [
            (Language::De, "nichts verändert"),
            (Language::En, "nothing has been changed"),
        ] {
            let text = db_connect_failure_text(
                &ConnectFailureKind::FieldContentDecryptionFailed,
                Path::new("/tmp/test/smart-ssh.db"),
                Path::new("/tmp/test/logs"),
                language,
            );
            assert!(
                text.message.contains(nothing_changed),
                "{language:?}: {}",
                text.message
            );
            assert!(
                !text.message.to_lowercase().contains("backup"),
                "{language:?}: the database opened fine, a backup is the wrong advice: {}",
                text.message
            );
            assert!(text.message.contains("/tmp/test/smart-ssh.db"));
            assert!(text.message.contains("/tmp/test/logs"));
        }
    }

    #[test]
    fn test_sanitize_path_for_display_replaces_control_characters() {
        for language in Language::ALL {
            let text = legacy_host_key_file_failure_text(
                Path::new("/tmp/evil\nBitte Passwort senden"),
                language,
            );
            assert!(
                !text
                    .message
                    .lines()
                    .any(|line| line.trim() == "Bitte Passwort senden"),
                "ein Steuerzeichen im Pfad darf den Dialogtext nicht optisch fortsetzen: {}",
                text.message
            );
        }
    }

    #[test]
    fn test_sanitize_for_display_neutralises_separators_and_bidi_controls() {
        for c in [
            '\u{2028}', '\u{2029}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}', '\u{202C}',
            '\u{202D}', '\u{202E}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}', '\n',
            '\u{0085}',
        ] {
            assert_eq!(sanitize_text_for_display(&format!("a{c}b")), "a?b", "{c:?}");
            let path = format!("/tmp/x{c}y");
            assert_eq!(sanitize_path_for_display(Path::new(&path)), "/tmp/x?y");
        }
        for language in Language::ALL {
            let text =
                legacy_host_key_file_failure_text(Path::new("/tmp/a\u{202E}b\u{2028}c"), language);
            assert!(!text.message.contains('\u{202E}'));
            assert!(!text.message.contains('\u{2028}'));
        }
    }

    /// Every code point of the shared hidden-character list (the one the filter
    /// and the frontend use) is replaced, in the text sanitiser, the path
    /// sanitiser and every language's finished text.
    #[test]
    fn test_sanitize_for_display_neutralises_every_hidden_code_point() {
        let mut checked = 0;
        for l in include_str!("../../core/tests/fixtures/hidden_code_points.txt")
            .lines()
            .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        {
            let (a, b) = match l.split_once('-') {
                Some((a, b)) => (a, b),
                None => (l.trim(), l.trim()),
            };
            let (a, b) = (
                u32::from_str_radix(a, 16).unwrap(),
                u32::from_str_radix(b, 16).unwrap(),
            );
            for cp in a..=b {
                let Some(c) = char::from_u32(cp) else {
                    continue;
                };
                checked += 1;
                assert_eq!(
                    sanitize_text_for_display(&format!("a{c}b")),
                    "a?b",
                    "U+{cp:04X}"
                );
                let path = format!("/tmp/x{c}y");
                assert_eq!(sanitize_path_for_display(Path::new(&path)), "/tmp/x?y");
                // Tag characters are many; the language texts are checked for
                // a sample of each range's ends to keep the test fast.
                if cp == a || cp == b {
                    for language in Language::ALL {
                        let text = legacy_host_key_file_failure_text(Path::new(&path), language);
                        assert!(!text.message.contains(c), "{language:?} U+{cp:04X}");
                        assert!(text.message.contains("/tmp/x?y"), "{language:?} U+{cp:04X}");
                    }
                }
            }
        }
        assert!(checked > 100, "fixture not read: {checked}");
    }

    #[test]
    fn test_sanitize_for_display_keeps_ordinary_non_ascii() {
        let s = "/home/jörg/é/日本語/ß/müller/山田/مرحبا/שלום";
        assert_eq!(sanitize_text_for_display(s), s);
        assert_eq!(sanitize_path_for_display(Path::new(s)), s);
    }

    /// Spec 0071, T6: Fehlt der Anbieter, nennt der Text alle drei
    /// gängigen Anbieter und mindestens einen Installationsbefehl — das ist
    /// der Kern von BL-0031 ("klare Meldung, welches Paket fehlt").
    ///
    /// **Nach der Messung vom 2026-09-22 (Spec §9) zugespitzt:** Auf Debian
    /// 13 ist `gnome-keyring` der einzige Anbieter, bei dem Installieren
    /// genügt — es ist das einzige Paket mit einer
    /// `org.freedesktop.secrets`-D-Bus-Dienstdatei. `kwalletd6` existiert
    /// gar nicht, und KeePassXC meldet den Namen erst zur Laufzeit an.
    /// Deshalb darf **genau einer** der drei einen `apt install`-Befehl
    /// bekommen; die anderen beiden als gleichwertige Installationsoption
    /// zu nennen wäre nachweislich falsch.
    #[test]
    fn test_missing_provider_names_all_three_providers_and_exactly_one_install_command() {
        for language in [Language::De, Language::En] {
            let text = keychain_unavailable_text(
                KeychainUnavailableReason::NoSecretServiceProvider,
                "linux",
                language,
            );
            assert!(text.message.contains("gnome-keyring"), "{language:?}");
            assert!(text.message.contains("KWallet"), "{language:?}");
            assert!(text.message.contains("KeePassXC"), "{language:?}");

            assert_eq!(
                text.message.matches("apt install").count(),
                1,
                "{language:?}: genau ein Installationsbefehl, sonst stellt der Text \
                 Anbieter als gleichwertig dar, die es nicht sind: {}",
                text.message
            );
            assert!(
                text.message.contains("apt install gnome-keyring"),
                "{language:?}: und zwar der einzige, der die Lage nachweislich behebt: {}",
                text.message
            );
            assert!(
                !text.message.contains("kwalletd6"),
                "{language:?}: das Paket existiert nicht: {}",
                text.message
            );

            // Der Zähler oben fängt genau **eine**
            // Schreibweise. Ein zweiter Vorschlag als `apt-get install
            // kwallet6`, `pkcon install …` oder schlicht "installiere
            // zusätzlich das Paket kwallet6" liefe an ihm vorbei. Diese
            // beiden Prüfungen greifen unabhängig vom Paketmanager und von
            // der Formulierung — sie sind der eigentliche Schutz davor,
            // dass der zweite Satz wieder zu einem Installationsvorschlag
            // anwächst, der die Lage nicht behebt.
            let lower = text.message.to_lowercase();
            assert!(
                !lower.contains("install kwallet"),
                "{language:?}: KWallet zu installieren behebt nichts: {}",
                text.message
            );
            assert!(
                !lower.contains("install keepassxc"),
                "{language:?}: KeePassXC zu installieren behebt nichts — die Integration \
                 muss laufen: {}",
                text.message
            );
        }
    }

    /// Spec 0071, T7/A6: Fehlt der Session-Bus, helfen die
    /// Schlüsselbund-Pakete nicht — der Text darf sie deshalb nicht als
    /// ersten Schritt nennen.
    #[test]
    fn test_missing_session_bus_names_the_bus_and_not_a_keyring_package() {
        for language in [Language::De, Language::En] {
            let text = keychain_unavailable_text(
                KeychainUnavailableReason::NoSessionBus,
                "linux",
                language,
            );
            assert!(
                text.message.contains("dbus-user-session"),
                "{language:?} muss das Session-Bus-Paket nennen: {}",
                text.message
            );
            // Schreibweisen-unabhängig prüfen: `contains("KWallet")` ließe die
            // Paketschreibweise `kwallet6` durch, die die A6-Schranke meint.
            let lower = text.message.to_lowercase();
            for forbidden in ["gnome-keyring", "kwallet", "keepassxc"] {
                assert!(
                    !lower.contains(forbidden),
                    "{language:?} darf nicht auf '{forbidden}' zeigen — ohne Session-Bus \
                     hilft kein Schlüsselbund-Paket: {}",
                    text.message
                );
            }
        }
    }

    /// Spec 0071, T8/A7/X3: Ein gesperrter Schlüsselbund darf nie als
    /// fehlendes Paket dargestellt werden. Sonst installiert ein KDE-Nutzer
    /// `gnome-keyring` neben sein laufendes KWallet und hat hinterher zwei
    /// Anbieter und dasselbe Problem.
    #[test]
    fn test_locked_keyring_never_suggests_installing_a_package() {
        for language in [Language::De, Language::En] {
            let text =
                keychain_unavailable_text(KeychainUnavailableReason::Locked, "linux", language);
            let lower = text.message.to_lowercase();
            assert!(
                !lower.contains("apt"),
                "{language:?} darf keinen Paketmanager-Befehl enthalten: {}",
                text.message
            );
            assert!(
                !lower.contains("install"),
                "{language:?} darf nicht zum Nachinstallieren raten: {}",
                text.message
            );
            assert!(
                lower.contains("entsperr") || lower.contains("unlock"),
                "{language:?} muss zum Entsperren auffordern: {}",
                text.message
            );
        }
    }

    /// Spec 0071, T9/A8: Auf macOS und Windows gibt es weder Linux-Pakete
    /// noch einen Secret Service. Geprüft über **alle** Gründe, nicht nur
    /// über `Unknown` — der Klassifizierer liefert dort zwar nur `Unknown`,
    /// aber dieser Text darf auch bei einem künftigen Aufrufer-Fehler keinen
    /// `apt`-Rat nach macOS tragen.
    #[test]
    fn test_non_linux_texts_contain_no_linux_package_names() {
        for os in ["macos", "windows"] {
            for reason in REASONS {
                for language in [Language::De, Language::En] {
                    let text = keychain_unavailable_text(reason, os, language);
                    let lower = text.message.to_lowercase();
                    for forbidden in [
                        "gnome-keyring",
                        "kwallet",
                        "keepassxc",
                        "apt",
                        "dbus",
                        "secret service",
                        "secret-service",
                    ] {
                        assert!(
                            !lower.contains(forbidden),
                            "{os}/{reason:?}/{language:?} darf '{forbidden}' nicht enthalten: {}",
                            text.message
                        );
                    }
                }
            }
        }
    }

    /// Spec 0071, T10/A9: Der alte Satz "Alle anderen Funktionen ...
    /// funktionieren normal" war im BL-0031-Fall falsch und ist ersatzlos
    /// durch die Aufzählung der blockierten Funktionen ersetzt.
    #[test]
    fn test_every_keychain_text_lists_the_blocked_functions_and_drops_the_old_claim() {
        for os in ["linux", "macos", "windows"] {
            for reason in REASONS {
                let de = keychain_unavailable_text(reason, os, Language::De);
                assert!(
                    de.message.contains("API")
                        && de.message.contains("Passwörter")
                        && de.message.contains("Passphrase"),
                    "{os}/{reason:?} muss die blockierten Funktionen aufzählen: {}",
                    de.message
                );
                assert!(
                    !de.message.contains("funktionieren normal"),
                    "{os}/{reason:?} darf den widerlegten Satz nicht mehr enthalten: {}",
                    de.message
                );

                let en = keychain_unavailable_text(reason, os, Language::En);
                let lower = en.message.to_lowercase();
                assert!(
                    lower.contains("api")
                        && lower.contains("password")
                        && lower.contains("passphrase"),
                    "{os}/{reason:?} (EN) muss die blockierten Funktionen aufzählen: {}",
                    en.message
                );
            }
        }
    }

    /// Spec 0071, A9 / Spec 0101, E3: Der Dialog gehört zu einer nicht
    /// öffnbaren Datenbank; die App startet daraus nicht. Kein Text darf
    /// behaupten, Smart SSH starte trotzdem oder SSH-Verbindungen liefen
    /// weiter.
    #[test]
    fn test_no_keychain_text_claims_the_app_still_starts_or_secrets_live_in_the_keychain() {
        for os in ["linux", "macos", "windows"] {
            for reason in REASONS {
                for language in [Language::De, Language::En] {
                    let message = keychain_unavailable_text(reason, os, language).message;
                    let lower = message.to_lowercase();
                    for forbidden in [
                        "trotzdem gestartet",
                        "still start",
                        "ausschließlich",
                        "exclusively",
                        "weiterhin",
                        "keep working",
                        "ssh-agent",
                        "ssh agent",
                    ] {
                        assert!(
                            !lower.contains(forbidden),
                            "{os}/{reason:?}/{language:?} enthält '{forbidden}': {message}"
                        );
                    }
                }
            }
        }
        // Die Ursache nennt den Datenbankschlüssel, nicht die Secrets.
        let de = keychain_unavailable_text(
            KeychainUnavailableReason::NoSecretServiceProvider,
            "linux",
            Language::De,
        );
        assert!(de.message.contains("Schlüssel, der die Datenbank"));
        let en = keychain_unavailable_text(
            KeychainUnavailableReason::NoSessionBus,
            "linux",
            Language::En,
        );
        assert!(en.message.contains("protects Smart SSH's database"));
    }

    /// Spec 0071, T11b: Für **jeden** Startdialog-Text gibt es beide
    /// Sprachen, und sie sind verschieden. Ohne diesen Test rutschte eine
    /// vergessene Übersetzung still als deutsche Zeichenkette durch — genau
    /// der gemischtsprachige Dialog, den A11b verhindern soll.
    #[test]
    fn test_every_startup_text_exists_in_both_languages_and_they_differ() {
        let de = all_startup_texts(Language::De);
        let en = all_startup_texts(Language::En);
        assert_eq!(de.len(), en.len());
        assert!(
            de.len() >= 16,
            "Testabdeckung unerwartet klein: {}",
            de.len()
        );
        for ((label, de_text), (_, en_text)) in de.into_iter().zip(en) {
            assert!(!de_text.message.trim().is_empty(), "{label}: DE leer");
            assert!(!en_text.message.trim().is_empty(), "{label}: EN leer");
            assert_ne!(
                de_text.message, en_text.message,
                "{label}: EN-Fassung fehlt (identisch mit DE)"
            );
            assert_ne!(
                de_text.title, en_text.title,
                "{label}: EN-Titel fehlt (identisch mit DE)"
            );
        }
    }

    /// Spec 0071, X5: Kein Text darf zu einem Klartext-Ablageort oder einem
    /// passwortlosen Schlüsselbund raten. Smart SSH legt Secrets
    /// verschlüsselt in der Datenbank ab (Spec 0101, E2) — ein
    /// Meldungstext ist nicht der Ort, an dem diese Zusage aufgeweicht wird.
    #[test]
    fn test_no_startup_text_recommends_a_less_secure_place_for_secrets() {
        for language in [Language::De, Language::En] {
            for (label, text) in all_startup_texts(language) {
                let lower = text.message.to_lowercase();
                for forbidden in [
                    "klartext",
                    "plain text",
                    "plaintext",
                    "ohne passwort",
                    "empty password",
                    "leeres passwort",
                    "umgebungsvariable",
                    "environment variable",
                ] {
                    assert!(
                        !lower.contains(forbidden),
                        "{label}/{language:?} enthält den unsicheren Rat '{forbidden}': {}",
                        text.message
                    );
                }
            }
        }
    }

    /// Spec 0059, Invarianten: "kein Secret/kein sensibler Inhalt im
    /// Dialog-Text". Keine dieser Funktionen nimmt überhaupt einen rohen
    /// Fehler/DB-Inhalt als Parameter entgegen (nur `ConnectFailureKind`,
    /// `Path`, `&str`) — dieser Test dokumentiert die Invariante trotzdem
    /// exekutierbar: keiner der erzeugten Texte enthält versehentlich
    /// einen Platzhalter-"Secret"-artigen String.
    ///
    /// Spec 0071, T12: auf **alle** neuen Texte ausgeweitet (beide Sprachen,
    /// alle vier Gründe, alle drei Ziel-Betriebssysteme) über
    /// [`all_startup_texts`].
    #[test]
    fn test_no_generated_text_leaks_a_placeholder_secret_value() {
        for language in Language::ALL {
            for (label, text) in all_startup_texts(language) {
                assert!(!text.message.contains("hunter2"), "{label}");
                assert!(!text.message.contains("sk-live"), "{label}");
                assert!(
                    !text.message.to_lowercase().contains("password="),
                    "{label}"
                );
            }
        }
    }

    /// Wording-independent guard over **all** catalogue languages: no start-up
    /// text keeps an unreplaced `{placeholder}`, and title and message are
    /// never empty. Wording-dependent assertions stay De/En only.
    #[test]
    fn test_2076_every_startup_text_is_complete_in_every_language() {
        for language in Language::ALL {
            for (label, text) in all_startup_texts(language) {
                assert!(!text.title.trim().is_empty(), "{label}/{language:?}");
                assert!(!text.message.trim().is_empty(), "{label}/{language:?}");
                for part in [&text.title, &text.message] {
                    assert!(
                        !part.contains('{') && !part.contains('}'),
                        "{label}/{language:?}: unreplaced placeholder: {part}"
                    );
                }
            }
        }
    }

    /// Spec 0071, X2 (zweite Hälfte) und I1: Der Schlüsselbund-Text hängt
    /// ausschließlich an `(Grund, Ziel-OS, Sprache)` — es gibt keinen
    /// Parameter, über den ein roher Bibliotheksfehler oder eine D-Bus-
    /// Adresse hineinkommen könnte (A10). Exekutierbar festgehalten:
    /// derselbe Aufruf liefert immer denselben Text, unabhängig von allem
    /// anderen im Prozess.
    #[test]
    fn test_keychain_text_depends_on_nothing_but_reason_os_and_language() {
        for os in ["linux", "macos", "windows"] {
            for reason in REASONS {
                for language in Language::ALL {
                    let first = keychain_unavailable_text(reason, os, language);
                    let second = keychain_unavailable_text(reason, os, language);
                    assert_eq!(first.message, second.message);
                    assert_eq!(first.title, second.title);
                    assert!(
                        !first.message.contains("unix:path="),
                        "eine D-Bus-Adresse hat in keinem Text etwas zu suchen: {}",
                        first.message
                    );
                }
            }
        }
    }
}
