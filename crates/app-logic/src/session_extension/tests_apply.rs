//! Issue #1541: the redactor swap and the "redaction incomplete" flag are one
//! step with respect to other rebuilds.

use super::*;
use crate::orchestration::test_support::test_session;
use crate::orchestration::test_support::MockSshTransport;
use crate::session::ReconnectRedaction;
use crate::test_support::FailingCredentials;
use std::sync::atomic::Ordering;

fn flag(session: &crate::session::Session) -> bool {
    session.safety.redaction_incomplete.load(Ordering::SeqCst)
}

/// Asserts that the **pattern** redactor knows every value: it redacts alone,
/// without the literal set.
fn assert_pattern_masks(session: &crate::session::Session, values: &[&str]) {
    for value in values {
        let (head, tail) = value.split_at(value.len() / 2);
        let out = session
            .redactor
            .pattern_redact_text(&format!("x {head}\x1b[0m{tail}"));
        assert!(!out.contains(tail), "{value} not in the pattern: {out:?}");
    }
}

fn read<'a>(
    secrets: &'a [SecretString],
    sudo: Option<&'a SecretString>,
    incomplete: bool,
) -> RebuildRead<'a> {
    RebuildRead {
        secrets,
        sudo,
        sudo_complete: true,
        scope_complete: !incomplete,
    }
}

