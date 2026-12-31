//! Property tests: the parser terminates, never panics, does work linear in
//! the input and builds nodes whose spans nest.

use super::*;
use crate::ast::*;
use crate::token::{PartKind, Word, WordPart};
use crate::DialectSet;
use proptest::prelude::*;

/// Characters that matter to the parser, so random inputs hit its rules.
const ALPHABET: &[&str] = &[
    "a", "b", " ", "\t", "\n", "\\", "'", "\"", "`", "$", "(", ")", "{", "}", "[", "]", "<", ">",
    "&", "|", ";", "#", "=", "!", "*", ",", "é", "<<", "$(", "${", "$((", "((", "))", ";;", ";&",
    "EOF", "case", "in", "esac", "if", "then", "elif", "else", "fi", "while", "until", "for", "do",
    "done", "select", "function", "coproc", "time", "[[", "]]", "<<EOF\n", "a=(", "f()", "&>",
    "\\\n", "x=", "1", "-p",
];

/// The work allowed per input byte: the tokenizer's bound (each byte read
/// once, backticks and here-document bodies again per nesting level) plus the
/// unescaped copy of a backtick text.
const C: usize = 16;

fn within(parent: Span, child: Span, what: &str, input: &str) {
    assert!(
        parent.start <= child.start && child.end <= parent.end && child.start <= child.end,
        "{what} {child:?} is not inside {parent:?} in {input:?}"
    );
    assert!(input.is_char_boundary(child.start) && input.is_char_boundary(child.end));
}

struct Check<'a> {
    input: &'a str,
    /// The dialects of the program or branch being looked at.
    scope: std::cell::Cell<DialectSet>,
}

