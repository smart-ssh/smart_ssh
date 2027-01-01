//! Issue #2554 (Spec 0066 §1): what changed while an action waited for its
//! turn (Stop, a rule, the outgoing transform's scope) is checked again right
//! before it starts.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ssh_manager_core::ai::{AiEvent, AiProvider, RedactedContext};
use ssh_manager_core::filter::{
    EffectiveScope, FilterEngine, Pattern, PolicyRules, PolicyStore, Rule, RuleAction, RuleId,
    RuleOrigin, Scope,
};
use ssh_manager_core::outgoing::{
    OutgoingKind, OutgoingTransform, Prepared, Rejection, ServerScope,
};
use ssh_manager_core::profiles::{Group, GroupId};
use ssh_manager_core::ssh::mock::MockSftpSession;
use tokio::sync::Notify;

use crate::events::TestEmitter;

use super::super::test_support::*;
use super::tests_sudo_backup::lstat_backup_and_sibling;
use super::*;

const CMD: &str = "ls -la";
const PATH: &str = "/etc/app.conf";
type Events = Vec<(String, serde_json::Value)>;

/// The rules as the user edits them while an action waits.
#[derive(Clone)]
struct SharedRules(Arc<Mutex<Vec<Rule>>>);

#[async_trait]
impl PolicyStore for SharedRules {
    async fn rules_for(&self, _scope: &EffectiveScope) -> PolicyRules {
        PolicyRules::complete(self.0.lock().unwrap().clone())
    }
}

fn rule(id: &str, action: RuleAction) -> Rule {
    Rule {
        id: RuleId(id.to_string()),
        pattern: Pattern::Glob("**".to_string()),
        action,
        scope: Scope::Global,
        priority: 0,
        origin: RuleOrigin::User,
    }
}

/// Sends every text unchanged; registering it binds the send to the scope.
/// With a suffix, its filter preview is the text plus that suffix.
struct Unchanged(Option<&'static str>);

#[async_trait]
impl OutgoingTransform for Unchanged {
    async fn prepare_outgoing(
        &self,
        _scope: &ServerScope,
        _kind: OutgoingKind,
        text: &str,
    ) -> Result<Prepared, Rejection> {
        Ok(Prepared::new(text.to_string(), Vec::new()))
    }

    fn filter_preview(&self, _: &ServerScope, _: OutgoingKind, text: &str) -> Option<String> {
        self.0.map(|suffix| format!("{text} {suffix}"))
    }
}

/// A harmless second opinion that answers only once the test releases it.
struct GatedOpinion {
    entered: Arc<Notify>,
    release: Arc<Notify>,
}

impl AiProvider for GatedOpinion {
    fn send(
        &self,
        _context: RedactedContext,
    ) -> std::pin::Pin<Box<dyn futures::Stream<Item = AiEvent> + Send>> {
        let entered = self.entered.clone();
        let release = self.release.clone();
        Box::pin(futures::stream::once(async move {
            entered.notify_one();
            release.notified().await;
            AiEvent::TextDelta("yellow: harmless".to_string())
        }))
    }
}

/// Where the run waits while the change happens.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Wait {
    SecondOpinion,
    /// The session's command slot.
    Slot,
    /// The transport lock.
    Lock,
    SftpLock,
    /// The SFTP lock again, between the size check and the read.
    BetweenStatAndRead,
}

const COMMAND_WAITS: [Wait; 3] = [Wait::SecondOpinion, Wait::Slot, Wait::Lock];
const READ_WAITS: [Wait; 3] = [
    Wait::SecondOpinion,
    Wait::SftpLock,
    Wait::BetweenStatAndRead,
];

#[derive(Debug, Clone, Copy, PartialEq)]
enum Change {
    Nothing,
    Stop,
    AddDeny,
    DeleteAllow,
    /// The server moves to another group: same tags, another transform scope.
    MoveGroup,
    StopAndMoveGroup,
}

struct Env {
    session: Session,
    store: InMemoryProfileStore,
    rules: SharedRules,
    other_group: GroupId,
    sftp: MockSftpSession,
    executed: Arc<Mutex<Vec<String>>>,
    emitter: TestEmitter,
    confirmations: ConfirmationRegistry<ActionId, ActionUserDecision>,
}

fn group(name: &str) -> Group {
    Group {
        id: GroupId(Uuid::new_v4()),
        name: name.to_string(),
        parent_id: None,
        notes: String::new(),
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
    }
}

