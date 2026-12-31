// Issue #843: lookup failures never weaken masking

use super::*;
use crate::session_extension::{
    rebuild_redactors_for_sessions, redactor_with_secrets_checked, scope_lookup, ServerScope,
    SessionExtension,
};
use crate::test_support::{log_capture, InMemoryCredentialStore, InMemoryProfileStore};
use chrono::Utc;
use secrecy::SecretString;
use ssh_manager_core::profiles::{Group, GroupId};
use std::sync::atomic::Ordering::SeqCst;

/// Server secret for everyone, group secret only when the scope has the
/// group.
struct Ext {
    group: GroupId,
}
impl SessionExtension for Ext {
    fn known_secrets(&self, scope: &ServerScope) -> Vec<SecretString> {
        let mut out = vec![SecretString::from("server-secret-111".to_string())];
        if scope.group_chain.contains(&self.group) {
            out.push(SecretString::from("group-secret-222".to_string()));
        }
        out
    }
}

fn group() -> Group {
    let now = Utc::now();
    Group {
        id: GroupId::new(),
        name: "g".to_string(),
        parent_id: None,
        notes: String::new(),
        created_at: now,
        updated_at: now,
    }
}

const TEXT: &str = "s=server-secret-111 g=group-secret-222";

#[tokio::test]
async fn test_get_server_failure_keeps_server_secret_masked_and_flags_incomplete() {
    let g = group();
    let srv = ServerBuilder::new()
        .name("web")
        .group_id(Some(g.id))
        .build();
    let store = InMemoryProfileStore::new()
        .with_group(g.clone())
        .with_server(srv.clone());
    store.fail_get_server.store(true, SeqCst);
    let ext = Ext { group: g.id };

    let lookup = scope_lookup(&store, srv.id, None).await;
    assert!(lookup.incomplete);
    let scope = lookup.scope.expect("a scope with the server id");
    assert_eq!(scope.server_id, srv.id);
    let secrets = ext.known_secrets(&scope);
    let (redactor, compiled) = redactor_with_secrets_checked(None, &secrets);
    assert!(compiled);
    let masked = redactor.redact_text(TEXT);
    assert!(!masked.contains("server-secret-111"), "{masked}");
}

#[tokio::test]
async fn test_server_not_found_is_complete_without_scope() {
    let store = InMemoryProfileStore::new();
    let lookup = scope_lookup(&store, ServerId::new(), None).await;
    assert!(lookup.scope.is_none());
    assert!(!lookup.incomplete);
}

/// Issue #1719: unreadable local tags are an incomplete lookup with only
/// the server id, not "no tags".
#[tokio::test]
async fn test_unreadable_local_tags_flag_incomplete() {
    let store = InMemoryProfileStore::new();
    let id = crate::dto::LOCAL_SERVER_ID;
    let lookup = scope_lookup(&store, id, crate::session_extension::LocalTags::Unreadable).await;
    assert!(lookup.incomplete);
    let scope = lookup.scope.expect("scope with the server id");
    assert_eq!(scope.server_id, id);
    assert!(scope.tags.is_empty());

    let readable = scope_lookup(&store, id, Some(vec!["dev".to_string()])).await;
    assert!(!readable.incomplete);
    assert_eq!(readable.scope.unwrap().tags, vec!["dev".to_string()]);
}

#[tokio::test]
async fn test_group_chain_failure_flags_incomplete_and_keeps_server_secret() {
    let g = group();
    let srv = ServerBuilder::new()
        .name("web")
        .group_id(Some(g.id))
        .build();
    let store = InMemoryProfileStore::new()
        .with_group(g.clone())
        .with_server(srv.clone());
    store.fail_get_group.store(true, SeqCst);
    let ext = Ext { group: g.id };

    let lookup = scope_lookup(&store, srv.id, None).await;
    assert!(lookup.incomplete);
    let secrets = ext.known_secrets(&lookup.scope.unwrap());
    let (redactor, _) = redactor_with_secrets_checked(None, &secrets);
    assert!(!redactor.redact_text(TEXT).contains("server-secret-111"));
}

