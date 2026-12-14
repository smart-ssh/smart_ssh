//! Spec 0101, T11 (A10/A11) — ohne die Variante *übersprungen*, die erst
//! mit A11.1 in Etappe 3 entsteht.
//!
//! **Multi-Thread-Runtime** wie in `crate::database_startup::tests`: Der
//! Datenbank-`CredentialStore` blockiert seinen Arbeitsthread
//! (`block_in_place`, s. `persistence_sqlite::credential_store`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use secrecy::{ExposeSecret, SecretString};

use persistence_sqlite::{AiProviderConfig, SqliteCredentialStore, SqliteProfileStore};
use ssh_manager_core::ai::{ProviderId, ProviderType};
use ssh_manager_core::crypto::DatabaseKey;
use ssh_manager_core::profiles::{
    AuthMethod, CredentialError, CredentialRef, CredentialResult, CredentialStore,
    PostIngestPolicy, ProfileStore, Server,
};
use ssh_manager_core::shared::ServerId;

use super::*;

const TEST_ROOT_KEY: [u8; 32] = [9; 32];
const MARKER: &str = "Secret-0101";

/// Test-Schlüsselbund mit abschaltbaren Fehlern — er **zählt** `delete`,
/// weil mehrere Zusicherungen von T11 lauten „kein einziges `delete`".
#[derive(Default)]
struct TestKeyring {
    entries: Mutex<HashMap<String, String>>,
    /// Referenz, deren `get` scheitert.
    failing_get: Mutex<Option<String>>,
    /// Referenz, deren `delete` scheitert.
    failing_delete: Mutex<Option<String>>,
    deletes: AtomicUsize,
}

impl TestKeyring {
    fn with(entries: &[(&str, &str)]) -> Self {
        let store = Self::default();
        for (reference, value) in entries {
            store
                .entries
                .lock()
                .unwrap()
                .insert((*reference).to_string(), (*value).to_string());
        }
        store
    }

    fn deletes(&self) -> usize {
        self.deletes.load(Ordering::SeqCst)
    }

    fn has(&self, reference: &str) -> bool {
        self.entries.lock().unwrap().contains_key(reference)
    }

    fn count(&self) -> usize {
        self.entries.lock().unwrap().len()
    }
}

impl CredentialStore for TestKeyring {
    fn get(&self, r: &CredentialRef) -> CredentialResult<SecretString> {
        if self.failing_get.lock().unwrap().as_deref() == Some(r.as_str()) {
            return Err(CredentialError::Backend("LIBTEXT Geheim-0101".into()));
        }
        self.entries
            .lock()
            .unwrap()
            .get(r.as_str())
            .map(|v| SecretString::from(v.clone()))
            .ok_or_else(|| CredentialError::NotFound(r.clone()))
    }

    fn set(&self, r: &CredentialRef, value: SecretString) -> CredentialResult<()> {
        self.entries
            .lock()
            .unwrap()
            .insert(r.as_str().to_string(), value.expose_secret().to_string());
        Ok(())
    }

    fn delete(&self, r: &CredentialRef) -> CredentialResult<()> {
        self.deletes.fetch_add(1, Ordering::SeqCst);
        if self.failing_delete.lock().unwrap().as_deref() == Some(r.as_str()) {
            return Err(CredentialError::Backend("LIBTEXT Geheim-0101".into()));
        }
        self.entries.lock().unwrap().remove(r.as_str());
        Ok(())
    }
}

/// Dialog-Doppel: zeichnet auf, was gefragt wurde, und antwortet nach Skript.
struct ScriptedPrompt {
    answers: Mutex<Vec<StartupChoice>>,
    asked: Mutex<Vec<StartupDialog>>,
}

impl ScriptedPrompt {
    fn new(answers: Vec<StartupChoice>) -> Self {
        Self {
            answers: Mutex::new(answers),
            asked: Mutex::new(Vec::new()),
        }
    }
}

impl StartupPrompt for ScriptedPrompt {
    /// A11/A11.1: Der Umzugs-Dialog fragt nie nach einem Master-Passwort.
    fn ask_for_new_master_password(&self) -> Option<crate::database_startup::NewMasterPassword> {
        panic!("der Umzug fragt nie nach einem Master-Passwort");
    }
    /// A11.1 hängt nicht daran, ob eine Texteingabe möglich ist, sondern am
    /// Modus — `offers_skip` wird dem Umzug eigens übergeben.
    fn can_ask_for_a_password(&self) -> bool {
        false
    }

    fn ask(&self, dialog: StartupDialog) -> StartupChoice {
        self.asked.lock().unwrap().push(dialog);
        let mut answers = self.answers.lock().unwrap();
        if answers.is_empty() {
            StartupChoice::Quit
        } else {
            answers.remove(0)
        }
    }
    fn confirm_start_over(&self, _renamed_to: Option<&str>) -> bool {
        panic!("beim Secret-Umzug darf keine „Neu anfangen“-Bestätigung erscheinen");
    }
    fn confirm_generate_new_key(&self) -> bool {
        panic!("beim Secret-Umzug darf keine Schlüssel-Bestätigung erscheinen");
    }
    fn notify_started_over(&self, _renamed_to: &str) {
        panic!("beim Secret-Umzug darf nichts umbenannt werden");
    }
    fn notify_unreadable_history_removed(&self, removed: u64) {
        panic!("no history removal notice expected, got {removed}");
    }
}

/// **Field order is drop order.** The stores (and with them the SQLite pool)
/// are declared before `_dir`, so the database files are removed only after
/// the connection is gone. With `_dir` first, the directory was deleted under
/// a still-open connection, which behaves differently per platform.
struct Fixture {
    database: SqliteCredentialStore,
    store: SqliteProfileStore,
    servers: Vec<ServerId>,
    _dir: tempfile::TempDir,
}

