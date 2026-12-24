//! Issue #1637: add/list/update/delete of configs of an extension kind, and
//! the factory path through the kind.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use persistence_sqlite::SqliteProfileStore;
use secrecy::SecretString;
use ssh_manager_core::ai::{AiProvider, ProviderType};
use ssh_manager_core::profiles::{CredentialResult, CredentialStore};

use super::*;
use crate::ai_provider_factory::{build_ai_provider_from_config, AiProviderBuildError};
use crate::ai_provider_kind::{AiProviderBuildInput, AiProviderBuildPurpose, AiProviderKind};
use crate::test_support::InMemoryCredentialStore;
use ai_providers::RateLimitRegistry;

struct Acme {
    needs_credential: bool,
    builds: AtomicUsize,
}

impl Acme {
    fn arc(needs_credential: bool) -> Arc<Self> {
        Arc::new(Self {
            needs_credential,
            builds: AtomicUsize::new(0),
        })
    }
}

struct Noop;
impl AiProvider for Noop {
    fn send(
        &self,
        _c: ssh_manager_core::ai::RedactedContext,
    ) -> std::pin::Pin<Box<dyn futures::Stream<Item = ssh_manager_core::ai::AiEvent> + Send>> {
        Box::pin(futures::stream::empty())
    }
}

struct Wrapper(Arc<Acme>);

impl AiProviderKind for Wrapper {
    fn id(&self) -> &str {
        "acme"
    }
    fn needs_credential(&self) -> bool {
        self.0.needs_credential
    }
    fn validate_settings(&self, s: &serde_json::Value) -> Result<(), String> {
        if s.get("region").and_then(|r| r.as_str()).is_some() {
            Ok(())
        } else {
            Err("region is required".into())
        }
    }
    fn build(&self, input: AiProviderBuildInput<'_>) -> Result<Box<dyn AiProvider>, String> {
        self.0.builds.fetch_add(1, Ordering::SeqCst);
        assert_eq!(input.credential.is_some(), self.0.needs_credential);
        Ok(Box::new(Noop))
    }
}

fn registry(kind: &Arc<Acme>) -> AiProviderKindRegistry {
    AiProviderKindRegistry::new(vec![Arc::new(Wrapper(kind.clone()))]).unwrap()
}

fn input(kind: &str, settings: serde_json::Value, key: &str) -> AiProviderConfigInput {
    AiProviderConfigInput {
        provider_type: ProviderType::Extension,
        display_name: "Acme".into(),
        base_url: None,
        model: "m1".into(),
        supports_native_tool_calling: true,
        api_key: key.into(),
        extra_headers: Vec::new(),
        attestation_url: None,
        max_tokens_override: None,
        web_research_enabled: true,
        extension_kind: Some(kind.into()),
        extension_settings: Some(settings),
    }
}

async fn db() -> (tempfile::TempDir, SqliteProfileStore) {
    let dir = tempfile::tempdir().unwrap();
    let db = SqliteProfileStore::connect_plaintext(&dir.path().join("m.db"))
        .await
        .unwrap();
    (dir, db)
}

fn code(e: &CommandError) -> &'static str {
    e.code.unwrap_or_default()
}

