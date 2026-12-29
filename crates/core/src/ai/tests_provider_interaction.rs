//! Issue #1639: provider activity and confirmation sanitising, and that
//! activity is never part of what is sent to a model.

use super::*;
use crate::ssh::CommandOutput;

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
    let r = DefaultOutputRedactor::new();
    assert!(confirmation("r", vec![opt("a"), opt("b")]).is_well_formed(&r));
    assert!(!confirmation("", vec![opt("a")]).is_well_formed(&r));
    assert!(!confirmation(&"x".repeat(129), vec![opt("a")]).is_well_formed(&r));
    assert!(!confirmation("r", vec![]).is_well_formed(&r));
    assert!(!confirmation("r", vec![opt("a"), opt("a")]).is_well_formed(&r));
    assert!(!confirmation("r", vec![opt("")]).is_well_formed(&r));
    let nine: Vec<_> = (0..9).map(|i| opt(&format!("o{i}"))).collect();
    assert!(!confirmation("r", nine).is_well_formed(&r));
}

/// Request and option ids follow the activity id rule: a control character
/// or an id the redactor would change makes the request unusable.
#[test]
fn confirmation_ids_follow_the_activity_id_rule() {
    let r = DefaultOutputRedactor::new();
    assert!(!confirmation("r\u{7}", vec![opt("a")]).is_well_formed(&r));
    assert!(!confirmation("r\n1", vec![opt("a")]).is_well_formed(&r));
    assert!(!confirmation(SECRET, vec![opt("a")]).is_well_formed(&r));
    assert!(!confirmation("r", vec![opt("a\u{1b}")]).is_well_formed(&r));
    assert!(!confirmation("r", vec![opt("a"), opt(SECRET)]).is_well_formed(&r));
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
    .sanitized(&redactor)
    .unwrap();
    assert!(!activity.title.contains(SECRET));
    assert!(!activity.title.contains('\u{7}'));
    assert_eq!(activity.detail.unwrap().chars().count(), 4_000);
}

fn activity_with(id: &str, title: &str) -> ProviderActivity {
    ProviderActivity {
        id: id.into(),
        kind: ProviderActivityKind::Notice,
        title: title.into(),
        detail: Some(title.into()),
        status: ProviderActivityStatus::Running,
    }
}

/// A control character inside a secret must not hide it from the redactor
/// and then be stripped, which would put the secret back together.
#[test]
fn control_character_inside_a_secret_does_not_bypass_redaction() {
    /// Stands in for the session redactor with a known secret.
    struct KnownSecret(DefaultOutputRedactor);
    impl OutputRedactor for KnownSecret {
        fn redact(&self, output: &CommandOutput) -> CommandOutput {
            self.0.redact(output)
        }
        fn redact_text(&self, text: &str) -> String {
            self.0
                .redact_text(text)
                .replace("hunter2-session-secret", "[REDACTED]")
        }
    }
    let redactor = KnownSecret(DefaultOutputRedactor::new());
    for c in ['\u{7}', '\u{1}', '\r', '\u{7f}'] {
        let pattern = format!("key AKIAABCD{c}EFGHIJKLMNOP");
        let known = format!("pw hunter2-{c}session-secret");
        let a = activity_with("a", &pattern).sanitized(&redactor).unwrap();
        for t in [&a.title, a.detail.as_ref().unwrap()] {
            assert!(!t.contains("EFGHIJKLMNOP"), "{c:?}: {t}");
        }
        let a = activity_with("a", &known).sanitized(&redactor).unwrap();
        for t in [&a.title, a.detail.as_ref().unwrap()] {
            assert!(!t.contains("session-secret"), "{c:?}: {t}");
        }
        let mut o = opt("o");
        o.label = known.clone();
        let mut c1 = confirmation("r", vec![o]);
        c1.title = known.clone();
        c1.detail = Some(known);
        let c1 = c1.sanitized(&redactor);
        for t in [&c1.title, c1.detail.as_ref().unwrap(), &c1.options[0].label] {
            assert!(!t.contains("session-secret"), "{c:?}: {t}");
        }
    }
}

