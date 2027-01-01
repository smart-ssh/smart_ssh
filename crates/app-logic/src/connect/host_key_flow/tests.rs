//! Tests of the host key flow (issue #835): the wait, its end event and the
//! whole decision against a recording host key store, without Tauri.

use crate::events::TestEmitter;
use uuid::Uuid;

use super::*;

/// Spec 0068, Teil 5b: ein nie beantworteter Host-Key-Dialog (Frontend
/// verloren) endet nach der Frist als Ablehnung — nie als Vertrauen —
/// und räumt seinen eigenen Eintrag ab.
#[tokio::test]
async fn test_host_key_wait_times_out_as_rejection_and_cleans_up() {
    let registry: ConfirmationRegistry<SessionId, HostKeyUserDecision> =
        ConfirmationRegistry::new();
    let session_id = Uuid::new_v4();
    let (generation, rx) = registry.register_tracked(session_id);

    let wait = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        wait_for_host_key_decision(
            &registry,
            session_id,
            generation,
            rx,
            std::time::Duration::from_millis(50),
        ),
    )
    .await
    .expect("darf nicht ewig warten");

    assert_eq!(wait, HostKeyWait::TimedOut);
    assert!(!registry.contains(&session_id));
    assert!(
        registry
            .resolve(&session_id, HostKeyUserDecision::Trust)
            .is_err(),
        "ein spätes Trust darf nach Ablauf niemanden mehr erreichen"
    );
}

/// Issue #2044: the host-key prompt keeps its one-hour limit (the action
/// confirmation waits three days).
#[tokio::test(start_paused = true)]
async fn test_issue_2044_host_key_confirmation_expires_after_one_hour() {
    use crate::orchestration::SSH_HOST_KEY_CONFIRM_TIMEOUT;

    assert_eq!(
        SSH_HOST_KEY_CONFIRM_TIMEOUT,
        std::time::Duration::from_secs(3600)
    );
    let registry: ConfirmationRegistry<SessionId, HostKeyUserDecision> =
        ConfirmationRegistry::new();
    let session_id = Uuid::new_v4();
    let (generation, rx) = registry.register_tracked(session_id);

    let wait = wait_for_host_key_decision(
        &registry,
        session_id,
        generation,
        rx,
        SSH_HOST_KEY_CONFIRM_TIMEOUT,
    );
    let start = tokio::time::Instant::now();
    assert_eq!(wait.await, HostKeyWait::TimedOut);
    assert_eq!(start.elapsed(), SSH_HOST_KEY_CONFIRM_TIMEOUT);
}

#[tokio::test]
async fn test_host_key_wait_returns_the_user_decision() {
    let registry: ConfirmationRegistry<SessionId, HostKeyUserDecision> =
        ConfirmationRegistry::new();
    let session_id = Uuid::new_v4();
    let (generation, rx) = registry.register_tracked(session_id);
    registry
        .resolve(&session_id, HostKeyUserDecision::Reject)
        .unwrap();

    let wait = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        wait_for_host_key_decision(
            &registry,
            session_id,
            generation,
            rx,
            std::time::Duration::from_secs(60),
        ),
    )
    .await
    .expect("darf nicht hängen");
    assert_eq!(wait, HostKeyWait::Decided(HostKeyUserDecision::Reject));
}

fn recorded_events(emitter: &TestEmitter) -> Vec<(String, serde_json::Value)> {
    emitter.events.lock().unwrap().clone()
}

