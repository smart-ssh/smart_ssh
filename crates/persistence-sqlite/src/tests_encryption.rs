//! Spec 0101: A4, A6–A8 und die Tests T1, T4–T6, T19, T20.
//! T1 ist seit Commit 8 vollständig (Secret- und Token-Marker).
//!
//! **Eigene Datei, wie `tests_raw_file`:** Diese Tests arbeiten auf echten
//! Dateien in Temp-Verzeichnissen, lesen sie teils roh an SQLite vorbei und
//! wandeln die eingecheckte T0-Fixture um — sie teilen mit der
//! `SqliteProfileStore`-Testsuite in `tests` weder Aufbaumuster noch Helfer.
//!
//! **Alle Tests laufen auf einem Multi-Thread-Runtime** (`flavor =
//! "multi_thread"`): Die Umwandlung öffnet und schließt mehrere
//! Verbindungen hintereinander, und `sqlx`s SQLite-Treiber betreibt jede
//! Verbindung auf einem eigenen Hintergrund-Thread. Auf dem
//! Standard-`current_thread`-Runtime von `#[tokio::test]` läuft das zwar
//! auch, aber die Produktivumgebung (Tauris Async-Runtime) ist
//! Multi-Thread — der Test soll dieselbe Umgebung benutzen wie der
//! Startpfad.

use std::path::{Path, PathBuf};

use sqlx::Connection;

use secrecy::SecretString;
use ssh_manager_core::ai::{MessageContent, ProviderId, ProviderType};
use ssh_manager_core::crypto::DatabaseKey;

use ssh_manager_core::profiles::{
    AuthMethod, CredentialRef, CredentialStore, PostIngestPolicy, ProfileStore, Server,
    MCP_SERVER_TOKEN_REF,
};
use ssh_manager_core::shared::ServerId;

use crate::encryption::{
    convert_plaintext_database_inner, detect_database_file_state, intermediate_path,
    ConversionFailure, ConversionStep, DatabaseFileState, SQLITE_PLAINTEXT_HEADER,
};
use crate::tests_fixture_t0::{align_migration_checksums_to_current_build, fixture_path};
use crate::{AiProviderConfig, DataDirLock, PersistenceError, SqliteProfileStore};

/// Issue #19: Die Umwandlung verlangt die Sperre auf das Datenverzeichnis.
/// Jeder Test liegt in seinem eigenen Temp-Verzeichnis und sperrt es hier.
fn lock_for(db_path: &std::path::Path) -> DataDirLock {
    DataDirLock::acquire_for_database(db_path).expect("Temp-Verzeichnis sperren")
}

/// Die Marker aus Spec 0101 §7. T1 ist **vollständig**:
/// `Secret-0101` (A9, Secrets in der Datenbank) und `Token-0101` (A12,
/// MCP-Token in der Datenbank) sind seit den Commits 6–8 wirklich
/// Datenbankinhalt und damit prüfbar.
const HOST_MARKER: &str = "host-0101.example";
const USER_MARKER: &str = "user-0101";
const HEADER_MARKER: &str = "Header-0101";
const SECRET_MARKER: &str = "Secret-0101";
const TOKEN_MARKER: &str = "Token-0101";

/// Alle fünf Marker — dieselbe Liste für die Prüfung und für die
/// Gegenprobe, damit keine Variante einen Marker vergisst.
const ALL_MARKERS: [&str; 5] = [
    HOST_MARKER,
    USER_MARKER,
    HEADER_MARKER,
    SECRET_MARKER,
    TOKEN_MARKER,
];

/// Derselbe feste Wurzelschlüssel wie in der T0-Fixture — kein Geheimnis.
const TEST_ROOT_KEY: [u8; 32] = [
    0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f, 0x10,
    0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x1b, 0x1c, 0x1d, 0x1e, 0x1f, 0x20,
];

fn test_key() -> DatabaseKey {
    DatabaseKey::from_root_key(&ssh_manager_core::crypto::RootKey::for_tests(TEST_ROOT_KEY))
}

fn other_key() -> DatabaseKey {
    let mut root = TEST_ROOT_KEY;
    root[0] ^= 0xff;
    DatabaseKey::from_root_key(&ssh_manager_core::crypto::RootKey::for_tests(root))
}

