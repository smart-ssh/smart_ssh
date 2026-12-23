use chrono::Utc;
use ssh_manager_core::testing::ServerBuilder;

use ssh_manager_core::profiles::{AuthMethod, CredentialRef};
use ssh_manager_core::shared::ServerId;

use super::*;
use crate::test_support::{InMemoryCredentialStore, InMemoryProfileStore};

/// A security store with the move out of `settings.json` done, as in the app.
async fn security_store() -> (tempfile::TempDir, persistence_sqlite::SqliteSecurityStore) {
    let dir = tempfile::tempdir().unwrap();
    let db =
        persistence_sqlite::SqliteProfileStore::connect_plaintext(&dir.path().join("db.sqlite"))
            .await
            .unwrap()
            .security_store(tokio::runtime::Handle::current());
    db.mark_settings_done().await.unwrap();
    (dir, db)
}

#[tokio::test]
async fn test_compute_delete_server_result_preview_does_not_delete() {
    let target = ServerBuilder::new().name("target").jump_host(None).build();
    let dependent = ServerBuilder::new()
        .name("dependent")
        .jump_host(Some(target.id))
        .build();
    let store = InMemoryProfileStore::new()
        .with_server(target.clone())
        .with_server(dependent.clone());

    let result =
        compute_delete_server_result(&store, &InMemoryCredentialStore::new(), &target, false)
            .await
            .unwrap();

    assert!(!result.executed);
    assert_eq!(result.server.id, target.id.0.to_string());
    assert_eq!(result.servers_losing_jump_host.len(), 1);
    assert_eq!(
        result.servers_losing_jump_host[0].id,
        dependent.id.0.to_string()
    );

    // Vorschau darf nichts verändern.
    assert!(store.get_server(&target.id).await.is_ok());
    let unchanged = store.get_server(&dependent.id).await.unwrap();
    assert_eq!(unchanged.jump_host, Some(target.id));
}

#[tokio::test]
async fn test_compute_delete_server_result_lists_no_dependents_when_none_reference_it() {
    let target = ServerBuilder::new().name("target").jump_host(None).build();
    let unrelated = ServerBuilder::new()
        .name("unrelated")
        .jump_host(None)
        .build();
    let store = InMemoryProfileStore::new()
        .with_server(target.clone())
        .with_server(unrelated.clone());

    let result =
        compute_delete_server_result(&store, &InMemoryCredentialStore::new(), &target, false)
            .await
            .unwrap();

    assert!(result.servers_losing_jump_host.is_empty());
}

fn server_with_password(
    name: &str,
    jump_host: Option<ServerId>,
    credential_ref: &CredentialRef,
) -> Server {
    ServerBuilder::new()
        .name(name)
        .jump_host(jump_host)
        .auth(AuthMethod::Password {
            credential_ref: credential_ref.clone(),
        })
        .build()
}

/// spec-reviewer-Fund (Review dieses Schritts): ruft die tatsächliche
/// `delete_server`-Funktion auf (denselben Code, den `commands::
/// delete_server` in Produktion aufruft), nicht nur `compute_
/// delete_server_result` (das per Konstruktion nie löscht) — belegt
/// damit die eigentliche, in der Spec geforderte Garantie: "ohne
/// Bestätigung wird nichts gelöscht" gilt für den echten Lösch-Pfad
/// inklusive Keychain, nicht nur für die Vorschau-Berechnung.
#[tokio::test]
async fn test_delete_server_confirm_false_deletes_neither_row_nor_secret() {
    let (_sec_dir, sec) = security_store().await;
    let credential_ref = CredentialRef::new("test:server-password");
    let target = server_with_password("target", None, &credential_ref);
    let store = InMemoryProfileStore::new().with_server(target.clone());
    let credentials = InMemoryCredentialStore::new().with_secret(&credential_ref, "hunter2");

    let preview = delete_server(&store, &credentials, &sec, target.id, false, None)
        .await
        .unwrap();

    assert!(!preview.executed);
    assert!(
        store.get_server(&target.id).await.is_ok(),
        "confirm: false darf die DB-Zeile nicht löschen"
    );
    assert!(
        credentials.get(&credential_ref).is_ok(),
        "confirm: false darf das Keychain-Secret nicht löschen"
    );
}

/// Spec 0038, section 2a: `server_removed` runs after the delete, for
/// the deleted server only, and not on a preview.
#[tokio::test]
async fn test_delete_server_notifies_extension_after_delete() {
    let (_sec_dir, sec) = security_store().await;
    use crate::session_extension::RecordingExtension;

    let credential_ref = CredentialRef::new("test:server-password");
    let target = server_with_password("target", None, &credential_ref);
    let store = InMemoryProfileStore::new().with_server(target.clone());
    let credentials = InMemoryCredentialStore::new().with_secret(&credential_ref, "x");
    let ext = RecordingExtension::default();

    delete_server(&store, &credentials, &sec, target.id, false, Some(&ext))
        .await
        .unwrap();
    assert!(ext.servers.lock().unwrap().is_empty());

    delete_server(&store, &credentials, &sec, target.id, true, Some(&ext))
        .await
        .unwrap();
    assert_eq!(*ext.servers.lock().unwrap(), vec![target.id]);
    assert!(store.get_server(&target.id).await.is_err());
}

/// Gegenstück: `confirm: true` löscht tatsächlich — Keychain-Secret,
/// DB-Zeile, und ein abhängiger Server verliert nur die
/// Jump-Host-Referenz (`ON DELETE SET NULL`), wird nicht mitgelöscht.
#[tokio::test]
async fn test_delete_server_confirm_true_deletes_row_secret_and_nulls_dependent_jump_host() {
    let (_sec_dir, sec) = security_store().await;
    let credential_ref = CredentialRef::new("test:server-password");
    let target = server_with_password("target", None, &credential_ref);
    let dependent = ServerBuilder::new()
        .name("dependent")
        .jump_host(Some(target.id))
        .build();
    let store = InMemoryProfileStore::new()
        .with_server(target.clone())
        .with_server(dependent.clone());
    let credentials = InMemoryCredentialStore::new().with_secret(&credential_ref, "hunter2");

    let result = delete_server(&store, &credentials, &sec, target.id, true, None)
        .await
        .unwrap();

    assert!(result.executed);
    assert!(
        store.get_server(&target.id).await.is_err(),
        "confirm: true muss die DB-Zeile löschen"
    );
    assert!(
        credentials.get(&credential_ref).is_err(),
        "confirm: true muss das Keychain-Secret löschen"
    );
    let orphaned = store.get_server(&dependent.id).await.unwrap();
    assert_eq!(
        orphaned.jump_host, None,
        "abhängiger Server verliert nur die Jump-Host-Referenz, wird nicht mitgelöscht"
    );
    assert!(
        result.secrets_left_behind.is_empty(),
        "bei funktionierendem Schlüsselbund bleibt nichts zurück"
    );
}

/// Spec 0071, A17 (zweiter Punkt): Klemmt der Schlüsselbund, wird der
/// Server **trotzdem** gelöscht — niemand soll auf einem unlöschbaren
/// Server sitzen bleiben. Das Ergebnis sagt dafür ausdrücklich, welche
/// Einträge im Schlüsselbund zurückblieben; sie sind danach verwaist,
/// weil die Server-ID nicht mehr existiert.
///
/// Am Stand vor A17 war `secrets_left_behind` nicht vorhanden und der
/// Rückstand nur im Log sichtbar — das Ergebnis behauptete implizit,
/// alles sei entfernt.
#[tokio::test]
async fn test_delete_server_succeeds_but_reports_secrets_it_could_not_remove() {
    let (_sec_dir, sec) = security_store().await;
    let credential_ref = CredentialRef::new("test:server-password");
    let target = server_with_password("target", None, &credential_ref);
    let store = InMemoryProfileStore::new().with_server(target.clone());
    let credentials = InMemoryCredentialStore::new()
        .with_secret(&credential_ref, "hunter2")
        .with_failing_delete();

    let result = delete_server(&store, &credentials, &sec, target.id, true, None)
        .await
        .expect("das Löschen darf am Schlüsselbund nicht scheitern");

    assert!(result.executed);
    assert!(
        store.get_server(&target.id).await.is_err(),
        "der Server muss trotz Schlüsselbund-Fehler verschwinden"
    );
    assert!(
        result
            .secrets_left_behind
            .contains(&credential_ref.as_str().to_string()),
        "der Rückstand muss im Ergebnis stehen, nicht nur im Log: {:?}",
        result.secrets_left_behind
    );
    assert!(
        credentials.get(&credential_ref).is_ok(),
        "der Test taugt nur, wenn das Secret tatsächlich stehen bleibt"
    );
}

/// Gegenprobe zu A17: Ohne Bestätigung wird nichts gelöscht — und
/// damit kann auch nichts zurückbleiben.
#[tokio::test]
async fn test_delete_server_preview_never_reports_leftovers() {
    let (_sec_dir, sec) = security_store().await;
    let credential_ref = CredentialRef::new("test:server-password");
    let target = server_with_password("target", None, &credential_ref);
    let store = InMemoryProfileStore::new().with_server(target.clone());
    let credentials = InMemoryCredentialStore::new()
        .with_secret(&credential_ref, "hunter2")
        .with_failing_delete();

    let preview = delete_server(&store, &credentials, &sec, target.id, false, None)
        .await
        .unwrap();

    assert!(!preview.executed);
    assert!(preview.secrets_left_behind.is_empty());
}