/// Issue #37: läuft das Warten in den Timeout, meldet das Backend das
/// Ende genau dieser Abfrage (`sessionId` + `promptId`), und `connect()`
/// scheitert weiterhin mit `SSH_HOST_KEY_CONFIRM_TIMEOUT` — vertraut
/// wird nichts.
#[tokio::test]
async fn test_host_key_timeout_emits_ended_event_and_still_rejects() {
    let registry: ConfirmationRegistry<SessionId, HostKeyUserDecision> =
        ConfirmationRegistry::new();
    let emitter = TestEmitter::default();
    let session_id = Uuid::new_v4();
    let (generation, rx) = registry.register_tracked(session_id);

    let wait = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        wait_for_host_key_decision(
            &registry,
            session_id,
            generation,
            rx,
            std::time::Duration::from_millis(50),
        ),
    )
    .await
    .expect("darf nicht ewig warten");
    let result = finish_host_key_wait(
        &emitter,
        session_id,
        generation,
        wait,
        "prod-1.internal",
        2222,
    );

    let err = result.expect_err("ein Timeout darf nie zu einer Entscheidung werden");
    assert_eq!(err.code, Some("SSH_HOST_KEY_CONFIRM_TIMEOUT"));
    assert_eq!(
        recorded_events(&emitter),
        vec![(
            "host-key-verification-ended".to_string(),
            serde_json::json!({
                "sessionId": session_id,
                "promptId": generation.as_u64(),
                "reason": "timed_out",
            }),
        )]
    );
    assert!(
        registry
            .resolve(&session_id, HostKeyUserDecision::Trust)
            .is_err(),
        "ein spätes Trust darf nach Ablauf niemanden mehr erreichen"
    );
}

/// Issue #37: ein `connect()`-Retry registriert unter derselben
/// `SessionId` neu und droppt damit den Sender der alten Abfrage. Das
/// Ende-Ereignis der alten Abfrage trägt nur deren `promptId` — die neue
/// Abfrage bleibt offen und beantwortbar.
#[tokio::test]
async fn test_host_key_abandoned_wait_emits_ended_event_for_its_registration_only() {
    let registry: ConfirmationRegistry<SessionId, HostKeyUserDecision> =
        ConfirmationRegistry::new();
    let emitter = TestEmitter::default();
    let session_id = Uuid::new_v4();
    let (old_generation, old_rx) = registry.register_tracked(session_id);
    let (new_generation, new_rx) = registry.register_tracked(session_id);
    assert_ne!(old_generation.as_u64(), new_generation.as_u64());

    let wait = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        wait_for_host_key_decision(
            &registry,
            session_id,
            old_generation,
            old_rx,
            std::time::Duration::from_secs(60),
        ),
    )
    .await
    .expect("darf nicht hängen");
    assert_eq!(wait, HostKeyWait::Abandoned);
    let result = finish_host_key_wait(
        &emitter,
        session_id,
        old_generation,
        wait,
        "prod-1.internal",
        2222,
    );

    let err = result.expect_err("ein Abbruch darf nie zu einer Entscheidung werden");
    assert_eq!(err.code, Some("SSH_CONNECTION_ABANDONED"));
    assert_eq!(
        recorded_events(&emitter),
        vec![(
            "host-key-verification-ended".to_string(),
            serde_json::json!({
                "sessionId": session_id,
                "promptId": old_generation.as_u64(),
                "reason": "abandoned",
            }),
        )]
    );
    // Die neue Abfrage ist unberührt und erreicht ihren Wartenden.
    assert!(registry.contains(&session_id));
    registry
        .resolve(&session_id, HostKeyUserDecision::Reject)
        .expect("die neue Abfrage muss noch beantwortbar sein");
    assert_eq!(new_rx.await, Ok(HostKeyUserDecision::Reject));
}

/// Issue #37: auch nach einer Nutzerentscheidung kommt das
/// Ende-Ereignis; die Entscheidung selbst wird unverändert durchgereicht.
#[test]
fn test_host_key_decided_wait_emits_ended_event_and_passes_decision_through() {
    let emitter = TestEmitter::default();
    let registry: ConfirmationRegistry<SessionId, HostKeyUserDecision> =
        ConfirmationRegistry::new();
    let session_id = Uuid::new_v4();
    let (generation, _rx) = registry.register_tracked(session_id);

    let result = finish_host_key_wait(
        &emitter,
        session_id,
        generation,
        HostKeyWait::Decided(HostKeyUserDecision::Reject),
        "prod-1.internal",
        2222,
    );

    assert_eq!(result.ok(), Some(HostKeyUserDecision::Reject));
    let events = recorded_events(&emitter);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].1["reason"], "decided");
    assert_eq!(events[0].1["promptId"], generation.as_u64());
}

// ---- the whole flow (issue #835) ----

use std::sync::Mutex;

use ssh_manager_core::ssh::SshError;

const HOST: &str = "prod-1.internal";
const PORT: u16 = 2222;