impl Check<'_> {
    fn program(&self, parent: Span, program: &Program) {
        within(parent, program.span, "program", self.input);
        assert_eq!(program.dialects, self.scope.get(), "{:?}", self.input);
        for list in &program.lists {
            within(program.span, list.span, "list", self.input);
            self.pipeline(list.span, &list.first);
            for tail in &list.rest {
                within(list.span, tail.op_span, "operator", self.input);
                self.pipeline(list.span, &tail.pipeline);
            }
            if let Some(terminator) = list.terminator {
                within(program.span, terminator.span, "terminator", self.input);
            }
        }
    }

    fn pipeline(&self, parent: Span, pipeline: &Pipeline) {
        within(parent, pipeline.span, "pipeline", self.input);
        for prefix in &pipeline.prefixes {
            within(pipeline.span, prefix.span, "prefix", self.input);
        }
        for pipe in &pipeline.pipes {
            within(pipeline.span, pipe.span, "pipe", self.input);
        }
        for command in &pipeline.commands {
            self.command(pipeline.span, command);
        }
    }

    fn command(&self, parent: Span, command: &Command) {
        within(parent, command.span(), "command", self.input);
        let span = command.span();
        match command {
            Command::Simple(simple) => {
                for assignment in &simple.assignments {
                    within(span, assignment.span, "assignment", self.input);
                    within(assignment.span, assignment.name, "name", self.input);
                    match &assignment.value {
                        AssignValue::Word(word) => self.word(assignment.span, word),
                        AssignValue::Array { span, elements } => {
                            within(assignment.span, *span, "array", self.input);
                            elements.iter().for_each(|w| self.word(*span, w));
                        }
                    }
                }
                simple.words.iter().for_each(|w| self.word(span, w));
                self.redirects(span, &simple.redirects);
            }
            Command::Compound(compound) => self.compound(compound),
            Command::FunctionDef(def) => {
                self.word(span, &def.name);
                within(span, def.body.span, "function body", self.input);
                self.compound(&def.body);
                self.redirects(span, &def.redirects);
            }
            Command::Coproc(coproc) => {
                if let Some(name) = &coproc.name {
                    self.word(span, name);
                }
                within(span, coproc.command.span(), "coproc command", self.input);
                self.command(span, &coproc.command);
            }
            Command::Opaque(_) => {}
            Command::Alt(alt) => {
                let sets = alt.branches.iter().map(|(set, _)| *set);
                self.branches(sets, |this, index| {
                    this.program(span, &alt.branches[index].1);
                });
            }
        }
    }

    /// The sets of an alternative partition the set around it; each branch is
    /// looked at within its own.
    fn branches(&self, sets: impl Iterator<Item = DialectSet>, visit: impl Fn(&Self, usize)) {
        let around = self.scope.get();
        let mut seen = DialectSet::EMPTY;
        for (index, set) in sets.enumerate() {
            assert!(!set.is_empty(), "{:?}", self.input);
            assert!(seen.intersection(set).is_empty(), "{:?}", self.input);
            seen = seen.union(set);
            self.scope.set(set);
            visit(self, index);
        }
        self.scope.set(around);
        assert_eq!(seen, around, "{:?}", self.input);
    }

    fn compound(&self, compound: &Compound) {
        let span = compound.span;
        match &compound.kind {
            CompoundKind::BraceGroup(body) | CompoundKind::Subshell(body) => {
                self.program(span, body)
            }
            CompoundKind::If {
                branches,
                else_body,
            } => {
                for branch in branches {
                    within(span, branch.span, "branch", self.input);
                    self.program(branch.span, &branch.condition);
                    self.program(branch.span, &branch.body);
                }
                if let Some(body) = else_body {
                    self.program(span, body);
                }
            }
            CompoundKind::While { condition, body } | CompoundKind::Until { condition, body } => {
                self.program(span, condition);
                self.program(span, body);
            }
            CompoundKind::For { name, items, body }
            | CompoundKind::Select { name, items, body } => {
                within(span, *name, "loop variable", self.input);
                items.iter().flatten().for_each(|w| self.word(span, w));
                self.program(span, body);
            }
            CompoundKind::ArithFor { header, body } => {
                self.word(span, header);
                self.program(span, body);
            }
            CompoundKind::Case { subject, clauses } => {
                self.word(span, subject);
                for clause in clauses {
                    within(span, clause.span, "clause", self.input);
                    clause
                        .patterns
                        .iter()
                        .for_each(|w| self.word(clause.span, w));
                    self.program(clause.span, &clause.body);
                    if let Some(terminator) = clause.terminator {
                        within(clause.span, terminator.span, "case terminator", self.input);
                    }
                }
            }
            CompoundKind::Test(words) => words.iter().for_each(|w| self.word(span, w)),
            CompoundKind::Arithmetic(word) => self.word(span, word),
        }
        self.redirects(span, &compound.redirects);
    }

    fn redirects(&self, parent: Span, redirects: &[Redirect]) {
        for redirect in redirects {
            within(parent, redirect.span, "redirect", self.input);
            match &redirect.target {
                RedirectTarget::Word(word) => self.word(redirect.span, word),
                // The body lies after the line of the `<<`, outside the
                // command; its parts lie inside the body.
                RedirectTarget::HereDoc(doc) => {
                    if let Some(parts) = &doc.body {
                        self.parts(doc.body_span, parts);
                    }
                }
            }
        }
    }

    fn word(&self, parent: Span, word: &Word) {
        within(parent, word.span, "word", self.input);
        self.parts(word.span, &word.parts);
    }

    fn parts(&self, parent: Span, parts: &[WordPart]) {
        for part in parts {
            within(parent, part.span, "word part", self.input);
            match &part.kind {
                PartKind::DoubleQuoted(inner)
                | PartKind::LocaleQuoted(inner)
                | PartKind::Arithmetic(inner) => self.parts(part.span, inner),
                PartKind::Alternative(readings) => {
                    let sets = readings.iter().map(|(set, _)| *set);
                    self.branches(sets, |this, index| {
                        this.parts(part.span, &readings[index].1);
                    });
                }
                PartKind::Parameter(parameter) => {
                    within(part.span, parameter.name, "parameter name", self.input);
                    if let Some(subscript) = &parameter.subscript {
                        self.parts(part.span, subscript);
                    }
                    self.parts(part.span, &parameter.arg);
                }
                PartKind::CommandSubstitutionTree(program)
                | PartKind::BackticksTree(program)
                | PartKind::ProcessSubstitutionTree { program, .. }
                | PartKind::FunctionSubstitutionTree { program, .. } => {
                    self.program(part.span, program);
                }
                _ => {}
            }
        }
    }
}

/// Spans nest and every alternative partitions the dialects around it.
pub(super) fn check_tree(input: &str, program: &Program) {
    let scope = std::cell::Cell::new(program.dialects);
    Check { input, scope }.program(Span::new(0, input.len()), program);
}

