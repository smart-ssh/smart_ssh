//! Table tests: which commands `simple_commands()` returns, per construct;
//! the forms ADR 0179 refused until the parser read them; the depth cap.

use super::tests::{nodes, simple_texts, tree};
use super::*;
use crate::token::{LexError, TokenKind};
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
        ("for ((i=0;i<$n;i++)); do b; done", &["b"]),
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
        ("(( $a ))", &[]),
        ("echo $(a)", &["echo $(a)", "a"]),
        ("echo `a`", &["echo `a`", "a"]),
        ("echo <(a) >(b)", &["echo <(a) >(b)", "a", "b"]),
        ("echo \"$(a)\"", &["echo \"$(a)\"", "a"]),
        ("echo ${x:-$(a)}", &["echo ${x:-$(a)}", "a"]),
        ("echo ${x[$((i+1))]}", &["echo ${x[$((i+1))]}"]),
        ("echo $(( $a + 1 ))", &["echo $(( $a + 1 ))"]),
        (
            "echo $(echo $(a))",
            &["echo $(echo $(a))", "echo $(a)", "a"],
        ),
        ("a=$(b)", &["a=$(b)", "b"]),
        ("a[$((i+1))]=1", &["a[$((i+1))]=1"]),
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

/// Parses `input` on a thread with a 256 KB stack (the smallest stack the filter
/// can run on) and returns the tree (it is inspected and dropped on the test's
/// own stack).
#[expect(
    clippy::disallowed_types,
    reason = "only a thread of its own can give the parser a small stack (ADR 0176 bans threads)"
)]
fn parse_on_small_stack(input: String) -> Program {
    std::thread::Builder::new()
        .stack_size(256 * 1024)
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
    let mut cases = cases.to_vec();
    // Every level of escaped backticks starts a child cursor; the budget is
    // one for all of them.
    cases.push(nested_backticks_with_substitutions(10, 24));
    cases.push(format!(
        "echo \"{}\"",
        nested_backticks_with_substitutions(10, 24)
    ));
    // Parameter-expansion arguments nested inside escaped backticks: the
    // child cursor must carry the depth into the `${…:-` levels.
    cases.push(nested_backticks_around(
        &format!("echo {}a{}", "${x:-$(".repeat(24), ")}".repeat(24)),
        10,
    ));
    // Without `$(`: only `${x:-…}` levels around each escaped backtick level.
    // Each cursor sees fewer levels than the cap; only the sum is too deep.
    cases.push(nested_backticks_with_expansions(10, 10));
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
    nested_backticks_around("x", levels)
}

/// `levels` levels of escaped backticks, each inside `inner` nested `$(…)`.
fn nested_backticks_with_substitutions(levels: usize, inner: usize) -> String {
    let mut text = "x".to_string();
    for _ in 0..levels {
        let escaped = text.replace('\\', "\\\\").replace('`', "\\`");
        text = format!(
            "{}`{escaped}`{}",
            "echo $(".repeat(inner),
            ")".repeat(inner)
        );
    }
    text
}

/// `levels` levels of escaped backticks, each inside `inner` nested `${x:-…}`.
fn nested_backticks_with_expansions(levels: usize, inner: usize) -> String {
    let mut text = "x".to_string();
    for _ in 0..levels {
        let escaped = text.replace('\\', "\\\\").replace('`', "\\`");
        text = format!(
            "echo {}`{escaped}`{}",
            "${x:-".repeat(inner),
            "}".repeat(inner)
        );
    }
    text
}