impl Env {
    async fn new(sftp: MockSftpSession) -> Self {
        Self::with_transport(sftp, MockSshTransport::default()).await
    }

    async fn with_transport(sftp: MockSftpSession, transport: MockSshTransport) -> Self {
        let (first, second) = (group("first"), group("second"));
        let server = ssh_manager_core::testing::ServerBuilder::new()
            .group_id(Some(first.id))
            .build();
        let id = server.id;
        let other_group = second.id;
        let store = InMemoryProfileStore::default().with_server(server);
        store.create_group(&first).await.unwrap();
        store.create_group(&second).await.unwrap();
        let transport = transport.with_response(CMD, output("ok"));
        let executed = transport.executed_handle();
        let mut session = test_session(vec![AiEvent::Done], transport);
        session.set_server_id_for_tests(id);
        let rules = SharedRules(Arc::new(Mutex::new(vec![rule("allow", RuleAction::Allow)])));
        session.set_filter_engine_for_tests(Box::new(FilterEngine::new(rules.clone())));
        session.set_outgoing_transform_for_tests(Some(Arc::new(Unchanged(None))));
        session.set_sftp_for_tests(Box::new(sftp.clone())).await;
        Self {
            session,
            store,
            rules,
            other_group,
            sftp,
            executed,
            emitter: TestEmitter::default(),
            confirmations: ConfirmationRegistry::new(),
        }
    }

    async fn apply(&self, change: Change) {
        match change {
            Change::Nothing => {}
            Change::Stop => self.session.request_auto_continue_stop(),
            Change::AddDeny => self
                .rules
                .0
                .lock()
                .unwrap()
                .push(rule("deny", RuleAction::Deny)),
            Change::DeleteAllow => self.rules.0.lock().unwrap().clear(),
            Change::MoveGroup => self.move_group().await,
            Change::StopAndMoveGroup => {
                self.session.request_auto_continue_stop();
                self.move_group().await;
            }
        }
    }

    async fn move_group(&self) {
        let mut server = self
            .store
            .get_server(&self.session.server_id)
            .await
            .unwrap();
        server.group_id = Some(self.other_group);
        self.store.update_server(&server).await.unwrap();
    }

    fn events(&self) -> Events {
        self.emitter.events.lock().unwrap().clone()
    }

    fn payload(&self, name: &str) -> Option<serde_json::Value> {
        self.events()
            .into_iter()
            .find(|(n, _)| n == name)
            .map(|(_, p)| p)
    }

    fn sent(&self) -> usize {
        self.executed.lock().unwrap().len()
    }

    async fn until(&self, mut done: impl FnMut() -> bool) {
        while !done() {
            tokio::task::yield_now().await;
        }
    }

    /// Lets the run reach the lock it has to wait for (single-threaded test
    /// runtime).
    async fn settle(&self) {
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
    }

