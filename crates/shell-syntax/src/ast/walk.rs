//! Mutable traversal of the tree: the parser maps spans of a text it changed
//! (backticks), attaches the here-document bodies that come after the command
//! line and restricts a tree to a set of dialects (ADR 0192).

use std::collections::HashMap;
use std::sync::Arc;

use super::{
    AssignValue, Assignment, CaseClause, Command, Compound, CompoundKind, Coproc, FunctionDef,
    HereDoc, List, Pipeline, Program, Redirect, RedirectTarget, SimpleCommand,
};
use crate::dialect::DialectSet;
use crate::span::Span;
use crate::token::{HereDocBody, PartKind, RedirectFd, Word, WordPart};

/// An original tree and its restricted copy.
type Restriction = (Arc<Program>, Arc<Program>);

/// Trees restricted to fewer dialects, by the address of the original (which
/// is kept, so that the address stays taken) and the dialects kept: each is
/// copied once, however often the text around it is read.
#[derive(Debug, Default)]
pub(crate) struct Restricted {
    trees: HashMap<(*const Program, DialectSet), Restriction>,
    /// Trees and lists copied since the last [`Restricted::take_copied`].
    copied: usize,
}

impl Restricted {
    pub(crate) fn take_copied(&mut self) -> usize {
        std::mem::take(&mut self.copied)
    }
}

/// Removes the branches outside `keep`; an [`Alt`](super::Alt) with one branch
/// left becomes what that branch holds: its lists where the `Alt` is a list of
/// its own, else its command. What takes its place may be an `Alt` itself and
/// is narrowed too.
fn splice(lists: &mut Vec<List>, keep: DialectSet) {
    let old = std::mem::take(lists);
    for mut list in old {
        let alone = list.rest.is_empty()
            && list.terminator.is_none()
            && list.first.prefixes.is_empty()
            && list.first.commands.len() == 1;
        if let [Command::Alt(alt)] = list.first.commands.as_mut_slice() {
            narrow(&mut alt.branches, keep);
            if let (true, [(_, only)]) = (alone, alt.branches.as_mut_slice()) {
                let mut inner = std::mem::take(&mut only.lists);
                splice(&mut inner, keep);
                lists.append(&mut inner);
                continue;
            }
        }
        let pipelines = std::iter::once(&mut list.first)
            .chain(list.rest.iter_mut().map(|tail| &mut tail.pipeline));
        for command in pipelines.flat_map(|pipeline| &mut pipeline.commands) {
            while let Command::Alt(alt) = command {
                narrow(&mut alt.branches, keep);
                let [(_, only)] = alt.branches.as_mut_slice() else {
                    break;
                };
                let Some(single) = only.lists.pop().and_then(|mut l| l.first.commands.pop()) else {
                    break;
                };
                *command = single;
            }
        }
        lists.push(list);
    }
}

/// Keeps of each branch the dialects in `keep`, and the branches that have any.
fn narrow<T>(branches: &mut Vec<(DialectSet, T)>, keep: DialectSet) {
    branches.retain_mut(|(set, _)| {
        *set = set.intersection(keep);
        !set.is_empty()
    });
}

/// [`splice`] for the alternatives among the parts of a word.
fn narrow_alternatives(parts: &mut Vec<WordPart>, keep: DialectSet) {
    let old = std::mem::take(parts);
    for mut part in old {
        if let PartKind::Alternative(branches) = &mut part.kind {
            narrow(branches, keep);
            if let [(_, only)] = branches.as_mut_slice() {
                narrow_alternatives(only, keep);
                parts.append(only);
                continue;
            }
        }
        parts.push(part);
    }
}

struct Walker<'a> {
    span: &'a mut dyn FnMut(&mut Span),
    redirect: &'a mut dyn FnMut(&mut Redirect),
    /// Also visit the words (their substitutions hold trees of their own).
    into_words: bool,
    /// Drop the branches and dialects outside this set.
    keep: Option<(DialectSet, &'a mut Restricted)>,
    /// Only visit the compound bodies that wait for here-document bodies.
    attaching: bool,
}

/// Applies `map` to every span of the tree, the substitutions in words
/// included.
pub(crate) fn map_spans(program: &mut Program, map: &mut dyn FnMut(Span) -> Span) {
    let mut span = |span: &mut Span| *span = map(*span);
    let mut redirect = |_: &mut Redirect| {};
    Walker {
        span: &mut span,
        redirect: &mut redirect,
        into_words: true,
        keep: None,
        attaching: false,
    }
    .program(program);
}