/// Counter-check: healthy store, complete scope.
#[tokio::test]
async fn test_healthy_lookup_is_complete() {
    let g = group();
    let srv = ServerBuilder::new()
        .name("web")
        .group_id(Some(g.id))
        .build();
    let store = InMemoryProfileStore::new()
        .with_group(g.clone())
        .with_server(srv.clone());
    let lookup = scope_lookup(&store, srv.id, None).await;
    assert!(!lookup.incomplete);
    assert_eq!(lookup.scope.unwrap().group_chain, vec![g.id]);
}

#[tokio::test]
async fn test_rebuild_with_failing_get_server_keeps_group_secret_and_flags_session() {
    let g = group();
    let srv = ServerBuilder::new()
        .name("web")
        .group_id(Some(g.id))
        .build();
    let store = InMemoryProfileStore::new()
        .with_group(g.clone())
        .with_server(srv.clone());
    let credentials = Arc::new(InMemoryCredentialStore::new());
    let ext = Ext { group: g.id };
    let manager = SessionManager::new();
    let id = Uuid::new_v4();
    manager.insert(id, Arc::new(dummy_session(srv.id)));
    let session = manager.get(id).unwrap();

    // Healthy rebuild: both masked, no notice.
    rebuild_redactors_for_sessions(&manager, &store, credentials.clone(), Some(&ext), srv.id).await;
    assert!(!session
        .safety
        .redaction_incomplete_notice_pending
        .load(SeqCst));
    assert_eq!(
        session.redactor.redact_text(TEXT),
        "s=[REDACTED] g=[REDACTED]"
    );

    // Failing store: the group secret stays masked, the session is flagged.
    store.fail_get_server.store(true, SeqCst);
    rebuild_redactors_for_sessions(&manager, &store, credentials.clone(), Some(&ext), srv.id).await;
    assert_eq!(
        session.redactor.redact_text(TEXT),
        "s=[REDACTED] g=[REDACTED]"
    );
    assert!(session
        .safety
        .redaction_incomplete_notice_pending
        .load(SeqCst));
}

/// Issue #2105: a missing row of a non-local server (deleted during the
/// session) is an incomplete scope; known secrets and the session's sudo
/// password stay masked. The local pseudo-server stays complete.
#[tokio::test]
async fn test_rebuild_with_missing_server_row_flags_session_and_keeps_secrets() {
    let g = group();
    let store = InMemoryProfileStore::new().with_group(g.clone());
    let credentials = Arc::new(InMemoryCredentialStore::new());
    let ext = Ext { group: g.id };
    let manager = SessionManager::new();
    let id = Uuid::new_v4();
    let mut dummy = dummy_session(ServerId::new());
    dummy.set_sudo_password_for_tests(Some(secrecy::SecretString::from(
        "sudo-pw-2105".to_string(),
    )));
    let server_id = dummy.server_id;
    manager.insert(id, Arc::new(dummy));
    let session = manager.get(id).unwrap();
    // The sudo password is deliberately not seeded as a literal: only
    // `keep_session_sudo` can keep it masked after the rebuild.
    session
        .redactor
        .add_secret_values(&[secrecy::SecretString::from("group-secret-222".to_string())]);

    rebuild_redactors_for_sessions(&manager, &store, credentials.clone(), Some(&ext), server_id)
        .await;
    assert!(session.safety.redaction_incomplete.load(SeqCst));
    assert!(session
        .safety
        .redaction_incomplete_notice_pending
        .load(SeqCst));
    let out = session
        .redactor
        .redact_text("s=server-secret-111 g=group-secret-222 p=sudo-pw-2105");
    assert!(!out.contains("server-secret-111"), "{out}");
    assert!(!out.contains("group-secret-222"), "{out}");
    assert!(!out.contains("sudo-pw-2105"), "{out}");
}

