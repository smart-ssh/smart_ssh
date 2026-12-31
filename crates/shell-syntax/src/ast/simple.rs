//! Visiting every simple command of a tree.

use super::{
    AssignValue, Command, Compound, CompoundKind, List, Pipeline, Program, Redirect,
    RedirectTarget, SimpleCommand,
};
use crate::dialect::DialectSet;
use crate::token::{PartKind, Word, WordPart};

/// The kind of a node that encloses a simple command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NodeKind {
    BraceGroup,
    Subshell,
    If,
    While,
    Until,
    For,
    ArithFor,
    Select,
    Case,
    Test,
    Arithmetic,
    FunctionDef,
    Coproc,
    /// `$(…)`
    CommandSubstitution,
    /// `` `…` ``
    Backticks,
    /// `<(…)` or `>(…)`
    ProcessSubstitution,
    /// `${ …; }` or `${| …; }`
    FunctionSubstitution,
    /// The body of a here-document.
    HereDocBody,
}

impl NodeKind {
    /// Whether the node runs its commands to make part of a word.
    pub(crate) fn is_substitution(self) -> bool {
        matches!(
            self,
            NodeKind::CommandSubstitution
                | NodeKind::Backticks
                | NodeKind::ProcessSubstitution
                | NodeKind::FunctionSubstitution
        )
    }
}

/// A simple command with the kinds of the nodes around it, outermost first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimpleCommandRef<'a> {
    pub command: &'a SimpleCommand,
    pub path: Vec<NodeKind>,
    /// The dialects that run it.
    pub dialects: DialectSet,
}

/// The iterator of [`Program::simple_commands`].
#[derive(Debug)]
pub struct SimpleCommands<'a> {
    inner: std::vec::IntoIter<SimpleCommandRef<'a>>,
}

impl<'a> SimpleCommands<'a> {
    pub(super) fn new(program: &'a Program) -> Self {
        let mut collector = Collector {
            found: Vec::new(),
            path: Vec::new(),
            dialects: program.dialects,
        };
        collector.program(program);
        Self {
            inner: collector.found.into_iter(),
        }
    }
}

impl<'a> Iterator for SimpleCommands<'a> {
    type Item = SimpleCommandRef<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        self.inner.next()
    }
}

struct Collector<'a> {
    found: Vec<SimpleCommandRef<'a>>,
    path: Vec<NodeKind>,
    dialects: DialectSet,
}

impl<'a> Collector<'a> {
    fn within(&mut self, kind: NodeKind, visit: impl FnOnce(&mut Self)) {
        self.path.push(kind);
        visit(self);
        self.path.pop();
    }

    fn program(&mut self, program: &'a Program) {
        for list in &program.lists {
            self.list(list);
        }
    }

    fn list(&mut self, list: &'a List) {
        self.pipeline(&list.first);
        for tail in &list.rest {
            self.pipeline(&tail.pipeline);
        }
    }

    fn pipeline(&mut self, pipeline: &'a Pipeline) {
        for command in &pipeline.commands {
            self.command(command);
        }
    }

    fn command(&mut self, command: &'a Command) {
        match command {
            Command::Simple(simple) => self.simple(simple),
            Command::Compound(compound) => self.compound(compound),
            Command::FunctionDef(def) => self.within(NodeKind::FunctionDef, |this| {
                this.word(&def.name);
                this.compound(&def.body);
                this.redirects(&def.redirects);
            }),
            Command::Coproc(coproc) => self.within(NodeKind::Coproc, |this| {
                if let Some(name) = &coproc.name {
                    this.word(name);
                }
                this.command(&coproc.command);
            }),
            Command::Opaque(_) => {}
            Command::Alt(alt) => {
                let outer = self.dialects;
                for (dialects, branch) in &alt.branches {
                    self.dialects = outer.intersection(*dialects);
                    self.program(branch);
                }
                self.dialects = outer;
            }
        }
    }

    fn simple(&mut self, simple: &'a SimpleCommand) {
        self.found.push(SimpleCommandRef {
            command: simple,
            path: self.path.clone(),
            dialects: self.dialects,
        });
        for assignment in &simple.assignments {
            if let Some(index) = &assignment.index {
                self.parts(index);
            }
            match &assignment.value {
                AssignValue::Word(word) => self.word(word),
                AssignValue::Array { elements, .. } => elements.iter().for_each(|w| self.word(w)),
            }
        }
        simple.words.iter().for_each(|word| self.word(word));
        self.redirects(&simple.redirects);
    }