/// Sucht `needle` roh in allen Dateien des Verzeichnisses `dir` (nicht nur
/// in den Datenbankdateien) — damit auch eine versehentlich daneben
/// geschriebene Datei auffällt.
fn files_containing(dir: &Path, needle: &str) -> Vec<PathBuf> {
    let mut hits = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return hits;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        if let Ok(bytes) = std::fs::read(&path) {
            if contains(&bytes, needle.as_bytes()) {
                hits.push(path);
            }
        }
    }
    hits
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// Legt die Beispielzeilen mit den Markern an — identisch für die
/// verschlüsselte und die Klartext-Variante, damit T1s Gegenprobe
/// tatsächlich denselben Inhalt vergleicht.
async fn populate_markers(store: &SqliteProfileStore) {
    let now = chrono::Utc::now();
    store
        .create_server(&Server {
            id: ServerId::new(),
            name: "Marker Server".to_string(),
            host: HOST_MARKER.to_string(),
            port: 22,
            username: USER_MARKER.to_string(),
            group_id: None,
            tags: Vec::new(),
            auth: AuthMethod::Agent,
            notes: String::new(),
            jump_host: None,
            post_ingest_policy: PostIngestPolicy::default(),
            ai_injection_check_enabled: false,
            sftp_server_path: None,
            elevation_allowed: true,
            file_transfer_only: false,
            start_directory: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .expect("Server anlegen");
    store
        .ai_provider_store()
        .create(&AiProviderConfig {
            id: ProviderId::new(),
            provider_type: ProviderType::Anthropic,
            display_name: "Marker Provider".to_string(),
            base_url: None,
            model: "claude-sonnet-5".to_string(),
            supports_native_tool_calling: true,
            credential_ref: Some(CredentialRef::new("ai-provider:marker".to_string())),
            is_active: false,
            extra_headers: vec![("X-Test".to_string(), HEADER_MARKER.to_string())],
            attestation_url: None,
            max_tokens_override: None,
            web_research_enabled: true,
            extension_kind: None,
            extension_settings: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .expect("Provider anlegen");

    // T1 (Rest, Commit 8): Secret und MCP-Token liegen seit A9/A12 in
    // dieser Datenbank — also gehören ihre Marker in die Rohdatei-Prüfung.
    // Über den produktiven `CredentialStore`, nicht per rohem SQL: Was der
    // Test sucht, soll genau auf dem Weg hineingekommen sein, den die App
    // benutzt.
    let credentials = store.credential_store(tokio::runtime::Handle::current());
    credentials
        .set(
            &CredentialRef::new("server:marker:password".to_string()),
            SecretString::from(SECRET_MARKER.to_string()),
        )
        .expect("Secret ablegen");
    credentials
        .set(
            &CredentialRef::new(MCP_SERVER_TOKEN_REF.to_string()),
            SecretString::from(TOKEN_MARKER.to_string()),
        )
        .expect("MCP-Token ablegen");
}

// --- A4/A2: Öffnen mit Schlüssel ------------------------------------------

/// T1 (vollständig seit Commit 8, Spec 0101 §7): Eine neue Installation mit
/// `connect_encrypted` — Server, Provider mit Header, Secret und
/// MCP-Token — enthält keinen der fünf Marker im Klartext, in **keiner**
/// Datei des Datenverzeichnisses.
///
/// **Mit eingebauter Gegenprobe.** Derselbe Inhalt wird zusätzlich über
/// `connect_plaintext` in ein zweites Verzeichnis geschrieben; dort müssen
/// die Marker gefunden werden. Ohne diesen zweiten Teil könnte der Test
/// grün sein, weil die Suche nicht funktioniert — und nicht, weil
/// verschlüsselt wurde. Das ist der von §7 verlangte Beleg „Scheitert heute
/// (Hostname im Klartext)", als dauerhafter Bestandteil des Tests statt als
/// einmalige Handprobe.
#[tokio::test(flavor = "multi_thread")]
async fn test_t1_a_fresh_encrypted_database_contains_no_marker_in_plaintext() {
    let dir = tempfile::tempdir().expect("Temp-Verzeichnis");
    let db_path = dir.path().join("smart-ssh.db");
    let key = test_key();

    let store = SqliteProfileStore::connect_encrypted(&db_path, &key)
        .await
        .expect("frische verschlüsselte Datenbank anlegbar");
    populate_markers(&store).await;
    store.pool.close().await;

    let header = std::fs::read(&db_path).expect("Datenbankdatei lesbar");
    assert!(
        !header.starts_with(SQLITE_PLAINTEXT_HEADER),
        "die verschlüsselte Datei darf nicht den Klartext-SQLite-Header tragen"
    );

    for marker in ALL_MARKERS {
        let hits = files_containing(dir.path(), marker);
        assert!(
            hits.is_empty(),
            "Marker {marker} steht im Klartext in: {hits:?}"
        );
    }

    // --- Gegenprobe am Klartext-Weg: dieselbe Suche MUSS dort fündig werden.
    let plain_dir = tempfile::tempdir().expect("Temp-Verzeichnis");
    let plain_path = plain_dir.path().join("smart-ssh.db");
    let plain = SqliteProfileStore::connect_plaintext(&plain_path)
        .await
        .expect("Klartext-Datenbank anlegbar");
    populate_markers(&plain).await;
    plain.pool.close().await;
    for marker in ALL_MARKERS {
        assert!(
            !files_containing(plain_dir.path(), marker).is_empty(),
            "die Gegenprobe findet {marker} im Klartext-Fall nicht — dann prüft der \
             Test oben nichts"
        );
    }
}

/// A4: Eine Klartext-Datei, mit einem Schlüssel geöffnet, ergibt
/// [`PersistenceError::NotReadableWithKey`] — **nicht** `code 7 „out of
/// memory"` aus dem Migrationslauf und nicht den Bibliothekstext „file is
/// not a database".
#[tokio::test(flavor = "multi_thread")]
async fn test_a4_opening_a_plaintext_file_with_a_key_reports_the_key_case() {
    let dir = tempfile::tempdir().expect("Temp-Verzeichnis");
    let db_path = dir.path().join("smart-ssh.db");
    SqliteProfileStore::connect_plaintext(&db_path)
        .await
        .expect("Klartext-Datenbank anlegbar")
        .pool
        .close()
        .await;

    match SqliteProfileStore::connect_encrypted(&db_path, &test_key()).await {
        Err(PersistenceError::NotReadableWithKey) => {}
        Err(other) => panic!("erwartet: NotReadableWithKey, erhalten: {other}"),
        Ok(_) => panic!("eine Klartext-Datei darf sich nicht mit einem Schlüssel öffnen lassen"),
    }

    assert_eq!(
        SqliteProfileStore::connect_encrypted(&db_path, &test_key())
            .await
            .err()
            .expect("Fehler erwartet")
            .classify(),
        crate::ConnectFailureKind::KeyMismatch,
        "der Startdialog braucht D2, nicht den Backup-Rat aus `Other`"
    );
}

/// A4/D2: Eine verschlüsselte Datei mit dem **falschen** Schlüssel ist
/// derselbe Fall — und der Fehlertext enthält kein Schlüsselmaterial.
#[tokio::test(flavor = "multi_thread")]
async fn test_a4_wrong_key_reports_the_key_case_without_key_material() {
    let dir = tempfile::tempdir().expect("Temp-Verzeichnis");
    let db_path = dir.path().join("smart-ssh.db");
    let key = test_key();
    SqliteProfileStore::connect_encrypted(&db_path, &key)
        .await
        .expect("anlegbar")
        .pool
        .close()
        .await;

    let err = SqliteProfileStore::connect_encrypted(&db_path, &other_key())
        .await
        .err()
        .expect("falscher Schlüssel muss scheitern");
    assert!(matches!(err, PersistenceError::NotReadableWithKey));

    let rendered = format!("{err} {err:?}");
    for candidate in [&key, &other_key()] {
        let pragma = candidate.pragma_value();
        let hex = secrecy::ExposeSecret::expose_secret(&pragma)
            .trim_start_matches("x'")
            .trim_end_matches('\'')
            .to_string();
        assert!(
            !rendered.contains(&hex),
            "der Fehlertext enthält Schlüsselmaterial: {rendered}"
        );
    }
}

/// A2, mit Gegenbeweis am echten Fehler: Beim Bauen dieses Commits stand
/// der vollständige Datenbankschlüssel in einer `sqlx`-Fehlermeldung
/// (`near "x'7c83…'": syntax error`, weil der Pragma-Wert ohne
/// Anführungszeichen keine gültige Pragma-Syntax ist). Dieser Test
/// **erzeugt genau diesen Fehler wieder** — mit derselben, bewusst
/// un-zitierten Pragma-Fassung — und belegt zweierlei:
///
/// 1. Der Fehlertext enthält tatsächlich Schlüsselmaterial
///    (`contains_key_material` erkennt es; ohne diese Zusicherung könnte
///    die Redaktion ins Leere greifen).
/// 2. `redact_if_key_bearing` nimmt ihm daraufhin seine Variante, sodass
///    über `Display` nichts mehr durchkommt.
///
/// Die produktive Fassung (`encrypted_connect_options`) erzeugt diesen
/// Fehler nicht mehr — aber die Redaktion muss greifen, falls ein künftiger
/// `sqlx`- oder SQLCipher-Stand wieder eine Anweisung zitiert.
#[tokio::test(flavor = "multi_thread")]
async fn test_a2_a_connect_error_quoting_the_key_is_redacted() {
    let dir = tempfile::tempdir().expect("Temp-Verzeichnis");
    let db_path = dir.path().join("smart-ssh.db");
    let key = test_key();

    // Die alte, fehlerhafte Fassung: Pragma-Wert ohne Anführungszeichen.
    let pragma = key.pragma_value();
    let leaking_options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(&db_path)
        .create_if_missing(true)
        .pragma(
            "key",
            secrecy::ExposeSecret::expose_secret(&pragma).to_string(),
        );
    let err = SqliteProfileStore::connect_with_probe(leaking_options, true)
        .await
        .err()
        .expect("die un-zitierte Pragma-Fassung muss scheitern");

    assert!(
        crate::encryption::contains_key_material(&err.to_string(), &key),
        "Voraussetzung dieses Tests: der rohe Fehlertext enthält den Schlüssel. \
         War: {err}"
    );

    let redacted = crate::encryption::redact_if_key_bearing(err, &key);
    assert!(matches!(redacted, PersistenceError::RedactedConnect));
    assert!(
        !crate::encryption::contains_key_material(&redacted.to_string(), &key),
        "nach der Redaktion darf kein Schlüsselmaterial mehr im Text stehen"
    );
    assert!(
        !crate::encryption::contains_key_material(&format!("{redacted:?}"), &key),
        "auch `Debug` darf nach der Redaktion kein Schlüsselmaterial zeigen"
    );
}

/// A2 (spec-reviewer Runde 1): Die Erkennung greift auch bei einem
/// **gekürzten** Zitat des Schlüssels — der Fall, der vorher durchgegangen
/// wäre. Und sie schlägt nicht bei beliebigem Text an.
#[test]
fn test_a2_key_material_is_detected_even_in_a_truncated_quote() {
    let key = test_key();
    let pragma = key.pragma_value();
    let hex = secrecy::ExposeSecret::expose_secret(&pragma)
        .trim_start_matches("x'")
        .trim_end_matches('\'')
        .to_string();

    assert!(crate::encryption::contains_key_material(&hex, &key));
    // Nur die ersten 16 Hex-Zeichen (so zitiert ein gekürzter Fehlertext).
    assert!(crate::encryption::contains_key_material(
        &format!("near \"x'{}…\": syntax error", &hex[..16]),
        &key
    ));
    // Ein Fenster aus der Mitte.
    assert!(crate::encryption::contains_key_material(
        &format!("irgendwas {} irgendwas", &hex[20..40]),
        &key
    ));
    // Großschreibung.
    assert!(crate::encryption::contains_key_material(
        &hex[..32].to_uppercase(),
        &key
    ));

    // Und keine Falschmeldung: 7 Zeichen sind unter der Fenstergröße,
    // gewöhnlicher Text enthält nichts.
    assert!(!crate::encryption::contains_key_material(&hex[..7], &key));
    assert!(!crate::encryption::contains_key_material(
        "Datenbankverbindung fehlgeschlagen: file is not a database",
        &key
    ));
    assert!(!crate::encryption::contains_key_material("", &key));
}

/// A2: Ein Fehler **ohne** Schlüsselmaterial behält seine Variante — sonst
/// verlöre der Startdialog die Unterscheidung aus Spec 0059 (Fall 4,
/// `PermissionDenied`) und riete beim falschen Problem zum Backup.
#[test]
fn test_a2_redaction_keeps_a_key_free_error_intact() {
    let key = test_key();
    let io_err = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "Permission denied");
    let err = PersistenceError::Connect(sqlx::Error::Io(io_err));

    let kept = crate::encryption::redact_if_key_bearing(err, &key);
    assert_eq!(kept.classify(), crate::ConnectFailureKind::PermissionDenied);
}

/// A2 und §6 „Log/Redaction", mit Gegenbeweis in demselben Test
/// (spec-reviewer Runde 1, blockierender Fund): Der Datenbankschlüssel
/// darf in **keinem** `tracing`-Ereignis auftauchen.
///
/// `sqlx` fasst alle Pragmas zu einer Anweisung zusammen und führt sie
/// durch seinen `QueryLogger` — Vorgabe `DEBUG` für jede Anweisung und
/// `WARN` für eine, die länger als eine Sekunde braucht. Damit stand der
/// vollständige Schlüssel mit `RUST_LOG=debug` bei jedem Verbindungsaufbau
/// und beim Standard-Loglevel `info` auf dem Slow-Statement-Pfad in der
/// Logdatei. `encrypted_connect_options` schaltet das Statement-Log
/// deshalb ab.
///
/// Der Test schneidet den Ereignisstrom auf `TRACE` mit und prüft **beide**
/// Richtungen:
/// 1. mit den produktiven Optionen: kein Schlüsselmaterial im Strom;
/// 2. mit derselben Fassung **ohne** `disable_statement_logging`: der
///    Schlüssel steht darin. Ohne diesen zweiten Teil könnte der Test grün
///    sein, weil der Mitschnitt nichts auffängt.
#[tokio::test(flavor = "multi_thread")]
async fn test_a2_the_database_key_never_appears_in_a_tracing_event() {
    use std::io::Write;
    use std::sync::{Arc, Mutex, OnceLock};

    /// Sammelt alle formatierten Ereignisse in einem Puffer.
    #[derive(Clone, Default)]
    struct SharedBuffer(Arc<Mutex<Vec<u8>>>);

    impl Write for SharedBuffer {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("Puffer").extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for SharedBuffer {
        type Writer = SharedBuffer;
        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }

    // Der Mitschnitt muss **global** sein: `sqlx`s SQLite-Treiber loggt aus
    // einem eigenen Hintergrund-Thread, ein thread-lokaler Subscriber
    // (`with_default`) würde ihn nicht sehen. Ein globaler Default lässt
    // sich nur einmal je Prozess setzen — daher `OnceLock`.
    static BUFFER: OnceLock<SharedBuffer> = OnceLock::new();
    let buffer = BUFFER
        .get_or_init(|| {
            let buffer = SharedBuffer::default();
            let subscriber = tracing_subscriber::fmt()
                .with_writer(buffer.clone())
                .with_max_level(tracing::Level::TRACE)
                .with_ansi(false)
                .finish();
            tracing::subscriber::set_global_default(subscriber)
                .expect("kein anderer globaler Subscriber in dieser Testsuite");
            buffer
        })
        .clone();

    let dir = tempfile::tempdir().expect("Temp-Verzeichnis");
    // **Ein eigener Schlüssel, nicht `test_key()`** (spec-reviewer
    // Runde 2): Der Puffer ist prozessweit, und
    // `test_a2_a_connect_error_quoting_the_key_is_redacted` loggt
    // absichtlich eine schlüsseltragende Anweisung mit `test_key()`. Liefen
    // beide gleichzeitig, wäre dieser Test grundlos rot — und eine
    // sporadisch rote Sicherheitszusicherung wird später beruhigt statt
    // untersucht.
    let key = DatabaseKey::from_root_key(&ssh_manager_core::crypto::RootKey::for_tests([0x5a; 32]));
    let pragma = key.pragma_value();
    let hex = secrecy::ExposeSecret::expose_secret(&pragma)
        .trim_start_matches("x'")
        .trim_end_matches('\'')
        .to_string();

    // --- 1. Produktiver Weg.
    buffer.0.lock().unwrap().clear();
    let store = SqliteProfileStore::connect_encrypted(&dir.path().join("mit-fix.db"), &key)
        .await
        .expect("anlegbar");
    populate_markers(&store).await;
    store.pool.close().await;
    let captured = String::from_utf8_lossy(&buffer.0.lock().unwrap().clone()).to_string();
    assert!(
        !captured.to_ascii_lowercase().contains(&hex),
        "der Datenbankschlüssel steht in einem tracing-Ereignis:\n{captured}"
    );
    assert!(
        !crate::encryption::contains_key_material(&captured, &key),
        "Schlüsselmaterial im tracing-Strom:\n{captured}"
    );

    // --- 2. Gegenbeweis: dieselbe Fassung ohne das Abschalten.
    buffer.0.lock().unwrap().clear();
    let leaking = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(dir.path().join("ohne-fix.db"))
        .create_if_missing(true)
        .foreign_keys(true)
        .pragma(
            "key",
            format!("\"{}\"", secrecy::ExposeSecret::expose_secret(&pragma)),
        )
        .pragma("cipher_log_level", "NONE");
    let leaking_store = SqliteProfileStore::connect_with_probe(leaking, true)
        .await
        .expect("auch ohne das Abschalten öffenbar");
    leaking_store.pool.close().await;
    let captured = String::from_utf8_lossy(&buffer.0.lock().unwrap().clone()).to_string();
    assert!(
        crate::encryption::contains_key_material(&captured, &key),
        "der Gegenbeweis greift nicht — ohne `disable_statement_logging` müsste der \
         Schlüssel im Mitschnitt stehen. Dann prüft Teil 1 nichts:\n{captured}"
    );
}

/// A8: `cipher_log_level` kommt tatsächlich auf der Verbindung an — und der
/// Schlüssel-Pragma davor, sonst wäre die Datei gar nicht lesbar.
/// Gemessen statt angenommen: `sqlx` führt die Pragmas in einer Reihenfolge
/// aus, die diese Crate nicht festlegt.
#[tokio::test(flavor = "multi_thread")]
async fn test_a8_cipher_log_level_is_none() {
    let dir = tempfile::tempdir().expect("Temp-Verzeichnis");
    let db_path = dir.path().join("smart-ssh.db");
    let key = test_key();
    let store = SqliteProfileStore::connect_encrypted(&db_path, &key)
        .await
        .expect("anlegbar");

    let level: String = sqlx::query_scalar("PRAGMA cipher_log_level")
        .fetch_one(&store.pool)
        .await
        .expect("cipher_log_level abfragbar");
    assert!(
        level.eq_ignore_ascii_case("NONE"),
        "cipher_log_level muss NONE sein, war: {level}"
    );
    store.pool.close().await;
}

/// Issue #1243 / RUSTSEC-2026-0459: the bundled SQLCipher must be built on
/// SQLite >= 3.54 (the fix) and really be SQLCipher.
#[tokio::test(flavor = "multi_thread")]
async fn test_bundled_sqlcipher_is_based_on_sqlite_3_54_or_newer() {
    let dir = tempfile::tempdir().expect("temp dir");
    let db_path = dir.path().join("smart-ssh.db");
    let store = SqliteProfileStore::connect_encrypted(&db_path, &test_key())
        .await
        .expect("creatable");

    let cipher: String = sqlx::query_scalar("PRAGMA cipher_version")
        .fetch_one(&store.pool)
        .await
        .expect("cipher_version queryable");
    assert!(!cipher.is_empty(), "not a SQLCipher build");
    let sqlite: String = sqlx::query_scalar("SELECT sqlite_version()")
        .fetch_one(&store.pool)
        .await
        .expect("sqlite_version queryable");
    let mut parts = sqlite
        .split('.')
        .map(|p| p.parse::<u32>().expect("numeric"));
    let (major, minor) = (parts.next().unwrap(), parts.next().unwrap());
    assert!(
        (major, minor) >= (3, 54),
        "SQLite {sqlite} (SQLCipher {cipher}) predates the RUSTSEC-2026-0459 fix"
    );
    store.pool.close().await;
}

// --- A3-Dateizustand (die Erkennung; die Tabelle selbst in Commit 5) -----

#[test]
fn test_a3_file_state_missing_plaintext_and_other() {
    let dir = tempfile::tempdir().expect("Temp-Verzeichnis");
    let missing = dir.path().join("gibt-es-nicht.db");
    assert_eq!(
        detect_database_file_state(&missing).unwrap(),
        DatabaseFileState::Missing
    );

    let empty = dir.path().join("leer.db");
    std::fs::write(&empty, b"").unwrap();
    assert_eq!(
        detect_database_file_state(&empty).unwrap(),
        DatabaseFileState::Missing,
        "0 Byte ohne nichtleere -wal ist *fehlt* (A3, wörtlich)"
    );

    // 0 Byte **mit** nichtleerer -wal ist ausdrücklich nicht *fehlt*.
    std::fs::write(dir.path().join("leer.db-wal"), b"irgendwas").unwrap();
    assert_eq!(
        detect_database_file_state(&empty).unwrap(),
        DatabaseFileState::Other
    );

    let plaintext = dir.path().join("klartext.db");
    std::fs::write(&plaintext, SQLITE_PLAINTEXT_HEADER).unwrap();
    assert_eq!(
        detect_database_file_state(&plaintext).unwrap(),
        DatabaseFileState::Plaintext
    );

    let encrypted = dir.path().join("sonst.db");
    std::fs::write(&encrypted, b"\x17\x42 kein SQLite-Header \x00\x01\x02").unwrap();
    assert_eq!(
        detect_database_file_state(&encrypted).unwrap(),
        DatabaseFileState::Other
    );

    let too_short = dir.path().join("kurz.db");
    std::fs::write(&too_short, b"SQLite").unwrap();
    assert_eq!(
        detect_database_file_state(&too_short).unwrap(),
        DatabaseFileState::Other,
        "kürzer als 16 Byte ist vorhanden, aber kein Klartext-Header"
    );
}

/// A3: Die Erkennung darf die Datei nicht verändern — T8 baut darauf auf
/// („Datenbank nicht geöffnet, Inhalt und mtime gleich").
#[test]
fn test_a3_detecting_the_file_state_changes_neither_content_nor_mtime() {
    let dir = tempfile::tempdir().expect("Temp-Verzeichnis");
    let db_path = dir.path().join("smart-ssh.db");
    std::fs::write(&db_path, b"\x17\x42 verschluesselt sieht so aus \x00").unwrap();
    let before = std::fs::read(&db_path).unwrap();
    let mtime_before = std::fs::metadata(&db_path).unwrap().modified().unwrap();

    assert_eq!(
        detect_database_file_state(&db_path).unwrap(),
        DatabaseFileState::Other
    );

    assert_eq!(std::fs::read(&db_path).unwrap(), before);
    assert_eq!(
        std::fs::metadata(&db_path).unwrap().modified().unwrap(),
        mtime_before
    );
}

/// A3: Ein Lesefehler, der nicht „nicht vorhanden" ist, wird nicht zu
/// *fehlt* verharmlost — sonst liefe die Tabelle auf „neu anlegen" und
/// wollte eine vorhandene Datenbank überschreiben.
#[cfg(unix)]
#[test]
fn test_a3_an_unreadable_file_is_not_reported_as_missing() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("Temp-Verzeichnis");
    let db_path = dir.path().join("smart-ssh.db");
    std::fs::write(&db_path, b"\x17\x42 etwas, das nicht Klartext ist \x00").unwrap();
    std::fs::set_permissions(&db_path, std::fs::Permissions::from_mode(0o000)).unwrap();

    let result = detect_database_file_state(&db_path);
    // Als `root` ist die Datei trotz 0o000 lesbar — dann ist der Zustand
    // *sonst*, nie *fehlt*. Beides ist richtig, `Missing` wäre es nicht.
    match result {
        Err(err) => assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied),
        Ok(state) => assert_eq!(state, DatabaseFileState::Other),
    }

    std::fs::set_permissions(&db_path, std::fs::Permissions::from_mode(0o600)).unwrap();
}

// --- A6/A7: Umwandlung ----------------------------------------------------

/// Kopiert die eingecheckte T0-Fixture in ein Temp-Verzeichnis und richtet
/// ihre Migrations-Prüfsummen auf den laufenden Build aus (Spec 0101 §9
/// Klarstellung 2 — gilt für T0 **und** T4–T6).
async fn fixture_copy(dir: &Path) -> PathBuf {
    let fixture = fixture_path();
    assert!(
        fixture.exists(),
        "T0-Fixture fehlt unter {fixture:?} — s. `tests_fixture_t0`"
    );
    let copy = dir.join("smart-ssh.db");
    std::fs::copy(&fixture, &copy).expect("Fixture kopierbar");
    align_migration_checksums_to_current_build(&copy).await;
    copy
}

/// Zeilenzahlen je Tabelle und `user_version` einer **unverschlüsselten**
/// Datei, von außen gemessen — damit T4 nicht auf die Prüfung vertraut, die
/// in der Umwandlung selbst steckt.
async fn plaintext_snapshot(path: &Path) -> (i64, Vec<(String, i64)>) {
    let options = sqlx::sqlite::SqliteConnectOptions::new().filename(path);
    let mut conn = sqlx::SqliteConnection::connect_with(&options)
        .await
        .expect("Klartext-Datei öffenbar");
    let user_version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    let names: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'table' \
         AND name NOT LIKE 'sqlite_%' ORDER BY name",
    )
    .fetch_all(&mut conn)
    .await
    .unwrap();
    let mut rows = Vec::new();
    for name in names {
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT COUNT(*) FROM \"{name}\""
        )))
        .fetch_one(&mut conn)
        .await
        .unwrap();
        rows.push((name, count));
    }
    conn.close().await.unwrap();
    (user_version, rows)
}

