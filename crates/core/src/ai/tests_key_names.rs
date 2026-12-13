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
