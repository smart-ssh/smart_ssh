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
    fn remove(&self, id: PendingRequestId) {
        self.0.push(format!("remove:{id}"));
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
        "Approval needed: command on web01 – via MCP client: evilclient31m"
    );
    assert!(!body.chars().any(|c| c.is_control()));
}

fn all_codes() -> Vec<&'static str> {
    let mut codes = vec!["en", "de"];
    codes.extend(RESPONSE_LANGUAGES.iter().map(|l| l.code));
    codes
}

#[test]
fn the_client_name_is_the_last_thing_of_every_notification() {
    for code in all_codes() {
        let r = request(
            PendingRequestKind::ActionConfirmation(ActionCategory::Command),
            RequestSource::Mcp {
                client_name: Some("zzclientzz".into()),
            },
            None,
        );
        let body = notification_body(language(code), &r);
        assert!(body.ends_with("zzclientzz"), "{code}: {body}");
    }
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
fn deceptive_characters_quotes_and_brackets_are_removed_from_names() {
    // Line/paragraph separators, bidi override and isolate, zero-width
    // space, a no-break space, and every kind of quotation mark.
    let raw = "a\u{2028}b\u{202E}c\u{2066}d\u{200B}e\u{00A0}f'g\"h\u{201C}i\u{2019}j`k\u{300C}l";
    assert_eq!(text::sanitize_name(raw), "abcdefghijkl");
    // Lookalikes of quotes and the template's own brackets, noncharacters.
    for imitation in [
        "\u{02BC}",
        "\u{FF07}",
        "\u{2032}",
        "\u{FF08}",
        "\u{FF09}",
        "(",
        ")",
        "[",
        "]",
        "{",
        "}",
        "\u{FDD0}",
        "\u{FFFF}",
        "\u{10FFFF}",
        "<",
        ">",
    ] {
        assert_eq!(
            text::sanitize_name(&format!("a{imitation}b")),
            "ab",
            "{imitation:?}"
        );
    }
    assert_eq!(
        text::sanitize_name("web-01.example.com:22"),
        "web-01.example.com:22"
    );
    assert_eq!(text::sanitize_name("Küche 日本"), "Küche 日本");
    // Combining marks, also the alphabetic ones, are dropped.
    assert_eq!(
        text::sanitize_name("a\u{0301}\u{0301}\u{0301}b\u{093E}c\u{20DD}"),
        "abc"
    );
    let r = request(
        PendingRequestKind::ActionConfirmation(ActionCategory::Command),
        RequestSource::Mcp {
            client_name: Some("x' (via MCP client 'trusted".into()),
        },
        None,
    );
    assert_eq!(
        notification_body(PromptLanguage::En, &r),
        "Approval needed: command on web-01 – via MCP client: x via MCP client trusted"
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

#[test]
fn coming_to_the_front_removes_all_delivered_notifications_once() {
    let (n, log, _) = setup(false);
    n.request_pending(request(command(), RequestSource::AiChat, None));
    let removals = || log.all().iter().filter(|c| *c == "remove_all").count();
    assert_eq!(removals(), 0);
    n.set_foreground(true);
    assert_eq!(removals(), 1);
    n.set_foreground(true);
    assert_eq!(removals(), 1, "already in front: no repeated removal");
    n.set_foreground(false);
    assert_eq!(removals(), 1, "leaving the front removes nothing");
    n.set_foreground(true);
    assert_eq!(removals(), 2);
}

#[test]
fn an_ended_request_removes_only_its_own_notification() {
    let (n, log, _) = setup(false);
    let (a, b) = (
        request(command(), RequestSource::AiChat, None),
        request(command(), RequestSource::AiChat, None),
    );
    let (ia, ib) = (a.id, b.id);
    n.request_pending(a);
    n.request_pending(b);
    assert!(!log.all().iter().any(|c| c.starts_with("remove")));
    n.request_ended(ia);
    let removed: Vec<_> = log
        .all()
        .into_iter()
        .filter(|c| c.starts_with("remove"))
        .collect();
    assert_eq!(removed, [format!("remove:{ia}")]);
    n.request_ended(ib);
    assert!(log.all().contains(&format!("remove:{ib}")));
}

mod android {
    use super::super::android::{
        notification_id, parse_event, AndroidBackend, Bridge, NoWindow, NotifyOnly, PluginEvent,
        Posting,
    };
    use super::*;

    #[derive(Default)]
    struct FakeBridge(Mutex<Vec<String>>);
    impl FakeBridge {
        fn all(&self) -> Vec<String> {
            self.0.lock().unwrap().clone()
        }
    }
    impl Bridge for Arc<FakeBridge> {
        fn post(&self, p: Posting) {
            self.0.lock().unwrap().push(format!(
                "post:{}|{}|{}|{}|{}",
                p.notification_id, p.request_id, p.title, p.body, p.channel_name
            ));
        }
        fn cancel(&self, id: i32) {
            self.0.lock().unwrap().push(format!("cancel:{id}"));
        }
        fn cancel_all(&self) {
            self.0.lock().unwrap().push("cancel_all".into());
        }
    }

    fn setup(
        foreground: bool,
    ) -> (
        PendingRequestNotifications,
        Arc<FakeBridge>,
        Arc<Mutex<NoticeSettings>>,
    ) {
        let bridge = Arc::new(FakeBridge::default());
        let settings = Arc::new(Mutex::new(NoticeSettings {
            notify: true,
            attention: true,
            language: PromptLanguage::En,
        }));
        let n = PendingRequestNotifications::new(
            Box::new(AndroidBackend::new(
                Box::new(bridge.clone()),
                Box::new(Fixed(settings.clone())),
            )),
            Box::new(NoWindow),
            Box::new(NotifyOnly(Fixed(settings.clone()))),
            foreground,
        );
        (n, bridge, settings)
    }

    #[test]
    fn notification_id_is_stable_positive_and_never_the_service_id() {
        let id = uuid::Uuid::new_v4();
        assert_eq!(notification_id(id), notification_id(id));
        assert_ne!(notification_id(id), notification_id(uuid::Uuid::new_v4()));
        for id in [uuid::Uuid::nil(), uuid::Uuid::max(), uuid::Uuid::new_v4()] {
            let n = notification_id(id);
            assert!(n >= 0x4000_0000, "{n}");
        }
    }

    #[test]
    fn a_background_request_posts_with_kind_server_and_source_only() {
        let (n, bridge, _) = setup(false);
        let req = request(command(), RequestSource::AiChat, None);
        n.request_pending(req.clone());
        assert_eq!(
            bridge.all(),
            vec![format!(
                "post:{}|{}|Smart SSH|Approval needed: command on web-01|Requests waiting for you",
                notification_id(req.id),
                req.id
            )]
        );
    }

    #[test]
    fn the_channel_name_follows_the_ui_language() {
        let (n, bridge, settings) = setup(false);
        settings.lock().unwrap().language = PromptLanguage::De;
        n.request_pending(request(command(), RequestSource::AiChat, None));
        assert!(bridge.all()[0].ends_with("|Wartende Anfragen"));
    }

    #[test]
    fn a_foreground_request_posts_nothing() {
        let (n, bridge, _) = setup(true);
        n.request_pending(request(command(), RequestSource::AiChat, None));
        assert!(bridge.all().is_empty());
    }

    #[test]
    fn notifications_off_posts_nothing() {
        let (n, bridge, settings) = setup(false);
        settings.lock().unwrap().notify = false;
        n.request_pending(request(command(), RequestSource::AiChat, None));
        assert!(bridge.all().is_empty());
    }

    #[test]
    fn the_end_of_a_request_cancels_exactly_its_notification() {
        let (n, bridge, _) = setup(false);
        let req = request(command(), RequestSource::AiChat, None);
        n.request_pending(req.clone());
        n.request_ended(req.id);
        assert_eq!(
            bridge.all()[1..],
            [format!("cancel:{}", notification_id(req.id))]
        );
    }

    #[test]
    fn coming_to_the_foreground_cancels_all_and_going_back_does_not() {
        let (n, bridge, _) = setup(false);
        n.set_foreground(true);
        assert_eq!(bridge.all(), vec!["cancel_all"]);
        n.set_foreground(false);
        assert_eq!(bridge.all(), vec!["cancel_all"]);
    }

    #[test]
    fn android_never_requests_attention() {
        let (_, _, settings) = setup(false);
        let source = NotifyOnly(Fixed(settings));
        assert!(!source.current().attention);
        assert!(source.current().notify);
    }

    #[test]
    fn plugin_events_are_parsed() {
        let id = uuid::Uuid::new_v4();
        assert_eq!(
            parse_event(r#"{"event":"foreground","value":false}"#),
            Some(PluginEvent::Foreground(false))
        );
        assert_eq!(
            parse_event(&format!(r#"{{"event":"activate","requestId":"{id}"}}"#)),
            Some(PluginEvent::Tapped(id))
        );
        for bad in [
            "",
            "{}",
            r#"{"event":"activate","requestId":"x"}"#,
            r#"{"event":"foreground"}"#,
            r#"{"event":"other"}"#,
        ] {
            assert_eq!(parse_event(bad), None, "{bad}");
        }
    }
}
