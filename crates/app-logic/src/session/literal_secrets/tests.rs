use super::*;
use crate::session::SwappableRedactor;
use secrecy::SecretString;
use ssh_manager_core::ai::{DefaultOutputRedactor, LiveOutputRedactor, OutputRedactor};

/// Has no patterns: what is masked came from the session secrets.
struct PassThrough;

impl OutputRedactor for PassThrough {
    fn redact(
        &self,
        output: &ssh_manager_core::ssh::CommandOutput,
    ) -> ssh_manager_core::ssh::CommandOutput {
        output.clone()
    }
    fn redact_text(&self, text: &str) -> String {
        text.to_string()
    }
    fn redact_marked(&self, data: &[u8], marked: &[Range<usize>]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut copied = 0;
        for range in marked {
            out.extend_from_slice(&data[copied..range.start]);
            out.extend_from_slice(b"[REDACTED]");
            copied = range.end;
        }
        out.extend_from_slice(&data[copied..]);
        out
    }
}

/// One [`DefaultOutputRedactor`] for all property cases: compiling its
/// patterns for each would dominate the run.
struct Shared;

fn default_redactor() -> &'static DefaultOutputRedactor {
    static REDACTOR: std::sync::OnceLock<DefaultOutputRedactor> = std::sync::OnceLock::new();
    REDACTOR.get_or_init(DefaultOutputRedactor::new)
}

impl OutputRedactor for Shared {
    fn redact(
        &self,
        output: &ssh_manager_core::ssh::CommandOutput,
    ) -> ssh_manager_core::ssh::CommandOutput {
        default_redactor().redact(output)
    }
    fn redact_text(&self, text: &str) -> String {
        default_redactor().redact_text(text)
    }
    fn redact_marked(&self, data: &[u8], marked: &[Range<usize>]) -> Vec<u8> {
        default_redactor().redact_marked(data, marked)
    }
}

fn swappable(secret: &str) -> SwappableRedactor {
    let r = SwappableRedactor::new(Box::new(DefaultOutputRedactor::new()));
    r.add_secret_values(&[SecretString::from(secret.to_string())]);
    r
}

/// Issue #1956: the display form of provider texts (issue #2362) masks a
/// session secret that a format character splits.
#[test]
fn test_display_text_masks_a_session_secret_split_by_format_characters() {
    let r = swappable("zq-session-secret-42");
    for c in ['\u{200B}', '\u{AD}', '\u{2060}', '\u{FEFF}', '\u{202E}'] {
        let text = format!("a zq-session{c}-secret-42 b");
        let shown = r.redact_display_text(&text, &Some, &[]);
        assert_eq!(shown, "a [REDACTED] b", "{c:?}");
    }
}

/// Issue #1956: a format character inside a session secret does not hide
/// it, in the output and in plain text; neighbours stay readable.
#[test]
fn test_session_secret_split_by_format_characters_is_masked() {
    let r = swappable("zq-session-secret-42");
    for c in ['\u{200B}', '\u{AD}', '\u{202E}', '\u{FEFF}', '\u{61C}'] {
        let text = format!("a=zq-{c}session-secret{c}-42 b=keep");
        assert_eq!(r.redact_text(&text), "a=[REDACTED] b=keep", "{c:?}");
        let out = ssh_manager_core::ssh::CommandOutput {
            stdout: text.clone().into_bytes(),
            stderr: text.into_bytes(),
            exit_code: Some(0),
            truncated: false,
        };
        let red = r.redact(&out);
        assert_eq!(red.stdout, b"a=[REDACTED] b=keep", "{c:?}");
        assert_eq!(red.stderr, b"a=[REDACTED] b=keep", "{c:?}");
    }
}

