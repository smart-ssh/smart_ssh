//! Where the dialects read the same text differently: one row per divergence
//! point and the bounds on the work.
//!
//! The readings were checked by hand with bash 5.2.21, dash 0.5.12, posh
//! 0.14.1, ksh93u+m 1.0.8, mksh R59 and BusyBox 1.36.1 ash; bash 3.2 from
//! the manual's history and bash 5.3 from its NEWS.

use super::tests::at;
use super::*;
use crate::ast::walk::{restrict_word, Restricted};
use crate::ast::{Command, Program, RedirectTarget};
use crate::span::Span;
use crate::token::{PartKind, Word, WordPart};
use crate::DialectSet;

const ALL: DialectSet = DialectSet::ALL_POSIX_LIKE;

fn parse_in(input: &str, dialects: DialectSet) -> Program {
    let options = ParseOptions {
        dialects,
        ..ParseOptions::default()
    };
    parse(input, &options)
}

fn alternatives(program: &Program) -> Vec<DialectSet> {
    let mut found = Vec::new();
    for list in &program.lists {
        match list.first.commands.first() {
            Some(Command::Alt(alt)) => found.extend(alt.branches.iter().map(|(set, _)| *set)),
            Some(Command::Simple(simple)) => {
                for part in simple.words.iter().flat_map(|word| &word.parts) {
                    if let PartKind::Alternative(branches) = &part.kind {
                        found.extend(branches.iter().map(|(set, _)| *set));
                    }
                }
            }
            _ => {}
        }
    }
    found
}

/// The text of every simple command `dialect` runs.
fn run_by<'a>(input: &'a str, program: &Program, dialect: DialectSet) -> Vec<&'a str> {
    program
        .simple_commands()
        .filter(|c| dialect.is_subset_of(c.dialects))
        .map(|c| at(input, c.command.span))
        .collect()
}

fn set(dialects: &[DialectSet]) -> DialectSet {
    dialects
        .iter()
        .fold(DialectSet::EMPTY, |all, d| all.union(*d))
}

/// An input and, per group of dialects, the commands it runs.
type Row = (&'static str, Vec<(DialectSet, Vec<&'static str>)>);

fn rows() -> Vec<Row> {
    use DialectSet as D;
    let bash = D::BASH;
    let new_bash = set(&[D::BASH5, D::BASH53]);
    let ksh = set(&[D::KSH93, D::MKSH]);
    // The Korn shells outside and in POSIX mode.
    let ksh93 = DialectSet::only(crate::Dialect::Ksh93);
    let mksh = DialectSet::only(crate::Dialect::Mksh);
    let ksh_posix = set(&[
        DialectSet::only(crate::Dialect::Ksh93Posix),
        DialectSet::only(crate::Dialect::MkshPosix),
    ]);
    vec![
        // Bash-only redirection operator followed by more words.
        (
            "a &>f b; c",
            vec![
                (set(&[bash, D::ASH, ksh93, mksh]), vec!["a &>f b", "c"]),
                (set(&[D::POSIX, ksh_posix]), vec!["a", ">f b", "c"]),
            ],
        ),
        // Its appending form.
        (
            "a &>>f b; c",
            vec![
                (set(&[new_bash, mksh]), vec!["a &>>f b", "c"]),
                (set(&[D::POSIX, ksh_posix]), vec!["a", ">>f b", "c"]),
                // The refused list is one opaque node.
                (set(&[D::BASH32, D::ASH, ksh93]), vec!["f b", "c"]),
            ],
        ),
        // Test command: a command name for the plain POSIX shells.
        (
            "[[ a ]]; c",
            vec![
                (set(&[bash, ksh]), vec!["c"]),
                (set(&[D::POSIX, D::ASH]), vec!["[[ a ]]", "c"]),
            ],
        ),
        // Arithmetic command, or two subshells.
        (
            "((a)); c",
            vec![
                // A name in the arithmetic is kept unread.
                (set(&[bash, ksh]), vec!["c"]),
                (set(&[D::POSIX, D::ASH]), vec!["a", "c"]),
            ],
        ),
        // Function definition with the keyword.
        (
            "function f { a; }; c",
            vec![
                (set(&[bash, D::ASH, ksh]), vec!["a", "c"]),
                (D::POSIX, vec!["function f { a", "c"]),
            ],
        ),
        // Menu loop.
        (
            "select x in a; do b; done; c",
            vec![
                (set(&[bash, ksh]), vec!["b", "c"]),
                (set(&[D::POSIX, D::ASH]), vec!["select x in a", "b", "c"]),
            ],
        ),
        // Coprocess keyword.
        (
            "coproc a b; c",
            vec![
                (new_bash, vec!["a b", "c"]),
                (
                    set(&[D::BASH32, D::POSIX, D::ASH, ksh]),
                    vec!["coproc a b", "c"],
                ),
            ],
        ),
        // Quoting with escapes: the command name differs.
        (
            "$'a' b; c",
            vec![
                (set(&[bash, D::ASH, ksh]), vec!["$'a' b", "c"]),
                (D::POSIX, vec!["$'a' b", "c"]),
            ],
        ),
        // Translated string.
        (
            "a $\"x\"; c",
            vec![
                (set(&[bash, ksh]), vec!["a $\"x\"", "c"]),
                (set(&[D::POSIX, D::ASH]), vec!["a $\"x\"", "c"]),
            ],
        ),
        // Old arithmetic form.
        (
            "a $[1]; c",
            vec![
                (bash, vec!["a $[1]", "c"]),
                (set(&[D::POSIX, D::ASH, ksh]), vec!["a $[1]", "c"]),
            ],
        ),
        // Descriptor name in braces.
        (
            "a {fd}>f b; c",
            vec![
                (set(&[new_bash, D::KSH93]), vec!["a {fd}>f b", "c"]),
                (
                    set(&[D::BASH32, D::POSIX, D::ASH, D::MKSH]),
                    vec!["a {fd}>f b", "c"],
                ),
            ],
        ),
        // Here-string.
        (
            "a <<<w b; c",
            vec![
                (set(&[bash, ksh]), vec!["a <<<w b", "c"]),
                (set(&[D::POSIX, D::ASH]), vec!["w b", "c"]),
            ],
        ),
        // Process substitution.
        (
            "a <(b) d; c",
            vec![
                (set(&[bash, D::ASH, D::KSH93]), vec!["a <(b) d", "b", "c"]),
                (set(&[D::POSIX, D::MKSH]), vec!["d", "c"]),
            ],
        ),
        // Extended glob.
        (
            "a x@(b|c) d; c",
            vec![
                (set(&[bash, ksh]), vec!["a x@(b|c) d", "c"]),
                (set(&[D::POSIX, D::ASH]), vec!["d", "c"]),
            ],
        ),
        // Function substitution.
        (
            "a ${ b; } d; c",
            vec![
                (set(&[D::BASH53, ksh]), vec!["a ${ b; } d", "b", "c"]),
                (
                    set(&[D::BASH32, D::BASH5, D::POSIX, D::ASH]),
                    vec!["d", "c"],
                ),
            ],
        ),
        // The reserved word before a pipeline: the utility elsewhere.
        (
            "time x=1 a; c",
            vec![
                (set(&[bash, ksh]), vec!["x=1 a", "c"]),
                (set(&[D::POSIX, D::ASH]), vec!["time x=1 a", "c"]),
            ],
        ),
        // A group behind a negation, a file name pattern in the Korn shells.
        (
            "c; !(a)",
            vec![
                (ksh, vec!["c"]),
                (set(&[bash, D::POSIX, D::ASH]), vec!["c", "a"]),
            ],
        ),
        // Pipe of both outputs, coprocess in the Korn shells.
        (
            "a |& b; c",
            vec![
                (new_bash, vec!["a", "b", "c"]),
                (ksh, vec!["a", "b", "c"]),
                (set(&[D::BASH32, D::POSIX, D::ASH]), vec!["b", "c"]),
            ],
        ),
    ]
}

