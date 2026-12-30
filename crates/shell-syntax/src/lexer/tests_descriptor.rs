//! Unit tests of the tokenizer: subscripted descriptor names (`{name[…]}>`).

use super::tests::{error_of, lex};
use super::*;

#[test]
fn a_subscripted_descriptor_name_is_refused() {
    // bash 5.2+ evaluates the subscript as arithmetic and redirects the
    // descriptor; other shells read a word and then the redirection.
    for input in [
        "cmd {a[1]}>f",
        "cmd {a[$(id)]}>f",
        "cmd {a[`id`]}<f",
        "cmd {a[x y]}>>f",
        "cmd {a[1]}>&2",
        "cmd {a[1]}<<E",
        "cmd {a[$(}>f",
        "cmd {a[1}>f x",
        "cmd {a[b[1]]}>f",
        "cmd {a[1]}\\\n>f",
        "cmd {a[$(id)]\\\n}>f",
        // The subscript may span lines (quotes, substitutions).
        "cmd {a[\"\n\"]}>f",
        "cmd {a[$(id\n)]}>f",
        "cmd {a[1\n]}>f",
        // Continuations between `{`, the name and `[` are removed by the shell.
        "cmd {\\\na[1]}>f",
        "cmd {a\\\n[1]}>f",
        "cmd {a\\\nb[1]}>f",
    ] {
        assert_eq!(error_of(input), LexError::AmbiguousConstruct, "{input:?}");
    }
    // No operator after it, or no closing bracket: an ordinary word.
    for input in ["echo {a[1]}", "echo {a[1]}x>f", "echo {a[1]} \n>f"] {
        assert!(
            !lex(input)
                .tokens
                .iter()
                .any(|t| matches!(t.kind, TokenKind::Error(_))),
            "{input:?}"
        );
    }
}

#[test]
fn a_subscripted_descriptor_name_with_a_continuation_is_refused_wherever_it_is() {
    for input in [
        // Before the word, also repeated and with no blank before it.
        "cmd \\\n{a[1]}>f",
        "cmd \\\n\\\n{a[$(id)]}<f",
        "\\\n{a[1]}>f",
        "cmd;\\\n{a[1]}>f",
        "cmd >\\\n{a[1]}>f",
        // Inside the word.
        "cmd {\\\na[1]}>f",
        "cmd {a\\\n[1]}>f",
        "cmd {a[\\\n1]}>f",
        "cmd {a[1\\\n]}>f",
        "cmd {a[1]\\\n}>f",
        "cmd {a[1]}\\\n>f",
        "cmd {a[1]}>\\\n(id)",
        // Also without a redirect operator after the word.
        "echo \\\n{a[1]}",
        "echo {a\\\n[1]}",
        "echo {a[1\\\n]} x",
        "echo {a[1]}\\\nx",
    ] {
        assert_eq!(error_of(input), LexError::AmbiguousConstruct, "{input:?}");
    }
    // A continuation next to a word that is not of this form, or with no `}`
    // at or after it, changes nothing.
    for input in [
        "echo \\\n{a,b}>f",
        "echo \\\n{a}",
        "echo \\\nx[1]}",
        "echo x\\\n{a[1]}",
        "echo {a[1] \\\n-l",
    ] {
        assert!(
            !lex(input)
                .tokens
                .iter()
                .any(|t| matches!(t.kind, TokenKind::Error(_))),
            "{input:?}"
        );
    }
}

#[test]
fn a_subscripted_descriptor_scan_is_bounded() {
    // Repeated and nested unclosed forms stay linear: each word scans at
    // most a constant number of bytes, and a scan that hits the cap refuses.
    let long = format!("cmd {{a[{}", "{a[".repeat(20_000));
    assert_eq!(error_of(&long), LexError::AmbiguousConstruct);
}

#[test]
fn a_descriptor_name_that_only_some_shells_take_is_refused() {
    // ksh93 reads `{é}>f` (and `{a.b}>f`) as a descriptor, bash as a word.
    for input in [
        "{é}>f touch x",
        "{aé}<f touch x",
        "{é1}>>f touch x",
        "{a.b}>f touch x",
        "{.sh.x}>f touch x",
        "cmd {é}>&2",
        "{é[1]}>f touch x",
        "{a.b[1]}>f touch x",
        // In argument position, only the subscript scan sees a subscripted name.
        "cmd {é[1]}>f",
        "cmd {a.b[1]}>f",
        "cmd {é[1]}\\\n x",
    ] {
        assert_eq!(error_of(input), LexError::AmbiguousConstruct, "{input:?}");
    }
    // The continued forms are refused as well.
    for input in ["{é}\\\n>f touch x", "\\\n{a.b}>f touch x"] {
        assert_eq!(error_of(input), LexError::LineContinuation, "{input:?}");
    }
    // No redirection operator, or an ordinary name.
    for input in ["echo {é}", "echo {a.b} >f", "echo é}>f", "{a_1}>f cmd"] {
        assert!(
            !lex(input)
                .tokens
                .iter()
                .any(|t| matches!(t.kind, TokenKind::Error(_))),
            "{input:?}"
        );
    }
}