/// Wie [`plaintext_snapshot`], aber für die **verschlüsselte** Datei — und
/// vor allem: **ohne zu migrieren**.
///
/// Nötig seit Spec 0101 A9 (`0015_secrets.sql`): `connect_encrypted` führt
/// die Migrationen aus, also wächst `_sqlx_migrations` beim Öffnen. Wer die
/// Umwandlung (A6) daran misst, was **nach** dem Öffnen in der Datei steht,
/// misst den Build mit — und müsste bei jeder neuen Migration eine Zahl
/// nachziehen, die dann nichts mehr belegt. Diese Fassung sieht die Datei
/// so, wie die Umwandlung sie hinterlassen hat.
async fn encrypted_snapshot(path: &Path, key: &DatabaseKey) -> (i64, Vec<(String, i64)>) {
    let options = crate::encryption::encrypted_connect_options(path, key);
    let mut conn = sqlx::SqliteConnection::connect_with(&options)
        .await
        .expect("verschlüsselte Datei mit dem Schlüssel öffenbar");
    let user_version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    let names: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'table' \
         AND name NOT LIKE 'sqlite_%' ORDER BY name",
    )
    .fetch_all(&mut conn)
    .await
    .unwrap();
    let mut rows = Vec::new();
    for name in names {
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT COUNT(*) FROM \"{name}\""
        )))
        .fetch_one(&mut conn)
        .await
        .unwrap();
        rows.push((name, count));
    }
    conn.close().await.unwrap();
    (user_version, rows)
}

