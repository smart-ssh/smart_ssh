//! Issue #1618: duplicate a server together with its stored secrets and its
//! server-scoped filter rules.
//!
//! Secret values never leave this function's stack: they are read from the
//! `CredentialStore` as `SecretString` and written straight back under the
//! copy's refs. Nothing here logs, formats or returns a value.
//!
//! **All or nothing.** The copy has a fresh `ServerId`, so nothing legitimate
//! can live under its slots; on any failure all of them are removed again
//! (the `create_server` pattern) and the server row is deleted if it was
//! already inserted. The source is only ever read.

use async_trait::async_trait;
use chrono::Utc;
use uuid::Uuid;

use persistence_sqlite::{PolicyStoreError, SqlitePolicyStore, StoredRule};
use ssh_manager_core::filter::{RuleId, Scope};
use ssh_manager_core::profiles::{
    AuthMethod, CredentialError, CredentialRef, CredentialStore, ProfileError, ProfileStore, Server,
};
use ssh_manager_core::shared::ServerId;

use crate::credential_slots::credential_ref;
use crate::dto::ServerDto;
use crate::error::{secret_store_error, CommandError, CommandResult, StoreResultExt};
use crate::server_credentials::{delete_all_possible_server_secrets, SERVER_SECRET_SLOTS};

/// The part of the rule store the duplication needs. A trait so the rollback
/// can be tested against a failing store; `SqlitePolicyStore` is the real one.
#[async_trait]
pub trait ServerRuleStore: Send + Sync {
    /// Every rule scoped to exactly this server.
    async fn rules_of_server(&self, id: ServerId) -> Result<Vec<StoredRule>, PolicyStoreError>;
    /// Writes all rules in one transaction: all or none.
    async fn create_rules(&self, rules: &[StoredRule]) -> Result<(), PolicyStoreError>;
}

#[async_trait]
impl ServerRuleStore for SqlitePolicyStore {
    async fn rules_of_server(&self, id: ServerId) -> Result<Vec<StoredRule>, PolicyStoreError> {
        Ok(self
            .list_all()
            .await?
            .into_iter()
            .filter(|r| r.scope == Scope::Server(id))
            .collect())
    }

    async fn create_rules(&self, rules: &[StoredRule]) -> Result<(), PolicyStoreError> {
        self.create_many(rules).await
    }
}

/// Maps a ref of the source's auth method to the same slot of the copy.
/// A ref that is not one of the source's own slots cannot be copied safely.
fn remap_ref(source: ServerId, new: ServerId, r: &CredentialRef) -> CommandResult<CredentialRef> {
    SERVER_SECRET_SLOTS
        .iter()
        .find(|slot| credential_ref(source, slot) == *r)
        .map(|slot| credential_ref(new, slot))
        .ok_or_else(|| {
            CommandError::with_code(
                "The server's credential reference is not in the standard layout and cannot be duplicated",
                "SERVER_DUPLICATE_UNSUPPORTED_CREDENTIAL",
            )
        })
}

fn remap_auth(source: ServerId, new: ServerId, auth: &AuthMethod) -> CommandResult<AuthMethod> {
    let map = |r: &CredentialRef| remap_ref(source, new, r);
    Ok(match auth {
        AuthMethod::Password { credential_ref } => AuthMethod::Password {
            credential_ref: map(credential_ref)?,
        },
        AuthMethod::PrivateKey {
            credential_ref,
            passphrase_ref,
        } => AuthMethod::PrivateKey {
            credential_ref: map(credential_ref)?,
            passphrase_ref: passphrase_ref.as_ref().map(map).transpose()?,
        },
        AuthMethod::Certificate { cert_ref, key_ref } => AuthMethod::Certificate {
            cert_ref: map(cert_ref)?,
            key_ref: map(key_ref)?,
        },
        AuthMethod::IdentityFile {
            path,
            passphrase_ref,
        } => AuthMethod::IdentityFile {
            path: path.clone(),
            passphrase_ref: passphrase_ref.as_ref().map(map).transpose()?,
        },
        AuthMethod::Agent => AuthMethod::Agent,
        AuthMethod::NoPassword => AuthMethod::NoPassword,
    })
}