    fn redirects(&mut self, redirects: &'a [Redirect]) {
        for redirect in redirects {
            match &redirect.target {
                RedirectTarget::Word(word) => self.word(word),
                RedirectTarget::HereDoc(doc) => {
                    if let Some(parts) = &doc.body {
                        self.within(NodeKind::HereDocBody, |this| this.parts(parts));
                    }
                }
            }
        }
    }

    fn compound(&mut self, compound: &'a Compound) {
        let kind = match &compound.kind {
            CompoundKind::BraceGroup(_) => NodeKind::BraceGroup,
            CompoundKind::Subshell(_) => NodeKind::Subshell,
            CompoundKind::If { .. } => NodeKind::If,
            CompoundKind::While { .. } => NodeKind::While,
            CompoundKind::Until { .. } => NodeKind::Until,
            CompoundKind::For { .. } => NodeKind::For,
            CompoundKind::ArithFor { .. } => NodeKind::ArithFor,
            CompoundKind::Select { .. } => NodeKind::Select,
            CompoundKind::Case { .. } => NodeKind::Case,
            CompoundKind::Test(_) => NodeKind::Test,
            CompoundKind::Arithmetic(_) => NodeKind::Arithmetic,
        };
        self.within(kind, |this| {
            match &compound.kind {
                CompoundKind::BraceGroup(body) | CompoundKind::Subshell(body) => this.program(body),
                CompoundKind::If {
                    branches,
                    else_body,
                } => {
                    for branch in branches {
                        this.program(&branch.condition);
                        this.program(&branch.body);
                    }
                    if let Some(body) = else_body {
                        this.program(body);
                    }
                }
                CompoundKind::While { condition, body }
                | CompoundKind::Until { condition, body } => {
                    this.program(condition);
                    this.program(body);
                }
                CompoundKind::For { items, body, .. }
                | CompoundKind::Select { items, body, .. } => {
                    items.iter().flatten().for_each(|word| this.word(word));
                    this.program(body);
                }
                CompoundKind::ArithFor { header, body } => {
                    this.word(header);
                    this.program(body);
                }
                CompoundKind::Case { subject, clauses } => {
                    this.word(subject);
                    for clause in clauses {
                        clause.patterns.iter().for_each(|word| this.word(word));
                        this.program(&clause.body);
                    }
                }
                CompoundKind::Test(words) => words.iter().for_each(|word| this.word(word)),
                CompoundKind::Arithmetic(word) => this.word(word),
            }
            this.redirects(&compound.redirects);
        });
    }

    fn word(&mut self, word: &'a Word) {
        self.parts(&word.parts);
    }

    fn parts(&mut self, parts: &'a [WordPart]) {
        for part in parts {
            match &part.kind {
                PartKind::DoubleQuoted(inner)
                | PartKind::LocaleQuoted(inner)
                | PartKind::Arithmetic(inner) => self.parts(inner),
                PartKind::Alternative(branches) => {
                    let outer = self.dialects;
                    for (dialects, read) in branches {
                        self.dialects = outer.intersection(*dialects);
                        self.parts(read);
                    }
                    self.dialects = outer;
                }
                PartKind::Parameter(parameter) => {
                    if let Some(subscript) = &parameter.subscript {
                        self.parts(subscript);
                    }
                    self.parts(&parameter.arg);
                }
                PartKind::CommandSubstitutionTree(program) => {
                    self.within(NodeKind::CommandSubstitution, |this| this.program(program));
                }
                PartKind::BackticksTree(program) => {
                    self.within(NodeKind::Backticks, |this| this.program(program));
                }
                PartKind::ProcessSubstitutionTree { program, .. } => {
                    self.within(NodeKind::ProcessSubstitution, |this| this.program(program));
                }
                PartKind::FunctionSubstitutionTree { program, .. } => {
                    self.within(NodeKind::FunctionSubstitution, |this| this.program(program));
                }
                _ => {}
            }
        }
    }
}