#[test]
fn every_divergence_point_has_a_branch_per_reading() {
    for (input, expected) in rows() {
        let program = parse_in(input, ALL);
        let groups: Vec<DialectSet> = expected.iter().map(|(set, _)| *set).collect();
        assert_eq!(alternatives(&program), groups, "{input:?}");
        for (dialects, commands) in &expected {
            assert_eq!(&run_by(input, &program, *dialects), commands, "{input:?}");
        }
        // What follows the point is read once.
        assert_eq!(program.lists.len(), 2, "{input:?}");
    }
}

#[test]
fn a_refused_reading_is_an_opaque_node_in_its_branch() {
    for (input, refused) in [
        ("a &>>f b; c", DialectSet::ASH),
        ("a |& b; c", DialectSet::POSIX),
        ("a <<<w b; c", DialectSet::POSIX),
        ("a <(b) d; c", DialectSet::MKSH),
        ("a ${ b; } d; c", DialectSet::BASH5),
        ("a x@(b|c) d; c", DialectSet::POSIX),
    ] {
        let program = parse_in(input, ALL);
        let Some(Command::Alt(alt)) = program.lists[0].first.commands.first() else {
            panic!("{input:?}: no alternative");
        };
        for (dialects, branch) in &alt.branches {
            assert_eq!(
                format!("{branch:?}").contains("Opaque("),
                refused.is_subset_of(*dialects),
                "{input:?} {dialects:?}"
            );
        }
    }
}

#[test]
fn arithmetic_for_and_a_test_command_as_a_function_body_split() {
    let input = "for ((;;)); do a; done; c";
    let program = parse_in(input, ALL);
    let known = set(&[DialectSet::BASH, DialectSet::KSH93, DialectSet::MKSH]);
    let others = set(&[DialectSet::POSIX, DialectSet::ASH]);
    assert_eq!(alternatives(&program), [known, others]);
    assert_eq!(run_by(input, &program, known), ["a", "c"]);
    // A syntax error: the rest of the line is not read.
    assert_eq!(run_by(input, &program, others), Vec::<&str>::new());

    let input = "f() [[ a ]]; c";
    let program = parse_in(input, ALL);
    let others = set(&[DialectSet::POSIX, DialectSet::ASH]);
    let known = set(&[DialectSet::BASH, DialectSet::KSH93, DialectSet::MKSH]);
    assert_eq!(alternatives(&program), [known, others]);
    assert_eq!(run_by(input, &program, known), ["c"]);
    assert_eq!(run_by(input, &program, others), ["a ]]", "c"]);
}

#[test]
fn groups_that_end_a_nested_list_apart_split_the_element_around_it() {
    let input = "x $(case y in (y) a ;; esac; [[ ( b ) ]]) z; c";
    let program = parse_in(input, ALL);
    let known = set(&[DialectSet::BASH, DialectSet::KSH93, DialectSet::MKSH]);
    let others = set(&[DialectSet::POSIX, DialectSet::ASH]);
    assert_eq!(alternatives(&program), [known, others]);
    assert_eq!(
        run_by(input, &program, known),
        ["x $(case y in (y) a ;; esac; [[ ( b ) ]]) z", "a", "c"]
    );
    assert_eq!(run_by(input, &program, others), ["z", "c"]);
}

#[test]
fn all_posix_like_dialects_are_the_default() {
    assert_eq!(ParseOptions::default().dialects, ALL);
}