// --- Issue #100: nicht nutzbare Server ---------------------------------

fn unusable(name: &str) -> ssh_manager_core::profiles::UnusableServer {
    ssh_manager_core::profiles::UnusableServer {
        id: ServerId::new(),
        name: name.to_string(),
        host: "newer.example.invalid".to_string(),
        port: 22,
        username: "deploy".to_string(),
        group_id: None,
        reason: ssh_manager_core::profiles::UnusableReason::UnknownAuthMethod,
    }
}

fn all_slot_refs(id: ServerId) -> Vec<CredentialRef> {
    crate::server_credentials::all_server_secret_refs(id)
}

#[tokio::test]
async fn test_list_unusable_servers_returns_only_the_unusable_entries() {
    let readable = ServerBuilder::new()
        .name("readable")
        .jump_host(None)
        .build();
    let broken = unusable("broken");
    let store = InMemoryProfileStore::new()
        .with_server(readable)
        .with_unusable_server(broken.clone());

    let listed = list_unusable_servers(&store).await.unwrap();

    assert_eq!(listed, vec![crate::dto::UnusableServerDto::from(&broken)]);
    assert_eq!(
        listed[0].reason,
        crate::dto::UnusableReasonDto::UnknownAuthMethod
    );
}

#[tokio::test]
async fn test_delete_unusable_server_preview_deletes_nothing() {
    let (_sec_dir, sec) = security_store().await;
    let broken = unusable("broken");
    let store = InMemoryProfileStore::new().with_unusable_server(broken.clone());
    let mut credentials = InMemoryCredentialStore::new();
    for r in all_slot_refs(broken.id) {
        credentials = credentials.with_secret(&r, "s3cret");
    }

    let preview = delete_unusable_server(&store, &credentials, &sec, broken.id, false, None)
        .await
        .unwrap();

    assert!(!preview.executed);
    assert!(preview.secrets_left_behind.is_empty());
    assert_eq!(store.list_server_entries().await.unwrap().unusable.len(), 1);
    for r in all_slot_refs(broken.id) {
        assert!(credentials.get(&r).is_ok(), "{} must stay", r.as_str());
    }
}

/// Löscht die Zeile und jeden Slot seines Schemas — aber nie ein
/// Secret eines anderen (lesbaren) Servers.
#[tokio::test]
async fn test_delete_unusable_server_removes_row_and_every_slot_of_its_scheme() {
    let (_sec_dir, sec) = security_store().await;
    let broken = unusable("broken");
    let readable = ServerBuilder::new()
        .name("readable")
        .jump_host(Some(broken.id))
        .build();
    let store = InMemoryProfileStore::new()
        .with_server(readable.clone())
        .with_unusable_server(broken.clone());
    let mut credentials = InMemoryCredentialStore::new();
    for r in all_slot_refs(broken.id)
        .into_iter()
        .chain(all_slot_refs(readable.id))
    {
        credentials = credentials.with_secret(&r, "s3cret");
    }

    let result = delete_unusable_server(&store, &credentials, &sec, broken.id, true, None)
        .await
        .unwrap();

    assert!(result.executed);
    assert!(result.secrets_left_behind.is_empty());
    assert_eq!(result.servers_losing_jump_host.len(), 1);
    assert!(store
        .list_server_entries()
        .await
        .unwrap()
        .unusable
        .is_empty());
    for r in all_slot_refs(broken.id) {
        assert!(credentials.get(&r).is_err(), "{} must be gone", r.as_str());
    }
    for r in all_slot_refs(readable.id) {
        assert!(credentials.get(&r).is_ok(), "{} must stay", r.as_str());
    }
}

#[tokio::test]
async fn test_delete_unusable_server_reports_secrets_it_could_not_remove() {
    let (_sec_dir, sec) = security_store().await;
    let broken = unusable("broken");
    let store = InMemoryProfileStore::new().with_unusable_server(broken.clone());
    let password_ref = crate::server_credentials::credential_ref(broken.id, "password");
    let credentials = InMemoryCredentialStore::new()
        .with_secret(&password_ref, "s3cret")
        .with_failing_delete();

    let result = delete_unusable_server(&store, &credentials, &sec, broken.id, true, None)
        .await
        .expect("a stuck secret store must not block the delete");

    assert!(store
        .list_server_entries()
        .await
        .unwrap()
        .unusable
        .is_empty());
    assert!(
        result
            .secrets_left_behind
            .contains(&password_ref.as_str().to_string()),
        "{:?}",
        result.secrets_left_behind
    );
}

/// Dieser Weg bestimmt die Secrets nicht aus der Anmeldeart — für einen
/// lesbaren Server ist er deshalb gesperrt.
#[tokio::test]
async fn test_delete_unusable_server_refuses_a_usable_server() {
    let (_sec_dir, sec) = security_store().await;
    let readable = ServerBuilder::new()
        .name("readable")
        .jump_host(None)
        .build();
    let store = InMemoryProfileStore::new().with_server(readable.clone());
    let sudo = crate::server_credentials::sudo_password_credential_ref(readable.id);
    let credentials = InMemoryCredentialStore::new().with_secret(&sudo, "s3cret");

    assert!(
        delete_unusable_server(&store, &credentials, &sec, readable.id, true, None)
            .await
            .is_err()
    );
    assert!(store.get_server(&readable.id).await.is_ok());
    assert!(credentials.get(&sudo).is_ok());
}

/// Spec 0008 §6a, dokumentierte Grenze: Ein Slot, den erst eine neuere
/// Version einführt, kennt diese Version nicht. Er bleibt beim Löschen
/// stehen und taucht nicht in `secrets_left_behind` auf — genau das
/// sagen Spec und Vorschau-Text. Ändert sich das Verhalten (etwa durch
/// ein Löschen per Präfix), muss die Spec mitgezogen werden.
#[tokio::test]
async fn test_delete_unusable_server_leaves_slots_of_newer_versions_unreported() {
    let (_sec_dir, sec) = security_store().await;
    let broken = unusable("broken");
    let store = InMemoryProfileStore::new().with_unusable_server(broken.clone());
    let newer_slot = crate::server_credentials::credential_ref(broken.id, "token");
    let mut credentials = InMemoryCredentialStore::new().with_secret(&newer_slot, "s3cret");
    for r in all_slot_refs(broken.id) {
        credentials = credentials.with_secret(&r, "s3cret");
    }

    let result = delete_unusable_server(&store, &credentials, &sec, broken.id, true, None)
        .await
        .unwrap();

    assert!(result.executed);
    assert!(result.secrets_left_behind.is_empty());
    for r in all_slot_refs(broken.id) {
        assert!(credentials.get(&r).is_err(), "{} must be gone", r.as_str());
    }
    assert!(credentials.get(&newer_slot).is_ok());
}

/// Gegen den echten SQLite-Store: Eine Zeile mit unbekannter
/// Anmeldeart erscheint als nicht nutzbar, alle anderen normal; danach
/// lässt sie sich samt Secrets löschen.
#[tokio::test]
async fn test_issue_100_sqlite_row_with_unknown_auth_is_listed_and_deletable() {
    let (_sec_dir, sec) = security_store().await;
    let dir = tempfile::tempdir().unwrap();
    let store = persistence_sqlite::SqliteProfileStore::connect_encrypted(
        &dir.path().join("smart-ssh.db"),
        &ssh_manager_core::crypto::DatabaseKey::from_root_key(
            &ssh_manager_core::crypto::RootKey::for_tests([7; 32]),
        ),
    )
    .await
    .unwrap();
    let readable = ServerBuilder::new()
        .name("readable")
        .jump_host(None)
        .build();
    let newer = ServerBuilder::new().name("newer").jump_host(None).build();
    store.create_server(&readable).await.unwrap();
    store.create_server(&newer).await.unwrap();
    persistence_sqlite::test_support::set_raw_auth_method(
        &store,
        &newer.id,
        r#"{"HardwareToken":{"token_ref":"x"}}"#,
    )
    .await;
    let sudo = crate::server_credentials::sudo_password_credential_ref(newer.id);
    let credentials = InMemoryCredentialStore::new().with_secret(&sudo, "s3cret");

    assert_eq!(store.list_servers().await.unwrap(), vec![readable.clone()]);
    let listed = list_unusable_servers(&store).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, newer.id);
    assert_eq!(listed[0].name, "newer");

    let result = delete_unusable_server(&store, &credentials, &sec, newer.id, true, None)
        .await
        .unwrap();
    assert!(result.secrets_left_behind.is_empty());
    assert!(credentials.get(&sudo).is_err());
    assert!(list_unusable_servers(&store).await.unwrap().is_empty());
    assert_eq!(store.list_servers().await.unwrap(), vec![readable]);
    store.close().await;
}

