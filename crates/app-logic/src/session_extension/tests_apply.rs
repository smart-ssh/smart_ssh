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
    let manager = crate::session::SessionManager::new();
    let secrets: Vec<SecretString> = vec![];
    let (redactor, _) = redactor_with_secrets_checked(None, &secrets);
    assert!(apply_rebuilt_redactor(
        session,
        manager.begin_rebuild(),
        RebuiltRedactor {
            redactor,
            secrets: &secrets,
            sudo: None,
            lookup_complete: !incomplete,
            incomplete,
        },
        between,
    ));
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
    crate::session::apply_reconnect_redactor(&session, reconnect_redactor(), None, true, || {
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
    crate::session::apply_reconnect_redactor(&session, reconnect_redactor(), None, true, || {});
    assert!(flag(&session));
}

/// A complete reconnect never lowers the flag a rebuild left raised.
#[test]
fn test_complete_reconnect_keeps_flag_as_rebuild_left_it() {
    let session = test_session(vec![], MockSshTransport::default());
    apply(&session, true, || {});
    crate::session::apply_reconnect_redactor(&session, reconnect_redactor(), None, false, || {});
    assert!(flag(&session));
    apply(&session, false, || {});
    crate::session::apply_reconnect_redactor(&session, reconnect_redactor(), None, false, || {});
    assert!(!flag(&session));
}

fn secret(s: &str) -> SecretString {
    SecretString::from(s.to_string())
}

/// Issue #2334: two overlapping rebuilds of one server; the one that read the
/// older secret set is applied last and must not replace the newer set, but
/// its secrets still extend the literal set, and the flag stays as it was.
#[test]
fn test_older_rebuild_applied_last_does_not_replace_the_newer_secret_set() {
    let mut session = test_session(vec![], MockSshTransport::default());
    session.set_server_id_for_tests(ServerId::new());
    // The sudo password is masked by a pattern, not by the literal set: only a
    // redactor swap rebuilt from it masks it (a literal-only extend does not).
    session.set_sudo_password_for_tests(Some(secret("sudo-pw-5555")));
    assert!(session
        .redactor
        .redact_text("x sudo-pw-5555")
        .contains("sudo-pw-5555"));
    let manager = crate::session::SessionManager::new();
    let older = manager.begin_rebuild();
    let older2 = manager.begin_rebuild();
    let newer = manager.begin_rebuild();
    let old_set = [secret("old-secret-1111")];
    let new_set = [secret("new-secret-2222")];
    // The keychain value the installed pattern is built from differs from the
    // password stored on the session at connect; a later extend must keep
    // masking the installed one, and the stale rebuild's own read as well.
    let installed_sudo = secret("cur-sudo-7777");
    let stale_sudo = secret("stale-sudo-8888");
    let apply_ticket = |ticket, set: &[SecretString], sudo: &SecretString, incomplete: bool| {
        let (redactor, _) = redactor_with_secrets_checked(Some(sudo), set);
        apply_rebuilt_redactor(
            &session,
            ticket,
            RebuiltRedactor {
                redactor,
                secrets: set,
                sudo: Some(sudo),
                lookup_complete: !incomplete,
                incomplete,
            },
            || {},
        )
    };
    // The newer rebuild is incomplete (raises the flag); the older one is
    // complete and dropped: no swap, flag unchanged.
    assert!(apply_ticket(newer, &new_set, &installed_sudo, true));
    assert!(flag(&session));
    assert!(!apply_ticket(older, &old_set, &stale_sudo, false));
    assert!(flag(&session));
    let out = session
        .redactor
        .redact_text("a new-secret-2222 b old-secret-1111 c cur-sudo-7777 d stale-sudo-8888");
    // Neither is in the literal set of the installed rebuild: only the
    // pattern (rebuilt from the installed pattern's sudo password) or the stale read's literal
    // masks them.
    assert_eq!(
        out, "a [REDACTED] b [REDACTED] c [REDACTED] d [REDACTED]",
        "{out}"
    );
    assert!(!out.contains("cur-sudo-7777"), "{out}");
    assert!(!out.contains("stale-sudo-8888"), "{out}");
    assert!(!out.contains("new-secret-2222"), "{out}");
    // Dropping the older rebuild must not mask less than applying it would
    // have: its secrets extend the literal set.
    assert!(!out.contains("old-secret-1111"), "{out}");
    assert_eq!(
        secrecy::ExposeSecret::expose_secret(&session.redactor.pattern_sudo().unwrap()),
        "cur-sudo-7777"
    );
    // A second stale rebuild extends again: the first one's values stay
    // masked and the installed pattern keeps its sudo password.
    let second_set = [secret("second-secret-9999")];
    let second_sudo = secret("second-sudo-1212");
    assert!(!apply_ticket(older2, &second_set, &second_sudo, false));
    let out = session.redactor.redact_text(
        "a new-secret-2222 b old-secret-1111 c cur-sudo-7777 d stale-sudo-8888 e second-secret-9999 f second-sudo-1212",
    );
    assert_eq!(
        out, "a [REDACTED] b [REDACTED] c [REDACTED] d [REDACTED] e [REDACTED] f [REDACTED]",
        "{out}"
    );
    for leaked in [
        "new-secret-2222",
        "old-secret-1111",
        "cur-sudo-7777",
        "stale-sudo-8888",
        "second-secret-9999",
        "second-sudo-1212",
    ] {
        assert!(!out.contains(leaked), "{leaked} leaked: {out}");
    }
    assert_eq!(
        secrecy::ExposeSecret::expose_secret(&session.redactor.pattern_sudo().unwrap()),
        "cur-sudo-7777"
    );
    // The kept literal set is the union, so a later extend still sees both.
    let kept: Vec<String> = session
        .redactor
        .literal_secret_values()
        .iter()
        .map(|v| secrecy::ExposeSecret::expose_secret(v).to_string())
        .collect();
    assert!(kept.contains(&"old-secret-1111".to_string()), "{kept:?}");
    assert!(kept.contains(&"new-secret-2222".to_string()), "{kept:?}");
}

/// Issue #2334: tickets of different managers do not influence each other.
#[test]
fn test_rebuild_ledger_belongs_to_the_manager() {
    let session = test_session(vec![], MockSshTransport::default());
    let a = crate::session::SessionManager::new();
    let b = crate::session::SessionManager::new();
    let _skipped = a.begin_rebuild();
    let newer_in_a = a.begin_rebuild();
    let in_b = b.begin_rebuild();
    let (r1, _) = redactor_with_secrets_checked(None, &[]);
    assert!(apply_rebuilt_redactor(
        &session,
        newer_in_a,
        RebuiltRedactor {
            redactor: r1,
            secrets: &[],
            sudo: None,
            lookup_complete: true,
            incomplete: false,
        },
        || {}
    ));
    let (r2, _) = redactor_with_secrets_checked(None, &[]);
    assert!(apply_rebuilt_redactor(
        &session,
        in_b,
        RebuiltRedactor {
            redactor: r2,
            secrets: &[],
            sudo: None,
            lookup_complete: true,
            incomplete: false,
        },
        || {}
    ));
}

struct Late(std::sync::Mutex<Vec<SecretString>>);
impl SessionExtension for Late {
    fn known_secrets(&self, _: &ServerScope) -> Vec<SecretString> {
        self.0.lock().unwrap().clone()
    }
}

/// Issue #2334: a secret learned after the connect's read is masked once the
/// registered session re-reads the extension's secrets; literals the session
/// already had (placeholder substitution) stay.
#[tokio::test]
async fn test_secret_added_before_registration_is_masked_after_the_re_read() {
    let srv = ssh_manager_core::testing::ServerBuilder::new()
        .name("web")
        .build();
    let store = crate::test_support::InMemoryProfileStore::new().with_server(srv.clone());
    let mut session = test_session(vec![], MockSshTransport::default());
    session.set_server_id_for_tests(srv.id);
    session
        .redactor
        .add_secret_values(&[secret("literal-4444")]);
    // The pattern of the connect was built from the session's sudo password.
    session.set_sudo_password_for_tests(Some(secret("sudo-pw-6666")));
    session.swap_redactor(
        redactor_with_secrets_checked(Some(&secret("sudo-pw-6666")), &[]).0,
        Some(secret("sudo-pw-6666")),
    );
    let ext = Late(std::sync::Mutex::new(vec![secret("late-secret-3333")]));
    assert!(session
        .redactor
        .redact_text("x late-secret-3333")
        .contains("late-secret-3333"));
    extend_registered_session_redactor(&session, &store, Some(&ext)).await;
    let out = session
        .redactor
        .redact_text("x late-secret-3333 literal-4444 sudo-pw-6666");
    assert_eq!(out, "x [REDACTED] [REDACTED] [REDACTED]", "{out}");
    assert!(!out.contains("sudo-pw-6666"), "{out}");
    assert!(!out.contains("late-secret-3333"), "{out}");
    assert!(!out.contains("literal-4444"), "{out}");
    assert!(!flag(&session));
}

/// Issue #2334: the registration extend keeps masking the sudo password the
/// installed pattern was built from, not the one stored at connect.
#[tokio::test]
async fn test_registration_extend_keeps_the_installed_sudo_pattern() {
    let srv = ssh_manager_core::testing::ServerBuilder::new()
        .name("web")
        .build();
    let store = crate::test_support::InMemoryProfileStore::new().with_server(srv.clone());
    let mut session = test_session(vec![], MockSshTransport::default());
    session.set_server_id_for_tests(srv.id);
    session.set_sudo_password_for_tests(Some(secret("sudo-at-connect-1")));
    let current = secret("sudo-current-2222");
    let manager = crate::session::SessionManager::new();
    let (redactor, _) = redactor_with_secrets_checked(Some(&current), &[]);
    assert!(apply_rebuilt_redactor(
        &session,
        manager.begin_rebuild(),
        RebuiltRedactor {
            redactor,
            secrets: &[],
            sudo: Some(&current),
            lookup_complete: true,
            incomplete: false,
        },
        || {}
    ));
    let ext = Late(std::sync::Mutex::new(vec![secret("late-secret-3333")]));
    extend_registered_session_redactor(&session, &store, Some(&ext)).await;
    let out = session
        .redactor
        .redact_text("sudo-current-2222 late-secret-3333");
    assert_eq!(out, "[REDACTED] [REDACTED]", "{out}");
    assert!(!out.contains("sudo-current-2222"), "{out}");
    assert!(!out.contains("late-secret-3333"), "{out}");
}

/// Issue #2334: an incomplete lookup (store failure) raises the flag, like a
/// rebuild does, and still masks the re-read secrets.
#[tokio::test]
async fn test_registration_extend_with_failing_store_raises_the_flag() {
    let store = crate::test_support::InMemoryProfileStore::new();
    store.fail_get_server.store(true, Ordering::SeqCst);
    let session = test_session(vec![], MockSshTransport::default());
    let ext = Late(std::sync::Mutex::new(vec![secret("late-secret-3333")]));
    extend_registered_session_redactor(&session, &store, Some(&ext)).await;
    assert!(flag(&session));
    assert!(!session
        .redactor
        .redact_text("late-secret-3333")
        .contains("late-secret-3333"));
}

/// Issue #2334: a reconnect whose sudo read failed keeps the pattern built
/// from the previous password; a later extend must keep masking it although
/// the session now stores no password.
#[tokio::test]
async fn test_extend_after_reconnect_with_failed_sudo_read_keeps_the_masked_password() {
    let srv = ssh_manager_core::testing::ServerBuilder::new()
        .name("web")
        .build();
    let store = crate::test_support::InMemoryProfileStore::new().with_server(srv.clone());
    let mut session = test_session(vec![], MockSshTransport::default());
    session.set_server_id_for_tests(srv.id);
    session.set_sudo_password_for_tests(Some(secret("sudo-before-3434")));
    // Failed read: nothing read, not complete; the pattern keeps the old one.
    let (redactor, pattern_sudo, _) = redactor_for_reconnect(
        &session,
        &(None, false),
        &ScopeLookup {
            scope: None,
            incomplete: false,
        },
        &[],
        false,
    );
    crate::session::apply_reconnect_redactor(&session, redactor, pattern_sudo, true, || {});
    session.set_sudo_password_for_tests(None);
    assert!(!session
        .redactor
        .redact_text("x sudo-before-3434")
        .contains("sudo-before-3434"));
    let ext = Late(std::sync::Mutex::new(vec![secret("late-secret-3333")]));
    extend_registered_session_redactor(&session, &store, Some(&ext)).await;
    let out = session
        .redactor
        .redact_text("sudo-before-3434 late-secret-3333");
    assert!(!out.contains("sudo-before-3434"), "{out}");
    assert!(!out.contains("late-secret-3333"), "{out}");
}

/// A credential store whose reads fail, like a locked keychain.
struct FailingCredentials;
impl ssh_manager_core::profiles::CredentialStore for FailingCredentials {
    fn get(
        &self,
        _: &ssh_manager_core::profiles::CredentialRef,
    ) -> ssh_manager_core::profiles::CredentialResult<SecretString> {
        Err(ssh_manager_core::profiles::CredentialError::Backend(
            "locked".into(),
        ))
    }
    fn set(
        &self,
        _: &ssh_manager_core::profiles::CredentialRef,
        _: SecretString,
    ) -> ssh_manager_core::profiles::CredentialResult<()> {
        Ok(())
    }
    fn delete(
        &self,
        _: &ssh_manager_core::profiles::CredentialRef,
    ) -> ssh_manager_core::profiles::CredentialResult<()> {
        Ok(())
    }
}

/// Session whose installed pattern was built from `installed` while the
/// session itself stores `own` (the password of the connect).
fn session_with_installed_sudo(
    server_id: ServerId,
    installed: &str,
    own: &str,
) -> crate::session::Session {
    let mut session = test_session(vec![], MockSshTransport::default());
    session.set_server_id_for_tests(server_id);
    session.set_sudo_password_for_tests(Some(secret(own)));
    session.swap_redactor(
        redactor_with_secrets_checked(Some(&secret(installed)), &[]).0,
        Some(secret(installed)),
    );
    session
}

/// Issue #2334: a rebuild whose sudo read failed keeps masking the password
/// the installed pattern was built from, not only the one stored at connect,
/// and keeps the session's own one masked too.
#[tokio::test]
async fn test_rebuild_with_failed_sudo_read_keeps_the_installed_pattern_password() {
    let srv = ssh_manager_core::testing::ServerBuilder::new()
        .name("web")
        .build();
    let store = crate::test_support::InMemoryProfileStore::new().with_server(srv.clone());
    let session = session_with_installed_sudo(srv.id, "sudo-installed-4141", "sudo-own-5252");
    let manager = crate::session::SessionManager::new();
    manager.insert(uuid::Uuid::new_v4(), std::sync::Arc::new(session));
    let id = manager.snapshot()[0].session_id;
    rebuild_redactors_for_sessions(
        &manager,
        &store,
        std::sync::Arc::new(FailingCredentials),
        None,
        srv.id,
    )
    .await;
    let session = manager.get(id).unwrap();
    let out = session
        .redactor
        .redact_text("a sudo-installed-4141 b sudo-own-5252");
    assert_eq!(out, "a [REDACTED] b [REDACTED]", "{out}");
    assert_eq!(
        secrecy::ExposeSecret::expose_secret(&session.redactor.pattern_sudo().unwrap()),
        "sudo-installed-4141"
    );
    assert!(flag(&session));
}

/// Issue #2334: the same for a reconnect whose sudo read failed.
#[test]
fn test_reconnect_with_failed_sudo_read_keeps_the_installed_pattern_password() {
    let session =
        session_with_installed_sudo(ServerId::new(), "sudo-installed-6363", "sudo-own-7474");
    let (redactor, pattern_sudo, incomplete) = redactor_for_reconnect(
        &session,
        &(None, false),
        &ScopeLookup {
            scope: None,
            incomplete: false,
        },
        &[],
        false,
    );
    assert!(incomplete);
    assert_eq!(
        secrecy::ExposeSecret::expose_secret(&pattern_sudo.clone().unwrap()),
        "sudo-installed-6363"
    );
    crate::session::apply_reconnect_redactor(&session, redactor, pattern_sudo, incomplete, || {});
    let out = session
        .redactor
        .redact_text("a sudo-installed-6363 b sudo-own-7474");
    assert_eq!(out, "a [REDACTED] b [REDACTED]", "{out}");
}