/// T4 (A6, A7): Die eingecheckte Fixture — geschrieben vom Build **vor**
/// SQLCipher (SQLite 3.51.3) — wird umgewandelt. Danach: gleiche
/// Zeilenzahlen je Tabelle, gleiche `user_version`, `journal_mode = wal`,
/// alle 14 Migrationen, kein Marker im Klartext, kein Klartext-Original,
/// und der feldweise verschlüsselte Chatinhalt bleibt mit dem Test-K
/// lesbar.
#[tokio::test(flavor = "multi_thread")]
async fn test_t4_converting_the_pre_sqlcipher_fixture_keeps_everything() {
    let dir = tempfile::tempdir().expect("Temp-Verzeichnis");
    let db_path = fixture_copy(dir.path()).await;
    let key = test_key();

    assert_eq!(
        detect_database_file_state(&db_path).unwrap(),
        DatabaseFileState::Plaintext
    );
    let (expected_user_version, expected_rows) = plaintext_snapshot(&db_path).await;
    assert!(
        expected_rows.iter().any(|(name, _)| name == "servers"),
        "die Fixture muss die Tabelle `servers` tragen: {expected_rows:?}"
    );

    crate::convert_plaintext_database(&db_path, &key, &lock_for(&db_path))
        .await
        .expect("Umwandlung der Fixture muss gelingen (A7)");

    assert_eq!(
        detect_database_file_state(&db_path).unwrap(),
        DatabaseFileState::Other,
        "nach der Umwandlung darf die Datei keinen Klartext-Header mehr tragen"
    );
    assert!(
        !intermediate_path(&db_path).exists(),
        "die Zwischendatei muss nach dem Umbenennen verschwunden sein"
    );

    // **So, wie die Umwandlung die Datei hinterlassen hat** — ohne das
    // Migrieren, das `connect_encrypted` gleich darunter auslöst: gleiche
    // `user_version`, Zeile für Zeile dieselben Tabellen, einschließlich
    // der 14 Einträge in `_sqlx_migrations`.
    let (converted_user_version, converted_rows) = encrypted_snapshot(&db_path, &key).await;
    assert_eq!(converted_user_version, expected_user_version);
    assert_eq!(
        converted_rows, expected_rows,
        "die Umwandlung muss jede Tabelle Zeile für Zeile erhalten"
    );

    let store = SqliteProfileStore::connect_encrypted(&db_path, &key)
        .await
        .expect("umgewandelte Datei mit dem Schlüssel öffenbar");

    let user_version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&store.pool)
        .await
        .unwrap();
    assert_eq!(user_version, expected_user_version);

    let journal_mode: String = sqlx::query_scalar("PRAGMA journal_mode")
        .fetch_one(&store.pool)
        .await
        .unwrap();
    assert!(
        journal_mode.eq_ignore_ascii_case("wal"),
        "journal_mode war {journal_mode}"
    );

    // Nach dem Öffnen trägt die Datei die Migrationen **dieses** Builds:
    // die 14 aus der Fixture plus jede seither hinzugekommene. Die Zahl
    // steht nicht fest im Test — sonst müsste sie bei jeder neuen Migration
    // nachgezogen werden und belegte dann nichts mehr.
    let applied: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM _sqlx_migrations")
        .fetch_one(&store.pool)
        .await
        .unwrap();
    assert_eq!(
        applied,
        sqlx::migrate!().iter().count() as i64,
        "nach dem Öffnen müssen alle Migrationen dieses Builds angewandt sein"
    );

    let servers = store.list_servers().await.expect("Server lesbar");
    assert_eq!(servers.len(), 1);
    assert_eq!(servers[0].host, HOST_MARKER);
    assert_eq!(servers[0].username, USER_MARKER);

    // Der feldweise verschlüsselte Chatinhalt bleibt unter dem Test-K
    // lesbar — die Umwandlung darf die Blobs nicht anfassen. Die
    // Umstellung danach (Issue #113) entschlüsselt ihn mit demselben K.
    let decryption = store
        .decrypt_field_encrypted_content(&ssh_manager_core::crypto::RootKey::for_tests(
            TEST_ROOT_KEY,
        ))
        .await
        .expect("Umstellung nach der Umwandlung gelingt");
    assert!(
        matches!(
            decryption,
            crate::FieldContentDecryption::Completed(report)
                if report.chat_messages.decrypted == 1 && report.removed_total() == 0
        ),
        "der Chatinhalt muss nach der Umwandlung mit dem Test-K entschlüsselbar sein: \
         {decryption:?}"
    );
    let chat = store.chat_session_store();
    let sessions = chat
        .list_sessions_for_server(&servers[0].id)
        .await
        .expect("Sitzungen lesbar");
    assert_eq!(sessions.len(), 1);
    let messages = chat
        .load_session(sessions[0].id)
        .await
        .expect("Chatinhalt mit dem Test-K entschlüsselbar");
    assert!(
        messages.iter().any(|m| matches!(
            &m.content,
            MessageContent::Text(text) if text.contains("Chat-0101")
        )),
        "Chat-Marker nach der Umwandlung nicht mehr entschlüsselbar: {messages:?}"
    );

    store.pool.close().await;

    // Issue #113: Auch der jetzt als Klartext in der Spalte stehende
    // Chatinhalt steht nirgends im Klartext auf der Platte.
    for marker in [HOST_MARKER, USER_MARKER, HEADER_MARKER, "Chat-0101"] {
        let hits = files_containing(dir.path(), marker);
        assert!(
            hits.is_empty(),
            "Marker {marker} steht nach der Umwandlung noch im Klartext in: {hits:?}"
        );
    }
}