    /// Answers the card with `decision`.
    async fn answer(&self, event: &str, decision: ActionUserDecision) {
        self.until(|| self.payload(event).is_some()).await;
        let id = self.payload(event).unwrap()["actionId"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        self.until(|| self.confirmations.resolve(&id, decision.clone()).is_ok())
            .await;
    }

    /// Proposes `action` as an automatic one, applies `change` while it waits
    /// at `wait`, and answers a confirmation the change leads to with `click`.
    async fn run_auto(
        &mut self,
        action: AiAction,
        wait: Wait,
        change: Change,
        click: ActionUserDecision,
    ) {
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        if wait == Wait::SecondOpinion {
            self.session
                .set_risk_second_opinion_provider_for_tests(Some(Box::new(GatedOpinion {
                    entered: entered.clone(),
                    release: release.clone(),
                })));
            self.session
                .set_risk_second_opinion_budget_for_tests(Some(Arc::new(
                    ai_providers::ProviderBudgetGuard::new(),
                )));
        }
        let env = &*self;
        let slot = match wait {
            Wait::Slot => env.session.transport.begin_command(Uuid::new_v4()).await,
            _ => None,
        };
        let transport = match wait {
            Wait::Lock => Some(env.session.transport.lock().await),
            _ => None,
        };
        let sftp = match wait {
            Wait::SftpLock | Wait::BetweenStatAndRead => Some(env.session.lock_sftp().await),
            _ => None,
        };
        let done = std::sync::atomic::AtomicBool::new(false);
        let handled = async {
            handle_action_proposed(
                &env.session,
                Uuid::new_v4(),
                action,
                &env.emitter,
                &NoApprovalObserver,
                &env.store,
                &env.confirmations,
                ActionOrigin::Internal,
                test_fresh_rejection_flag(),
            )
            .await;
            done.store(true, std::sync::atomic::Ordering::SeqCst);
        };
        let driver = async {
            if wait == Wait::SecondOpinion {
                entered.notified().await;
            } else {
                env.until(|| env.payload("chat-action-proposed").is_some())
                    .await;
                env.settle().await;
            }
            let mut sftp = sftp;
            if wait == Wait::BetweenStatAndRead {
                // The lock is fair: queued behind the run, it is ours again
                // after each of the run's own turns. Hand it on until the size
                // check has happened, so the run waits for the read.
                while env.sftp.calls().is_empty() {
                    env.settle().await;
                    let mut next = Box::pin(env.session.lock_sftp());
                    assert!(futures::poll!(&mut next).is_pending());
                    drop(sftp.take());
                    sftp = Some(next.await);
                }
                assert_eq!(env.sftp.calls(), [format!("stat {PATH}")]);
                env.settle().await;
            }
            assert_eq!(env.sent(), 0, "{wait:?}: the run must still wait");
            assert!(env.payload("chat-action-result").is_none(), "{wait:?}");
            env.apply(change).await;
            release.notify_one();
            drop((slot, transport, sftp));
            let asks = || {
                env.payload("action-decision-escalated")
                    .is_some_and(|p| p["denied"] == false)
            };
            env.until(|| asks() || done.load(std::sync::atomic::Ordering::SeqCst))
                .await;
            if asks() {
                env.answer("action-decision-escalated", click).await;
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            tokio::join!(handled, driver)
        })
        .await
        .unwrap_or_else(|_| panic!("{wait:?} {change:?} must finish: {:?}", env.events()));
    }

    /// Proposes `action`, confirms it by hand and applies `change` while the
    /// confirmed run waits for the lock `wait` (`Lock` or `SftpLock`).
    async fn run_confirmed(&self, action: AiAction, wait: Wait, change: Change) {
        self.rules.0.lock().unwrap().clear();
        let handled = handle_action_proposed(
            &self.session,
            Uuid::new_v4(),
            action,
            &self.emitter,
            &NoApprovalObserver,
            &self.store,
            &self.confirmations,
            ActionOrigin::Internal,
            test_fresh_rejection_flag(),
        );
        let driver = async {
            self.until(|| self.payload("chat-action-proposed").is_some())
                .await;
            let transport = match wait {
                Wait::Lock => Some(self.session.transport.lock().await),
                _ => None,
            };
            let sftp = match wait {
                Wait::SftpLock => Some(self.session.lock_sftp().await),
                _ => None,
            };
            self.answer("chat-action-proposed", ActionUserDecision::Approve)
                .await;
            self.settle().await;
            self.apply(change).await;
            drop((transport, sftp));
        };
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            tokio::join!(handled, driver)
        })
        .await
        .unwrap_or_else(|_| panic!("{change:?} must finish: {:?}", self.events()));
    }
}

fn command() -> AiAction {
    AiAction::SuggestCommand {
        command: CMD.to_string(),
    }
}

fn read() -> AiAction {
    AiAction::ReadRemoteFile {
        path: PATH.to_string(),
    }
}

fn write() -> AiAction {
    AiAction::WriteRemoteFile {
        path: PATH.to_string(),
        content: "new".to_string(),
    }
}

fn file() -> MockSftpSession {
    MockSftpSession::new().with_file(PATH, b"old".to_vec())
}

/// Runs the command and the file read through each of their waits.
async fn run_every_wait(change: Change, click: ActionUserDecision) -> Vec<(Wait, bool, Env)> {
    let mut runs = Vec::new();
    for (is_read, waits) in [(false, &COMMAND_WAITS[..]), (true, &READ_WAITS[..])] {
        for &wait in waits {
            let mut env = Env::new(file()).await;
            let action = if is_read { read() } else { command() };
            Box::pin(env.run_auto(action, wait, change, click.clone())).await;
            runs.push((wait, is_read, env));
        }
    }
    runs
}

/// Nothing of the action reached the server.
fn assert_not_started(env: &Env, what: &str) {
    assert_eq!(env.sent(), 0, "{what}: {:?}", env.events());
    let calls = env.sftp.calls();
    // A read halted after its size check has only that behind it.
    assert!(
        calls.iter().all(|c| c.starts_with("stat ")),
        "{what}: {calls:?}"
    );
}

