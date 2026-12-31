//! Unit tests per node kind: node kinds and spans.

use super::*;
use crate::ast::*;
use crate::token::{PartKind, RedirectFd};

/// The bash reading, which these tests describe; `tests_dialects` covers the
/// places where the dialects differ.
pub(super) fn tree(input: &str) -> Program {
    let options = ParseOptions {
        dialects: crate::DialectSet::BASH53,
        ..ParseOptions::default()
    };
    parse(input, &options)
}

fn text(input: &str, span: Span) -> &str {
    span.slice(input).unwrap_or("<bad span>")
}

/// One line per command node in document order: `kind:text`, the text being
/// the slice of the input the node's span covers.
pub(super) fn nodes(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    program_nodes(input, &tree(input), &mut out);
    out
}

fn program_nodes(input: &str, program: &Program, out: &mut Vec<String>) {
    for list in &program.lists {
        pipeline_nodes(input, &list.first, out);
        for tail in &list.rest {
            pipeline_nodes(input, &tail.pipeline, out);
        }
    }
}

fn pipeline_nodes(input: &str, pipeline: &Pipeline, out: &mut Vec<String>) {
    for command in &pipeline.commands {
        command_nodes(input, command, out);
    }
}

fn command_nodes(input: &str, command: &Command, out: &mut Vec<String>) {
    let label = |kind: &str, span: Span| format!("{kind}:{}", text(input, span));
    match command {
        Command::Simple(simple) => out.push(label("simple", simple.span)),
        Command::Opaque(opaque) => out.push(format!(
            "opaque({:?}):{}",
            opaque.reason,
            text(input, opaque.span)
        )),
        Command::FunctionDef(def) => {
            out.push(label("function", def.span));
            compound_nodes(input, &def.body, out);
        }
        Command::Coproc(coproc) => {
            out.push(label("coproc", coproc.span));
            command_nodes(input, &coproc.command, out);
        }
        Command::Compound(compound) => compound_nodes(input, compound, out),
        Command::Alt(alt) => {
            out.push(label("alt", alt.span));
            for (_, branch) in &alt.branches {
                program_nodes(input, branch, out);
            }
        }
    }
}

fn compound_nodes(input: &str, compound: &Compound, out: &mut Vec<String>) {
    let (kind, bodies): (&str, Vec<&Program>) = match &compound.kind {
        CompoundKind::BraceGroup(body) => ("group", vec![body]),
        CompoundKind::Subshell(body) => ("subshell", vec![body]),
        CompoundKind::If {
            branches,
            else_body,
        } => (
            "if",
            branches
                .iter()
                .flat_map(|b| [&*b.condition, &*b.body])
                .chain(else_body.as_deref())
                .collect(),
        ),
        CompoundKind::While { condition, body } => ("while", vec![condition, body]),
        CompoundKind::Until { condition, body } => ("until", vec![condition, body]),
        CompoundKind::For { body, .. } => ("for", vec![body]),
        CompoundKind::ArithFor { body, .. } => ("arith-for", vec![body]),
        CompoundKind::Select { body, .. } => ("select", vec![body]),
        CompoundKind::Case { clauses, .. } => ("case", clauses.iter().map(|c| &*c.body).collect()),
        CompoundKind::Test(_) => ("test", vec![]),
        CompoundKind::Arithmetic(_) => ("arith", vec![]),
    };
    out.push(format!("{kind}:{}", text(input, compound.span)));
    for body in bodies {
        program_nodes(input, body, out);
    }
}

/// The slice of `input` a span covers.
pub(super) fn at(input: &str, span: Span) -> &str {
    text(input, span)
}

/// The text of every simple command in document order.
pub(super) fn simple_texts(input: &str) -> Vec<String> {
    tree(input)
        .simple_commands()
        .map(|c| at(input, c.command.span).to_string())
        .collect()
}

/// The single command of an input that is one command.
fn only(program: &Program) -> &Command {
    assert_eq!(program.lists.len(), 1, "lists: {}", program.lists.len());
    let list = &program.lists[0];
    assert!(list.rest.is_empty());
    assert_eq!(list.first.commands.len(), 1);
    &list.first.commands[0]
}

pub(super) fn simple(program: &Program) -> &SimpleCommand {
    match only(program) {
        Command::Simple(simple) => simple,
        other => panic!("not a simple command: {other:#?}"),
    }
}