/// Issue #2105: with the row gone, a stored sudo password that differs
/// from the session's current one does not replace it: both stay masked.
#[tokio::test]
async fn test_rebuild_with_missing_server_row_masks_stored_and_session_sudo() {
    let store = InMemoryProfileStore::new();
    let manager = SessionManager::new();
    let id = Uuid::new_v4();
    let mut dummy = dummy_session(ServerId::new());
    dummy.set_sudo_password_for_tests(Some(secrecy::SecretString::from(
        "session-sudo-2105".to_string(),
    )));
    let server_id = dummy.server_id;
    let credentials = Arc::new(InMemoryCredentialStore::new().with_secret(
        &crate::server_credentials::sudo_password_credential_ref(server_id),
        "stored-sudo-2105",
    ));
    manager.insert(id, Arc::new(dummy));
    let session = manager.get(id).unwrap();

    rebuild_redactors_for_sessions(&manager, &store, credentials, None, server_id).await;
    let out = session
        .redactor
        .redact_text("a=stored-sudo-2105 b=session-sudo-2105");
    assert!(!out.contains("stored-sudo-2105"), "{out}");
    assert!(!out.contains("session-sudo-2105"), "{out}");
}

/// Issue #2105: a stored sudo password that contains the session's
/// (shorter) one is still masked whole, not split by the shorter match.
#[tokio::test]
async fn test_rebuild_with_missing_server_row_masks_stored_sudo_containing_session_sudo() {
    let store = InMemoryProfileStore::new();
    let manager = SessionManager::new();
    let id = Uuid::new_v4();
    let mut dummy = dummy_session(ServerId::new());
    dummy.set_sudo_password_for_tests(Some(secrecy::SecretString::from("pw2105".to_string())));
    let server_id = dummy.server_id;
    let credentials = Arc::new(InMemoryCredentialStore::new().with_secret(
        &crate::server_credentials::sudo_password_credential_ref(server_id),
        "lead gh pw2105 ef tail",
    ));
    manager.insert(id, Arc::new(dummy));
    let session = manager.get(id).unwrap();

    rebuild_redactors_for_sessions(&manager, &store, credentials, None, server_id).await;
    let out = session
        .redactor
        .redact_text("a=lead gh pw2105 ef tail b=pw2105");
    assert!(!out.contains("lead gh"), "{out}");
    assert!(!out.contains("ef tail"), "{out}");
    assert!(!out.contains("pw2105"), "{out}");
}

/// Issue #2105: a session password that contains the (shorter) stored one is
/// masked whole too, not split by the stored value's match.
#[tokio::test]
async fn test_rebuild_with_missing_server_row_masks_session_sudo_containing_stored_sudo() {
    let store = InMemoryProfileStore::new();
    let manager = SessionManager::new();
    let id = Uuid::new_v4();
    let mut dummy = dummy_session(ServerId::new());
    dummy.set_sudo_password_for_tests(Some(secrecy::SecretString::from(
        "lead gh pw2105 ef tail".to_string(),
    )));
    let server_id = dummy.server_id;
    let credentials = Arc::new(InMemoryCredentialStore::new().with_secret(
        &crate::server_credentials::sudo_password_credential_ref(server_id),
        "pw2105",
    ));
    manager.insert(id, Arc::new(dummy));
    let session = manager.get(id).unwrap();

    rebuild_redactors_for_sessions(&manager, &store, credentials, None, server_id).await;
    let out = session
        .redactor
        .redact_text("a=lead gh pw2105 ef tail b=pw2105");
    assert!(!out.contains("lead gh"), "{out}");
    assert!(!out.contains("ef tail"), "{out}");
    assert!(!out.contains("pw2105"), "{out}");
}

/// Issue #2105: control sequences inside the stored value (between the
/// session's shorter password and the rest) do not leave a part visible.
#[tokio::test]
async fn test_rebuild_with_missing_server_row_masks_stored_sudo_across_control_sequences() {
    let store = InMemoryProfileStore::new();
    let manager = SessionManager::new();
    let id = Uuid::new_v4();
    let mut dummy = dummy_session(ServerId::new());
    dummy.set_sudo_password_for_tests(Some(secrecy::SecretString::from("pw2105".to_string())));
    let server_id = dummy.server_id;
    let credentials = Arc::new(InMemoryCredentialStore::new().with_secret(
        &crate::server_credentials::sudo_password_credential_ref(server_id),
        "lead gh pw2105 ef tail",
    ));
    manager.insert(id, Arc::new(dummy));
    let session = manager.get(id).unwrap();

    rebuild_redactors_for_sessions(&manager, &store, credentials, None, server_id).await;
    let out = session
        .redactor
        .redact_text("a=lead gh pw2105\x1b[0m ef tail");
    assert!(!out.contains("lead gh"), "{out}");
    assert!(!out.contains("pw2105"), "{out}");
    assert!(!out.contains("ef tail"), "{out}");
}