/// An offered Ed25519 key in SSH wire format (length-prefixed name, data).
fn raw_key() -> Vec<u8> {
    [&[0, 0, 0, 11][..], b"ssh-ed25519", b"data"].concat()
}

/// Records every `trust` call; the stored keys never change under it, so its
/// `trust_if_unchanged` always stores.
/// `stored` is what `stored_keys` lists for every host.
#[derive(Default)]
struct RecordingStore {
    trusted: Mutex<Vec<(String, u16, Vec<u8>)>>,
    stored: Vec<ssh_manager_core::ssh::StoredHostKeyInfo>,
    /// What `restart_required` answers.
    restart_required: bool,
}

impl HostKeyStore for RecordingStore {
    fn check(&self, _host: &str, _port: u16, _key: &[u8]) -> HostKeyDecision {
        HostKeyDecision::Trusted
    }
    fn restart_required(&self) -> bool {
        self.restart_required
    }
    fn trust_if_unchanged(
        &self,
        host: &str,
        port: u16,
        key: &[u8],
        _shown: &HostKeyDecision,
    ) -> Result<TrustOutcome, SshError> {
        self.trust(host, port, key)?;
        Ok(TrustOutcome::Stored)
    }
    fn trust(&self, host: &str, port: u16, key: &[u8]) -> Result<(), SshError> {
        self.trusted
            .lock()
            .unwrap()
            .push((host.to_string(), port, key.to_vec()));
        Ok(())
    }
    fn stored_keys(
        &self,
        _host: &str,
        _port: u16,
    ) -> Vec<ssh_manager_core::ssh::StoredHostKeyInfo> {
        self.stored.clone()
    }
}

struct Fixture {
    store: RecordingStore,
    confirmations: ConfirmationRegistry<SessionId, HostKeyUserDecision>,
    sessions: SessionManager,
    emitter: TestEmitter,
    log: ConnectLog,
    session_id: SessionId,
    server_name: Option<String>,
    recorder: std::sync::Arc<crate::pending_request_notifier::RecordingPendingRequestNotifier>,
    notifier: std::sync::Arc<dyn crate::pending_request_notifier::PendingRequestNotifier>,
}

impl Fixture {
    fn new() -> Self {
        let recorder: std::sync::Arc<
            crate::pending_request_notifier::RecordingPendingRequestNotifier,
        > = std::sync::Arc::new(Default::default());
        Self {
            notifier: recorder.clone(),
            recorder,
            store: RecordingStore::default(),
            confirmations: ConfirmationRegistry::new(),
            sessions: SessionManager::new(),
            emitter: TestEmitter::default(),
            log: ConnectLog::new(),
            session_id: Uuid::new_v4(),
            server_name: None,
        }
    }

    fn has_pending_connection(&self) -> bool {
        self.sessions
            .snapshot()
            .iter()
            .any(|entry| entry.session_id == self.session_id)
    }

    async fn run(
        &self,
        interactive: bool,
        timeout: std::time::Duration,
        decision: HostKeyDecision,
        cancel: impl Future<Output = ()>,
    ) -> CommandResult<()> {
        self.run_against(&self.store, interactive, timeout, decision, cancel)
            .await
    }

    /// `run` against another store than the recording one.
    async fn run_against(
        &self,
        store: &dyn HostKeyStore,
        interactive: bool,
        timeout: std::time::Duration,
        decision: HostKeyDecision,
        cancel: impl Future<Output = ()>,
    ) -> CommandResult<()> {
        let progress = |_steps: Vec<ConnectStepSnapshot>| {};
        let ctx = HostKeyFlowContext {
            session_id: self.session_id,
            server_id: ServerId(Uuid::new_v4()),
            server_name: self.server_name.clone(),
            host_key_store: store,
            confirmations: &self.confirmations,
            sessions: &self.sessions,
            emitter: &self.emitter,
            attempt_log: &self.log,
            progress: &progress,
            interactive,
            timeout,
            pending_requests: Some(&self.notifier),
        };
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            resolve_pending_host_key(ctx, HOST.to_string(), PORT, raw_key(), decision, cancel),
        )
        .await
        .expect("the flow must not hang")
    }

    /// Answers the open prompt as soon as it is registered.
    async fn answer(&self, decision: HostKeyUserDecision) {
        while !self.confirmations.contains(&self.session_id) {
            tokio::task::yield_now().await;
        }
        assert_eq!(self.recorder.pending().len(), 1, "reported while it waits");
        assert!(
            self.recorder.ended().is_empty(),
            "nothing ended while the prompt waits"
        );
        self.confirmations
            .resolve(&self.session_id, decision)
            .expect("the prompt is open");
    }

    fn event_names(&self) -> Vec<String> {
        recorded_events(&self.emitter)
            .into_iter()
            .map(|(name, _)| name)
            .collect()
    }

    fn trusted(&self) -> Vec<(String, u16, Vec<u8>)> {
        self.store.trusted.lock().unwrap().clone()
    }
}