#[tokio::test]
async fn test_add_list_update_activate_delete_extension_config() {
    let (_d, db) = db().await;
    let store = db.ai_provider_store();
    let creds = InMemoryCredentialStore::new();
    let acme = Acme::arc(true);
    let kinds = registry(&acme);

    let id = add(
        &store,
        &creds,
        &kinds,
        input("acme", serde_json::json!({"region": "eu"}), "key-1"),
    )
    .await
    .unwrap();
    let listed = list(&store, &kinds).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].extension_kind.as_deref(), Some("acme"));
    assert_eq!(
        listed[0].extension_settings,
        Some(serde_json::json!({"region": "eu"}))
    );
    assert!(listed[0].available);
    let cfg = store.get(&id).await.unwrap();
    assert!(creds.get(cfg.credential_ref.as_ref().unwrap()).is_ok());

    update(
        &store,
        &kinds,
        id,
        input("acme", serde_json::json!({"region": "us"}), ""),
    )
    .await
    .unwrap();
    let cfg = store.get(&id).await.unwrap();
    assert_eq!(
        cfg.extension_settings,
        Some(serde_json::json!({"region": "us"}))
    );

    store.set_active(&id, chrono::Utc::now()).await.unwrap();
    assert!(store.get(&id).await.unwrap().is_active);

    // The active provider cannot be deleted; deactivate by activating another.
    assert!(delete(&store, id).await.is_err());
    let other = add(
        &store,
        &creds,
        &kinds,
        input("acme", serde_json::json!({"region": "ap"}), "key-2"),
    )
    .await
    .unwrap();
    store.set_active(&other, chrono::Utc::now()).await.unwrap();
    delete(&store, id).await.unwrap();
    assert_eq!(list(&store, &kinds).await.unwrap().len(), 1);
}

#[tokio::test]
async fn test_invalid_settings_are_rejected_with_the_kinds_message() {
    let (_d, db) = db().await;
    let store = db.ai_provider_store();
    let creds = InMemoryCredentialStore::new();
    let kinds = registry(&Acme::arc(true));
    let err = add(
        &store,
        &creds,
        &kinds,
        input("acme", serde_json::json!({}), "k"),
    )
    .await
    .unwrap_err();
    assert_eq!(code(&err), AI_PROVIDER_SETTINGS_INVALID);
    assert!(err.message.contains("region is required"));
    assert!(store.list().await.unwrap().is_empty());
}

#[tokio::test]
async fn test_unknown_kind_and_foreign_fields_are_rejected() {
    let (_d, db) = db().await;
    let store = db.ai_provider_store();
    let creds = InMemoryCredentialStore::new();
    let kinds = registry(&Acme::arc(true));
    let err = add(
        &store,
        &creds,
        &kinds,
        input("nope", serde_json::json!({}), "k"),
    )
    .await
    .unwrap_err();
    assert_eq!(code(&err), AI_PROVIDER_KIND_UNKNOWN);

    let mut with_url = input("acme", serde_json::json!({"region": "eu"}), "k");
    with_url.base_url = Some("https://x".into());
    let err = add(&store, &creds, &kinds, with_url).await.unwrap_err();
    assert_eq!(code(&err), AI_PROVIDER_EXTENSION_INVALID);

    // Extension fields on a built-in config.
    let mut builtin = input("acme", serde_json::json!({}), "k");
    builtin.provider_type = ProviderType::Anthropic;
    let err = add(&store, &creds, &kinds, builtin).await.unwrap_err();
    assert_eq!(code(&err), AI_PROVIDER_EXTENSION_INVALID);

    // Missing key for a kind that needs a credential.
    let err = add(
        &store,
        &creds,
        &kinds,
        input("acme", serde_json::json!({"region": "eu"}), ""),
    )
    .await
    .unwrap_err();
    assert_eq!(code(&err), "AI_API_KEY_REQUIRED");
}

#[tokio::test]
async fn test_unavailable_kind_is_listed_and_deletable() {
    let (_d, db) = db().await;
    let store = db.ai_provider_store();
    let creds = InMemoryCredentialStore::new();
    let acme = Acme::arc(false);
    let id = add(
        &store,
        &creds,
        &registry(&acme),
        input("acme", serde_json::json!({"region": "eu"}), ""),
    )
    .await
    .unwrap();
    let empty = AiProviderKindRegistry::default();
    let listed = list(&store, &empty).await.unwrap();
    assert!(!listed[0].available);
    delete(&store, id).await.unwrap();
    assert!(list(&store, &empty).await.unwrap().is_empty());
}