fn password_input(password_value: &str, sudo_password: &str) -> ServerInput {
    ServerInput {
        name: "target".to_string(),
        host: "example.invalid".to_string(),
        port: 22,
        username: "deploy".to_string(),
        group_id: None,
        tags: Vec::new(),
        auth: crate::dto::AuthMethodInput::Password {
            value: Some(password_value.to_string()),
        },
        jump_host: None,
        sudo_password: Some(sudo_password.to_string()),
        post_ingest_policy: Default::default(),
        ai_injection_check_enabled: false,
        sftp_server_path: None,
        elevation_allowed: true,
        file_transfer_only: false,
        start_directory: None,
    }
}

/// Spec 0047, Fund A2: DB-Insert schlägt fehl, NACHDEM sowohl die
/// Auth-Methode (Passwort) als auch das Sudo-Passwort bereits im
/// Keychain standen — beide müssen zurückgerollt werden, nicht nur die
/// Auth-Methode (der ursprüngliche `commands::create_server`-Code rief
/// nur `delete_auth_method_secrets` im Fehlerfall auf, nie
/// `clear_sudo_password` — das Sudo-Passwort blieb verwaist).
#[tokio::test]
async fn test_create_server_rolls_back_all_secrets_on_db_insert_failure() {
    let store = InMemoryProfileStore::new().with_failing_create_server();
    let credentials = InMemoryCredentialStore::new();

    let result = create_server(&store, &credentials, password_input("secret", "hunter2")).await;

    assert!(result.is_err());
    assert!(
        credentials.secrets.lock().unwrap().is_empty(),
        "nach einem fehlgeschlagenen create_server darf kein Keychain-Eintrag \
         übrig bleiben (weder Passwort noch Sudo-Passwort), war aber: {:?}",
        credentials
            .secrets
            .lock()
            .unwrap()
            .keys()
            .collect::<Vec<_>>()
    );
}

/// Gegenprobe zum selben Fund: das Sudo-Passwort-`set()` schlägt fehl,
/// NACHDEM die Auth-Methode (Passwort) bereits erfolgreich geschrieben
/// wurde — dieser Pfad erreicht den DB-Insert gar nicht erst
/// (`resolve_sudo_password` gibt vorher `Err` zurück), trotzdem darf
/// das bereits geschriebene Passwort-Secret nicht verwaist zurück-
/// bleiben. Deckt den zweiten, subtileren Leck-Pfad ab, den die reine
/// "räum bei DB-Fehler die Auth-Methode auf"-Fassung nicht sah.
#[tokio::test]
async fn test_create_server_rolls_back_auth_secret_when_sudo_password_write_fails() {
    let store = InMemoryProfileStore::new();
    let credentials = InMemoryCredentialStore::new().with_failing_set_for_slot("sudo_password");

    let result = create_server(&store, &credentials, password_input("secret", "hunter2")).await;

    assert!(result.is_err());
    assert!(
        credentials.secrets.lock().unwrap().is_empty(),
        "das bereits geschriebene Passwort-Secret darf nach dem fehlgeschlagenen \
         Sudo-Passwort-Write nicht übrig bleiben, war aber: {:?}",
        credentials
            .secrets
            .lock()
            .unwrap()
            .keys()
            .collect::<Vec<_>>()
    );
    assert!(
        store.servers.lock().unwrap().is_empty(),
        "bei einem Fehler vor dem DB-Insert darf keine Server-Zeile entstehen"
    );
}

fn certificate_input(cert_value: &str, key_value: &str) -> ServerInput {
    ServerInput {
        name: "target".to_string(),
        host: "example.invalid".to_string(),
        port: 22,
        username: "deploy".to_string(),
        group_id: None,
        tags: Vec::new(),
        auth: crate::dto::AuthMethodInput::Certificate {
            cert_content: Some(cert_value.to_string()),
            key_content: Some(key_value.to_string()),
        },
        jump_host: None,
        sudo_password: None,
        post_ingest_policy: Default::default(),
        ai_injection_check_enabled: false,
        sftp_server_path: None,
        elevation_allowed: true,
        file_transfer_only: false,
        start_directory: None,
    }
}

fn private_key_input(key_value: &str, passphrase_value: &str) -> ServerInput {
    ServerInput {
        name: "target".to_string(),
        host: "example.invalid".to_string(),
        port: 22,
        username: "deploy".to_string(),
        group_id: None,
        tags: Vec::new(),
        auth: crate::dto::AuthMethodInput::PrivateKey {
            key_content: Some(key_value.to_string()),
            passphrase: Some(passphrase_value.to_string()),
        },
        jump_host: None,
        sudo_password: None,
        post_ingest_policy: Default::default(),
        ai_injection_check_enabled: false,
        sftp_server_path: None,
        elevation_allowed: true,
        file_transfer_only: false,
        start_directory: None,
    }
}

/// spec-reviewer-Fund (Review dieses Schritts, ERHÖHT): dieselbe
/// Zwei-Slot-Teil-Write-Situation wie bei `Certificate` (s. Test unten),
/// nur für `PrivateKey` — der Key-Slot wird zuerst geschrieben, die
/// Passphrase erst danach; schlägt deren Write fehl, darf der bereits
/// geschriebene `private_key`-Slot nicht verwaist zurückbleiben.
#[tokio::test]
async fn test_create_server_rolls_back_private_key_secret_when_passphrase_write_fails() {
    let store = InMemoryProfileStore::new();
    let credentials = InMemoryCredentialStore::new().with_failing_set_for_slot("passphrase");

    let result = create_server(
        &store,
        &credentials,
        private_key_input("key-pem", "hunter2"),
    )
    .await;

    assert!(result.is_err());
    assert!(
        credentials.secrets.lock().unwrap().is_empty(),
        "das bereits geschriebene Private-Key-Secret darf nach dem fehlgeschlagenen \
         Passphrase-Write nicht übrig bleiben, war aber: {:?}",
        credentials
            .secrets
            .lock()
            .unwrap()
            .keys()
            .collect::<Vec<_>>()
    );
    assert!(
        store.servers.lock().unwrap().is_empty(),
        "bei einem Fehler vor dem DB-Insert darf keine Server-Zeile entstehen"
    );
}

/// spec-reviewer-Fund (Review dieses Schritts, ERHÖHT): deckt den in
/// `server_credentials.rs`s eigenem Doc-Kommentar genannten, aber bis
/// dahin ungetesteten zweiten Teil-Write-Pfad ab — `Certificate`
/// schreibt zuerst den `certificate`-Slot, dann erst den
/// `certificate_key`-Slot (s. `resolve_auth_method`). Schlägt der
/// zweite Write fehl, muss der bereits geschriebene `certificate`-Slot
/// zurückgerollt werden, nicht nur der (hier gar nicht erst
/// geschriebene) `certificate_key`-Slot.
#[tokio::test]
async fn test_create_server_rolls_back_certificate_secret_when_certificate_key_write_fails() {
    let store = InMemoryProfileStore::new();
    let credentials = InMemoryCredentialStore::new().with_failing_set_for_slot("certificate_key");

    let result = create_server(
        &store,
        &credentials,
        certificate_input("cert-pem", "key-pem"),
    )
    .await;

    assert!(result.is_err());
    assert!(
        credentials.secrets.lock().unwrap().is_empty(),
        "das bereits geschriebene Zertifikat-Secret darf nach dem fehlgeschlagenen \
         Zertifikats-Key-Write nicht übrig bleiben, war aber: {:?}",
        credentials
            .secrets
            .lock()
            .unwrap()
            .keys()
            .collect::<Vec<_>>()
    );
    assert!(
        store.servers.lock().unwrap().is_empty(),
        "bei einem Fehler vor dem DB-Insert darf keine Server-Zeile entstehen"
    );
}

// --- Spec 0082: Bearbeiten darf keine Zugangsdaten kosten -------------
//
// Jeder Test hier fährt den **ganzen** Bearbeiten-Ablauf
// ([`update_server`]) — Auflösen der Anmeldeart, Sudo-Passwort,
// Schreiben der Datenbank. Genau darin liegt die Zusage: Die
// Einzelteile für sich waren immer schon getestet, kaputt war ihr
// Zusammenspiel (ein Schritt räumte auf, ein späterer scheiterte, und
// niemand nahm das Aufgeräumte zurück).
//
// Ausgangszustand, wo nicht anders genannt: ein gespeicherter Server
// mit `Password` und hinterlegtem Passwort.

use crate::dto::{AuthMethodInput, LOCAL_SERVER_ID};
use crate::server_credentials::{credential_ref, sudo_password_credential_ref};
use crate::test_support::log_capture;
use secrecy::ExposeSecret;

const IDENTITY_PATH: &str = "/home/deploy/.ssh/id_ed25519";

fn stored_server(id: ServerId, auth: AuthMethod) -> Server {
    let mut s = ServerBuilder::new().name("target").jump_host(None).build();
    s.id = id;
    s.auth = auth;
    s
}

fn edit_input(auth: AuthMethodInput) -> ServerInput {
    ServerInput {
        name: "target".to_string(),
        host: "example.invalid".to_string(),
        port: 22,
        username: "deploy".to_string(),
        group_id: None,
        tags: Vec::new(),
        auth,
        jump_host: None,
        sudo_password: None,
        post_ingest_policy: Default::default(),
        ai_injection_check_enabled: false,
        sftp_server_path: None,
        elevation_allowed: true,
        file_transfer_only: false,
        start_directory: None,
    }
}