/// A6, Schritt 1 — **gemessen statt angenommen** (spec-reviewer Runde 2):
/// Die Umwandlung liest das Ergebnis von `PRAGMA wal_checkpoint(TRUNCATE)`
/// als Zeile mit drei Spalten und bricht bei „busy" ab. Dieser Test prüft,
/// dass eine Datei in `journal_mode = delete` (eine fremde oder sehr alte
/// Datenbank) dabei nicht hängen bleibt — sonst würde die App für genau
/// diese Dateien nicht mehr starten, obwohl sie vorher umgewandelt wurden.
#[tokio::test(flavor = "multi_thread")]
async fn test_a6_a_database_in_delete_journal_mode_still_converts() {
    let dir = tempfile::tempdir().expect("Temp-Verzeichnis");
    let db_path = dir.path().join("smart-ssh.db");

    // Eine vollständige Klartext-Datenbank (mit Migrationen) anlegen und
    // danach auf `journal_mode = delete` umstellen — so, wie eine sehr alte
    // oder von Hand kopierte Datei aussehen kann.
    let store = SqliteProfileStore::connect_plaintext(&db_path)
        .await
        .expect("Klartext-Datenbank anlegbar");
    populate_markers(&store).await;
    store.pool.close().await;
    {
        let options = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&db_path)
            .journal_mode(sqlx::sqlite::SqliteJournalMode::Delete);
        let mut conn = sqlx::SqliteConnection::connect_with(&options)
            .await
            .expect("öffenbar");
        let mode: String = sqlx::query_scalar("PRAGMA journal_mode")
            .fetch_one(&mut conn)
            .await
            .unwrap();
        assert!(
            mode.eq_ignore_ascii_case("delete"),
            "Voraussetzung dieses Tests: journal_mode = delete, war {mode}"
        );
        conn.close().await.unwrap();
    }

    let key = test_key();
    crate::convert_plaintext_database(&db_path, &key, &lock_for(&db_path))
        .await
        .expect("eine Datei in journal_mode = delete muss umwandelbar sein");

    let options = crate::encryption::encrypted_connect_options(&db_path, &key);
    let mut conn = sqlx::SqliteConnection::connect_with(&options)
        .await
        .expect("umgewandelte Datei öffenbar");
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM servers")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(count, 1, "die Zeile muss die Umwandlung überlebt haben");
    let mode: String = sqlx::query_scalar("PRAGMA journal_mode")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert!(mode.eq_ignore_ascii_case("wal"), "journal_mode war {mode}");
    conn.close().await.unwrap();

    assert!(files_containing(dir.path(), "host-0101.example").is_empty());
}

/// T5 (A6, Abbruch): Fehlerinjektion nach Schritt 2 und nach Schritt 3.
/// Danach muss das Original inhaltsgleich sein, es darf keine
/// Zwischendatei liegen, und der nächste Start muss die Umwandlung
/// nachholen können.
#[tokio::test(flavor = "multi_thread")]
async fn test_t5_an_aborted_conversion_leaves_the_original_usable() {
    for abort_after in [
        ConversionStep::AfterEncryptedCopy,
        ConversionStep::AfterVerification,
    ] {
        let dir = tempfile::tempdir().expect("Temp-Verzeichnis");
        let db_path = fixture_copy(dir.path()).await;
        let key = test_key();
        let (expected_user_version, expected_rows) = plaintext_snapshot(&db_path).await;

        let err =
            convert_plaintext_database_inner(&db_path, &key, &lock_for(&db_path), &mut |step| {
                if step == abort_after {
                    Err(ConversionFailure::Verification(
                        "Fehlerinjektion (T5)".to_string(),
                    ))
                } else {
                    Ok(())
                }
            })
            .await
            .err()
            .unwrap_or_else(|| panic!("{abort_after:?}: die Umwandlung musste scheitern"));
        assert!(matches!(err, ConversionFailure::Verification(_)));

        assert!(
            !intermediate_path(&db_path).exists(),
            "{abort_after:?}: die Zwischendatei muss entfernt sein"
        );
        assert_eq!(
            detect_database_file_state(&db_path).unwrap(),
            DatabaseFileState::Plaintext,
            "{abort_after:?}: das Original muss unverändert Klartext sein"
        );
        assert_eq!(
            plaintext_snapshot(&db_path).await,
            (expected_user_version, expected_rows.clone()),
            "{abort_after:?}: das Original muss inhaltsgleich sein"
        );

        // Der nächste Start wandelt um — ohne Spur des Abbruchs.
        crate::convert_plaintext_database(&db_path, &key, &lock_for(&db_path))
            .await
            .unwrap_or_else(|e| panic!("{abort_after:?}: zweiter Versuch muss gelingen: {e}"));
        // Gemessen **vor** dem Migrieren (s. `encrypted_snapshot`): Hier
        // geht es um das Ergebnis der Umwandlung, nicht um den
        // Migrationsstand dieses Builds.
        assert_eq!(
            encrypted_snapshot(&db_path, &key).await.1,
            expected_rows,
            "{abort_after:?}: der zweite Versuch muss jede Zeile erhalten"
        );
        let store = SqliteProfileStore::connect_encrypted(&db_path, &key)
            .await
            .expect("nach dem zweiten Versuch öffenbar");
        store.pool.close().await;
    }
}

/// T6 (A6, WAL): Eine Zeile, die nur im WAL des Originals steht, muss nach
/// der Umwandlung vorhanden sein — und neben der neuen Datei darf keine
/// alte `-wal` liegen bleiben (sie gehörte zu einer anderen Datenbank).
///
/// **Umgewandelt wird eine Kopie** (Spec 0101, Klarstellung 7): Damit der
/// Inhalt im WAL stehen bleibt, darf die Klartext-Verbindung nicht
/// geschlossen werden — ein `close()` checkt den WAL in die Datei ein, und
/// der Test prüfte dann nichts mehr. Eine offene Verbindung sperrt unter
/// Windows aber das Umbenennen der Datei (`os error 32`), woran die
/// Umwandlung scheitert. Deshalb wandern Datei, `-wal` und `-shm` nach dem
/// Schreiben in ein zweites Verzeichnis; umgewandelt wird die Kopie, auf
/// die kein Handle offen ist, und an ihr wird auch die Voraussetzung
/// „nichtleeres `-wal` daneben" geprüft. Der Produktivcode bleibt
/// unverändert — eine zweite laufende Instanz bricht die Umwandlung
/// weiterhin ab (T20).
#[tokio::test(flavor = "multi_thread")]
async fn test_t6_a_row_only_in_the_original_wal_survives_the_conversion() {
    let origin = tempfile::tempdir().expect("Temp-Verzeichnis");
    let origin_db = fixture_copy(origin.path()).await;
    let key = test_key();

    // Eine zweite Zeile schreiben und die Verbindung hart fallen lassen,
    // ohne `pool.close()` — dann bleibt der Inhalt im WAL stehen (dieselbe
    // gemessene Mechanik wie in `tests_raw_file`).
    let wal_only_host = "host-0101-wal.example";
    {
        let store = SqliteProfileStore::connect_plaintext(&origin_db)
            .await
            .expect("Fixture-Kopie öffenbar");
        let now = chrono::Utc::now();
        store
            .create_server(&Server {
                id: ServerId::new(),
                name: "Nur im WAL".to_string(),
                host: wal_only_host.to_string(),
                port: 22,
                username: USER_MARKER.to_string(),
                group_id: None,
                tags: Vec::new(),
                auth: AuthMethod::Agent,
                notes: String::new(),
                jump_host: None,
                post_ingest_policy: PostIngestPolicy::default(),
                ai_injection_check_enabled: false,
                sftp_server_path: None,
                elevation_allowed: true,
                file_transfer_only: false,
                start_directory: None,
                created_at: now,
                updated_at: now,
            })
            .await
            .expect("zweiten Server anlegen");
        std::mem::forget(store);
    }

    // Die Kopie, auf die kein Handle offen ist (Klarstellung 7). Der
    // Dateiname bleibt `smart-ssh.db`, damit die Beinamen weiter passen.
    let sidecar = |base: &Path, suffix: &str| -> PathBuf {
        let mut name = base.as_os_str().to_os_string();
        name.push(suffix);
        PathBuf::from(name)
    };
    let dir = tempfile::tempdir().expect("zweites Temp-Verzeichnis");
    let db_path = dir.path().join("smart-ssh.db");
    std::fs::copy(&origin_db, &db_path).expect("Datenbankdatei kopierbar");
    let wal = sidecar(&db_path, "-wal");
    std::fs::copy(sidecar(&origin_db, "-wal"), &wal).expect("-wal kopierbar");
    // `-shm` gehört dazu, existiert aber nicht auf jeder Plattform.
    let origin_shm = sidecar(&origin_db, "-shm");
    if origin_shm.exists() {
        std::fs::copy(&origin_shm, sidecar(&db_path, "-shm")).expect("-shm kopierbar");
    }

    assert!(
        std::fs::metadata(&wal)
            .map(|m| m.len() > 0)
            .unwrap_or(false),
        "Voraussetzung von T6: es muss ein nichtleeres -wal neben der Kopie liegen"
    );

    // Und die Zeile muss wirklich **nur** im WAL stehen. Läge sie schon in
    // der Datenbankdatei (eingecheckt), wäre der Test tautologisch: Er
    // prüfte dann nicht, dass die Umwandlung den WAL mitnimmt.
    let contains_marker = |path: &Path| {
        let needle = wal_only_host.as_bytes();
        std::fs::read(path)
            .map(|bytes| bytes.windows(needle.len()).any(|w| w == needle))
            .unwrap_or(false)
    };
    assert!(
        !contains_marker(&db_path),
        "Voraussetzung von T6: die Zeile darf noch nicht in der Datenbankdatei stehen"
    );
    assert!(
        contains_marker(&wal),
        "Voraussetzung von T6: die Zeile muss im kopierten -wal stehen"
    );

    crate::convert_plaintext_database(&db_path, &key, &lock_for(&db_path))
        .await
        .expect("Umwandlung mit nichtleerem WAL muss gelingen");

    assert!(
        !wal.exists(),
        "die alte -wal darf nicht neben der neuen Datei liegen bleiben"
    );
    for suffix in ["-shm", "-journal"] {
        let mut name = db_path.as_os_str().to_os_string();
        name.push(suffix);
        assert!(
            !PathBuf::from(&name).exists(),
            "alte {suffix}-Datei liegt noch neben der neuen Datei"
        );
    }

    let store = SqliteProfileStore::connect_encrypted(&db_path, &key)
        .await
        .expect("umgewandelte Datei öffenbar");
    let servers = store.list_servers().await.expect("Server lesbar");
    assert!(
        servers.iter().any(|s| s.host == wal_only_host),
        "die nur im WAL stehende Zeile fehlt nach der Umwandlung: {:?}",
        servers.iter().map(|s| &s.host).collect::<Vec<_>>()
    );
    store.pool.close().await;

    assert!(
        files_containing(dir.path(), wal_only_host).is_empty(),
        "der WAL-Marker steht noch im Klartext"
    );
}