#[tokio::test]
async fn test_factory_builds_through_kind_and_reads_no_credential_when_not_needed() {
    let (_d, db) = db().await;
    let store = db.ai_provider_store();
    let creds = InMemoryCredentialStore::new();
    let acme = Acme::arc(false);
    let kinds = registry(&acme);
    let id = add(
        &store,
        &creds,
        &kinds,
        input("acme", serde_json::json!({"region": "eu"}), ""),
    )
    .await
    .unwrap();
    let cfg = store.get(&id).await.unwrap();
    assert!(cfg.credential_ref.is_none());

    let rate = RateLimitRegistry::new();
    let built = build_ai_provider_from_config(
        &rate,
        &kinds,
        &creds,
        &cfg,
        false,
        AiProviderBuildPurpose::Chat,
        &[],
    );
    assert!(built.is_ok());
    assert_eq!(acme.builds.load(Ordering::SeqCst), 1);
    assert_eq!(creds.get_calls(), 0, "no credential read");

    // Unregistered kind: no provider, nothing built.
    let result = build_ai_provider_from_config(
        &rate,
        &AiProviderKindRegistry::default(),
        &creds,
        &cfg,
        false,
        AiProviderBuildPurpose::Chat,
        &[],
    );
    assert!(matches!(result, Err(AiProviderBuildError::UnknownKind(k)) if k == "acme"));
    assert_eq!(acme.builds.load(Ordering::SeqCst), 1);
}