#[test]
fn every_point_of_the_table_is_reached_by_a_row_or_a_case_test() {
    let inputs: Vec<&str> = rows()
        .iter()
        .map(|(input, _)| *input)
        .chain([
            "case a in a) b ;& c) d;; esac",
            "case a in a) b ;;& c) d;; esac",
            // `the_end_bash_3_2_finds_splits_the_substitution`
            "x $(case y in y) a ;; esac) z; c",
            // `the_name_space_keyword_of_ksh93_is_kept_unread`
            "namespace n { a; }; c",
            // `the_korn_shells_refuse_an_arithmetic_expression_ksh93_can_run`
            "a; b $((1 })); c",
        ])
        .collect();
    let mut tokens = vec![
        "&>f",
        "&>>f",
        "|&",
        ";&",
        ";;&",
        "[[",
        "((",
        "function",
        "select",
        "coproc",
        "$'",
        "$\"",
        "$[",
        "{fd}>",
        "<<<",
        "<(",
        "${ ",
        "@(",
        "!(",
        "y) a",
        "time ",
        "namespace",
        "1 }",
    ];
    assert_eq!(tokens.len(), crate::dialect::Divergence::ALL.len());
    tokens.retain(|token| !inputs.iter().any(|input| input.contains(token)));
    assert_eq!(tokens, Vec::<&str>::new());
}

#[test]
fn the_korn_shells_refuse_an_arithmetic_expression_ksh93_can_run() {
    // ksh93 runs `b` here: it reads `$((` as `$(` and a subshell.
    for input in [
        "a $((}\nb\n))",
        "a $(( 1 }\nb\n))",
        "a \"$((%};b\n))\"",
        "x=$((1+1}|b\n))",
        "a ${x:-$((}\nb\n))}",
        "a $(($[1 }]\nb\n))",
        "a $((\")\";b ))",
        "a $((1\")\" |b ))",
        "a $((\"-)\"?a|b ))",
        "a $((${#x}\")\"|b ))",
        "a $(($\"y)\"|b ))",
    ] {
        let program = parse_in(input, DialectSet::KSH93);
        assert!(format!("{program:?}").contains("Opaque("), "{input:?}");
        assert_eq!(
            run_by(input, &program, DialectSet::KSH93),
            Vec::<&str>::new(),
            "{input:?}"
        );
    }
    let input = "a; b $((1 })); c";
    let program = parse_in(input, ALL);
    let korn = DialectSet::KSH93.union(DialectSet::MKSH);
    assert_eq!(run_by(input, &program, korn), ["a"]);
    assert_eq!(
        run_by(input, &program, DialectSet::BASH),
        ["a", "b $((1 }))", "c"]
    );
    // A brace that closes an expansion or is quoted is not in the expression.
    for input in [
        "a $((x + y * (z - 1))); c",
        "a $((${x} + ${#y})); c",
        "a $((\"}\" + \\})); c",
        "a $(($1 + ${#v})); c",
    ] {
        let program = parse_in(input, ALL);
        assert!(!format!("{program:?}").contains("Alt("), "{input:?}");
        assert!(!format!("{program:?}").contains("Opaque("), "{input:?}");
    }
}

#[test]
fn a_file_read_substitution_is_the_same_for_every_dialect() {
    let program = parse_in("a $(<f); c", ALL);
    assert!(!format!("{program:?}").contains("Alt("));
}

#[test]
fn only_a_plain_group_is_an_extended_glob() {
    for input in [
        "a x@(b;c)",
        "a x@($(b))",
        "a x@(b c)",
        "a x\\@(b)",
        "a x'@'(b)",
        "a x(b)",
    ] {
        let program = parse_in(input, DialectSet::BASH5);
        assert!(format!("{program:?}").contains("Opaque("), "{input:?}");
    }
    // In command position `!(…)` stays the negation of a subshell, except in
    // the Korn shells.
    let program = parse_in("!(a)", ALL);
    assert_eq!(run_by("!(a)", &program, DialectSet::BASH), ["a"]);
    assert_eq!(
        run_by("!(a)", &program, DialectSet::MKSH),
        Vec::<&str>::new()
    );
}

#[test]
fn a_refused_part_inside_a_word_refuses_the_whole_word() {
    for input in ["a \"${ b; }\" d; c", "a ${x:-<(b)} d; c"] {
        let program = parse_in(input, ALL);
        assert_eq!(
            run_by(input, &program, DialectSet::POSIX),
            ["d", "c"],
            "{input:?}"
        );
        assert_eq!(program.lists.len(), 2, "{input:?}");
    }
}

#[test]
fn several_points_in_one_element_stay_within_the_dialect_count() {
    let input = "a &>f b |& c <<<d ${ e; } $'x' {f}>g; ".repeat(500);
    let (program, work) = parse_with_work(&input, &ParseOptions::default());
    let dialects = crate::Dialect::ALL.len();
    assert!(work <= 4 * dialects * input.len(), "work {work}");
    let most = most_readings(&input, &program, &["${ "]);
    assert!(most <= 3, "{most} readings of one byte");
}

#[test]
fn case_terminators_of_the_extensions_split_the_case_command() {
    for (input, known) in [
        (
            "case a in a) b ;& c) d;; esac",
            set(&[
                DialectSet::BASH5,
                DialectSet::BASH53,
                DialectSet::KSH93,
                DialectSet::MKSH,
            ]),
        ),
        (
            "case a in a) b ;;& c) d;; esac",
            set(&[DialectSet::BASH5, DialectSet::BASH53, DialectSet::MKSH]),
        ),
    ] {
        let program = parse_in(input, ALL);
        let groups = alternatives(&program);
        assert_eq!(groups.first(), Some(&known), "{input:?}");
        assert_eq!(set(&groups), ALL, "{input:?}");
        assert_eq!(run_by(input, &program, known), ["b", "d"], "{input:?}");
        assert!(format!("{program:?}").contains("Opaque("), "{input:?}");
    }
}

