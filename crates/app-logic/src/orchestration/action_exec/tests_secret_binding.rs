//! Issue #2260 (Spec 0038, "Bindung des Sendens"): the confirmation of an
//! inserted stored secret covers exactly the secrets the transform named when
//! the decision was made.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use secrecy::SecretString;
use ssh_manager_core::ai::AiEvent;
use ssh_manager_core::filter::FilterEngine;
use ssh_manager_core::outgoing::{
    OutgoingKind, OutgoingTransform, Prepared, Rejection, SecretIds, ServerScope,
};
use ssh_manager_core::ssh::mock::MockSftpSession;

use crate::events::TestEmitter;

use super::super::test_support::*;
use super::tests_outgoing::{all_event_text, run_decided_turn_in, AllowExceptDenied};
use super::*;

/// Every letter `A`, `B` of the text stands for a stored secret of that id.
/// The query names them (unless `names` is off); the preparation inserts them,
/// or exactly `inserted` if a test sets it, and names what it inserted
/// (unless `names_on_prepare` is off). The text itself stays unchanged.
struct Letters {
    names: bool,
    names_on_prepare: bool,
    inserted: Mutex<Option<Vec<&'static str>>>,
}

impl Letters {
    fn new(names: bool, names_on_prepare: bool) -> Arc<Self> {
        Arc::new(Self {
            names,
            names_on_prepare,
            inserted: Mutex::new(None),
        })
    }
    /// The letter `A` stands for the identifier [`ID_A`], `B` for [`ID_B`].
    fn of(text: &str) -> Vec<&'static str> {
        [("A", ID_A), ("B", ID_B)]
            .into_iter()
            .filter(|(letter, _)| text.contains(letter))
            .map(|(_, id)| id)
            .collect()
    }
    fn at_send(&self, ids: &[&'static str]) {
        *self.inserted.lock().unwrap() = Some(ids.to_vec());
    }
}

/// Distinctive, so a test can look for them in everything the user or the AI sees.
const ID_A: &str = "zq7-secret-id-alpha";
const ID_B: &str = "zq7-secret-id-beta";

fn set(ids: &[&str]) -> SecretIds {
    SecretIds::new(ids.iter().map(|s| s.to_string()))
}

#[async_trait]
impl OutgoingTransform for Letters {
    async fn prepare_outgoing(
        &self,
        _: &ServerScope,
        _: OutgoingKind,
        text: &str,
    ) -> Result<Prepared, Rejection> {
        let ids = self
            .inserted
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| Self::of(text));
        let prepared = Prepared::new(
            text.to_string(),
            ids.iter()
                .map(|id| SecretString::from(format!("hunter-{id}-value")))
                .collect(),
        );
        Ok(if self.names_on_prepare {
            prepared.with_secret_ids(set(&ids))
        } else {
            prepared
        })
    }

    fn requires_confirmation(&self, _: &ServerScope, _: OutgoingKind, text: &str) -> bool {
        !Self::of(text).is_empty()
    }

    fn secret_ids(&self, _: &ServerScope, _: OutgoingKind, text: &str) -> Option<SecretIds> {
        self.names.then(|| set(&Self::of(text)))
    }
}

fn propose(action: AiAction) -> Vec<AiEvent> {
    vec![AiEvent::ActionProposed(action), AiEvent::Done]
}

fn command(text: &str) -> AiAction {
    AiAction::SuggestCommand {
        command: text.to_string(),
    }
}

/// Runs the turn for `text` with the transform, applies `at_send` once the card
/// is open, answers with `decision` and returns what the server ran.
async fn run(
    text: &str,
    transform: &Arc<Letters>,
    at_send: impl Fn(),
    decision: ActionUserDecision,
) -> (Vec<String>, String) {
    let transport = MockSshTransport::default();
    let executed = transport.executed_handle();
    let mut session = test_session_allowing_everything(propose(command(text)), transport);
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(AllowExceptDenied)));
    session.set_outgoing_transform_for_tests(Some(transform.clone()));
    let emitter = TestEmitter::default();
    run_decided_turn_in(
        &session,
        &emitter,
        &InMemoryProfileStore::default(),
        at_send,
        decision,
    )
    .await;
    let shown = format!(
        "{} {:?}",
        all_event_text(&emitter),
        session.ai.context.lock().await.history
    );
    let ran = executed.lock().unwrap().clone();
    (ran, shown)
}