/// T19 (Fremde Zwischendatei): Was an der Stelle der Zwischendatei liegt,
/// wird verworfen — nie als fertige Umwandlung übernommen.
#[tokio::test(flavor = "multi_thread")]
async fn test_t19_a_foreign_intermediate_file_is_discarded_not_adopted() {
    let dir = tempfile::tempdir().expect("Temp-Verzeichnis");
    let db_path = fixture_copy(dir.path()).await;
    let key = test_key();
    let (_, expected_rows) = plaintext_snapshot(&db_path).await;

    let tmp = intermediate_path(&db_path);
    std::fs::write(&tmp, b"fremder Inhalt, der nie eine Datenbank war").unwrap();
    // Dazu noch eine fremde `-wal` der Zwischendatei, die sonst auf die
    // neue Datei angewandt werden könnte.
    let mut tmp_wal = tmp.as_os_str().to_os_string();
    tmp_wal.push("-wal");
    std::fs::write(PathBuf::from(&tmp_wal), b"fremdes WAL").unwrap();

    crate::convert_plaintext_database(&db_path, &key, &lock_for(&db_path))
        .await
        .expect("die fremde Zwischendatei darf die Umwandlung nicht aufhalten");

    assert!(!tmp.exists(), "die Zwischendatei muss verschwunden sein");
    // Vor dem Migrieren gemessen (s. `encrypted_snapshot`) — die Frage ist,
    // was die Umwandlung hinterlassen hat.
    assert_eq!(
        encrypted_snapshot(&db_path, &key).await.1,
        expected_rows,
        "das Ergebnis muss die umgewandelte Datenbank sein, nicht die fremde Datei"
    );
    let store = SqliteProfileStore::connect_encrypted(&db_path, &key)
        .await
        .expect("das Ergebnis muss die umgewandelte Datenbank sein, nicht die fremde Datei");
    store.pool.close().await;

    assert!(
        files_containing(dir.path(), "fremder Inhalt").is_empty(),
        "Reste der fremden Zwischendatei liegen noch im Verzeichnis"
    );
}

/// T20 (Symlink): Ist `smart-ssh.db` eine symbolische Verknüpfung auf eine
/// Klartext-Datei, wird **nicht** umgewandelt — Ziel und Verknüpfung
/// bleiben unverändert, und es entsteht keine verschlüsselte Datei.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn test_t20_a_symlinked_database_is_not_converted() {
    let dir = tempfile::tempdir().expect("Temp-Verzeichnis");
    let target = fixture_copy(dir.path()).await;
    let renamed_target = dir.path().join("echte-datenbank.db");
    std::fs::rename(&target, &renamed_target).unwrap();
    let link = dir.path().join("smart-ssh.db");
    std::os::unix::fs::symlink(&renamed_target, &link).unwrap();

    let target_before = std::fs::read(&renamed_target).unwrap();
    let key = test_key();

    let err = crate::convert_plaintext_database(&link, &key, &lock_for(&link))
        .await
        .expect_err("ein Symlink darf nicht umgewandelt werden");
    assert!(
        matches!(err, ConversionFailure::Symlink),
        "erwartet: Symlink, erhalten: {err}"
    );

    assert_eq!(
        std::fs::read(&renamed_target).unwrap(),
        target_before,
        "die Zieldatei muss unverändert bleiben"
    );
    assert!(
        std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink(),
        "die Verknüpfung muss eine Verknüpfung bleiben"
    );
    assert_eq!(
        std::fs::read_link(&link).unwrap(),
        renamed_target,
        "die Verknüpfung muss auf dasselbe Ziel zeigen"
    );
    assert!(
        !intermediate_path(&link).exists(),
        "es darf keine Zwischendatei entstanden sein"
    );
    assert_eq!(
        detect_database_file_state(&renamed_target).unwrap(),
        DatabaseFileState::Plaintext,
        "das Ziel darf nicht verschlüsselt worden sein"
    );

    // Und der Startfehler sagt es als eigener Fall, nicht als „beschädigt".
    assert_eq!(
        PersistenceError::Conversion(ConversionFailure::Symlink).classify(),
        crate::ConnectFailureKind::SymlinkedDatabase
    );
}

/// A6, Schritt 4: Nach der Umwandlung liegt kein Klartext-Original mehr —
/// und auf Unix trägt die neue Datei 0600.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn test_a6_converted_file_has_owner_only_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("Temp-Verzeichnis");
    let db_path = fixture_copy(dir.path()).await;
    crate::convert_plaintext_database(&db_path, &test_key(), &lock_for(&db_path))
        .await
        .expect("Umwandlung");

    let mode = std::fs::metadata(&db_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "Rechte waren {mode:o}");
}

/// A6, Schritt 1/4: Der Pfad auf eine Datei, die es nicht gibt, darf nicht
/// still eine leere „umgewandelte" Datenbank hinterlassen — sonst wäre eine
/// verlorene Datei nicht von einer erfolgreich umgewandelten zu
/// unterscheiden.
#[tokio::test(flavor = "multi_thread")]
async fn test_a6_converting_a_missing_file_fails_without_creating_anything() {
    let dir = tempfile::tempdir().expect("Temp-Verzeichnis");
    let db_path = dir.path().join("gibt-es-nicht.db");

    let err = crate::convert_plaintext_database(&db_path, &test_key(), &lock_for(&db_path))
        .await
        .expect_err("ohne Original darf nichts umgewandelt werden");
    assert!(matches!(err, ConversionFailure::Io(_)), "erhalten: {err}");
    assert!(!db_path.exists());
    assert!(!intermediate_path(&db_path).exists());
}

/// Issue #19: Die Umwandlung läuft nur unter der Sperre auf **genau dem**
/// Verzeichnis der Datei. Eine Sperre auf ein anderes Verzeichnis (etwa
/// weil ein anderer Prozess das eigentliche hält und dieser hier nur ein
/// fremdes sperren konnte) reicht nicht — und die Klartext-Datei bleibt
/// bytegleich, ohne Zwischendatei.
#[tokio::test(flavor = "multi_thread")]
async fn test_issue_19_conversion_refuses_without_the_lock_on_its_directory() {
    let dir = tempfile::tempdir().expect("Temp-Verzeichnis");
    let db_path = fixture_copy(dir.path()).await;
    let before = std::fs::read(&db_path).unwrap();
    let elsewhere = tempfile::tempdir().expect("zweites Temp-Verzeichnis");
    let foreign_lock = DataDirLock::acquire(elsewhere.path()).unwrap();

    let err = crate::convert_plaintext_database(&db_path, &test_key(), &foreign_lock)
        .await
        .expect_err("ohne Sperre auf das eigene Verzeichnis darf nichts umgewandelt werden");

    assert!(
        matches!(err, ConversionFailure::DataDirectoryNotLocked),
        "erhalten: {err}"
    );
    assert_eq!(std::fs::read(&db_path).unwrap(), before, "Datei verändert");
    assert!(!intermediate_path(&db_path).exists());
    assert_eq!(
        detect_database_file_state(&db_path).unwrap(),
        DatabaseFileState::Plaintext
    );
    assert_eq!(
        PersistenceError::Conversion(ConversionFailure::DataDirectoryNotLocked).classify(),
        crate::ConnectFailureKind::ConversionFailed
    );
}

