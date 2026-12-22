//! Issue #1541: the redactor swap and the "redaction incomplete" flag are one
//! step with respect to other rebuilds.

use super::*;
use crate::orchestration::test_support::test_session;
use crate::orchestration::test_support::MockSshTransport;
use std::sync::atomic::Ordering;

fn flag(session: &crate::session::Session) -> bool {
    session.safety.redaction_incomplete.load(Ordering::SeqCst)
}

fn apply(session: &crate::session::Session, incomplete: bool, between: impl FnOnce()) {
    let secrets: Vec<SecretString> = vec![];
    let (redactor, _) = redactor_with_secrets_checked(None, &secrets);
    apply_rebuilt_redactor(
        session,
        crate::session::next_rebuild_generation(),
        redactor,
        &secrets,
        !incomplete,
        incomplete,
        between,
    );
}

/// Another rebuild cannot run between a swap and its flag store: the lock is
/// held there, so the interleaving A swap, B swap + store, A store is
/// impossible. Without the lock `try_lock` would succeed.
#[test]
fn test_apply_lock_is_held_between_swap_and_store() {
    let session = test_session(vec![], MockSshTransport::default());
    apply(&session, true, || {
        assert!(REDACTOR_APPLY_LOCK.try_lock().is_err());
    });
    assert!(flag(&session));
}

#[test]
fn test_complete_after_incomplete_lowers_and_incomplete_after_complete_raises() {
    let session = test_session(vec![], MockSshTransport::default());
    apply(&session, true, || {});
    assert!(flag(&session));
    apply(&session, false, || {});
    assert!(!flag(&session));
    apply(&session, true, || {});
    assert!(flag(&session));
}

fn reconnect_redactor() -> Box<dyn OutputRedactor> {
    redactor_with_secrets_checked(None, &[]).0
}

/// Issue #1543: the reconnect swap holds the lock between swap and flag.
#[test]
fn test_reconnect_apply_lock_is_held_between_swap_and_store() {
    let session = test_session(vec![], MockSshTransport::default());
    crate::session::apply_reconnect_redactor(&session, reconnect_redactor(), true, || {
        assert!(REDACTOR_APPLY_LOCK.try_lock().is_err());
    });
    assert!(flag(&session));
}

/// Issue #1543: incomplete reconnect lookup, complete rebuild in between,
/// reconnect swap last: the flag ends raised.
#[test]
fn test_incomplete_reconnect_swap_after_complete_rebuild_leaves_flag_raised() {
    let session = test_session(vec![], MockSshTransport::default());
    // The reconnect lookup (incomplete) happened first; a complete rebuild
    // then lowers the flag; the reconnect swap comes last.
    apply(&session, false, || {});
    assert!(!flag(&session));
    crate::session::apply_reconnect_redactor(&session, reconnect_redactor(), true, || {});
    assert!(flag(&session));
}

/// A complete reconnect never lowers the flag a rebuild left raised.
#[test]
fn test_complete_reconnect_keeps_flag_as_rebuild_left_it() {
    let session = test_session(vec![], MockSshTransport::default());
    apply(&session, true, || {});
    crate::session::apply_reconnect_redactor(&session, reconnect_redactor(), false, || {});
    assert!(flag(&session));
    apply(&session, false, || {});
    crate::session::apply_reconnect_redactor(&session, reconnect_redactor(), false, || {});
    assert!(!flag(&session));
}

fn secret(s: &str) -> SecretString {
    SecretString::from(s.to_string())
}

/// Issue #2334: two overlapping rebuilds of one server; the one that read the
/// older secret set is applied last and must not replace the newer set.
#[test]
fn test_older_rebuild_applied_last_does_not_replace_the_newer_secret_set() {
    // Own server id: the applied generation is tracked per server.
    let mut session = test_session(vec![], MockSshTransport::default());
    session.set_server_id_for_tests(ServerId::new());
    let older = crate::session::next_rebuild_generation();
    let newer = crate::session::next_rebuild_generation();
    let old_set = [secret("old-secret-1111")];
    let new_set = [secret("old-secret-1111"), secret("new-secret-2222")];
    let apply_gen = |generation: u64, set: &[SecretString]| {
        let (redactor, _) = redactor_with_secrets_checked(None, set);
        apply_rebuilt_redactor(&session, generation, redactor, set, true, false, || {})
    };
    assert!(apply_gen(newer, &new_set));
    assert!(!apply_gen(older, &old_set));
    let out = session
        .redactor
        .redact_text("a new-secret-2222 b old-secret-1111");
    assert!(!out.contains("new-secret-2222"), "{out}");
    assert!(!out.contains("old-secret-1111"), "{out}");
}

/// Issue #2334: a secret learned after the connect's read is masked once the
/// registered session re-reads the extension's secrets.
#[tokio::test]
async fn test_secret_added_before_registration_is_masked_after_the_re_read() {
    struct Late(std::sync::Mutex<Vec<SecretString>>);
    impl SessionExtension for Late {
        fn known_secrets(&self, _: &ServerScope) -> Vec<SecretString> {
            self.0.lock().unwrap().clone()
        }
    }
    let srv = ssh_manager_core::testing::ServerBuilder::new()
        .name("web")
        .build();
    let store = crate::test_support::InMemoryProfileStore::new().with_server(srv.clone());
    let mut session = test_session(vec![], MockSshTransport::default());
    session.set_server_id_for_tests(srv.id);
    // Known to the extension, not yet in the session's redactor (as if added
    // after the connect's read).
    let ext = Late(std::sync::Mutex::new(Vec::new()));
    ext.0.lock().unwrap().push(secret("late-secret-3333"));
    assert!(session
        .redactor
        .redact_text("x late-secret-3333")
        .contains("late-secret-3333"));
    extend_registered_session_redactor(&session, &store, Some(&ext)).await;
    assert!(!session
        .redactor
        .redact_text("x late-secret-3333")
        .contains("late-secret-3333"));
}