fn unknown() -> HostKeyDecision {
    HostKeyDecision::Unknown {
        fingerprint: "SHA256:new".to_string(),
    }
}

fn mismatch() -> HostKeyDecision {
    HostKeyDecision::Mismatch {
        expected_fingerprint: "SHA256:old".to_string(),
        actual_fingerprint: "SHA256:new".to_string(),
    }
}

const LONG: std::time::Duration = std::time::Duration::from_secs(60);

#[tokio::test]
async fn test_flow_unknown_key_trusted_stores_key_and_retries() {
    let fx = Fixture::new();
    let (result, ()) = tokio::join!(
        fx.run(true, LONG, unknown(), std::future::pending()),
        fx.answer(HostKeyUserDecision::Trust),
    );
    result.expect("Trust means retry");
    assert_eq!(fx.trusted(), vec![(HOST.to_string(), PORT, raw_key())]);
    assert_eq!(
        fx.event_names(),
        vec![
            "host-key-verification-needed",
            "host-key-verification-ended"
        ]
    );
    let events = recorded_events(&fx.emitter);
    assert_eq!(events[0].1["kind"], "unknown");
    assert_eq!(events[0].1["fingerprint"], "SHA256:new");
    assert_eq!(events[1].1["reason"], "decided");
    assert!(!fx.confirmations.contains(&fx.session_id));
    assert!(
        !fx.has_pending_connection(),
        "the pending connection entry is cleared"
    );
}

#[tokio::test]
async fn test_flow_mismatch_rejected_does_not_store_key() {
    let fx = Fixture::new();
    let (result, ()) = tokio::join!(
        fx.run(true, LONG, mismatch(), std::future::pending()),
        fx.answer(HostKeyUserDecision::Reject),
    );
    let err = result.expect_err("Reject aborts the connect");
    assert_eq!(err.code, Some("SSH_HOST_KEY_NOT_TRUSTED"));
    assert!(fx.trusted().is_empty());
    let events = recorded_events(&fx.emitter);
    assert_eq!(events[0].1["kind"], "mismatch");
    assert_eq!(events[0].1["expectedFingerprint"], "SHA256:old");
    assert_eq!(events[0].1["knownKeys"], serde_json::json!([]));
    assert_eq!(events[1].1["reason"], "decided");
    assert!(!fx.confirmations.contains(&fx.session_id));
    assert!(
        !fx.has_pending_connection(),
        "the pending connection entry is cleared"
    );
}

#[tokio::test]
async fn test_flow_abandoned_registration_never_trusts_and_cleans_up() {
    let fx = Fixture::new();
    let abandoner = async {
        while !fx.confirmations.contains(&fx.session_id) {
            tokio::task::yield_now().await;
        }
        assert!(
            fx.has_pending_connection(),
            "the flow registers the pending connection while it waits"
        );
        // Drops the sender, as an app shutdown or a re-registration does.
        fx.confirmations.cancel(&fx.session_id);
    };
    let (result, ()) = tokio::join!(
        fx.run(true, LONG, unknown(), std::future::pending()),
        abandoner
    );
    let err = result.expect_err("an abandoned wait never trusts");
    assert_eq!(err.code, Some("SSH_CONNECTION_ABANDONED"));
    assert!(fx.trusted().is_empty());
    assert!(!fx.confirmations.contains(&fx.session_id));
    assert!(
        !fx.has_pending_connection(),
        "the pending connection entry is cleared"
    );
    let events = recorded_events(&fx.emitter);
    assert_eq!(events.len(), 2);
    assert_eq!(events[1].1["reason"], "abandoned");
    assert_eq!(events[1].1["promptId"], events[0].1["promptId"]);
}