#[test]
fn activity_with_an_unusable_id_is_dropped_and_ids_stay_verbatim() {
    let redactor = DefaultOutputRedactor::new();
    assert!(activity_with("", "t").sanitized(&redactor).is_none());
    assert!(activity_with(&"x".repeat(129), "t")
        .sanitized(&redactor)
        .is_none());
    assert!(activity_with(SECRET, "t").sanitized(&redactor).is_none());
    assert!(activity_with("a\u{7}b", "t").sanitized(&redactor).is_none());
    let long_ok = "y".repeat(128);
    assert_eq!(
        activity_with(&long_ok, "t")
            .sanitized(&redactor)
            .unwrap()
            .id,
        long_ok
    );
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

// Issue #2314: `sanitized_checked` reports whether text was hidden.

fn checked_input(title: &str, detail: Option<&str>, label: &str) -> ProviderConfirmation {
    let mut o = opt("o");
    o.label = label.into();
    ProviderConfirmation {
        request_id: "r".into(),
        title: title.into(),
        detail: detail.map(Into::into),
        options: vec![o],
    }
}

#[test]
fn sanitized_checked_matches_sanitized_and_flags_a_secret() {
    let redactor = DefaultOutputRedactor::new();
    let long = "x".repeat(PROVIDER_DETAIL_MAX_CHARS + 5);
    let inputs = [
        checked_input("t", None, "Allow"),
        checked_input("t", Some(&format!("d {SECRET}")), "Allow"),
        checked_input("t\u{7}", Some(&long), "Allow"),
    ];
    for input in inputs {
        let (checked, _) = input.clone().sanitized_checked(&redactor);
        assert_eq!(checked, input.sanitized(&redactor));
    }
    let (c, hidden) =
        checked_input("t", Some(&format!("d {SECRET}")), "Allow").sanitized_checked(&redactor);
    assert!(hidden);
    // Literal expectation (not derived from `sanitized`): the output is the
    // pre-existing redacted text.
    assert_eq!(c.title, "t");
    assert_eq!(
        c.detail.as_deref(),
        Some(format!("d {REDACTED_PLACEHOLDER}").as_str())
    );
    assert_eq!(c.options[0].label, "Allow");
    // The limits are importable from `ai`, not only from the private module.
    assert_eq!(crate::ai::PROVIDER_TITLE_MAX_CHARS, 200);
    assert_eq!(crate::ai::PROVIDER_DETAIL_MAX_CHARS, 4_000);
    assert_eq!(crate::ai::PROVIDER_OPTION_LABEL_MAX_CHARS, 120);
}

#[test]
fn sanitized_checked_flags_each_field_over_its_limit() {
    let redactor = DefaultOutputRedactor::new();
    let over = |max: usize| "x".repeat(max + 1);
    let at = |max: usize| "x".repeat(max);
    let t = over(PROVIDER_TITLE_MAX_CHARS);
    let d = over(PROVIDER_DETAIL_MAX_CHARS);
    let l = over(PROVIDER_OPTION_LABEL_MAX_CHARS);
    assert!(checked_input(&t, None, "A").sanitized_checked(&redactor).1);
    assert!(
        checked_input("t", Some(&d), "A")
            .sanitized_checked(&redactor)
            .1
    );
    assert!(checked_input("t", None, &l).sanitized_checked(&redactor).1);
    // Exactly at the limit nothing is cut.
    let (a_t, a_d, a_l) = (
        at(PROVIDER_TITLE_MAX_CHARS),
        at(PROVIDER_DETAIL_MAX_CHARS),
        at(PROVIDER_OPTION_LABEL_MAX_CHARS),
    );
    assert!(
        !checked_input(&a_t, Some(&a_d), &a_l)
            .sanitized_checked(&redactor)
            .1
    );
}

#[test]
fn sanitized_checked_ignores_control_characters_but_sees_a_split_secret() {
    let redactor = DefaultOutputRedactor::new();
    let (c, hidden) =
        checked_input("t\u{7}x", Some("a\nb\tc\u{1}"), "Al\u{7f}low").sanitized_checked(&redactor);
    assert!(!hidden);
    assert_eq!(c.title, "tx");
    assert_eq!(c.options[0].label, "Allow");
    // A secret split by a control character is still redacted and flagged.
    let (c, hidden) =
        checked_input("t", Some("key AKIAABCD\u{7}EFGHIJKLMNOP"), "A").sanitized_checked(&redactor);
    assert!(hidden);
    assert!(!c.detail.unwrap().contains("AKIAABCD"));
}

/// Issue #2335: bidi formatting characters are removed from every text field,
/// U+2028/U+2029 become a line break (detail) or a space (one-line fields).
const BIDI: [char; 12] = [
    '\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}', '\u{202e}', '\u{2066}', '\u{2067}', '\u{2068}',
    '\u{2069}', '\u{200e}', '\u{200f}', '\u{061c}',
];

#[test]
fn bidi_characters_are_removed_from_title_detail_and_option_label() {
    let redactor = DefaultOutputRedactor::new();
    for c in BIDI {
        let text = format!("a{c}b");
        let a = activity_with("a", &text).sanitized(&redactor).unwrap();
        assert_eq!(a.title, "ab", "{c:?}");
        assert_eq!(a.detail.as_deref(), Some("ab"), "{c:?}");
        let mut o = opt("o");
        o.label = text.clone();
        let mut conf = confirmation("r", vec![o]);
        conf.title = text.clone();
        conf.detail = Some(text);
        let conf = conf.sanitized(&redactor);
        assert_eq!(conf.title, "ab", "{c:?}");
        assert_eq!(conf.detail.as_deref(), Some("ab"), "{c:?}");
        assert_eq!(conf.options[0].label, "ab", "{c:?}");
    }
}

#[test]
fn line_and_paragraph_separators_become_a_break_or_a_space() {
    let redactor = DefaultOutputRedactor::new();
    for c in ['\u{2028}', '\u{2029}'] {
        let text = format!("a{c}b");
        let a = activity_with("a", &text).sanitized(&redactor).unwrap();
        assert_eq!(a.title, "a b", "{c:?}");
        assert_eq!(a.detail.as_deref(), Some("a\nb"), "{c:?}");
        let mut o = opt("o");
        o.label = text.clone();
        let mut conf = confirmation("r", vec![o]);
        conf.title = text.clone();
        conf.detail = Some(text);
        let conf = conf.sanitized(&redactor);
        assert_eq!(conf.title, "a b", "{c:?}");
        assert_eq!(conf.detail.as_deref(), Some("a\nb"), "{c:?}");
        assert_eq!(conf.options[0].label, "a b", "{c:?}");
    }
}

#[test]
fn text_of_only_bidi_characters_still_yields_a_valid_item() {
    let redactor = DefaultOutputRedactor::new();
    let only: String = BIDI.iter().collect();
    let a = activity_with("a", &only).sanitized(&redactor).unwrap();
    assert_eq!(a.title, "");
    assert_eq!(a.detail.as_deref(), Some(""));
    let mut o = opt("o");
    o.label = only.clone();
    let mut conf = confirmation("r", vec![o]);
    conf.title = only.clone();
    conf.detail = Some(only);
    assert!(conf.is_well_formed(&redactor));
    let conf = conf.sanitized(&redactor);
    assert_eq!(conf.title, "");
    assert_eq!(conf.options[0].label, "");
}

#[test]
fn secret_split_by_a_bidi_character_is_still_redacted() {
    let redactor = DefaultOutputRedactor::new();
    for c in BIDI {
        let text = format!("key AKIAABCD{c}EFGHIJKLMNOP");
        let a = activity_with("a", &text).sanitized(&redactor).unwrap();
        for t in [&a.title, a.detail.as_ref().unwrap()] {
            assert!(!t.contains("EFGHIJKLMNOP"), "{c:?}: {t}");
        }
        let (conf, hidden) = checked_input(&text, Some(&text), &text).sanitized_checked(&redactor);
        assert!(hidden, "{c:?}");
        for t in [
            &conf.title,
            conf.detail.as_ref().unwrap(),
            &conf.options[0].label,
        ] {
            assert!(!t.contains("EFGHIJKLMNOP"), "{c:?}: {t}");
        }
    }
}

/// Stands in for a boundary-anchored pattern: masks `hunter2` only when it is
/// directly followed by a bidi or separator character, so removing or
/// converting that character first would stop the masking.
struct AnchoredSecret;
impl OutputRedactor for AnchoredSecret {
    fn redact(&self, output: &CommandOutput) -> CommandOutput {
        output.clone()
    }
    fn redact_text(&self, text: &str) -> String {
        let mut out = String::new();
        let mut rest = text;
        while let Some(i) = rest.find("hunter2") {
            let after = &rest[i + 7..];
            let anchored = after
                .chars()
                .next()
                .is_some_and(|c| BIDI.contains(&c) || c == '\u{2028}' || c == '\u{2029}');
            out.push_str(&rest[..i]);
            out.push_str(if anchored { "[REDACTED]" } else { "hunter2" });
            rest = after;
        }
        out.push_str(rest);
        out
    }
}

/// A match that needs the bidi character or separator as its boundary happens
/// before that character is removed or converted.
#[test]
fn a_match_anchored_on_a_bidi_character_or_separator_is_masked() {
    let redactor = AnchoredSecret;
    for c in BIDI.into_iter().chain(['\u{2028}', '\u{2029}']) {
        let text = format!("k hunter2{c}x");
        let a = activity_with("a", &text).sanitized(&redactor).unwrap();
        for t in [&a.title, a.detail.as_ref().unwrap()] {
            assert!(!t.contains("hunter2"), "{c:?}: {t}");
        }
        let (conf, hidden) = checked_input(&text, Some(&text), &text).sanitized_checked(&redactor);
        assert!(hidden, "{c:?}");
        for t in [
            &conf.title,
            conf.detail.as_ref().unwrap(),
            &conf.options[0].label,
        ] {
            assert!(!t.contains("hunter2"), "{c:?}: {t}");
        }
    }
}

/// A real boundary-anchored token (`\bgsk_…{32}\b`) with a bidi character or
/// separator directly after it, followed by a word character, partly with a
/// control character inside the token: the redaction before stripping sees the
/// boundary.
#[test]
fn boundary_anchored_token_stays_masked_with_bidi_and_control_characters() {
    let redactor = DefaultOutputRedactor::new();
    let half = "A1b2C3d4E5f6G7h8";
    for c in BIDI.into_iter().chain(['\u{2028}', '\u{2029}']) {
        for text in [
            format!("k gsk_{half}\u{1}{half}{c}tail"),
            format!("k tail{c}gsk_{half}\u{1}{half}{c}tail"),
            format!("k gsk_{half}{half}{c}tail"),
        ] {
            let a = activity_with("a", &text).sanitized(&redactor).unwrap();
            for t in [&a.title, a.detail.as_ref().unwrap()] {
                assert!(!t.contains(half), "{c:?}: {t}");
            }
            let (conf, hidden) =
                checked_input(&text, Some(&text), &text).sanitized_checked(&redactor);
            assert!(hidden, "{c:?}");
            for t in [
                &conf.title,
                conf.detail.as_ref().unwrap(),
                &conf.options[0].label,
            ] {
                assert!(!t.contains(half), "{c:?}: {t}");
            }
        }
    }
}

/// A control character inside a secret never makes the result show more than
/// redacting the text with control characters removed does: escape, 8-bit CSI
/// and whitespace controls, which a redaction of the text as received would
/// read as an escape sequence or as the end of a value.
#[test]
fn control_characters_inside_a_secret_do_not_weaken_the_masking() {
    let redactor = DefaultOutputRedactor::new();
    let half = "A1b2C3d4E5f6G7h8";
    for c in ['\u{1b}', '\u{9b}', '\r', '\u{b}', '\u{c}', '\u{85}'] {
        for text in [
            format!("k gsk_{half}{c}{half}"),
            format!("Authorization: Bearer {half}{c}{half}"),
            format!("password={half}{c}{half}"),
            format!("-----BEGIN PRIVATE{c} KEY-----\n{half}{half}"),
        ] {
            let a = activity_with("a", &text).sanitized(&redactor).unwrap();
            let (conf, hidden) =
                checked_input(&text, Some(&text), &text).sanitized_checked(&redactor);
            assert!(hidden, "{c:?}: {text:?}");
            for t in [
                &a.title,
                a.detail.as_ref().unwrap(),
                &conf.title,
                conf.detail.as_ref().unwrap(),
                &conf.options[0].label,
            ] {
                assert!(!t.contains(&half[1..]), "{c:?}: {text:?} -> {t:?}");
            }
        }
    }
}