/// Issue #42: Scheitert der Start an einer Migration, die dieser Build nicht
/// kennt (`SchemaTooNew`, Spec 0059 Fall 1), ist der Pool geschlossen,
/// **bevor** der Fehler beim Aufrufer ankommt — nicht erst irgendwann im
/// Hintergrund, nachdem `Drop` gelaufen ist.
///
/// Geprüft wird direkt nach der Rückkehr, ohne `sleep` und ohne `yield`:
///
/// - **Keine `-wal`/`-shm`-Datei neben der Datenbank.** Die Datenbank läuft
///   im WAL-Modus; schon der Lesezugriff des Migrators legt beide Dateien
///   an, und erst das Schließen der letzten Verbindung räumt sie weg. Das
///   ist auf jeder Plattform beobachtbar (SQLite löscht sie beim sauberen
///   Schließen überall) und ist der Teil, der gegen den alten Stand
///   scheitert: Dort schließt der Hintergrund-Thread von `sqlx` die
///   Verbindung erst nach dem `Drop` des Pools.
/// - **Die Datei lässt sich sofort umbenennen.** Unter Windows scheitert
///   das an einer noch offenen Verbindung; auf Unix ist es nur eine
///   zusätzliche Absicherung, dass der Aufrufer die Datei gleich weiter
///   benutzen kann (z. B. für „Neu anfangen" aus Spec 0101).
#[tokio::test(flavor = "multi_thread")]
async fn test_issue_42_a_schema_too_new_failure_closes_the_pool_before_returning() {
    let dir = tempfile::tempdir().expect("Temp-Verzeichnis");
    let db_path = dir.path().join("smart-ssh.db");
    let key = test_key();
    SqliteProfileStore::connect_encrypted(&db_path, &key)
        .await
        .expect("anlegbar")
        .close()
        .await;
    let max_known = crate::test_support::max_known_migration_version();
    let future_version = max_known + 1;
    crate::test_support::apply_future_migration(
        &db_path,
        Some(&key),
        future_version,
        "future_release",
        "CREATE TABLE future_release_table (id INTEGER PRIMARY KEY);\n",
    )
    .await;
    let side_files = |suffix: &str| {
        let mut name = db_path.as_os_str().to_owned();
        name.push(suffix);
        PathBuf::from(name)
    };
    for suffix in ["-wal", "-shm"] {
        assert!(
            !side_files(suffix).exists(),
            "Vorbedingung: vor dem Start liegt keine {suffix}-Datei da"
        );
    }

    let err = SqliteProfileStore::connect_encrypted(&db_path, &key)
        .await
        .err()
        .expect("eine Datenbank aus einem neueren Release darf sich nicht öffnen");

    // Sofort, ohne `sleep`/`yield`: die Verbindung ist zu.
    for suffix in ["-wal", "-shm"] {
        assert!(
            !side_files(suffix).exists(),
            "{suffix}-Datei liegt nach dem gescheiterten Start noch da — der Pool ist \
             nicht geschlossen"
        );
    }
    let renamed = dir.path().join("smart-ssh.db.renamed");
    std::fs::rename(&db_path, &renamed)
        .expect("die Datenbankdatei lässt sich direkt nach dem Fehler umbenennen");
    std::fs::rename(&renamed, &db_path).expect("und wieder zurück");

    // Der Fehler selbst ist unverändert.
    assert!(
        matches!(
            err,
            PersistenceError::Migrate(sqlx::migrate::MigrateError::VersionMissing(v))
                if v == future_version
        ),
        "erwartet: Migrate(VersionMissing({future_version})), erhalten: {err:?}"
    );
    assert_eq!(
        err.classify(),
        crate::ConnectFailureKind::SchemaTooNew {
            applied_version: future_version,
            max_known_version: max_known,
        }
    );
}

// --- Issue #1719: eine neu angelegte Datenbank übernimmt keine alten Dateien ---

/// A new database has all move markers set from the start (nothing in
/// `settings.json` / `host_keys.json` belongs to it); reopening it leaves them
/// as they are, and an existing database keeps its state.
#[tokio::test(flavor = "multi_thread")]
async fn test_1719_a_new_encrypted_database_starts_with_all_moves_done() {
    let dir = tempfile::tempdir().expect("Temp-Verzeichnis");
    let db_path = dir.path().join("smart-ssh.db");
    let key = test_key();

    let store = SqliteProfileStore::connect_encrypted(&db_path, &key)
        .await
        .expect("anlegbar");
    let security = store.security_store(tokio::runtime::Handle::current());
    let state = security.migration_state().await.unwrap();
    assert!(state.settings_done && state.host_keys_done && state.mcp_token_done);
    store.pool.close().await;

    // An existing database whose move is pending (created before the move
    // existed) is not marked by opening it.
    let reopened = SqliteProfileStore::connect_encrypted(&db_path, &key)
        .await
        .expect("öffnenbar");
    let security = reopened.security_store(tokio::runtime::Handle::current());
    security.reset_settings_move().await.unwrap();
    reopened.pool.close().await;
    let again = SqliteProfileStore::connect_encrypted(&db_path, &key)
        .await
        .expect("öffnenbar");
    let state = again
        .security_store(tokio::runtime::Handle::current())
        .migration_state()
        .await
        .unwrap();
    assert!(
        !state.settings_done,
        "an existing database is not re-marked"
    );
}

/// A move marker is in the main file, not only in the WAL: deleting the `-wal`
/// of a store that was not closed (here: copying the main file alone) must not
/// bring the move back. Covers a new database and a marker set later.
#[tokio::test(flavor = "multi_thread")]
async fn test_1719_move_markers_survive_losing_the_wal_without_closing() {
    let dir = tempfile::tempdir().expect("Temp-Verzeichnis");
    let db_path = dir.path().join("smart-ssh.db");
    let key = test_key();

    // New database, pool still open: only the main file is copied.
    let store = SqliteProfileStore::connect_encrypted(&db_path, &key)
        .await
        .expect("anlegbar");
    let copy_a = dir.path().join("copy-a.db");
    std::fs::copy(&db_path, &copy_a).expect("copies the main file only");
    let a = SqliteProfileStore::connect_encrypted(&copy_a, &key)
        .await
        .expect("the copy without -wal opens");
    assert_eq!(move_markers(&a).await, (true, true, true));
    a.close().await;

    // A marker set on an open store.
    let security = store.security_store(tokio::runtime::Handle::current());
    security.reset_settings_move().await.unwrap();
    store.close().await;
    let store = SqliteProfileStore::connect_encrypted(&db_path, &key)
        .await
        .expect("öffnenbar");
    let security = store.security_store(tokio::runtime::Handle::current());
    security.mark_settings_done().await.unwrap();
    let copy_b = dir.path().join("copy-b.db");
    std::fs::copy(&db_path, &copy_b).expect("copies the main file only");
    let b = SqliteProfileStore::connect_encrypted(&copy_b, &key)
        .await
        .expect("the copy without -wal opens");
    assert_eq!(move_markers(&b).await, (true, true, true));
}

/// The marking of a new database on its own: with the automatic checkpoint
/// off, the marker is in the main file only because `mark_new_database_moved`
/// checkpoints it itself. Without that checkpoint the copy has no marker table.
#[tokio::test(flavor = "multi_thread")]
async fn test_1719_marking_a_new_database_checkpoints_without_autocheckpoint() {
    let dir = tempfile::tempdir().expect("Temp-Verzeichnis");
    let db_path = dir.path().join("smart-ssh.db");
    let key = test_key();
    let options = crate::encryption::encrypted_connect_options(&db_path, &key)
        .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
        .pragma("wal_autocheckpoint", "0");
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .expect("anlegbar");
    SqliteProfileStore::mark_new_database_moved(&pool, true)
        .await
        .expect("markiert");
    let copy = dir.path().join("copy.db");
    std::fs::copy(&db_path, &copy).expect("copies the main file only");
    let copy_pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(crate::encryption::encrypted_connect_options(&copy, &key))
        .await
        .expect("the copy without -wal opens");
    let flags: (i64, i64, i64) = sqlx::query_as(
        "SELECT settings_done, host_keys_done, mcp_token_done FROM security_data_migration WHERE id = 1",
    )
    .fetch_one(&copy_pool)
    .await
    .expect("the marker is in the main file");
    assert_eq!(flags, (1, 1, 1));
    copy_pool.close().await;
    pool.close().await;
}