/// A changed-key prompt for a host whose stored keys all have another
/// algorithm names them; trusting it from that prompt stores the key.
#[tokio::test]
async fn test_flow_mismatch_names_stored_keys_of_other_types_and_trust_stores() {
    let mut fx = Fixture::new();
    fx.store.stored = vec![ssh_manager_core::ssh::StoredHostKeyInfo {
        algorithm: "ssh-rsa".to_string(),
        fingerprint: "SHA256:old".to_string(),
    }];
    let (result, ()) = tokio::join!(
        fx.run(true, LONG, mismatch(), std::future::pending()),
        fx.answer(HostKeyUserDecision::Trust),
    );
    result.expect("Trust means retry");
    let events = recorded_events(&fx.emitter);
    assert_eq!(events[0].1["kind"], "mismatch");
    assert_eq!(
        events[0].1["knownKeys"],
        serde_json::json!([{ "algorithm": "ssh-rsa", "fingerprint": "SHA256:old" }])
    );
    assert_eq!(fx.trusted(), vec![(HOST.to_string(), PORT, raw_key())]);
}

#[tokio::test]
async fn test_flow_timeout_is_rejection_and_emits_ended_for_its_generation() {
    let fx = Fixture::new();
    let result = fx
        .run(
            true,
            std::time::Duration::from_millis(50),
            unknown(),
            std::future::pending(),
        )
        .await;
    let err = result.expect_err("a timeout never trusts");
    assert_eq!(err.code, Some("SSH_HOST_KEY_CONFIRM_TIMEOUT"));
    assert!(fx.trusted().is_empty());
    let events = recorded_events(&fx.emitter);
    assert_eq!(events.len(), 2);
    assert_eq!(events[1].0, "host-key-verification-ended");
    assert_eq!(events[1].1["reason"], "timed_out");
    assert_eq!(events[1].1["promptId"], events[0].1["promptId"]);
    assert!(!fx.confirmations.contains(&fx.session_id));
    assert!(
        !fx.has_pending_connection(),
        "the pending connection entry is cleared"
    );
}

#[tokio::test]
async fn test_flow_cancel_while_waiting_releases_registration_and_never_trusts() {
    let fx = Fixture::new();
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let cancel = async move {
        let _ = rx.await;
    };
    let canceller = async {
        while !fx.confirmations.contains(&fx.session_id) {
            tokio::task::yield_now().await;
        }
        assert!(
            fx.has_pending_connection(),
            "the flow registers the pending connection while it waits"
        );
        tx.send(()).unwrap();
    };
    let (result, ()) = tokio::join!(fx.run(true, LONG, unknown(), cancel), canceller);
    let err = result.expect_err("cancel ends the connect");
    assert_eq!(err.code, Some("SSH_CONNECT_CANCELLED"));
    assert!(fx.trusted().is_empty());
    assert!(!fx.confirmations.contains(&fx.session_id));
    assert!(
        !fx.has_pending_connection(),
        "the pending connection entry is cleared"
    );
    let events = recorded_events(&fx.emitter);
    assert_eq!(events.len(), 2);
    assert_eq!(events[1].0, "host-key-verification-ended");
    assert_eq!(events[1].1["reason"], "abandoned");
    assert_eq!(events[1].1["promptId"], events[0].1["promptId"]);
}

#[tokio::test]
async fn test_flow_automatic_reconnect_stops_without_prompting() {
    let fx = Fixture::new();
    let result = fx.run(false, LONG, unknown(), std::future::pending()).await;
    let err = result.expect_err("an automatic attempt never trusts");
    assert_eq!(err.code, Some("SSH_HOST_KEY_NOT_TRUSTED"));
    assert!(fx.trusted().is_empty());
    assert!(fx.event_names().is_empty());
    assert!(!fx.confirmations.contains(&fx.session_id));
}