fn check(input: &str) {
    let (program, work) = parse_counting(input, &ParseOptions::default());
    check_tree(input, &program);
    assert!(
        work <= C * input.len() + 16,
        "{input:?}: work {work} for {} bytes",
        input.len()
    );
    // The simple commands and the tree of the substitutions can be walked.
    let _ = program.simple_commands().count();
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn arbitrary_text(input in ".{0,2000}") {
        check(&input);
    }

    #[test]
    fn shell_alphabet(pieces in proptest::collection::vec(proptest::sample::select(ALPHABET), 0..400)) {
        check(&pieces.concat());
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(8))]

    /// Inputs of up to 64 KB.
    #[test]
    fn large_shell_input(pieces in proptest::collection::vec(proptest::sample::select(ALPHABET), 22_000..30_000)) {
        let input = pieces.concat();
        prop_assume!(input.len() <= 64 * 1024);
        check(&input);
    }
}

#[test]
fn work_is_linear_on_nested_and_repeated_shapes() {
    for unit in [
        "echo `a` ",
        "echo \"$(a)\" ",
        "{ a; } ",
        "if a; then b; fi\n",
        "case x in a) b;; esac\n",
        "cat <<E\n$(a)\nE\n",
        "echo `echo \\`a\\`` ",
        "a=(x y) ",
        "f() { a; }\n",
    ] {
        check(&unit.repeat(2_000));
    }
    // Deep, within the cap and beyond it.
    check(&format!("{}a{}", "echo $(".repeat(30), ")".repeat(30)));
    check(&format!("{}a{}", "{ ".repeat(500), "; }".repeat(500)));
}

/// Pieces around the divergence points, so random inputs combine them.
const DIALECT_ALPHABET: &[&str] = &[
    "a",
    " ",
    " ",
    "\n",
    ";",
    "&",
    "|",
    "(",
    ")",
    "{ ",
    "; }",
    "$(",
    "`",
    "\"",
    "'",
    ">",
    "<",
    "&>",
    "&>>",
    "|&",
    ";&",
    ";;&",
    "[[ ",
    " ]]",
    "((",
    "))",
    "function ",
    "select ",
    "coproc ",
    "$'",
    "$\"",
    "$[",
    "]",
    "{f}>",
    "<<<",
    "<(",
    "${ ",
    "@(",
    "case a in ",
    "a) ",
    " esac",
    "if ",
    "then ",
    "fi",
    "for ",
    "do ",
    "done",
    "<<E\n",
    "\nE\n",
    "! ",
    "time ",
    "$(",
    "$(",
    ")",
    ")",
    "\\'",
    "'",
    "&>",
    " x ",
];

/// The text of the simple commands `dialect` runs.
fn commands_of(input: &str, program: &Program, dialect: DialectSet) -> Vec<String> {
    program
        .simple_commands()
        .filter(|c| dialect.is_subset_of(c.dialects))
        .map(|c| input[c.command.span.start..c.command.span.end].to_owned())
        .collect()
}

/// Whether the parse of `dialect` alone left something unread. Where it did,
/// the other dialects may resume elsewhere than it does.
fn has_opaque(program: &Program) -> bool {
    format!("{program:?}").contains("Opaque(")
}

/// The default tree lists for each dialect what a parse with that dialect
/// alone lists.
fn check_restriction(input: &str) {
    // Without the refusal of lists with too many readings, which a single
    // dialect never meets.
    let (program, _) = read_all(input, &ParseOptions::default());
    check_tree(input, &program);
    for dialect in crate::Dialect::ALL {
        let set = DialectSet::only(dialect);
        let options = ParseOptions {
            dialects: set,
            ..ParseOptions::default()
        };
        let (single, _) = parse_counting(input, &options);
        if has_opaque(&single) {
            continue;
        }
        assert_eq!(
            commands_of(input, &program, set),
            commands_of(input, &single, set),
            "{dialect:?} {input:?}"
        );
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(3000))]

    #[test]
    fn a_dialect_reads_the_same_alone_and_among_all(
        pieces in proptest::collection::vec(proptest::sample::select(DIALECT_ALPHABET), 0..30)
    ) {
        check_restriction(&pieces.concat());
    }
}