fn assert_refused(ran: &[String], shown: &str) {
    assert!(ran.is_empty(), "{ran:?} {shown}");
    assert!(
        shown.contains(crate::orchestration::outgoing::SECRET_NOT_CONFIRMED_MESSAGE),
        "{shown}"
    );
    assert!(!shown.contains("hunter-"), "{shown}");
}

#[tokio::test]
async fn test_one_secret_named_two_inserted_at_send_time_sends_nothing() {
    let t = Letters::new(true, true);
    let (ran, shown) = run(
        "cat A",
        &t,
        || t.at_send(&[ID_A, ID_B]),
        ActionUserDecision::Approve,
    )
    .await;
    assert_refused(&ran, &shown);
}

#[tokio::test]
async fn test_one_secret_named_another_inserted_sends_nothing() {
    let t = Letters::new(true, true);
    let (ran, shown) = run(
        "cat A",
        &t,
        || t.at_send(&[ID_B]),
        ActionUserDecision::Approve,
    )
    .await;
    assert_refused(&ran, &shown);
}

#[tokio::test]
async fn test_same_set_or_a_part_of_it_is_sent() {
    for inserted in [&[ID_A, ID_B][..], &[ID_A][..], &[][..]] {
        let t = Letters::new(true, true);
        let (ran, shown) = run(
            "cat AB",
            &t,
            || t.at_send(inserted),
            ActionUserDecision::Approve,
        )
        .await;
        assert_eq!(ran, vec!["cat AB".to_string()], "{inserted:?} {shown}");
    }
}

#[tokio::test]
async fn test_secrets_inserted_without_identifiers_are_refused_once_the_decision_named_some() {
    let t = Letters::new(true, false);
    let (ran, shown) = run("cat A", &t, || {}, ActionUserDecision::Approve).await;
    assert_refused(&ran, &shown);
}

#[tokio::test]
async fn test_an_edit_that_adds_a_secret_is_not_covered_by_the_original_confirmation() {
    let t = Letters::new(true, true);
    let (ran, shown) = run(
        "cat A",
        &t,
        || {},
        ActionUserDecision::EditThenApprove {
            command: "cat AB".to_string(),
            shown_preview_token: None,
        },
    )
    .await;
    assert_refused(&ran, &shown);
}

#[tokio::test]
async fn test_an_edit_that_keeps_or_drops_a_secret_is_sent() {
    let t = Letters::new(true, true);
    let (ran, shown) = run(
        "cat AB",
        &t,
        || {},
        ActionUserDecision::EditThenApprove {
            command: "cat A".to_string(),
            shown_preview_token: None,
        },
    )
    .await;
    assert_eq!(ran, vec!["cat A".to_string()], "{shown}");
}

#[tokio::test]
async fn test_a_transform_without_the_query_behaves_as_before() {
    // Default query (`None`), preparation without identifiers: the yes/no
    // confirmation is all there is.
    let t = Letters::new(false, false);
    let (ran, shown) = run("cat AB", &t, || {}, ActionUserDecision::Approve).await;
    assert_eq!(ran, vec!["cat AB".to_string()], "{shown}");
}

#[tokio::test]
async fn test_the_same_rule_holds_for_the_content_of_a_file_write() {
    for (inserted, written) in [(&[ID_A, ID_B][..], false), (&[ID_A][..], true)] {
        let t = Letters::new(true, true);
        let mut session = test_session_allowing_everything(
            propose(AiAction::WriteRemoteFile {
                path: "/tmp/f".to_string(),
                content: "token=A".to_string(),
            }),
            MockSshTransport::default(),
        );
        session.set_outgoing_transform_for_tests(Some(t.clone()));
        let sftp = MockSftpSession::new();
        session.set_sftp_for_tests(Box::new(sftp.clone())).await;
        let emitter = TestEmitter::default();
        run_decided_turn_in(
            &session,
            &emitter,
            &InMemoryProfileStore::default(),
            || t.at_send(inserted),
            ActionUserDecision::Approve,
        )
        .await;
        assert_eq!(
            sftp.file_content("/tmp/f").is_some(),
            written,
            "{inserted:?} {}",
            all_event_text(&emitter)
        );
    }
}