#[test]
fn a_divergence_inside_a_substitution_stays_inside_it() {
    let input = "x $(a &>f b) y; c";
    let program = parse_in(input, ALL);
    assert_eq!(alternatives(&program), [], "no split outside");
    assert_eq!(
        run_by(input, &program, DialectSet::POSIX),
        ["x $(a &>f b) y", "a", ">f b", "c"]
    );
}

#[test]
fn a_divergence_after_a_here_document_keeps_its_body() {
    let input = "cat <<E; a &>f b\n$(x)\nE\nc";
    let program = parse_in(input, ALL);
    assert_eq!(
        run_by(input, &program, DialectSet::BASH5),
        ["cat <<E", "x", "a &>f b", "c"]
    );
    assert_eq!(
        run_by(input, &program, DialectSet::POSIX),
        ["cat <<E", "x", "a", ">f b", "c"]
    );
}

#[test]
fn no_divergence_means_no_alternative_and_the_same_tree() {
    let input = "a | b && c; (d >f) || e $(g); case h in i) j;; esac";
    let all = parse_in(input, ALL);
    let one = parse_in(input, DialectSet::BASH5);
    // Only the dialect sets of the programs differ.
    let narrowed = crate::ast::walk::restrict(&all, DialectSet::BASH5);
    assert_eq!(narrowed.lists, one.lists);
    assert!(!format!("{all:?}").contains("Alt("));
}

#[test]
fn one_dialect_never_splits() {
    for (input, _) in rows() {
        for dialect in crate::Dialect::ALL {
            let program = parse_in(input, DialectSet::only(dialect));
            assert!(
                !format!("{program:?}").contains("Alt("),
                "{input:?} {dialect:?}"
            );
        }
    }
}

/// The most readings any byte has: the distinct commands it is part of. The
/// same command listed for several groups of dialects is one reading. Commands
/// holding `skip` are left out, as they cover the commands of a substitution.
fn most_readings(input: &str, program: &Program, skip: &[&str]) -> usize {
    let spans: std::collections::HashSet<(usize, usize)> = program
        .simple_commands()
        .map(|c| (c.command.span.start, c.command.span.end))
        .filter(|(start, end)| !skip.iter().any(|s| input[*start..*end].contains(s)))
        .collect();
    let mut readings = vec![0usize; input.len()];
    for (start, end) in spans {
        readings[start..end].iter_mut().for_each(|n| *n += 1);
    }
    readings.into_iter().max().unwrap_or(0)
}

/// `work ≤ c · 3 · len`; `c` as in `tests_properties`, plus one pass for the
/// scans of `lexer::unread_end`.
fn assert_linear(input: &str) {
    let (program, work) = parse_with_work(input, &ParseOptions::default());
    assert!(
        work <= (4 * 3 + 1) * input.len(),
        "work {work} for {} bytes",
        input.len()
    );
    // Only the innermost commands: an outer one covers its substitutions.
    let most = most_readings(input, &program, &["$(", "${ "]);
    assert!(most <= 3, "{most} readings of one byte");
}

#[test]
fn many_divergences_in_sequence_are_linear() {
    for (input, _) in rows() {
        assert_linear(&format!("{}; ", input.trim_end_matches("; c")).repeat(1000));
    }
    assert_linear(&"a &>f b; ".repeat(1000));
    assert_linear(&"a |& b; ".repeat(1000));
    assert_linear(&"a &>f ".repeat(1000));
}

#[test]
fn divergences_nested_in_substitutions_are_linear() {
    // The divergence before and after the nested substitution: the second
    // order reads the inner list before the outer one splits.
    for (open, close) in [("a &>f $(", ")"), ("a $(", ") &>f"), ("a $(", ") |& b")] {
        let input = format!("{}x &>f y{}", open.repeat(32), close.repeat(32));
        assert_linear(&input);
        let program = parse_in(&input, ALL);
        assert!(
            run_by(&input, &program, DialectSet::only(crate::Dialect::Mksh)).contains(&"x &>f y"),
            "{open:?}"
        );
    }
}

#[test]
fn nested_divergences_hold_on_a_small_stack() {
    let deep = DEFAULT_MAX_DEPTH * 10;
    for (open, close) in [
        ("a &>f $(", ")"),
        ("a $(", ") &>f"),
        ("{ a &>f; ", "; }"),
        ("case x in x) a |& ", ";;& esac"),
        ("echo \"$(a |& ", ")\""),
    ] {
        let input = format!("{}x &>f y{}", open.repeat(deep), close.repeat(deep));
        std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(move || drop(parse_in(&input, ALL)))
            .unwrap()
            .join()
            .expect("the parser overflowed the stack or panicked");
    }
}

/// What `dialect` runs is the same whether it is parsed alone or among all.
fn assert_read_alike(input: &str) {
    let program = parse_in(input, ALL);
    super::tests_properties::check_tree(input, &program);
    for dialect in crate::Dialect::ALL {
        let only = DialectSet::only(dialect);
        let single = parse_in(input, only);
        assert_eq!(
            run_by(input, &program, only),
            run_by(input, &single, only),
            "{dialect:?} {input:?}"
        );
    }
}

/// A group splits further inside a substitution: the other groups stay.
#[test]
fn a_split_inside_one_group_of_a_nested_list_keeps_the_other_groups() {
    assert_read_alike("$(>$[[[ >[[ )");
}

/// Groups that stand at the same offset with another token read ahead do not
/// join there.
#[test]
fn groups_join_only_where_the_token_read_ahead_agrees() {
    assert_read_alike(")$\"$()$\"a");
}

/// A group that cannot read a substitution fails alone: the others read it.
#[test]
fn a_failure_of_one_group_inside_a_substitution_stays_in_its_branch() {
    let input = "\"$([[ a) $\"";
    let program = parse_in(input, ALL);
    assert_eq!(run_by(input, &program, DialectSet::POSIX), [input, "[[ a"]);
    assert!(run_by(input, &program, DialectSet::BASH5).is_empty());
}