/// Spec 0102: Anlegen bereinigt das Startverzeichnis, Bearbeiten
/// übernimmt einen neuen Wert und kann ihn wieder entfernen.
#[tokio::test]
async fn test_start_directory_is_normalized_on_create_and_update() {
    let store = InMemoryProfileStore::new();
    let credentials = InMemoryCredentialStore::new();
    let mut input = edit_input(AuthMethodInput::Agent);
    input.start_directory = Some("  /srv/my app  ".to_string());
    let id = create_server(&store, &credentials, input).await.unwrap();
    let stored = |store: &InMemoryProfileStore| {
        store
            .servers
            .lock()
            .unwrap()
            .get(&id)
            .unwrap()
            .start_directory
            .clone()
    };
    assert_eq!(stored(&store).as_deref(), Some("/srv/my app"));

    let mut input = edit_input(AuthMethodInput::Agent);
    input.start_directory = Some("~/work".to_string());
    update_server(&store, &credentials, id, input)
        .await
        .unwrap();
    assert_eq!(stored(&store).as_deref(), Some("~/work"));

    let mut input = edit_input(AuthMethodInput::Agent);
    input.start_directory = Some("   ".to_string());
    update_server(&store, &credentials, id, input)
        .await
        .unwrap();
    assert_eq!(stored(&store), None);
}

/// Spec 0102: ein relativer Pfad wird abgelehnt, bevor irgendetwas
/// geschrieben wird — beim Anlegen wie beim Bearbeiten.
#[tokio::test]
async fn test_relative_start_directory_is_rejected() {
    let store = InMemoryProfileStore::new();
    let credentials = InMemoryCredentialStore::new();
    let mut input = edit_input(AuthMethodInput::Agent);
    input.start_directory = Some("srv/app".to_string());
    assert!(create_server(&store, &credentials, input).await.is_err());
    assert!(store.servers.lock().unwrap().is_empty());

    let mut input = edit_input(AuthMethodInput::Agent);
    input.start_directory = Some("/srv".to_string());
    let id = create_server(&store, &credentials, input).await.unwrap();
    let mut input = edit_input(AuthMethodInput::Agent);
    input.start_directory = Some("app".to_string());
    assert!(update_server(&store, &credentials, id, input)
        .await
        .is_err());
    assert_eq!(
        store
            .servers
            .lock()
            .unwrap()
            .get(&id)
            .unwrap()
            .start_directory
            .as_deref(),
        Some("/srv")
    );
}

fn stored_secret(store: &InMemoryCredentialStore, r: &CredentialRef) -> Option<String> {
    store.get(r).ok().map(|s| s.expose_secret().to_string())
}

/// Die DB-Zeile des Ausgangszustands „Server mit Passwort".
fn password_store(id: ServerId, password_ref: &CredentialRef) -> InMemoryProfileStore {
    InMemoryProfileStore::new().with_server(stored_server(
        id,
        AuthMethod::Password {
            credential_ref: password_ref.clone(),
        },
    ))
}

/// Ausgangszustand „Server mit Passwort": DB-Zeile plus passender Ref,
/// beides unter derselben ID.
fn password_server() -> (ServerId, InMemoryProfileStore, CredentialRef) {
    let id = ServerId::new();
    let password_ref = credential_ref(id, "password");
    let store = password_store(id, &password_ref);
    (id, store, password_ref)
}

fn auth_of(store: &InMemoryProfileStore, id: &ServerId) -> AuthMethod {
    store
        .servers
        .lock()
        .unwrap()
        .get(id)
        .expect("die Server-Zeile muss noch da sein")
        .auth
        .clone()
}

/// T1 (Messung M1): Wechsel auf „Zertifikat" mit beiden Feldern leer.
/// Der Fehler ist richtig — der Preis dafür darf nicht das bisherige
/// Passwort sein.
#[tokio::test]
async fn test_t1_failed_switch_to_certificate_keeps_the_previous_password() {
    let (id, store, password_ref) = password_server();
    let credentials = InMemoryCredentialStore::new().with_secret(&password_ref, "old-password");

    let err = update_server(
        &store,
        &credentials,
        id,
        edit_input(AuthMethodInput::Certificate {
            cert_content: None,
            key_content: None,
        }),
    )
    .await
    .expect_err("ohne Zertifikat darf nicht gespeichert werden");

    assert_eq!(err.code, Some("SERVER_CERTIFICATE_REQUIRED"));
    assert_eq!(
        stored_secret(&credentials, &password_ref).as_deref(),
        Some("old-password"),
        "das Passwort der bisherigen Anmeldeart muss den gescheiterten Wechsel überleben"
    );
    assert!(matches!(auth_of(&store, &id), AuthMethod::Password { .. }));
}

/// T2 (M2): Der Schlüsselbund verweigert das Schreiben des neuen
/// Private Keys.
#[tokio::test]
async fn test_t2_failed_private_key_write_keeps_the_previous_password() {
    let (id, store, password_ref) = password_server();
    let credentials = InMemoryCredentialStore::new()
        .with_secret(&password_ref, "old-password")
        .with_failing_set_for_slot("private_key");

    update_server(
        &store,
        &credentials,
        id,
        edit_input(AuthMethodInput::PrivateKey {
            key_content: Some("-----BEGIN KEY-----".to_string()),
            passphrase: None,
        }),
    )
    .await
    .expect_err("ein fehlgeschlagener Schlüsselbund-Write darf nicht als Erfolg gelten");

    assert_eq!(
        stored_secret(&credentials, &password_ref).as_deref(),
        Some("old-password")
    );
}

/// T3 (M3): Der Wechsel selbst gelingt, erst das Sudo-Passwort
/// scheitert.
#[tokio::test]
async fn test_t3_failed_sudo_password_write_keeps_the_previous_password() {
    let (id, store, password_ref) = password_server();
    let credentials = InMemoryCredentialStore::new()
        .with_secret(&password_ref, "old-password")
        .with_failing_set_for_slot("sudo_password");
    let mut input = edit_input(AuthMethodInput::Agent);
    input.sudo_password = Some("sudo-secret".to_string());

    update_server(&store, &credentials, id, input)
        .await
        .expect_err("ein fehlgeschlagener Sudo-Write darf nicht als Erfolg gelten");

    assert_eq!(
        stored_secret(&credentials, &password_ref).as_deref(),
        Some("old-password")
    );
    assert!(matches!(auth_of(&store, &id), AuthMethod::Password { .. }));
}

/// T4: Alles im Schlüsselbund gelingt, das Schreiben der Datenbank
/// scheitert.
#[tokio::test]
async fn test_t4_failed_database_write_keeps_the_previous_password() {
    let id = ServerId::new();
    let password_ref = credential_ref(id, "password");
    let store = password_store(id, &password_ref).with_failing_update_server();
    let credentials = InMemoryCredentialStore::new().with_secret(&password_ref, "old-password");

    update_server(&store, &credentials, id, edit_input(AuthMethodInput::Agent))
        .await
        .expect_err("ein fehlgeschlagener DB-Write darf nicht als Erfolg gelten");

    assert_eq!(
        stored_secret(&credentials, &password_ref).as_deref(),
        Some("old-password")
    );
}

/// T5 (M4): Zertifikat angegeben, Zertifikats-Key vergessen. Der
/// Aufruf hat den `certificate`-Slot schon geschrieben, bevor die
/// zweite Pflichtfeld-Prüfung zuschlägt — beides muss zurück: das
/// Passwort bleibt, der halb geschriebene neue Slot verschwindet.
#[tokio::test]
async fn test_t5_failed_certificate_switch_keeps_password_and_leaves_no_orphan() {
    let (id, store, password_ref) = password_server();
    let credentials = InMemoryCredentialStore::new().with_secret(&password_ref, "old-password");

    let err = update_server(
        &store,
        &credentials,
        id,
        edit_input(AuthMethodInput::Certificate {
            cert_content: Some("cert-pem".to_string()),
            key_content: None,
        }),
    )
    .await
    .expect_err("ohne Zertifikats-Key darf nicht gespeichert werden");

    assert_eq!(err.code, Some("SERVER_CERTIFICATE_KEY_REQUIRED"));
    assert_eq!(
        stored_secret(&credentials, &password_ref).as_deref(),
        Some("old-password")
    );
    assert!(
        stored_secret(&credentials, &credential_ref(id, "certificate")).is_none(),
        "der bereits geschriebene Zertifikat-Slot darf nicht verwaist zurückbleiben"
    );
}