#[tokio::test]
async fn test_stop_during_each_wait_keeps_the_action_from_starting() {
    for (wait, is_read, env) in run_every_wait(Change::Stop, ActionUserDecision::Approve).await {
        let what = format!("{wait:?} read={is_read}");
        assert_not_started(&env, &what);
        let result = env.payload("chat-action-result").expect("reported");
        assert_eq!(result["result"]["cancelled"], true, "{what}");
        assert!(env.payload("action-decision-escalated").is_none(), "{what}");
    }
}

#[tokio::test]
async fn test_deny_rule_added_during_each_wait_blocks_the_action() {
    for (wait, is_read, env) in run_every_wait(Change::AddDeny, ActionUserDecision::Approve).await {
        let what = format!("{wait:?} read={is_read}");
        assert_not_started(&env, &what);
        let blocked = env.payload("action-decision-escalated").expect("card");
        assert_eq!(blocked["denied"], true, "{what}");
        assert_eq!(blocked["code"], "FILTER_RULE_DENY", "{what}");
        assert!(env.payload("chat-action-result").is_none(), "{what}");
    }
}

#[tokio::test]
async fn test_allow_rule_deleted_during_each_wait_asks_instead_of_running() {
    for (wait, is_read, env) in run_every_wait(Change::DeleteAllow, ActionUserDecision::Deny).await
    {
        let what = format!("{wait:?} read={is_read}");
        assert_not_started(&env, &what);
        let asked = env.payload("action-decision-escalated").expect("card");
        assert_eq!(asked["denied"], false, "{what}");
        assert_eq!(asked["code"], "FILTER_NO_RULE_MATCHED", "{what}");
    }
}

#[tokio::test]
async fn test_action_runs_after_the_user_confirms_the_changed_rules() {
    for (wait, is_read, env) in
        run_every_wait(Change::DeleteAllow, ActionUserDecision::Approve).await
    {
        let what = format!("{wait:?} read={is_read}");
        assert!(env.payload("chat-action-result").is_some(), "{what}");
        assert_eq!(env.sent(), usize::from(!is_read), "{what}");
    }
}

#[tokio::test]
async fn test_unchanged_action_runs_once_after_each_wait() {
    for (wait, is_read, env) in run_every_wait(Change::Nothing, ActionUserDecision::Deny).await {
        let what = format!("{wait:?} read={is_read}");
        assert!(env.payload("action-decision-escalated").is_none(), "{what}");
        assert_eq!(env.sent(), usize::from(!is_read), "{what}");
        let reads = env
            .sftp
            .calls()
            .iter()
            .filter(|c| c.starts_with("read"))
            .count();
        assert_eq!(reads, usize::from(is_read), "{what}");
        let results = env
            .events()
            .iter()
            .filter(|(n, _)| n == "chat-action-result")
            .count();
        assert_eq!(results, 1, "{what}");
    }
}

/// A file read is not transformed, so a move leaves it alone; its server scope
/// are the tags (`tests_server_tags`).
#[tokio::test]
async fn test_scope_change_during_the_wait_sends_no_command() {
    for wait in COMMAND_WAITS {
        let mut env = Env::new(file()).await;
        Box::pin(env.run_auto(
            command(),
            wait,
            Change::MoveGroup,
            ActionUserDecision::Approve,
        ))
        .await;
        assert_eq!(env.sent(), 0, "{wait:?}: {:?}", env.events());
        let error = env.payload("chat-error").expect("reported");
        assert_eq!(
            error["message"],
            crate::orchestration::outgoing::PREVIEW_CHANGED_MESSAGE,
            "{wait:?}"
        );
    }
}

#[tokio::test]
async fn test_command_confirmed_by_hand_ignores_stop_and_rule_changes() {
    for change in [Change::Stop, Change::AddDeny, Change::Nothing] {
        let env = Env::new(file()).await;
        Box::pin(env.run_confirmed(command(), Wait::Lock, change)).await;
        assert_eq!(env.sent(), 1, "{change:?}: {:?}", env.events());
    }
}

#[tokio::test]
async fn test_scope_change_after_the_confirmation_sends_no_command() {
    let env = Env::new(file()).await;
    Box::pin(env.run_confirmed(command(), Wait::Lock, Change::MoveGroup)).await;
    assert_eq!(env.sent(), 0, "{:?}", env.events());
    assert!(env.payload("chat-error").is_some());
}