/// A token read ahead holds a substitution with alternatives when the element
/// splits: each group keeps its own branch of it, so the tree does not double
/// with every level.
#[test]
fn the_tree_does_not_double_with_the_nesting() {
    let size = |levels: usize| {
        let mut input = String::from("a &>f b");
        for _ in 0..levels {
            input = format!("fi $( {input} ) &>f");
        }
        parse_in(&input, ALL).simple_commands().count()
    };
    let (shallow, deep) = (size(6), size(12));
    assert!(deep <= 3 * shallow, "{shallow} commands, then {deep}");
}

/// bash and mksh join the two `(` over a line continuation, ksh93 does not:
/// nothing after the first one is read.
#[test]
fn a_line_continuation_between_two_parentheses_is_refused() {
    for input in [
        "(\\\n( a ) )",
        "(\\\n\\\n(1)) && a",
        "for (\\\n(i=0;i<1;i++)); do a; done",
    ] {
        let program = parse_in(input, ALL);
        assert!(
            run_by(input, &program, DialectSet::BASH5).is_empty(),
            "{input:?}"
        );
        assert!(
            format!("{program:?}").contains("AmbiguousConstruct"),
            "{input:?}"
        );
    }
}

/// The alternative stands in the body that meets the point: the command around
/// it is read once, and so is what follows in the body.
#[test]
fn a_divergence_in_a_compound_body_splits_only_that_body() {
    for input in [
        "{ d; a &>f b; c; }; e",
        "( d; a &>f b; c ); e",
        "if d; then a &>f b; c; fi; e",
        "while d; do a &>f b; c; done; e",
        "for i in x; do d; a &>f b; c; done; e",
        "case x in y) d; a &>f b; c;; esac; e",
        "f() { d; a &>f b; c; }; e",
        "{ { d; a &>f b; c; }; }; e",
    ] {
        let program = parse_in(input, ALL);
        assert_eq!(alternatives(&program), [], "{input:?}");
        assert!(format!("{program:?}").contains("Alt("), "{input:?}");
        let commands = |dialect| {
            let mut run = run_by(input, &program, dialect);
            run.retain(|text| *text != "d" && *text != "e");
            run
        };
        assert_eq!(commands(DialectSet::BASH5), ["a &>f b", "c"], "{input:?}");
        assert_eq!(commands(DialectSet::POSIX), ["a", ">f b", "c"], "{input:?}");
        assert_read_alike(input);
    }
}

/// A body whose alternative cannot stand inside it is read per group as part
/// of the command around it: a group that fails in it, and a here-document
/// whose body comes after the alternative.
#[test]
fn a_body_that_cannot_hold_its_alternative_splits_the_command_around_it() {
    for input in [
        "{ a |& b; }; e",
        "{ cat <<E && a &>f b; }\n$(x)\nE\ne",
        "{ cat <<E; a &>f b; }\n$(x)\nE\ne",
    ] {
        let program = parse_in(input, ALL);
        assert_read_alike(input);
        assert_eq!(set(&alternatives(&program)), ALL, "{input:?}");
    }
}

#[test]
fn divergences_in_nested_bodies_are_linear() {
    for (open, close) in [
        ("{ ", "; }"),
        ("( ", " )"),
        ("if a; then ", "; fi"),
        ("{ a &>f b; ", "; }"),
    ] {
        assert_linear(&format!("{}x &>f y{}", open.repeat(31), close.repeat(31)));
    }
}

/// A group that fails inside a substitution makes the element around it be
/// read per group, at every level. What each level read is kept, the failures
/// and splits included, or the work grows with the depth.
#[test]
fn failures_that_pass_outward_through_substitutions_are_linear() {
    for (open, close) in [
        ("a $( ", " ; [[ ( b ) ]] )"),
        ("a $( ", " |& [[ ( b ) ]] )"),
        ("a ${ a |& ", "; }"),
        ("a ${ ", " |& [[ ( b ) ]] ; }"),
    ] {
        for levels in [8, 31] {
            assert_linear(&format!(
                "{}x &>f y{}",
                open.repeat(levels),
                close.repeat(levels)
            ));
        }
    }
}

/// Compound bodies are kept per place and dialect set; a failure that passes
/// outward through nested bodies still stays within the bound.
#[test]
fn failures_that_pass_outward_through_bodies_stay_within_the_bound() {
    for (open, close) in [
        ("{ a; ", "; [[ b )]]; }"),
        ("while a; do ", "; b |& [[ c )]]; done"),
        ("{ a |& cat <<E; ", "\nE\n }"),
    ] {
        assert_linear(&format!("{}x &>f y{}", open.repeat(31), close.repeat(31)));
    }
}

/// The shells with and without the quoting end the word at the same place: the
/// word holds both readings and the command is read once.
#[test]
fn a_quoting_difference_stays_inside_its_word() {
    for input in ["a $'b' c; d", "a $\"b $c\" e; d", "a ${x:-$'b'} c; d"] {
        let program = parse_in(input, ALL);
        let text = format!("{program:?}");
        assert!(text.contains("Alternative("), "{input:?}");
        assert!(!text.contains("Alt("), "{input:?}");
        assert_eq!(program.simple_commands().count(), 2, "{input:?}");
        for dialect in crate::Dialect::ALL {
            let only = DialectSet::only(dialect);
            let narrowed = crate::ast::walk::restrict(&program, only);
            assert_eq!(narrowed.lists, parse_in(input, only).lists, "{input:?}");
        }
    }
    // The inner trees are not copied into both readings.
    let program = parse_in("a $\"$(b)\"; d", ALL);
    assert!(!format!("{program:?}").contains("Alternative("));
    assert_eq!(alternatives(&program).len(), 2);
}

