//! Redactor tests for issue #1951: whole secret key names, multi-word
//! passphrases and YAML block scalars (Spec 0095).

use super::*;
use crate::ai::redactor::REDACTED_PLACEHOLDER;
use crate::ai::redactor_reference::OutputRedactor as _;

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
        ("SIGNING-KEY=zzz999", "SIGNING-KEY=", "zzz999"),
        ("password_file=/run/s3cr3t", "password_file=", "s3cr3t"),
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
    // A keyword directly in front of the separator is the rule list's, whose
    // output is unchanged (it may take part of the name with it).
    for (input, secret) in [
        ("clientSecret: s3cr3t", "s3cr3t"),
        ("db_password=hunter2", "hunter2"),
    ] {
        let out = redact(input);
        assert!(!out.contains(secret), "{input} -> {out}");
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
    assert_eq!(out, "db_[REDACTED]\nnext: visible");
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

/// A userinfo password that contains `?apiKey=…@` stays masked as userinfo;
/// the query rule only adds to it (the rest after the last `@` goes with it).
#[test]
fn test_redactor_query_rule_with_extended_names_does_not_cut_userinfo() {
    let out = redact("https://user:pa?apiKey=abc@ss@host/x");
    assert!(!out.contains("pa?") && !out.contains("abc"), "{out}");
    assert!(out.starts_with("https://user:[REDACTED]@"), "{out}");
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
    // Text glued to the left of a keyword is masked as before the pass.
    let out = redact("xxpassword=hunter2");
    assert!(!out.contains("hunter2"), "{out}");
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

// --- Round 4: the union of the rule list and the second pass ---------------

/// Everything the frozen reference redactor hides stays hidden: for each
/// input, the secret is gone in the reference and therefore in the live one.
#[test]
fn test_redactor_never_shows_what_the_rule_list_hides() {
    let reference = crate::ai::redactor_reference::DefaultOutputRedactor::new();
    for (input, secret) in [
        ("xxpassword=hunter2", "hunter2"),
        ("db_password=hunter2 and more", "hunter2"),
        ("token: Bearer abcdefghijklmnop1234", "Bearer"),
        ("password=aaaa curl -u user:pass1234x http://x", "pass1234x"),
        ("secret_key=1 sshpass -p topsecret99 ssh h", "topsecret99"),
        ("https://u:Geheim&token=b@h/x", "Geheim"),
        ("SECRET_KEY=abc password=hunter2", "hunter2"),
    ] {
        assert!(
            !reference.redact_text(input).contains(secret),
            "reference leaks {secret} in {input}"
        );
        let out = redact(input);
        assert!(!out.contains(secret), "{input} -> {out}");
    }
}

/// What the rule list alone masks (develop's redactor), for the differential
/// checks below.
fn rules_only(text: &str) -> String {
    crate::ai::redactor_apply::redact_rules_only(text, &crate::ai::redactor::built_in_patterns())
}

/// `true` if the readable text of `out` (placeholders removed) is a
/// subsequence of the readable text of `base`: `out` shows nothing that `base`
/// hides.
fn shows_no_more_than(out: &str, base: &str) -> bool {
    let strip = |s: &str| s.replace(REDACTED_PLACEHOLDER, "");
    let base = strip(base);
    let mut rest = base.chars();
    strip(out).chars().all(|c| rest.any(|b| b == c))
}

/// The union decision (ADR 0180): the result never shows more than the rule
/// list alone, for the inputs of the earlier rounds on which an ordered rule
/// list lost a mask: text glued to the left of a keyword (the rule list masks
/// it with the value), an empty bare key next to the next key, an auth scheme
/// before a command-line password, a session literal inside a private key.
#[test]
fn test_redactor_never_shows_more_than_the_rule_list_alone() {
    for input in [
        "xxpassword=hunter2",
        "x_x-passwordfile=hunter2",
        "\"a\"password=hunter2",
        "xxpassphrase: hunter2 two",
        "abc123password: hunter2\nnext: visible",
        "password:\nnext: visible",
        "password:\n  next: visible",
        "SECRET_KEY=\nnext: visible",
        "APP_KEY:\ntoken: hunter2x",
        "my_token: Bearer abcdefghijklmnop;mysql -pHUNTER22 db",
        "api_token: Bearer a; machine h login u password sekret9999",
        "db_secret=Bearer abc && sshpass -p topsecret99 ssh h",
        "https://u:Geheim&token=b@h/x",
        "POSTGRES_PASSWORD=x1 and more",
        "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEAbody\n-----END RSA PRIVATE KEY-----",
    ] {
        let out = redact(input);
        assert!(
            shows_no_more_than(&out, &rules_only(input)),
            "{input:?} -> {out:?}, rule list alone: {:?}",
            rules_only(input)
        );
    }
    // The glued text goes with the value, as the rule list does it.
    assert_eq!(
        redact("xxpassword=hunter2"),
        rules_only("xxpassword=hunter2")
    );
}

/// (b) Requirement 3 under a bare parent key: the line of the value is masked
/// to its end, and a prefixed name with its value on the next line as well.
#[test]
fn test_redactor_rest_of_line_under_a_keyword_parent_and_on_the_next_line() {
    for input in [
        "password:\n  user: alpha bravo charlie",
        "password:\n  alpha bravo charlie",
        "db_password:\n  alpha bravo charlie",
        "x-passphrase=\nalpha bravo charlie",
        "password: \"alpha\" bravo charlie",
    ] {
        let out = redact(&format!("{input}\nnext: visible"));
        assert!(
            !out.contains("bravo") && !out.contains("charlie"),
            "{input:?} -> {out:?}"
        );
        assert!(out.ends_with("\nnext: visible"), "{input:?} -> {out:?}");
    }
}

/// (c) New-style child keys in nested JSON or YAML flow mappings and under a
/// parent whose name is a keyword.
#[test]
fn test_redactor_masks_new_style_child_keys_in_nested_values() {
    for (input, secret) in [
        (
            r#"{"credentials": {"apiKey": "s3cr3tvalue"}}"#,
            "s3cr3tvalue",
        ),
        (
            r#"{"password": {"SECRET_KEY": "s3cr3tvalue"}}"#,
            "s3cr3tvalue",
        ),
        ("token: {APP_KEY: s3cr3tvalue, user: bob}", "s3cr3tvalue"),
        ("secret: { clientSecret: s3cr3tvalue }", "s3cr3tvalue"),
        ("credentials:\n  SECRET_KEY: s3cr3tvalue\n", "s3cr3tvalue"),
        ("password:\n  encryption_key=s3cr3tvalue", "s3cr3tvalue"),
    ] {
        let out = redact(input);
        assert!(!out.contains(secret), "{input} -> {out}");
    }
}

/// (d) The token after an auth scheme stops at a shell separator: a following
/// command-line or netrc password is still found.
#[test]
fn test_redactor_auth_scheme_value_does_not_hide_a_following_password() {
    for (input, secret) in [
        (
            "my_token: Bearer abcdefghijklmnop;mysql -pHUNTER22 db",
            "HUNTER22",
        ),
        (
            "db_secret=Bearer abc && sshpass -p topsecret99 ssh h",
            "topsecret99",
        ),
        (
            "x_token: Basic dXNlcjpwYXNz | htpasswd -b f u pw12345678",
            "pw12345678",
        ),
        (
            "api_token: Bearer a; machine h login u password sekret9999",
            "sekret9999",
        ),
    ] {
        let out = redact(input);
        assert!(!out.contains(secret), "{input} -> {out}");
    }
}

/// (e) Session literals cannot remove a built-in mask: a literal inside a
/// private key block leaves the block masked as a whole.
#[test]
fn test_redactor_session_literal_does_not_cut_a_built_in_mask() {
    let literal = regex::Regex::new("PRIVATE KEY").unwrap();
    let redactor = DefaultOutputRedactor::with_extra_patterns(vec![literal]);
    let pem =
        "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEAbody\n-----END RSA PRIVATE KEY-----";
    let out = redactor.redact_text(pem);
    assert!(!out.contains("MIIEow"), "{out}");
    let out = redactor.redact_text("SECRET_KEY=MIIEowIBAAKC PRIVATE KEY x");
    assert!(!out.contains("MIIEow"), "{out}");
}

/// An empty new-style key does not take the next key as its value, and the
/// next key keeps its own rule.
#[test]
fn test_redactor_empty_new_style_key_leaves_the_next_line_alone() {
    assert_eq!(
        redact("SECRET_KEY=\nnext: visible"),
        "SECRET_KEY=\nnext: visible"
    );
    assert_eq!(redact("APP_KEY:\ntoken: hunter2x"), "APP_KEY:\n[REDACTED]");
}

/// Text that a rule copies back from a capture group (the head of a
/// command-line password) is masked by the second pass when it holds a secret
/// key name's value, with and without escape sequences.
#[test]
fn test_redactor_masks_a_new_style_value_in_text_a_rule_copies_back() {
    for input in [
        "mysql SECRET_KEY=abc123 -pHUNTER22 db",
        "\x1b[1mmysql SECRET_KEY=abc123 -pHUNTER22 db",
        "mysql \x1b[2~SECRET_KEY=abc123 -pHUNTER22 db",
        "mysql -u root --apiKey=abc123 -pHUNTER22 db",
    ] {
        let out = redact(input);
        assert!(
            !out.contains("abc123") && !out.contains("HUNTER22"),
            "{input:?} -> {out:?}"
        );
        assert!(out.contains("mysql"), "{input:?} -> {out:?}");
    }
}

/// A new-style key inside the value of another key keeps its own value
/// masked, also when that value has several words.
#[test]
fn test_redactor_masks_names_ending_in_a_keyword_inside_other_values() {
    for (input, secret) in [
        (r#"{"apiKey": {"secretKey": "alpha bravo"}}"#, "bravo"),
        (
            r#"{"credentials":{"apiKey":{"secretKey":"alpha bravo"}}}"#,
            "bravo",
        ),
        (r#"{"apiKey": {"clientSecret": "alpha bravo"}}"#, "bravo"),
        ("secret: {db_token: alphabravo}", "alphabravo"),
        ("secret: { db_password: alphabravo }", "alphabravo"),
        ("token: {db_passphrase: \"alpha bravo\"}", "bravo"),
        ("password: {clientSecret: alpha bravo}", "bravo"),
    ] {
        let out = redact(input);
        assert!(!out.contains(secret), "{input} -> {out}");
    }
}

/// Key names may contain letters of any script.
#[test]
fn test_redactor_key_names_may_contain_non_ascii_letters() {
    for input in [
        "token_größe: abc123x",
        "api_key_é=abc123x",
        "passwort_größe=abc123x",
    ] {
        assert!(
            rules_only(input).contains("abc123x"),
            "precondition {input}"
        );
        let out = redact(input);
        assert!(!out.contains("abc123x"), "{input} -> {out}");
    }
}

/// The multi-word and block scalar rules also work on coloured output.
#[test]
fn test_redactor_second_pass_sees_through_escape_sequences() {
    let out = redact("\x1b[32mdb_passphrase\x1b[0m=correct horse battery\nnext: visible");
    assert!(
        !out.contains("horse") && !out.contains("battery"),
        "{out:?}"
    );
    assert!(out.ends_with("\nnext: visible"), "{out:?}");
    let out = redact("\x1b[1mSECRET_KEY\x1b[0m=abc123\nnext: visible");
    assert!(!out.contains("abc123"), "{out:?}");
    let out = redact("\x1b[36mpassword_file:\x1b[0m |\n  alpha\n  bravo\nnext: visible");
    assert!(!out.contains("alpha") && !out.contains("bravo"), "{out:?}");
    assert!(out.ends_with("\nnext: visible"), "{out:?}");
    let out = redact("\x1b[36m  password:\x1b[m >-\x1b[K\n    alpha\n  next: visible");
    assert!(!out.contains("alpha"), "{out:?}");
    assert!(out.ends_with("  next: visible"), "{out:?}");
}

/// A key that lies inside a secret the rule list masked as a whole is part of
/// that secret: its text is not read as a key of its own.
#[test]
fn test_redactor_key_inside_a_masked_secret_is_not_a_key_of_its_own() {
    let out = redact("root:$6$saltsalt$AKIAABCDEFGHIJKLMNOP0123SECRETTAIL:19000:...");
    assert_eq!(out, "root:[REDACTED]:19000:...");
}

/// A secret key name that is glued by punctuation to the value of a keyword
/// rule keeps its own value masked, also where the rule's token swallows the
/// key's name and leaves the rest (one case per separator class: base64 and
/// URL-safe characters, shell and URL punctuation, brackets, quotes).
#[test]
fn test_redactor_masks_a_key_glued_by_punctuation_to_a_rule_value() {
    for sep in [
        "+", "/", "=", ".", "~", "!", "#", "$", "%", "*", "@", ":", "\\", "]", ">", "^", "}", ")",
    ] {
        for head in [
            "AccountKey=abc",
            "Authorization: Basic abc",
            "mysql -u r -pabc",
        ] {
            let input = format!("{head}{sep}apiKey: xyzzy9 tail");
            let out = redact(&input);
            assert!(!out.contains("xyzzy9"), "{input:?} -> {out:?}");
        }
    }
    // A name character glued to the key still makes it part of the token.
    let out = redact("root:$6$saltsalt$AKIAABCDEFGHIJKLMNOP0123SECRETTAIL:19000:...");
    assert_eq!(out, "root:[REDACTED]:19000:...");
}

/// An empty key never reaches over a line break or a blank for a value, with
/// either kind of line end and with trailing blanks.
#[test]
fn test_redactor_empty_new_style_key_stops_at_every_line_end() {
    for input in [
        "SECRET_KEY=   \nnext: visible",
        "SECRET_KEY=\r\nnext: visible",
        "apiKey:\rnext: visible",
        "\"signing_key\":\t\nnext: visible",
    ] {
        let out = redact(input);
        assert!(out.ends_with("next: visible"), "{input:?} -> {out:?}");
    }
}

/// The values of secret key names in the head that a URL-query rule or a
/// header form copies back are masked too.
#[test]
fn test_redactor_masks_new_style_values_in_url_query_and_header_heads() {
    for (input, secret) in [
        ("https://h/x?SECRET_KEY=abc123&token=a@b.c", "abc123"),
        ("https://h/x?apiKey=abc123&sig=1&token=a@b.c", "abc123"),
        (
            "curl -H 'apiKey: abc123' -u user:pw12345678 http://h",
            "abc123",
        ),
        (
            "curl -H 'X-App-Key: abc123' -u user:pw12345678 http://h",
            "abc123",
        ),
        ("AccountKey=abc/SECRET_KEY=abc123", "abc123"),
    ] {
        let out = redact(input);
        assert!(!out.contains(secret), "{input:?} -> {out:?}");
    }
}

/// Crafted output of repeated keys is masked in full: past the budget of the
/// nested search the rest of the line is masked as a whole. The work bound
/// itself is counted in `redactor_key_names::tests`, not timed here.
#[test]
fn test_redactor_repeated_keys_in_large_output_stay_masked() {
    let word = "apiKey=".repeat(580);
    let text = format!("{word} ").repeat(250);
    assert!(text.len() > 1_000_000);
    let out = redact(&text);
    assert!(!out.contains("apiKey=apiKey"), "unmasked values");
}

/// A key name with a very long prefix keeps its value masked, behind a prefix
/// longer than the bound as well (the bound itself is counted in
/// `redactor_key_names::tests::test_name_prefix_walk_is_bounded`).
#[test]
fn test_redactor_very_long_key_name_prefix_keeps_the_value_masked() {
    let text = format!("{}_password=x\n", "a".repeat(400_000)).repeat(3);
    assert!(!redact(&text).contains("password=x"), "unmasked value");
    let input = format!("{}password_file=s3cr3tvalue", "a".repeat(5000));
    assert!(!redact(&input).contains("s3cr3tvalue"));
}

/// Short minified JSON with nested keys: the multi-word value of a later key
/// is masked in full, whatever the length of the text (the budget of the
/// nested search does not shrink with a short text).
#[test]
fn test_redactor_short_minified_json_masks_later_multi_word_values() {
    for input in [
        r#"{"apiKey":{"apiKey":{"apiKey":{"apiKey":{"signing_key":"two words"}}}}}"#,
        r#"{"a":{"apiKey":{"b":{"apiKey":{"c":1,"signing_key":"two words"}}}}}"#,
        r#"{"apiKey":{"x":{"y":{"z":{"signing_key":"two words"}}}},"signing_key":"more words"}"#,
    ] {
        for text in [input.to_string(), format!("{input}\nnext")] {
            let out = redact(&text);
            assert!(
                !out.contains("words") && !out.contains("two"),
                "{text:?} -> {out:?}"
            );
        }
    }
}

/// A key glued by a name character or punctuation to a token that a rule
/// masked keeps its own value masked (URL-query and header heads included).
#[test]
fn test_redactor_masks_a_key_glued_to_a_rule_token_in_every_head() {
    for input in [
        "Authorization: Basic abc_clientSecret: \"LEAKX\"",
        "Authorization: Basic abcdb_password: LEAKX",
        "Authorization: Basic abc1clientSecret: \"LEAKX\"",
        "mysql -u r -pabc+apiKey: LEAKX tail",
        "curl -H 'apiKey: abc' -u u:pw12345678.apiKey: LEAKX tail",
        "https://h/x?token=a@b.c&-db_password: LEAKX tail",
        "https://h/x?token=a@b.c&+apiKey: LEAKX",
    ] {
        let out = redact(input);
        assert!(!out.contains("LEAKX"), "{input:?} -> {out:?}");
    }
}

/// A key glued to a name character that is not a letter, mark or number
/// (a circled letter, a symbol) is a key of its own.
#[test]
fn test_redactor_key_glued_by_a_symbol_character_keeps_its_value_masked() {
    for glue in ["Ⓐ", "™", "©", "→", "✓"] {
        for head in [
            "AccountKey=abc",
            "mysql -u r -pabc",
            "Authorization: Basic abc",
        ] {
            let input = format!("{head}{glue}apiKey: xyzzy9 tail");
            let out = redact(&input);
            assert!(!out.contains("xyzzy9"), "{input:?} -> {out:?}");
        }
    }
}

/// Empty keys behind a prefix, glued to a rule's value, never take the next
/// line as their value.
#[test]
fn test_redactor_empty_keys_behind_a_glued_prefix_leave_the_next_line_alone() {
    for input in [
        "AccountKey=abc+apiKey:\nnext: visible",
        "mysql -u r -pabc.SECRET_KEY=\nnext: visible",
        "x_apiKey:\r\nnext: visible",
    ] {
        let out = redact(input);
        assert!(out.ends_with("next: visible"), "{input:?} -> {out:?}");
    }
}

/// Inputs that leaked before the second pass ran as a union with the rule
/// list (each is red at b396cdd2, checked by running it there): a key glued to
/// a token that a rule masked lost its value, and an empty key took the next
/// key as its value.
#[test]
fn test_redactor_glued_prefix_and_empty_key_inputs_stay_masked() {
    for input in [
        "AccountKey=abc+apiKey: LEAKX",
        "Authorization: Basic abcdb_password: LEAKX",
        "db_token:\nPOSTGRES_PASSWORD: LEAKX",
        "services:\n  app:\n    environment:\n      DB_PASSWORD:\n      \
         API_TOKEN: LEAKX\n",
    ] {
        let out = redact(input);
        assert!(!out.contains("LEAKX"), "{input:?} -> {out:?}");
    }
}

/// Once the budget of the nested search of a line is used up by the key that
/// is glued to a masked token, the later keys of that line are masked too: the
/// guard of that key covers its own value only.
#[test]
fn test_redactor_used_up_budget_keeps_later_keys_of_the_line_masked() {
    // Searches values of about 30 KB in total, below the budget of the line.
    let busy = format!("{}z", "apiKey=".repeat(93));
    for tail in ["signing_key=\"two words\"", "apiKey: two words"] {
        let input = format!(
            "{busy} Authorization: Basic abc_apiKey={} {tail}\nnext: visible",
            "Y".repeat(3000)
        );
        let out = redact(&input);
        assert!(!out.contains("words"), "{tail}: {out:?}");
        assert!(out.ends_with("\nnext: visible"), "{tail}: {out:?}");
    }
}

/// The key whose value uses up the budget of its line is glued to a token that
/// a rule masked and its value runs to the end of the line: the later key
/// inside that value is masked all the same.
#[test]
fn test_redactor_used_up_budget_masks_a_key_inside_a_value_to_the_line_end() {
    // The repeated keys leave less budget than the glued key's value needs.
    let busy = format!("{}z", "apiKey=".repeat(20));
    let input = format!(
        "{busy} Authorization: Basic abc_apiKey={},signing_key=\"LEAKX\"\nnext: visible",
        "Y".repeat(1800)
    );
    let out = redact(&input);
    assert!(!out.contains("LEAKX"), "{out:?}");
    assert!(out.ends_with("\nnext: visible"), "{out:?}");
}

/// Bare keywords (`token=`, `password=`) are the rule list's, but the search
/// behind them reads their value again at each next keyword, so they are
/// charged against the budget of their line. One long line of them costs at
/// most the cap of the budget of each of the two loops that search behind a
/// keyword plus the one visit that finds it used up (counted, not timed); without the charge the count is quadratic in
/// the length of the line.
#[test]
fn test_redactor_bare_keywords_on_a_long_line_are_charged_against_the_budget() {
    for keyword in ["token", "password"] {
        let line = format!("{}z", format!("{keyword}=").repeat(8_000));
        let input = format!("{line}\nnext: visible");
        super::redactor_key_names::work_count::take();
        let out = redact(&input);
        let searched = super::redactor_key_names::work_count::take();
        assert!(out.ends_with("\nnext: visible"), "{keyword}: {out:?}");
        assert!(!out.contains(&format!("{keyword}={keyword}")), "{keyword}");
        // Every visit is counted, also the one that finds the budget used up.
        let bound = 2 * (32 * 1024 + line.len() + 64);
        assert!(searched <= bound, "{keyword}: {searched}");
    }
}