#[tokio::test]
async fn test_a_preparation_that_names_secrets_the_decision_did_not_is_refused() {
    // The query answers `None` (the default), the preparation names a set.
    let t = Letters::new(false, true);
    let (ran, shown) = run("cat A", &t, || {}, ActionUserDecision::Approve).await;
    assert_refused(&ran, &shown);

    let mut session = test_session_allowing_everything(
        propose(AiAction::WriteRemoteFile {
            path: "/tmp/f".to_string(),
            content: "token=A".to_string(),
        }),
        MockSshTransport::default(),
    );
    session.set_outgoing_transform_for_tests(Some(t.clone()));
    let sftp = MockSftpSession::new();
    session.set_sftp_for_tests(Box::new(sftp.clone())).await;
    run_decided_turn_in(
        &session,
        &TestEmitter::default(),
        &InMemoryProfileStore::default(),
        || {},
        ActionUserDecision::Approve,
    )
    .await;
    assert_eq!(sftp.file_content("/tmp/f"), None);
}

/// The query names `queried`; the preparation inserts one value per
/// `inserted` identifier and one value that no identifier covers if `loose`.
struct Fixed {
    queried: Option<&'static [&'static str]>,
    inserted: &'static [&'static str],
    loose: bool,
}

#[async_trait]
impl OutgoingTransform for Fixed {
    async fn prepare_outgoing(
        &self,
        _: &ServerScope,
        _: OutgoingKind,
        text: &str,
    ) -> Result<Prepared, Rejection> {
        let mut values: Vec<SecretString> = self
            .inserted
            .iter()
            .map(|id| SecretString::from(format!("hunter-{id}-value")))
            .collect();
        if self.loose {
            values.push(SecretString::from("hunter-loose-value".to_string()));
        }
        Ok(Prepared::new(text.to_string(), values).with_secret_ids(set(self.inserted)))
    }

    fn requires_confirmation(&self, _: &ServerScope, _: OutgoingKind, _: &str) -> bool {
        true
    }

    fn secret_ids(&self, _: &ServerScope, _: OutgoingKind, _: &str) -> Option<SecretIds> {
        self.queried.map(set)
    }
}

async fn run_fixed(t: Fixed) -> (Vec<String>, String) {
    let transport = MockSshTransport::default();
    let executed = transport.executed_handle();
    let mut session = test_session_allowing_everything(propose(command("cat x")), transport);
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(AllowExceptDenied)));
    session.set_outgoing_transform_for_tests(Some(Arc::new(t)));
    let emitter = TestEmitter::default();
    run_decided_turn_in(
        &session,
        &emitter,
        &InMemoryProfileStore::default(),
        || {},
        ActionUserDecision::Approve,
    )
    .await;
    let shown = all_event_text(&emitter);
    let ran = executed.lock().unwrap().clone();
    (ran, shown)
}

#[tokio::test]
async fn test_values_inserted_under_an_empty_identifier_set_are_refused() {
    let (ran, shown) = run_fixed(Fixed {
        queried: Some(&["A"]),
        inserted: &[],
        loose: true,
    })
    .await;
    assert_refused(&ran, &shown);
}

#[tokio::test]
async fn test_a_named_secret_outside_the_decision_is_refused_next_to_an_unattributed_one() {
    // The decision named no set, so only the named-outside-the-set rule can
    // refuse; the unnamed second member must not hide the named one.
    let t = ssh_manager_core::outgoing::CompositeOutgoingTransform::new(vec![
        Arc::new(Fixed {
            queried: None,
            inserted: &["B"],
            loose: false,
        }),
        Arc::new(Fixed {
            queried: None,
            inserted: &[],
            loose: true,
        }),
    ]);
    let transport = MockSshTransport::default();
    let executed = transport.executed_handle();
    let mut session = test_session_allowing_everything(propose(command("cat x")), transport);
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(AllowExceptDenied)));
    session.set_outgoing_transform_for_tests(Some(Arc::new(t)));
    let emitter = TestEmitter::default();
    run_decided_turn_in(
        &session,
        &emitter,
        &InMemoryProfileStore::default(),
        || {},
        ActionUserDecision::Approve,
    )
    .await;
    assert_refused(&executed.lock().unwrap().clone(), &all_event_text(&emitter));
}