/// T6 (M5): Private Key → Schlüsseldatei **mit neuer Passphrase**.
/// Beide Anmeldearten legen ihre Passphrase unter demselben Ref ab —
/// wer die Slots der alten Art pauschal abräumt, löscht hier die
/// gerade gespeicherte Passphrase.
#[tokio::test]
async fn test_t6_switch_to_identity_file_with_a_new_passphrase_keeps_the_shared_slot() {
    let id = ServerId::new();
    let key_ref = credential_ref(id, "private_key");
    let passphrase_ref = credential_ref(id, "passphrase");
    let store = InMemoryProfileStore::new().with_server(stored_server(
        id,
        AuthMethod::PrivateKey {
            credential_ref: key_ref.clone(),
            passphrase_ref: Some(passphrase_ref.clone()),
        },
    ));
    let credentials = InMemoryCredentialStore::new()
        .with_secret(&key_ref, "old-key")
        .with_secret(&passphrase_ref, "old-passphrase");

    update_server(
        &store,
        &credentials,
        id,
        edit_input(AuthMethodInput::IdentityFile {
            path: IDENTITY_PATH.to_string(),
            passphrase: Some("new-passphrase".to_string()),
        }),
    )
    .await
    .expect("der Wechsel ist vollständig angegeben und muss gelingen");

    assert_eq!(
        stored_secret(&credentials, &passphrase_ref).as_deref(),
        Some("new-passphrase"),
        "die Passphrase der NEUEN Anmeldeart darf das Aufräumen nicht treffen"
    );
    assert!(
        stored_secret(&credentials, &key_ref).is_none(),
        "der Private-Key-Slot gehört zur alten Art und wird aufgeräumt"
    );
    let AuthMethod::IdentityFile {
        passphrase_ref: saved,
        path,
    } = auth_of(&store, &id)
    else {
        panic!("die DB muss die neue Anmeldeart tragen");
    };
    assert_eq!(path, IDENTITY_PATH);
    assert_eq!(saved.as_ref(), Some(&passphrase_ref));
}

/// T7: derselbe Wechsel **ohne** neue Passphrase — dann verweist die
/// neue Anmeldeart auf gar keinen Slot, und beide alten fallen weg.
#[tokio::test]
async fn test_t7_switch_to_identity_file_without_a_passphrase_clears_both_old_slots() {
    let id = ServerId::new();
    let key_ref = credential_ref(id, "private_key");
    let passphrase_ref = credential_ref(id, "passphrase");
    let store = InMemoryProfileStore::new().with_server(stored_server(
        id,
        AuthMethod::PrivateKey {
            credential_ref: key_ref.clone(),
            passphrase_ref: Some(passphrase_ref.clone()),
        },
    ));
    let credentials = InMemoryCredentialStore::new()
        .with_secret(&key_ref, "old-key")
        .with_secret(&passphrase_ref, "old-passphrase");

    update_server(
        &store,
        &credentials,
        id,
        edit_input(AuthMethodInput::IdentityFile {
            path: IDENTITY_PATH.to_string(),
            passphrase: None,
        }),
    )
    .await
    .expect("eine Schlüsseldatei ohne Passphrase ist vollständig angegeben");

    assert!(stored_secret(&credentials, &key_ref).is_none());
    assert!(stored_secret(&credentials, &passphrase_ref).is_none());
    let AuthMethod::IdentityFile {
        passphrase_ref: saved,
        ..
    } = auth_of(&store, &id)
    else {
        panic!("die DB muss die neue Anmeldeart tragen");
    };
    assert!(saved.is_none());
}

/// T8 (A5): Nachfolger von `test_update_kind_change_cleans_up_
/// abandoned_slot` — beim **erfolgreichen** Wechsel wird der Slot der
/// alten Art sehr wohl entfernt. Ohne diesen Test ließe sich jeder
/// Test darüber auch dadurch grün bekommen, dass man das Aufräumen
/// ganz abschaltet.
#[tokio::test]
async fn test_t8_successful_switch_to_agent_removes_the_abandoned_password_slot() {
    let (id, store, password_ref) = password_server();
    let credentials = InMemoryCredentialStore::new().with_secret(&password_ref, "old-password");

    update_server(&store, &credentials, id, edit_input(AuthMethodInput::Agent))
        .await
        .expect("der Wechsel auf den Agenten braucht keine Eingabe und muss gelingen");

    assert!(
        stored_secret(&credentials, &password_ref).is_none(),
        "nach erfolgreichem Wechsel darf kein verwaister Passwort-Slot zurückbleiben"
    );
    assert!(matches!(auth_of(&store, &id), AuthMethod::Agent));
}

/// Issue #632: "Gespeichertes Passwort entfernen" speichert "kein
/// Passwort" und räumt den Schlüsselbund-Eintrag ab.
#[tokio::test]
async fn test_issue_632_explicit_no_password_removes_the_stored_secret() {
    let (id, store, password_ref) = password_server();
    let credentials = InMemoryCredentialStore::new().with_secret(&password_ref, "old-password");

    update_server(
        &store,
        &credentials,
        id,
        edit_input(AuthMethodInput::NoPassword),
    )
    .await
    .expect("Entfernen des Passworts muss gelingen");

    assert!(matches!(auth_of(&store, &id), AuthMethod::NoPassword));
    assert!(stored_secret(&credentials, &password_ref).is_none());
}

/// Issue #632: Bearbeiten eines Servers ohne Passwort mit leerem Feld
/// lässt ihn ohne Passwort (und schreibt nichts).
#[tokio::test]
async fn test_issue_632_empty_field_keeps_a_server_without_password() {
    let id = ServerId::new();
    let store = InMemoryProfileStore::new().with_server(stored_server(id, AuthMethod::NoPassword));
    let credentials = InMemoryCredentialStore::new();

    update_server(
        &store,
        &credentials,
        id,
        edit_input(AuthMethodInput::Password { value: None }),
    )
    .await
    .expect("leeres Feld muss gelingen");

    assert!(matches!(auth_of(&store, &id), AuthMethod::NoPassword));
    assert!(stored_secret(&credentials, &credential_ref(id, "password")).is_none());
}

/// T9 (A5): gleiche Anmeldeart, leeres Feld — „leer = unverändert"
/// gilt weiter.
#[tokio::test]
async fn test_t9_editing_without_changing_the_method_keeps_the_stored_password() {
    let (id, store, password_ref) = password_server();
    let credentials = InMemoryCredentialStore::new().with_secret(&password_ref, "old-password");

    update_server(
        &store,
        &credentials,
        id,
        edit_input(AuthMethodInput::Password { value: None }),
    )
    .await
    .expect("ein leeres Passwortfeld beim Bearbeiten bedeutet unverändert");

    assert_eq!(
        stored_secret(&credentials, &password_ref).as_deref(),
        Some("old-password")
    );
}

/// T9b: derselbe Fall für die Schlüsseldatei — der Fund aus Spec 0076 (ADR 0065),
/// Passphrase-Verlust beim Bearbeiten, jetzt am **ganzen** Ablauf statt nur an `resolve_auth_method`.
/// Dort prüfte ihn eine Paarliste; hier kann er per Konstruktion nicht
/// mehr auftreten (gleiche Art ⇒ leere Differenzmenge). Der Test hält
/// das fest, statt sich darauf zu verlassen.
#[tokio::test]
async fn test_t9b_editing_an_identity_file_server_keeps_its_stored_passphrase() {
    let id = ServerId::new();
    let passphrase_ref = credential_ref(id, "passphrase");
    let store = InMemoryProfileStore::new().with_server(stored_server(
        id,
        AuthMethod::IdentityFile {
            path: IDENTITY_PATH.to_string(),
            passphrase_ref: Some(passphrase_ref.clone()),
        },
    ));
    let credentials = InMemoryCredentialStore::new().with_secret(&passphrase_ref, "old-passphrase");

    update_server(
        &store,
        &credentials,
        id,
        edit_input(AuthMethodInput::IdentityFile {
            path: IDENTITY_PATH.to_string(),
            passphrase: None,
        }),
    )
    .await
    .expect("das bloße Bearbeiten einer Schlüsseldatei muss gelingen");

    assert_eq!(
        stored_secret(&credentials, &passphrase_ref).as_deref(),
        Some("old-passphrase")
    );
}

/// T10 (A4): Das Speichern gelingt, nur das Aufräumen des alten Slots
/// scheitert. Das Ergebnis bleibt Erfolg — aber der Rückstand darf
/// nicht spurlos verschwinden. Im Log steht der Ref, **nicht** das
/// Passwort.
#[tokio::test]
async fn test_t10_a_failed_cleanup_still_succeeds_but_warns_with_the_ref_only() {
    log_capture::start_recording();
    let (id, store, password_ref) = password_server();
    let credentials = InMemoryCredentialStore::new()
        .with_secret(&password_ref, "old-password")
        .with_failing_delete();

    update_server(&store, &credentials, id, edit_input(AuthMethodInput::Agent))
        .await
        .expect("ein klemmender Schlüsselbund darf das Speichern nicht scheitern lassen");

    assert!(matches!(auth_of(&store, &id), AuthMethod::Agent));
    let log = log_capture::recorded_text();
    assert!(
        log.contains(password_ref.as_str()),
        "der nicht entfernte Eintrag muss mit seinem Ref im Log auftauchen, war: {log}"
    );
    assert!(
        !log.contains("old-password"),
        "der Secret-Inhalt darf nie im Log stehen, war: {log}"
    );
}