/// A secret with a format character inside is matched in the text with
/// format characters, wherever they sit, but not as the plain visible
/// text alone: that would mask the text everywhere and remove the anchors
/// the pattern rules need.
#[test]
fn test_secret_with_format_characters_needs_one_in_the_text() {
    let r = swappable("zq-\u{200B}session-secret");
    let plain = DefaultOutputRedactor::new().redact_text("a=zq-session-secret b");
    assert_eq!(r.redact_text("a=zq-session-secret b"), plain);
    assert_eq!(
        r.redact_text("a=zq-\u{200B}session-secret b"),
        "a=[REDACTED] b"
    );
    assert_eq!(
        r.redact_text("a=zq-session-\u{AD}secret b"),
        "a=[REDACTED] b"
    );
    let r = swappable("password\u{200B}x");
    let text = "password=hunter2value";
    assert_eq!(
        r.redact_text(text),
        DefaultOutputRedactor::new().redact_text(text)
    );
}

/// Each rule that keeps a secret byte-exact decides alone: the secret
/// fails only that rule, and the boundary case that passes it skips
/// format characters. A skipping secret is masked with a format character
/// at another place in the text, a byte-exact one is not.
#[test]
fn test_each_byte_exact_rule_decides_alone() {
    // (secret failing only one rule, text with another format character
    // inside, secret just passing that rule, same text for it)
    let cases = [
        // fewer than 4 visible bytes / exactly 4
        ("ab\u{200B}c", "a\u{AD}bc", "ab\u{200B}cd", "a\u{AD}bcd"),
        // under half visible (10 < 11) / exactly half (12 >= 12)
        (
            "abc\u{200B}\u{200B}de",
            "ab\u{AD}cde",
            "abc\u{200B}\u{200B}def",
            "ab\u{AD}cdef",
        ),
        // starts with a format character / the same inside
        (
            "\u{200B}abcdef",
            "ab\u{AD}cdef",
            "x\u{200B}abcdef",
            "xa\u{AD}bcdef",
        ),
        // ends with a format character / the same inside
        (
            "abcdef\u{200B}",
            "ab\u{AD}cdef",
            "abcdef\u{200B}x",
            "ab\u{AD}cdefx",
        ),
    ];
    for (exact, exact_text, skips, skips_text) in cases {
        assert!(
            Literal::new(exact.as_bytes()).visible.is_none(),
            "{exact:?}"
        );
        assert!(
            Literal::new(skips.as_bytes()).visible.is_some(),
            "{skips:?}"
        );
        let plain = |t: &str| DefaultOutputRedactor::new().redact_text(t);
        let text = format!("k {exact_text} k");
        assert_eq!(
            swappable(exact).redact_text(&text),
            plain(&text),
            "{exact:?}"
        );
        let text = format!("k {skips_text} k");
        assert_eq!(
            swappable(skips).redact_text(&text),
            "k [REDACTED] k",
            "{skips:?}"
        );
    }
}

/// A byte-exact secret does not cut a secret that skips format
/// characters apart, whatever its stored or raw length and whichever was
/// added first: the overlapping matches are masked as one run.
#[test]
fn test_overlapping_secrets_are_masked_as_one_run() {
    let zw = "\u{200B}";
    // (byte-exact secret, secret that skips format characters, text).
    // (1) The byte-exact secret is the longer one (14 bytes against 11),
    // so it is replaced first. (2) It is nested inside the other, which
    // must not shorten the run. (3) It is shorter (9 bytes against 11, 8
    // of them visible) and crosses the other's end only in the text.
    let cases = [
        (
            format!("ef{}", zw.repeat(4)),
            "abcdef-gh12".to_string(),
            format!("k abcdef{}-gh12 k", zw.repeat(4)),
        ),
        (
            "de".to_string(),
            "abcdefgh12".to_string(),
            "k abcdefgh12 k".to_string(),
        ),
        (
            format!("fgh{zw}{zw}"),
            format!("abcd{zw}efgh"),
            format!("k abcd{zw}efgh{zw}{zw} k"),
        ),
    ];
    for (exact, skips, text) in cases {
        for flip in [false, true] {
            // A pass-through inner redactor: only the session secrets
            // mask, nothing hides a visible rest.
            let r = SwappableRedactor::new(Box::new(PassThrough));
            let mut set = vec![
                SecretString::from(exact.clone()),
                SecretString::from(skips.clone()),
            ];
            if flip {
                set.reverse();
            }
            r.add_secret_values(&set);
            assert_eq!(r.redact_text(&text), "k [REDACTED] k", "{exact:?} {flip}");
        }
    }
}