/// `x` inside `levels` levels of escaped backticks.
fn nested_backticks_around(core: &str, levels: usize) -> String {
    let mut text = core.to_string();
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

/// A substitution nested deeper than the cap is fatal for the rest of the
/// input (ADR 0184): the commands after it are not read one by one, they are
/// part of one `TooDeep` node. Compound commands recover instead.
#[test]
fn a_too_deep_substitution_swallows_the_rest_of_the_input() {
    let options = ParseOptions {
        max_depth: 2,
        ..ParseOptions::default()
    };
    let deep = "echo $(echo $(echo $(a))); zzcmd; echo done";
    let program = parse(deep, &options);
    let text = format!("{program:?}");
    assert_eq!(text.matches("reason: TooDeep").count(), 1, "{text}");
    // One list, and its opaque node reaches the end of the input.
    assert_eq!(program.lists.len(), 1, "{text}");
    assert_eq!(program.lists[0].span.end, deep.len(), "{text}");
    // The same shape one level shallower is read command by command.
    let shallow = parse("echo $(echo $(a)); zzcmd; echo done", &options);
    assert_eq!(shallow.lists.len(), 3);
    // A compound command that is too deep recovers: the next command is read.
    let compound = parse("{ { { a; }; }; }; zzcmd", &options);
    let text = format!("{compound:?}");
    assert!(text.contains("reason: TooDeep"), "{text}");
    let last = compound.lists.last().unwrap();
    assert_eq!(last.span.start, "{ { { a; }; }; }; ".len(), "{text}");
    assert!(format!("{last:?}").contains("Simple("), "{text}");
}

/// `input` has an opaque node with the reason `Ambiguous`, and the commands
/// are `commands`.
fn assert_ambiguous(input: &str, commands: &[&str]) {
    assert!(
        format!("{:?}", tree(input)).contains("reason: Ambiguous"),
        "{input:?}: not ambiguous"
    );
    assert_eq!(simple_texts(input), commands, "{input:?}");
}

#[test]
fn time_options_and_compound_commands_after_it() {
    for (input, commands) in [
        ("time (a)", vec!["a"]),
        ("time -p (a)", vec!["a"]),
        ("! time (a)", vec!["a"]),
        ("time { a; }", vec!["a"]),
        ("time -p if a; then b; fi", vec!["a", "b"]),
        ("time -- a", vec!["a"]),
        ("time -p -- a", vec!["a"]),
    ] {
        assert!(!has_opaque(input), "{input:?}");
        assert_eq!(simple_texts(input), commands, "{input:?}");
    }
    // A continuation inside the option: the shell removes it first.
    assert_ambiguous("time -\\\np a", &["a"]);
}

#[test]
fn function_keyword_with_glued_parentheses() {
    for input in [
        "function f() { a; }",
        "function f () { a; }",
        "function f { a; }",
    ] {
        assert!(!has_opaque(input), "{input:?}");
        assert!(nodes(input)[0].starts_with("function:"), "{input:?}");
    }
}

#[test]
fn continuation_in_a_command_position_word_is_ambiguous() {
    // bash reads `a=1 b`: `b` is the command.
    assert_ambiguous("a\\\n=1 b", &["b"]);
    assert_ambiguous("x=1 a\\\n=1 b", &["b"]);
}

#[test]
fn assignment_subscripts_are_scanned_like_the_shell() {
    let words = |input: &str| {
        let program = tree(input);
        let cmd = super::tests::simple(&program);
        (
            cmd.assignments.len(),
            cmd.words
                .iter()
                .map(|w| super::tests::at(input, w.span).to_string())
                .collect::<Vec<_>>(),
        )
    };
    // An expansion without a bracket, a quote without one and a nested
    // subscript are read.
    for input in ["a[${x}]=1 b", "a[\"$x\"]=1 b", "a[b[1]]=1 b"] {
        assert_eq!(words(input), (1, vec!["b".to_string()]), "{input:?}");
    }
    // A backslash in the subscript: where it ends depends on the shell.
    assert_ambiguous("a[\\x]=1 b", &["b"]);
}

/// The last node of `input` is unreadable, starts at the item after `before`
/// and reaches the end of the input; no command is listed but `before`.
fn assert_rest_refused(input: &str, before: &[&str]) {
    let program = tree(input);
    let start: usize = before.iter().map(|text| text.len() + "; ".len()).sum();
    let last = program.lists.last().map(|list| &list.first.commands[0]);
    assert!(
        matches!(
            last,
            Some(crate::ast::Command::Opaque(node))
                if node.reason
                    == OpaqueReason::Unreadable(LexError::AmbiguousConstruct)
                    && node.span == Span::new(start, input.len())
        ),
        "{input:?}: {program:?}"
    );
    assert_eq!(simple_texts(input), before, "{input:?}");
}

#[test]
fn a_subscript_that_its_word_does_not_close_refuses_the_rest() {
    // bash, ksh93, mksh and posh read a subscript on across blanks and
    // operators, so the next command starts elsewhere than it seems.
    for input in [
        "a[1 + 1]=x; id",
        "a[1 #]=x; id",
        "a[1 <<E ]=x\nid\nE\n",
        "a[1;id]=x",
        "a[1=1 b",
        "a[ 1]+=x id",
        "a[\\] ]=x; id",
        "a[\\x ]=x; id",
        "a[\\\n1 ]=x; id",
        "a\\\n[1 ]=x; id",
        "é[1 ]=x; id",
        "1[1 ]=x; id",
        "v=1 a[1 ]=x id",
        ">f a[1 ]=x id",
        "! a[1 ]=x id",
        "time a[1 ]=x id",
        "{ a[1 ]=x; }; id",
        "echo $(a[1 )]=x); id",
        "echo `a[1 ]=x`; id",
    ] {
        assert_rest_refused(input, &[]);
    }
    assert_rest_refused("echo ok; a[1 ]=x; id", &["echo ok"]);
    // Argument position is not an assignment.
    for input in ["echo a[1 ]=x", "[ -f x ]", "[[ -f x ]]"] {
        assert!(!has_opaque(input), "{input:?}");
    }
}

#[test]
fn an_element_subscript_that_its_word_does_not_close_refuses_the_rest() {
    for input in [
        "a=([1 + 1]=x); id",
        "a=([ $(b) ]=x)",
        "a=(x [1 )]=x); id",
        "a+=([1;]=x); id",
        "a=(\\\n[1]=x); id",
        "a=([1\\] ); id",
    ] {
        assert_rest_refused(input, &[]);
    }
}

#[test]
fn a_further_subscript_or_member_before_the_operator_refuses_the_rest() {
    // ksh93 assigns to `a[1][2]` and `a[1].b`; bash runs such a word.
    for input in [
        "a[1][2]=x id",
        "a[1].b=x id",
        "a[1][ 2]=x; id",
        "a[1].b[ 2 ]+=x; id",
        "a[\\x][ 2]=x; id",
        "é[1][ 2]=x; id",
        "a=([1][2]=x); id",
        "a=([1].b=x); id",
    ] {
        assert_rest_refused(input, &[]);
    }
    // A glob as array element is no subscript.
    for input in ["a=([a-z][0-9]*)", "a=([0-9].log)"] {
        assert!(!has_opaque(input), "{input:?}");
    }
}

#[test]
fn a_variable_name_that_only_some_shells_take_is_refused() {
    // zsh and ksh93 expand `$é` and `$aé`; bash reads text there.
    for input in [
        "$é x",
        "echo $é",
        "echo \"$é\"",
        "echo $aé",
        "echo $a\\\né",
        "echo a$€",
        "cat <<E\n$é\nE\n",
    ] {
        // `LineContinuation` for the split name, else `AmbiguousConstruct`.
        assert!(
            format!("{:?}", tree(input)).contains("Unreadable("),
            "{input:?}"
        );
    }
    for input in [
        "echo é$a",
        "echo ${a}é",
        "echo '$é'",
        "echo \\$é",
        "echo $1é",
        "echo $ é",
    ] {
        assert!(!has_opaque(input), "{input:?}");
    }
}

#[test]
fn arithmetic_that_the_shells_read_differently_is_ambiguous() {
    // Read as arithmetic.
    for input in [
        "(( 1 + 2 ))",
        "(( $x < 3 ))",
        "(( ${#x} + $((1)) ))",
        "for ((;;)); do a; done",
    ] {
        assert!(!has_opaque(input), "{input:?}");
    }
    // dash reads `((a))` as a subshell in a subshell: a command runs.
    assert_ambiguous("((rm x))", &[]);
    assert_ambiguous("(( i < 10 )) && a", &["a"]);
    // A subscript is evaluated by bash: it can run a command.
    assert!(has_opaque("(( 'a[$(b)]' ))"));
    assert_ambiguous("for ((i=0; i<a[1]; i++)); do c; done", &["c"]);
    assert_ambiguous("[[ 1 -eq 'a[$(b)]' ]]", &[]);
    assert_ambiguous("[[ -v 'a[$(b)]' ]]", &[]);
    // The subscript is inside a parameter expansion: the operand is still
    // evaluated as arithmetic.
    assert_ambiguous("[[ ${a[1]} -eq 1 ]]", &[]);
    assert_ambiguous("[[ 1 -lt \"${a[i]}\" ]]", &[]);
    assert_ambiguous("[[ -v ${a[1]} ]]", &[]);
    assert_ambiguous("[[ ${a:-b[$(c)]} -eq 1 ]]", &[]);
    assert_ambiguous("[[ \"${a:-b}\" -ge 1 ]]", &[]);
    assert_ambiguous("[[ $(a) -eq 1 ]]", &[]);
    assert!(!has_opaque("[[ ${#a} -eq 1 ]]"));
    assert_ambiguous("[[ ${!a} -eq 1 ]]", &[]);
    assert!(!has_opaque("[[ ${#a} == 1 ]]"));
    assert!(!has_opaque("[[ -v $((1)) ]]"));
    assert!(!has_opaque("[[ ${a[1]} == b ]]"));
    assert!(!has_opaque("[[ $a -eq ${b} ]]"));
    assert!(!has_opaque("[[ ${a} -eq 1 ]]"));
    assert!(!has_opaque("[[ a == b[1] ]]"));
}

#[test]
fn test_command_with_operators_is_ambiguous() {
    // dash reads `[[` as a command name and `&&`, `(`, `<` as operators.
    assert_ambiguous("[[ a && b ]]", &["b ]]"]);
    assert_ambiguous("[[ a || b ]]", &["b ]]"]);
    assert_ambiguous("[[ ( a ) ]]", &["]]"]);
    assert_ambiguous("[[ a < b ]]", &["b ]]"]);
    assert!(!has_opaque("[[ a == b ]] && c"));
}

#[test]
fn bang_after_a_pipe_is_ambiguous() {
    // mksh and zsh read `! b` as a negated command.
    assert_ambiguous("a | ! b", &["b"]);
    assert!(!has_opaque("a && ! b"));
}

#[test]
fn both_outputs_redirection_is_refused_by_the_parser() {
    // dash reads `&` and `> f`: the word before the redirection is a command.
    assert!(format!("{:?}", tree("a &> f")).contains("Unreadable(AmbiguousConstruct)"));
}

#[test]
fn a_subscripted_descriptor_name_is_refused_by_the_parser() {
    assert!(format!("{:?}", tree("cmd {a[$(id)]}>f")).contains("Unreadable(AmbiguousConstruct)"));
}

#[test]
fn a_continued_subscripted_descriptor_name_is_refused_in_every_nesting_context() {
    // `@` stands for the word, continued before, inside or before its `}`.
    let contexts = [
        "cmd @",
        "@",
        "a; @",
        "a && @",
        "a | @",
        "a\n@",
        "( @ )",
        "( a;@ )",
        "{ @; }",
        "if @; then b; fi",
        "while a; do @; done",
        "until a; do @; done",
        "for i in x; do @; done",
        "select i in x; do @; done",
        "if a; then b; else @; fi",
        "if a; then b; elif @; then c; fi",
        "coproc @",
        "case x in y) @;; esac",
        "f() { @; }",
        "echo $(@)",
        "echo \"$(@)\"",
        "echo `@`",
        "cat <(@)",
        "cat >(@)",
        "echo ${ @; }",
        "echo ${v:-$(@)}",
        "echo $(echo $(@))",
        "a=($(@))",
        "cat <<E\n$(@)\nE\n",
    ];
    for context in contexts {
        for word in ["\\\n{a[$(id)]}>f", "{a\\\n[$(id)]}>f", "{a[$(id)]\\\n}>f"] {
            let input = context.replace('@', word);
            assert!(
                format!("{:?}", tree(&input)).contains("AmbiguousConstruct"),
                "{input:?}"
            );
        }
        // The same context without the form is read.
        let input = context.replace('@', "\\\ng>f");
        assert!(
            !format!("{:?}", tree(&input)).contains("AmbiguousConstruct"),
            "{input:?}"
        );
    }
}

#[test]
fn a_duplication_target_that_is_expanded_again_is_ambiguous() {
    // bash 3.2 and 5.2 expand the word after `>&` a second time when it is
    // no descriptor, so the quoted command runs.
    for input in [
        "echo x >&'$(id)'",
        "echo x >&'`id`'",
        "echo x >&\"\\$(id)\"",
        "echo x >&\\$\\(id\\)",
        "echo x >&$'\\x24(id)'",
        "echo x >&$'$(id)'",
        "echo x >&$\"\\$(id)\"",
        "echo x >&pre'$(id)'",
        "echo x >&\"$x\"",
        "echo x >&${x}",
        "echo x >&$((a))",
        "echo x >&$(id)",
        "echo x >&f*",
        "echo x >&{a,b}",
        "echo x 1>&'$(id)'",
        // The second expansion performs process substitution as well.
        "echo x >&'<(id)'",
        "echo x >&'>(id)'",
        "echo x >&\"<(id)\"",
        "echo x >&\\<\\(id\\)",
        "echo x >&\\>\\(id\\)",
        "echo x >&$'<(id)'",
        "echo x >&$\"<(id)\"",
        "echo x >&'<''(id)'",
        "echo x >&\"<\"\"(id)\"",
    ] {
        assert_ambiguous(input, &[]);
    }
    // Leading, compound and substitution positions.
    assert_ambiguous(">&'$(id)' echo x; b", &["echo x", "b"]);
    assert_ambiguous("{ a; } >&'$(id)'; b", &["b"]);
    assert_ambiguous("echo $(a >&'$(id)'); b", &["echo $(a >&'$(id)')", "b"]);
    // Descriptors and plain text are read, as are other redirections.
    for input in [
        "a >&2",
        "a >&-",
        "a >&2-",
        "a >&file",
        "a >&~/log",
        "a >&'my log'",
        "a >&\"my log\"",
        "a >&$'log'",
        "a >&my\\ log",
        "a <&'$(id)'",
        "a >'$(id)'",
    ] {
        assert!(!has_opaque(input), "{input:?}");
    }
}

#[test]
fn an_assignment_name_that_only_some_shells_take_is_ambiguous() {
    // zsh assigns to `1=x`, zsh and ksh93 to `é=x`: the command is the word
    // after it there, and the assignment word itself in bash.
    for input in [
        "é=x id",
        "aé=x id",
        "é+=x id",
        "é[1]=x id",
        "a.b=x id",
        "1=x id",
        "12+=x id",
        "1[1]=x id",
        "v=1 é=x id",
        ">f é=x id",
        "! é=x id",
        "time é=x id",
    ] {
        // The assignment word is lost; what follows it is still listed.
        assert_ambiguous(input, &["id"]);
    }
    assert_ambiguous("echo $(é=x id); b", &["echo $(é=x id)", "id", "b"]);
    // Not an assignment, or not in command position.
    for input in ["é x", "echo é=x", "./é", "1a=x", "\"é\"=x", "_a1=x id"] {
        assert!(!has_opaque(input), "{input:?}");
    }
}

#[test]
fn newline_in_a_substitution_while_a_here_document_waits_is_refused() {
    for input in [
        "cat <<E $(a\nb)\nbody\nE\n",
        "cat <<E `a\nb`\nbody\nE\n",
        "cat <<E `a\\$(b\nc)`\nbody\nE\n",
    ] {
        assert!(
            format!("{:?}", tree(input)).contains("AmbiguousConstruct"),
            "{input:?}"
        );
    }
    // The same line: read.
    assert!(!has_opaque("cat <<E $(a)\nbody\nE\n"));
    assert!(!has_opaque("cat <<E `a`\nbody\nE\n"));
}

#[test]
fn function_substitutions_hold_a_program() {
    for (input, commands) in [
        ("echo ${ a; }", vec!["echo ${ a; }", "a"]),
        ("echo \"${ a; }\"", vec!["echo \"${ a; }\"", "a"]),
        ("echo ${| a; b; }", vec!["echo ${| a; b; }", "a", "b"]),
        ("echo ${\n a\n}", vec!["echo ${\n a\n}", "a"]),
        (
            "echo ${ echo ${ a; }; }",
            vec!["echo ${ echo ${ a; }; }", "echo ${ a; }", "a"],
        ),
        (
            "echo ${ if a; then b; fi; }",
            vec!["echo ${ if a; then b; fi; }", "a", "b"],
        ),
    ] {
        assert!(!has_opaque(input), "{input:?}");
        assert_eq!(simple_texts(input), commands, "{input:?}");
        assert!(nodes(input).iter().any(|n| n.starts_with("simple:")));
    }
    // The closing `}` is a word without a `;` before it: the list is not
    // closed.
    assert!(has_opaque("echo ${ a }"));
    assert!(has_opaque("echo ${ a;"));
    // The tokenizer alone still refuses the form.
    let tokens = Lexer::tokenize("echo ${ a; }", DialectSet::BASH).tokens;
    assert!(tokens.iter().any(|t| matches!(t.kind, TokenKind::Error(_))));
}

#[test]
fn bracket_arithmetic_holds_nested_substitutions() {
    for (input, commands) in [
        ("echo $[1 + 2]", vec!["echo $[1 + 2]"]),
        ("echo $[$a + $((1))]", vec!["echo $[$a + $((1))]"]),
        ("echo $[x[1] + 2]", vec!["echo $[x[1] + 2]"]),
        ("echo \"$[$a]\"", vec!["echo \"$[$a]\""]),
    ] {
        assert!(!has_opaque(input), "{input:?}");
        assert_eq!(simple_texts(input), commands, "{input:?}");
    }
    // A character that ends a command or opens a group in the shells that do
    // not read `$[` as arithmetic: `echo $[1;rm x]` runs `rm x` in dash.
    for input in [
        "echo $[1;rm x]",
        "echo $[a|b]",
        "echo $[(1)]",
        "echo $[1\n2]",
        "echo $[1",
        "echo $['a']",
        "echo $[a\\b]",
    ] {
        assert!(has_opaque(input), "{input:?}");
    }
}

#[test]
fn backticks_inside_expansions_are_not_read_as_inside_the_quotes() {
    // Inside `"${ …; }"` the body is read as outside the quotes, so `\"` in
    // backticks is not unescaped; unescaped it would leave an open quote.
    let input = "echo \"${ echo `a \\\"b`; }\"";
    assert!(!has_opaque(input), "{input:?}");
    assert_eq!(
        simple_texts(input),
        [input, "echo `a \\\"b`", "a \\\"b"],
        "{input:?}"
    );
    // Backticks inside `"$((…))"` are evaluated as arithmetic: opaque.
    assert!(has_opaque("echo \"$((`a \\\"b` + 1))\""));
}

#[test]
fn escaped_backticks_in_a_here_document_body_are_not_read() {
    // The shells unescape the body differently (DIALECT, #1988).
    assert!(has_opaque("cat <<E\n`a \\$(b)`\nE\n"));
    // Without a backslash the backticks are read.
    assert!(!has_opaque("cat <<E\n`a $(b)`\nE\n"));
}

#[test]
fn arithmetic_operands_that_hide_a_command_are_ambiguous() {
    // A `$'…'` escape can spell the `[` of a subscript.
    assert_ambiguous("[[ 1 -eq $'\\x5b' ]]", &[]);
    assert_ambiguous("[[ -v $'a\\x5b1]' ]]", &[]);
    assert!(!has_opaque("[[ 1 -eq $'1' ]]"));
    // The offset and the length of a substring, a subscript of `${…}` and of
    // an assignment are evaluated as arithmetic: quoted or computed values
    // can hold a nested subscript with a substitution.
    for input in [
        "echo ${v:'a[$(b)]'}",
        "echo ${v:1:'a[$(b)]'}",
        "echo ${v:$'\\x5b'}",
        "echo ${v:$(b)}",
        "echo ${v:${x[1]}}",
        "echo ${v:\"a[1]\"}",
        "echo ${a['x[$(b)]']}",
        "echo ${a[$(b)]}",
        "echo ${a[\\$(b)]}",
        "a['x[$(b)]']=1",
        "a[$(b)]=1",
        "a[${x:-1}]=1 c",
        "a[\\[]=1 c",
    ] {
        assert!(has_opaque(input), "{input:?}");
    }
    // An assignment subscript fails the item only; the next command is read.
    assert_ambiguous("a[$(b)]=1; echo after", &["echo after"]);
    // A bare name, a number and plain quoted text are read.
    for input in [
        "echo ${v:1:2} ${v: -1} ${v:$x:${y}}",
        "echo ${a[@]} ${a[1]} ${a[$i]} ${a[\"$k\"]} ${a['k']}",
        "a[1]=1 a[$i]=2 a['k']=3 a[\"$k\"]=4",
        "echo ${v:-'a[$(b)]'} ${v/'a[$(b)]'/x}",
    ] {
        assert!(!has_opaque(input), "{input:?}");
    }
}

/// A here-document declared in an item that becomes opaque: the opaque node
/// covers its body (no tree holds it), and the next item is read after it.
#[test]
fn here_document_bodies_of_an_opaque_item_are_covered() {
    for input in [
        "cat <<E && [[ a && b ]]\nbody $(id)\nE\necho after",
        "((rm x)) <<E\nbody $(id)\nE\necho after",
        "cat <<E | { ; }\nbody $(id)\nE\necho after",
        "cat <<E; cat <<F && [[ a && b ]]\nfirst\nE\nsecond $(id)\nF\necho after",
    ] {
        let program = tree(input);
        let text = format!("{program:?}");
        assert!(text.contains("Opaque("), "{input:?}");
        assert!(
            !simple_texts(input)
                .iter()
                .any(|t| t == "id" || t.contains("body")),
            "{input:?}"
        );
        // The body is inside the span of the node, not between nodes.
        let body_end = input
            .rfind("\nE\n")
            .or_else(|| input.rfind("\nF\n"))
            .unwrap()
            + 3;
        let covered = program.lists.iter().any(|list| {
            matches!(list.first.commands.first(), Some(crate::ast::Command::Opaque(o)) if o.span.end >= body_end)
        });
        assert!(covered, "{input:?}: {text}");
        assert_eq!(
            simple_texts(input).last().map(String::as_str),
            Some("echo after"),
            "{input:?}"
        );
    }
}

/// One rule for every arithmetic context (ADR 0184): text that is more than
/// digits, names, operators and plain variable references is opaque. One row
/// per context, each with its hiding and its harmless form.
#[test]
fn every_arithmetic_context_applies_the_same_rule() {
    let hiding = [
        // `$((…))` and `$[…]`
        "echo $(( $(a) ))",
        "echo $(( ${x:-a[$(b)]} ))",
        "echo $(( `a` ))",
        "echo $(( 'a[$(b)]' ))",
        "echo $(( \"a[$(b)]\" ))",
        "echo $[ $(a) ]",
        "echo $[ ${x:-1} ]",
        "echo $[ \"a[1]\" ]",
        // `((…))` and `for ((…))`
        "(( $(a) ))",
        "(( ${x:-1} ))",
        "(( \"a[1]\" ))",
        "for ((i=0; i<$(a); i++)); do b; done",
        "for ((i=0; i<${x:-1}; i++)); do b; done",
        "for ((i=0; i<\"a[1]\"; i++)); do b; done",
        // operators of `[[ … ]]`
        "[[ ${x:-1} -eq 1 ]]",
        "[[ 1 -lt $(a) ]]",
        "[[ -v \"a[1]\" ]]",
        // subscripts of `${…}` and of assignments
        "echo ${a[$(b)]}",
        "echo ${a[${x:-1}]}",
        "a[$(b)]=1",
        "a[${x:-1}]=1",
        // offset and length of a substring
        "echo ${v:$(b)}",
        "echo ${v:1:${x:-1}}",
        // subscripts of array-literal elements
        "a=([$(b)]=1)",
        "a=([${x:-1}]=1)",
        "a=(x [\"b[1]\"]=1)",
        "a=([\\[]=1)",
        "a+=(x [$(b)]=1 y)",
    ];
    for input in hiding {
        assert!(has_opaque(input), "{input:?}");
    }
    // Plain: digits, names, operators, `$name`, `${name}`, `${#name}` and
    // arithmetic expansions of such text (common idioms).
    let plain = [
        "echo $(( 1 + x * $y - ${z} ))",
        "echo $(( $((1 + 2)) * ${#v} ))",
        "echo $[ $a + ${#v} ]",
        "(( 1 < ${#v} && $j > 0 ))",
        "for ((i=0; i<${#a[@]}; i++)); do b; done",
        "[[ ${#v} -eq $((i+1)) ]]",
        "echo ${arr[$((i+1))]}",
        "echo ${v:0:${#v}-1}",
        "echo ${v:$((i+1)):$n}",
        "a[$((i+1))]=1",
        "a=([$((i+1))]=1 [$i]=2 [k]=3 [\"$k\"]=4 [x]=$(b))",
    ];
    for input in plain {
        assert!(!has_opaque(input), "{input:?}");
    }
    // The rest of the input is read after an opaque item.
    assert_ambiguous("a=([$(b)]=1); echo after", &["echo after"]);
    // A command in a plain subscript expression stays a node.
    assert_eq!(
        simple_texts("echo ${arr[$((i+1))]}"),
        ["echo ${arr[$((i+1))]}"]
    );
    assert_eq!(simple_texts("a=([x]=$(b))"), ["a=([x]=$(b))", "b"]);
}

#[test]
fn glued_text_after_an_array_value_refuses_the_rest() {
    // bash takes glued text as part of the assignment; a `#` there is no
    // comment.
    for input in [
        "a=(x)#; id",
        "a=(x)b id",
        "a=(x)`id`",
        "a=(x)$(id)",
        "a=(x)\"#\"; id",
        "a=(x)\\#; id",
        "a=(x){ id",
        "a=(x)} ; id",
        "a=(x)(id)",
        "a=(x)<(id)",
        "a=(x)>(id)",
        // A continuation hides what follows the redirection byte.
        "a=(x)<\\\nf; id",
        "a=(x)2>f; id",
        "a=(x)\r\nid",
        "a+=()#; id",
        "a[1]=(x)#; id",
        "v=1 a=(x)#; id",
    ] {
        assert!(has_opaque(input), "{input:?}");
        assert!(
            !simple_texts(input).iter().any(|text| text == "id"),
            "{input:?}"
        );
    }
    assert_rest_refused("echo ok; a=(x)#; id", &["echo ok"]);
    for input in [
        "a=(x)",
        "a=(x) id",
        "a=(x)\tid",
        "a=(x)\nid",
        "a=(x);id",
        "a=(x)&id",
        "a=(x)&&id",
        "a=(x)|id",
        "a=(x)>f id",
        "a=(x)<f id",
        "(a=(x))",
        "echo $(a=(x))",
        "echo `a=(x)`",
        "a=(x) #; id",
    ] {
        assert!(!has_opaque(input), "{input:?}: {:?}", tree(input));
    }
}

#[test]
fn an_unclosed_bracket_in_any_array_element_refuses_the_rest() {
    // ksh93 reads on until the bracket closes, with or without a `=`.
    for input in [
        "a=(x[ 1)]=2; id",
        "a=(x[ ); id",
        "a=(x[1 ]); id",
        "a=(x[1][ 2)]; id",
        "a=([1][ 2)]; id",
        "a=([1]=x[ ); id",
        "a=(-[ ); id",
        "a=(x=1 [ ); id",
        "a=([$(b)]=1 x[ ); id",
    ] {
        assert!(has_opaque(input), "{input:?}");
        assert!(
            !simple_texts(input).iter().any(|text| text == "id"),
            "{input:?}"
        );
    }
    for input in [
        "a=(x[1] [a-z]* [[:alpha:]] \"[\" '[' \\[ ] x])",
        "a=(x${y:-[})",
    ] {
        assert!(!has_opaque(input), "{input:?}: {:?}", tree(input));
    }
}

#[test]
fn a_bracket_that_is_quoted_or_unpaired_in_a_subscript_refuses_the_rest() {
    // mksh, posh and bash 3.2 count such a bracket.
    for input in [
        "a[\"]\"]=1; id",
        "a[\"$x]\"]=1; id",
        "a[']']=1; id",
        "a[\"x]\"]; id",
        "a[$'x]']=1; id",
        "a[\\]]=1; id",
        "a[\"[]\"]=1; id",
        "a[\"[\"]=1; id",
        "a[${x:-\"]\"}]=1; id",
        "a[${x:-]}]=1; id",
        "a[${x:-]}]; id",
        "a[$(echo ])]=1; id",
        "a[`echo ]`]=1; id",
        "a[b[\"k\"]]=1; id",
        "a=([\"]\"]=1); id",
        "a=([${x:-]}]=1); id",
    ] {
        assert_rest_refused(input, &[]);
    }
    for input in [
        "a[b[1]]=1 c",
        "a[\"k\"]=1 c",
        "a=([b[1]]=1 [\"k\"]=2)",
        "a[$((x[0]+1))]=1 c",
    ] {
        assert!(!has_opaque(input), "{input:?}: {:?}", tree(input));
    }
}

#[test]
fn an_array_literal_with_an_assignment_in_it_is_ambiguous() {
    // ksh93 reads a compound variable and runs `id` in the first row.
    for input in [
        "a=(x=1 id)",
        "a=(x+=1 id)",
        "a=(y x=1)",
        "a=(.x=1 id)",
        "a=(é=1 id)",
        "a=(x.y=1)",
        "a=(x[1]=1 id)",
        "a=(x[1]+=1 id)",
        "a=(x[1][2]=1 id)",
        "a=(x\\\n=1 id)",
        "a=(typeset -i x=y)",
    ] {
        assert_ambiguous(input, &[]);
    }
    assert_ambiguous("a=(x=1); echo after", &["echo after"]);
    for input in ["a=(--x=1 \"x\"=1 x\\=1 $x=1 x$y=1 = [x]=y=1)", "a=(x[1] y)"] {
        assert!(!has_opaque(input), "{input:?}: {:?}", tree(input));
    }
}

#[test]
fn an_unread_assignment_before_an_array_value_refuses_the_rest() {
    // Read again as a subshell, `#; id` would be a comment.
    for input in [
        "a[$(b)]=(x)#; id",
        "a[\\x]=(x)#; id",
        "é=(x)#; id",
        "1=(x)#; id",
        "a=\\\n(x)#; id",
    ] {
        assert_rest_refused(input, &[]);
    }
}

#[test]
fn text_glued_to_a_closed_descriptor_is_ambiguous() {
    // bash runs `id` in each of these.
    for input in ["<&-id", ">&-id", "2<&-id", "<&\\\n-id", "a=(x)<&-id"] {
        assert!(has_opaque(input), "{input:?}");
    }
    for input in ["id <&-", "id >&- x", "id 2>&1-"] {
        assert!(!has_opaque(input), "{input:?}: {:?}", tree(input));
    }
}
