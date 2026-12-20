//! Table tests: which commands `simple_commands()` returns, per construct;
//! the forms ADR 0179 refused until the parser read them; the depth cap.

use super::tests::{nodes, simple_texts, tree};
use super::*;
use crate::token::TokenKind;
use crate::{DialectSet, Lexer};

/// Whether the tree holds an opaque node anywhere.
fn has_opaque(input: &str) -> bool {
    format!("{:?}", tree(input)).contains("Opaque(")
}

#[test]
fn every_construct_returns_its_commands() {
    // One row per construct: the simple commands in document order.
    let rows: &[(&str, &[&str])] = &[
        ("a", &["a"]),
        ("a && b || c; d &", &["a", "b", "c", "d"]),
        ("a | b |& c", &["a", "b", "c"]),
        ("! a", &["a"]),
        ("time a", &["a"]),
        ("if a; then b; fi", &["a", "b"]),
        ("if a; then b; elif c; then d; fi", &["a", "b", "c", "d"]),
        ("if a; then b; else c; fi", &["a", "b", "c"]),
        ("while a; do b; done", &["a", "b"]),
        ("until a; do b; done", &["a", "b"]),
        ("for x in $(a); do b; done", &["a", "b"]),
        ("for x; do b; done", &["b"]),
        ("for ((i=0;i<$(a);i++)); do b; done", &["a", "b"]),
        ("select x in a b; do c; done", &["c"]),
        (
            "case $(a) in b) c;; d) e;& f) g;;& esac",
            &["a", "c", "e", "g"],
        ),
        ("case x in $(a)) b;; esac", &["a", "b"]),
        ("{ a; b; }", &["a", "b"]),
        ("(a; b)", &["a", "b"]),
        ("f() { a; }", &["a"]),
        ("function f { a; }", &["a"]),
        ("f() ( a )", &["a"]),
        ("coproc a", &["a"]),
        ("coproc N { a; }", &["a"]),
        ("coproc { a; }", &["a"]),
        ("[[ $(a) == $(b) ]]", &["a", "b"]),
        ("(( $(a) ))", &["a"]),
        ("echo $(a)", &["echo $(a)", "a"]),
        ("echo `a`", &["echo `a`", "a"]),
        ("echo <(a) >(b)", &["echo <(a) >(b)", "a", "b"]),
        ("echo \"$(a)\"", &["echo \"$(a)\"", "a"]),
        ("echo ${x:-$(a)}", &["echo ${x:-$(a)}", "a"]),
        ("echo ${x[$(a)]}", &["echo ${x[$(a)]}", "a"]),
        ("echo $(( $(a) ))", &["echo $(( $(a) ))", "a"]),
        (
            "echo $(echo $(a))",
            &["echo $(echo $(a))", "echo $(a)", "a"],
        ),
        ("a=$(b)", &["a=$(b)", "b"]),
        ("a[$(b)]=1", &["a[$(b)]=1", "b"]),
        ("a=($(b))", &["a=($(b))", "b"]),
        ("a >$(b)", &["a >$(b)", "b"]),
        ("a <<< $(b)", &["a <<< $(b)", "b"]),
        ("cat <<E\n$(a)\nE", &["cat <<E", "a"]),
        ("cat <<E\n`a`\nE", &["cat <<E", "a"]),
        ("cat <<E\n${x:-$(a)}\nE", &["cat <<E", "a"]),
        ("cat <<'E'\n$(a)\nE", &["cat <<'E'"]),
        ("f() { cat <<E\n$(a)\nE\n}", &["cat <<E", "a"]),
        (
            "echo $(cat <<E\nx\nE\n)",
            &["echo $(cat <<E\nx\nE\n)", "cat <<E"],
        ),
    ];
    for (input, expected) in rows {
        assert_eq!(&simple_texts(input), expected, "{input:?}");
        assert!(!has_opaque(input), "{input:?}");
    }
}