/// Issue #2036: while the store cannot show what is stored, neither the
/// "changed key" dialog nor the trust prompt appears; the connect ends with the
/// restart notice, interactive or not, and nothing is trusted.
#[tokio::test]
async fn test_flow_store_needing_a_restart_refuses_with_its_own_code() {
    for interactive in [true, false] {
        let mut fx = Fixture::new();
        fx.store.restart_required = true;
        let err = fx
            .run(interactive, LONG, mismatch(), std::future::pending())
            .await
            .expect_err("no prompt while the store is unreadable");
        assert_eq!(err.code, Some(HOST_KEYS_RESTART_REQUIRED));
        assert!(fx.trusted().is_empty());
        assert!(fx.event_names().is_empty(), "no dialog is opened");
        assert!(!fx.confirmations.contains(&fx.session_id));
    }
}

fn chain() -> Vec<(String, u16, String)> {
    vec![
        ("bastion.example".into(), 22, "bastion".into()),
        ("10.0.0.5".into(), 22, "web-01".into()),
    ]
}

/// Issue #1389: a jump host's key prompt shows the jump host's own name, not
/// the target's.
#[test]
fn test_hop_server_name_is_the_name_of_the_prompting_hop() {
    assert_eq!(
        hop_server_name(&chain(), "bastion.example", 22).as_deref(),
        Some("bastion")
    );
    assert_eq!(
        hop_server_name(&chain(), "10.0.0.5", 22).as_deref(),
        Some("web-01")
    );
    assert_eq!(hop_server_name(&chain(), "other", 22), None);
}

#[test]
fn test_hop_server_name_is_none_when_ambiguous() {
    let mut c = chain();
    c.push(("bastion.example".into(), 22, "other-entry".into()));
    assert_eq!(hop_server_name(&c, "bastion.example", 22), None);
}

/// Issue #1389: the name chosen for the prompting hop reaches the event.
#[tokio::test]
async fn test_flow_passes_the_hop_name_to_the_prompt_event() {
    let mut fx = Fixture::new();
    fx.server_name = hop_server_name(&chain(), "bastion.example", 22);
    let (result, ()) = tokio::join!(
        fx.run(true, LONG, unknown(), std::future::pending()),
        fx.answer(HostKeyUserDecision::Reject),
    );
    let _ = result;
    assert_eq!(recorded_events(&fx.emitter)[0].1["serverName"], "bastion");
}

/// Issue #1709: exactly one `request_pending` and one `request_ended` per
/// prompt, for a decision, a reject, an abandon and a timeout.
mod pending_request_reports {
    use super::*;
    use crate::pending_request_notifier::{PendingRequestKind, RequestSource};

    fn assert_reported_once(fx: &Fixture) {
        let pending = fx.recorder.pending();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].kind, PendingRequestKind::HostKey);
        assert_eq!(pending[0].source, RequestSource::App);
        assert_eq!(pending[0].tab, Some(fx.session_id));
        assert_eq!(pending[0].server_name, HOST, "falls back to the host");
        assert_eq!(fx.recorder.ended(), vec![pending[0].id]);
    }

    #[tokio::test]
    async fn test_host_key_trusted_reports_pending_and_ended_once() {
        let fx = Fixture::new();
        let (result, ()) = tokio::join!(
            fx.run(true, LONG, unknown(), std::future::pending()),
            fx.answer(HostKeyUserDecision::Trust),
        );
        result.expect("trust");
        assert_reported_once(&fx);
    }

    #[tokio::test]
    async fn test_host_key_rejected_reports_pending_and_ended_once() {
        let fx = Fixture::new();
        let (result, ()) = tokio::join!(
            fx.run(true, LONG, unknown(), std::future::pending()),
            fx.answer(HostKeyUserDecision::Reject),
        );
        result.expect_err("reject");
        assert_reported_once(&fx);
    }

    #[tokio::test]
    async fn test_host_key_timeout_reports_ended() {
        let fx = Fixture::new();
        let result = fx
            .run(
                true,
                std::time::Duration::from_millis(20),
                unknown(),
                std::future::pending(),
            )
            .await;
        result.expect_err("timeout");
        assert_reported_once(&fx);
    }

    #[tokio::test]
    async fn test_automatic_reconnect_reports_nothing() {
        let fx = Fixture::new();
        fx.run(false, LONG, unknown(), std::future::pending())
            .await
            .expect_err("no prompt");
        assert!(fx.recorder.calls().is_empty());
    }
}