/// T11 (M5, Gegenrichtung): Schlüsseldatei → Private Key, beides neu.
/// Auch hier trägt die neue Art den Ref, den die alte als
/// „aufzuräumen" führt.
#[tokio::test]
async fn test_t11_switch_from_identity_file_to_private_key_keeps_the_new_passphrase() {
    let id = ServerId::new();
    let passphrase_ref = credential_ref(id, "passphrase");
    let store = InMemoryProfileStore::new().with_server(stored_server(
        id,
        AuthMethod::IdentityFile {
            path: IDENTITY_PATH.to_string(),
            passphrase_ref: Some(passphrase_ref.clone()),
        },
    ));
    let credentials = InMemoryCredentialStore::new().with_secret(&passphrase_ref, "old-passphrase");

    update_server(
        &store,
        &credentials,
        id,
        edit_input(AuthMethodInput::PrivateKey {
            key_content: Some("-----BEGIN KEY-----".to_string()),
            passphrase: Some("new-passphrase".to_string()),
        }),
    )
    .await
    .expect("der Wechsel ist vollständig angegeben und muss gelingen");

    assert_eq!(
        stored_secret(&credentials, &passphrase_ref).as_deref(),
        Some("new-passphrase")
    );
    let AuthMethod::PrivateKey {
        passphrase_ref: saved,
        ..
    } = auth_of(&store, &id)
    else {
        panic!("die DB muss die neue Anmeldeart tragen");
    };
    assert_eq!(saved.as_ref(), Some(&passphrase_ref));
}

/// T12 (A5): Nachfolger von `test_switching_away_from_an_identity_
/// file_cleans_up_the_passphrase_slot` — die Gegenprobe zu T9b.
#[tokio::test]
async fn test_t12_switching_away_from_an_identity_file_removes_the_passphrase_slot() {
    let id = ServerId::new();
    let passphrase_ref = credential_ref(id, "passphrase");
    let store = InMemoryProfileStore::new().with_server(stored_server(
        id,
        AuthMethod::IdentityFile {
            path: IDENTITY_PATH.to_string(),
            passphrase_ref: Some(passphrase_ref.clone()),
        },
    ));
    let credentials = InMemoryCredentialStore::new().with_secret(&passphrase_ref, "old-passphrase");

    update_server(&store, &credentials, id, edit_input(AuthMethodInput::Agent))
        .await
        .expect("der Wechsel auf den Agenten muss gelingen");

    assert!(
        stored_secret(&credentials, &passphrase_ref).is_none(),
        "verwaister Passphrase-Slot muss nach erfolgreichem Wechsel weg sein"
    );
}

/// T13 (A3, Sudo): Der Rückweg darf **nicht** wie beim Anlegen alle
/// Slots des Servers abräumen. Das Sudo-Passwort ist ein eigener Slot,
/// unabhängig von der Anmeldeart — es gehört weder der alten noch der
/// neuen Art und wird deshalb nie angefasst (R1: der neue Wert bleibt
/// stehen).
#[tokio::test]
async fn test_t13_rollback_never_touches_the_sudo_password_slot() {
    let id = ServerId::new();
    let password_ref = credential_ref(id, "password");
    let sudo_ref = sudo_password_credential_ref(id);
    let store = password_store(id, &password_ref).with_failing_update_server();
    let credentials = InMemoryCredentialStore::new()
        .with_secret(&password_ref, "old-password")
        .with_secret(&sudo_ref, "old-sudo");
    let mut input = edit_input(AuthMethodInput::Agent);
    input.sudo_password = Some("new-sudo".to_string());

    update_server(&store, &credentials, id, input)
        .await
        .expect_err("ein fehlgeschlagener DB-Write darf nicht als Erfolg gelten");

    assert_eq!(
        stored_secret(&credentials, &password_ref).as_deref(),
        Some("old-password"),
        "die bisherige Anmeldeart bleibt verbindbar"
    );
    assert_eq!(
        stored_secret(&credentials, &sudo_ref).as_deref(),
        Some("new-sudo"),
        "das Sudo-Passwort gehört keiner Anmeldeart und darf vom Rückweg nicht \
         abgeräumt werden (R1)"
    );
}

/// spec-reviewer-Fund, Runde 1: Das Aufräumen **nach Erfolg** schloss
/// den Sudo-Slot nicht aus, der Rückweg schon (T13). Diese Asymmetrie
/// ist geschlossen.
///
/// Der Testaufbau ist bewusst ein Zustand, den der Produktivcode nicht
/// erzeugt: eine gespeicherte `AuthMethod::Password`, deren Ref auf
/// `…:sudo_password` zeigt. Genau dafür ist die Ausnahme da — für eine
/// von Hand veränderte Datenbankzeile oder eine künftige Variante, die
/// den Slot-Namen wiederverwendet. Ohne sie löschte der Wechsel auf den
/// Agenten das Sudo-Passwort, das derselbe Aufruf gerade geschrieben
/// hat.
#[tokio::test]
async fn test_cleanup_after_success_never_removes_the_sudo_password_slot() {
    let id = ServerId::new();
    let sudo_ref = sudo_password_credential_ref(id);
    // Die verbogene Zeile: die Anmeldeart verweist auf den Sudo-Slot.
    let store = InMemoryProfileStore::new().with_server(stored_server(
        id,
        AuthMethod::Password {
            credential_ref: sudo_ref.clone(),
        },
    ));
    let credentials = InMemoryCredentialStore::new().with_secret(&sudo_ref, "old-sudo");
    let mut input = edit_input(AuthMethodInput::Agent);
    input.sudo_password = Some("new-sudo".to_string());

    update_server(&store, &credentials, id, input)
        .await
        .expect("der Wechsel auf den Agenten muss gelingen");

    assert_eq!(
        stored_secret(&credentials, &sudo_ref).as_deref(),
        Some("new-sudo"),
        "das Sudo-Passwort gehört keiner Anmeldeart — auch der Erfolgsweg fasst es \
         nicht an"
    );
}

/// T14 (A4 auf dem Rückweg): wie T5, zusätzlich klemmt jedes
/// Entfernen. Der gemeldete Fehler bleibt der **ursprüngliche** —
/// ein per `?` durchgereichter Löschfehler würde dem Nutzer die
/// falsche Ursache nennen.
#[tokio::test]
async fn test_t14_a_failed_rollback_keeps_the_original_error_and_warns() {
    log_capture::start_recording();
    let (id, store, password_ref) = password_server();
    let credentials = InMemoryCredentialStore::new()
        .with_secret(&password_ref, "old-password")
        .with_failing_delete();

    let err = update_server(
        &store,
        &credentials,
        id,
        edit_input(AuthMethodInput::Certificate {
            cert_content: Some("cert-pem".to_string()),
            key_content: None,
        }),
    )
    .await
    .expect_err("ohne Zertifikats-Key darf nicht gespeichert werden");

    assert_eq!(
        err.code,
        Some("SERVER_CERTIFICATE_KEY_REQUIRED"),
        "der Löschfehler des Rückwegs darf den gemeldeten Fehler nicht verdrängen"
    );
    assert_eq!(
        stored_secret(&credentials, &password_ref).as_deref(),
        Some("old-password")
    );
    let log = log_capture::recorded_text();
    let certificate_ref = credential_ref(id, "certificate");
    assert!(
        log.contains(certificate_ref.as_str()),
        "der nicht entfernte Eintrag muss mit seinem Ref im Log auftauchen, war: {log}"
    );
    assert!(
        !log.contains("cert-pem"),
        "der Secret-Inhalt darf nie im Log stehen, war: {log}"
    );
}

/// T15 (A6): Ein lokaler Jump-Host wird abgelehnt, **bevor** irgendein
/// Schlüsselbund-Zugriff passiert. Der Store lehnt jedes Löschen ab —
/// so kann ein zu früh geschriebener Eintrag nicht vom Rückweg
/// verwischt werden und fällt auf.
#[tokio::test]
async fn test_t15_a_local_jump_host_is_rejected_before_any_keychain_access() {
    let (id, store, password_ref) = password_server();
    let credentials = InMemoryCredentialStore::new()
        .with_secret(&password_ref, "old-password")
        .with_failing_delete();
    let mut input = edit_input(AuthMethodInput::PrivateKey {
        key_content: Some("-----BEGIN KEY-----".to_string()),
        passphrase: None,
    });
    input.jump_host = Some(LOCAL_SERVER_ID);
    input.sudo_password = Some("new-sudo".to_string());

    let err = update_server(&store, &credentials, id, input)
        .await
        .expect_err("der lokale Pseudo-Server ist als Jump-Host ausgeschlossen");

    // **Vor** allen weiteren Zusicherungen abgegriffen: `stored_secret`
    // liest selbst über den Store und würde den Zähler sonst hochtreiben,
    // bis die Aussage nichts mehr über den Produktivcode sagt.
    //
    // Was dieser Zähler beweist und was nicht (spec-reviewer-Fund,
    // Runde 1): `update_server` liest heute auf **keinem** Pfad aus dem
    // Credential-Store, der Zähler wäre also auch bei einer ganz ans
    // Ende gerutschten Ablehnung 0. Er ist ein Wächter für künftige
    // Schritte, die selbst lesen (etwa eine Prüfung „ist überhaupt ein
    // Secret hinterlegt"), kein Nachweis für den heutigen Stand. Den
    // führen die Schreib-Zusicherungen darunter.
    let reads_during_the_call = credentials.get_calls();

    assert_eq!(err.code, Some("SERVER_JUMP_HOST_LOCAL"));
    assert_eq!(
        reads_during_the_call, 0,
        "vor der Ablehnung darf nicht einmal gelesen werden"
    );
    assert_eq!(
        stored_secret(&credentials, &password_ref).as_deref(),
        Some("old-password")
    );
    assert!(stored_secret(&credentials, &credential_ref(id, "private_key")).is_none());
    assert!(stored_secret(&credentials, &sudo_password_credential_ref(id)).is_none());
}

