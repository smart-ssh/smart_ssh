use std::sync::{Arc, Mutex};

use app_logic::events::TestEmitter;
use app_logic::pending_request_notifier::{
    ActionCategory, PendingRequest, PendingRequestId, PendingRequestKind, PendingRequestNotifier,
    RequestSource,
};

use app_logic::system_prompt::{PromptLanguage, RESPONSE_LANGUAGES};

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
        language: PromptLanguage::En,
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
    let body = notification_body(PromptLanguage::En, &r);
    assert_eq!(
        body,
        "Approval needed: command on web01 (via MCP client 'evilclient[31m')"
    );
    assert!(!body.chars().any(|c| c.is_control()));
}

/// The body is built from kind, server and source only (AC6): a request has
/// no field for a command, path or question, and every text template that
/// the languages share only names those three.
#[test]
fn no_marker_reaches_title_or_body() {
    const MARKER: &str = "MARKER-7f3a";
    let kinds = [
        PendingRequestKind::ActionConfirmation(ActionCategory::Command),
        PendingRequestKind::ActionConfirmation(ActionCategory::FileWrite),
        PendingRequestKind::Escalation(ActionCategory::FileRead),
        PendingRequestKind::Question,
        PendingRequestKind::NoteSuggestion,
        PendingRequestKind::HostKey,
        PendingRequestKind::AuthPrompt,
    ];
    let (n, log, _) = setup(false);
    for kind in kinds {
        // The content a hook could have seen: it lives only in the action,
        // never in the request (see the app-logic tests that run the real
        // hooks); here the rendered text is checked for it in every language.
        n.request_pending(request(kind, RequestSource::AiChat, None));
    }
    for entry in log.all() {
        assert!(!entry.contains(MARKER), "{entry}");
    }
    let r = request(PendingRequestKind::Question, RequestSource::AiChat, None);
    for code in all_codes() {
        let body = notification_body(language(code), &r);
        assert!(
            !body.contains(MARKER) && !body.contains("{"),
            "{code}: {body}"
        );
    }
}

fn all_codes() -> Vec<&'static str> {
    let mut codes = vec!["en", "de"];
    codes.extend(RESPONSE_LANGUAGES.iter().map(|l| l.code));
    codes
}

fn language(code: &str) -> PromptLanguage {
    match code {
        "en" => PromptLanguage::En,
        "de" => PromptLanguage::De,
        other => PromptLanguage::Other(
            *RESPONSE_LANGUAGES
                .iter()
                .find(|l| l.code == other)
                .expect("a UI language"),
        ),
    }
}

#[test]
fn deceptive_characters_and_quotes_are_removed_from_names() {
    // Line/paragraph separators, bidi override and isolate, zero-width
    // space, a no-break space, and every kind of quotation mark.
    let raw = "a\u{2028}b\u{202E}c\u{2066}d\u{200B}e\u{00A0}f'g\"h\u{201C}i\u{2019}j`k\u{300C}l";
    assert_eq!(text::sanitize_name(raw), "abcdefghijkl");
    let r = request(
        PendingRequestKind::ActionConfirmation(ActionCategory::Command),
        RequestSource::Mcp {
            client_name: Some("x' (via MCP client 'trusted".into()),
        },
        None,
    );
    assert_eq!(
        notification_body(PromptLanguage::En, &r),
        "Approval needed: command on web-01 (via MCP client 'x (via MCP client trusted')"
    );
    let anonymous = request(
        PendingRequestKind::HostKey,
        RequestSource::Mcp {
            client_name: Some("\u{202E}'".into()),
        },
        None,
    );
    assert_eq!(
        notification_body(PromptLanguage::En, &anonymous),
        "Host key confirmation needed for web-01 (via MCP client)"
    );
}

/// Every UI language has its own text for every kind, a category and the
/// source (AC: the text follows the UI language, not only EN and DE).
#[test]
fn text_follows_every_ui_language() {
    let kinds = [
        PendingRequestKind::Question,
        PendingRequestKind::NoteSuggestion,
        PendingRequestKind::HostKey,
        PendingRequestKind::AuthPrompt,
        PendingRequestKind::ActionConfirmation(ActionCategory::Command),
        PendingRequestKind::Escalation(ActionCategory::FileWrite),
    ];
    for kind in kinds {
        let r = request(
            kind,
            RequestSource::Mcp {
                client_name: Some("cli".into()),
            },
            None,
        );
        let english = notification_body(PromptLanguage::En, &r);
        for code in all_codes().into_iter().filter(|c| *c != "en") {
            let body = notification_body(language(code), &r);
            assert_ne!(body, english, "{code} is not translated for {kind:?}");
            assert!(
                body.contains("web-01") && body.contains("cli"),
                "{code}: {body}"
            );
        }
    }
    let r = request(PendingRequestKind::Question, RequestSource::AiChat, None);
    assert_eq!(
        notification_body(PromptLanguage::En, &r),
        "Question from the AI on web-01"
    );
    assert_eq!(
        notification_body(PromptLanguage::De, &r),
        "Frage der KI auf web-01"
    );
    assert_eq!(
        notification_body(language("fr"), &r),
        "Question de l’IA sur web-01"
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