/// A write never starts by itself, so Stop and rule changes leave the
/// confirmed one alone.
#[tokio::test]
async fn test_confirmed_write_ignores_stop_and_rule_changes() {
    for change in [Change::Stop, Change::AddDeny, Change::Nothing] {
        let env = Env::new(file()).await;
        Box::pin(env.run_confirmed(write(), Wait::SftpLock, change)).await;
        assert_eq!(
            env.sftp.file_content(PATH),
            Some(b"new".to_vec()),
            "{change:?}: {:?}",
            env.events()
        );
    }
}

#[tokio::test]
async fn test_scope_change_during_the_wait_writes_nothing() {
    let env = Env::new(file()).await;
    Box::pin(env.run_confirmed(write(), Wait::SftpLock, Change::MoveGroup)).await;
    let calls = env.sftp.calls();
    // The card's preview read the file; nothing else touched the server.
    assert!(
        calls.iter().all(|c| c.starts_with("read_file_capped")),
        "{calls:?}"
    );
    assert!(env.payload("chat-error").is_some());
}

/// The scope changes after the size check: the content is compared again
/// right before it is written.
#[tokio::test]
async fn test_scope_change_between_stat_and_write_writes_nothing() {
    let env = Env::new(MockSftpSession::new()).await;
    let (store, id, other) = (Arc::new(env.store), env.session.server_id, env.other_group);
    let hooked = store.clone();
    let sftp = file().with_on_stat(move || {
        let mut server = futures::executor::block_on(hooked.get_server(&id)).unwrap();
        server.group_id = Some(other);
        futures::executor::block_on(hooked.update_server(&server)).unwrap();
    });
    env.session.set_sftp_for_tests(Box::new(sftp.clone())).await;
    env.rules.0.lock().unwrap().clear();
    let handled = handle_action_proposed(
        &env.session,
        Uuid::new_v4(),
        write(),
        &env.emitter,
        &NoApprovalObserver,
        store.as_ref(),
        &env.confirmations,
        ActionOrigin::Internal,
        test_fresh_rejection_flag(),
    );
    let click = async {
        loop {
            let id = env
                .emitter
                .events
                .lock()
                .unwrap()
                .iter()
                .find(|(n, _)| n == "chat-action-proposed")
                .map(|(_, p)| p["actionId"].as_str().unwrap().parse().unwrap());
            if let Some(id) = id {
                if env
                    .confirmations
                    .resolve(&id, ActionUserDecision::Approve)
                    .is_ok()
                {
                    return;
                }
            }
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        tokio::join!(handled, click)
    })
    .await
    .expect("must finish");
    assert_eq!(sftp.file_content(PATH), Some(b"old".to_vec()));
    assert!(
        sftp.calls().iter().all(|c| !c.starts_with("write_file ")),
        "{:?}",
        sftp.calls()
    );
}

/// The sudo fallback waits for the transport lock before `install`.
#[tokio::test]
async fn test_scope_change_before_the_sudo_install_installs_nothing() {
    let mut env = Env::new(MockSftpSession::new().with_permission_denied(PATH)).await;
    env.session
        .set_sudo_password_for_tests(Some(secrecy::SecretString::from("pw".to_string())));
    env.rules.0.lock().unwrap().clear();
    let env = env;
    let handled = handle_action_proposed(
        &env.session,
        Uuid::new_v4(),
        write(),
        &env.emitter,
        &NoApprovalObserver,
        &env.store,
        &env.confirmations,
        ActionOrigin::Internal,
        test_fresh_rejection_flag(),
    );
    let driver = async {
        env.until(|| env.payload("chat-action-proposed").is_some())
            .await;
        let transport = env.session.transport.lock().await;
        env.answer("chat-action-proposed", ActionUserDecision::Approve)
            .await;
        env.until(|| {
            env.sftp
                .calls()
                .iter()
                .any(|c| c.starts_with("write_file .smartssh-tmp-"))
        })
        .await;
        env.settle().await;
        env.apply(Change::MoveGroup).await;
        drop(transport);
    };
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        tokio::join!(handled, driver)
    })
    .await
    .unwrap_or_else(|_| panic!("must finish: {:?}", env.events()));
    assert_eq!(env.sent(), 0, "{:?}", env.executed.lock().unwrap());
    assert!(env.payload("chat-error").is_some());
}