/// Where the groups differ in one command of a list only, the rest of the list
/// stands once.
#[test]
fn a_difference_in_one_command_stays_in_its_place() {
    for input in ["a | [[ b ]]; c", "a && [[ b ]] || d; c", "[[ b ]] | a; c"] {
        let program = parse_in(input, ALL);
        let list = &program.lists[0];
        let outer = list.first.commands.len() + list.rest.len();
        assert!(outer > 1, "{input:?}");
        assert!(format!("{program:?}").contains("Alt("), "{input:?}");
        let a_count = program
            .simple_commands()
            .filter(|c| at(input, c.command.span) == "a")
            .count();
        assert_eq!(a_count, 1, "{input:?}");
        for dialect in crate::Dialect::ALL {
            let only = DialectSet::only(dialect);
            let narrowed = crate::ast::walk::restrict(&program, only);
            assert_eq!(narrowed.lists, parse_in(input, only).lists, "{input:?}");
        }
    }
}
/// Backticks with a backslash are read by a tokenizer of their own: a split
/// that leaves it reaches the element around the word.
#[test]
fn a_split_inside_escaped_backticks_keeps_the_other_groups() {
    for input in ["`a $'\\'`", "`>{ $'\\'`"] {
        assert_read_alike(input);
        let program = parse_in(input, ALL);
        assert!(!run_by(input, &program, DialectSet::POSIX).is_empty());
    }
}

/// A body read by the groups on their own holds what each of them runs in it.
#[test]
fn a_here_document_body_read_by_the_groups_keeps_every_reading() {
    for input in ["<<E\n$($[))\nE\nc", "x; <<E\n$($[a))\nE\nc"] {
        assert_read_alike(input);
    }
}

#[test]
fn a_refused_part_in_a_here_document_body_refuses_the_branch() {
    let input = "cat <<E; a\n${ x;}\nE\nb";
    let program = parse_in(input, ALL);
    let funsub = set(&[DialectSet::BASH53, DialectSet::KSH93, DialectSet::MKSH]);
    assert_eq!(run_by(input, &program, funsub), ["cat <<E", "x", "a", "b"]);
    // The shells without function substitutions refuse the body: an opaque
    // node in their branch, and nothing of the body.
    let others = set(&[DialectSet::BASH32, DialectSet::BASH5, DialectSet::POSIX]);
    assert_eq!(run_by(input, &program, others), ["cat <<E", "a", "b"]);
    assert!(format!("{program:?}").contains("reason: UnexpectedToken"));
}

#[test]
fn a_refused_word_in_a_test_command_keeps_the_whole_test_unread() {
    let input = "[[ ${ x;} && y ]]; c";
    let program = parse_in(input, ALL);
    assert_eq!(run_by(input, &program, DialectSet::BASH5), ["c"]);
}

#[test]
fn an_escaped_quote_in_backticks_in_a_quoted_expansion_is_refused() {
    for input in [
        r#"echo "${x:-`a \"; b; \"`}"; c"#,
        r#"echo "${x:-"`a \"; b; \"`"}"; c"#,
    ] {
        let program = parse_in(input, ALL);
        assert!(
            format!("{program:?}").contains("EscapedBackticks"),
            "{input}"
        );
    }
    // Outside quotes and outside the expansion the shells agree.
    // A substitution inside the expansion is outside its quotes again.
    for input in [
        r#"echo ${x:-`a \"b\"`}"#,
        r#"echo "`a \"b\"`""#,
        r#"echo "${x:-$(a "`b \"c\"`")}""#,
        r#"echo "${x:-$(a `b \"c\"`)}""#,
    ] {
        let program = parse_in(input, ALL);
        assert!(!format!("{program:?}").contains("Opaque("), "{input}");
    }
}

/// bash 3.2 looks for the `)` of a substitution without reading the commands.
/// Where it finds another one, its reading refuses the rest.
#[test]
fn the_end_bash_3_2_finds_splits_the_substitution() {
    let others = set(&[
        DialectSet::BASH5,
        DialectSet::BASH53,
        DialectSet::POSIX,
        DialectSet::ASH,
        DialectSet::KSH93,
        DialectSet::MKSH,
    ]);
    for (input, commands) in [
        ("x $(case y in y) a ;; esac) z; c", vec!["a", "c"]),
        ("x $(a # )\n) z; c", vec!["a", "c"]),
        ("x <(a # (\n) z; c", vec!["a", "c"]),
    ] {
        let program = parse_in(input, ALL);
        let run = run_by(input, &program, DialectSet::BASH32);
        assert_eq!(run, Vec::<&str>::new(), "{input:?}");
        let run = run_by(input, &program, DialectSet::BASH5);
        assert!(
            commands.iter().all(|c| run.contains(c)),
            "{input:?} {run:?}"
        );
    }
    let input = "x $(case y in y) a ;; esac) z; c";
    let program = parse_in(input, ALL);
    assert_eq!(alternatives(&program), [others, DialectSet::BASH32]);
    // Parentheses that pair up, quotes and escapes keep the end where it is.
    for input in [
        "x $(case y in (y) a ;; esac) z",
        "x $(a ')' \")\" \\) `)` $')' \"$(b \")\")\") z",
        "x $(a $((1 + (2))) # ()\n) z",
    ] {
        let program = parse_in(input, ALL);
        assert!(!format!("{program:?}").contains("Alt("), "{input:?}");
    }
}

/// The shells without function substitutions look for the `}` without reading
/// the commands: where they find another one, their reading refuses the rest.
#[test]
fn a_function_substitution_that_ends_elsewhere_refuses_the_rest() {
    for (input, after) in [
        ("x ${ a; } y; c", vec!["c"]),
        ("x ${ a # }\n} y; c", vec![]),
        ("x ${ { a; }; } y; c", vec![]),
        ("x ${ a # '\n} y; c", vec![]),
    ] {
        let program = parse_in(input, ALL);
        let run = run_by(input, &program, DialectSet::POSIX);
        assert_eq!(run.contains(&"c"), !after.is_empty(), "{input:?} {run:?}");
    }
}

