//! Redactor tests for issue #1951: whole secret key names, multi-word
//! passphrases and YAML block scalars (Spec 0095).

use super::*;

fn redact(text: &str) -> String {
    DefaultOutputRedactor::new().redact_text(text)
}

#[test]
fn test_redactor_masks_value_of_secret_key_names_and_keeps_the_name() {
    for (input, name, secret) in [
        ("SECRET_KEY=abc123", "SECRET_KEY=", "abc123"),
        ("APP_KEY=base64:dGVzdA==", "APP_KEY=", "dGVzdA"),
        ("ENCRYPTION_KEY=0123abcd", "ENCRYPTION_KEY=", "0123abcd"),
        (
            r#"{"apiKey": "sk-test-123"}"#,
            r#""apiKey": "#,
            "sk-test-123",
        ),
        ("clientSecret: s3cr3t", "clientSecret: ", "s3cr3t"),
        ("db_password=hunter2", "db_password=", "hunter2"),
        ("SIGNING-KEY=zzz999", "SIGNING-KEY=", "zzz999"),
    ] {
        let out = redact(input);
        assert!(!out.contains(secret), "{input} -> {out}");
        assert!(
            out.starts_with(&input[..input.find(name).unwrap()]),
            "{out}"
        );
        assert!(
            out.contains(&format!("{name}[REDACTED]")),
            "{input} -> {out}"
        );
    }
    // The value stops at the closing quote / the line end.
    assert_eq!(
        redact(r#"{"apiKey": "sk-1", "name": "x"}"#),
        r#"{"apiKey": [REDACTED], "name": "x"}"#
    );
    assert_eq!(
        redact("SECRET_KEY=abc123\nnext=visible"),
        "SECRET_KEY=[REDACTED]\nnext=visible"
    );
}

#[test]
fn test_redactor_masks_whole_multi_word_passphrase() {
    let out = redact("passphrase: correct horse battery staple");
    for word in ["correct", "horse", "battery", "staple"] {
        assert!(!out.contains(word), "{out}");
    }
    let out = redact("db_passphrase=correct horse battery staple\nnext: visible");
    assert_eq!(out, "db_passphrase=[REDACTED]\nnext: visible");
    let out = redact("password = \"two words\" tail");
    assert!(!out.contains("two words"), "{out}");
}

#[test]
fn test_redactor_masks_yaml_block_scalar_up_to_the_dedent() {
    for key in ["password: |", "password: |-", "password: >", "password: >-"] {
        let out = redact(&format!("{key}\n  alpha bravo\n  charlie\nnext: visible"));
        for word in ["alpha", "bravo", "charlie"] {
            assert!(!out.contains(word), "{key}: {out}");
        }
        assert!(out.ends_with("\nnext: visible"), "{key}: {out}");
    }
    // Nested key: the sibling at the key's own indent stays readable.
    let out = redact("db:\n  password: |\n    alpha\n    bravo\n  user: root\n");
    assert!(!out.contains("alpha") && !out.contains("bravo"), "{out}");
    assert!(out.contains("  user: root\n"), "{out}");
    // Blank line inside the block, CRLF.
    let out = redact("password: |\r\n  alpha\r\n\r\n  bravo\r\nnext: visible");
    assert!(!out.contains("alpha") && !out.contains("bravo"), "{out}");
    assert!(out.ends_with("next: visible"), "{out}");
}

#[test]
fn test_redactor_leaves_non_secret_key_names_alone() {
    for text in [
        "primary_key=id",
        "sort_key=name",
        "cache_key=abc",
        "foreign_key=fk_users",
        "ssh_key_path=/home/u/.ssh/id",
        "key=value",
        // Documented limit (ADR 0087 §5): a space-separated value.
        "mysql -u root --password mydb",
    ] {
        assert_eq!(redact(text), text);
    }
}

#[test]
fn test_redactor_masks_extended_key_names_in_query_parameters() {
    let out = redact("https://h/x?apiKey=abc@def&z=1");
    assert!(!out.contains("abc@def") && !out.contains("def"), "{out}");
    assert!(out.contains("apiKey=[REDACTED]"), "{out}");
    let out = redact("https://h/x?db_password=abc@def");
    assert!(!out.contains("def"), "{out}");
}

#[test]
fn test_redactor_still_masks_a_keyword_right_after_a_quoted_value() {
    let out = redact(r#"password="a"password=b"#);
    assert!(!out.contains("=b"), "{out}");
}

/// The end-of-line value must not swallow the `default` anchor of a
/// multi-line netrc entry that follows on the same line.
#[test]
fn test_redactor_end_of_line_value_keeps_the_netrc_anchor_working() {
    let out = redact(" password=aaaaaaaa  default\n\tlogin aaa\n\tpassword \"bbbbbbbb\" a\n");
    assert!(
        !out.contains("aaaaaaaa") && !out.contains("bbbbbbbb"),
        "{out}"
    );
}

// --- Review round: nothing that develop masked may become visible ---------

/// Every family whose rule needs its anchor still sees it when a key name or
/// a password value comes first on the line.
#[test]
fn test_redactor_key_name_rules_keep_every_anchor_family_working() {
    for (input, secret) in [
        (
            "db_token: Bearer abcdefghijklmnop1234",
            "abcdefghijklmnop1234",
        ),
        (
            "my_secret=Authorization: Basic dXNlcjpwYXNzd29yZA==",
            "dXNlcjpwYXNzd29yZA",
        ),
        ("secret_key=1 sshpass -p topsecret99 ssh h", "topsecret99"),
        ("api_key=x htpasswd -b f user pw12345678", "pw12345678"),
        ("password=aaaa curl -u user:pass1234x http://x", "pass1234x"),
        ("password=a mysql -u root -pHUNTER22 db", "HUNTER22"),
        (
            "secret_key=1 machine h login u password sekret9999",
            "sekret9999",
        ),
        (
            "passphrase=a default\n\tlogin aaa\n\tpassword bbbbbbbb a\n",
            "bbbbbbbb",
        ),
    ] {
        let out = redact(input);
        assert!(!out.contains(secret), "{input} -> {out}");
    }
}

/// A value on the next line stays masked, also for a blank-only remainder.
#[test]
fn test_redactor_masks_a_value_on_the_next_line() {
    for input in [
        "password:\nhunter2",
        "password:   \nhunter2",
        "db_password=\nhunter2",
        "db_password:  \n  hunter2",
        "passphrase=\nhunter2 and more",
    ] {
        let out = redact(input);
        assert!(!out.contains("hunter2"), "{input} -> {out}");
    }
}

/// The early query-parameter rule keeps the plain keywords: a userinfo
/// password that contains `?apiKey=…@` is still read as userinfo.
#[test]
fn test_redactor_query_rule_with_extended_names_does_not_cut_userinfo() {
    let out = redact("https://user:pa?apiKey=abc@ss@host/x");
    assert!(!out.contains("pa?") && !out.contains("abc"), "{out}");
    assert!(out.contains("@host/x"), "{out}");
}

/// A password value stops nowhere before the line end: a `machine`/`default`
/// word inside it is no reason to keep the rest.
#[test]
fn test_redactor_passphrase_with_netrc_words_is_masked_to_the_line_end() {
    let out = redact("passphrase: correct machine horse battery");
    for word in ["correct", "horse", "battery"] {
        assert!(!out.contains(word), "{out}");
    }
}

/// Password words of every language the keyword rule knows extend to the
/// line end, including the NFD spelling.
#[test]
fn test_redactor_multi_word_value_for_every_password_keyword() {
    use crate::ai::keywords::PASSWORD_KEYWORDS;
    let mut keys = Vec::new();
    for (_, words) in PASSWORD_KEYWORDS {
        for w in *words {
            for spelling in [
                w.to_string(),
                w.replace('\'', "\u{2019}"),
                super::keywords::nfd_for_tests(w),
            ] {
                keys.push(spelling.replace(' ', "_"));
            }
        }
    }
    // One text with one line per spelling keeps the test fast.
    let input: String = keys
        .iter()
        .map(|k| format!("{k}: zxqv wvut srqp\nnext: visible\n"))
        .collect();
    let out = redact(&input);
    assert!(!out.contains("wvut") && !out.contains("srqp"), "{out}");
    assert_eq!(out.matches("next: visible").count(), keys.len(), "{out}");
    assert!(keys.len() > 100);
}

#[test]
fn test_password_keywords_are_a_subset_with_every_language() {
    use crate::ai::keywords::{CREDENTIAL_KEYWORDS, PASSWORD_KEYWORDS};
    for (lang, all) in CREDENTIAL_KEYWORDS {
        let pw = PASSWORD_KEYWORDS
            .iter()
            .find(|(l, _)| l == lang)
            .unwrap_or_else(|| panic!("{lang} has no password keyword"));
        assert!(!pw.1.is_empty());
        for w in pw.1 {
            assert!(all.contains(w), "{lang}: {w} is not a credential keyword");
        }
    }
}

/// A block scalar ends at the first line that is not indented deeper than
/// the key line, whatever the depth or the kind of indentation.
#[test]
fn test_redactor_block_scalar_ends_at_the_first_line_that_is_not_deeper() {
    for depth in [0usize, 1, 7, 8, 9, 12, 20, 32] {
        let pad = " ".repeat(depth);
        let input = format!(
            "{pad}password: |\n{pad}  alpha\n{pad}   bravo\n{pad}user: root\n{pad}pw2: vis"
        );
        let out = redact(&input);
        assert!(
            !out.contains("alpha") && !out.contains("bravo"),
            "{depth}: {out}"
        );
        assert!(
            out.contains(&format!("{pad}user: root\n{pad}pw2: vis")),
            "{depth}: {out}"
        );
    }
    // Deeper than the exact rules: the body is masked, siblings may go too.
    let out = redact(&format!("{0}password: |\n{0}  alpha", " ".repeat(40)));
    assert!(!out.contains("alpha"), "{out}");
    // Tabs.
    let out = redact("\t\tpassword: |\n\t\t\talpha\n\t\t\tbravo\n\t\tuser: root");
    assert!(!out.contains("alpha") && !out.contains("bravo"), "{out}");
    assert!(out.ends_with("\t\tuser: root"), "{out}");
    // A prefixed name takes the same path.
    let out = redact("      db_password: |\n        alpha\n      user: root");
    assert!(!out.contains("alpha"), "{out}");
    assert!(out.ends_with("      user: root"), "{out}");
}

/// `\r\r\n` and a lone `\r` end a line like `\n`.
#[test]
fn test_redactor_handles_odd_line_ends() {
    let out = redact("password: |\r\r\n  alpha\r\r\n  bravo\r\r\nnext: visible");
    assert!(!out.contains("alpha") && !out.contains("bravo"), "{out}");
    assert!(out.ends_with("next: visible"), "{out}");
    let out = redact("password: |\r  alpha\r  bravo\rnext: visible");
    assert!(!out.contains("alpha") && !out.contains("bravo"), "{out}");
    assert!(out.ends_with("next: visible"), "{out}");
    let out = redact("passphrase: correct horse\r\rnext: visible");
    assert!(
        !out.contains("horse") && out.ends_with("next: visible"),
        "{out}"
    );
    let out = redact("db_passphrase=correct horse\rnext: visible");
    assert!(
        !out.contains("horse") && out.ends_with("next: visible"),
        "{out}"
    );
}

/// An unquoted word that starts with a quote that never closes is a value
/// like any other: it runs to the end of the line.
#[test]
fn test_redactor_unterminated_quote_masks_to_the_line_end() {
    let out = redact("password: \"alpha bravo\nnext: visible");
    assert!(!out.contains("alpha") && !out.contains("bravo"), "{out}");
    assert!(out.ends_with("next: visible"), "{out}");
}

/// A block scalar keeps its placeholder when it has no body.
#[test]
fn test_redactor_block_scalar_marker_never_shows() {
    for input in ["password: |", "password: |\nnext: v", "db_password: >-\n"] {
        let out = redact(input);
        assert!(
            !out.contains('\u{E000}') && !out.contains('\u{E001}'),
            "{out}"
        );
    }
}

// --- Review round 2 ---------------------------------------------------------

/// A keyword at the end of a name is matched where the keyword rule always
/// matched it, with the same value: the one word, a quoted value or an HTTP
/// credential, also on the next line. The name stays readable.
#[test]
fn test_redactor_prefixed_keyword_names_are_masked_early_and_stay_readable() {
    for (input, secret) in [
        ("POSTGRES_PASSWORD=hunter2x", "hunter2x"),
        (
            "db_token: Bearer abcdefghijklmnop1234",
            "abcdefghijklmnop1234",
        ),
        (
            "my_secret: Authorization: Basic dXNlcjpwYXNz",
            "dXNlcjpwYXNz",
        ),
        ("x-api-token:\n  hunter2x", "hunter2x"),
        (r#""dbPassword": "hunter2x""#, "hunter2x"),
        ("db_password='hunter two'", "hunter"),
    ] {
        let out = redact(input);
        assert!(!out.contains(secret), "{input} -> {out}");
    }
    assert_eq!(
        redact("POSTGRES_PASSWORD=x1"),
        "POSTGRES_PASSWORD=[REDACTED]"
    );
    // Text glued to the left of a keyword belongs to the name.
    assert_eq!(redact("xxpassword=hunter2"), "xxpassword=[REDACTED]");
}

/// The value of a name rule that is new to the redactor is never another key:
/// a key on the next line keeps its own rule.
#[test]
fn test_redactor_name_rule_does_not_take_the_next_key_as_its_value() {
    for input in [
        "SECRET_KEY:\n  password: hunter2x",
        "SECRET_KEY=\npassword=hunter2x",
        "password_file:\n  token: hunter2x",
        "{\"apiKey\":\n \"password\": \"hunter2x\"}",
    ] {
        let out = redact(input);
        assert!(!out.contains("hunter2x"), "{input} -> {out}");
    }
    assert_eq!(
        redact("SECRET_KEY=\nnext: visible"),
        "SECRET_KEY=\nnext: visible"
    );
}

/// Session literals (the sudo password) run before the built-in rules, so a
/// multi-word literal after a new-style key is masked as a whole.
#[test]
fn test_redactor_session_literals_run_before_the_key_name_rules() {
    let literal = regex::Regex::new(&regex::escape("my sudo phrase")).unwrap();
    let redactor = DefaultOutputRedactor::with_extra_patterns(vec![literal]);
    for input in [
        "SECRET_KEY=my sudo phrase",
        "password_file: my sudo phrase",
        "APP_KEY=my sudo phrase and more",
    ] {
        let out = redactor.redact_text(input);
        assert!(!out.contains("sudo") && !out.contains("phrase"), "{out}");
    }
}

/// A password word marker survives a name rule in front of it, and the rest of
/// the line is masked after any blank (not only a space or a tab).
#[test]
fn test_redactor_end_of_line_value_keeps_its_marker_and_stops_at_the_line_end() {
    for input in [
        "secret_key: password: alpha bravo charlie",
        "token_file=password=alpha bravo charlie",
        "password: alpha\u{a0}bravo charlie",
        "password: alpha\u{2003}bravo charlie",
        "password: alpha\u{b}bravo charlie",
        "db_password=alpha\u{3000}bravo charlie",
    ] {
        let out = redact(&format!("{input}\nnext: visible"));
        assert!(
            !out.contains("bravo") && !out.contains("charlie"),
            "{input:?} -> {out:?}"
        );
        assert!(out.ends_with("\nnext: visible"), "{input:?} -> {out:?}");
    }
}

/// A block scalar header behind a name rule keeps its marker, too.
#[test]
fn test_redactor_block_scalar_behind_a_name_rule_is_masked() {
    let out = redact("secret_key: password: |\n  alpha\n  bravo\nnext: visible");
    assert!(!out.contains("alpha") && !out.contains("bravo"), "{out}");
    assert!(out.ends_with("\nnext: visible"), "{out}");
}