/// A secret matched across a format character must not take away the
/// anchor a pattern rule needs: the pattern rules see what they saw with
/// byte-exact matches only, the format-skipping matches come on top.
#[test]
fn test_skipping_match_does_not_cover_a_pattern_anchor() {
    let r = swappable("password\u{200B}:");
    let text = "x password\u{AD}: hunter2value y";
    let plain = DefaultOutputRedactor::new().redact_text(text);
    assert!(!plain.contains("hunter2value"), "{plain:?}");
    let shown = r.redact_text(text);
    assert!(!shown.contains("hunter2value"), "{shown:?}");
    // A skipping match elsewhere is masked on top of the pattern result.
    let both = r.redact_text("pw=zzz password\u{200B}\u{AD}: end");
    assert!(!both.contains("password"), "{both:?}");
}

/// The search costs a fixed number of comparisons per byte, also where
/// the text repeats a secret's prefix, with and without a format
/// character.
#[test]
fn test_search_is_linear_in_the_text() {
    let secret = format!("{}b", "a".repeat(2000));
    let r = swappable(&secret);
    for text in [
        "a".repeat(40_000),
        format!("{}\u{200B}", "a".repeat(40_000)),
    ] {
        let before = COMPARISONS.with(|n| n.get());
        assert_eq!(r.mask_literals(text.as_bytes()).0, text.as_bytes());
        let spent = COMPARISONS.with(|n| n.get()) - before;
        // At most 3 comparisons per byte (of the needle for the table, of the
        // text for the scan), for each of the exact and the stripped search.
        assert!(spent < 6 * (text.len() + secret.len()), "{spent}");
    }
}

/// A match across a format character that starts before a byte-exact one
/// and ends inside it, or the other way round, is masked as one range.
#[test]
fn test_skipping_and_exact_matches_that_overlap_are_one_range() {
    for (skips, exact, text) in [
        ("abcdef", "efghij", "k abc\u{200B}defghij k"),
        ("efghij", "abcdef", "k abcdefgh\u{200B}ij k"),
    ] {
        let r = SwappableRedactor::new(Box::new(PassThrough));
        r.add_secret_values(&[
            SecretString::from(skips.to_string()),
            SecretString::from(exact.to_string()),
        ]);
        assert_eq!(r.redact_text(text), "k [REDACTED] k", "{text:?}");
    }
}

/// The pattern rules see byte-exact replacements in turn only: overlapping
/// secrets whose merged range covers a key name do not take the value's
/// anchor away, and a secret the pattern rules would cut or drop a format
/// character from is still masked.
#[test]
fn test_ranges_on_top_take_nothing_from_the_pattern_rules() {
    let r = swappable("zz-long-prefix-pass");
    r.add_secret_values(&[SecretString::from("passwd".to_string())]);
    r.add_secret_values(&[SecretString::from("wd=".to_string())]);
    let text = "zz-long-prefix-passwd=hunter2value y";
    let shown = r.redact_text(text);
    assert!(!shown.contains("hunter2value"), "{shown:?}");
    assert!(!shown.contains("passwd"), "{shown:?}");
    // The pattern rules mask a part of the split secret; its rest goes too.
    let r = swappable("password=zq1 tailpart");
    let shown = r.redact_text("password=z\u{200B}q1 tailpart\nend");
    assert_eq!(shown, "[REDACTED]\nend");
    // The same for command output, stdout and stderr, behind invalid UTF-8.
    let out = ssh_manager_core::ssh::CommandOutput {
        stdout: b"\xff password=z\xe2\x80\x8bq1 tailpart\nend".to_vec(),
        stderr: "password=z\u{200B}q1 tailpart\nend".into(),
        exit_code: Some(3),
        truncated: true,
    };
    let red = r.redact(&out);
    assert_eq!(red.stdout, "\u{FFFD} [REDACTED]\nend".as_bytes());
    assert_eq!(red.stderr, b"[REDACTED]\nend");
    assert_eq!((red.exit_code, red.truncated), (Some(3), true));
}