#[tokio::test]
async fn test_a_named_secret_is_refused_under_the_yes_no_fallback() {
    // The query answers `None`; the preparation names a secret next to a loose one.
    let (ran, shown) = run_fixed(Fixed {
        queried: None,
        inserted: &["B"],
        loose: true,
    })
    .await;
    assert_refused(&ran, &shown);
}

#[tokio::test]
async fn test_a_named_secret_outside_the_decision_is_refused_for_a_file_write_next_to_an_unattributed_one(
) {
    // The decision named no set; one member names a secret, the other inserts a
    // value without naming it. Nothing may be written.
    let t = ssh_manager_core::outgoing::CompositeOutgoingTransform::new(vec![
        Arc::new(Fixed {
            queried: None,
            inserted: &["B"],
            loose: false,
        }),
        Arc::new(Fixed {
            queried: None,
            inserted: &[],
            loose: true,
        }),
    ]);
    let mut session = test_session_allowing_everything(
        propose(AiAction::WriteRemoteFile {
            path: "/tmp/f".to_string(),
            content: "token=x".to_string(),
        }),
        MockSshTransport::default(),
    );
    session.set_outgoing_transform_for_tests(Some(Arc::new(t)));
    let sftp = MockSftpSession::new();
    session.set_sftp_for_tests(Box::new(sftp.clone())).await;
    let emitter = TestEmitter::default();
    run_decided_turn_in(
        &session,
        &emitter,
        &InMemoryProfileStore::default(),
        || {},
        ActionUserDecision::Approve,
    )
    .await;
    assert_eq!(sftp.file_content("/tmp/f"), None);
    assert!(
        all_event_text(&emitter)
            .contains(crate::orchestration::outgoing::SECRET_NOT_CONFIRMED_MESSAGE),
        "{}",
        all_event_text(&emitter)
    );
}

/// Everything the user, the AI or the activity log sees for one turn.
async fn everything_shown(
    session: &Session,
    emitter: &TestEmitter,
    probe: &crate::orchestration::test_support::ActivityProbe,
) -> String {
    format!(
        "{} {:?} {:?}",
        all_event_text(emitter),
        session.ai.context.lock().await.history,
        probe.kinds()
    )
}

#[tokio::test]
async fn test_identifiers_appear_in_no_event_history_or_activity_entry() {
    // A refusal (the preparation inserts a secret the decision did not name),
    // an edit that adds a secret, and a successful send: none shows an id.
    let cases: [(&str, ActionUserDecision, bool); 3] = [
        ("cat A", ActionUserDecision::Approve, true),
        (
            "cat A",
            ActionUserDecision::EditThenApprove {
                command: "cat AB".to_string(),
                shown_preview_token: None,
            },
            false,
        ),
        ("cat A", ActionUserDecision::Approve, false),
    ];
    for (i, (text, decision, insert_other)) in cases.into_iter().enumerate() {
        let t = Letters::new(true, true);
        let transport = MockSshTransport::default();
        let executed = transport.executed_handle();
        let session = test_session_allowing_everything(propose(command(text)), transport);
        let (mut session, probe) = with_activity_probe(session);
        session.set_filter_engine_for_tests(Box::new(FilterEngine::new(AllowExceptDenied)));
        session.set_outgoing_transform_for_tests(Some(t.clone()));
        let emitter = TestEmitter::default();
        run_decided_turn_in(
            &session,
            &emitter,
            &InMemoryProfileStore::default(),
            || {
                if insert_other {
                    t.at_send(&[ID_A, ID_B]);
                }
            },
            decision,
        )
        .await;
        let shown = everything_shown(&session, &emitter, &probe).await;
        assert!(!shown.contains("zq7-secret-id"), "case {i}: {shown}");
        assert!(!shown.contains("hunter-"), "case {i}: {shown}");
        // Case 0 and 1 are refused, case 2 is sent.
        assert_eq!(executed.lock().unwrap().len(), usize::from(i == 2), "{i}");
    }
}