fn compound(program: &Program) -> &Compound {
    match only(program) {
        Command::Compound(compound) => compound,
        other => panic!("not a compound command: {other:#?}"),
    }
}

#[test]
fn program_and_lists_with_terminators() {
    let input = "a; b &\nc && d || e";
    let program = tree(input);
    assert_eq!(program.span, Span::new(0, input.len()));
    assert_eq!(program.lists.len(), 3);
    let kinds: Vec<_> = program
        .lists
        .iter()
        .map(|l| l.terminator.map(|t| t.kind))
        .collect();
    assert_eq!(
        kinds,
        [Some(TerminatorKind::Semi), Some(TerminatorKind::Amp), None]
    );
    // The span of the second simple command slices exactly that command.
    let Command::Simple(second) = &program.lists[1].first.commands[0] else {
        panic!("not simple");
    };
    assert_eq!(at(input, second.span), "b");
    assert_eq!(at(input, program.lists[1].span), "b");
    assert_eq!(at(input, program.lists[1].terminator.unwrap().span), "&");
    let third = &program.lists[2];
    assert_eq!(at(input, third.span), "c && d || e");
    let ops: Vec<_> = third
        .rest
        .iter()
        .map(|t| (t.op, at(input, t.op_span)))
        .collect();
    assert_eq!(ops, [(AndOrOp::And, "&&"), (AndOrOp::Or, "||")]);
}

#[test]
fn newline_is_a_terminator_and_empty_lines_are_skipped() {
    let input = "a\n\n# note\nb\n";
    let program = tree(input);
    assert_eq!(program.lists.len(), 2);
    assert_eq!(
        program.lists[0].terminator.map(|t| t.kind),
        Some(TerminatorKind::Newline)
    );
    assert_eq!(simple_texts(input), ["a", "b"]);
}

#[test]
fn pipelines_with_negation_and_time() {
    let input = "time -p ! a | b |& c";
    let program = tree(input);
    let pipeline = &program.lists[0].first;
    assert_eq!(at(input, pipeline.span), input);
    let prefixes: Vec<_> = pipeline
        .prefixes
        .iter()
        .map(|p| (p.kind, at(input, p.span)))
        .collect();
    assert_eq!(
        prefixes,
        [
            (PrefixKind::Time { posix: true }, "time -p"),
            (PrefixKind::Bang, "!")
        ]
    );
    assert!(pipeline.negated());
    assert_eq!(pipeline.commands.len(), 3);
    let pipes: Vec<_> = pipeline
        .pipes
        .iter()
        .map(|p| (p.with_stderr, at(input, p.span)))
        .collect();
    assert_eq!(pipes, [(false, "|"), (true, "|&")]);
    // Two `!` cancel; a lone `time` is a pipeline without a command.
    assert!(!tree("! ! a").lists[0].first.negated());
    let lone = tree("time");
    assert!(lone.lists[0].first.commands.is_empty());
    assert_eq!(lone.lists[0].first.prefixes.len(), 1);
}

#[test]
fn reserved_words_only_in_command_position() {
    // `if` as an argument, after an assignment and after a redirection is a
    // word; `!` and `time` are prefixes only at the start of a pipeline.
    assert_eq!(simple_texts("echo if then fi {"), ["echo if then fi {"]);
    assert_eq!(simple_texts("a=1 if x"), ["a=1 if x"]);
    assert_eq!(simple_texts(">f if x"), [">f if x"]);
    assert_eq!(simple_texts("a=1 time x"), ["a=1 time x"]);
    assert_eq!(simple_texts("echo ! x"), ["echo ! x"]);
    assert_eq!(nodes("if a; then b; fi")[0], "if:if a; then b; fi");
}