#[tokio::test]
async fn test_rebuild_for_local_pseudo_server_stays_complete() {
    let g = group();
    let store = InMemoryProfileStore::new().with_group(g.clone());
    let credentials = Arc::new(InMemoryCredentialStore::new());
    let ext = Ext { group: g.id };
    let manager = SessionManager::new();
    let id = Uuid::new_v4();
    manager.insert(id, Arc::new(dummy_session(crate::dto::LOCAL_SERVER_ID)));
    let session = manager.get(id).unwrap();
    rebuild_redactors_for_sessions(
        &manager,
        &store,
        credentials.clone(),
        Some(&ext),
        crate::dto::LOCAL_SERVER_ID,
    )
    .await;
    assert!(!session.safety.redaction_incomplete.load(SeqCst));
}

/// Issue #1533: an incomplete reconnect raises the live flag; a complete
/// one never lowers it (the literal set is kept).
#[test]
fn test_reconnect_redactor_sets_live_flag_and_complete_does_not_clear() {
    let session = dummy_session(ServerId::new());
    let incomplete = |inc| crate::session_extension::ScopeLookup {
        scope: None,
        incomplete: inc,
    };
    let sudo = (None, true);
    let reconnect = |inc| {
        let (r, flag) = crate::session_extension::redactor_parts_for_reconnect(
            &session,
            &sudo,
            &incomplete(inc),
            &[],
            false,
        );
        crate::session::apply_reconnect_redactor(&session, &r, flag, || {});
    };
    reconnect(false);
    assert!(!session.safety.redaction_incomplete.load(SeqCst));
    reconnect(true);
    assert!(session.safety.redaction_incomplete.load(SeqCst));
    assert!(session
        .safety
        .redaction_incomplete_notice_pending
        .load(SeqCst));
    reconnect(false);
    assert!(session.safety.redaction_incomplete.load(SeqCst));
}

/// A literal the regex size limit rejects flags the session and is not
/// logged; the session's byte-wise literal set still masks it.
#[test]
fn test_oversized_literal_is_flagged_masked_bytewise_and_not_logged() {
    log_capture::start_recording();
    let value = format!("{}-oversized-marker", "x".repeat(1_100_000));
    let secret = SecretString::from(value.clone());
    let (_redactor, compiled) = redactor_with_secrets_checked(None, std::slice::from_ref(&secret));
    assert!(!compiled, "the default regex limit rejects this literal");
    let log = log_capture::recorded_text();
    assert!(log.contains("could not be compiled"), "{log}");
    assert!(!log.contains("oversized-marker"), "value logged");

    let swappable = SwappableRedactor::new(Box::new(DefaultOutputRedactor::new()));
    swappable.add_secret_values(&[secret]);
    let masked = swappable.redact_text(&format!("a {value} b"));
    assert!(!masked.contains("oversized-marker"), "not masked bytewise");
}

/// Issue #2105: a shorter value already in the literal set must not cut a
/// stored sudo value (plain or across control sequences) in pieces, and the
/// literal stays masked on its own.
#[tokio::test]
async fn test_rebuild_with_missing_server_row_preseeded_literal_does_not_split_sudo() {
    let store = InMemoryProfileStore::new();
    let manager = SessionManager::new();
    let id = Uuid::new_v4();
    let mut dummy = dummy_session(ServerId::new());
    dummy.set_sudo_password_for_tests(Some(secrecy::SecretString::from("pw2105".to_string())));
    let server_id = dummy.server_id;
    let credentials = Arc::new(InMemoryCredentialStore::new().with_secret(
        &crate::server_credentials::sudo_password_credential_ref(server_id),
        "lead gh pw2105 ef tail",
    ));
    manager.insert(id, Arc::new(dummy));
    let session = manager.get(id).unwrap();
    session
        .redactor
        .add_secret_values(&[secrecy::SecretString::from("pw2105".to_string())]);

    rebuild_redactors_for_sessions(&manager, &store, credentials, None, server_id).await;
    for text in [
        "a=lead gh pw2105 ef tail",
        "a=lead gh pw2105\x1b[0m ef tail",
    ] {
        let out = session.redactor.redact_text(text);
        assert!(!out.contains("lead gh"), "{out}");
        assert!(!out.contains("ef tail"), "{out}");
        assert!(!out.contains("pw2105"), "{out}");
    }
    let alone = session.redactor.redact_text("b=pw2105");
    assert!(!alone.contains("pw2105"), "{alone}");
}