#[test]
fn test_session_secret_of_format_characters_only_is_still_masked() {
    let r = swappable("\u{200B}\u{FEFF}");
    assert_eq!(r.redact_text("a \u{200B}\u{FEFF} b"), "a [REDACTED] b");
    assert_eq!(r.redact_text("a \u{200B} b"), "a \u{200B} b");
    let r = SwappableRedactor::new(Box::new(DefaultOutputRedactor::new()));
    r.replace_with_literals(
        Box::new(DefaultOutputRedactor::new()),
        &[SecretString::from("\u{200B}\u{200B}".to_string())],
    );
    assert_eq!(r.redact_text("x \u{200B}\u{200B} y"), "x [REDACTED] y");
}

#[test]
fn test_format_characters_next_to_a_session_secret_are_dropped() {
    let r = swappable("zq-session-secret-42");
    assert_eq!(
        r.redact_text("\u{200B}zq-session-secret-42\u{200B}"),
        "[REDACTED]"
    );
    assert_eq!(
        r.redact_text("a\u{200B}b zq-session-secret-42"),
        "a\u{200B}b [REDACTED]"
    );
}

/// A secret of format characters only, found inside another secret's match
/// in the text, does not cut that match apart, whatever order they were
/// added in.
#[test]
fn test_format_only_secret_does_not_cut_a_longer_secret_apart() {
    for flip in [false, true] {
        let r = SwappableRedactor::new(Box::new(DefaultOutputRedactor::new()));
        let mut set = vec![
            SecretString::from("\u{200B}\u{200B}".to_string()),
            SecretString::from("zq 1x".to_string()),
        ];
        if flip {
            set.reverse();
        }
        r.add_secret_values(&set);
        assert_eq!(
            r.redact_text("a=zq\u{200B}\u{200B} 1x b"),
            "a=[REDACTED] b",
            "{flip}"
        );
        assert_eq!(r.redact_text("x \u{200B}\u{200B} y"), "x [REDACTED] y");
    }
}

/// A secret with fewer than four visible bytes, a mostly invisible one, or
/// one that starts or ends with a format character keeps the byte-exact
/// match it had: it does not mask its few visible characters elsewhere,
/// which would remove the anchors the pattern rules need.
#[test]
fn test_short_or_mostly_invisible_secret_stays_byte_exact() {
    for secret in [
        "\u{200B}a\u{200B}",
        "a\u{200B}b",
        "p\u{200B}w",
        "\u{200B}\u{200B}\u{200B}ab\u{200B}",
    ] {
        let r = swappable(secret);
        let text = "ab password=hunter2value pw\n-----BEGIN PRIVATE KEY-----\nabcdwpMIIE\n-----END PRIVATE KEY-----";
        let plain = DefaultOutputRedactor::new().redact_text(text);
        assert_eq!(r.redact_text(text), plain, "{secret:?}");
        assert_eq!(
            r.redact_text(&format!("k {secret} k")),
            "k [REDACTED] k",
            "{secret:?}"
        );
    }
}

/// What the live view shows of `raw`, arriving in chunks of `chunk` bytes.
fn live_view(redactor: &SwappableRedactor, raw: &str, chunk: usize) -> String {
    let mut live = LiveOutputRedactor::new();
    let mut shown = String::new();
    for part in raw.as_bytes().chunks(chunk) {
        live.push(part);
        shown.push_str(&live.release(redactor));
    }
    shown
}

fn with_secrets(secrets: &[&str]) -> SwappableRedactor {
    let r = SwappableRedactor::new(Box::new(DefaultOutputRedactor::new()));
    for secret in secrets {
        r.add_secret_values(&[SecretString::from(secret.to_string())]);
    }
    r
}