#[test]
fn the_name_space_keyword_of_ksh93_is_kept_unread() {
    let input = "namespace n { a; }; c";
    let program = parse_in(input, ALL);
    // Both modes of ksh93 against all others.
    let others = set(&[
        DialectSet::BASH,
        DialectSet::POSIX,
        DialectSet::ASH,
        DialectSet::MKSH,
    ]);
    assert_eq!(alternatives(&program), [DialectSet::KSH93, others]);
    let run = run_by(input, &program, DialectSet::KSH93);
    assert_eq!(run, Vec::<&str>::new());
    let run = run_by(input, &program, DialectSet::MKSH);
    assert!(run.contains(&"namespace n { a"), "{run:?}");
}

#[test]
fn a_check_one_reading_fails_stays_in_that_branch() {
    // `$'…'` and `$"…"` are a `$` for the plain shells, which `>&` would
    // expand a second time.
    for input in ["a >&$'x' b; c", "a >&$\"x\" b; c", ">&$''"] {
        assert_read_alike(input);
        let program = parse_in(input, ALL);
        let listed = run_by(input, &program, DialectSet::BASH);
        assert!(!listed.is_empty(), "{input:?}");
    }
    // `$'\n'` hides text in arithmetic; the plain shells read it as written.
    for input in ["a ${x:$'\\n'}; b", "a ${x[$'\\n']}; b", "x[$'\\n']=1 a; b"] {
        assert_read_alike(input);
        let program = parse_in(input, ALL);
        let listed = run_by(input, &program, DialectSet::POSIX);
        assert_eq!(listed.last(), Some(&"b"), "{input:?}");
    }
}

/// Text behind a closing word that the dialects read differently has the whole
/// element read again, at every level of nesting. A body is read once per set
/// of dialects all the same.
#[test]
fn divergences_after_closing_words_stay_linear() {
    let tails = [" |& x &>f y", " &>>f <<<d", " |& [[ b ]] &>f y"];
    for (open, close) in [
        ("{ ", "; }"),
        ("( ", " )"),
        ("if a; then ", "; fi"),
        ("while ", "; do a; done"),
        ("for i in a; do ", "; done"),
        ("case x in x) ", ";; esac"),
    ] {
        for tail in tails {
            let mut input = "a &>f b; ".repeat(100);
            for _ in 0..31 {
                input = format!("{open}{input}{close}{tail}");
            }
            let (_, work) = parse_with_work(&input, &ParseOptions::default());
            let bound = 4 * crate::Dialect::ALL.len() * input.len();
            assert!(work <= bound, "{open:?} {tail:?}: work {work}");
        }
    }
}

/// A here-document body that a dialect refuses keeps its place: the bodies
/// after it still belong to their own `<<`.
#[test]
fn a_refused_here_document_body_does_not_move_the_later_bodies() {
    let input = "a <<E\n${ x; }\nE\nb <<F\n$(c)\nF\n";
    let program = parse_in(input, ALL);
    let run = run_by(input, &program, DialectSet::POSIX);
    assert!(run.contains(&"c"), "{run:?}");
    let narrowed = crate::ast::walk::restrict(&program, DialectSet::POSIX);
    let bodies: Vec<_> = narrowed
        .simple_commands()
        .flat_map(|found| &found.command.redirects)
        .filter_map(|redirect| match &redirect.target {
            RedirectTarget::HereDoc(doc) => Some((doc.delimiter.clone(), doc.body_span)),
            RedirectTarget::Word(_) => None,
        })
        .collect();
    let second = input.find("$(c)").map(|at| Span::new(at, at + 5));
    assert!(
        bodies
            .iter()
            .any(|(delimiter, span)| delimiter == "F" && Some(*span) == second),
        "{bodies:?}"
    );
}

/// Inside double quotes the shells without function substitution pair quotes
/// and braces by other rules than the scan for the `}`: their reading refuses
/// the rest.
#[test]
fn quotes_in_a_quoted_function_substitution_refuse_the_rest() {
    let input = "\"${ x '}'; }\"; c";
    let program = parse_in(input, ALL);
    assert!(run_by(input, &program, DialectSet::POSIX).is_empty());
    // Unquoted, the scan and the shells agree.
    let input = "x ${ a '}'; }; c";
    let program = parse_in(input, ALL);
    assert_eq!(
        run_by(input, &program, DialectSet::POSIX).last(),
        Some(&"c")
    );
}

/// ksh93 and mksh can end `${ …;}` at a `}` that is no command of its own, and
/// a `}` in a comment or here-document misleads the scan.
#[test]
fn a_function_substitution_with_an_uncertain_end_is_opaque() {
    for input in [
        "x ${ a }; }; c",
        "x ${ a \"b\"}; }; c",
        "x ${ a $y}; }; c",
        "x ${ a # ${\nb }\n}; c",
        "x ${ a <<E\n${\nE\nb }\n}; c",
    ] {
        let program = parse_in(input, ALL);
        let run = run_by(input, &program, DialectSet::MKSH);
        assert!(!run.contains(&"c"), "{input:?} {run:?}");
        assert!(format!("{program:?}").contains("Opaque("), "{input:?}");
    }
    let input = "x ${ a ${b}; }; c";
    let program = parse_in(input, ALL);
    assert_eq!(run_by(input, &program, DialectSet::MKSH).last(), Some(&"c"));
}

#[test]
fn a_closing_brace_in_a_subscript_is_refused() {
    for input in ["a ${x[}; b; ]}", "a \"${x['}; b; ']}\"", "a ${x[\"}\"]}; b"] {
        let program = parse_in(input, ALL);
        assert!(
            run_by(input, &program, DialectSet::BASH5).is_empty(),
            "{input:?}"
        );
        assert!(format!("{program:?}").contains("Opaque("), "{input:?}");
    }
    let input = "a ${x[${i}]} \"${y[${z}]}\"; b";
    let program = parse_in(input, ALL);
    assert_eq!(
        run_by(input, &program, DialectSet::BASH5).last(),
        Some(&"b")
    );
}