/// Issue #2105: an unrelated value that cannot be compiled (oversized
/// extension secret) falls back to the byte set alone; the sudo values stay
/// on the pattern path and are not split.
#[tokio::test]
async fn test_rebuild_with_missing_server_row_oversized_secret_does_not_split_sudo() {
    struct BigExt(String);
    impl SessionExtension for BigExt {
        fn known_secrets(&self, _scope: &ServerScope) -> Vec<SecretString> {
            vec![SecretString::from(self.0.clone())]
        }
    }
    let big = format!("{}-oversized-marker", "x".repeat(1_100_000));
    let ext = BigExt(big.clone());
    let store = InMemoryProfileStore::new();
    let manager = SessionManager::new();
    let id = Uuid::new_v4();
    let mut dummy = dummy_session(ServerId::new());
    dummy.set_sudo_password_for_tests(Some(secrecy::SecretString::from("pw2105".to_string())));
    let server_id = dummy.server_id;
    let credentials = Arc::new(InMemoryCredentialStore::new().with_secret(
        &crate::server_credentials::sudo_password_credential_ref(server_id),
        "lead gh pw2105 ef tail",
    ));
    manager.insert(id, Arc::new(dummy));
    let session = manager.get(id).unwrap();
    session
        .redactor
        .add_secret_values(&[secrecy::SecretString::from("pw2105".to_string())]);

    rebuild_redactors_for_sessions(&manager, &store, credentials, Some(&ext), server_id).await;
    assert!(session.safety.redaction_incomplete.load(SeqCst));
    let out = session
        .redactor
        .redact_text(&format!("a=lead gh pw2105\x1b[0m ef tail b={big}"));
    assert!(!out.contains("lead gh"), "{out}");
    assert!(!out.contains("ef tail"), "{out}");
    assert!(!out.contains("oversized-marker"), "{out}");
}

/// A session whose server row is missing, with a sudo password.
fn deleted_server_session(sudo: &str) -> (SessionManager, Arc<crate::session::Session>) {
    let manager = SessionManager::new();
    let id = Uuid::new_v4();
    let mut dummy = dummy_session(ServerId::new());
    dummy.set_sudo_password_for_tests(Some(SecretString::from(sudo.to_string())));
    manager.insert(id, Arc::new(dummy));
    let session = manager.get(id).unwrap();
    (manager, session)
}

/// Runs a rebuild of `session` with a missing row and `stored` as the stored
/// sudo password.
async fn rebuild_without_row(
    manager: &SessionManager,
    session: &crate::session::Session,
    stored: &str,
    extension: Option<&dyn SessionExtension>,
) {
    let credentials = Arc::new(InMemoryCredentialStore::new().with_secret(
        &crate::server_credentials::sudo_password_credential_ref(session.server_id),
        stored,
    ));
    rebuild_redactors_for_sessions(
        manager,
        &InMemoryProfileStore::new(),
        credentials,
        extension,
        session.server_id,
    )
    .await;
}

fn assert_masked(session: &crate::session::Session, value: &str) {
    let out = session.redactor.redact_text(&format!("v={value} end"));
    assert_eq!(out, "v=[REDACTED] end");
}

/// Like [`assert_masked`], for a value that may be covered by more than one
/// placeholder.
fn assert_no_part_visible(session: &crate::session::Session, value: &str) {
    let out = session.redactor.redact_text(&format!("v={value} end"));
    for part in value.split(' ') {
        assert!(!out.contains(part), "{out}");
    }
}