#[test]
fn simple_command_parts_in_order() {
    let input = "A=1 B+=2 C[3]=x >out cmd arg 2>&1 <in";
    let program = tree(input);
    let cmd = simple(&program);
    assert_eq!(at(input, cmd.span), input);
    let assigns: Vec<_> = cmd
        .assignments
        .iter()
        .map(|a| (at(input, a.name), a.append, at(input, a.span)))
        .collect();
    assert_eq!(
        assigns,
        [
            ("A", false, "A=1"),
            ("B", true, "B+=2"),
            ("C", false, "C[3]=x")
        ]
    );
    let index = cmd.assignments[2].index.as_ref().unwrap();
    assert_eq!(
        at(input, Span::new(index[0].span.start, index[0].span.end)),
        "3"
    );
    let words: Vec<_> = cmd.words.iter().map(|w| at(input, w.span)).collect();
    assert_eq!(words, ["cmd", "arg"]);
    let redirects: Vec<_> = cmd.redirects.iter().map(|r| at(input, r.span)).collect();
    assert_eq!(redirects, [">out", "2>&1", "<in"]);
    // Redirections are in source order: one before the words, two after.
    assert!(cmd.redirects[0].span.end <= cmd.words[0].span.start);
    assert!(cmd.redirects[1].span.start >= cmd.words[1].span.end);
}

#[test]
fn leading_middle_and_trailing_redirects_are_not_the_command_word() {
    for (input, word, redirects) in [
        ("<in cat", "cat", vec!["<in"]),
        ("cat <in x", "cat", vec!["<in"]),
        ("cat x <in", "cat", vec!["<in"]),
        (
            "2>err >out cat >>log",
            "cat",
            vec!["2>err", ">out", ">>log"],
        ),
        ("{fd}<in cat", "cat", vec!["{fd}<in"]),
    ] {
        let program = tree(input);
        let cmd = simple(&program);
        assert_eq!(at(input, cmd.words[0].span), word, "{input}");
        let found: Vec<_> = cmd.redirects.iter().map(|r| at(input, r.span)).collect();
        assert_eq!(found, redirects, "{input}");
    }
    // A command made of redirections only has no word.
    let program = tree(">out");
    assert!(simple(&program).words.is_empty());
}

#[test]
fn redirect_descriptors_and_operators() {
    let input = "c 2> a {v}>> b <&0 >| d <> e";
    let program = tree(input);
    let cmd = simple(&program);
    let found: Vec<_> = cmd
        .redirects
        .iter()
        .map(|r| {
            let fd = r.fd.map(|fd| match fd {
                RedirectFd::Number(s) | RedirectFd::Name(s) => at(input, s),
            });
            (r.op, fd)
        })
        .collect();
    use crate::token::RedirectOp::*;
    assert_eq!(
        found,
        [
            (Out, Some("2")),
            (Append, Some("v")),
            (DupIn, None),
            (Clobber, None),
            (ReadWrite, None),
        ]
    );
}

#[test]
fn assignment_values_and_arrays() {
    let input = "a= b=$(x) c=(1 [2]=$(y)\n3) d+=(4) cmd";
    let program = tree(input);
    let cmd = simple(&program);
    assert_eq!(cmd.assignments.len(), 4);
    let AssignValue::Word(empty) = &cmd.assignments[0].value else {
        panic!("not a word");
    };
    assert!(empty.parts.is_empty());
    assert_eq!(empty.span, Span::new(2, 2));
    let AssignValue::Word(subst) = &cmd.assignments[1].value else {
        panic!("not a word");
    };
    assert!(matches!(
        subst.parts[0].kind,
        PartKind::CommandSubstitutionTree(_)
    ));
    assert_eq!(at(input, subst.span), "$(x)");
    let AssignValue::Array { span, elements } = &cmd.assignments[2].value else {
        panic!("not an array");
    };
    assert_eq!(at(input, *span), "(1 [2]=$(y)\n3)");
    let texts: Vec<_> = elements.iter().map(|w| at(input, w.span)).collect();
    assert_eq!(texts, ["1", "[2]=$(y)", "3"]);
    assert!(cmd.assignments[3].append);
    // A word that merely contains `=` after other text is no assignment.
    assert_eq!(simple(&tree("echo a=b")).assignments.len(), 0);
    assert_eq!(simple(&tree("\"a\"=b")).assignments.len(), 0);
    assert_eq!(simple(&tree("1a=b")).assignments.len(), 0);
}