/// The compound commands ADR 0179 refused inside substitutions, with the
/// commands each holds.
const COMPOUNDS: &[(&str, &[&str])] = &[
    ("(a)", &["a"]),
    ("{ a; }", &["a"]),
    ("if a; then b; fi", &["a", "b"]),
    ("while a; do b; done", &["a", "b"]),
    ("until a; do b; done", &["a", "b"]),
    ("for x in 1; do b; done", &["b"]),
    ("case x in x) a;; esac", &["a"]),
    ("[[ x ]]", &[]),
    ("((1))", &[]),
];

/// The places a compound command can sit in, `X` standing for it: after the
/// end of it only a separator, a pipe, a redirection or a closing word
/// follows. Each row lists the commands in document order; `"X"` stands for
/// those of the compound.
const AFTER_END: &[(&str, &[&str])] = &[
    ("X", &["X"]),
    ("X; z", &["X", "z"]),
    ("X\nz", &["X", "z"]),
    ("X & z", &["X", "z"]),
    ("X && z", &["X", "z"]),
    ("X || z", &["X", "z"]),
    ("X | z", &["X", "z"]),
    ("X |& z", &["X", "z"]),
    ("X > f; z", &["X", "z"]),
    ("X >f 2>&1 | z", &["X", "z"]),
    ("{ X }", &["X"]),
    ("( X )", &["X"]),
    ("{ X; z; }", &["X", "z"]),
    ("if x; then X fi", &["x", "X"]),
    ("if X then y; fi", &["X", "y"]),
    ("if x; then y; else X fi", &["x", "y", "X"]),
    ("while X do y; done", &["X", "y"]),
    ("while x; do X done", &["x", "X"]),
    ("case x in x) X;; esac", &["X"]),
    ("case x in x) X esac", &["X"]),
    ("f() X", &["X"]),
    ("coproc X", &["X"]),
    ("X; X", &["X", "X"]),
];

/// Where the whole thing is read: the top level and the three nested
/// contexts (`Y` stands for the text); `true` when a command that holds the
/// nested ones comes first.
const CONTEXTS: &[(&str, bool)] = &[
    ("Y", false),
    ("echo $( Y )", true),
    ("echo `Y`", true),
    ("cat <<E\n$( Y )\nE\n", true),
];

#[test]
fn every_compound_end_in_every_context_is_read() {
    for (compound, inner) in COMPOUNDS {
        for (after, order) in AFTER_END {
            let text = after.replace('X', compound);
            let expected: Vec<&str> = order
                .iter()
                .flat_map(|name| {
                    if *name == "X" {
                        inner.to_vec()
                    } else {
                        vec![*name]
                    }
                })
                .collect();
            for (context, holder) in CONTEXTS {
                let input = context.replace('Y', &text);
                let found = simple_texts(&input);
                let found: Vec<&str> = found
                    .iter()
                    .skip(usize::from(*holder))
                    .map(String::as_str)
                    .collect();
                assert_eq!(found, expected, "{input:?}");
                assert!(!has_opaque(&input), "{input:?}");
            }
        }
    }
}

#[test]
fn the_refusals_of_the_tokenizer_do_not_apply_to_the_parser() {
    // Each is refused by the tokenizer alone (ADR 0179) and read by the
    // parser: a compound command in a substitution, a redirection after the
    // end of one.
    for (input, commands) in [
        (
            "echo $(if a; then b; fi)",
            vec!["echo $(if a; then b; fi)", "a", "b"],
        ),
        ("(a) > f", vec!["a"]),
    ] {
        let tokens = Lexer::tokenize(input, DialectSet::BASH).tokens;
        assert!(
            tokens.iter().any(|t| matches!(t.kind, TokenKind::Error(_))),
            "{input}"
        );
        assert_eq!(simple_texts(input), commands, "{input}");
        assert!(!has_opaque(input), "{input}");
    }
    assert_eq!(nodes("(a) > f")[0], "subshell:(a) > f");
}

