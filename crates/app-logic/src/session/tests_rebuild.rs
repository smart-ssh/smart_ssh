//! Issue #2334: the order of redactor rebuilds through the real rebuild path.

use std::sync::Arc;

use ssh_manager_core::ai::OutputRedactor;
use ssh_manager_core::shared::ServerId;
use uuid::Uuid;

use super::tests::dummy_session;
use super::{SessionManager, REDACTOR_APPLY_LOCK};

/// Issue #2334: a rebuild takes its generation before it reads the secrets. A
/// newer rebuild that is applied while this one is still reading makes this
/// one stale, so it is dropped even though it finishes last.
#[tokio::test]
async fn test_rebuild_overtaken_while_reading_is_not_applied() {
    use crate::session_extension::{rebuild_redactors_for_sessions, ServerScope, SessionExtension};
    use crate::test_support::{InMemoryCredentialStore, InMemoryProfileStore};
    use secrecy::SecretString;

    struct OvertakenWhileReading(ServerId, Arc<SessionManager>);
    impl SessionExtension for OvertakenWhileReading {
        fn known_secrets(&self, _scope: &ServerScope) -> Vec<SecretString> {
            // A newer rebuild of the same server finishes during our read.
            let newer = self.1.begin_rebuild();
            let guard = ssh_manager_core::sync::lock_tolerating_poison(&REDACTOR_APPLY_LOCK);
            assert!(newer.claim(&guard, self.0));
            vec![SecretString::from("stale-secret-88".to_string())]
        }
    }

    let manager = Arc::new(SessionManager::new());
    let server_id = ServerId::new();
    let id = Uuid::new_v4();
    let session = Arc::new(dummy_session(server_id));
    // A complete rebuild would replace the literal set and unmask this one;
    // a dropped rebuild keeps it.
    session
        .redactor
        .add_secret_values(&[SecretString::from("kept-literal-77".to_string())]);
    manager.insert(id, session);
    let ext = OvertakenWhileReading(server_id, Arc::clone(&manager));
    rebuild_redactors_for_sessions(
        &manager,
        &InMemoryProfileStore::new(),
        Arc::new(InMemoryCredentialStore::new()),
        Some(&ext),
        server_id,
    )
    .await;
    // Dropped: nothing is swapped (the literal set was not replaced), and the
    // stale rebuild's secrets still extend it.
    let out = manager
        .get(id)
        .unwrap()
        .redactor
        .redact_text("a stale-secret-88 b kept-literal-77");
    assert!(!out.contains("stale-secret-88"), "{out}");
    assert!(!out.contains("kept-literal-77"), "{out}");
}