/// Issue #2111: a database created empty is settled for the programs per file
/// type in the same transaction as its move markers, so an interrupted first
/// open cannot make the next start adopt a `settings.json` entry written
/// without the key. An existing database is not settled.
#[tokio::test(flavor = "multi_thread")]
async fn test_2111_a_new_database_is_settled_with_the_markers_and_an_old_one_is_not() {
    let dir = tempfile::tempdir().expect("Temp-Verzeichnis");
    let key = test_key();
    // The marking alone, before any migration ran: the settled row is there.
    let options = crate::encryption::encrypted_connect_options(&dir.path().join("a.db"), &key);
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .expect("anlegbar");
    SqliteProfileStore::mark_new_database_moved(&pool, true)
        .await
        .expect("markiert");
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM security_programs_settled")
        .fetch_one(&pool)
        .await
        .expect("the row is written with the markers");
    assert_eq!(rows, 1);
    pool.close().await;

    // The first open was interrupted after the marking, before the
    // migrations: the reopen through the normal path keeps the database
    // settled and moved.
    let interrupted = SqliteProfileStore::connect_encrypted(&dir.path().join("a.db"), &key)
        .await
        .expect("reopens after the interrupted first open");
    assert_eq!(move_markers(&interrupted).await, (true, true, true));
    let security = interrupted.security_store(tokio::runtime::Handle::current());
    assert!(security.programs_settled().await.unwrap());
    assert_eq!(
        security
            .get_setting(crate::FILE_TYPE_PROGRAMS_KEY)
            .await
            .unwrap(),
        None
    );
    interrupted.close().await;

    let db_path = dir.path().join("smart-ssh.db");
    let store = SqliteProfileStore::connect_encrypted(&db_path, &key)
        .await
        .expect("anlegbar");
    let security = store.security_store(tokio::runtime::Handle::current());
    assert!(security.programs_settled().await.unwrap());
    assert_eq!(
        security
            .get_setting(crate::FILE_TYPE_PROGRAMS_KEY)
            .await
            .unwrap(),
        None,
        "no value is needed: the settled row says there is nothing to adopt"
    );
    store.close().await;

    // A database from before the setting: migrations up to 0039 only.
    let old_path = dir.path().join("old.db");
    {
        let mut conn = sqlx::SqliteConnection::connect_with(
            &crate::encryption::encrypted_connect_options(&old_path, &key),
        )
        .await
        .expect("creates the encrypted file");
        let migrator = sqlx::migrate!();
        let upto_0039: Vec<_> = migrator
            .iter()
            .filter(|m| m.version <= 39)
            .cloned()
            .collect();
        sqlx::migrate::Migrator {
            migrations: upto_0039.into(),
            ..sqlx::migrate::Migrator::DEFAULT
        }
        .run(&mut conn)
        .await
        .expect("history up to 0039 applies");
        conn.close().await.expect("closes");
    }
    let old = SqliteProfileStore::connect_encrypted(&old_path, &key)
        .await
        .expect("öffnenbar");
    assert!(
        !old.security_store(tokio::runtime::Handle::current())
            .programs_settled()
            .await
            .unwrap(),
        "an existing database may still adopt the legacy value"
    );
    old.close().await;
}

/// The "programs settled" table is defined twice (migration 0040 and
/// `security_store::mark_programs_settled`, called by `mark_new_database_moved`); `IF NOT EXISTS` would hide a drift.
#[tokio::test(flavor = "multi_thread")]
async fn test_2111_the_settled_table_of_a_new_database_matches_migration_0040() {
    async fn sql(store: &SqliteProfileStore) -> String {
        sqlx::query_scalar(
            "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'security_programs_settled'",
        )
        .fetch_one(&store.pool)
        .await
        .map(|sql: String| sql.split_whitespace().collect::<Vec<_>>().join(" "))
        .expect("table exists")
    }
    let dir = tempfile::tempdir().expect("Temp-Verzeichnis");
    let new_db = SqliteProfileStore::connect_encrypted(&dir.path().join("new.db"), &test_key())
        .await
        .expect("anlegbar");
    let migrated = SqliteProfileStore::connect_plaintext(&dir.path().join("m.db"))
        .await
        .expect("anlegbar");
    assert_eq!(sql(&new_db).await, sql(&migrated).await);
}

/// The marker states of an opened store, as `(settings, host keys, MCP token)`.
async fn move_markers(store: &SqliteProfileStore) -> (bool, bool, bool) {
    let state = store
        .security_store(tokio::runtime::Handle::current())
        .migration_state()
        .await
        .expect("Vermerke lesbar");
    (
        state.settings_done,
        state.host_keys_done,
        state.mcp_token_done,
    )
}

/// The SQL text of the `security_data_migration` table as SQLite stored it,
/// with whitespace normalised.
async fn marker_table_sql(store: &SqliteProfileStore) -> String {
    sqlx::query_scalar(
        "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'security_data_migration'",
    )
    .fetch_one(&store.pool)
    .await
    .map(|sql: String| sql.split_whitespace().collect::<Vec<_>>().join(" "))
    .expect("table exists")
}

/// The marker table is defined twice (migration 0034 and
/// `mark_new_database_moved`); `IF NOT EXISTS` would hide a drift between
/// them, so both shapes must be identical.
#[tokio::test(flavor = "multi_thread")]
async fn test_1719_the_marker_table_of_a_new_database_matches_migration_0034() {
    let dir = tempfile::tempdir().expect("Temp-Verzeichnis");
    let key = test_key();
    let new_db = SqliteProfileStore::connect_encrypted(&dir.path().join("new.db"), &key)
        .await
        .expect("anlegbar");
    // A database that already has migration history gets the table from the
    // migrations alone.
    let migrated_path = dir.path().join("migrated.db");
    let migrated = SqliteProfileStore::connect_plaintext(&migrated_path)
        .await
        .expect("anlegbar");

    assert_eq!(
        marker_table_sql(&new_db).await,
        marker_table_sql(&migrated).await
    );
}

/// Old data, new version: an encrypted database whose migration history stops
/// at 0033 is an existing database, not a new one. Its markers stay 0 so the
/// settings and host keys in the files are moved, not removed unread.
#[tokio::test(flavor = "multi_thread")]
async fn test_1719_an_upgraded_database_keeps_its_moves_pending() {
    let dir = tempfile::tempdir().expect("Temp-Verzeichnis");
    let db_path = dir.path().join("smart-ssh.db");
    let key = test_key();
    {
        let mut conn = sqlx::SqliteConnection::connect_with(
            &crate::encryption::encrypted_connect_options(&db_path, &key),
        )
        .await
        .expect("creates the encrypted file");
        let migrator = sqlx::migrate!();
        let upto_0033: Vec<_> = migrator
            .iter()
            .filter(|m| m.version <= 33)
            .cloned()
            .collect();
        assert!(upto_0033.len() < migrator.iter().count());
        sqlx::migrate::Migrator {
            migrations: upto_0033.into(),
            ..sqlx::migrate::Migrator::DEFAULT
        }
        .run(&mut conn)
        .await
        .expect("history up to 0033 applies");
        conn.close().await.expect("closes");
    }

    let upgraded = SqliteProfileStore::connect_encrypted(&db_path, &key)
        .await
        .expect("upgrade opens");

    assert_eq!(move_markers(&upgraded).await, (false, false, false));
}

/// Start-up file states that count as "missing": a zero-byte database file,
/// with and without empty companion files, is a new database.
#[tokio::test(flavor = "multi_thread")]
async fn test_1719_a_zero_byte_database_file_is_a_new_database() {
    for companions in [false, true] {
        let dir = tempfile::tempdir().expect("Temp-Verzeichnis");
        let db_path = dir.path().join("smart-ssh.db");
        std::fs::write(&db_path, b"").unwrap();
        if companions {
            for suffix in ["-wal", "-shm"] {
                let mut name = db_path.as_os_str().to_owned();
                name.push(suffix);
                std::fs::write(PathBuf::from(name), b"").unwrap();
            }
        }

        let store = SqliteProfileStore::connect_encrypted(&db_path, &test_key())
            .await
            .expect("a zero-byte file opens as a new database");

        assert_eq!(
            move_markers(&store).await,
            (true, true, true),
            "companions: {companions}"
        );
    }
}

/// Master-password mode opens the database with a key derived from the
/// unwrapped root key; the new-database rule does not depend on how the key
/// was obtained.
#[tokio::test(flavor = "multi_thread")]
async fn test_1719_a_new_database_in_master_password_mode_starts_with_all_moves_done() {
    let password = SecretString::from("a master password of length");
    let root = ssh_manager_core::crypto::RootKey::for_tests(TEST_ROOT_KEY);
    let wrapped = ssh_manager_core::crypto::wrap_root_key(&root, &password).expect("wraps");
    let unwrapped =
        ssh_manager_core::crypto::unwrap_root_key(&wrapped, &password).expect("unwraps");
    let key = DatabaseKey::from_root_key(&unwrapped);
    let dir = tempfile::tempdir().expect("Temp-Verzeichnis");

    let store = SqliteProfileStore::connect_encrypted(&dir.path().join("smart-ssh.db"), &key)
        .await
        .expect("anlegbar");

    assert_eq!(move_markers(&store).await, (true, true, true));
}
