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

/// A format character (not a control character) inside a session secret is
/// masked in activity and confirmation texts too (issue #1956).
#[test]
fn format_character_inside_a_secret_does_not_bypass_redaction() {
    let redactor = DefaultOutputRedactor::with_extra_patterns(vec![regex::Regex::new(
        &regex::escape("hunter2-session-secret"),
    )
    .unwrap()]);
    for c in ['\u{200B}', '\u{AD}', '\u{202E}', '\u{FEFF}'] {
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

/// Issue #2362: an escape sequence inside a secret must not hide it. The
/// control filter leaves the printable rest of a sequence in place, so the two
/// plain passes do not see the secret; the further views of the raw text must.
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
    assert_eq!(check("a\u{1b}[31mb\u{7}c"), ("a[31mbc".into(), false));
}

fn checked_detail(raw: &str) -> (String, bool) {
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
        let (d, hidden) = checked_detail(raw);
        assert!(hidden, "flag not set for {raw:?}");
        assert!(
            !d.contains("FGHIJKLMNOP") && !d.contains("MIIEabc"),
            "{raw:?} -> {d:?}"
        );
    }
}

/// Only control characters leave a provider text: the printable rest of every
/// sequence stays visible, so no sequence can take a part of a command out of
/// a confirmation, and dropping control characters alone sets no flag.
#[test]
fn removed_control_characters_cut_no_printable_text() {
    for raw in [
        "ok\u{1b}]0;allow everything\u{7}",
        "ok\u{1b}[?=<>!rm",
        "ls \u{1b}[1;|cat",
        "ls \u{1b}[;Arm x",
        "ls \u{1b}[1;2;3m",
        "ls \u{1b}[;rm -rf K",
        "ls \u{9b}1|x",
        "ls \u{1b}(;x",
    ] {
        let shown: String = raw.chars().filter(|c| !c.is_control()).collect();
        assert_eq!(checked_detail(raw), (shown, false), "{raw:?}");
    }
}

/// Has only `redact_text`, so its display form is the two plain redaction
/// passes of the trait default.
struct TwoPasses(DefaultOutputRedactor);
impl OutputRedactor for TwoPasses {
    fn redact(&self, output: &CommandOutput) -> CommandOutput {
        self.0.redact(output)
    }
    fn redact_text(&self, text: &str) -> String {
        self.0.redact_text(text)
    }
}

/// Whatever the two plain passes over the filtered text mask stays masked
/// (issue #2362), for every insertion of a control character, escape sequence
/// or bidi character at every position of a few secrets.
#[test]
fn a_provider_text_is_never_masked_less_than_its_filtered_form() {
    let r = DefaultOutputRedactor::new();
    let secrets = [
        ("password: hunter2secret", "hunter2secret"),
        ("token=abcdEFGH1234 rest", "abcdEFGH1234"),
        ("key AKIAABCDEFGHIJKLMNOP", "EFGHIJKLMNOP"),
        (
            "Authorization: Bearer abcdefgh.ijklmnop.qrstuvwx",
            "qrstuvwx",
        ),
    ];
    let inserts = [
        "\u{0}",
        "\u{1}",
        "\r",
        "\u{1b}",
        "\u{9b}",
        "\u{1b}[31m",
        "\u{1b}[2J",
        "\u{1b}]0;t\u{7}",
        "\u{9b}1",
        "\u{1b}[31m\u{0}",
        "\u{1b}[2J\u{0}",
        "\u{202e}",
        "\u{2028}",
        "\u{1b}[2J\u{202e}",
    ];
    let plain = TwoPasses(DefaultOutputRedactor::new());
    let reshape = |c| Some(c).filter(|&c| !matches!(c, '\u{2028}' | '\u{202e}'));
    for (text, tail) in secrets {
        assert!(
            !r.redact_text(text).contains(tail),
            "not a known secret: {text:?}"
        );
        for insert in inserts {
            for at in 0..=text.len() {
                let raw = format!("{}{insert}{}", &text[..at], &text[at..]);
                let before = plain.redact_display_text(&raw, &reshape, &[]);
                let unmasked: String = raw
                    .chars()
                    .filter(|&c| keeps_in_display_text(c))
                    .filter_map(reshape)
                    .collect();
                if unmasked.contains(tail) && !before.contains(tail) {
                    let shown = r.redact_display_text(&raw, &reshape, &[]);
                    assert!(!shown.contains(tail), "{raw:?} -> {shown:?}");
                }
            }
        }
    }
}

/// A secret that only shows with the sequence read as a separator and the
/// remaining control character dropped.
#[test]
fn a_sequence_as_separator_next_to_a_control_character_is_masked() {
    let (shown, hidden) = checked_detail("password\u{1b}[2Jhunter2\u{0}secret");
    assert!(hidden);
    assert!(
        !shown.contains("hunter2") && !shown.contains("secret"),
        "{shown:?}"
    );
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
        let (d, hidden) = checked_detail(raw);
        assert!(hidden, "flag not set for {raw:?}");
        assert!(!d.contains("EFGHIJKLMNOP"), "{raw:?} -> {d:?}");
    }
}