/// Issue #2364: an answer carries the id of the prompt it was given for.
#[tokio::test]
async fn test_issue_2364_answer_with_the_pending_prompt_id_trusts_it() {
    let registry: ConfirmationRegistry<SessionId, HostKeyUserDecision> =
        ConfirmationRegistry::new();
    let session_id = Uuid::new_v4();
    let (generation, rx) = registry.register_tracked(session_id);

    answer_host_key_prompt(
        &registry,
        session_id,
        generation.as_u64(),
        HostKeyUserDecision::Trust,
    )
    .unwrap();

    assert_eq!(rx.await.unwrap(), HostKeyUserDecision::Trust);
}

/// Issue #2364: an answer to a replaced prompt trusts nothing and leaves
/// the newer prompt pending; that one can still be answered afterwards.
#[tokio::test]
async fn test_issue_2364_answer_to_a_replaced_prompt_is_refused_and_current_stays_answerable() {
    let registry: ConfirmationRegistry<SessionId, HostKeyUserDecision> =
        ConfirmationRegistry::new();
    let session_id = Uuid::new_v4();
    let (old, old_rx) = registry.register_tracked(session_id);
    let (current, current_rx) = registry.register_tracked(session_id);
    assert_ne!(old, current);
    // The replaced waiter ends without an answer.
    assert!(old_rx.await.is_err());

    let err = answer_host_key_prompt(
        &registry,
        session_id,
        old.as_u64(),
        HostKeyUserDecision::Trust,
    )
    .unwrap_err();
    assert_eq!(err.code, Some(HOST_KEY_PROMPT_SUPERSEDED));
    assert!(registry.contains(&session_id), "current prompt stays");

    answer_host_key_prompt(
        &registry,
        session_id,
        current.as_u64(),
        HostKeyUserDecision::Trust,
    )
    .unwrap();
    assert_eq!(current_rx.await.unwrap(), HostKeyUserDecision::Trust);
}

/// Issue #2364: with nothing pending the code stays `CONFIRMATION_NOT_PENDING`.
#[test]
fn test_issue_2364_answer_without_a_pending_prompt_keeps_its_code() {
    let registry: ConfirmationRegistry<SessionId, HostKeyUserDecision> =
        ConfirmationRegistry::new();
    let err = answer_host_key_prompt(&registry, Uuid::new_v4(), 0, HostKeyUserDecision::Trust)
        .unwrap_err();
    assert_eq!(err.code, Some("CONFIRMATION_NOT_PENDING"));
}

// ---- the stored keys change while the question is open (issue #2557) ----

use persistence_sqlite::SqliteSecurityStore;

use crate::host_key_store::DatabaseHostKeyStore;

/// Another Ed25519 key than `raw_key()`.
fn other_key() -> Vec<u8> {
    [&[0, 0, 0, 11][..], b"ssh-ed25519", b"imported"].concat()
}

/// What a backup import does to the trusted keys: it replaces them in the
/// database and then lets the running store reload.
async fn import_key(db: &SqliteSecurityStore, key: Vec<u8>) {
    db.replace_host_keys(&[(HOST.to_string(), PORT, "ssh-ed25519".to_string(), key)])
        .await
        .unwrap();
}

/// Runs a test body on a worker thread, as the connect command does. The
/// store's blocking database write must not run on the test's own thread,
/// where wake-ups of the other half of a `join!` can get lost.
async fn on_worker(body: impl Future<Output = ()> + Send + 'static) {
    tokio::time::timeout(std::time::Duration::from_secs(20), tokio::spawn(body))
        .await
        .expect("the expected prompt never appeared")
        .unwrap();
}

/// Waits for the `n`-th prompt and returns its event payload.
async fn prompt_number(fx: &Fixture, n: usize) -> serde_json::Value {
    loop {
        let prompt = recorded_events(&fx.emitter)
            .into_iter()
            .filter(|(name, _)| name == "host-key-verification-needed")
            .nth(n - 1);
        if let Some((_, payload)) = prompt {
            if fx.confirmations.contains(&fx.session_id) {
                return payload;
            }
        }
        tokio::task::yield_now().await;
    }
}

fn answer(fx: &Fixture, prompt: &serde_json::Value, decision: HostKeyUserDecision) {
    let prompt_id = prompt["promptId"].as_u64().unwrap();
    answer_host_key_prompt(&fx.confirmations, fx.session_id, prompt_id, decision).unwrap();
}