#[test]
fn here_documents_get_their_bodies() {
    let input = "cat <<EOF >out\nhi $(date)\nEOF\ncat <<-'Q'\n\t$x\n\tQ\nnext";
    let program = tree(input);
    assert_eq!(program.lists.len(), 3);
    let Command::Simple(first) = &program.lists[0].first.commands[0] else {
        panic!("not simple");
    };
    let RedirectTarget::HereDoc(doc) = &first.redirects[0].target else {
        panic!("not a here-document");
    };
    assert_eq!(doc.delimiter, "EOF");
    assert!(!doc.quoted && !doc.strip_tabs);
    assert_eq!(at(input, doc.body_span), "hi $(date)\n");
    let parts = doc.body.as_ref().unwrap();
    assert!(parts
        .iter()
        .any(|p| matches!(p.kind, PartKind::CommandSubstitutionTree(_))));
    assert_eq!(at(input, first.redirects[1].span), ">out");
    let Command::Simple(second) = &program.lists[1].first.commands[0] else {
        panic!("not simple");
    };
    let RedirectTarget::HereDoc(quoted) = &second.redirects[0].target else {
        panic!("not a here-document");
    };
    assert_eq!(quoted.delimiter, "Q");
    assert!(quoted.quoted && quoted.strip_tabs);
    assert!(quoted.body.is_none());
    assert_eq!(at(input, quoted.body_span), "\t$x\n");
    assert_eq!(
        simple_texts(input),
        ["cat <<EOF >out", "date", "cat <<-'Q'", "next"]
    );
}

#[test]
fn two_here_documents_on_one_line_and_in_a_compound() {
    let input = "cat <<A | cat <<B\none\nA\ntwo\nB\nif cat <<C; then :; fi\nthree\nC\n";
    let program = tree(input);
    let mut bodies = Vec::new();
    for list in &program.lists {
        for command in &list.first.commands {
            let redirects = match command {
                Command::Simple(s) => &s.redirects,
                _ => continue,
            };
            for r in redirects {
                if let RedirectTarget::HereDoc(doc) = &r.target {
                    bodies.push((doc.delimiter.clone(), at(input, doc.body_span).to_string()));
                }
            }
        }
    }
    assert_eq!(
        bodies,
        [("A".into(), "one\n".into()), ("B".into(), "two\n".into())]
    );
    let all = nodes(input);
    assert!(all.iter().any(|n| n == "simple:cat <<C"), "{all:?}");
}

#[test]
fn here_string_target_is_a_word() {
    let input = "cat <<< $(x) y";
    let program = tree(input);
    let cmd = simple(&program);
    assert!(matches!(cmd.redirects[0].target, RedirectTarget::Word(_)));
    assert_eq!(simple_texts(input), ["cat <<< $(x) y", "x"]);
}

#[test]
fn brace_group_and_subshell_with_trailing_redirects() {
    let input = "{ a; b; } >out 2>&1";
    let program = tree(input);
    let group = compound(&program);
    assert_eq!(at(input, group.span), input);
    let CompoundKind::BraceGroup(body) = &group.kind else {
        panic!("not a group");
    };
    assert_eq!(at(input, body.span), "a; b;");
    assert_eq!(body.lists.len(), 2);
    assert_eq!(group.redirects.len(), 2);
    let input = "(a) | (b)";
    let program = tree(input);
    let pipeline = &program.lists[0].first;
    let kinds: Vec<_> = pipeline
        .commands
        .iter()
        .map(|c| {
            matches!(
                c,
                Command::Compound(Compound {
                    kind: CompoundKind::Subshell(_),
                    ..
                })
            )
        })
        .collect();
    assert_eq!(kinds, [true, true]);
    assert_eq!(at(input, pipeline.commands[1].span()), "(b)");
}

#[test]
fn if_with_elif_and_else() {
    let input = "if a; then b; elif c; then d; else e; fi";
    let program = tree(input);
    let CompoundKind::If {
        branches,
        else_body,
    } = &compound(&program).kind
    else {
        panic!("not an if");
    };
    assert_eq!(branches.len(), 2);
    assert_eq!(at(input, branches[0].span), "if a; then b;");
    assert_eq!(at(input, branches[1].span), "elif c; then d;");
    assert_eq!(at(input, branches[0].condition.span), "a;");
    assert_eq!(at(input, else_body.as_ref().unwrap().span), "e;");
}

