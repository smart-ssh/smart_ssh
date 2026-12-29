//! Issue #1647: an extension can report its known secrets as incomplete.

use super::*;
use crate::orchestration::test_support::{test_session, MockSshTransport};
use crate::test_support::InMemoryProfileStore;
use ssh_manager_core::testing::ServerBuilder;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::Arc;

const SECRET: &str = "ext-secret-4711";

struct Ext {
    incomplete: AtomicBool,
}

impl Ext {
    fn new(incomplete: bool) -> Self {
        Self {
            incomplete: AtomicBool::new(incomplete),
        }
    }
}

impl SessionExtension for Ext {
    fn known_secrets(&self, _scope: &ServerScope) -> Vec<SecretString> {
        vec![SecretString::from(SECRET.to_string())]
    }
    fn known_secrets_incomplete(&self, _scope: &ServerScope) -> bool {
        self.incomplete.load(SeqCst)
    }
}

/// Keeps every default.
struct DefaultExt;
impl SessionExtension for DefaultExt {}

fn scope() -> ServerScope {
    ServerScope {
        server_id: ServerId::new(),
        group_chain: vec![],
        tags: vec![],
    }
}

fn complete_lookup() -> ScopeLookup {
    ScopeLookup {
        scope: Some(scope()),
        incomplete: false,
    }
}

#[test]
fn test_default_is_false_and_without_extension_unchanged() {
    assert!(!DefaultExt.known_secrets_incomplete(&scope()));
    assert!(!known_secrets_incomplete(None, Some(&scope())));
    assert!(!known_secrets_incomplete(Some(&DefaultExt), Some(&scope())));
    let (_, flag) = redactor_for_connect(&(None, true), &complete_lookup(), &[], false);
    assert!(!flag);
}

#[test]
fn test_composite_true_if_any_false_if_none() {
    let mk = |a: bool, b: bool| {
        CompositeSessionExtension::new(vec![Arc::new(Ext::new(a)), Arc::new(Ext::new(b))])
    };
    assert!(!mk(false, false).known_secrets_incomplete(&scope()));
    assert!(mk(true, false).known_secrets_incomplete(&scope()));
    assert!(mk(false, true).known_secrets_incomplete(&scope()));
    let with_default = CompositeSessionExtension::new(vec![Arc::new(DefaultExt)]);
    assert!(!with_default.known_secrets_incomplete(&scope()));
}

#[test]
fn test_connect_flag_set_and_secret_still_masked() {
    let sc = scope();
    let ext = Ext::new(true);
    let secrets = known_secrets(Some(&ext), Some(&sc));
    let inc = known_secrets_incomplete(Some(&ext), Some(&sc));
    let (redactor, flag) = redactor_for_connect(&(None, true), &complete_lookup(), &secrets, inc);
    assert!(flag);
    assert!(!redactor
        .redact_text(&format!("x {SECRET}"))
        .contains(SECRET));
    // Same masking without the signal.
    let (redactor, flag) = redactor_for_connect(&(None, true), &complete_lookup(), &secrets, false);
    assert!(!flag);
    assert!(!redactor
        .redact_text(&format!("x {SECRET}"))
        .contains(SECRET));
}

#[test]
fn test_reconnect_flag_set_and_secret_masked() {
    let session = test_session(vec![], MockSshTransport::default());
    let secrets = vec![SecretString::from(SECRET.to_string())];
    let reconnect = |scope_incomplete| {
        let mut read = crate::connect::session_builder::ReconnectRedaction::empty_for_tests();
        read.extension_secrets = secrets.clone();
        read.scope_incomplete = scope_incomplete;
        let guard = ssh_manager_core::sync::lock_tolerating_poison(&REDACTOR_APPLY_LOCK);
        redactor_for_reconnect(&session, &guard, &read)
    };
    let (redactor, _, flag) = reconnect(true);
    assert!(flag);
    assert!(!redactor.redact_text(SECRET).contains(SECRET));
    let (_, _, flag) = reconnect(false);
    assert!(!flag);
}

#[tokio::test]
async fn test_sessionless_flag_follows_extension() {
    let srv = ServerBuilder::new().name("web").build();
    let store = InMemoryProfileStore::new().with_server(srv.clone());
    for (inc, expected) in [(true, true), (false, false)] {
        let ext = Ext::new(inc);
        let (redactor, flag) =
            redactor_for_sessionless_request(&store, (None, true), Some(&ext), srv.id, None).await;
        assert_eq!(flag, expected);
        assert!(!redactor.redact_text(SECRET).contains(SECRET));
    }
}