/// Spec 0100, T15: the key stored for the host is replaced while the dialog is open, before or
/// after the running store reloaded: the shown key is not stored and the user
/// is asked again with the current finding.
#[tokio::test(flavor = "multi_thread")]
async fn test_flow_replaced_key_is_not_overwritten_and_asks_again() {
    on_worker(async move {
        for reloaded in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let db = crate::test_support::security_store(dir.path()).await;
            let store = DatabaseHostKeyStore::load(db.clone()).await.unwrap();
            let fx = Fixture::new();
            let shown = store.check(HOST, PORT, &raw_key());
            let user = async {
                let first = prompt_number(&fx, 1).await;
                assert_eq!(first["kind"], "unknown");
                import_key(&db, other_key()).await;
                if reloaded {
                    store.reload().await.unwrap();
                }
                answer(&fx, &first, HostKeyUserDecision::Trust);

                let second = prompt_number(&fx, 2).await;
                assert_ne!(second["promptId"], first["promptId"], "reloaded={reloaded}");
                assert_eq!(second["kind"], "mismatch", "reloaded={reloaded}");
                assert_eq!(second["fingerprint"], first["fingerprint"]);
                assert!(second["expectedFingerprint"].is_string());
                assert_eq!(
                    db.host_keys().await.unwrap()[0].3,
                    other_key(),
                    "the shown key was not stored, reloaded={reloaded}"
                );
                answer(&fx, &second, HostKeyUserDecision::Reject);
            };
            let (result, ()) = tokio::join!(
                fx.run_against(&store, true, LONG, shown, std::future::pending()),
                user
            );

            let err = result.expect_err("the second question was rejected");
            assert_eq!(err.code, Some("SSH_HOST_KEY_NOT_TRUSTED"));
            assert_eq!(db.host_keys().await.unwrap()[0].3, other_key());
            assert_eq!(store.entries(), vec![(HOST.to_string(), PORT, other_key())]);
        }
    })
    .await;
}

/// Trusting the second question, which shows the current state, stores the key.
#[tokio::test(flavor = "multi_thread")]
async fn test_flow_trust_of_the_second_question_stores_the_key() {
    on_worker(async move {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::test_support::security_store(dir.path()).await;
        let store = DatabaseHostKeyStore::load(db.clone()).await.unwrap();
        let fx = Fixture::new();
        let shown = store.check(HOST, PORT, &raw_key());
        let user = async {
            let first = prompt_number(&fx, 1).await;
            import_key(&db, other_key()).await;
            answer(&fx, &first, HostKeyUserDecision::Trust);
            let second = prompt_number(&fx, 2).await;
            answer(&fx, &second, HostKeyUserDecision::Trust);
        };
        let (result, ()) = tokio::join!(
            fx.run_against(&store, true, LONG, shown, std::future::pending()),
            user
        );

        result.expect("the current finding was confirmed");
        assert_eq!(
            store.check(HOST, PORT, &raw_key()),
            HostKeyDecision::Trusted
        );
        assert_eq!(db.host_keys().await.unwrap()[0].3, raw_key());
    })
    .await;
}

/// A reload that fails while the question is open: nothing is stored and no
/// further question appears.
#[tokio::test(flavor = "multi_thread")]
async fn test_flow_failed_reload_while_the_question_is_open_needs_a_restart() {
    on_worker(async move {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::test_support::security_store(dir.path()).await;
        let store = DatabaseHostKeyStore::load(db.clone()).await.unwrap();
        let fx = Fixture::new();
        let shown = store.check(HOST, PORT, &raw_key());
        let user = async {
            let first = prompt_number(&fx, 1).await;
            db.break_host_key_reads_for_tests().await;
            store.reload().await.unwrap_err();
            answer(&fx, &first, HostKeyUserDecision::Trust);
        };
        let (result, ()) = tokio::join!(
            fx.run_against(&store, true, LONG, shown, std::future::pending()),
            user
        );

        let err = result.expect_err("nothing can be stored");
        assert_eq!(err.code, Some(HOST_KEYS_RESTART_REQUIRED));
        db.restore_host_key_reads_for_tests().await;
        assert!(db.host_keys().await.unwrap().is_empty());
    })
    .await;
}