/// T15b: dasselbe für den lokalen Pseudo-Server selbst — er hat keine
/// `servers`-Zeile, die Ablehnung muss also vor dem Profil-Lesen
/// greifen.
#[tokio::test]
async fn test_t15b_the_local_pseudo_server_is_rejected_before_any_keychain_access() {
    let id = LOCAL_SERVER_ID;
    let password_ref = credential_ref(id, "password");
    let store = InMemoryProfileStore::new();
    let credentials = InMemoryCredentialStore::new()
        .with_secret(&password_ref, "old-password")
        .with_failing_delete();
    let mut input = edit_input(AuthMethodInput::PrivateKey {
        key_content: Some("-----BEGIN KEY-----".to_string()),
        passphrase: None,
    });
    input.sudo_password = Some("new-sudo".to_string());

    let err = update_server(&store, &credentials, id, input)
        .await
        .expect_err("der lokale Pseudo-Server wird nicht auf diesem Weg bearbeitet");

    // S. T15: der Zähler wird vor den lesenden Zusicherungen abgegriffen,
    // und was er belegt, steht dort.
    let reads_during_the_call = credentials.get_calls();

    // spec-reviewer-Fund, Runde 1: Ohne diese Zusicherung wäre der Test
    // auch dann grün, wenn die `is_local`-Ablehnung ersatzlos entfiele —
    // der Profil-Store ist leer, der Aufruf scheiterte dann eben an
    // `get_server` mit „Server nicht gefunden", und alles Weitere sähe
    // gleich aus. Geprüft wird deshalb, dass die Ablehnung selbst
    // gesprochen hat.
    assert!(
        err.message
            .contains("kann nicht auf diesem Weg bearbeitet werden"),
        "der Fehler muss aus der Ablehnung stammen, nicht aus einem späteren \
         Schritt, war: {}",
        err.message
    );
    assert_eq!(
        reads_during_the_call, 0,
        "vor der Ablehnung darf nicht einmal gelesen werden"
    );
    assert_eq!(
        stored_secret(&credentials, &password_ref).as_deref(),
        Some("old-password")
    );
    assert!(stored_secret(&credentials, &credential_ref(id, "private_key")).is_none());
    assert!(stored_secret(&credentials, &sudo_password_credential_ref(id)).is_none());
}

/// T16 (R1 festhalten): gleiche Anmeldeart mit **neuem** Wert, danach
/// scheitert die Datenbank. Der neue Wert bleibt stehen — er gehört
/// demselben Ref wie der alte, ein Rückweg, der ihn als „in diesem
/// Aufruf geschrieben" entfernt, nähme dem Server seine Anmeldung.
#[tokio::test]
async fn test_t16_an_overwritten_shared_slot_is_never_removed_by_the_rollback() {
    let id = ServerId::new();
    let password_ref = credential_ref(id, "password");
    let store = password_store(id, &password_ref).with_failing_update_server();
    let credentials = InMemoryCredentialStore::new().with_secret(&password_ref, "old-password");

    update_server(
        &store,
        &credentials,
        id,
        edit_input(AuthMethodInput::Password {
            value: Some("new-password".to_string()),
        }),
    )
    .await
    .expect_err("ein fehlgeschlagener DB-Write darf nicht als Erfolg gelten");

    assert_eq!(
        stored_secret(&credentials, &password_ref).as_deref(),
        Some("new-password"),
        "R1: der überschriebene Wert bleibt stehen — gelöscht wird er nie"
    );
}

/// T17 (A3): Der neue Slot steht schon im Schlüsselbund, als die
/// Datenbank scheitert. Er gehört zu keiner gespeicherten Anmeldeart
/// und muss weg.
#[tokio::test]
async fn test_t17_a_database_failure_removes_the_newly_written_private_key() {
    let id = ServerId::new();
    let password_ref = credential_ref(id, "password");
    let store = password_store(id, &password_ref).with_failing_update_server();
    let credentials = InMemoryCredentialStore::new().with_secret(&password_ref, "old-password");

    update_server(
        &store,
        &credentials,
        id,
        edit_input(AuthMethodInput::PrivateKey {
            key_content: Some("-----BEGIN KEY-----".to_string()),
            passphrase: None,
        }),
    )
    .await
    .expect_err("ein fehlgeschlagener DB-Write darf nicht als Erfolg gelten");

    assert_eq!(
        stored_secret(&credentials, &password_ref).as_deref(),
        Some("old-password")
    );
    assert!(
        stored_secret(&credentials, &credential_ref(id, "private_key")).is_none(),
        "der Rückweg muss auch außerhalb der Credential-Auflösung greifen"
    );
}

/// T17b: derselbe Rückweg, nur scheitert diesmal das Sudo-Passwort —
/// ein Schritt, der gar nicht in `resolve_auth_method` liegt.
#[tokio::test]
async fn test_t17b_a_failed_sudo_write_removes_the_newly_written_private_key() {
    let (id, store, password_ref) = password_server();
    let credentials = InMemoryCredentialStore::new()
        .with_secret(&password_ref, "old-password")
        .with_failing_set_for_slot("sudo_password");
    let mut input = edit_input(AuthMethodInput::PrivateKey {
        key_content: Some("-----BEGIN KEY-----".to_string()),
        passphrase: None,
    });
    input.sudo_password = Some("new-sudo".to_string());

    update_server(&store, &credentials, id, input)
        .await
        .expect_err("ein fehlgeschlagener Sudo-Write darf nicht als Erfolg gelten");

    assert_eq!(
        stored_secret(&credentials, &password_ref).as_deref(),
        Some("old-password")
    );
    assert!(stored_secret(&credentials, &credential_ref(id, "private_key")).is_none());
}

/// T18 (M5 auf dem Fehlerweg): Der Rückweg darf „in diesem Aufruf
/// geschrieben" nicht ohne Abgleich mit den Refs der bisherigen Art
/// lesen — sonst löscht er hier die Passphrase, auf die die **alte**,
/// weiterhin gespeicherte Anmeldeart verweist.
#[tokio::test]
async fn test_t18_a_rollback_never_removes_a_slot_the_previous_method_still_uses() {
    let id = ServerId::new();
    let key_ref = credential_ref(id, "private_key");
    let passphrase_ref = credential_ref(id, "passphrase");
    let store = InMemoryProfileStore::new()
        .with_server(stored_server(
            id,
            AuthMethod::PrivateKey {
                credential_ref: key_ref.clone(),
                passphrase_ref: Some(passphrase_ref.clone()),
            },
        ))
        .with_failing_update_server();
    let credentials = InMemoryCredentialStore::new()
        .with_secret(&key_ref, "old-key")
        .with_secret(&passphrase_ref, "old-passphrase");

    update_server(
        &store,
        &credentials,
        id,
        edit_input(AuthMethodInput::IdentityFile {
            path: IDENTITY_PATH.to_string(),
            passphrase: Some("new-passphrase".to_string()),
        }),
    )
    .await
    .expect_err("ein fehlgeschlagener DB-Write darf nicht als Erfolg gelten");

    assert_eq!(
        stored_secret(&credentials, &key_ref).as_deref(),
        Some("old-key"),
        "der Schlüssel der bisherigen Anmeldeart bleibt"
    );
    assert_eq!(
        stored_secret(&credentials, &passphrase_ref).as_deref(),
        Some("new-passphrase"),
        "der gemeinsame Slot bleibt stehen (R1) — gelöscht wäre die alte Anmeldung \
         nicht mehr zu entsperren"
    );
    assert!(
        matches!(auth_of(&store, &id), AuthMethod::PrivateKey { .. }),
        "die Datenbank ist unverändert"
    );
}

// --- Issue #48: Verschieben per Drag-and-drop -------------------------

fn stored_group(
    name: &str,
    parent: Option<ssh_manager_core::profiles::GroupId>,
) -> ssh_manager_core::profiles::Group {
    let now = Utc::now();
    ssh_manager_core::profiles::Group {
        id: ssh_manager_core::profiles::GroupId::new(),
        name: name.to_string(),
        parent_id: parent,
        notes: String::new(),
        created_at: now,
        updated_at: now,
    }
}