/// Two overlapping secrets are one placeholder, so the lines up to a cut inside
/// the second one can look the same as the start of the whole redaction. The
/// live view must hold them back, at every chunk size. What follows repeats the
/// shown part and turns out to be a third secret later.
#[test]
fn test_live_view_holds_lines_inside_an_overlapping_secret() {
    // No pattern rules: they would mask a word that stands directly behind a
    // placeholder.
    let r = SwappableRedactor::new(Box::new(PassThrough));
    r.add_secret_values(
        &[
            "k-one\nk-two\n",
            "k-two\nPARTTWO\nPARTTHREE\n",
            "PARTTWO\nPARTFOUR",
        ]
        .map(|s| SecretString::from(s.to_string())),
    );
    // Also behind lines that are already released, so the cut lies behind a
    // context.
    // Empty lines: a position without the context would still be a line end.
    let earlier = "\n".repeat(100);
    for (head, split) in ["", earlier.as_str()]
        .into_iter()
        .flat_map(|head| [(head, "PARTTWO"), (head, "PART\u{200B}TWO")])
    {
        let raw = format!("{head}k-one\nk-two\n{split}\nPARTTHREE\n{split}\nPARTFOUR\nend\nlast\n");
        assert!(!r.redact_text(&raw).contains(split), "precondition");
        for chunk in 1..=raw.len() {
            let shown = live_view(&r, &raw, chunk);
            assert!(!shown.contains(split), "chunk {chunk}: {shown:?}");
        }
        let shown = live_view(&r, &raw, raw.len());
        assert!(shown.starts_with(&format!("{head}[REDACTED]")), "{shown:?}");
    }
}

/// The check of before issue #1956 stays: a pattern rule match across the cut
/// holds the lines back, although the marked redaction looks the same.
#[test]
fn test_cut_held_back_by_the_rules_on_the_byte_exact_masking() {
    struct TwoLines;
    impl OutputRedactor for TwoLines {
        fn redact(
            &self,
            output: &ssh_manager_core::ssh::CommandOutput,
        ) -> ssh_manager_core::ssh::CommandOutput {
            output.clone()
        }
        fn redact_text(&self, text: &str) -> String {
            text.replace("open\nclose", "*")
        }
    }
    let r = SwappableRedactor::new(Box::new(TwoLines));
    let text = "zq-secret open\nclose\n";
    let cut = "zq-secret open\n".len();
    assert!(r.cut_is_settled(text, cut), "no session secret");
    r.add_secret_values(&[SecretString::from("zq-secret")]);
    assert!(!r.cut_is_settled(text, cut));
    assert!(r.cut_is_settled(text, text.len()));
}

/// What the pattern redactor holds back stays held back.
#[test]
fn test_cut_held_back_by_the_inner_redactor() {
    struct Holds;
    impl OutputRedactor for Holds {
        fn redact(
            &self,
            output: &ssh_manager_core::ssh::CommandOutput,
        ) -> ssh_manager_core::ssh::CommandOutput {
            output.clone()
        }
        fn redact_text(&self, text: &str) -> String {
            text.to_string()
        }
        fn cut_is_settled(&self, _text: &str, _cut: usize) -> bool {
            false
        }
    }
    let r = SwappableRedactor::new(Box::new(Holds));
    assert!(!r.cut_is_settled("a\nb\n", 2));
}

/// A secret that is the start of a longer one does not shorten its match where
/// a format character splits both. No pattern rules: they would mask the rest
/// behind the placeholder anyway.
#[test]
fn test_prefix_secret_does_not_shorten_the_longer_one() {
    let r = SwappableRedactor::new(Box::new(PassThrough));
    r.add_secret_values(
        &["zq-head-and-tail", "zq-head"].map(|s| SecretString::from(s.to_string())),
    );
    assert_eq!(
        r.redact_text("a=zq-\u{200B}head-and-tail b"),
        "a=[REDACTED] b"
    );
}

/// The start of the secret repeated in front of it, and a secret that overlaps
/// itself.
#[test]
fn test_repeated_starts_and_self_overlaps_are_masked() {
    let shown = |secret: &str, text: &str| {
        let r = SwappableRedactor::new(Box::new(PassThrough));
        r.add_secret_values(&[SecretString::from(secret.to_string())]);
        r.redact_text(text)
    };
    assert_eq!(shown("aabc-value", "x aaabc-value y"), "x a[REDACTED] y");
    assert_eq!(shown("zqzq", "a=zqzqzq b"), "a=[REDACTED] b");
}