/// Issue #2105: a known value that moved to the patterns because it lies
/// inside the stored sudo password stays masked on its own after further
/// rebuilds.
#[tokio::test]
async fn test_second_rebuild_keeps_value_that_left_the_byte_set() {
    let (manager, session) = deleted_server_session("session-pw");
    session
        .redactor
        .add_secret_values(&[SecretString::from("abc123".to_string())]);

    for _ in 0..2 {
        rebuild_without_row(&manager, &session, "lead gh abc123 ef tail", None).await;
        assert_masked(&session, "abc123");
        assert_masked(&session, "lead gh abc123 ef tail");
    }
}

/// Issue #2105: a later sudo password inside a retained value must not cut it
/// in pieces — a rebuild has the retained value in its patterns.
#[tokio::test]
async fn test_second_rebuild_masks_retained_value_containing_new_sudo_whole() {
    let (manager, session) = deleted_server_session("session-pw");
    session
        .redactor
        .add_secret_values(&[SecretString::from("ab INNER cd".to_string())]);

    rebuild_without_row(&manager, &session, "lead ab INNER cd tail", None).await;
    rebuild_without_row(&manager, &session, "INNER", None).await;
    assert_no_part_visible(&session, "ab INNER cd");
}

/// Issue #2105: the same for a reconnect.
#[tokio::test]
async fn test_reconnect_masks_retained_value_containing_new_sudo_whole() {
    let (manager, session) = deleted_server_session("session-pw");
    session
        .redactor
        .add_secret_values(&[SecretString::from("ab INNER cd".to_string())]);
    rebuild_without_row(&manager, &session, "lead ab INNER cd tail", None).await;

    let lookup = crate::session_extension::ScopeLookup {
        scope: None,
        incomplete: false,
    };
    let sudo = (Some(SecretString::from("INNER".to_string())), true);
    let (redactor, incomplete) = crate::session_extension::redactor_parts_for_reconnect(
        &session,
        &sudo,
        &lookup,
        &[],
        false,
    );
    crate::session::apply_reconnect_redactor(&session, &redactor, incomplete, || {});
    assert_no_part_visible(&session, "ab INNER cd");
}

/// Issue #2105: a redactor built before a value was retained (a reconnect
/// overlapping a rebuild) does not unmask it.
#[tokio::test]
async fn test_redactor_built_without_retained_value_does_not_unmask_it() {
    let (manager, session) = deleted_server_session("session-pw");
    // The longer value is retained after the shorter one it contains, and is
    // still masked whole.
    for value in ["abc", "abc123"] {
        session
            .redactor
            .add_secret_values(&[SecretString::from(value.to_string())]);
        rebuild_without_row(&manager, &session, "lead gh abc123 ef tail", None).await;
    }

    session.swap_redactor(Box::new(DefaultOutputRedactor::new()));
    assert_masked(&session, "abc123");
    let out = session
        .redactor
        .redact(&ssh_manager_core::ssh::CommandOutput {
            stdout: b"abc123".to_vec(),
            stderr: b"abc123".to_vec(),
            exit_code: Some(0),
            truncated: false,
        });
    assert_eq!(out.stdout, b"[REDACTED]");
    assert_eq!(out.stderr, b"[REDACTED]");
}

/// Issue #2105: an extension secret inside the stored sudo password does not
/// split it, and stays masked once the extension no longer reports it.
#[tokio::test]
async fn test_rebuild_with_missing_row_extension_secret_does_not_split_sudo() {
    struct OneSecret;
    impl SessionExtension for OneSecret {
        fn known_secrets(&self, _scope: &ServerScope) -> Vec<SecretString> {
            vec![SecretString::from("abc123".to_string())]
        }
    }
    let (manager, session) = deleted_server_session("session-pw");

    for _ in 0..2 {
        rebuild_without_row(
            &manager,
            &session,
            "lead gh abc123 ef tail",
            Some(&OneSecret),
        )
        .await;
        assert_masked(&session, "lead gh abc123 ef tail");
    }
    rebuild_without_row(&manager, &session, "other-pw", None).await;
    assert_masked(&session, "abc123");
}