/// Two transforms that use the same identifier string for different secrets.
/// The first only names `x` in the query; the second names what
/// `second_queried` says and inserts `x`.
fn overlapping(second_queried: &'static [&'static str]) -> Arc<dyn OutgoingTransform> {
    Arc::new(ssh_manager_core::outgoing::CompositeOutgoingTransform::new(
        vec![
            Arc::new(Fixed {
                queried: Some(&["x"]),
                inserted: &[],
                loose: false,
            }),
            Arc::new(Fixed {
                queried: Some(second_queried),
                inserted: &["x"],
                loose: false,
            }),
        ],
    ))
}

/// Nests `t` as the second member of another composite, next to a member that
/// names `x` too.
fn nested(t: Arc<dyn OutgoingTransform>) -> Arc<dyn OutgoingTransform> {
    Arc::new(ssh_manager_core::outgoing::CompositeOutgoingTransform::new(
        vec![
            Arc::new(Fixed {
                queried: Some(&["x"]),
                inserted: &[],
                loose: false,
            }),
            t,
        ],
    ))
}

async fn run_command_with(t: Arc<dyn OutgoingTransform>) -> (Vec<String>, String) {
    let transport = MockSshTransport::default();
    let executed = transport.executed_handle();
    let mut session = test_session_allowing_everything(propose(command("cat x")), transport);
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(AllowExceptDenied)));
    session.set_outgoing_transform_for_tests(Some(t));
    let emitter = TestEmitter::default();
    run_decided_turn_in(
        &session,
        &emitter,
        &InMemoryProfileStore::default(),
        || {},
        ActionUserDecision::Approve,
    )
    .await;
    let ran = executed.lock().unwrap().clone();
    (ran, all_event_text(&emitter))
}

async fn run_file_write_with(t: Arc<dyn OutgoingTransform>) -> (bool, String) {
    let mut session = test_session_allowing_everything(
        propose(AiAction::WriteRemoteFile {
            path: "/tmp/f".to_string(),
            content: "token=x".to_string(),
        }),
        MockSshTransport::default(),
    );
    session.set_outgoing_transform_for_tests(Some(t));
    let sftp = MockSftpSession::new();
    session.set_sftp_for_tests(Box::new(sftp.clone())).await;
    let emitter = TestEmitter::default();
    run_decided_turn_in(
        &session,
        &emitter,
        &InMemoryProfileStore::default(),
        || {},
        ActionUserDecision::Approve,
    )
    .await;
    (
        sftp.file_content("/tmp/f").is_some(),
        all_event_text(&emitter),
    )
}

#[tokio::test]
async fn test_a_confirmed_identifier_of_one_transform_does_not_cover_another_ones_secret() {
    for t in [overlapping(&[]), nested(overlapping(&[]))] {
        let (ran, shown) = run_command_with(t.clone()).await;
        assert_refused(&ran, &shown);
        let (written, shown) = run_file_write_with(t).await;
        assert!(!written, "nothing may be written");
        assert!(
            shown.contains(crate::orchestration::outgoing::SECRET_NOT_CONFIRMED_MESSAGE),
            "{shown}"
        );
    }
}

#[tokio::test]
async fn test_transforms_with_overlapping_identifiers_send_their_own_confirmed_secrets() {
    for t in [overlapping(&["x"]), nested(overlapping(&["x"]))] {
        let (ran, shown) = run_command_with(t.clone()).await;
        assert_eq!(ran, ["cat x"], "{shown}");
        let (written, shown) = run_file_write_with(t).await;
        assert!(written, "{shown}");
    }
}

/// Names [`ID_A`] only for its preview: the command itself stands for no
/// secret until the path substitution is applied.
struct PreviewOnly;

#[async_trait]
impl OutgoingTransform for PreviewOnly {
    async fn prepare_outgoing(
        &self,
        _: &ServerScope,
        _: OutgoingKind,
        text: &str,
    ) -> Result<Prepared, Rejection> {
        Ok(Prepared::new(
            text.to_string(),
            vec![SecretString::from(format!("hunter-{ID_A}-value"))],
        )
        .with_secret_ids(set(&[ID_A])))
    }