/// A copy of `program` as the dialects in `keep` (a subset of the ones it was
/// read as) read it.
#[cfg(test)]
pub(crate) fn restrict(program: &Program, keep: DialectSet) -> Program {
    let mut copy = program.clone();
    let mut made = Restricted::default();
    let mut span = |_: &mut Span| {};
    let mut redirect = |_: &mut Redirect| {};
    Walker {
        span: &mut span,
        redirect: &mut redirect,
        into_words: true,
        keep: Some((keep, &mut made)),
        attaching: false,
    }
    .program(&mut copy);
    copy
}

/// Restricts the trees inside `word` to the dialects in `keep`.
pub(crate) fn restrict_word(word: &mut Word, keep: DialectSet, made: &mut Restricted) {
    let mut span = |_: &mut Span| {};
    let mut redirect = |_: &mut Redirect| {};
    Walker {
        span: &mut span,
        redirect: &mut redirect,
        into_words: true,
        keep: Some((keep, made)),
        attaching: false,
    }
    .word(word);
}

/// Gives each here-document of this level (not those inside substitutions,
/// which were read with their own list) the body read for its `<<`.
pub(crate) fn attach_here_documents(program: &mut Program, bodies: &[(HereDocBody, Span)]) {
    let mut span = |_: &mut Span| {};
    let mut redirect = |redirect: &mut Redirect| {
        if let RedirectTarget::HereDoc(doc) = &mut redirect.target {
            if let Some((body, _)) = bodies.get(doc.slot) {
                fill(doc, body);
            }
        }
    };
    Walker {
        span: &mut span,
        redirect: &mut redirect,
        into_words: false,
        keep: None,
        attaching: true,
    }
    .program(program);
}

fn fill(doc: &mut HereDoc, body: &HereDocBody) {
    doc.delimiter.clone_from(&body.delimiter);
    doc.quoted = body.quoted;
    doc.body_span = body.content;
    doc.body = (!body.quoted).then(|| body.parts.clone());
}