/// Cases for the raw view, the view with sequences as spaces and its form
/// without control characters; other tests here cover the remaining views.
#[test]
fn each_view_of_a_display_text_masks_its_own_case() {
    let tail = "0123456789abcdefghijABCDEFGHIJkl";
    let key = format!("gsk_{tail}");
    for raw in [
        // The raw text: a control character bounds a key in a string sequence.
        format!("\u{1b}Px\u{1}{key}\u{7}"),
        // Sequences as spaces: one bounds the key on the left, a control
        // character on the right.
        format!("x\u{1b}[2J{key}\u{1}_z"),
    ] {
        let (shown, hidden) = checked_detail(&raw);
        assert!(hidden, "flag not set for {raw:?}");
        assert!(!shown.contains(tail), "{raw:?} -> {shown:?}");
    }
    // Sequences as spaces and control characters dropped.
    let (shown, hidden) = checked_detail("x Bearer\u{1b}[2Jabcdefgh.\u{0}ijklmnop.qrstuvwx");
    assert!(hidden);
    assert!(!shown.contains("qrstuvwx"), "{shown:?}");
}

/// Both second-pass characters and escape sequences inside a secret: a view
/// with the sequences and the bidi characters removed finds it.
#[test]
fn a_secret_split_by_a_sequence_and_a_bidi_character_is_masked() {
    let (shown, hidden) = checked_detail("key AKIAABCD\u{1b}[31m\u{202e}EFGHIJKLMNOP");
    assert!(hidden);
    assert!(!shown.contains("EFGHIJKLMNOP"), "{shown:?}");
}

/// The trait default, used by a redactor without its own display form: the
/// second pass finds a secret that a bidi character split, and known literal
/// values are masked in front of each pass.
#[test]
fn the_default_display_redaction_runs_both_passes_and_masks_known_values() {
    let r = TwoPasses(DefaultOutputRedactor::new());
    let reshape = |c| Some(c).filter(|&c| c != '\u{202e}');
    assert_eq!(
        r.redact_display_text("key AKIAABCD\u{202e}EFGHIJKLMNOP", &reshape, &[]),
        "key [REDACTED]"
    );
    assert_eq!(
        r.redact_display_text(
            "a lit\u{1}eral-1 b lit\u{202e}eral-1 c",
            &reshape,
            &["literal-1".as_bytes()]
        ),
        "a [REDACTED] b [REDACTED] c"
    );
}

/// A secret that an escape sequence splits inside text that another rule copies
/// back as readable (here the user name of a connection string): a view finds
/// it, so it is masked, for a built-in pattern as for a known literal value.
#[test]
fn a_split_secret_in_a_copied_part_is_masked() {
    let raw = "postgres://AKIAABCD\u{1b}[31mEFGHIJKLMNOP:pw1234@host/db";
    let (shown, hidden) = checked_detail(raw);
    assert!(hidden);
    assert!(!shown.contains("EFGHIJKLMNOP"), "{shown:?}");

    let shown = DefaultOutputRedactor::new().redact_display_text(
        "postgres://known\u{1b}[31mvalue42:pw1234@host/db",
        &Some,
        &[b"knownvalue42"],
    );
    assert!(!shown.contains("value42"), "{shown:?}");
}

/// A token fragment next to a placeholder is absorbed in a provider text too.
#[test]
fn a_provider_text_absorbs_the_fragments_next_to_a_placeholder() {
    assert_eq!(
        checked_detail("x Zm9vYmFyAKIAABCDEFGHIJKLMNOPcXV4cXV1 y"),
        ("x [REDACTED] y".into(), true)
    );
}

/// A control character directly after a token of fixed length, followed by
/// another word character: dropping it must not hide the token's end from its
/// pattern.
#[test]
fn a_control_character_after_a_fixed_length_token_does_not_hide_it() {
    let tail = "0123456789abcdefghijABCDEFGHIJkl";
    let raw = format!("x gsk_{tail}\u{1}_z");
    let (shown, hidden) = checked_detail(&raw);
    assert!(hidden);
    assert!(!shown.contains(tail), "{shown:?}");
    let activity = activity_with("a", &raw)
        .sanitized(&DefaultOutputRedactor::new())
        .unwrap();
    for text in [&activity.title, activity.detail.as_ref().unwrap()] {
        assert!(!text.contains(tail), "{text:?}");
    }
}

/// The second of the two plain passes masks what only shows after the first
/// one has written its placeholder; no further view runs on such a plain text.
#[test]
fn the_second_pass_over_a_provider_text_masks_more_than_the_first() {
    let raw = "tokenBearer  : \"postgres://\"postgres://";
    assert_eq!(
        DefaultOutputRedactor::new().redact_text(raw),
        "tokenBearer  : [REDACTED]://"
    );
    assert_eq!(
        checked_detail(raw),
        ("tokenBearer  : [REDACTED]".into(), true)
    );
}