/// Copies every stored slot of `source` to `new`. A missing slot is skipped;
/// a store failure aborts.
fn copy_secrets(
    credential_store: &(dyn CredentialStore + Send + Sync),
    source: ServerId,
    new: ServerId,
) -> CommandResult<()> {
    for slot in SERVER_SECRET_SLOTS {
        match credential_store.get(&credential_ref(source, slot)) {
            Ok(value) => credential_store
                .set(&credential_ref(new, slot), value)
                .map_err(secret_store_error)?,
            Err(CredentialError::NotFound(_)) => {}
            Err(err) => return Err(secret_store_error(err)),
        }
    }
    Ok(())
}

async fn write_copy(
    store: &dyn ProfileStore,
    credential_store: &(dyn CredentialStore + Send + Sync),
    rule_store: &dyn ServerRuleStore,
    source: &Server,
    rules: Vec<StoredRule>,
    copy: &Server,
) -> CommandResult<()> {
    copy_secrets(credential_store, source.id, copy.id)?;
    store.create_server(copy).await.store_err()?;
    if !rules.is_empty() {
        rule_store
            .create_rules(&rules)
            .await
            .map_err(|e| CommandError::with_code(e.to_string(), crate::error::STORE_FAILED))?;
    }
    Ok(())
}

/// `duplicate_server`: a copy of `source_id` named `name` with new id, the
/// same secrets (under the copy's refs) and the same server-scoped rules.
pub async fn duplicate_server(
    store: &dyn ProfileStore,
    credential_store: &(dyn CredentialStore + Send + Sync),
    rule_store: &dyn ServerRuleStore,
    source_id: ServerId,
    name: String,
) -> CommandResult<ServerDto> {
    if crate::dto::is_local(source_id) {
        return Err(CommandError::with_code(
            "The local pseudo-server cannot be duplicated",
            "SERVER_LOCAL_NOT_DUPLICABLE",
        ));
    }
    let name = name.trim().to_string();
    if name.is_empty() {
        return Err(CommandError::with_code(
            "The name of the copy must not be empty",
            "SERVER_NAME_EMPTY",
        ));
    }
    let listing = store.list_server_entries().await.store_err()?;
    if listing.unusable.iter().any(|u| u.id == source_id) {
        return Err(CommandError::with_code(
            "A server whose login method cannot be read cannot be duplicated",
            "SERVER_UNUSABLE_NOT_DUPLICABLE",
        ));
    }
    let source = listing
        .servers
        .into_iter()
        .find(|s| s.id == source_id)
        .ok_or(ProfileError::ServerNotFound(source_id))
        .store_err()?;

    let new_id = ServerId::new();
    let now = Utc::now();
    let auth = remap_auth(source.id, new_id, &source.auth)?;
    let copy = Server {
        id: new_id,
        name,
        auth,
        created_at: now,
        updated_at: now,
        ..source.clone()
    };
    let rules: Vec<StoredRule> = rule_store
        .rules_of_server(source.id)
        .await
        .map_err(|e| CommandError::with_code(e.to_string(), crate::error::STORE_FAILED))?
        .into_iter()
        .map(|r| StoredRule {
            id: RuleId(Uuid::new_v4().to_string()),
            scope: Scope::Server(new_id),
            created_at: now,
            updated_at: now,
            ..r
        })
        .collect();

    match write_copy(store, credential_store, rule_store, &source, rules, &copy).await {
        Ok(()) => Ok(ServerDto::from_server(&copy, credential_store)),
        Err(err) => {
            // Rules are written last and atomically, so a failure leaves none.
            // The row may exist (rule write failed) or not; both are fine here.
            if let Err(delete_err) = store.delete_server(&new_id).await {
                // A missing row is expected when the insert itself failed.
                if !matches!(delete_err, ProfileError::ServerNotFound(_)) {
                    tracing::warn!(
                        server_id = %new_id.0,
                        error = %delete_err,
                        "rollback of a failed server duplication could not delete the new row"
                    );
                }
            }
            delete_all_possible_server_secrets(credential_store, new_id);
            Err(err)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use secrecy::ExposeSecret;
    use ssh_manager_core::filter::{Pattern, RuleAction};
    use ssh_manager_core::profiles::{GroupId, PostIngestPolicy};
    use ssh_manager_core::testing::ServerBuilder;

    use super::*;
    use crate::test_support::{InMemoryCredentialStore, InMemoryProfileStore};

    #[derive(Default)]
    struct MemRules {
        rules: Mutex<Vec<StoredRule>>,
        fail_create: bool,
    }

    #[async_trait]
    impl ServerRuleStore for MemRules {
        async fn rules_of_server(&self, id: ServerId) -> Result<Vec<StoredRule>, PolicyStoreError> {
            Ok(self
                .rules
                .lock()
                .unwrap()
                .iter()
                .filter(|r| r.scope == Scope::Server(id))
                .cloned()
                .collect())
        }
        async fn create_rules(&self, rules: &[StoredRule]) -> Result<(), PolicyStoreError> {
            if self.fail_create {
                return Err(PolicyStoreError::Backend("simulated".into()));
            }
            self.rules.lock().unwrap().extend_from_slice(rules);
            Ok(())
        }
    }

    fn rule(id: &str, scope: Scope, priority: i32) -> StoredRule {
        StoredRule {
            id: RuleId(id.into()),
            pattern: Pattern::Glob(format!("ls {id}*")),
            action: RuleAction::Allow,
            scope,
            priority,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    fn secret(store: &InMemoryCredentialStore, r: &CredentialRef) -> Option<String> {
        store.get(r).ok().map(|s| s.expose_secret().to_string())
    }

    fn rich_source() -> Server {
        let id = ServerId::new();
        let mut s = ServerBuilder::new()
            .id(id)
            .name("src")
            .host("h.example")
            .port(2222)
            .username("alice")
            .group_id(Some(GroupId::new()))
            .tags(vec!["prod".into()])
            .notes("some notes")
            .auth(AuthMethod::Password {
                credential_ref: credential_ref(id, "password"),
            })
            .sftp_server_path(Some("/usr/lib/sftp-server"))
            .start_directory(Some("~/work"))
            .build();
        s.jump_host = Some(ServerId::new());
        s.post_ingest_policy = PostIngestPolicy::Strict;
        s.ai_injection_check_enabled = !s.ai_injection_check_enabled;
        s.elevation_allowed = !s.elevation_allowed;
        s.file_transfer_only = !s.file_transfer_only;
        s
    }

    async fn dup(
        store: &InMemoryProfileStore,
        creds: &InMemoryCredentialStore,
        rules: &MemRules,
        src: ServerId,
    ) -> CommandResult<ServerDto> {
        duplicate_server(store, creds, rules, src, "  copy  ".into()).await
    }

    #[tokio::test]
    async fn test_duplicate_copies_every_record_field() {
        let src = rich_source();
        let store = InMemoryProfileStore::new().with_server(src.clone());
        let dto = dup(
            &store,
            &InMemoryCredentialStore::new(),
            &MemRules::default(),
            src.id,
        )
        .await
        .unwrap();
        let new_id: ServerId = ServerId(dto.id.parse().unwrap());
        let copy = store.get_server(&new_id).await.unwrap();
        assert_ne!(copy.id, src.id);
        assert_eq!(copy.name, "copy");
        assert!(!dto.is_copy);
        let auth = copy.auth.clone();
        // Everything but id, name, auth refs and timestamps equals the source.
        let expected = Server {
            id: copy.id,
            name: "copy".into(),
            auth: auth.clone(),
            created_at: copy.created_at,
            updated_at: copy.updated_at,
            ..src.clone()
        };
        assert_eq!(copy, expected);
        assert_eq!(
            auth,
            AuthMethod::Password {
                credential_ref: credential_ref(new_id, "password")
            }
        );
        assert!(copy.created_at >= src.created_at);
    }

    #[tokio::test]
    async fn test_duplicate_copies_secrets_per_auth_kind_and_isolates_them() {
        let id = ServerId::new();
        let kinds = [
            (
                AuthMethod::Password {
                    credential_ref: credential_ref(id, "password"),
                },
                vec!["password", "sudo_password"],
            ),
            (
                AuthMethod::PrivateKey {
                    credential_ref: credential_ref(id, "private_key"),
                    passphrase_ref: Some(credential_ref(id, "passphrase")),
                },
                vec!["private_key", "passphrase"],
            ),
            (
                AuthMethod::Certificate {
                    cert_ref: credential_ref(id, "certificate"),
                    key_ref: credential_ref(id, "certificate_key"),
                },
                vec!["certificate", "certificate_key"],
            ),
            (
                AuthMethod::IdentityFile {
                    path: "~/.ssh/id".into(),
                    passphrase_ref: Some(credential_ref(id, "passphrase")),
                },
                vec!["passphrase"],
            ),
        ];
        for (auth, slots) in kinds {
            let src = ServerBuilder::new().id(id).auth(auth.clone()).build();
            let store = InMemoryProfileStore::new().with_server(src.clone());
            let mut creds = InMemoryCredentialStore::new();
            for slot in &slots {
                creds = creds.with_secret(&credential_ref(id, slot), &format!("v-{slot}"));
            }
            let dto = dup(&store, &creds, &MemRules::default(), id).await.unwrap();
            let new_id = ServerId(dto.id.parse().unwrap());
            for slot in &slots {
                let new_ref = credential_ref(new_id, slot);
                assert!(new_ref.as_str().contains(&new_id.0.to_string()));
                assert_eq!(secret(&creds, &new_ref), Some(format!("v-{slot}")));
            }
            let copy = store.get_server(&new_id).await.unwrap();
            let n = |slot: &str| credential_ref(new_id, slot);
            let expected_auth = match &auth {
                AuthMethod::Password { .. } => AuthMethod::Password {
                    credential_ref: n("password"),
                },
                AuthMethod::PrivateKey { .. } => AuthMethod::PrivateKey {
                    credential_ref: n("private_key"),
                    passphrase_ref: Some(n("passphrase")),
                },
                AuthMethod::Certificate { .. } => AuthMethod::Certificate {
                    cert_ref: n("certificate"),
                    key_ref: n("certificate_key"),
                },
                AuthMethod::IdentityFile { path, .. } => AuthMethod::IdentityFile {
                    path: path.clone(),
                    passphrase_ref: Some(n("passphrase")),
                },
                other => other.clone(),
            };
            assert_eq!(copy.auth, expected_auth);
            // Deleting the copy's credentials leaves the source's intact.
            for r in &crate::server_credentials::all_server_secret_refs(new_id) {
                creds.delete(r).unwrap();
            }
            for slot in &slots {
                assert_eq!(secret(&creds, &n(slot)), None);
                assert_eq!(
                    secret(&creds, &credential_ref(id, slot)),
                    Some(format!("v-{slot}"))
                );
                creds.set(&n(slot), format!("v-{slot}").into()).unwrap();
            }
            // Changing the copy leaves the source alone, and vice versa.
            creds
                .set(
                    &credential_ref(new_id, slots[0]),
                    "changed".to_string().into(),
                )
                .unwrap();
            assert_eq!(
                secret(&creds, &credential_ref(id, slots[0])),
                Some(format!("v-{}", slots[0]))
            );
            let src_refs = crate::server_credentials::all_server_secret_refs(id);
            for r in &src_refs {
                creds.delete(r).unwrap();
            }
            assert_eq!(
                secret(&creds, &credential_ref(new_id, slots[0])),
                Some("changed".to_string())
            );
            // The copy's refs still resolve after the source's secrets are gone.
            for slot in &slots[1..] {
                assert_eq!(secret(&creds, &n(slot)), Some(format!("v-{slot}")));
            }
        }
    }

    #[tokio::test]
    async fn test_duplicate_copies_server_rules_only() {
        let src = rich_source();
        let other = ServerId::new();
        let store = InMemoryProfileStore::new().with_server(src.clone());
        let rules = MemRules::default();
        *rules.rules.lock().unwrap() = vec![
            rule("a", Scope::Server(src.id), 5),
            rule("b", Scope::Server(src.id), 7),
            rule("g", Scope::Global, 1),
            rule("t", Scope::Tag("prod".into()), 2),
            rule("o", Scope::Server(other), 3),
        ];
        let dto = dup(&store, &InMemoryCredentialStore::new(), &rules, src.id)
            .await
            .unwrap();
        let new_id = ServerId(dto.id.parse().unwrap());
        let all = rules.rules.lock().unwrap().clone();
        assert_eq!(all.len(), 7);
        let copied = rules.rules_of_server(new_id).await.unwrap();
        assert_eq!(copied.len(), 2);
        for c in &copied {
            assert!(!["a", "b"].contains(&c.id.0.as_str()));
        }
        let mut prios: Vec<_> = copied.iter().map(|r| r.priority).collect();
        prios.sort();
        assert_eq!(prios, vec![5, 7]);
        assert_eq!(copied[0].action, RuleAction::Allow);
        assert_eq!(rules.rules_of_server(src.id).await.unwrap().len(), 2);
        assert_eq!(rules.rules_of_server(other).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn test_duplicate_secret_write_failure_leaves_nothing() {
        let id = ServerId::new();
        let src = ServerBuilder::new()
            .id(id)
            .auth(AuthMethod::Password {
                credential_ref: credential_ref(id, "password"),
            })
            .build();
        let store = InMemoryProfileStore::new().with_server(src);
        let creds = InMemoryCredentialStore::new()
            .with_secret(&credential_ref(id, "password"), "pw")
            .with_secret(&credential_ref(id, "sudo_password"), "sudo")
            .with_failing_set_for_slot("sudo_password");
        let rules = MemRules::default();
        assert!(dup(&store, &creds, &rules, id).await.is_err());
        assert_eq!(store.servers.lock().unwrap().len(), 1);
        assert_eq!(creds.secrets.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn test_duplicate_rule_write_failure_leaves_nothing() {
        let src = rich_source();
        let store = InMemoryProfileStore::new().with_server(src.clone());
        let creds =
            InMemoryCredentialStore::new().with_secret(&credential_ref(src.id, "password"), "pw");
        let rules = MemRules {
            fail_create: true,
            rules: Mutex::new(vec![rule("a", Scope::Server(src.id), 1)]),
        };
        let err = dup(&store, &creds, &rules, src.id).await.unwrap_err();
        assert!(!format!("{err:?}").contains("\"pw\""));
        assert_eq!(store.servers.lock().unwrap().len(), 1);
        assert_eq!(creds.secrets.lock().unwrap().len(), 1);
        assert_eq!(rules.rules.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn test_duplicate_server_insert_failure_leaves_nothing() {
        let src = rich_source();
        let store = InMemoryProfileStore::new()
            .with_server(src.clone())
            .with_failing_create_server();
        let creds =
            InMemoryCredentialStore::new().with_secret(&credential_ref(src.id, "password"), "pw");
        assert!(dup(&store, &creds, &MemRules::default(), src.id)
            .await
            .is_err());
        assert_eq!(creds.secrets.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn test_duplicate_rejects_unknown_local_unusable_and_empty_name() {
        let creds = InMemoryCredentialStore::new();
        let rules = MemRules::default();
        let src = rich_source();
        let unusable_id = ServerId::new();
        let store = InMemoryProfileStore::new()
            .with_server(src.clone())
            .with_unusable_server(ssh_manager_core::profiles::UnusableServer {
                id: unusable_id,
                name: "u".into(),
                host: "h".into(),
                port: 22,
                username: "u".into(),
                group_id: None,
                reason: ssh_manager_core::profiles::UnusableReason::UnreadableAuthMethod,
            });
        let local = crate::dto::LOCAL_SERVER_ID;
        for id in [ServerId::new(), local, unusable_id] {
            assert!(dup(&store, &creds, &rules, id).await.is_err());
        }
        assert!(
            duplicate_server(&store, &creds, &rules, src.id, "  ".into())
                .await
                .is_err()
        );
        assert_eq!(store.servers.lock().unwrap().len(), 1);
        assert!(creds.secrets.lock().unwrap().is_empty());
        assert!(rules.rules.lock().unwrap().is_empty());
    }
}