/// Zwei Server mit `PrivateKey`-Anmeldung, alle Slots belegt bis auf einen
/// (der fehlende wird je Test gewählt) — der Aufbau aus T11.
///
/// **Ohne Provider und ohne die übrigen Anmeldearten**, absichtlich: Die
/// Zählungen mehrerer Tests hängen an genau diesen sechs Slots. Den
/// Provider-Zweig und die anderen Anmeldearten deckt
/// `test_t11_the_provider_branch_and_the_other_auth_kinds_move_too` mit
/// eigenem Aufbau ab (spec-reviewer Runde 1: sonst bliebe die Suite grün,
/// wenn jemand den Provider-Zweig in `refs_in_database` vergisst).
async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteProfileStore::connect_encrypted(
        &dir.path().join("smart-ssh.db"),
        &DatabaseKey::from_root_key(&ssh_manager_core::crypto::RootKey::for_tests(TEST_ROOT_KEY)),
    )
    .await
    .unwrap();
    let database = store.credential_store(tokio::runtime::Handle::current());

    let mut servers = Vec::new();
    for index in 0..2 {
        let id = ServerId::new();
        servers.push(id);
        let now = chrono::Utc::now();
        store
            .create_server(&Server {
                id,
                name: format!("T11-{index}"),
                host: "host-0101.example".to_string(),
                port: 22,
                username: "user-0101".to_string(),
                group_id: None,
                tags: Vec::new(),
                auth: AuthMethod::PrivateKey {
                    credential_ref: CredentialRef::new(format!("server:{}:private_key", id.0)),
                    passphrase_ref: Some(CredentialRef::new(format!("server:{}:passphrase", id.0))),
                },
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
            .unwrap();
    }

    Fixture {
        database,
        store,
        servers,
        _dir: dir,
    }
}

fn keyring_for(fixture: &Fixture, leave_out: Option<&str>) -> TestKeyring {
    let mut entries: Vec<(String, String)> = Vec::new();
    for id in &fixture.servers {
        for slot in ["private_key", "passphrase", "sudo_password"] {
            entries.push((
                format!("server:{}:{slot}", id.0),
                format!("{MARKER}-{slot}"),
            ));
        }
    }
    let keyring = TestKeyring::default();
    for (reference, value) in entries {
        if Some(reference.as_str()) == leave_out {
            continue;
        }
        keyring
            .set(&CredentialRef::new(reference), SecretString::from(value))
            .unwrap();
    }
    keyring
}

/// **T11, Provider-Zweig und die übrigen Anmeldearten** (spec-reviewer
/// Runde 1: „hätte jemand Provider in `refs_in_database` vergessen, bliebe
/// die Suite grün").
///
/// Der Hauptfall oben benutzt nur `PrivateKey`. Hier steht je eine
/// `Password`-, `Certificate`-, `IdentityFile`- und `Agent`-Anmeldung und
/// ein KI-Provider — also jeder Arm von `refs_of_server` **und** die
/// Provider-Schleife.
///
/// **Gegenbeweis geführt:** Ohne die Provider-Schleife in
/// `refs_in_database` bleibt das Provider-Secret im Schlüsselbund und
/// fehlt in der Datenbank; ohne einen der `match`-Arme fehlt der jeweilige
/// Slot. Beides scheitert hier sichtbar.
#[tokio::test(flavor = "multi_thread")]
async fn test_t11_the_provider_branch_and_the_other_auth_kinds_move_too() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteProfileStore::connect_encrypted(
        &dir.path().join("smart-ssh.db"),
        &DatabaseKey::from_root_key(&ssh_manager_core::crypto::RootKey::for_tests(TEST_ROOT_KEY)),
    )
    .await
    .unwrap();
    let database = store.credential_store(tokio::runtime::Handle::current());

    // Je Anmeldeart ein Server, dazu die Referenzen, die dabei entstehen.
    let mut expected: Vec<String> = Vec::new();
    for (index, auth_for) in [0usize, 1, 2, 3].into_iter().zip(
        [
            (|id: ServerId| AuthMethod::Password {
                credential_ref: CredentialRef::new(format!("server:{}:password", id.0)),
            }) as fn(ServerId) -> AuthMethod,
            |id: ServerId| AuthMethod::Certificate {
                cert_ref: CredentialRef::new(format!("server:{}:certificate", id.0)),
                key_ref: CredentialRef::new(format!("server:{}:cert_key", id.0)),
            },
            |id: ServerId| AuthMethod::IdentityFile {
                path: "~/.ssh/id_ed25519".to_string(),
                passphrase_ref: Some(CredentialRef::new(format!(
                    "server:{}:identity_passphrase",
                    id.0
                ))),
            },
            |_id: ServerId| AuthMethod::Agent,
        ]
        .into_iter(),
    ) {
        let id = ServerId::new();
        let auth = auth_for(id);
        // Der feste Sudo-Slot gehört zu **jeder** Anmeldeart (A10).
        expected.push(format!("server:{}:sudo_password", id.0));
        match &auth {
            AuthMethod::Password { credential_ref } => {
                expected.push(credential_ref.as_str().to_string())
            }
            AuthMethod::Certificate { cert_ref, key_ref } => {
                expected.push(cert_ref.as_str().to_string());
                expected.push(key_ref.as_str().to_string());
            }
            AuthMethod::IdentityFile { passphrase_ref, .. } => {
                expected.push(passphrase_ref.as_ref().unwrap().as_str().to_string())
            }
            AuthMethod::Agent | AuthMethod::NoPassword => {}
            AuthMethod::PrivateKey { .. } => unreachable!("in diesem Test nicht benutzt"),
        }
        let now = chrono::Utc::now();
        store
            .create_server(&Server {
                id,
                name: format!("T11-auth-{index}"),
                host: "host-0101.example".to_string(),
                port: 22,
                username: "user-0101".to_string(),
                group_id: None,
                tags: Vec::new(),
                auth,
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
            .unwrap();
    }

    // Der Provider-Zweig.
    let provider_id = ProviderId::new();
    let provider_ref = format!("ai-provider:{}", provider_id.0);
    expected.push(provider_ref.clone());
    let now = chrono::Utc::now();
    store
        .ai_provider_store()
        .create(&AiProviderConfig {
            id: provider_id,
            provider_type: ProviderType::Anthropic,
            display_name: "T11-Provider".to_string(),
            base_url: None,
            model: "claude-sonnet-5".to_string(),
            supports_native_tool_calling: true,
            credential_ref: Some(CredentialRef::new(provider_ref.clone())),
            is_active: false,
            extra_headers: Vec::new(),
            attestation_url: None,
            max_tokens_override: None,
            web_research_enabled: true,
            extension_kind: None,
            extension_settings: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    let keyring = TestKeyring::default();
    for reference in &expected {
        keyring
            .set(
                &CredentialRef::new(reference.clone()),
                SecretString::from(format!("{MARKER}-{reference}")),
            )
            .unwrap();
    }
    assert_eq!(
        keyring.count(),
        expected.len(),
        "der Aufbau muss jeden erwarteten Slot belegen"
    );

    let prompt = ScriptedPrompt::new(Vec::new());
    migrate_secrets_into_database(&store, &keyring, &database, &prompt, false)
        .await
        .expect("der Umzug muss gelingen");

    for reference in &expected {
        assert_eq!(
            database
                .get(&CredentialRef::new(reference.clone()))
                .unwrap_or_else(|err| panic!("{reference} muss umgezogen sein, war aber {err:?}"))
                .expose_secret(),
            format!("{MARKER}-{reference}"),
            "{reference} muss unverändert umgezogen sein"
        );
    }
    assert_eq!(
        keyring.count(),
        0,
        "auch das Provider-Secret muss aus dem Schlüsselbund verschwinden"
    );
    let (state, pending) = store.secret_migration_state().await.unwrap();
    assert_eq!(state, STATE_DONE);
    assert!(pending.is_empty());

    // Den Pool ausdrücklich schließen, nicht nur fallen lassen: Dieser Test
    // benutzt zusätzlich den `ai_provider_store`, und ein beim
    // Runtime-Abbau noch offener Pool beendete den Testprozess hier
    // reproduzierbar mit SIGSEGV — der Test war dabei schon grün, der
    // Prozess-Rückgabewert aber rot. Siehe Bericht.
    store.close().await;
}

/// T11, Hauptfall: alles umgezogen, der fehlende Slot bleibt `NotFound`,
/// alle Einträge gelöscht, Zustand *erledigt*.
///
/// **Gegenbeweis:** Ohne den Aufruf von `migrate_secrets_into_database`
/// bleibt der Datenbank-Store leer — der Test prüft genau das, was der
/// Schritt tut, und scheitert ohne ihn in der ersten Zusicherung.
#[tokio::test(flavor = "multi_thread")]
async fn test_t11_every_secret_moves_and_every_entry_is_deleted() {
    let fixture = fixture().await;
    let missing = format!("server:{}:sudo_password", fixture.servers[1].0);
    let keyring = keyring_for(&fixture, Some(&missing));
    let before = keyring.count();
    assert_eq!(before, 5, "zwei Server, ein Slot fehlt");
    let prompt = ScriptedPrompt::new(Vec::new());

    migrate_secrets_into_database(&fixture.store, &keyring, &fixture.database, &prompt, false)
        .await
        .expect("der Umzug muss gelingen");

    assert!(
        prompt.asked.lock().unwrap().is_empty(),
        "ohne Fehler darf kein Dialog erscheinen"
    );
    // Jeder vorhandene Wert steht jetzt in der Datenbank.
    for id in &fixture.servers {
        for slot in ["private_key", "passphrase", "sudo_password"] {
            let reference = CredentialRef::new(format!("server:{}:{slot}", id.0));
            if reference.as_str() == missing {
                assert!(
                    matches!(
                        fixture.database.get(&reference),
                        Err(CredentialError::NotFound(_))
                    ),
                    "ein fehlender Slot bleibt NotFound, er wird nicht erfunden"
                );
                continue;
            }
            assert_eq!(
                fixture.database.get(&reference).unwrap().expose_secret(),
                format!("{MARKER}-{slot}"),
                "{reference:?} muss umgezogen sein"
            );
        }
    }
    // Und im Schlüsselbund liegt nichts mehr (E7).
    assert_eq!(keyring.count(), 0, "alle Einträge müssen gelöscht sein");
    let (state, pending) = fixture.store.secret_migration_state().await.unwrap();
    assert_eq!(state, STATE_DONE);
    assert!(pending.is_empty());

    // Ein zweiter Start fasst den Schlüsselbund nicht mehr an.
    let deletes_after_first = keyring.deletes();
    migrate_secrets_into_database(&fixture.store, &keyring, &fixture.database, &prompt, false)
        .await
        .unwrap();
    assert_eq!(
        keyring.deletes(),
        deletes_after_first,
        "im Zustand *erledigt* darf kein weiteres delete laufen"
    );
}

/// T11, Variante: ein `get` scheitert → **nichts** gelöscht, Zustand bleibt
/// *offen*, und es erscheint D1 **ohne** Einrichten (A11).
#[tokio::test(flavor = "multi_thread")]
async fn test_t11_a_failing_read_deletes_nothing_and_keeps_the_state_open() {
    let fixture = fixture().await;
    let keyring = keyring_for(&fixture, None);
    let failing = format!("server:{}:private_key", fixture.servers[0].0);
    *keyring.failing_get.lock().unwrap() = Some(failing.clone());
    let before = keyring.count();
    let prompt = ScriptedPrompt::new(vec![StartupChoice::Quit]);

    let err =
        migrate_secrets_into_database(&fixture.store, &keyring, &fixture.database, &prompt, false)
            .await
            .expect_err("ein Lesefehler darf den Start nicht stillschweigend fortsetzen");
    assert!(matches!(err, StartupAbort::UserQuit));

    assert_eq!(
        prompt.asked.lock().unwrap().clone(),
        vec![StartupDialog::MigrationUnreadable {
            offers_skip_migration: false
        }],
        "A11: der Umzugs-Dialog, der das Einrichten per Konstruktion nicht \
         anbieten kann — und im Schlüsselbund-Modus auch kein Überspringen"
    );
    assert_eq!(keyring.deletes(), 0, "es darf nichts gelöscht werden");
    assert_eq!(keyring.count(), before);
    let (state, pending) = fixture.store.secret_migration_state().await.unwrap();
    assert_eq!(state, STATE_OPEN, "der Zustand bleibt *offen*");
    assert!(pending.is_empty());

    // „Erneut versuchen“ mit danach antwortendem Schlüsselbund startet.
    *keyring.failing_get.lock().unwrap() = None;
    let prompt = ScriptedPrompt::new(vec![StartupChoice::Retry]);
    migrate_secrets_into_database(&fixture.store, &keyring, &fixture.database, &prompt, false)
        .await
        .expect("nach „Erneut versuchen“ muss der Umzug gelingen");
    assert_eq!(keyring.count(), 0);
}

/// T11, Variante: `delete` scheitert → die App **startet**, und der nächste
/// Start löscht erneut (A11, zweite Hälfte).
#[tokio::test(flavor = "multi_thread")]
async fn test_t11_a_failing_delete_still_starts_and_is_retried() {
    let fixture = fixture().await;
    let keyring = keyring_for(&fixture, None);
    let stubborn = format!("server:{}:passphrase", fixture.servers[0].0);
    *keyring.failing_delete.lock().unwrap() = Some(stubborn.clone());
    let prompt = ScriptedPrompt::new(Vec::new());

    migrate_secrets_into_database(&fixture.store, &keyring, &fixture.database, &prompt, false)
        .await
        .expect("ein Löschfehler darf den Start nicht aufhalten");

    let (state, pending) = fixture.store.secret_migration_state().await.unwrap();
    assert_eq!(state, STATE_MOVED, "noch nicht erledigt");
    assert_eq!(pending, vec![stubborn.clone()], "nur der eine bleibt übrig");
    assert!(keyring.has(&stubborn));
    assert_eq!(keyring.count(), 1, "alles andere ist weg");

    // Nächster Start: nur noch dieser eine Versuch, und diesmal gelingt er.
    *keyring.failing_delete.lock().unwrap() = None;
    let deletes_before = keyring.deletes();
    migrate_secrets_into_database(&fixture.store, &keyring, &fixture.database, &prompt, false)
        .await
        .unwrap();
    assert_eq!(
        keyring.deletes() - deletes_before,
        1,
        "der nächste Start löscht genau die Liste, nicht alles erneut"
    );
    let (state, pending) = fixture.store.secret_migration_state().await.unwrap();
    assert_eq!(state, STATE_DONE);
    assert!(pending.is_empty());
    assert_eq!(keyring.count(), 0);
}

/// T11, Variante: Ein Server wird gelöscht, **während** das Löschen
/// aussteht — seine Einträge werden trotzdem gelöscht.
///
/// Das ist die Zusicherung, für die die Liste überhaupt festgehalten wird
/// (A10). **Gegenbeweis:** Würde nach dem Datenbankstand gelöscht, blieben
/// die drei Einträge des gelöschten Servers für immer im Schlüsselbund —
/// die letzte Zusicherung dieses Tests scheitert dann.
#[tokio::test(flavor = "multi_thread")]
async fn test_t11_entries_of_a_server_deleted_while_pending_are_still_removed() {
    let fixture = fixture().await;
    let keyring = keyring_for(&fixture, None);
    let doomed = fixture.servers[0];
    // Jedes `delete` scheitert einmal, damit der Zustand auf *umgezogen*
    // stehen bleibt und die Liste erhalten ist.
    let stubborn = format!("server:{}:private_key", doomed.0);
    *keyring.failing_delete.lock().unwrap() = Some(stubborn.clone());
    let prompt = ScriptedPrompt::new(Vec::new());

    migrate_secrets_into_database(&fixture.store, &keyring, &fixture.database, &prompt, false)
        .await
        .unwrap();
    let (state, pending) = fixture.store.secret_migration_state().await.unwrap();
    assert_eq!(state, STATE_MOVED);
    assert_eq!(pending, vec![stubborn.clone()]);

    // Jetzt verschwindet der Server aus der Datenbank.
    fixture.store.delete_server(&doomed).await.unwrap();
    assert!(fixture
        .store
        .list_servers()
        .await
        .unwrap()
        .iter()
        .all(|s| s.id != doomed));

    *keyring.failing_delete.lock().unwrap() = None;
    migrate_secrets_into_database(&fixture.store, &keyring, &fixture.database, &prompt, false)
        .await
        .unwrap();

    assert!(
        !keyring.has(&stubborn),
        "der Eintrag des gelöschten Servers muss trotzdem verschwinden — \
         gelöscht wird nach der festgehaltenen Liste, nicht nach dem \
         Datenbankstand"
    );
    assert_eq!(keyring.count(), 0);
    let (state, _) = fixture.store.secret_migration_state().await.unwrap();
    assert_eq!(state, STATE_DONE);
}

/// T11, Variante „Schlüsselbund-Modus mit scheiterndem `get`": **keine**
/// Option „Ohne Übernahme fortfahren". Die gehört zu A11.1 und damit zum
/// Passwort-Modus (Etappe 3).
///
/// Seit Etappe 3 gibt es `StartupChoice::ContinueWithoutMigration` — der
/// Test hält fest, dass sie im Schlüsselbund-Modus nicht angeboten wird und
/// der Zustand *übersprungen* dort auf keinem Weg entsteht.
#[tokio::test(flavor = "multi_thread")]
async fn test_t11_the_keychain_mode_offers_no_skip_option() {
    let fixture = fixture().await;
    let keyring = keyring_for(&fixture, None);
    *keyring.failing_get.lock().unwrap() =
        Some(format!("server:{}:private_key", fixture.servers[0].0));
    let prompt = ScriptedPrompt::new(vec![StartupChoice::Quit]);

    let _ =
        migrate_secrets_into_database(&fixture.store, &keyring, &fixture.database, &prompt, false)
            .await;

    assert_eq!(
        prompt.asked.lock().unwrap().clone(),
        vec![StartupDialog::MigrationUnreadable {
            offers_skip_migration: false
        }]
    );
    let (state, _) = fixture.store.secret_migration_state().await.unwrap();
    assert_ne!(
        state, STATE_SKIPPED,
        "der Zustand *übersprungen* darf im Schlüsselbund-Modus nicht entstehen"
    );
}

/// T11, Variante *übersprungen* (A11.1): Im Passwort-Modus bietet der
/// Dialog „Ohne Übernahme fortfahren" an; danach wird **nie** ein
/// Schlüsselbund-Eintrag gelöscht, auch wenn der Schlüsselbund später
/// wieder antwortet.
#[tokio::test(flavor = "multi_thread")]
async fn test_t11_skipped_never_deletes_anything_even_once_the_keychain_works() {
    let fixture = fixture().await;
    let keyring = keyring_for(&fixture, None);
    *keyring.failing_get.lock().unwrap() =
        Some(format!("server:{}:private_key", fixture.servers[0].0));
    let before = keyring.count();
    let prompt = ScriptedPrompt::new(vec![StartupChoice::ContinueWithoutMigration]);

    migrate_secrets_into_database(
        &fixture.store,
        &keyring,
        &fixture.database,
        &prompt,
        // A11.1: nur im Passwort-Modus.
        true,
    )
    .await
    .expect("„Ohne Übernahme fortfahren“ lässt den Start weiterlaufen");

    assert_eq!(
        prompt.asked.lock().unwrap().clone(),
        vec![StartupDialog::MigrationUnreadable {
            offers_skip_migration: true
        }]
    );
    let (state, pending) = fixture.store.secret_migration_state().await.unwrap();
    assert_eq!(state, STATE_SKIPPED);
    assert!(pending.is_empty(), "es ist nichts zum Löschen vorgemerkt");
    assert_eq!(keyring.deletes(), 0);
    assert_eq!(keyring.count(), before, "kein Eintrag angefasst");

    // **Der eigentliche Punkt von A11.1:** Der Schlüsselbund antwortet
    // wieder — und trotzdem wird nichts gelöscht. Ohne den eigenen
    // `skipped`-Zweig (etwa mit einem `moved` und leerer Liste) würde
    // dieser zweite Start die Einträge nach dem Datenbankstand einsammeln
    // und löschen.
    *keyring.failing_get.lock().unwrap() = None;
    let prompt = ScriptedPrompt::new(vec![]);
    migrate_secrets_into_database(&fixture.store, &keyring, &fixture.database, &prompt, true)
        .await
        .expect("ein zweiter Start darf nicht scheitern");

    assert!(
        prompt.asked.lock().unwrap().is_empty(),
        "im Zustand *übersprungen* wird nicht erneut gefragt"
    );
    assert_eq!(
        keyring.deletes(),
        0,
        "A11.1: in *übersprungen* wird nie ein Eintrag gelöscht"
    );
    assert_eq!(keyring.count(), before);
    let (state, _) = fixture.store.secret_migration_state().await.unwrap();
    assert_eq!(state, STATE_SKIPPED, "der Zustand bleibt *übersprungen*");
}

/// A11.1, Gegenprobe zur Schranke: Die Wahl „Ohne Übernahme fortfahren"
/// wird **auch dann** abgewiesen, wenn sie aus einer Oberfläche kommt, die
/// sie nicht angeboten bekam.
///
/// Die Prüfung steht deshalb zweimal im Code — beim Anbieten und beim
/// Auswerten. Im Schlüsselbund-Modus würde *übersprungen* Secrets dauerhaft
/// unerreichbar machen, obwohl sie im erreichbaren Schlüsselbund liegen.
#[tokio::test(flavor = "multi_thread")]
async fn test_a11_1_skip_is_refused_when_it_was_not_offered() {
    let fixture = fixture().await;
    let keyring = keyring_for(&fixture, None);
    *keyring.failing_get.lock().unwrap() =
        Some(format!("server:{}:private_key", fixture.servers[0].0));
    let prompt = ScriptedPrompt::new(vec![StartupChoice::ContinueWithoutMigration]);

    let err =
        migrate_secrets_into_database(&fixture.store, &keyring, &fixture.database, &prompt, false)
            .await
            .expect_err("eine nicht angebotene Wahl darf nicht wirken");
    assert!(matches!(err, StartupAbort::UserQuit));

    let (state, _) = fixture.store.secret_migration_state().await.unwrap();
    assert_eq!(state, STATE_OPEN, "der Zustand bleibt *offen*");
    assert_eq!(keyring.deletes(), 0);
}

/// **Der Umzug darf K nie anfassen** (spec-reviewer Runde 1, Spec 0101
/// Angriffsrichtung „Abgebrochener Moduswechsel löscht die einzige Kopie
/// von K").
///
/// Die Referenzen kommen wörtlich aus der Datenbank. Steht im
/// `auth_method`-JSON eines Servers — das bis zur Umwandlung im Klartext
/// auf der Platte liegt — die Referenz des Wurzelschlüssels, dann würde ein
/// Umzug ohne Schema-Prüfung K in die Secrets-Tabelle kopieren und danach
/// aus dem Schlüsselbund löschen. Beim nächsten Start wäre die Datei
/// verschlüsselt und der Schlüssel weg.
///
/// **Gegenbeweis geführt:** Ohne `is_migratable` ist K nach diesem Test aus
/// dem Test-Schlüsselbund verschwunden und die letzte Zusicherung scheitert.
#[tokio::test(flavor = "multi_thread")]
async fn test_a10_a_reference_pointing_at_the_root_key_is_never_migrated() {
    let fixture = fixture().await;
    let id = fixture.servers[0];
    let mut server = fixture.store.get_server(&id).await.unwrap();
    server.auth = AuthMethod::Password {
        credential_ref: CredentialRef::new(
            ssh_manager_core::crypto::CHAT_CONTENT_ENCRYPTION_KEY_REF.to_string(),
        ),
    };
    fixture.store.update_server(&server).await.unwrap();

    let keyring = TestKeyring::with(&[(
        ssh_manager_core::crypto::CHAT_CONTENT_ENCRYPTION_KEY_REF,
        "Wurzelschlüssel-0101",
    )]);
    let prompt = ScriptedPrompt::new(Vec::new());

    migrate_secrets_into_database(&fixture.store, &keyring, &fixture.database, &prompt, false)
        .await
        .expect("eine fremde Referenz darf den Start nicht aufhalten");

    assert!(
        matches!(
            fixture.database.get(&CredentialRef::new(
                ssh_manager_core::crypto::CHAT_CONTENT_ENCRYPTION_KEY_REF.to_string()
            )),
            Err(CredentialError::NotFound(_))
        ),
        "K darf nicht in die Secrets-Tabelle kopiert werden"
    );
    assert_eq!(keyring.deletes(), 0, "an K wird kein delete versucht");
    assert!(
        keyring.has(ssh_manager_core::crypto::CHAT_CONTENT_ENCRYPTION_KEY_REF),
        "K muss im Schlüsselbund liegen bleiben — sonst ist die Datenbank verloren"
    );
}

/// **Auch die festgehaltene Löschliste wird geprüft, nicht nur das
/// Aufsammeln** — der Nachweis für die zweite Schranke (spec-reviewer
/// Runde 2: der Test oben deckt nur die erste ab, weil die Filterung beim
/// Aufsammeln den Löschweg nie erreicht).
///
/// Die Liste in der Datenbank ist selbst eine Datenquelle. Zwei Wege führen
/// zu einer Liste, die K nennt, obwohl das Aufsammeln ihn heute aussperrt:
/// Jemand verändert die Zeile von Hand — oder die Installation hat die
/// Liste noch mit dem ungefixten Stand (`05b277c`) geschrieben und wird
/// jetzt aktualisiert. Genau dieser Upgrade-Fall ist der Grund, dass die
/// Prüfung an **beiden** Stellen steht.
///
/// **Gegenbeweis geführt:** Ohne die Schranke in `delete_moved_entries`
/// wird K aus dem Test-Schlüsselbund gelöscht — `deletes()` ist dann 1 und
/// `has(K)` falsch, beide letzten Zusicherungen scheitern. Die Schranke
/// beim Aufsammeln hilft hier nicht: Der Zustand *moved* kehrt vor ihr
/// zurück.
#[tokio::test(flavor = "multi_thread")]
async fn test_a10_a_tampered_pending_list_never_deletes_the_root_key() {
    let fixture = fixture().await;
    let keyring = TestKeyring::with(&[(
        ssh_manager_core::crypto::CHAT_CONTENT_ENCRYPTION_KEY_REF,
        "Wurzelschlüssel-0101",
    )]);

    fixture
        .store
        .set_secret_migration_state(
            STATE_MOVED,
            &[ssh_manager_core::crypto::CHAT_CONTENT_ENCRYPTION_KEY_REF.to_string()],
        )
        .await
        .unwrap();

    let prompt = ScriptedPrompt::new(Vec::new());
    migrate_secrets_into_database(&fixture.store, &keyring, &fixture.database, &prompt, false)
        .await
        .expect("eine fremde Referenz in der Liste darf den Start nicht aufhalten");

    assert_eq!(
        keyring.deletes(),
        0,
        "an K wird kein delete versucht, auch nicht aus der festgehaltenen Liste"
    );
    assert!(
        keyring.has(ssh_manager_core::crypto::CHAT_CONTENT_ENCRYPTION_KEY_REF),
        "K muss im Schlüsselbund liegen bleiben — sonst ist die Datenbank verloren"
    );
    let (state, pending) = fixture.store.secret_migration_state().await.unwrap();
    assert_eq!(
        (state.as_str(), pending.as_slice()),
        (STATE_DONE, &[] as &[String]),
        "die übersprungene Referenz darf die Liste nicht dauerhaft offen halten"
    );
}

/// A10: Eine frische Installation hat nichts umzuziehen und fasst den
/// Schlüsselbund **nicht** an — kein `get`, kein `delete`.
#[tokio::test(flavor = "multi_thread")]
async fn test_a10_a_fresh_installation_touches_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteProfileStore::connect_encrypted(
        &dir.path().join("smart-ssh.db"),
        &DatabaseKey::from_root_key(&ssh_manager_core::crypto::RootKey::for_tests(TEST_ROOT_KEY)),
    )
    .await
    .unwrap();
    let database = store.credential_store(tokio::runtime::Handle::current());
    let keyring = TestKeyring::with(&[("server:fremd:password", "nicht meins")]);
    let prompt = ScriptedPrompt::new(Vec::new());

    migrate_secrets_into_database(&store, &keyring, &database, &prompt, false)
        .await
        .unwrap();

    assert_eq!(keyring.deletes(), 0);
    assert!(
        keyring.has("server:fremd:password"),
        "ein Eintrag, auf den keine Referenz zeigt, wird nicht angefasst"
    );
    let (state, _) = store.secret_migration_state().await.unwrap();
    assert_eq!(state, STATE_DONE);
    store.close().await;
}

/// **Ein gescheiterter Umzug rät nicht zum Backup** (spec-reviewer Runde 1:
/// jeder fatale Umzugsfehler benutzte `ConnectFailureKind::Other`, dessen
/// Text zum Backup rät — an einer Stelle, an der die Datenbank gerade
/// erfolgreich geöffnet wurde).
///
/// Der Rat ist hier nicht nur nutzlos, sondern im Fall „Zustand nicht
/// schreibbar, Einträge schon gelöscht" aktiv schädlich: Ein eingespieltes
/// Backup löste den Umzug erneut aus, während die Secrets im Schlüsselbund
/// schon weg sind.
///
/// **Gegenbeweis geführt:** Gegen den Stand vor dieser Änderung liefert
/// derselbe Ablauf `ConnectFailureKind::Other`, und die Zusicherung auf
/// `SecretMigrationFailed` scheitert; der zugehörige Text enthält dann
/// „Backup" bzw. „backup".
#[tokio::test(flavor = "multi_thread")]
async fn test_a11_a_failed_migration_gets_its_own_kind_without_backup_advice() {
    let fixture = fixture().await;
    let keyring = keyring_for(&fixture, None);
    let prompt = ScriptedPrompt::new(Vec::new());
    // Die Datenbank war offen und fällt mitten im Umzug weg — genau die
    // Lage, in der „Datei beschädigt, spiel ein Backup ein" falsch ist.
    fixture.store.close().await;

    let err =
        migrate_secrets_into_database(&fixture.store, &keyring, &fixture.database, &prompt, false)
            .await
            .expect_err(
                "ein nicht erreichbarer Store darf den Start nicht stillschweigend fortsetzen",
            );

    match err {
        StartupAbort::Fatal { kind, .. } => assert_eq!(
            kind,
            ConnectFailureKind::SecretMigrationFailed,
            "der Umzug braucht seinen eigenen Fall — `Other` rät zum Backup"
        ),
        other => panic!("erwartet war ein fataler Startfehler, kam: {other:?}"),
    }
    assert_eq!(
        keyring.deletes(),
        0,
        "ein gescheiterter Umzug löscht keinen Schlüsselbund-Eintrag"
    );

    for language in [
        crate::startup_error_messages::Language::De,
        crate::startup_error_messages::Language::En,
    ] {
        let text = crate::startup_error_messages::db_connect_failure_text(
            &ConnectFailureKind::SecretMigrationFailed,
            std::path::Path::new("/tmp/smart-ssh.db"),
            std::path::Path::new("/tmp/logs"),
            language,
        );
        let lower = text.message.to_lowercase();
        assert!(
            !lower.contains("backup"),
            "der Text zum gescheiterten Umzug darf kein Backup empfehlen ({language:?}): {}",
            text.message
        );
    }
}

/// **T17 für die Pfade T1 und T11** (Spec 0101 §7, Klarstellung 10d): Der
/// Secret-Umzug schreibt weder K noch den Datenbankschlüssel noch ein
/// umgezogenes Secret in das Log oder das Diagnosepaket.
///
/// §7 verlangt T17 „nach T1, T3, T11, T13". Dies ist der Pfad T11 — und der
/// ist der einzige, an dem **fremde** Secrets in Klartext durch den Code
/// laufen: Jeder Wert wird aus dem Schlüsselbund gelesen, in die Datenbank
/// geschrieben und dort gelöscht, und jede dieser drei Stellen hat eine
/// Log-Zeile mit der Referenz. Eine davon mit `?secret` statt
/// `reference = …` zu schreiben, wäre eine Zeile Arbeit und würde jedes
/// Server-Passwort der Installation auf die Platte legen.
///
/// **Der Pfad T1 steckt mit darin:** Der Aufbau ist eine frische,
/// verschlüsselte Datenbank mit Server (Hostname, Benutzer), Provider,
/// Secrets und offenem Pool — genau die Lage, die T1 beschreibt.
///
/// Geprüft wird mit derselben Liste von Suchbegriffen wie in den anderen
/// T17-Tests (`key_leak_needles`), dazu die Fehlerwege: ein scheiterndes
/// `get` und ein scheiterndes `delete`.
#[tokio::test(flavor = "multi_thread")]
async fn test_t17_the_secret_migration_keeps_the_key_and_the_secrets_out_of_the_log() {
    use crate::test_support::{key_leak_needles, log_capture};

    /// Nicht `[9; 32]` wie der Rest dieser Datei: ein Schlüssel mit lauter
    /// verschiedenen Bytes, damit auch ein **halb** durchgesickerter
    /// Schlüssel auffällt.
    const T17_KEY: [u8; 32] = [
        0xa0, 0xa1, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xab, 0xac, 0xad, 0xae,
        0xaf, 0xb0, 0xb1, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xbb, 0xbc, 0xbd,
        0xbe, 0xbf,
    ];
    const T17_SECRET: &str = "Secret-0101-T17-Umzug";

    log_capture::start_recording();

    let dir = tempfile::tempdir().unwrap();
    let store = SqliteProfileStore::connect_encrypted(
        &dir.path().join("smart-ssh.db"),
        &DatabaseKey::from_root_key(&ssh_manager_core::crypto::RootKey::for_tests(T17_KEY)),
    )
    .await
    .unwrap();
    let database = store.credential_store(tokio::runtime::Handle::current());

    // T1: Server mit Hostnamen und Anmeldung, Provider, Pool offen.
    let server_id = ServerId::new();
    let key_ref = format!("server:{}:private_key", server_id.0);
    let sudo_ref = format!("server:{}:sudo_password", server_id.0);
    let now = chrono::Utc::now();
    store
        .create_server(&Server {
            id: server_id,
            name: "T17".to_string(),
            host: "host-0101.example".to_string(),
            port: 22,
            username: "user-0101".to_string(),
            group_id: None,
            tags: Vec::new(),
            auth: AuthMethod::PrivateKey {
                credential_ref: CredentialRef::new(key_ref.clone()),
                passphrase_ref: None,
            },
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
        .unwrap();

    let provider_id = ProviderId::new();
    let provider_ref = format!("ai-provider:{}", provider_id.0);
    store
        .ai_provider_store()
        .create(&AiProviderConfig {
            id: provider_id,
            provider_type: ProviderType::Anthropic,
            display_name: "T17-Provider".to_string(),
            base_url: None,
            model: "claude-sonnet-5".to_string(),
            supports_native_tool_calling: true,
            credential_ref: Some(CredentialRef::new(provider_ref.clone())),
            is_active: false,
            extra_headers: Vec::new(),
            attestation_url: None,
            max_tokens_override: None,
            web_research_enabled: true,
            extension_kind: None,
            extension_settings: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    let references = [key_ref, sudo_ref, provider_ref];

    // --- Erst der Fehlerweg: ein `get`, das scheitert. Nichts wird
    // gelöscht, und die Log-Zeile dazu trägt die Referenz.
    let failing = TestKeyring::default();
    for reference in &references {
        failing
            .set(
                &CredentialRef::new(reference.clone()),
                SecretString::from(format!("{T17_SECRET}-{reference}")),
            )
            .unwrap();
    }
    *failing.failing_get.lock().unwrap() = Some(references[0].clone());
    let prompt = ScriptedPrompt::new(vec![StartupChoice::Quit]);
    let _ = migrate_secrets_into_database(&store, &failing, &database, &prompt, false).await;

    // --- Dann der gelungene Umzug, mit einem `delete`, das scheitert.
    let keyring = TestKeyring::default();
    for reference in &references {
        keyring
            .set(
                &CredentialRef::new(reference.clone()),
                SecretString::from(format!("{T17_SECRET}-{reference}")),
            )
            .unwrap();
    }
    *keyring.failing_delete.lock().unwrap() = Some(references[1].clone());
    let prompt = ScriptedPrompt::new(Vec::new());
    migrate_secrets_into_database(&store, &keyring, &database, &prompt, false)
        .await
        .expect("der Umzug muss gelingen");

    // Der Umzug ist wirklich gelaufen — sonst prüfte der Rest nichts.
    assert_eq!(
        database
            .get(&CredentialRef::new(references[2].clone()))
            .unwrap()
            .expose_secret(),
        format!("{T17_SECRET}-{}", references[2])
    );

    let log = log_capture::recorded_text();
    for expected in [
        "reading a secret from the OS keychain failed during the migration",
        "secrets moved into the encrypted database",
        "deleting a migrated secret from the OS keychain failed",
    ] {
        assert!(
            log.contains(expected),
            "die Aufzeichnung hat „{expected}“ nicht gesehen — der Test prüfte nichts"
        );
    }

    let log_lines: Vec<String> = log.lines().map(str::to_string).collect();
    let bundle = crate::diagnostics::build_diagnostics_bundle(
        &crate::diagnostics::DiagnosticsInput {
            version_display: "0.5.2 (test)".to_string(),
            build_type: "Dev",
            edition: "Community".to_string(),
            os: "macos",
            arch: "aarch64",
            os_version: Some("15.1".to_string()),
            db_path: dir.path().join("smart-ssh.db").display().to_string(),
            log_dir: dir.path().display().to_string(),
            host_key_path: dir.path().join("host_keys.json").display().to_string(),
            provider_types: Some(vec!["anthropic".to_string()]),
            server_count: Some(1),
        },
        &log_lines,
        &ssh_manager_core::ai::DefaultOutputRedactor::new(),
    );

    key_leak_needles::assert_absent(
        // „Marker" aus §7: dazu die Werte, die dieser Lauf absichtlich in
        // die Datenbank geschrieben hat (spec-reviewer Runde 7).
        &key_leak_needles::for_root_key(
            &T17_KEY,
            &[],
            &[T17_SECRET, "host-0101.example", "user-0101"],
        ),
        &[("das Log", &log), ("das Diagnosepaket", &bundle)],
    );

    store.close().await;
}

/// Issue #100: Ein Server, dessen Anmeldeart diese Version nicht lesen
/// kann, hält den Umzug nicht an — und seine Secrets werden weder
/// verworfen noch im Schlüsselbund vergessen: Alle Slots seines festen
/// Schemas ziehen um wie die eines lesbaren Servers. Seine
/// `auth_method`-Zeile bleibt dabei Byte für Byte unverändert.
///
/// **Gegenbeweis geführt:** Ohne die Schleife über die nicht nutzbaren
/// Server in `refs_in_database` bleiben seine Einträge im Schlüsselbund
/// und fehlen in der Datenbank; vor Issue #100 brach der Umzug schon beim
/// Auflisten der Server ab. Beides scheitert hier.
#[tokio::test(flavor = "multi_thread")]
async fn test_issue_100_an_unusable_server_does_not_stop_the_migration_or_lose_secrets() {
    const NEWER_AUTH: &str = r#"{"HardwareToken":{"token_ref":"x"}}"#;
    let fixture = fixture().await;
    let unusable = fixture.servers[1];
    persistence_sqlite::test_support::set_raw_auth_method(&fixture.store, &unusable, NEWER_AUTH)
        .await;
    let keyring = keyring_for(&fixture, None);
    // Ein Slot, den die gespeicherte (unbekannte) Anmeldeart vielleicht
    // benutzt — er muss ebenfalls mitkommen.
    let password_ref = format!("server:{}:password", unusable.0);
    keyring
        .set(
            &CredentialRef::new(password_ref.clone()),
            SecretString::from(format!("{MARKER}-password")),
        )
        .unwrap();
    let prompt = ScriptedPrompt::new(Vec::new());

    migrate_secrets_into_database(&fixture.store, &keyring, &fixture.database, &prompt, false)
        .await
        .expect("an unusable server must not stop the migration");

    for slot in ["private_key", "passphrase", "sudo_password", "password"] {
        let reference = CredentialRef::new(format!("server:{}:{slot}", unusable.0));
        assert_eq!(
            fixture
                .database
                .get(&reference)
                .unwrap_or_else(|err| panic!("{slot} must have moved, got {err:?}"))
                .expose_secret(),
            format!("{MARKER}-{slot}"),
        );
    }
    assert_eq!(
        keyring.count(),
        0,
        "nothing may be left behind in the keychain"
    );
    assert_eq!(
        persistence_sqlite::test_support::raw_auth_method(&fixture.store, &unusable).await,
        NEWER_AUTH,
        "the stored sign-in method must stay untouched"
    );
    let (state, _) = fixture.store.secret_migration_state().await.unwrap();
    assert_eq!(state, STATE_DONE);
}