fn apply(session: &crate::session::Session, incomplete: bool, between: impl FnOnce()) {
    let manager = crate::session::SessionManager::new();
    assert!(apply_rebuilt_redactor(
        session,
        manager.begin_rebuild(),
        read(&[], None, incomplete),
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

fn reconnect_read(incomplete: bool) -> ReconnectRedaction {
    let mut read = ReconnectRedaction::empty_for_tests();
    read.scope_incomplete = incomplete;
    read
}

/// A reconnect whose sudo read failed and that found no other secret.
fn failed_reconnect_read() -> ReconnectRedaction {
    let mut read = ReconnectRedaction::empty_for_tests();
    read.sudo_complete = false;
    read
}

/// Issue #1543: the reconnect swap holds the lock between swap and flag.
#[test]
fn test_reconnect_apply_lock_is_held_between_swap_and_store() {
    let session = test_session(vec![], MockSshTransport::default());
    crate::session::apply_reconnect_redactor(&session, reconnect_read(true), || {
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
    crate::session::apply_reconnect_redactor(&session, reconnect_read(true), || {});
    assert!(flag(&session));
}

/// A complete reconnect never lowers the flag a rebuild left raised.
#[test]
fn test_complete_reconnect_keeps_flag_as_rebuild_left_it() {
    let session = test_session(vec![], MockSshTransport::default());
    apply(&session, true, || {});
    crate::session::apply_reconnect_redactor(&session, reconnect_read(false), || {});
    assert!(flag(&session));
    apply(&session, false, || {});
    crate::session::apply_reconnect_redactor(&session, reconnect_read(false), || {});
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
        apply_rebuilt_redactor(&session, ticket, read(set, Some(sudo), incomplete), || {})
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
    assert_pattern_masks(
        &session,
        &[
            "new-secret-2222",
            "old-secret-1111",
            "cur-sudo-7777",
            "stale-sudo-8888",
        ],
    );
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
    assert_pattern_masks(
        &session,
        &[
            "new-secret-2222",
            "old-secret-1111",
            "cur-sudo-7777",
            "stale-sudo-8888",
            "second-secret-9999",
            "second-sudo-1212",
        ],
    );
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
    for ticket in [newer_in_a, in_b] {
        assert!(apply_rebuilt_redactor(
            &session,
            ticket,
            read(&[], None, false),
            || {}
        ));
    }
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
    assert_pattern_masks(
        &session,
        &["late-secret-3333", "literal-4444", "sudo-pw-6666"],
    );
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
    assert!(apply_rebuilt_redactor(
        &session,
        manager.begin_rebuild(),
        read(&[], Some(&current), false),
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
    assert_pattern_masks(&session, &["sudo-current-2222", "late-secret-3333"]);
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
    crate::session::apply_reconnect_redactor(&session, failed_reconnect_read(), || {});
    assert!(session.safety.sudo_password.is_none());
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
    assert_pattern_masks(&session, &["sudo-before-3434", "late-secret-3333"]);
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
    assert_pattern_masks(&session, &["sudo-installed-4141", "sudo-own-5252"]);
    assert!(flag(&session));
}

/// Issue #2334: the same for a reconnect whose sudo read failed.
#[test]
fn test_reconnect_with_failed_sudo_read_keeps_the_installed_pattern_password() {
    let session =
        session_with_installed_sudo(ServerId::new(), "sudo-installed-6363", "sudo-own-7474");
    crate::session::apply_reconnect_redactor(&session, failed_reconnect_read(), || {});
    assert!(flag(&session));
    assert_eq!(
        secrecy::ExposeSecret::expose_secret(&session.redactor.pattern_sudo().unwrap()),
        "sudo-installed-6363"
    );
    let out = session
        .redactor
        .redact_text("a sudo-installed-6363 b sudo-own-7474");
    assert_eq!(out, "a [REDACTED] b [REDACTED]", "{out}");
    assert_pattern_masks(&session, &["sudo-installed-6363", "sudo-own-7474"]);
}

async fn failed_rebuild(manager: &crate::session::SessionManager, server_id: ServerId) {
    let srv = ssh_manager_core::testing::ServerBuilder::new()
        .name("web")
        .build();
    let store = crate::test_support::InMemoryProfileStore::new().with_server(srv);
    rebuild_redactors_for_sessions(
        manager,
        &store,
        std::sync::Arc::new(FailingCredentials),
        None,
        server_id,
    )
    .await;
}

/// Issue #2334: two failed sudo reads in a row. The first one (a reconnect)
/// leaves the session without a stored password; the password it had must
/// stay in the pattern after the second one, not only in the literal set.
#[tokio::test]
async fn test_second_failed_sudo_read_keeps_the_own_password_in_the_pattern() {
    let server_id = ServerId::new();
    let session = session_with_installed_sudo(server_id, "sudo-installed-1515", "sudo-own-2626");
    let manager = crate::session::SessionManager::new();
    let id = uuid::Uuid::new_v4();
    manager.insert(id, std::sync::Arc::new(session));
    let session = manager.get(id).unwrap();

    crate::session::apply_reconnect_redactor(&session, failed_reconnect_read(), || {});
    assert!(session.safety.sudo_password.is_none());
    crate::session::apply_reconnect_redactor(&session, failed_reconnect_read(), || {});
    assert_pattern_masks(&session, &["sudo-installed-1515", "sudo-own-2626"]);
    failed_rebuild(&manager, server_id).await;
    assert_pattern_masks(&session, &["sudo-installed-1515", "sudo-own-2626"]);
}

/// Issue #2334: a complete rebuild lands between a failed sudo read and its
/// apply, for a rebuild and for a reconnect. The password that rebuild
/// installed must stay in the pattern.
#[test]
fn test_failed_read_fallback_uses_the_pattern_installed_at_apply_time() {
    for reconnect in [false, true] {
        let session =
            session_with_installed_sudo(ServerId::new(), "sudo-before-3737", "sudo-own-4848");
        let manager = crate::session::SessionManager::new();
        let complete = manager.begin_rebuild();
        let failed = manager.begin_rebuild();
        // The failed read happened here; the other rebuild lands before it is
        // applied.
        let newer = secret("sudo-newer-5959");
        assert!(apply_rebuilt_redactor(
            &session,
            complete,
            read(&[], Some(&newer), false),
            || {},
        ));
        if reconnect {
            crate::session::apply_reconnect_redactor(&session, failed_reconnect_read(), || {});
        } else {
            let mut failed_read = read(&[], None, false);
            failed_read.sudo_complete = false;
            assert!(apply_rebuilt_redactor(&session, failed, failed_read, || {}));
        }
        assert_pattern_masks(&session, &["sudo-newer-5959", "sudo-own-4848"]);
        assert_eq!(
            secrecy::ExposeSecret::expose_secret(&session.redactor.pattern_sudo().unwrap()),
            "sudo-newer-5959",
            "reconnect: {reconnect}"
        );
        assert!(flag(&session));
    }
}

/// Issue #2334: a dropped rebuild whose sudo read failed still keeps the
/// session's own stored password masked, beside the installed pattern's one.
#[tokio::test]
async fn test_stale_rebuild_with_failed_sudo_read_keeps_the_own_password() {
    let session =
        session_with_installed_sudo(ServerId::new(), "sudo-installed-8181", "sudo-own-9292");
    let manager = crate::session::SessionManager::new();
    let older = manager.begin_rebuild();
    let newer = manager.begin_rebuild();
    let installed = secret("sudo-installed-8181");
    assert!(apply_rebuilt_redactor(
        &session,
        newer,
        read(&[], Some(&installed), false),
        || {},
    ));
    let mut failed_read = read(&[], None, false);
    failed_read.sudo_complete = false;
    assert!(!apply_rebuilt_redactor(&session, older, failed_read, || {}));
    assert_pattern_masks(&session, &["sudo-installed-8181", "sudo-own-9292"]);
    assert!(!flag(&session));
}

/// `value` is masked as one whole, in text and in command output, although
/// another known value lies inside it.
fn assert_masked_whole(session: &crate::session::Session, value: &str) {
    let out = session.redactor.redact_text(&format!("a {value} b"));
    assert_eq!(out, "a [REDACTED] b", "{value}");
    let raw = session
        .redactor
        .redact(&ssh_manager_core::ssh::CommandOutput {
            stdout: value.as_bytes().to_vec(),
            stderr: value.as_bytes().to_vec(),
            exit_code: Some(0),
            truncated: false,
        });
    assert_eq!(raw.stdout, b"[REDACTED]", "{value}");
    assert_eq!(raw.stderr, b"[REDACTED]", "{value}");
}

/// Issue #2334: the session's own password lies inside the installed one and
/// joins the literals after a failed sudo read, by a rebuild, a reconnect or
/// a dropped rebuild.
#[test]
fn test_failed_read_literal_does_not_cut_the_installed_password_apart() {
    for path in ["rebuild", "reconnect", "stale rebuild"] {
        let session =
            session_with_installed_sudo(ServerId::new(), "hunter2 battery staple", "hunter2");
        let manager = crate::session::SessionManager::new();
        let older = manager.begin_rebuild();
        let newer = manager.begin_rebuild();
        let mut failed_read = read(&[], None, false);
        failed_read.sudo_complete = false;
        match path {
            "rebuild" => {
                assert!(apply_rebuilt_redactor(&session, newer, failed_read, || {}))
            }
            "reconnect" => {
                crate::session::apply_reconnect_redactor(&session, failed_reconnect_read(), || {})
            }
            _ => {
                let installed = secret("hunter2 battery staple");
                assert!(apply_rebuilt_redactor(
                    &session,
                    newer,
                    read(&[], Some(&installed), false),
                    || {},
                ));
                assert!(!apply_rebuilt_redactor(&session, older, failed_read, || {}));
            }
        }
        assert_masked_whole(&session, "hunter2 battery staple");
        assert_masked_whole(&session, "hunter2");
    }
}

/// Issue #2334: the same for the password a dropped rebuild read itself.
#[test]
fn test_stale_read_password_does_not_cut_the_installed_password_apart() {
    let session =
        session_with_installed_sudo(ServerId::new(), "hunter2 battery staple", "own-0000");
    let manager = crate::session::SessionManager::new();
    let older = manager.begin_rebuild();
    let newer = manager.begin_rebuild();
    let installed = secret("hunter2 battery staple");
    assert!(apply_rebuilt_redactor(
        &session,
        newer,
        read(&[], Some(&installed), false),
        || {},
    ));
    let stale = secret("hunter2");
    assert!(!apply_rebuilt_redactor(
        &session,
        older,
        read(&[], Some(&stale), false),
        || {},
    ));
    assert_masked_whole(&session, "hunter2 battery staple");
    assert_masked_whole(&session, "hunter2");
}

/// Issue #2334: a password that joined the literals earlier lies inside the
/// one a later reconnect reads.
#[test]
fn test_later_reconnect_password_is_not_cut_apart_by_an_older_literal() {
    let session = session_with_installed_sudo(ServerId::new(), "hunter2", "hunter2");
    crate::session::apply_reconnect_redactor(&session, failed_reconnect_read(), || {});
    let mut rotated = ReconnectRedaction::empty_for_tests();
    rotated.sudo_password = Some(secret("hunter2 battery staple"));
    crate::session::apply_reconnect_redactor(&session, rotated, || {});
    assert_masked_whole(&session, "hunter2 battery staple");
}

const INSTALLED: &str = "hunter2 battery staple";

/// Values that lie inside [`INSTALLED`] or straddle one of its ends.
const OVERLAPPING: [&str; 4] = ["hunter2", "battery", "pre-hunt", "staple-tail"];

/// What stays readable of a redacted text: everything but the placeholders.
fn readable(out: &str) -> String {
    assert!(out.contains("[REDACTED]"), "{out:?}");
    out.replace("[REDACTED]", "")
}

/// Every input holds the installed password next to or across other known
/// values; nothing of any of them may stay readable.
fn assert_overlaps_masked(session: &crate::session::Session, path: &str) {
    for input in [
        INSTALLED.to_string(),
        format!("pre-{INSTALLED}-tail"),
        format!("pre-{INSTALLED}"),
        format!("{INSTALLED}-tail"),
        // Split by an escape sequence, so a shorter value is the only one
        // that is still contiguous in the raw bytes.
        "hunter2 batt\x1b[0mery staple".to_string(),
        "hunt\x1b[0mer2 battery staple".to_string(),
        "pre-hunter2 battery sta\x1b[0mple".to_string(),
    ] {
        let line = format!("x {input} y");
        let text = session.redactor.redact_text(&line);
        assert_eq!(readable(&text), "x  y", "{path}: {input:?}");
        let output = session
            .redactor
            .redact(&ssh_manager_core::ssh::CommandOutput {
                stdout: line.clone().into_bytes(),
                stderr: line.into_bytes(),
                exit_code: Some(0),
                truncated: false,
            });
        for stream in [output.stdout, output.stderr] {
            let stream = String::from_utf8_lossy(&stream);
            assert_eq!(readable(&stream), "x  y", "{path}: {input:?}");
        }
    }
}

/// Issue #2334: known values that overlap the installed password are matched
/// on the same text as it, after every rebuild, reconnect and dropped rebuild.
#[tokio::test]
async fn test_overlapping_known_values_never_cut_the_installed_password_apart() {
    let others = OVERLAPPING.map(secret);
    let installed = secret(INSTALLED);
    let failed = |secrets| {
        let mut failed = read(secrets, None, false);
        failed.sudo_complete = false;
        failed
    };
    for path in [
        "complete rebuild",
        "incomplete rebuild",
        "failed-read rebuild",
        "complete reconnect",
        "failed-read reconnect",
        "dropped rebuild",
        "dropped failed-read rebuild",
        "registration extend",
    ] {
        let session = session_with_installed_sudo(ServerId::new(), INSTALLED, INSTALLED);
        session.redactor.add_secret_values(&others);
        let manager = crate::session::SessionManager::new();
        let older = manager.begin_rebuild();
        let newer = manager.begin_rebuild();
        let complete = || read(&others, Some(&installed), false);
        match path {
            "complete rebuild" => {
                assert!(apply_rebuilt_redactor(&session, newer, complete(), || {}))
            }
            "incomplete rebuild" => assert!(apply_rebuilt_redactor(
                &session,
                newer,
                read(&others, Some(&installed), true),
                || {}
            )),
            "failed-read rebuild" => assert!(apply_rebuilt_redactor(
                &session,
                newer,
                failed(&others),
                || {}
            )),
            "complete reconnect" => {
                let mut again = ReconnectRedaction::empty_for_tests();
                again.sudo_password = Some(installed.clone());
                crate::session::apply_reconnect_redactor(&session, again, || {});
            }
            "failed-read reconnect" => {
                crate::session::apply_reconnect_redactor(&session, failed_reconnect_read(), || {})
            }
            "dropped rebuild" | "dropped failed-read rebuild" => {
                assert!(apply_rebuilt_redactor(&session, newer, complete(), || {}));
                let stale = if path == "dropped rebuild" {
                    complete()
                } else {
                    failed(&others)
                };
                assert!(!apply_rebuilt_redactor(&session, older, stale, || {}));
            }
            _ => {
                let srv = ssh_manager_core::testing::ServerBuilder::new()
                    .name("web")
                    .build();
                let session_server = session_with_installed_sudo(srv.id, INSTALLED, INSTALLED);
                session_server.redactor.add_secret_values(&others);
                let store = crate::test_support::InMemoryProfileStore::new().with_server(srv);
                let ext = Late(std::sync::Mutex::new(others.to_vec()));
                extend_registered_session_redactor(&session_server, &store, Some(&ext)).await;
                assert_overlaps_masked(&session_server, path);
                continue;
            }
        }
        assert_overlaps_masked(&session, path);
    }
}

/// Issue #2334: an extension secret that only a complete reconnect read is not
/// cut apart by an older value.
#[test]
fn test_reconnect_extension_secret_is_not_cut_apart_by_an_older_literal() {
    let session = session_with_installed_sudo(ServerId::new(), "own-0000", "own-0000");
    session
        .redactor
        .add_secret_values(&[secret("alpha"), secret("zz-ext")]);
    let mut again = ReconnectRedaction::empty_for_tests();
    again.extension_secrets = vec![secret("ext alpha omega")];
    crate::session::apply_reconnect_redactor(&session, again, || {});
    for input in ["ext alpha omega", "zz-ext alpha omega"] {
        let out = session.redactor.redact_text(&format!("x {input} y"));
        assert_eq!(readable(&out), "x  y", "{input:?}");
    }
}

/// Issue #2334: known values that overlap each other are masked as one range,
/// and a value that is part of a key name does not hide that key from the
/// patterns.
#[test]
fn test_known_values_neither_cut_each_other_nor_the_patterns() {
    let session = session_with_installed_sudo(ServerId::new(), "password", "password");
    // Spaces and colons, so the absorbing of token fragments next to a
    // placeholder cannot hide a rest.
    session.redactor.add_secret_values(&[
        secret("one two"),
        secret("two three"),
        secret("q: q:"),
        secret("password"),
    ]);
    for input in ["x one two three y", "x q: q: q: y"] {
        let out = session.redactor.redact_text(input);
        assert_eq!(readable(&out), "x  y", "{input:?}");
    }
    let out = session
        .redactor
        .redact_text("password = Sup3rS3cretValue99");
    assert!(!out.contains("Sup3rS3cretValue99"), "{out:?}");
}

/// Issue #2334: all occurrences of a value that overlaps itself are masked,
/// for the installed sudo password and for an extension secret that only a
/// complete reconnect read.
#[test]
fn test_self_overlapping_values_are_masked_completely() {
    let session = session_with_installed_sudo(ServerId::new(), "q: q:", "q: q:");
    let out = session.redactor.redact_text("x q: q: q: y");
    assert_eq!(readable(&out), "x  y");

    let mut again = ReconnectRedaction::empty_for_tests();
    again.extension_secrets = vec![secret("z; z;")];
    crate::session::apply_reconnect_redactor(&session, again, || {});
    let out = session.redactor.redact_text("x z; z; z; y");
    assert_eq!(readable(&out), "x  y");
}

/// A pattern takes the unknown secret into its value only over the placeholder
/// of `pw `, and only while the word `secret` is not masked in front of it.
const CONTEXT_OUTPUT: &str = "secret=pw ;Unknown99x";

fn assert_unknown_masked(session: &crate::session::Session, path: &str) {
    let out = session.redactor.redact_text(CONTEXT_OUTPUT);
    assert!(!out.contains("Unknown99x"), "{path}: {out:?}");
}

/// A value an outgoing transform added is masked in front of the patterns; a
/// sudo password that happens to be a key name is not, so it does not hide
/// that key from them.
#[test]
fn test_added_value_is_masked_in_front_and_the_sudo_password_is_not() {
    let session = session_with_installed_sudo(ServerId::new(), "secret", "secret");
    session.redactor.add_secret_values(&[secret("pw ")]);
    assert_unknown_masked(&session, "added value");
}

#[test]
fn test_complete_reconnect_secret_is_not_masked_in_front() {
    let session = test_session(vec![], MockSshTransport::default());
    session.redactor.add_secret_values(&[secret("pw ")]);
    let mut read = reconnect_read(false);
    read.extension_secrets = vec![secret("secret")];
    crate::session::apply_reconnect_redactor(&session, read, || {});
    assert_unknown_masked(&session, "complete reconnect");
}

#[test]
fn test_incomplete_reconnect_secret_is_masked_in_front() {
    let session = test_session(vec![], MockSshTransport::default());
    let mut read = reconnect_read(true);
    read.extension_secrets = vec![secret("pw ")];
    crate::session::apply_reconnect_redactor(&session, read, || {});
    assert_unknown_masked(&session, "incomplete reconnect");
}

/// A rebuild's extension secrets are masked in front, whether it is applied
/// completely, applied incompletely or dropped as stale.
#[test]
fn test_rebuild_secrets_are_masked_in_front() {
    for (dropped, incomplete) in [(false, false), (false, true), (true, false)] {
        let server_id = ServerId::new();
        let manager = crate::session::SessionManager::new();
        let session = session_with_installed_sudo(server_id, "secret", "secret");
        let older = manager.begin_rebuild();
        let secrets = [secret("pw ")];
        if dropped {
            let newer = manager.begin_rebuild();
            assert!(apply_rebuilt_redactor(
                &session,
                newer,
                read(&[], None, false),
                || {}
            ));
        }
        assert_eq!(
            apply_rebuilt_redactor(&session, older, read(&secrets, None, incomplete), || {}),
            !dropped
        );
        assert_unknown_masked(&session, &format!("dropped {dropped}, {incomplete}"));
    }
}

/// The sudo password a failed read keeps does not join the values in front.
#[test]
fn test_password_kept_by_a_failed_read_is_not_masked_in_front() {
    let manager = crate::session::SessionManager::new();
    let session = session_with_installed_sudo(ServerId::new(), "installed-pw", "secret");
    session.redactor.add_secret_values(&[secret("pw ")]);
    let mut failed_read = read(&[], None, false);
    failed_read.sudo_complete = false;
    assert!(apply_rebuilt_redactor(
        &session,
        manager.begin_rebuild(),
        failed_read,
        || {}
    ));
    assert_unknown_masked(&session, "failed read");
}

/// Display texts: a kept value, which the pattern does not know, that overlaps
/// an added value is masked whole.
#[test]
fn test_display_text_masks_a_kept_value_overlapping_an_added_value() {
    let session = test_session(vec![], MockSshTransport::default());
    session.redactor.add_secret_values(&[secret("abc:def")]);
    session.redactor.keep_secret_values(&[secret("def:ghi")]);
    let shown = session
        .redactor
        .redact_display_text("x abc:def:ghi y", &Some, &[], &[]);
    assert_eq!(shown, "x [REDACTED] y");
}