/// Issue #2105: a shorter value that enters the byte-wise set after a longer
/// value containing it was retained does not cut the longer one — whether a
/// later rebuild reports it or it is added directly.
#[tokio::test]
async fn test_later_shorter_literal_does_not_split_retained_value() {
    struct Shorter;
    impl SessionExtension for Shorter {
        fn known_secrets(&self, _scope: &ServerScope) -> Vec<SecretString> {
            vec![SecretString::from("INNER".to_string())]
        }
    }
    for reported_by_extension in [true, false] {
        let (manager, session) = deleted_server_session("session-pw");
        session
            .redactor
            .add_secret_values(&[SecretString::from("ab INNER cd".to_string())]);
        rebuild_without_row(&manager, &session, "lead ab INNER cd tail", None).await;
        if reported_by_extension {
            rebuild_without_row(&manager, &session, "other-pw", Some(&Shorter)).await;
        } else {
            session
                .redactor
                .add_secret_values(&[SecretString::from("INNER".to_string())]);
        }
        // Split by control sequences only the patterns match the longer
        // value, so the byte-wise pass must not cut it first.
        assert_no_part_visible(&session, "ab INNER\x1b[0m cd");
        // Without the pattern that knows the longer value: the byte-wise
        // passes alone must not split it.
        session.swap_redactor(Box::new(DefaultOutputRedactor::new()));
        assert_masked(&session, "ab INNER cd");
        assert_masked(&session, "INNER");
    }
}

/// Issue #2105: literals that only partly overlap a retained value, or a
/// literal inside one, leave no part of either visible.
#[test]
fn test_partly_overlapping_literals_leave_nothing_visible() {
    let session = dummy_session(ServerId::new());
    let secret = |v: &str| SecretString::from(v.to_string());
    session
        .redactor
        .retain_as_patterns(&[secret("ab cd INNER ef")]);
    session
        .redactor
        .add_secret_values(&[secret("ef tail"), secret("cd INNER"), secret("NER xy")]);
    // Not behind "v=": a built-in rule would mask what is left of a value.
    for value in ["ab cd INNER ef tail", "cd INNER xy"] {
        let out = session.redactor.redact_text(&format!("saw {value} end"));
        assert_eq!(out, "saw [REDACTED] end");
    }
}

/// Issue #2105: the pass after the patterns leaves placeholders whole.
#[test]
fn test_retained_value_does_not_rewrite_placeholders() {
    let session = dummy_session(ServerId::new());
    let secret = |v: &str| SecretString::from(v.to_string());
    session.redactor.retain_as_patterns(&[secret("ACT")]);
    session.redactor.add_secret_values(&[secret("other")]);
    assert_masked(&session, "other");
}

/// Issue #2105: a value retained between the reconnect lookup and the install
/// of its redactor is part of the installed patterns.
#[tokio::test]
async fn test_reconnect_install_has_values_retained_after_the_lookup() {
    let (manager, session) = deleted_server_session("session-pw");
    session
        .redactor
        .add_secret_values(&[SecretString::from("ab INNER cd".to_string())]);
    let lookup = crate::session_extension::ScopeLookup {
        scope: None,
        incomplete: false,
    };
    let sudo = (Some(SecretString::from("INNER".to_string())), true);
    let (parts, incomplete) = crate::session_extension::redactor_parts_for_reconnect(
        &session,
        &sudo,
        &lookup,
        &[],
        false,
    );
    rebuild_without_row(&manager, &session, "lead ab INNER cd tail", None).await;
    crate::session::apply_reconnect_redactor(&session, &parts, incomplete, || {});
    assert_no_part_visible(&session, "ab INNER cd");
}