/// Where the Korn shells end a `!(…)` and what follows it is not known.
#[test]
fn the_korn_shells_read_nothing_after_a_negated_pattern() {
    let input = "!(a) >f; c";
    let program = parse_in(input, ALL);
    assert!(run_by(input, &program, DialectSet::KSH93).is_empty());
    assert_eq!(run_by(input, &program, DialectSet::POSIX), ["a", "c"]);
}

/// `time` moves where a command starts, the operators where it ends: together
/// they would give more readings than there are families of shells.
#[test]
fn more_readings_than_families_leave_the_list_unread() {
    for input in ["time a &>f b", "c && time a &>f b"] {
        let program = parse_in(input, ALL);
        assert_eq!(program.simple_commands().count(), 0, "{input:?}");
        assert!(format!("{program:?}").contains("Opaque("), "{input:?}");
    }
    // The lists around it are read.
    let program = parse_in("c; time a &>f b; d", ALL);
    assert_eq!(
        run_by("c; time a &>f b; d", &program, DialectSet::POSIX),
        ["c", "d"]
    );
    // A here-document body it declares is part of the unread text.
    let input = "time a &>f <<E b\n$(e)\nE\n";
    let program = parse_in(input, ALL);
    let unread = program.lists.first().map(|list| list.span);
    assert_eq!(unread, Some(Span::new(0, input.len())));
    // Inside substitutions the commands around them are not counted.
    for input in ["a $(b $(c &>f d))", "time a $(b &>f c)", "time a; b &>f c"] {
        let program = parse_in(input, ALL);
        assert!(!format!("{program:?}").contains("Opaque("), "{input:?}");
        assert!(most_readings(input, &program, &["$("]) <= 3, "{input:?}");
    }
}

#[test]
fn the_old_arithmetic_form_stays_inside_its_word() {
    for input in ["a $[1] c; d", "a \"$[1 + 2]\"; d"] {
        let program = parse_in(input, ALL);
        let text = format!("{program:?}");
        assert!(text.contains("Alternative("), "{input:?}");
        assert!(!text.contains("Alt("), "{input:?}");
        assert_eq!(program.simple_commands().count(), 2, "{input:?}");
        for dialect in crate::Dialect::ALL {
            let only = DialectSet::only(dialect);
            let narrowed = crate::ast::walk::restrict(&program, only);
            assert_eq!(narrowed.lists, parse_in(input, only).lists, "{input:?}");
        }
    }
    // A blank splits the text into words for the other shells.
    let program = parse_in("a $[1 + 2]; d", ALL);
    assert!(format!("{program:?}").contains("Alt("));
}

/// An alternative that takes the place of another one when a tree is
/// restricted is narrowed too.
#[test]
fn a_nested_alternative_is_narrowed_to_the_dialects_around_it() {
    assert_read_alike(";<(coproc {f}>function \n)&>)");
}

/// A tree restricted to some dialects partitions those at every alternative.
#[test]
fn a_restricted_tree_partitions_the_dialects_kept() {
    let keep = set(&[DialectSet::BASH5, DialectSet::POSIX]);
    for (input, _) in rows() {
        let program = parse_in(input, ALL);
        let narrowed = crate::ast::walk::restrict(&program, keep);
        super::tests_properties::check_tree(input, &narrowed);
    }
}

/// The tree of a substitution read ahead is copied for each group at a split,
/// and the copy is part of the work: the 100 commands in it count.
#[test]
fn copies_of_a_tree_count_as_work() {
    let commands = 100;
    let input = format!("fi $( {} ) &>f", "a;".repeat(commands));
    let (_, work) = parse_counting(&input, &ParseOptions::default());
    assert!(
        work > 2 * input.len() + commands,
        "{work} for {}",
        input.len()
    );
}

#[test]
fn a_tree_is_restricted_to_a_set_once() {
    let program = parse_in("x $(a; b)", ALL);
    let word = program
        .simple_commands()
        .find_map(|c| c.command.words.get(1).cloned())
        .expect("the word with the substitution");
    let tree = |word: &Word| match &word.parts[0].kind {
        PartKind::CommandSubstitutionTree(tree) => std::sync::Arc::clone(tree),
        other => panic!("{other:?}"),
    };
    let mut made = Restricted::default();
    let (mut first, mut second) = (word.clone(), word);
    restrict_word(&mut first, DialectSet::BASH5, &mut made);
    assert!(made.take_copied() > 0);
    restrict_word(&mut second, DialectSet::BASH5, &mut made);
    assert_eq!(made.take_copied(), 0);
    assert!(std::sync::Arc::ptr_eq(&tree(&first), &tree(&second)));
}

/// An alternative inside the branch that survives is narrowed as well.
#[test]
fn an_alternative_nested_in_a_word_is_narrowed() {
    let literal = |end| WordPart {
        kind: PartKind::Literal,
        span: Span::new(0, end),
    };
    let alternative = |branches| WordPart {
        kind: PartKind::Alternative(branches),
        span: Span::new(0, 1),
    };
    let inner = alternative(vec![
        (DialectSet::BASH5, vec![literal(1)]),
        (DialectSet::POSIX, vec![literal(1), literal(1)]),
    ]);
    let mut word = Word {
        span: Span::new(0, 1),
        parts: vec![alternative(vec![
            (DialectSet::BASH5, vec![inner]),
            (DialectSet::POSIX, vec![literal(1)]),
        ])],
    };
    restrict_word(&mut word, DialectSet::BASH5, &mut Restricted::default());
    assert_eq!(word.parts, vec![literal(1)]);
}