#[tokio::test]
async fn test_move_server_into_subgroup_and_back_to_root() {
    let parent = stored_group("prod", None);
    let child = stored_group("web", Some(parent.id));
    let (id, store, _) = password_server();
    let store = store.with_group(parent.clone()).with_group(child.clone());

    move_server_to_group(&store, id, Some(child.id))
        .await
        .unwrap();
    assert_eq!(
        store.get_server(&id).await.unwrap().group_id,
        Some(child.id)
    );

    move_server_to_group(&store, id, Some(parent.id))
        .await
        .unwrap();
    assert_eq!(
        store.get_server(&id).await.unwrap().group_id,
        Some(parent.id)
    );

    move_server_to_group(&store, id, None).await.unwrap();
    assert_eq!(store.get_server(&id).await.unwrap().group_id, None);
}

/// Issue #48, AC „The move commands do not read or write credentials":
/// `move_server_to_group` bekommt keinen `CredentialStore` — dieser
/// Test hält fest, dass die Zeile danach dieselbe Anmeldeart samt
/// derselben Schlüsselbund-Verweise trägt und sich außer `group_id`
/// (und `updated_at`) nichts geändert hat, und dass der Schlüsselbund
/// unberührt ist.
#[tokio::test]
async fn test_move_server_keeps_auth_and_every_other_field() {
    let target = stored_group("prod", None);
    let (id, store, password_ref) = password_server();
    let store = store.with_group(target.clone());
    let credentials = InMemoryCredentialStore::new().with_secret(&password_ref, "s3cret");
    let before = store.get_server(&id).await.unwrap();

    move_server_to_group(&store, id, Some(target.id))
        .await
        .unwrap();

    let after = store.get_server(&id).await.unwrap();
    assert_eq!(after.group_id, Some(target.id));
    assert_eq!(after.auth, before.auth);
    let mut expected = before.clone();
    expected.group_id = Some(target.id);
    expected.updated_at = after.updated_at;
    assert_eq!(format!("{after:?}"), format!("{expected:?}"));
    assert_eq!(
        stored_secret(&credentials, &password_ref).as_deref(),
        Some("s3cret")
    );
    assert_eq!(credentials.secrets.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn test_move_server_into_unknown_group_fails_and_changes_nothing() {
    let (id, store, _) = password_server();

    let result =
        move_server_to_group(&store, id, Some(ssh_manager_core::profiles::GroupId::new())).await;

    assert!(result.is_err());
    assert_eq!(store.get_server(&id).await.unwrap().group_id, None);
}

#[tokio::test]
async fn test_move_local_pseudo_server_is_rejected() {
    let target = stored_group("prod", None);
    let store = InMemoryProfileStore::new().with_group(target.clone());

    let result = move_server_to_group(&store, LOCAL_SERVER_ID, Some(target.id)).await;

    assert!(result.is_err());
}

/// Issue #1669: create and update carry "file transfer only" into the profile.
#[tokio::test]
async fn test_create_and_update_server_keep_file_transfer_only() {
    let store = InMemoryProfileStore::new();
    let credentials = InMemoryCredentialStore::new();
    let mut input = password_input("pw", "sudo");
    input.file_transfer_only = true;
    let id = create_server(&store, &credentials, input).await.unwrap();
    assert!(store.get_server(&id).await.unwrap().file_transfer_only);

    let mut edit = password_input("pw", "sudo");
    edit.auth = crate::dto::AuthMethodInput::Password { value: None };
    edit.sudo_password = None;
    edit.file_transfer_only = false;
    update_server(&store, &credentials, id, edit).await.unwrap();
    assert!(!store.get_server(&id).await.unwrap().file_transfer_only);
}

/// Issue #2082: deleting a server drops its id from the MCP allow list in
/// every UUID spelling, keeps the other ids and leaves other settings alone.
#[tokio::test(flavor = "multi_thread")]
async fn test_2082_delete_server_removes_its_id_from_the_mcp_allow_list() {
    let (_dir, sec) = security_store().await;
    let target = ServerBuilder::new().name("target").build();
    let other = ServerBuilder::new().name("other").build();
    let store = InMemoryProfileStore::new()
        .with_server(target.clone())
        .with_server(other.clone());
    let t = target.id.0;
    sec.set_settings(&[
        (
            "mcpServerAllowedServerIds",
            serde_json::json!([
                t.hyphenated().to_string().to_uppercase(),
                other.id.0.to_string(),
                t.simple().to_string(),
                format!("{{{t}}}"),
                t.urn().to_string(),
                "not-a-uuid",
            ]),
        ),
        ("mcpServerEnabled", serde_json::json!(true)),
    ])
    .await
    .unwrap();

    delete_server(
        &store,
        &InMemoryCredentialStore::new(),
        &sec,
        target.id,
        true,
        None,
    )
    .await
    .unwrap();

    assert_eq!(
        sec.get_setting("mcpServerAllowedServerIds").await.unwrap(),
        Some(serde_json::json!([other.id.0.to_string(), "not-a-uuid"]))
    );
    assert_eq!(
        sec.get_setting("mcpServerEnabled").await.unwrap(),
        Some(serde_json::json!(true))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn test_2082_delete_server_not_on_the_list_changes_nothing() {
    let (_dir, sec) = security_store().await;
    let target = ServerBuilder::new().name("target").build();
    let store = InMemoryProfileStore::new().with_server(target.clone());
    let list = serde_json::json!([ServerId::new().0.to_string()]);
    sec.set_settings(&[("mcpServerAllowedServerIds", list.clone())])
        .await
        .unwrap();

    delete_server(
        &store,
        &InMemoryCredentialStore::new(),
        &sec,
        target.id,
        true,
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        sec.get_setting("mcpServerAllowedServerIds").await.unwrap(),
        Some(list)
    );

    // No list at all: still nothing is written.
    let (_dir2, empty) = security_store().await;
    let again = ServerBuilder::new().name("again").build();
    let store = InMemoryProfileStore::new().with_server(again.clone());
    delete_server(
        &store,
        &InMemoryCredentialStore::new(),
        &empty,
        again.id,
        true,
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        empty
            .get_setting("mcpServerAllowedServerIds")
            .await
            .unwrap(),
        None
    );
}

/// The preview deletes nothing, so it must not touch the allow list either.
#[tokio::test(flavor = "multi_thread")]
async fn test_2082_preview_keeps_the_id_on_the_allow_list() {
    let (_dir, sec) = security_store().await;
    let target = ServerBuilder::new().name("target").build();
    let store = InMemoryProfileStore::new().with_server(target.clone());
    let list = serde_json::json!([target.id.0.to_string()]);
    sec.set_settings(&[("mcpServerAllowedServerIds", list.clone())])
        .await
        .unwrap();
    delete_server(
        &store,
        &InMemoryCredentialStore::new(),
        &sec,
        target.id,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        sec.get_setting("mcpServerAllowedServerIds").await.unwrap(),
        Some(list)
    );
}

/// A settings move that has not finished means the list cannot be trusted:
/// the failure is reported and the server stays.
#[tokio::test(flavor = "multi_thread")]
async fn test_2082_unavailable_settings_fail_the_delete_and_keep_the_server() {
    let dir = tempfile::tempdir().unwrap();
    let sec =
        persistence_sqlite::SqliteProfileStore::connect_plaintext(&dir.path().join("db.sqlite"))
            .await
            .unwrap()
            .security_store(tokio::runtime::Handle::current());
    let target = ServerBuilder::new().name("target").build();
    let store = InMemoryProfileStore::new().with_server(target.clone());

    let err = delete_server(
        &store,
        &InMemoryCredentialStore::new(),
        &sec,
        target.id,
        true,
        None,
    )
    .await
    .unwrap_err();

    assert_eq!(err.code, Some("SECURITY_SETTINGS_FAILED"));
    assert!(store.get_server(&target.id).await.is_ok());
}

/// A write that fails while the id is on the list reports the failure and the
/// server stays (deleting it would leave its id allowed).
#[tokio::test(flavor = "multi_thread")]
async fn test_2082_failed_allow_list_write_fails_the_delete_and_keeps_the_server() {
    let (_dir, sec) = security_store().await;
    let target = ServerBuilder::new().name("target").build();
    let store = InMemoryProfileStore::new().with_server(target.clone());
    sec.set_settings(&[(
        "mcpServerAllowedServerIds",
        serde_json::json!([target.id.0.to_string()]),
    )])
    .await
    .unwrap();
    sec.fail_inserts_into("security_settings").await.unwrap();

    let err = delete_server(
        &store,
        &InMemoryCredentialStore::new(),
        &sec,
        target.id,
        true,
        None,
    )
    .await
    .unwrap_err();

    assert_eq!(err.code, Some("SECURITY_SETTINGS_FAILED"));
    assert!(store.get_server(&target.id).await.is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn test_2082_delete_unusable_server_removes_its_id_from_the_allow_list() {
    let (_dir, sec) = security_store().await;
    let broken = unusable("broken");
    let store = InMemoryProfileStore::new().with_unusable_server(broken.clone());
    sec.set_settings(&[(
        "mcpServerAllowedServerIds",
        serde_json::json!([broken.id.0.to_string()]),
    )])
    .await
    .unwrap();

    delete_unusable_server(
        &store,
        &InMemoryCredentialStore::new(),
        &sec,
        broken.id,
        true,
        None,
    )
    .await
    .unwrap();

    assert_eq!(
        sec.get_setting("mcpServerAllowedServerIds").await.unwrap(),
        Some(serde_json::json!([]))
    );
}