/// Longest first decides what the pattern rules see: the shorter secret, put in
/// first, would cut the key name that the longer one leaves. Both ways of
/// setting the secrets.
#[test]
fn test_longest_secret_is_replaced_first() {
    let secrets = ["ab-pass", "zq-long-head-ab"];
    let text = "zq-long-head-ab-password = hunter2value";
    let added = with_secrets(&secrets);
    let rebuilt = with_secrets(&[]);
    rebuilt.replace_with_literals(
        Box::new(DefaultOutputRedactor::new()),
        &secrets.map(SecretString::from),
    );
    for r in [added, rebuilt] {
        let shown = r.redact_text(text);
        assert!(!shown.contains("hunter2value"), "{shown:?}");
    }
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(40))]

    /// Secrets that cross or nest are masked as one run, with nothing of
    /// either left visible, whichever was added first and whatever the
    /// secrets are made of. The inner redactor passes everything through,
    /// so only the run merging can hide a rest.
    #[test]
    fn overlapping_session_secrets_are_masked_as_one_run(
        pieces in proptest::collection::vec(
            proptest::sample::select(vec!["a", "b", "zq", "secret", "\u{200B}", "\u{AD}", "\u{FEFF}"]), 2..9),
        cut in (0usize..8, 1usize..9),
        nested in proptest::bool::ANY,
        flip in proptest::bool::ANY,
    ) {
        use secrecy::SecretString;
        let n = pieces.len();
        let (i, j) = (cut.0 % (n - 1), 1 + cut.0 % (n - 1));
        let (i, j) = if nested { (i.min(n - 1), (i + 1 + cut.1 % (n - i)).min(n)) } else { (i, j.max(i + 1)) };
        let whole = pieces.concat();
        let (first, second) = if nested {
            (whole.clone(), pieces[i..j].concat())
        } else {
            (pieces[..j].concat(), pieces[i..].concat())
        };
        let mut set = vec![SecretString::from(first.clone()), SecretString::from(second.clone())];
        if flip { set.reverse(); }
        let r = SwappableRedactor::new(Box::new(PassThrough));
        r.add_secret_values(&set);
        proptest::prop_assert_eq!(
            r.redact_text(&format!("pre {whole} post")),
            "pre [REDACTED] post",
            "{:?} {:?}", first, second
        );
    }

    /// Secrets that appear in the text as given are each replaced whole,
    /// whatever they are made of and in whichever order they come.
    #[test]
    fn session_secrets_are_masked_whole_when_they_appear_as_given(
        first in proptest::collection::vec(
            proptest::sample::select(vec!["a", "b", "zq", "secret", "\u{200B}", "\u{AD}", "\u{FEFF}"]), 1..8),
        second in proptest::collection::vec(
            proptest::sample::select(vec!["a", "b", "zq", "secret", "\u{200B}", "\u{AD}", "\u{FEFF}"]), 1..8),
    ) {
        use secrecy::SecretString;
        let (first, second) = (first.concat(), second.concat());
        let r = SwappableRedactor::new(Box::new(ssh_manager_core::ai::DefaultOutputRedactor::new()));
        r.add_secret_values(&[SecretString::from(first.clone()), SecretString::from(second.clone())]);
        let shown = r.redact_text(&format!("pre {first} mid {second} post"));
        proptest::prop_assert_eq!(&shown, "pre [REDACTED] mid [REDACTED] post", "{:?} {:?}", first, second);
    }
}

/// Secrets and text are drawn independently from these, so matches across
/// format characters, byte-exact ones and pattern matches all cross.
const PIECES: [&str; 12] = [
    "a",
    "b",
    "zq",
    "pass",
    "word",
    "=",
    " ",
    "\n",
    "password=",
    "hunter2value",
    "\u{200B}",
    "\u{AD}",
];