#[test]
fn while_until_for_select_loops() {
    let w = "while a; do b; done";
    let program = tree(w);
    let CompoundKind::While { condition, body } = &compound(&program).kind else {
        panic!("not a while");
    };
    assert_eq!((at(w, condition.span), at(w, body.span)), ("a;", "b;"));
    let u = "until a\ndo\nb\ndone";
    assert!(matches!(
        compound(&tree(u)).kind,
        CompoundKind::Until { .. }
    ));
    let f = "for x in a $(b) c; do d; done";
    let program = tree(f);
    let CompoundKind::For { name, items, body } = &compound(&program).kind else {
        panic!("not a for");
    };
    assert_eq!(at(f, *name), "x");
    assert_eq!(items.as_ref().unwrap().len(), 3);
    assert_eq!(at(f, body.span), "d;");
    assert_eq!(simple_texts(f), ["b", "d"]);
    // Without `in` and with a newline before `do`.
    let program = tree("for x\ndo a; done");
    let CompoundKind::For { items, .. } = &compound(&program).kind else {
        panic!("not a for");
    };
    assert!(items.is_none());
    let s = "select x in a b; do c; done";
    assert!(matches!(
        compound(&tree(s)).kind,
        CompoundKind::Select { .. }
    ));
}

#[test]
fn arithmetic_for_and_arithmetic_command() {
    let input = "for ((i=0; i<$n; i++)) do a; done";
    let program = tree(input);
    let CompoundKind::ArithFor { header, body } = &compound(&program).kind else {
        panic!("not an arithmetic for");
    };
    assert_eq!(at(input, header.span), "i=0; i<$n; i++");
    assert_eq!(at(input, body.span), "a;");
    assert_eq!(simple_texts(input), ["a"]);
    let input = "(( 1 + $y )) && z";
    let program = tree(input);
    let CompoundKind::Arithmetic(expr) = &compound_of_first(&program).kind else {
        panic!("not arithmetic");
    };
    assert_eq!(at(input, expr.span), " 1 + $y ");
    assert_eq!(simple_texts(input), ["z"]);
    // `((` must be adjacent: with a space it is a subshell inside a subshell.
    assert!(matches!(
        compound(&tree("( (a) )")).kind,
        CompoundKind::Subshell(_)
    ));
}

fn compound_of_first(program: &Program) -> &Compound {
    match &program.lists[0].first.commands[0] {
        Command::Compound(compound) => compound,
        other => panic!("not compound: {other:#?}"),
    }
}

#[test]
fn case_patterns_bodies_and_all_terminators() {
    let input = "case $(s) in a|b) x ;; (c) y ;& d) z ;;& *) esac";
    let program = tree(input);
    let CompoundKind::Case { subject, clauses } = &compound(&program).kind else {
        panic!("not a case");
    };
    assert_eq!(at(input, subject.span), "$(s)");
    assert_eq!(clauses.len(), 4);
    let patterns: Vec<Vec<&str>> = clauses
        .iter()
        .map(|c| c.patterns.iter().map(|p| at(input, p.span)).collect())
        .collect();
    assert_eq!(patterns, [vec!["a", "b"], vec!["c"], vec!["d"], vec!["*"]]);
    let terminators: Vec<_> = clauses
        .iter()
        .map(|c| c.terminator.map(|t| t.kind))
        .collect();
    assert_eq!(
        terminators,
        [
            Some(CaseTerminatorKind::Break),
            Some(CaseTerminatorKind::FallThrough),
            Some(CaseTerminatorKind::Continue),
            None
        ]
    );
    assert_eq!(at(input, clauses[0].span), "a|b) x ;;");
    assert_eq!(at(input, clauses[1].span), "(c) y ;&");
    assert!(clauses[3].body.lists.is_empty());
    assert_eq!(simple_texts(input), ["s", "x", "y", "z"]);
    // `esac` and `in` are words where no pattern or `in` is due.
    assert_eq!(
        simple_texts("case x in a) echo esac in;; esac"),
        ["echo esac in"]
    );
}

#[test]
fn test_command_holds_words() {
    let input = "[[ -f $(a) ]] || f";
    let program = tree(input);
    let CompoundKind::Test(words) = &compound_of_first(&program).kind else {
        panic!("not a test");
    };
    let texts: Vec<_> = words.iter().map(|w| at(input, w.span)).collect();
    assert_eq!(texts, ["-f", "$(a)"]);
    assert_eq!(simple_texts(input), ["a", "f"]);
    assert_eq!(nodes(input)[0], "test:[[ -f $(a) ]]");
}

