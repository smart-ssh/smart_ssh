//! Issue #2244: `decide_proposed_command` returns what the real propose path
//! decides, including the outgoing preview of the session's transform.

use std::sync::Arc;

use async_trait::async_trait;
use ssh_manager_core::ai::AiEvent;
use ssh_manager_core::outgoing::{
    OutgoingKind, OutgoingTransform, Prepared, Rejection, ServerScope,
};
use ssh_manager_core::testing::InMemoryProfileStore;

use crate::events::TestEmitter;
use crate::ext::test_support::{
    decide_proposed_command, session_with_outgoing_transform_and_allow_rules,
};

use super::super::test_support::*;
use super::tests_outgoing::first_proposal;
use super::*;

const SECRET_PATH: &str = "FILTER_SECRET_PATH_READ_REQUIRES_CONFIRM";

/// Previews every command as `cat <to>`.
struct CatPreview {
    to: &'static str,
}

#[async_trait]
impl OutgoingTransform for CatPreview {
    async fn prepare_outgoing(
        &self,
        _scope: &ServerScope,
        _kind: OutgoingKind,
        text: &str,
    ) -> Result<Prepared, Rejection> {
        Ok(Prepared::new(text.to_string(), Vec::new()))
    }

    fn filter_preview(&self, _: &ServerScope, _: OutgoingKind, text: &str) -> Option<String> {
        let _ = text;
        Some(format!("cat {}", self.to))
    }
}

fn session(to: &'static str) -> Session {
    session_with_outgoing_transform_and_allow_rules(
        Box::new(MockSshTransport::default()),
        Arc::new(CatPreview { to }),
        &["cat *"],
    )
}

#[tokio::test]
async fn test_preview_naming_a_secret_path_needs_confirmation() {
    let store = InMemoryProfileStore::default();
    let d = decide_proposed_command(&session("/etc/shadow"), &store, "cat /tmp/p").await;
    assert!(matches!(d.decision, Decision::Confirm { .. }), "{d:?}");
    assert_eq!(d.code(), Some(SECRET_PATH));
    assert_eq!(d.preview.as_deref(), Some("cat /etc/shadow"));
}

#[tokio::test]
async fn test_less_strict_preview_leaves_the_original_decision() {
    let store = InMemoryProfileStore::default();
    let d = decide_proposed_command(&session("/tmp/ok"), &store, "cat /etc/shadow").await;
    assert!(matches!(d.decision, Decision::Confirm { .. }), "{d:?}");
    assert_eq!(d.code(), Some(SECRET_PATH));
}

/// The original needs a decision the preview text does not give: the stricter
/// of both stays.
#[tokio::test]
async fn test_less_strict_preview_never_lowers_a_rule_based_confirmation() {
    let store = InMemoryProfileStore::default();
    // No rule allows `ls`; the preview `cat /tmp/ok` is allowed.
    let d = decide_proposed_command(&session("/tmp/ok"), &store, "ls /tmp").await;
    assert_eq!(d.code(), Some("FILTER_NO_RULE_MATCHED"), "{d:?}");
    assert_eq!(d.preview.as_deref(), Some("cat /tmp/ok"));
}

/// The preview shown to the user passes the session redactor.
#[tokio::test]
async fn test_preview_text_is_redacted() {
    let store = InMemoryProfileStore::default();
    let key = "AKIAIOSFODNN7EXAMPLE";
    let to: &'static str = Box::leak(format!("/tmp/{key}").into_boxed_str());
    let d = decide_proposed_command(&session(to), &store, "cat /tmp/p").await;
    let Some(preview) = d.preview else {
        panic!("no preview: {d:?}");
    };
    assert!(!preview.contains(key), "{preview}");
}

#[tokio::test]
async fn test_harmless_preview_of_an_allowed_command_auto_executes() {
    let store = InMemoryProfileStore::default();
    let d = decide_proposed_command(&session("/tmp/ok"), &store, "cat /tmp/p").await;
    assert_eq!(d.decision, Decision::AutoExec, "{d:?}");
    assert_eq!(d.code(), None);
}

/// Without a registered transform the entry decides like the real propose
/// path for the same command (allowed and not allowed).
#[tokio::test]
async fn test_without_a_transform_it_matches_the_real_propose_path() {
    let store = InMemoryProfileStore::default();
    for command in ["echo hi", "cat /etc/shadow", "rm -rf /tmp/x"] {
        let mut real =
            test_session_allowing_everything(vec![AiEvent::Done], MockSshTransport::default());
        real.set_ai_provider_for_tests(Box::new(MockAiProvider::new(vec![
            AiEvent::ActionProposed(AiAction::SuggestCommand {
                command: command.to_string(),
            }),
            AiEvent::Done,
        ])));
        let proposal = first_proposal(&real, &TestEmitter::default()).await;
        let d = decide_proposed_command(&real, &store, command).await;
        let expected = serde_json::to_value(&d.decision).unwrap();
        assert_eq!(proposal["decision"], expected, "{command}");
        assert_eq!(d.preview, None);
    }
}