/// A config that carries a `credential_ref` but whose kind needs no
/// credential never triggers a read (sync and async builder).
#[tokio::test]
async fn test_factory_skips_read_when_config_has_ref_but_kind_needs_none() {
    use ssh_manager_core::profiles::CredentialRef;
    let (_d, db) = db().await;
    let store = db.ai_provider_store();
    let creds = Arc::new(InMemoryCredentialStore::new());
    let acme = Acme::arc(false);
    let kinds = registry(&acme);
    let id = add(
        &store,
        &*creds,
        &kinds,
        input("acme", serde_json::json!({"region": "eu"}), ""),
    )
    .await
    .unwrap();
    let mut cfg = store.get(&id).await.unwrap();
    cfg.credential_ref = Some(CredentialRef::new("ai-provider:present"));
    let rate = RateLimitRegistry::new();

    build_ai_provider_from_config(
        &rate,
        &kinds,
        &*creds,
        &cfg,
        false,
        AiProviderBuildPurpose::Chat,
        &[],
    )
    .map(|_| ())
    .unwrap();
    assert_eq!(creds.get_calls(), 0, "sync builder reads no credential");

    crate::ai_provider_factory::build_ai_provider_from_config_async(
        &rate,
        &kinds,
        creds.clone(),
        &cfg,
        false,
        AiProviderBuildPurpose::Chat,
        &[],
    )
    .await
    .map(|_| ())
    .unwrap();
    assert_eq!(creds.get_calls(), 0, "async builder reads no credential");
    assert_eq!(acme.builds.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn test_update_cannot_switch_between_builtin_and_extension() {
    let (_d, db) = db().await;
    let store = db.ai_provider_store();
    let creds = InMemoryCredentialStore::new();
    let kinds = registry(&Acme::arc(false));
    let id = add(
        &store,
        &creds,
        &kinds,
        input("acme", serde_json::json!({"region": "eu"}), ""),
    )
    .await
    .unwrap();
    let mut to_builtin = input("acme", serde_json::json!({}), "k");
    to_builtin.provider_type = ProviderType::Ollama;
    to_builtin.extension_kind = None;
    to_builtin.extension_settings = None;
    let err = update(&store, &kinds, id, to_builtin).await.unwrap_err();
    assert_eq!(code(&err), AI_PROVIDER_EXTENSION_INVALID);
}

struct CountingDecorator(Arc<std::sync::Mutex<Vec<String>>>);
impl crate::ai_provider_decorator::AiProviderDecorator for CountingDecorator {
    fn decorate(
        &self,
        info: &crate::ai_provider_decorator::AiProviderInfo,
        provider: Box<dyn AiProvider>,
    ) -> Box<dyn AiProvider> {
        self.0.lock().unwrap().push(info.base_url.clone());
        provider
    }
}

#[tokio::test]
async fn test_decorators_run_for_extension_providers() {
    let (_d, db) = db().await;
    let store = db.ai_provider_store();
    let creds = InMemoryCredentialStore::new();
    let kinds = registry(&Acme::arc(false));
    let id = add(
        &store,
        &creds,
        &kinds,
        input("acme", serde_json::json!({"region": "eu"}), ""),
    )
    .await
    .unwrap();
    let cfg = store.get(&id).await.unwrap();
    let log = Arc::new(std::sync::Mutex::new(Vec::new()));
    let deco: Arc<dyn crate::ai_provider_decorator::AiProviderDecorator> =
        Arc::new(CountingDecorator(log.clone()));
    build_ai_provider_from_config(
        &RateLimitRegistry::new(),
        &kinds,
        &creds,
        &cfg,
        false,
        AiProviderBuildPurpose::Notes,
        &[deco],
    )
    .unwrap();
    assert_eq!(*log.lock().unwrap(), vec!["extension:acme".to_string()]);
}

async fn add_acme_with_key(
    store: &SqliteAiProviderStore,
    creds: &(dyn CredentialStore + Sync),
) -> ProviderId {
    let acme = Acme::arc(true);
    add(
        store,
        creds,
        &registry(&acme),
        input("acme", serde_json::json!({"region": "eu"}), "key-1"),
    )
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn test_delete_of_active_provider_keeps_its_credential() {
    let (_d, db) = db().await;
    let store = db.ai_provider_store();
    let creds = db.credential_store(tokio::runtime::Handle::current());
    let id = add_acme_with_key(&store, &creds).await;
    store.set_active(&id, chrono::Utc::now()).await.unwrap();

    let err = delete(&store, id).await.unwrap_err();

    assert_eq!(code(&err), "AI_PROVIDER_ACTIVE_DELETION_FORBIDDEN");
    assert!(creds.get(&credential_ref_for(id)).is_ok());
    assert!(store.get(&id).await.unwrap().is_active);
}

#[tokio::test]
async fn test_delete_of_unknown_provider_is_not_found() {
    let (_d, db) = db().await;
    let store = db.ai_provider_store();
    let err = delete(&store, ProviderId::new()).await.unwrap_err();
    assert_eq!(code(&err), "AI_PROVIDER_NOT_FOUND");
}

#[tokio::test(flavor = "multi_thread")]
async fn test_delete_removes_row_and_key_together() {
    let (_d, db) = db().await;
    let store = db.ai_provider_store();
    let creds = db.credential_store(tokio::runtime::Handle::current());
    let id = add_acme_with_key(&store, &creds).await;

    delete(&store, id).await.unwrap();

    assert!(store.get(&id).await.is_err());
    assert!(creds.get(&credential_ref_for(id)).is_err());
}

// A delete and an activation of the same provider run concurrently. Either
// the activation wins (delete refused, row and key stay) or the delete wins
// (row and key gone, activation fails); an activated provider never loses its
// key.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_concurrent_delete_and_set_active_never_leave_an_active_provider_without_key() {
    let (_d, db) = db().await;
    let store = db.ai_provider_store();
    let creds = db.credential_store(tokio::runtime::Handle::current());
    for i in 0..100 {
        let id = add_acme_with_key(&store, &creds).await;
        let (s1, s2) = (db.ai_provider_store(), db.ai_provider_store());
        let del = tokio::spawn(async move { delete(&s1, id).await });
        let act = tokio::spawn(async move { s2.set_active(&id, chrono::Utc::now()).await });
        let (del, act) = (del.await.unwrap(), act.await.unwrap());

        if act.is_ok() {
            let err = del.unwrap_err();
            assert_eq!(
                code(&err),
                "AI_PROVIDER_ACTIVE_DELETION_FORBIDDEN",
                "iteration {i}"
            );
            assert!(store.get(&id).await.unwrap().is_active, "iteration {i}");
            assert!(creds.get(&credential_ref_for(id)).is_ok(), "iteration {i}");
            // Deactivate by activating another so the next iteration starts clean.
            let other = add_acme_with_key(&store, &creds).await;
            store.set_active(&other, chrono::Utc::now()).await.unwrap();
        } else {
            del.unwrap();
            assert!(store.get(&id).await.is_err(), "iteration {i}");
            assert!(creds.get(&credential_ref_for(id)).is_err(), "iteration {i}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn test_failing_key_delete_keeps_provider_and_key_and_backup_validates() {
    let (_d, db) = db().await;
    let store = db.ai_provider_store();
    let creds = db.credential_store(tokio::runtime::Handle::current());
    let id = add_acme_with_key(&store, &creds).await;
    db.execute_for_tests(
        "CREATE TRIGGER secrets_delete_fails BEFORE DELETE ON secrets \
         BEGIN SELECT RAISE(ABORT, 'delete refused'); END",
    )
    .await
    .unwrap();

    assert!(delete(&store, id).await.is_err());

    assert!(store.get(&id).await.is_ok(), "the provider is still there");
    assert!(
        creds.get(&credential_ref_for(id)).is_ok(),
        "the key is still there"
    );
    // An empty change set validates the whole current state (the check that
    // rejects a credential with an unknown owner).
    let host_keys = crate::host_key_store::DatabaseHostKeyStore::load(
        db.security_store(tokio::runtime::Handle::current()),
    )
    .await
    .unwrap();
    crate::backup::apply_changes(
        &db.backup_store(),
        &host_keys,
        &crate::backup::ChangeSet::default(),
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn test_update_with_new_key_changes_both_and_without_keeps_the_key() {
    use secrecy::ExposeSecret;
    let (_d, db) = db().await;
    let store = db.ai_provider_store();
    let creds = db.credential_store(tokio::runtime::Handle::current());
    let kinds = registry(&Acme::arc(true));
    let id = add_acme_with_key(&store, &creds).await;
    let key = || creds.get(&credential_ref_for(id)).unwrap();

    update(
        &store,
        &kinds,
        id,
        input("acme", serde_json::json!({"region": "us"}), "key-2"),
    )
    .await
    .unwrap();
    assert_eq!(key().expose_secret(), "key-2");
    assert_eq!(
        store.get(&id).await.unwrap().extension_settings,
        Some(serde_json::json!({"region": "us"}))
    );

    update(
        &store,
        &kinds,
        id,
        input("acme", serde_json::json!({"region": "ap"}), ""),
    )
    .await
    .unwrap();
    assert_eq!(key().expose_secret(), "key-2");
}

#[tokio::test(flavor = "multi_thread")]
async fn test_update_of_a_deleted_provider_is_not_found_and_stores_no_key() {
    let (_d, db) = db().await;
    let store = db.ai_provider_store();
    let creds = db.credential_store(tokio::runtime::Handle::current());
    let kinds = registry(&Acme::arc(true));
    let id = add_acme_with_key(&store, &creds).await;
    delete(&store, id).await.unwrap();

    let err = update(
        &store,
        &kinds,
        id,
        input("acme", serde_json::json!({"region": "us"}), "late"),
    )
    .await
    .unwrap_err();

    assert_eq!(code(&err), "AI_PROVIDER_NOT_FOUND");
    assert!(creds.get(&credential_ref_for(id)).is_err());
}

/// Outcome check: after a delete, with or without a following update, neither
/// the provider nor its key exists. Atomicity of the row and key writes is
/// proven in `persistence-sqlite` by
/// `test_update_with_failing_key_write_changes_nothing`.
#[tokio::test(flavor = "multi_thread")]
async fn test_update_after_delete_leaves_no_key() {
    let (_d, db) = db().await;
    let store = db.ai_provider_store();
    let creds = db.credential_store(tokio::runtime::Handle::current());
    let kinds = registry(&Acme::arc(true));
    let id = add_acme_with_key(&store, &creds).await;
    let new = || input("acme", serde_json::json!({"region": "us"}), "key-2");

    update(&store, &kinds, id, new()).await.unwrap();
    delete(&store, id).await.unwrap();
    assert!(store.get(&id).await.is_err());
    assert!(
        creds.get(&credential_ref_for(id)).is_err(),
        "no orphaned key"
    );

    assert!(update(&store, &kinds, id, new()).await.is_err());
    assert!(
        creds.get(&credential_ref_for(id)).is_err(),
        "no key after a late update"
    );
}

/// Runs a backup change set right after the key is stored, i.e. in the window
/// between the two writes of `add`.
struct ChangeSetAfterSet<'a> {
    inner: &'a (dyn CredentialStore + Sync),
    db: &'a SqliteProfileStore,
}

impl CredentialStore for ChangeSetAfterSet<'_> {
    fn get(&self, r: &ssh_manager_core::profiles::CredentialRef) -> CredentialResult<SecretString> {
        self.inner.get(r)
    }
    fn set(
        &self,
        r: &ssh_manager_core::profiles::CredentialRef,
        value: SecretString,
    ) -> CredentialResult<()> {
        self.inner.set(r, value)?;
        let host_keys = tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async {
                let host_keys = crate::host_key_store::DatabaseHostKeyStore::load(
                    self.db.security_store(tokio::runtime::Handle::current()),
                )
                .await
                .unwrap();
                crate::backup::apply_changes(
                    &self.db.backup_store(),
                    &host_keys,
                    &crate::backup::ChangeSet::default(),
                )
                .await
                .unwrap();
                host_keys
            })
        });
        drop(host_keys);
        Ok(())
    }
    fn delete(&self, r: &ssh_manager_core::profiles::CredentialRef) -> CredentialResult<()> {
        self.inner.delete(r)
    }
}

/// Issue #2272: a change set between the key write and the row write must not
/// drop the new key as unowned; the row is written first.
#[tokio::test(flavor = "multi_thread")]
async fn test_add_writes_the_row_first_so_a_change_set_between_the_writes_keeps_the_key() {
    let (_d, db) = db().await;
    let store = db.ai_provider_store();
    let creds = db.credential_store(tokio::runtime::Handle::current());
    let wrapped = ChangeSetAfterSet {
        inner: &creds,
        db: &db,
    };
    let id = add_acme_with_key(&store, &wrapped).await;
    assert!(creds.get(&credential_ref_for(id)).is_ok());
}

/// A credential store whose `set` always fails.
struct FailingSet;

impl CredentialStore for FailingSet {
    fn get(&self, r: &ssh_manager_core::profiles::CredentialRef) -> CredentialResult<SecretString> {
        Err(ssh_manager_core::profiles::CredentialError::NotFound(
            r.clone(),
        ))
    }
    fn set(
        &self,
        _r: &ssh_manager_core::profiles::CredentialRef,
        _value: SecretString,
    ) -> CredentialResult<()> {
        Err(ssh_manager_core::profiles::CredentialError::Backend(
            "store refused".into(),
        ))
    }
    fn delete(&self, _r: &ssh_manager_core::profiles::CredentialRef) -> CredentialResult<()> {
        Ok(())
    }
}

/// Spec 0007: when the key cannot be stored, `add` fails and leaves no
/// provider row behind (the row is written first and removed again).
#[tokio::test(flavor = "multi_thread")]
async fn test_add_removes_the_row_when_storing_the_key_fails() {
    let (_d, db) = db().await;
    let store = db.ai_provider_store();
    let acme = Acme::arc(true);
    let result = add(
        &store,
        &FailingSet,
        &registry(&acme),
        input("acme", serde_json::json!({"region": "eu"}), "key-1"),
    )
    .await;
    assert!(result.is_err());
    let rows = list(&store, &registry(&acme)).await.unwrap();
    assert!(rows.is_empty(), "no provider row is left behind");
}
