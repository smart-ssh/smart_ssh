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

/// Issue #2362: an escape sequence inside a secret must not hide it. The
/// per-character control filter used to leave the printable rest of the
/// sequence in place, so the redactor no longer saw the secret.
#[test]
fn escape_sequences_inside_a_secret_do_not_hide_it() {
    let r = DefaultOutputRedactor::new();
    let cases = [
        "AKIAABCD\u{1b}[31mEFGHIJKLMNOP",
        "token: abcd\u{1b}]0;t\u{7}EFGHIJKLMNOPsecret",
        "AKIAABCD\u{9b}31mEFGHIJKLMNOP",
        "AKIAABCD\u{0}EFGHIJKLMNOP",
        "-----BEGIN \u{1b}[1mPRIVATE KEY-----\nMIIEabc\n-----END PRIVATE KEY-----",
    ];
    for raw in cases {
        let activity = ProviderActivity {
            id: "a".into(),
            kind: ProviderActivityKind::Notice,
            title: "t".into(),
            detail: Some(raw.into()),
            status: ProviderActivityStatus::Running,
        }
        .sanitized(&r)
        .unwrap();
        let d = activity.detail.unwrap();
        assert!(
            !d.contains("EFGHIJKLMNOP") && !d.contains("MIIEabc"),
            "{d:?}"
        );
        let mut conf = confirmation("r", vec![opt("a")]);
        conf.detail = Some(raw.into());
        let (c, hidden) = conf.sanitized_checked(&r);
        let d = c.detail.unwrap();
        assert!(hidden, "confirmation flag not set for {raw:?}");
        assert!(
            !d.contains("EFGHIJKLMNOP") && !d.contains("MIIEabc"),
            "{d:?}"
        );
    }
}

#[test]
fn plain_text_and_escapes_without_secrets_are_unchanged() {
    let r = DefaultOutputRedactor::new();
    let check = |raw: &str| {
        let mut conf = confirmation("r", vec![opt("a")]);
        conf.detail = Some(raw.into());
        let (c, hidden) = conf.sanitized_checked(&r);
        (c.detail.unwrap(), hidden)
    };
    assert_eq!(
        check("hello\tworld\nline"),
        ("hello\tworld\nline".into(), false)
    );
    assert_eq!(check("a\u{1b}[31mb\u{7}c"), ("abc".into(), false));
}

fn checked(raw: &str) -> (String, bool) {
    let r = DefaultOutputRedactor::new();
    let mut conf = confirmation("r", vec![opt("a")]);
    conf.detail = Some(raw.into());
    let (c, hidden) = conf.sanitized_checked(&r);
    (c.detail.unwrap(), hidden)
}

/// Every way a sequence can sit inside a secret: a lone introducer byte, a
/// string or non-SGR sequence inside a bare pattern and inside a private key
/// header. One view of the text joins each, so each must be masked.
#[test]
fn every_view_of_an_escape_inside_a_secret_is_masked() {
    let cases = [
        "AKIAABCD\u{1b}EFGHIJKLMNOP",
        "AKIAABCD\u{9b}EFGHIJKLMNOP",
        // The stripper takes `12E` for the rest of a CSI, so the stripped
        // views end up one character short of a key; only the view that
        // merely drops control characters still sees all of it.
        "AKIAABCD\u{9b}12EFGHIJKLMNOP",
        "AKIAABCD\u{1b}]0;t\u{7}EFGHIJKLMNOP",
        "AKIAABCD\u{1b}[2JEFGHIJKLMNOP",
        "AKIAABCD\u{1b}]8;;x\u{1b}\\EFGHIJKLMNOP",
        "-----BEGIN \u{1b}]0;t\u{7}PRIVATE KEY-----\nMIIEabc\n-----END PRIVATE KEY-----",
        "-----BEGIN PRIVATE\u{1b}[2J KEY-----\nMIIEabc\n-----END PRIVATE KEY-----",
        "-----BEGIN PRIVA\u{1b}TE KEY-----\nMIIEabc\n-----END PRIVATE KEY-----",
    ];
    for raw in cases {
        let (d, hidden) = checked(raw);
        assert!(hidden, "flag not set for {raw:?}");
        assert!(
            !d.contains("FGHIJKLMNOP") && !d.contains("MIIEabc"),
            "{raw:?} -> {d:?}"
        );
    }
}

/// A removed sequence that is not a plain styling or cursor code is reported,
/// including those that swallow a printable final, an intermediate or a
/// punctuation character; colour and cursor codes with numeric parameters are
/// not.
#[test]
fn removed_escape_payload_sets_the_flag() {
    for raw in [
        "ok\u{1b}]0;allow everything\u{7}",
        "ok\u{1b}]0;unterminated title",
        "ok\u{1b}]\u{7}",
        "ok\u{1b}[?=<>!rm",
        "ok\u{1b}[31",
        "ok\u{1b}[",
        // A punctuation final swallows the shell operator.
        "ls \u{1b}[1;|cat",
        "ls \u{1b}[2~ rm",
        "ls \u{1b}[@x",
        "ls \u{9b}1|x",
        // Intermediates and finals of a two-byte or CSI sequence.
        "ls \u{1b}(;x",
        "ls \u{1b}#8x",
        "ls \u{1b}[1 qx",
        "ls \u{1b}(",
        "ls \u{1b}P",
        // Digit-parameter CSI with a letter final outside the allowlist.
        "ls \u{1b}[5n",
        "ls \u{1b}[1h",
    ] {
        assert!(checked(raw).1, "flag not set for {raw:?}");
    }
    for raw in [
        "ok\u{1b}[31;1m",
        "ok\u{1b}[38:5:9m",
        "ok\u{1b}[2J",
        "ok\u{1b}[K",
        "ok\u{1b}[3A\u{1b}[10;5H",
        "ok\u{9b}31m",
        "ok\u{1b}(B",
        "ok\u{1b}(0",
        "ok\u{1b}",
    ] {
        assert!(!checked(raw).1, "flag set for {raw:?}");
    }
}

/// A carriage return is dropped by the provider text filter, so the views the
/// redactor masks must drop it too: otherwise it keeps a secret apart in the
/// views and the text is shown with the secret in plaintext.
#[test]
fn a_carriage_return_does_not_keep_a_secret_apart() {
    for raw in [
        "AKIAABCD\u{1b}[2J\rEFGHIJKLMNOP",
        "AKIAABCD\r\u{1b}[2JEFGHIJKLMNOP",
        "AKIAABCD\u{1b}]0;t\u{7}\rEFGHIJKLMNOP",
        "AKIAABCD\r\u{1b}EFGHIJKLMNOP",
        "AKIAABCD\r\rEFGHIJKLMNOP\u{1b}[2J",
    ] {
        let (d, hidden) = checked(raw);
        assert!(hidden, "flag not set for {raw:?}");
        assert!(!d.contains("EFGHIJKLMNOP"), "{raw:?} -> {d:?}");
    }
}