/// Byte-exact masking as `develop` does it, then the pattern rules.
fn byte_exact_only(secrets: &[String], text: &str) -> String {
    let mut sorted: Vec<&String> = secrets.iter().filter(|s| !s.is_empty()).collect();
    sorted.sort_by_key(|s| std::cmp::Reverse(s.len()));
    let mut out = text.to_string();
    for secret in sorted {
        out = out.replace(secret.as_str(), "[REDACTED]");
    }
    default_redactor().redact_text(&out)
}

/// What of `shown` is readable, without placeholders and format characters.
fn readable(shown: &str) -> Vec<char> {
    let text = shown.replace("[REDACTED]", "");
    let (bytes, _) = strip_format_chars(text.as_bytes());
    String::from_utf8_lossy(&bytes).chars().collect()
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(400))]

    /// Never less masked than byte-exact literal masking: what stays
    /// readable is a part of what stays readable there.
    #[test]
    fn never_less_masked_than_byte_exact_masking(
        secrets in proptest::collection::vec(
            proptest::collection::vec(proptest::sample::select(PIECES.to_vec()), 1..5), 1..4),
        text in proptest::collection::vec(proptest::sample::select(PIECES.to_vec()), 0..16),
    ) {
        let secrets: Vec<String> = secrets.iter().map(|s| s.concat()).collect();
        let text = text.concat();
        let r = SwappableRedactor::new(Box::new(Shared));
        r.add_secret_values(
            &secrets.iter().map(|s| SecretString::from(s.clone())).collect::<Vec<_>>());
        let (shown, before) = (r.redact_text(&text), byte_exact_only(&secrets, &text));
        let mut rest = readable(&before).into_iter();
        for c in readable(&shown) {
            proptest::prop_assert!(
                rest.any(|b| b == c),
                "{:?} {:?}: {:?} vs {:?}", secrets, text, shown, before
            );
        }
    }

    /// Without pattern rules, exactly the bytes are masked that some
    /// secret matches, checked by trying every start position.
    #[test]
    fn masks_every_match_a_search_from_each_position_finds(
        secrets in proptest::collection::vec(
            proptest::collection::vec(proptest::sample::select(vec![
                "a", "b", "zq", "\u{200B}", "\u{AD}"]), 1..5), 1..4),
        text in proptest::collection::vec(
            proptest::sample::select(vec!["a", "b", "zq", "c", "\u{200B}", "\u{AD}"]), 0..20),
    ) {
        let secrets: Vec<String> = secrets.iter().map(|s| s.concat()).collect();
        let text = text.concat();
        let bytes = text.as_bytes();
        let mut expected = vec![false; bytes.len()];
        for secret in &secrets {
            let visible = Literal::new(secret.as_bytes()).visible;
            for start in 0..bytes.len() {
                if bytes[start..].starts_with(secret.as_bytes()) {
                    expected[start..start + secret.len()].fill(true);
                }
                let Some(visible) = &visible else { continue };
                for end in start + visible.len() + 1..=bytes.len() {
                    let part = &bytes[start..end];
                    let (stripped, at) = strip_format_chars(part);
                    if &stripped == visible
                        && at.first() == Some(&0)
                        && at.last() == Some(&(part.len() - 1))
                    {
                        expected[start..end].fill(true);
                    }
                }
            }
        }
        let r = SwappableRedactor::new(Box::new(PassThrough));
        r.add_secret_values(
            &secrets.iter().map(|s| SecretString::from(s.clone())).collect::<Vec<_>>());
        // Every visible byte of the input outside a match stays, and no
        // other (the alphabet has no byte of the placeholder).
        let kept: Vec<u8> = bytes.iter().zip(&expected)
            .filter(|(_, masked)| !**masked).map(|(b, _)| *b).collect();
        let shown = r.redact_text(&text).replace("[REDACTED]", "");
        proptest::prop_assert_eq!(
            strip_format_chars(shown.as_bytes()).0,
            strip_format_chars(&kept).0,
            "{:?} {:?}", secrets, text
        );
    }
}