/// Parses `input` on a thread with a 1 MiB stack (the smallest default stack, a Windows main thread; debug frames there are larger than on Linux) and returns the tree (it is
/// inspected and dropped on the test's own stack).
fn parse_on_small_stack(input: String) -> Program {
    std::thread::Builder::new()
        .stack_size(1024 * 1024)
        .spawn(move || tree(&input))
        .unwrap()
        .join()
        .expect("the parser overflowed the stack or panicked")
}

fn too_deep(input: &str) -> bool {
    format!("{:?}", tree(input)).contains("TooDeep")
}

#[test]
fn depth_cap_holds_on_a_small_stack() {
    let deep = DEFAULT_MAX_DEPTH * 10;
    let cases = [
        format!("{}a{}", "echo $(".repeat(deep), ")".repeat(deep)),
        format!("{}a{}", "{ ".repeat(deep), "; }".repeat(deep)),
        format!("{}a{}", "( ".repeat(deep), " )".repeat(deep)),
        format!("{}a{}", "if a; then ".repeat(deep), "; fi".repeat(deep)),
        format!("{}a{}", "while a; do ".repeat(deep), "; done".repeat(deep)),
        format!(
            "{}a{}",
            "case a in a) ".repeat(deep),
            ";; esac".repeat(deep)
        ),
        format!("{}a{}", "f() { ".repeat(deep), "; }".repeat(deep)),
        format!("{}a", "coproc ".repeat(deep)),
        format!("{}a{}", "echo $({ ".repeat(deep), "; })".repeat(deep)),
        format!("{}a{}", "echo \"$(".repeat(deep), ")\"".repeat(deep)),
        format!("{}a{}", "[[ $(".repeat(deep), ") ]]".repeat(deep)),
        format!("{}a{}", "echo ${x:-$(".repeat(deep), ")}".repeat(deep)),
        // A substitution in a here-document body in a function body.
        format!(
            "function f {{ cat <<E\n{}a{}\nE\n}}",
            "$(echo ".repeat(deep),
            ")".repeat(deep)
        ),
    ];
    for input in cases {
        let head = input[..input.len().min(24)].to_string();
        let program = parse_on_small_stack(input);
        assert!(
            format!("{program:?}").contains("reason: TooDeep"),
            "{head:?}: no opaque node with the reason TooDeep"
        );
    }
}

/// `echo `…`` nested `levels` times, each level escaped as the shell wants.
fn nested_backticks(levels: usize) -> String {
    let mut text = "x".to_string();
    for _ in 0..levels {
        let escaped = text.replace('\\', "\\\\").replace('`', "\\`");
        text = format!("echo `{escaped}`");
    }
    text
}

#[test]
fn nested_backticks_count_against_the_cap() {
    let options = ParseOptions {
        max_depth: 3,
        ..ParseOptions::default()
    };
    let opaque =
        |levels| format!("{:?}", parse(&nested_backticks(levels), &options)).contains("TooDeep");
    assert!(!opaque(3));
    assert!(opaque(4));
    // Every level is read: the innermost command is found.
    let input = nested_backticks(3);
    assert_eq!(simple_texts(&input).last().map(String::as_str), Some("x"));
}

#[test]
fn nesting_at_the_cap_is_read_and_one_more_is_not() {
    let options = ParseOptions {
        max_depth: 4,
        ..ParseOptions::default()
    };
    let opaque = |input: &str| format!("{:?}", parse(input, &options)).contains("TooDeep");
    assert!(!opaque("{ { { { a; }; }; }; }"));
    assert!(opaque("{ { { { { a; }; }; }; }; }"));
    assert!(!opaque("echo $(echo $(echo $(echo $(a))))"));
    assert!(opaque("echo $(echo $(echo $(echo $(echo $(a)))))"));
    assert!(too_deep(&"{ ".repeat(40)));
}
