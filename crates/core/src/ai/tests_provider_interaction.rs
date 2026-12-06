//! Issue #1639: provider activity and confirmation sanitising, and that
//! activity is never part of what is sent to a model.

use super::*;

const SECRET: &str = "AKIAABCDEFGHIJKLMNOP";

fn opt(id: &str) -> ConfirmationOption {
    ConfirmationOption {
        id: id.into(),
        label: "Allow".into(),
        kind: ConfirmationOptionKind::AllowOnce,
    }
}

fn confirmation(request_id: &str, options: Vec<ConfirmationOption>) -> ProviderConfirmation {
    ProviderConfirmation {
        request_id: request_id.into(),
        title: "t".into(),
        detail: None,
        options,
    }
}

#[test]
fn confirmation_well_formedness() {
    assert!(confirmation("r", vec![opt("a"), opt("b")]).is_well_formed());
    assert!(!confirmation("", vec![opt("a")]).is_well_formed());
    assert!(!confirmation(&"x".repeat(129), vec![opt("a")]).is_well_formed());
    assert!(!confirmation("r", vec![]).is_well_formed());
    assert!(!confirmation("r", vec![opt("a"), opt("a")]).is_well_formed());
    assert!(!confirmation("r", vec![opt("")]).is_well_formed());
    let nine: Vec<_> = (0..9).map(|i| opt(&format!("o{i}"))).collect();
    assert!(!confirmation("r", nine).is_well_formed());
}

#[test]
fn activity_sanitized_redacts_and_truncates() {
    let redactor = DefaultOutputRedactor::new();
    let activity = ProviderActivity {
        id: "a".into(),
        kind: ProviderActivityKind::Notice,
        title: format!("key {SECRET}\u{7}"),
        detail: Some("d".repeat(10_000)),
        status: ProviderActivityStatus::Running,
    }
    .sanitized(&redactor);
    assert!(!activity.title.contains(SECRET));
    assert!(!activity.title.contains('\u{7}'));
    assert_eq!(activity.detail.unwrap().chars().count(), 4_000);
}

#[test]
fn confirmation_sanitized_redacts_texts_and_keeps_ids() {
    let redactor = DefaultOutputRedactor::new();
    let mut o = opt("opt-1");
    o.label = format!("run {SECRET}");
    let c = ProviderConfirmation {
        request_id: "req-1".into(),
        title: format!("t {SECRET}"),
        detail: Some(format!("d {SECRET}")),
        options: vec![o],
    }
    .sanitized(&redactor);
    assert_eq!(c.request_id, "req-1");
    assert_eq!(c.options[0].id, "opt-1");
    for text in [&c.title, c.detail.as_ref().unwrap(), &c.options[0].label] {
        assert!(!text.contains(SECRET));
    }
}

#[test]
fn reapply_redaction_for_send_drops_provider_activity() {
    let history = vec![
        ChatMessage {
            role: Role::User,
            content: MessageContent::Text("hi".into()),
        },
        ChatMessage {
            role: Role::Assistant,
            content: MessageContent::ProviderActivity(ProviderActivity {
                id: "a".into(),
                kind: ProviderActivityKind::Tool,
                title: "x".into(),
                detail: None,
                status: ProviderActivityStatus::Completed,
            }),
        },
    ];
    let sent = reapply_redaction_for_send(history, &DefaultOutputRedactor::new());
    assert_eq!(sent.len(), 1);
    assert!(matches!(sent[0].content, MessageContent::Text(_)));
}