#[test]
fn function_definitions() {
    let input = "f() { a; } >log";
    let program = tree(input);
    let Command::FunctionDef(def) = only(&program) else {
        panic!("not a function");
    };
    assert_eq!(at(input, def.name.span), "f");
    assert!(!def.keyword);
    assert_eq!(at(input, def.body.span), "{ a; }");
    assert_eq!(at(input, def.redirects[0].span), ">log");
    assert_eq!(at(input, def.span), input);
    let input = "function g ( ) ( b )";
    let program = tree(input);
    let Command::FunctionDef(def) = only(&program) else {
        panic!("not a function");
    };
    assert!(def.keyword);
    assert!(matches!(def.body.kind, CompoundKind::Subshell(_)));
    let program = tree("function h if a; then b; fi");
    assert!(matches!(only(&program), Command::FunctionDef(_)));
    // A simple command as body is a syntax error.
    assert!(matches!(only(&tree("f() echo")), Command::Opaque(_)));
}

#[test]
fn coprocs() {
    let input = "coproc NAME { a; }";
    let program = tree(input);
    let Command::Coproc(coproc) = only(&program) else {
        panic!("not a coproc");
    };
    assert_eq!(at(input, coproc.name.as_ref().unwrap().span), "NAME");
    assert!(matches!(*coproc.command, Command::Compound(_)));
    // Without a compound command the word after `coproc` starts the command.
    let input = "coproc cmd arg";
    let program = tree(input);
    let Command::Coproc(coproc) = only(&program) else {
        panic!("not a coproc");
    };
    assert!(coproc.name.is_none());
    assert!(matches!(*coproc.command, Command::Simple(_)));
    let input = "coproc { a; } 2>&1";
    let program = tree(input);
    let Command::Coproc(coproc) = only(&program) else {
        panic!("not a coproc");
    };
    let Command::Compound(inner) = &*coproc.command else {
        panic!("not compound");
    };
    assert_eq!(inner.redirects.len(), 1);
}

fn first_part(input: &str) -> PartKind {
    let program = tree(input);
    let cmd = simple(&program);
    cmd.words[1].parts[0].kind.clone()
}

#[test]
fn substitutions_hold_programs() {
    let input = "echo $(a; b) `c d` <(e) >(f) \"$(g)\" ${x:-$(h)} $(( $i + 1 ))";
    assert_eq!(
        simple_texts(input),
        [
            "echo $(a; b) `c d` <(e) >(f) \"$(g)\" ${x:-$(h)} $(( $i + 1 ))",
            "a",
            "b",
            "c d",
            "e",
            "f",
            "g",
            "h"
        ]
    );
    let PartKind::CommandSubstitutionTree(program) = first_part("echo $(a; b)") else {
        panic!("not a substitution");
    };
    assert_eq!(program.lists.len(), 2);
    assert_eq!(program.span, Span::new(7, 11));
    assert!(matches!(first_part("echo `a`"), PartKind::BackticksTree(_)));
    assert!(matches!(
        first_part("echo <(a)"),
        PartKind::ProcessSubstitutionTree { input: true, .. }
    ));
    assert!(matches!(
        first_part("echo >(a)"),
        PartKind::ProcessSubstitutionTree { input: false, .. }
    ));
}

#[test]
fn backticks_are_unescaped_and_spans_point_into_the_input() {
    let input = "echo `echo \\`date\\` \\$HOME \\\\x`";
    let program = tree(input);
    let found: Vec<_> = program
        .simple_commands()
        .map(|c| (c.path, at(input, c.command.span).to_string()))
        .collect();
    use NodeKind::Backticks;
    assert_eq!(
        found,
        [
            (vec![], input.to_string()),
            (vec![Backticks], "echo \\`date\\` \\$HOME \\\\x".to_string()),
            (vec![Backticks, Backticks], "date".to_string()),
        ]
    );
    // Inside double quotes `\"` is unescaped as well.
    let input = "echo \"`echo \\\"a b\\\"`\"";
    assert_eq!(simple_texts(input), [input, "echo \\\"a b\\\""]);
}

#[test]
fn compound_commands_inside_substitutions_and_after_ends() {
    assert_eq!(
        simple_texts("echo $(if a; then b; fi) `(c)` $({ d; } | e)"),
        [
            "echo $(if a; then b; fi) `(c)` $({ d; } | e)",
            "a",
            "b",
            "c",
            "d",
            "e"
        ]
    );
    // After the end of a compound command: separators, pipes, redirections and
    // closing words are fine.
    assert_eq!(
        simple_texts("if a; then (b) fi; { c; } && d | e; (f) > g; { { h; } }"),
        ["a", "b", "c", "d", "e", "f", "h"]
    );
}