/// The sudo fallback of an existing file backs it up first; the content is
/// compared again before it goes into the temporary file.
#[tokio::test]
async fn test_scope_change_during_the_sudo_backup_sends_no_content() {
    // Answers for the privileged backup, as in `tests_sudo_backup`.
    let mut transport = MockSshTransport::default();
    for step in ["sh -c '\\''ulimit -f ", "rm -f -- ", "ln -n -- "] {
        transport = transport.with_prefix_response(
            format!("/bin/sh -c 'smart_ssh_run() {{ sudo -S {step}"),
            output(""),
        );
    }
    let sftp = lstat_backup_and_sibling(
        file().with_permission_denied(PATH),
        PATH,
        Some(|e| e),
        |e| e,
    );
    let mut env = Env::with_transport(sftp, transport).await;
    env.session
        .set_sudo_password_for_tests(Some(secrecy::SecretString::from("pw".to_string())));
    env.rules.0.lock().unwrap().clear();
    let env = env;
    let handled = handle_action_proposed(
        &env.session,
        Uuid::new_v4(),
        write(),
        &env.emitter,
        &NoApprovalObserver,
        &env.store,
        &env.confirmations,
        ActionOrigin::Internal,
        test_fresh_rejection_flag(),
    );
    let driver = async {
        env.until(|| env.payload("chat-action-proposed").is_some())
            .await;
        let transport = env.session.transport.lock().await;
        env.answer("chat-action-proposed", ActionUserDecision::Approve)
            .await;
        env.until(|| {
            env.sftp
                .calls()
                .iter()
                .any(|c| c == &format!("write_file {PATH}"))
        })
        .await;
        env.settle().await;
        env.apply(Change::MoveGroup).await;
        drop(transport);
    };
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        tokio::join!(handled, driver)
    })
    .await
    .unwrap_or_else(|_| panic!("must finish: {:?}", env.events()));
    assert!(env.sent() > 0, "the privileged backup ran");
    assert!(
        env.sftp
            .calls()
            .iter()
            .all(|c| !c.starts_with("write_file .smartssh-tmp-")),
        "{:?}",
        env.sftp.calls()
    );
    assert_eq!(
        env.payload("chat-error").expect("reported")["message"],
        crate::orchestration::outgoing::PREVIEW_CHANGED_MESSAGE
    );
}

/// The preview of the outgoing transform is judged again too.
#[tokio::test]
async fn test_deny_rule_for_the_preview_added_during_the_wait_blocks_the_command() {
    let mut env = Env::new(file()).await;
    env.session
        .set_outgoing_transform_for_tests(Some(Arc::new(Unchanged(Some("--marker")))));
    let rules = env.rules.clone();
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    env.session
        .set_risk_second_opinion_provider_for_tests(Some(Box::new(GatedOpinion {
            entered: entered.clone(),
            release: release.clone(),
        })));
    env.session
        .set_risk_second_opinion_budget_for_tests(Some(Arc::new(
            ai_providers::ProviderBudgetGuard::new(),
        )));
    let handled = handle_action_proposed(
        &env.session,
        Uuid::new_v4(),
        command(),
        &env.emitter,
        &NoApprovalObserver,
        &env.store,
        &env.confirmations,
        ActionOrigin::Internal,
        test_fresh_rejection_flag(),
    );
    let driver = async {
        entered.notified().await;
        let mut deny = rule("deny-preview", RuleAction::Deny);
        deny.pattern = Pattern::Glob("*--marker".to_string());
        rules.0.lock().unwrap().push(deny);
        release.notify_one();
    };
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        tokio::join!(handled, driver)
    })
    .await
    .unwrap_or_else(|_| panic!("must finish: {:?}", env.events()));
    assert_eq!(env.sent(), 0, "{:?}", env.events());
    let blocked = env.payload("action-decision-escalated").expect("card");
    assert_eq!(blocked["denied"], true);
}

/// A stopped command is reported as stopped, whatever else changed.
#[tokio::test]
async fn test_stop_wins_over_a_scope_change() {
    for wait in [Wait::Slot, Wait::Lock] {
        let mut env = Env::new(file()).await;
        Box::pin(env.run_auto(
            command(),
            wait,
            Change::StopAndMoveGroup,
            ActionUserDecision::Approve,
        ))
        .await;
        assert_eq!(env.sent(), 0, "{wait:?}");
        let result = env.payload("chat-action-result").expect("reported");
        assert_eq!(result["result"]["cancelled"], true, "{wait:?}");
        assert!(env.payload("chat-error").is_none(), "{wait:?}");
    }
}
