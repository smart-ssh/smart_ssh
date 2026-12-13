use std::sync::{Arc, Mutex};

use app_logic::events::TestEmitter;
use app_logic::pending_request_notifier::{
    ActionCategory, PendingRequest, PendingRequestId, PendingRequestKind, PendingRequestNotifier,
    RequestSource,
};

use super::text::notification_body;
use super::*;

#[derive(Default)]
struct Log(Mutex<Vec<String>>);
impl Log {
    fn push(&self, s: String) {
        self.0.lock().unwrap().push(s);
    }
    fn all(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

struct FakeBackend(Arc<Log>);
impl NotificationBackend for FakeBackend {
    fn show(&self, _id: PendingRequestId, title: &str, body: &str) {
        self.0.push(format!("show:{title}|{body}"));
    }
    fn remove(&self, _id: PendingRequestId) {
        self.0.push("remove".into());
    }
    fn remove_all(&self) {
        self.0.push("remove_all".into());
    }
}
struct FakeWindow(Arc<Log>);
impl MainWindow for FakeWindow {
    fn request_attention(&self, on: bool) {
        self.0.push(format!("attention:{on}"));
    }
    fn focus(&self) {
        self.0.push("focus".into());
    }
}
struct Fixed(Arc<Mutex<NoticeSettings>>);
impl NoticeSettingsSource for Fixed {
    fn current(&self) -> NoticeSettings {
        *self.0.lock().unwrap()
    }
}

fn setup(
    foreground: bool,
) -> (
    PendingRequestNotifications,
    Arc<Log>,
    Arc<Mutex<NoticeSettings>>,
) {
    let log = Arc::new(Log::default());
    let settings = Arc::new(Mutex::new(NoticeSettings {
        notify: true,
        attention: true,
        language: NoticeLanguage::En,
    }));
    let n = PendingRequestNotifications::new(
        Box::new(FakeBackend(log.clone())),
        Box::new(FakeWindow(log.clone())),
        Box::new(Fixed(settings.clone())),
        foreground,
    );
    (n, log, settings)
}

fn request(
    kind: PendingRequestKind,
    source: RequestSource,
    tab: Option<uuid::Uuid>,
) -> PendingRequest {
    PendingRequest {
        id: uuid::Uuid::new_v4(),
        kind,
        server_name: "web-01".into(),
        source,
        tab,
    }
}

fn command() -> PendingRequestKind {
    PendingRequestKind::ActionConfirmation(ActionCategory::Command)
}

#[test]
fn background_request_notifies_and_asks_for_attention() {
    let (n, log, _) = setup(false);
    n.request_pending(request(command(), RequestSource::AiChat, None));
    assert_eq!(
        log.all(),
        vec![
            "show:Smart SSH|Approval needed: command on web-01".to_string(),
            "attention:true".to_string()
        ]
    );
}

#[test]
fn foreground_request_does_nothing() {
    let (n, log, _) = setup(true);
    let r = request(command(), RequestSource::AiChat, None);
    let id = r.id;
    n.request_pending(r);
    assert!(!log
        .all()
        .iter()
        .any(|c| c.starts_with("show") || c == "attention:true"));
    n.request_ended(id);
    assert!(!log.all().contains(&"attention:false".to_string()));
}

#[test]
fn attention_clears_on_focus_and_when_the_last_request_ends() {
    let (n, log, _) = setup(false);
    let a = request(command(), RequestSource::AiChat, None);
    let b = request(command(), RequestSource::AiChat, None);
    let (ia, ib) = (a.id, b.id);
    n.request_pending(a);
    n.request_pending(b);
    n.request_ended(ia);
    assert!(
        !log.all().contains(&"attention:false".to_string()),
        "one is still pending"
    );
    n.request_ended(ib);
    assert_eq!(
        log.all().iter().filter(|c| *c == "attention:false").count(),
        1
    );

    let c = request(command(), RequestSource::AiChat, None);
    n.request_pending(c);
    n.set_foreground(true);
    assert_eq!(
        log.all().iter().filter(|c| *c == "attention:false").count(),
        2
    );
    n.set_foreground(true);
    assert_eq!(
        log.all().iter().filter(|c| *c == "attention:false").count(),
        2,
        "only once"
    );
}

#[test]
fn each_setting_switches_only_its_own_effect() {
    let (n, log, settings) = setup(false);
    settings.lock().unwrap().notify = false;
    n.request_pending(request(command(), RequestSource::AiChat, None));
    assert_eq!(log.all(), vec!["attention:true".to_string()]);

    let (n, log, settings) = setup(false);
    settings.lock().unwrap().attention = false;
    n.request_pending(request(command(), RequestSource::AiChat, None));
    assert_eq!(log.all().len(), 1);
    assert!(log.all()[0].starts_with("show:"));
}

#[test]
fn body_never_contains_content_and_names_are_sanitized() {
    // The request type has no content field at all; the body is built from
    // kind, server and source only.
    let mut r = request(
        PendingRequestKind::ActionConfirmation(ActionCategory::Command),
        RequestSource::Mcp {
            client_name: Some("evil\nclient\u{7}\u{1b}[31m".into()),
        },
        None,
    );
    r.server_name = "web\n01".into();
    let body = notification_body(NoticeLanguage::En, &r);
    assert_eq!(
        body,
        "Approval needed: command on web01 (via MCP client 'evilclient[31m')"
    );
    assert!(!body.chars().any(|c| c.is_control()));
}

#[test]
fn text_follows_the_language_for_every_kind() {
    let kinds = [
        PendingRequestKind::Question,
        PendingRequestKind::NoteSuggestion,
        PendingRequestKind::HostKey,
        PendingRequestKind::AuthPrompt,
        PendingRequestKind::Escalation(ActionCategory::FileWrite),
    ];
    for kind in kinds {
        let r = request(kind, RequestSource::App, None);
        let en = notification_body(NoticeLanguage::En, &r);
        let de = notification_body(NoticeLanguage::De, &r);
        assert_ne!(en, de);
        assert!(en.contains("web-01") && de.contains("web-01"));
    }
    let r = request(PendingRequestKind::Question, RequestSource::AiChat, None);
    assert_eq!(
        notification_body(NoticeLanguage::En, &r),
        "Question from the AI on web-01"
    );
    assert_eq!(
        notification_body(NoticeLanguage::De, &r),
        "Frage der KI auf web-01"
    );
}

#[test]
fn activation_focuses_and_emits_the_tab_only_for_a_tab_request() {
    let (n, log, _) = setup(false);
    let tab = uuid::Uuid::new_v4();
    let with_tab = request(command(), RequestSource::AiChat, Some(tab));
    let app_wide = request(PendingRequestKind::HostKey, RequestSource::App, None);
    let (i1, i2) = (with_tab.id, app_wide.id);
    n.request_pending(with_tab);
    n.request_pending(app_wide);

    let emitter = TestEmitter::default();
    n.activate(i1, &emitter);
    let events = emitter.events.lock().unwrap().clone();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].0, "pending-request-activated");
    assert_eq!(events[0].1["sessionId"], tab.to_string());

    let emitter = TestEmitter::default();
    n.activate(i2, &emitter);
    n.activate(uuid::Uuid::new_v4(), &emitter);
    assert!(emitter.events.lock().unwrap().is_empty());
    assert_eq!(log.all().iter().filter(|c| *c == "focus").count(), 3);
}