impl Walker<'_> {
    fn program(&mut self, program: &mut Program) {
        (self.span)(&mut program.span);
        if let Some(keep) = self.keep.as_ref().map(|(keep, _)| *keep) {
            program.dialects = program.dialects.intersection(keep);
            splice(&mut program.lists, keep);
        }
        for list in &mut program.lists {
            self.list(list);
        }
    }

    /// A tree that may be shared. Restricting copies it only where dialects
    /// have to go, and each copy once.
    fn shared(&mut self, program: &mut Arc<Program>) {
        if self.attaching && !program.here_documents {
            return;
        }
        let Some((keep, made)) = &mut self.keep else {
            self.program(Arc::make_mut(program));
            return;
        };
        let keep = *keep;
        if program.dialects.is_subset_of(keep) {
            return;
        }
        let key = (Arc::as_ptr(program), keep);
        if let Some((_, restricted)) = made.trees.get(&key) {
            *program = Arc::clone(restricted);
            return;
        }
        made.copied += 1 + program.lists.len();
        let original = Arc::clone(program);
        let mut copy = Program::clone(program);
        self.program(&mut copy);
        *program = Arc::new(copy);
        if let Some((_, made)) = &mut self.keep {
            made.trees.insert(key, (original, Arc::clone(program)));
        }
    }

    fn list(&mut self, list: &mut List) {
        (self.span)(&mut list.span);
        self.pipeline(&mut list.first);
        for tail in &mut list.rest {
            (self.span)(&mut tail.op_span);
            self.pipeline(&mut tail.pipeline);
        }
        if let Some(terminator) = &mut list.terminator {
            (self.span)(&mut terminator.span);
        }
    }

    fn pipeline(&mut self, pipeline: &mut Pipeline) {
        (self.span)(&mut pipeline.span);
        for prefix in &mut pipeline.prefixes {
            (self.span)(&mut prefix.span);
        }
        for command in &mut pipeline.commands {
            self.command(command);
        }
        for pipe in &mut pipeline.pipes {
            (self.span)(&mut pipe.span);
        }
    }

    fn command(&mut self, command: &mut Command) {
        match command {
            Command::Simple(simple) => self.simple(simple),
            Command::Compound(compound) => self.compound(compound),
            Command::FunctionDef(def) => self.function(def),
            Command::Coproc(coproc) => self.coproc(coproc),
            Command::Opaque(opaque) => (self.span)(&mut opaque.span),
            // The branches have their here-document bodies already: each was
            // read with its own.
            Command::Alt(alt) if self.into_words => {
                (self.span)(&mut alt.span);
                for (_, branch) in &mut alt.branches {
                    self.program(branch);
                }
            }
            Command::Alt(_) => {}
        }
    }

    fn simple(&mut self, simple: &mut SimpleCommand) {
        (self.span)(&mut simple.span);
        for assignment in &mut simple.assignments {
            self.assignment(assignment);
        }
        for word in &mut simple.words {
            self.word(word);
        }
        self.redirects(&mut simple.redirects);
    }

    fn assignment(&mut self, assignment: &mut Assignment) {
        (self.span)(&mut assignment.span);
        (self.span)(&mut assignment.name);
        if let Some(index) = &mut assignment.index {
            self.parts(index);
        }
        match &mut assignment.value {
            AssignValue::Word(word) => self.word(word),
            AssignValue::Array { span, elements } => {
                (self.span)(span);
                for element in elements {
                    self.word(element);
                }
            }
        }
    }

    fn redirects(&mut self, redirects: &mut [Redirect]) {
        for redirect in redirects {
            (self.span)(&mut redirect.span);
            if let Some(RedirectFd::Number(span) | RedirectFd::Name(span)) = &mut redirect.fd {
                (self.span)(span);
            }
            match &mut redirect.target {
                RedirectTarget::Word(word) => self.word(word),
                RedirectTarget::HereDoc(doc) => {
                    (self.span)(&mut doc.body_span);
                    if let Some(parts) = &mut doc.body {
                        self.parts(parts);
                    }
                }
            }
            (self.redirect)(redirect);
        }
    }

    fn compound(&mut self, compound: &mut Compound) {
        (self.span)(&mut compound.span);
        match &mut compound.kind {
            CompoundKind::BraceGroup(body) | CompoundKind::Subshell(body) => self.shared(body),
            CompoundKind::If {
                branches,
                else_body,
            } => {
                for branch in branches {
                    (self.span)(&mut branch.span);
                    self.shared(&mut branch.condition);
                    self.shared(&mut branch.body);
                }
                if let Some(body) = else_body {
                    self.shared(body);
                }
            }
            CompoundKind::While { condition, body } | CompoundKind::Until { condition, body } => {
                self.shared(condition);
                self.shared(body);
            }
            CompoundKind::For { name, items, body }
            | CompoundKind::Select { name, items, body } => {
                (self.span)(name);
                for word in items.iter_mut().flatten() {
                    self.word(word);
                }
                self.shared(body);
            }
            CompoundKind::ArithFor { header, body } => {
                self.word(header);
                self.shared(body);
            }
            CompoundKind::Case { subject, clauses } => {
                self.word(subject);
                for clause in clauses {
                    self.clause(clause);
                }
            }
            CompoundKind::Test(words) => {
                for word in words {
                    self.word(word);
                }
            }
            CompoundKind::Arithmetic(word) => self.word(word),
        }
        self.redirects(&mut compound.redirects);
    }

    fn clause(&mut self, clause: &mut CaseClause) {
        (self.span)(&mut clause.span);
        for pattern in &mut clause.patterns {
            self.word(pattern);
        }
        self.shared(&mut clause.body);
        if let Some(terminator) = &mut clause.terminator {
            (self.span)(&mut terminator.span);
        }
    }

    fn function(&mut self, def: &mut FunctionDef) {
        (self.span)(&mut def.span);
        self.word(&mut def.name);
        self.compound(&mut def.body);
        self.redirects(&mut def.redirects);
    }

    fn coproc(&mut self, coproc: &mut Coproc) {
        (self.span)(&mut coproc.span);
        if let Some(name) = &mut coproc.name {
            self.word(name);
        }
        self.command(&mut coproc.command);
    }

    fn word(&mut self, word: &mut Word) {
        if !self.into_words {
            return;
        }
        (self.span)(&mut word.span);
        self.parts(&mut word.parts);
    }

    fn parts(&mut self, parts: &mut Vec<WordPart>) {
        if !self.into_words {
            return;
        }
        if let Some((keep, _)) = &self.keep {
            narrow_alternatives(parts, *keep);
        }
        for part in parts {
            (self.span)(&mut part.span);
            match &mut part.kind {
                PartKind::DoubleQuoted(inner)
                | PartKind::LocaleQuoted(inner)
                | PartKind::Arithmetic(inner) => self.parts(inner),
                PartKind::Alternative(branches) => {
                    for (_, read) in branches {
                        self.parts(read);
                    }
                }
                PartKind::Parameter(parameter) => {
                    (self.span)(&mut parameter.name);
                    if let Some(subscript) = &mut parameter.subscript {
                        self.parts(subscript);
                    }
                    if let Some(op) = &mut parameter.op {
                        (self.span)(&mut op.span);
                    }
                    self.parts(&mut parameter.arg);
                }
                PartKind::CommandSubstitutionTree(program)
                | PartKind::BackticksTree(program)
                | PartKind::ProcessSubstitutionTree { program, .. }
                | PartKind::FunctionSubstitutionTree { program, .. } => {
                    self.shared(program);
                }
                _ => {}
            }
        }
    }
}