#[test]
fn substitutions_in_the_redirects_of_every_compound_are_found() {
    for input in [
        "(x) > $(a)",
        "{ x; } >$(a)",
        "if x; then y; fi > $(a)",
        "while x; do y; done > $(a)",
        "for i in 1; do y; done > $(a)",
        "case x in y) z;; esac > $(a)",
        "f() { x; } > $(a)",
        "(x) <<E\nbody $(a)\nE",
    ] {
        let texts = simple_texts(input);
        assert!(texts.iter().any(|t| t == "a"), "{input}: {texts:?}");
    }
}

#[test]
fn the_path_names_every_enclosing_node() {
    use NodeKind::*;
    let paths = |input: &str| -> Vec<Vec<NodeKind>> {
        tree(input).simple_commands().map(|c| c.path).collect()
    };
    assert_eq!(paths("if a; then b; fi"), [vec![If], vec![If]]);
    assert_eq!(paths("while a; do b; done"), [vec![While], vec![While]]);
    assert_eq!(paths("until a; do b; done"), [vec![Until], vec![Until]]);
    assert_eq!(paths("case a in b) c;; esac"), [vec![Case]]);
    assert_eq!(paths("f() { a; }"), [vec![FunctionDef, BraceGroup]]);
    assert_eq!(paths("( { a; } )"), [vec![Subshell, BraceGroup]]);
    assert_eq!(paths("a <(b)"), [vec![], vec![ProcessSubstitution]]);
    assert_eq!(
        paths("a $(if b; then c; fi)"),
        [
            vec![],
            vec![CommandSubstitution, If],
            vec![CommandSubstitution, If]
        ]
    );
    assert_eq!(
        paths("a <<E\n$(b)\nE"),
        [vec![], vec![HereDocBody, CommandSubstitution]]
    );
}

#[test]
fn syntax_errors_are_opaque_and_the_rest_is_parsed() {
    use OpaqueReason::*;
    let cases: [(&str, &str, OpaqueReason, &[&str]); 7] = [
        ("a; ) ; b", ") ;", UnexpectedToken, &["a", "b"]),
        ("a; fi; b", "fi;", UnexpectedToken, &["a", "b"]),
        ("a\n}\nb", "}", UnexpectedToken, &["a", "b"]),
        ("a; ;; b", ";;", UnexpectedToken, &["a", "b"]),
        ("a; { b; } c; d", "{ b; } c;", UnexpectedToken, &["a", "d"]),
        ("a; then; b", "then;", UnexpectedToken, &["a", "b"]),
        ("a; do; b", "do;", UnexpectedToken, &["a", "b"]),
    ];
    for (input, opaque, reason, commands) in cases {
        let all = nodes(input);
        let found: Vec<_> = all.iter().filter(|n| n.starts_with("opaque")).collect();
        assert_eq!(found, [&format!("opaque({reason:?}):{opaque}")], "{input}");
        let simple: Vec<_> = simple_texts(input);
        assert_eq!(simple, commands, "{input}");
    }
}

#[test]
fn unterminated_constructs_are_opaque_with_their_span() {
    let input = "a; if b; then c";
    assert_eq!(nodes(input)[1], "opaque(UnexpectedEnd):if b; then c");
    let input = "a; echo $(b";
    assert_eq!(
        nodes(input)[1],
        "opaque(Unreadable(UnterminatedSubstitution)):echo $(b"
    );
    let input = "a; echo 'b";
    assert_eq!(
        nodes(input)[1],
        "opaque(Unreadable(UnterminatedSingleQuote)):echo 'b"
    );
    // The here-document line is read; its missing body is the error.
    let input = "cat <<EOF\nbody";
    let found = nodes(input);
    assert_eq!(found[0], "simple:cat <<EOF");
    assert!(
        found[1].starts_with("opaque(Unreadable(UnterminatedHereDoc))"),
        "{found:?}"
    );
}

#[test]
fn what_the_tokenizer_refuses_is_opaque_not_a_gap() {
    for input in ["echo a(b)", "echo $((1)"] {
        let found = nodes(input);
        assert_eq!(found.len(), 1, "{input}: {found:?}");
        assert!(
            found[0].starts_with("opaque(Unreadable("),
            "{input}: {found:?}"
        );
    }
}