/// An extension that reports exactly one secret.
struct Reports(&'static str);

impl SessionExtension for Reports {
    fn known_secrets(&self, _scope: &ServerScope) -> Vec<SecretString> {
        vec![SecretString::from(self.0.to_string())]
    }
}

/// The value inside the retained one in the tests below, and a text that holds
/// only that value, at a place where a built-in rule matches its first word.
const INNER_VALUE: &str = "lead42 tail99";
const INNER_TEXT: &str = "sshpass -p lead42 tail99";
const OUTER_VALUE: &str = "xx lead42 tail99 yy";

/// A session that retains [`OUTER_VALUE`].
async fn session_retaining_outer() -> (SessionManager, Arc<crate::session::Session>) {
    let (manager, session) = deleted_server_session("session-pw");
    session
        .redactor
        .add_secret_values(&[SecretString::from(OUTER_VALUE.to_string())]);
    rebuild_without_row(&manager, &session, OUTER_VALUE, None).await;
    (manager, session)
}

fn assert_inner_gone(session: &crate::session::Session) {
    let out = session.redactor.redact_text(INNER_TEXT);
    assert!(!out.contains("tail99") && !out.contains("lead42"), "{out}");
}

/// Issue #2105: a value inside a retained one that is added after the rebuild
/// (as the outgoing transform does) is in the patterns, so no other rule cuts
/// it in pieces.
#[tokio::test]
async fn test_inner_value_added_after_rebuild_is_masked_whole() {
    let (_manager, session) = session_retaining_outer().await;
    session
        .redactor
        .add_secret_values(&[SecretString::from(INNER_VALUE.to_string())]);
    assert_inner_gone(&session);
}

/// Issue #2105: the same for a value an extension reported and then withdrew,
/// after a further rebuild and after a reconnect.
#[tokio::test]
async fn test_withdrawn_inner_value_stays_masked_whole() {
    for reconnect in [false, true] {
        let (manager, session) = session_retaining_outer().await;
        rebuild_without_row(&manager, &session, "other-pw", Some(&Reports(INNER_VALUE))).await;
        if reconnect {
            let lookup = crate::session_extension::ScopeLookup {
                scope: None,
                incomplete: false,
            };
            let sudo = (Some(SecretString::from("other-pw".to_string())), true);
            let (parts, incomplete) = crate::session_extension::redactor_parts_for_reconnect(
                &session,
                &sudo,
                &lookup,
                &[],
                false,
            );
            crate::session::apply_reconnect_redactor(&session, &parts, incomplete, || {});
        } else {
            rebuild_without_row(&manager, &session, "other-pw", None).await;
        }
        assert_inner_gone(&session);
    }
}

fn assert_display_masked(session: &crate::session::Session, value: &str) {
    let out = session
        .redactor
        .redact_display_text(&format!("v={value} end"), &Some, &[]);
    assert_eq!(out, "v=[REDACTED] end");
}

/// Issue #2105: display texts mask a stored sudo password whole when it holds
/// the session's password, which was also added as a value.
#[tokio::test]
async fn test_display_text_masks_stored_sudo_containing_session_sudo() {
    let (manager, session) = deleted_server_session("abc123");
    session
        .redactor
        .add_secret_values(&[SecretString::from("abc123".to_string())]);
    rebuild_without_row(&manager, &session, "lead gh abc123 ef tail", None).await;
    assert_display_masked(&session, "lead gh abc123 ef tail");
    assert_display_masked(&session, "abc123");
    // Added again, it is a byte-wise value inside a retained one.
    session
        .redactor
        .add_secret_values(&[SecretString::from("abc123".to_string())]);
    assert_display_masked(&session, "lead gh abc123 ef tail");
}

/// Issue #2105: the same for an extension secret that was withdrawn.
#[tokio::test]
async fn test_display_text_masks_stored_sudo_containing_withdrawn_secret() {
    let (manager, session) = deleted_server_session("session-pw");
    for extension in [Some(&Reports("abc123") as &dyn SessionExtension), None] {
        rebuild_without_row(&manager, &session, "lead gh abc123 ef tail", extension).await;
        assert_display_masked(&session, "lead gh abc123 ef tail");
    }
    assert_display_masked(&session, "abc123");
}

/// Issue #2105: a value too large for a pattern is not retained, so it stays in
/// the byte-wise set, also when it lies inside the stored sudo password.
#[tokio::test]
async fn test_uncompilable_value_inside_stored_sudo_is_not_retained() {
    let huge = "q7".repeat(600_000);
    let (manager, session) = deleted_server_session("session-pw");
    session
        .redactor
        .add_secret_values(&[SecretString::from(huge.clone())]);
    rebuild_without_row(&manager, &session, &format!("lead {huge} tail"), None).await;
    assert!(session.redactor.retained_secrets().is_empty());
    assert_masked(&session, &huge);
}