    fn requires_confirmation(&self, _: &ServerScope, _: OutgoingKind, _: &str) -> bool {
        true
    }

    fn secret_ids(&self, _: &ServerScope, _: OutgoingKind, text: &str) -> Option<SecretIds> {
        Some(set(if text.contains('A') { &[ID_A] } else { &[] }))
    }

    fn filter_preview(&self, _: &ServerScope, _: OutgoingKind, text: &str) -> Option<String> {
        Some(text.replace('x', "A"))
    }
}

#[tokio::test]
async fn test_a_secret_named_only_for_the_preview_is_covered_by_the_confirmation() {
    let (ran, shown) = run_command_with(Arc::new(PreviewOnly)).await;
    assert_eq!(ran, vec!["cat x".to_string()], "{shown}");
}

/// Like [`Letters`], but with a preview that turns `x` into `A`: the
/// preparation sends the text as it is, so `cat x` inserts nothing although
/// its preview names [`ID_A`].
struct PreviewNamesMore(Arc<Letters>);

#[async_trait]
impl OutgoingTransform for PreviewNamesMore {
    async fn prepare_outgoing(
        &self,
        scope: &ServerScope,
        kind: OutgoingKind,
        text: &str,
    ) -> Result<Prepared, Rejection> {
        self.0.prepare_outgoing(scope, kind, text).await
    }

    fn requires_confirmation(&self, s: &ServerScope, k: OutgoingKind, text: &str) -> bool {
        self.0.requires_confirmation(s, k, text)
    }

    fn secret_ids(&self, s: &ServerScope, k: OutgoingKind, text: &str) -> Option<SecretIds> {
        self.0.secret_ids(s, k, text)
    }

    fn filter_preview(&self, _: &ServerScope, _: OutgoingKind, text: &str) -> Option<String> {
        Some(text.replace('x', "A"))
    }
}

#[tokio::test]
async fn test_an_edit_takes_over_no_secret_named_only_for_the_original_preview() {
    let transport = MockSshTransport::default();
    let executed = transport.executed_handle();
    let mut session = test_session_allowing_everything(propose(command("cat x")), transport);
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(AllowExceptDenied)));
    session.set_outgoing_transform_for_tests(Some(Arc::new(PreviewNamesMore(Letters::new(
        true, true,
    )))));
    let emitter = TestEmitter::default();
    run_decided_turn_in(
        &session,
        &emitter,
        &InMemoryProfileStore::default(),
        || {},
        ActionUserDecision::EditThenApprove {
            command: "cat A".to_string(),
            shown_preview_token: None,
        },
    )
    .await;
    let ran = executed.lock().unwrap().clone();
    assert_refused(&ran, &all_event_text(&emitter));
}

#[tokio::test]
async fn test_an_edit_that_swaps_the_secret_is_not_covered() {
    let t = Letters::new(true, true);
    let (ran, shown) = run(
        "cat A",
        &t,
        || {},
        ActionUserDecision::EditThenApprove {
            command: "cat B".to_string(),
            shown_preview_token: None,
        },
    )
    .await;
    assert_refused(&ran, &shown);
}

#[tokio::test]
async fn test_an_edit_may_reach_a_secret_of_the_original_text_through_its_preview() {
    let t = Letters::new(true, true);
    // The preparation of `cat x` inserts what its preview stands for.
    t.at_send(&[ID_A]);
    let transport = MockSshTransport::default();
    let executed = transport.executed_handle();
    let mut session = test_session_allowing_everything(propose(command("cat A")), transport);
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(AllowExceptDenied)));
    session.set_outgoing_transform_for_tests(Some(Arc::new(PreviewNamesMore(t))));
    let emitter = TestEmitter::default();
    run_decided_turn_in(
        &session,
        &emitter,
        &InMemoryProfileStore::default(),
        || {},
        ActionUserDecision::EditThenApprove {
            command: "cat x".to_string(),
            shown_preview_token: Some(preview_token("cat A")),
        },
    )
    .await;
    let ran = executed.lock().unwrap().clone();
    assert_eq!(
        ran,
        vec!["cat x".to_string()],
        "{}",
        all_event_text(&emitter)
    );
}
