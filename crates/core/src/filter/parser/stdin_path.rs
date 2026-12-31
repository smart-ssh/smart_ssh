//! Which words name the process's own stdin, by their text only.
//!
//! A word is read as a path of components (see [`Path`]) and compared with
//! the shapes of the names of stdin (see [`SHAPES`]). Empty and `.`
//! components are dropped. Two readings count: with `..` as written, and
//! with `..` resolved by text. Either one is enough, because a `..` behind a
//! symlink (`/dev/fd/..`) leads somewhere else than the text says.
//!
//! What the shell can turn into several words cannot be read as one path.
//! [`mark_expansions`] and [`can_split`] find it; the caller then asks.
//!
//! Quotes are gone when a word is matched, so a character in a bracket
//! expression cannot be told from an operator: a bracket expression matches
//! anything.
//!
//! The work for a word is linear in its length, except for brace expansion,
//! which is capped at [`MAX_EXPANDED`] characters per word. All words of one
//! command share [`COMMAND_BUDGET`] (see [`command_budget`]). A word over a
//! limit counts as stdin.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::marker::PhantomData;

/// Whether `operands` (the words after the options) name the process's own
/// stdin. The first operand is the script (see [`is_stdin_path`]), the later
/// ones are its arguments (see [`arguments_name_stdin`]).
pub(super) fn rest_names_stdin(operands: &[String]) -> bool {
    operands
        .split_first()
        .is_some_and(|(script, arguments)| is_stdin_path(script) || arguments_name_stdin(arguments))
}

/// Whether one of the arguments of a script or module names stdin: its text
/// is a name of stdin or it is over-long. Otherwise a word with `* ? [ { (`
/// (apart from a leading `${HOME}`) is not read further, and any other word
/// is read as a path, so it also counts once a limit of this module is
/// reached. Conservative: `bash x.sh /dev/stdin` still counts, which only
/// costs a confirmation.
pub(super) fn arguments_name_stdin(arguments: &[String]) -> bool {
    arguments.iter().any(|word| matches_stdin(word, false))
}

/// A script word or option value that names the process's own stdin, or that
/// is a pattern the shell could expand to such a name (`/dev/std*`,
/// `/dev/fd/[0-9]`, `/dev/{stdin,null}`, `/proc/*/fd/0`). A word that is
/// only a home directory (`~`, `"$HOME"`) counts as well, since the value of
/// `HOME` is unknown, and so does a word over a limit of this module.
pub(super) fn is_stdin_path(word: &str) -> bool {
    matches_stdin(word, true)
}

/// The names of stdin as a text: `-`, `/dev/stdin`, `/dev/fd/…`,
/// `/proc/…/fd/…`.
fn names_stdin_text(word: &str) -> bool {
    matches!(word, "-" | "/dev/stdin")
        || word.starts_with("/dev/fd/")
        || (word.starts_with("/proc/") && word.contains("/fd/"))
}

/// Put by [`mark_expansions`] in front of an expansion that can yield several
/// words.
const SPLITS: char = '\u{e000}';
/// Put in front of an unquoted `{`.
const BRACE: char = '\u{e001}';
/// Put in front of an unquoted `*`, `?` or `[`.
const GLOB: char = '\u{e002}';
/// Put in front of an expansion in double quotes that stays one word.
const QUOTED: char = '\u{e003}';

/// `command` with a mark in front of everything that the shell can turn into
/// several words: [`SPLITS`] before an unquoted expansion (and before `$@`,
/// `${…@…}` or `${!…}` in double quotes), [`BRACE`] and [`GLOB`] before an
/// unquoted `{` and `*`, `?`, `[`; [`QUOTED`] before any other expansion in
/// double quotes. Command substitutions have to be replaced
/// by an expansion before, as their own quotes are not read here.
pub(super) fn mark_expansions(command: &str) -> String {
    let mut out = String::with_capacity(command.len());
    let (mut single, mut double, mut escaped) = (false, false, false);
    for (pos, c) in command.char_indices() {
        if escaped {
            escaped = false;
        } else if single {
            single = c != '\'';
        } else {
            match c {
                '\\' => escaped = true,
                '\'' if !double => single = true,
                '"' => double = !double,
                '$' | '`' => {
                    let rest = &command[pos..];
                    let several = !double
                        || rest.starts_with("$@")
                        || rest.strip_prefix("${").is_some_and(|braced| {
                            braced.starts_with('!')
                                || braced.split('}').next().is_some_and(|b| b.contains('@'))
                        });
                    out.push(if several { SPLITS } else { QUOTED });
                }
                '{' if !double => out.push(BRACE),
                '*' | '?' | '[' if !double => out.push(GLOB),
                _ => {}
            }
        }
        out.push(c);
    }
    out
}

/// `word` of a marked command without its marks.
pub(super) fn unmarked(word: &str) -> String {
    word.replace([SPLITS, BRACE, GLOB, QUOTED], "")
}

/// Whether the shell can turn this word of a marked command into several:
/// it has an unquoted expansion, a quoted one that yields several words (see
/// [`mark_expansions`]) or an unquoted `{`, which can open a brace list.
/// Which other characters of the list are quoted is not known any more, so
/// every such `{` counts; only the bare word `{}` stays one word. A wildcard counts only with
/// `wildcards`: in a script word the first name it stands for has to match
/// the pattern, which [`is_stdin_path`] checks.
pub(super) fn can_split(marked: &str, wildcards: bool) -> bool {
    marked.contains(SPLITS)
        || (wildcards && marked.contains(GLOB))
        || (marked.contains(BRACE) && unmarked(marked) != "{}")
}

/// Whether this word of a marked command has an expansion, quoted or not.
pub(super) fn has_expansion(marked: &str) -> bool {
    marked.contains([SPLITS, QUOTED])
}

/// Whether `component` ends in a written extension (`$name.sh`), so that it
/// cannot end in `stdin`, `-` or a descriptor number whatever its expansions
/// hold.
fn has_fixed_extension(component: &str) -> bool {
    component.rsplit_once('.').is_some_and(|(_, extension)| {
        !extension.is_empty()
            && extension
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
    })
}

/// A longer word is taken for stdin.
const MAX_WORD: usize = 2048;
/// The characters the brace expansion of one word may produce, intermediate
/// words included. A pattern that needs more is taken for stdin.
const MAX_EXPANDED: usize = 2048;

/// The work all words of one command may cost together: [`WORD_COST`] plus
/// its length for every distinct word and every word brace expansion builds.
/// A command at the length limit made of distinct plain words stays well below
/// it.
const COMMAND_BUDGET: usize = 512 * 1024;
/// What matching a word costs however short it is.
const WORD_COST: usize = 32;

/// What is left of [`COMMAND_BUDGET`], and the words already answered, so
/// that a repeated word costs nothing again.
struct Budget {
    left: usize,
    exhausted: bool,
    known: HashMap<(String, bool), bool>,
}

thread_local! {
    static BUDGET: RefCell<Option<Budget>> = const { RefCell::new(None) };
}

/// Makes all words matched on this thread share one [`Budget`] until the
/// guard is dropped. A guard taken while another is alive changes nothing.
/// Not `Send`, so it cannot be held across an `await`.
pub(crate) struct CommandBudget {
    outermost: bool,
    _this_thread: PhantomData<*const ()>,
}

/// Call once where the evaluation or rating of a command starts.
pub(crate) fn command_budget() -> CommandBudget {
    let outermost = BUDGET.with_borrow_mut(|budget| {
        let outermost = budget.is_none();
        budget.get_or_insert_with(Budget::new);
        outermost
    });
    CommandBudget {
        outermost,
        _this_thread: PhantomData,
    }
}

impl Drop for CommandBudget {
    fn drop(&mut self) {
        if self.outermost {
            let _budget = BUDGET.take();
            #[cfg(test)]
            LAST_EXHAUSTED.set(_budget.map(|budget| budget.exhausted));
        }
    }
}

#[cfg(test)]
thread_local! {
    static LAST_EXHAUSTED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Whether the last command budget on this thread ran out; `None` if there
/// was none since the last call.
#[cfg(test)]
pub(crate) fn take_last_budget_exhausted() -> Option<bool> {
    LAST_EXHAUSTED.take()
}

impl Budget {
    fn new() -> Budget {
        Budget {
            left: COMMAND_BUDGET,
            exhausted: false,
            known: HashMap::new(),
        }
    }

    /// Takes the cost of a word of `len` bytes; `false` once nothing is left.
    fn charge(&mut self, len: usize) -> bool {
        match self.left.checked_sub(WORD_COST + len) {
            Some(left) => self.left = left,
            None => {
                self.left = 0;
                self.exhausted = true;
            }
        }
        !self.exhausted
    }

    fn matches(&mut self, word: &str, patterns: bool, has_glob: bool) -> bool {
        let key = (word.to_string(), patterns);
        if let Some(&known) = self.known.get(&key) {
            return known;
        }
        if !self.charge(word.len()) {
            return true;
        }
        let alternatives = if has_glob {
            brace_alternatives(word, self)
        } else {
            vec![word.to_string()]
        };
        let names = |text: &str| {
            let path = Path::parse(text, patterns);
            let resolved = path.resolved();
            path.names_stdin()
                || resolved.names_stdin()
                || (patterns && (path.is_home() || resolved.is_home()))
        };
        // The rewrites do not know about bracket expressions, so the word and
        // each alternative are also read as written.
        let found = (has_glob && names(word))
            || alternatives
                .iter()
                .any(|alternative| names(alternative) || names(&extglob_as_star(alternative)));
        self.known.insert(key, found);
        found
    }
}

fn matches_stdin(word: &str, patterns: bool) -> bool {
    if names_stdin_text(word) || word.len() > MAX_WORD {
        return true;
    }
    let after_home = word.strip_prefix("${HOME}").unwrap_or(word);
    let has_glob = after_home.contains(['*', '?', '[', '{', '(']);
    if has_glob && !patterns {
        return false;
    }
    BUDGET.with_borrow_mut(|budget| match budget {
        Some(budget) => budget.matches(word, patterns, has_glob),
        None => Budget::new().matches(word, patterns, has_glob),
    })
}

/// The component names the shapes and prefixes are made of; a [`Component`]
/// records which of them it can stand for.
const NAMES: [&str; 8] = ["dev", "stdin", "fd", "proc", "root", "cwd", "task", "-"];

/// What one written component can stand for. It is worked out once, so
/// comparing it later costs the same whatever its length.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Component {
    /// One bit for each entry of [`NAMES`] it matches.
    names: u8,
    /// Whether it can be the number of a file descriptor.
    number: bool,
    wildcard: bool,
    /// Whether it is `..`.
    parent: bool,
}

impl Component {
    /// A name that is none of [`NAMES`] and no descriptor number.
    const OTHER: Component = Component {
        names: 0,
        number: false,
        wildcard: false,
        parent: false,
    };

    fn new(text: &str) -> Component {
        let tokens = tokens(text);
        let names = NAMES.iter().enumerate().fold(0, |bits, (index, name)| {
            bits | (u8::from(glob_matches(&tokens, name)) << index)
        });
        Component {
            names,
            number: tokens.iter().all(Token::can_be_digit),
            wildcard: text.contains(['*', '?', '[']),
            parent: text == "..",
        }
    }

    fn is(self, name: &str) -> bool {
        NAMES
            .iter()
            .position(|&n| n == name)
            .is_some_and(|index| self.names & (1 << index) != 0)
    }
}

/// Whether `component` is a pattern that can match `..`: it starts with the
/// dot, or with an extended group that has an alternative starting with one.
fn can_be_parent(component: &str) -> bool {
    let group_with_dot = component
        .strip_prefix(['?', '*', '+', '@', '!'])
        .and_then(|rest| rest.strip_prefix('('))
        .is_some_and(|alternatives| alternatives.split('|').any(|a| a.starts_with('.')));
    group_with_dot
        || (component.starts_with('.')
            && component.contains(['*', '?', '['])
            && glob_matches(&tokens(component), ".."))
}

/// One component of a path.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Part {
    /// A name, or a pattern for one.
    Name(Component),
    /// The home directory (`~`, `~user`, `$HOME`): any directory, so zero or
    /// more components.
    Home,
    /// Zero or more components of unknown name (an expansion in a pattern,
    /// `**`).
    Any,
    /// A wildcard that can stand for `..` (`.*`): an unknown directory,
    /// which may also lead up from the ones before it.
    Up,
}

impl Part {
    /// Whether this part can be `name`: `Some(true)` if it is written out,
    /// `Some(false)` if a wildcard or an unknown part can stand for it.
    fn can_be(self, name: &str) -> Option<bool> {
        match self {
            Part::Name(c) => c.is(name).then_some(!c.wildcard),
            Part::Home | Part::Any | Part::Up => Some(false),
        }
    }
}

/// A word as a path. `rooted` is whether it can start at the root; a leading
/// home directory can as well, which [`Path::names_stdin`] handles.
#[derive(Clone, Debug)]
struct Path {
    rooted: bool,
    parts: Vec<Part>,
}

impl Path {
    fn parse(word: &str, patterns: bool) -> Path {
        let parts: Vec<Part> = word
            .split('/')
            .filter(|c| !c.is_empty() && *c != ".")
            .enumerate()
            .flat_map(|(index, c)| {
                let home = c.starts_with('~') || matches!(c, "$HOME" | "${HOME}");
                let expansion = patterns && c.contains(['$', '`']);
                if index == 0 && home {
                    [Some(Part::Home), None]
                } else if expansion && has_fixed_extension(c) {
                    // Unknown directories, then a name that is none of
                    // `NAMES` and no number.
                    [Some(Part::Any), Some(Part::Name(Component::OTHER))]
                } else if patterns && can_be_parent(c) {
                    [Some(Part::Up), None]
                } else if expansion || (patterns && c.len() > 1 && c.bytes().all(|b| b == b'*')) {
                    [Some(Part::Any), None]
                } else {
                    [Some(Part::Name(Component::new(c))), None]
                }
            })
            .flatten()
            .collect();
        Path {
            rooted: word.starts_with('/') || matches!(parts.first(), Some(Part::Any | Part::Up)),
            parts,
        }
    }

    /// The path with `..` resolved by text. What cannot be resolved
    /// fails closed: a `..` before the first name of a relative path or
    /// behind a home directory can reach the root, so the path counts as
    /// rooted. `/proc/<pid>/root` leads back to the root; the target of
    /// `/proc/<pid>/cwd` is not known by text, so it is treated as the root
    /// too.
    fn resolved(&self) -> Path {
        let mut rooted = self.rooted;
        let mut out: Vec<Part> = Vec::new();
        for &part in &self.parts {
            if part == Part::Up {
                out.clear();
                out.push(Part::Any);
                rooted = true;
                continue;
            }
            if !matches!(part, Part::Name(c) if c.parent) {
                out.push(part);
                if let Some(exact) = starts_over(&out) {
                    out.clear();
                    if !exact {
                        out.push(Part::Any);
                    }
                    rooted = true;
                }
                continue;
            }
            match out.last_mut() {
                Some(last @ Part::Home) => {
                    *last = Part::Any;
                    rooted = true;
                }
                Some(Part::Any | Part::Up) => {}
                Some(Part::Name(_)) => {
                    out.pop();
                }
                None => rooted = true,
            }
        }
        Path { rooted, parts: out }
    }

    /// Whether the path is the home directory and nothing more.
    fn is_home(&self) -> bool {
        self.parts == [Part::Home]
    }

    fn names_stdin(&self) -> bool {
        let (unknown_start, parts) = match self.parts.split_first() {
            Some((Part::Home, tail)) => (true, tail),
            first => (
                matches!(first, Some((Part::Any | Part::Up, _))),
                &self.parts[..],
            ),
        };
        // Behind an unknown directory, a `root` or `cwd` component can be
        // the one of `/proc/<pid>`: what follows is read from the root.
        let mut from_root = vec![0];
        if unknown_start {
            from_root.extend(parts.iter().enumerate().filter_map(|(index, part)| {
                let leads_back = matches!(part, Part::Name(c) if c.is("root") || c.is("cwd"));
                leads_back.then_some(index + 1)
            }));
        }
        let home = self.parts.first() == Some(&Part::Home);
        SHAPES.iter().any(|(needs_root, shape)| {
            let anchored = self.rooted || !needs_root || (home && *needs_root);
            let starts = from_root.iter().map(|&i| (i, 0));
            if !unknown_start {
                return anchored && intersects(parts, shape, starts, false);
            }
            // Behind an unknown directory (home, expansion, `**`) any file
            // name would do as a descriptor, so the last component has to be
            // able to be `stdin` or a descriptor number: written out, a
            // wildcard, or an unknown name.
            let Some(end) = shape.iter().rposition(|i| !matches!(i, Item::Star)) else {
                return false;
            };
            let shape = &shape[..=end];
            // A home directory can also be any directory on the way to stdin
            // (`~/stdin` with `HOME=/dev`), so what follows it may match the
            // end of a shape.
            (anchored && intersects(parts, shape, starts, true))
                || (home
                    && *needs_root
                    && intersects(parts, shape, (1..=end).map(|j| (0, j)), true))
        })
    }
}

/// Whether `path` is `/proc/<pid>/root`, `/proc/<pid>/cwd` or the same
/// behind `task/<tid>`. `Some(true)` if the names are written out,
/// `Some(false)` if a wildcard or an unknown part can stand for them.
fn starts_over(path: &[Part]) -> Option<bool> {
    let last = match path.len() {
        3 => 2,
        5 if path[2].can_be("task").is_some() => 4,
        _ => return None,
    };
    let proc = path[0].can_be("proc")?;
    let target = match path[last].can_be("root") {
        Some(exact) => exact,
        None => path[last].can_be("cwd")?,
    };
    Some(proc && target)
}

/// One item of a shape of a name of stdin.
#[derive(Clone, Copy)]
enum Item {
    Name(&'static str),
    /// Exactly one component.
    One,
    /// Any number of components.
    Star,
}

/// The shapes of the names of stdin; `true` if the shape starts at the
/// root. `-` is a name of its own, not a path.
const SHAPES: &[(bool, &[Item])] = &[
    (true, &[Item::Name("dev"), Item::Name("stdin")]),
    (
        true,
        &[Item::Name("dev"), Item::Name("fd"), Item::One, Item::Star],
    ),
    (
        true,
        &[
            Item::Name("proc"),
            Item::Star,
            Item::Name("fd"),
            Item::One,
            Item::Star,
        ],
    ),
    (false, &[Item::Name("-")]),
];

/// Whether some name matches both `parts` and `shape`, beginning at one of
/// the positions in `starts`. With `numbers`, [`Item::One`] only takes a
/// component that can be a descriptor number. Each pair of positions is
/// visited once.
fn intersects(
    parts: &[Part],
    shape: &[Item],
    starts: impl Iterator<Item = (usize, usize)>,
    numbers: bool,
) -> bool {
    let mut seen = HashSet::new();
    let mut todo: Vec<(usize, usize)> = starts.collect();
    while let Some((i, j)) = todo.pop() {
        if !seen.insert((i, j)) {
            continue;
        }
        if i == parts.len() && shape[j..].iter().all(|item| matches!(item, Item::Star)) {
            return true;
        }
        if matches!(parts.get(i), Some(Part::Any | Part::Up)) {
            todo.push((i + 1, j));
        }
        if matches!(shape.get(j), Some(Item::Star)) {
            todo.push((i, j + 1));
        }
        match (parts.get(i), shape.get(j)) {
            (Some(Part::Name(c)), Some(Item::Name(name))) if c.is(name) => {
                todo.push((i + 1, j + 1));
            }
            (Some(Part::Name(c)), Some(Item::One)) if c.number || !numbers => {
                todo.push((i + 1, j + 1));
            }
            (Some(Part::Name(_)), Some(Item::Star)) => todo.push((i + 1, j)),
            (Some(Part::Any | Part::Up), Some(Item::Name(_) | Item::One)) => todo.push((i, j + 1)),
            _ => {}
        }
    }
    false
}

/// The words a brace pattern stands for (`/dev/{stdin,null}`). A sequence
/// (`{0..3}`, `{a..c}`) becomes `*`. A pattern that produces more than
/// [`MAX_EXPANDED`] characters, or more than `budget` pays for, becomes `**`,
/// which matches at least as much.
fn brace_alternatives(word: &str, budget: &mut Budget) -> Vec<String> {
    let mut left = MAX_EXPANDED;
    let mut todo = vec![word.to_string()];
    let mut done = Vec::new();
    while let Some(word) = todo.pop() {
        let chars: Vec<char> = word.chars().collect();
        let Some(group) = first_brace_group(&chars) else {
            done.push(word);
            continue;
        };
        let head: String = chars[..group.open].iter().collect();
        let tail: String = chars[group.close + 1..].iter().collect();
        let options: Vec<String> = if group.commas.is_empty() {
            vec!["*".to_string()]
        } else {
            let mut bounds = vec![group.open];
            bounds.extend(&group.commas);
            bounds.push(group.close);
            bounds
                .windows(2)
                .map(|w| chars[w[0] + 1..w[1]].iter().collect())
                .collect()
        };
        for option in options {
            // Charged before it is built.
            let len = head.len() + option.len() + tail.len();
            let Some(rest) = left.checked_sub(len).filter(|_| budget.charge(len)) else {
                return vec!["**".to_string()];
            };
            left = rest;
            todo.push(format!("{head}{option}{tail}"));
        }
    }
    done
}

/// A closed brace group with the positions of its own commas.
struct BraceGroup {
    open: usize,
    close: usize,
    commas: Vec<usize>,
}

/// The leftmost brace group that expands: a list, or else a sequence. Any
/// other group stays as it is written. One pass over `chars`.
fn first_brace_group(chars: &[char]) -> Option<BraceGroup> {
    let mut open: Vec<(usize, Vec<usize>)> = Vec::new();
    let mut last_dots = None;
    let mut first: Option<BraceGroup> = None;
    for (pos, &c) in chars.iter().enumerate() {
        match c {
            '{' => open.push((pos, Vec::new())),
            ',' => {
                if let Some((_, commas)) = open.last_mut() {
                    commas.push(pos);
                }
            }
            '.' if chars.get(pos + 1) == Some(&'.') => last_dots = Some(pos),
            '}' => {
                let Some((start, commas)) = open.pop() else {
                    continue;
                };
                let expands = !commas.is_empty() || last_dots.is_some_and(|dots| dots > start);
                if expands && first.as_ref().is_none_or(|group| start < group.open) {
                    first = Some(BraceGroup {
                        open: start,
                        close: pos,
                        commas,
                    });
                }
            }
            _ => {}
        }
    }
    first
}

/// `pattern` with every ksh-style extended group (`@(a|b)`, `!(x)`, `+(x)`,
/// `?(x)`, `*(x)`) replaced by `*`, which matches at least as much.
fn extglob_as_star(pattern: &str) -> String {
    let chars: Vec<char> = pattern.chars().collect();
    // For each `(`, the position of its `)`.
    let mut closes = vec![None; chars.len()];
    let mut open = Vec::new();
    for (pos, &c) in chars.iter().enumerate() {
        match c {
            '(' => open.push(pos),
            ')' => {
                if let Some(start) = open.pop() {
                    closes[start] = Some(pos);
                }
            }
            _ => {}
        }
    }
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if matches!(chars[i], '?' | '*' | '+' | '@' | '!') {
            if let Some(end) = closes.get(i + 1).copied().flatten() {
                out.push('*');
                i = end + 1;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// One element of a compiled component pattern.
enum Token {
    Char(char),
    One,
    Many,
}

impl Token {
    /// Whether the token can match digits only.
    fn can_be_digit(&self) -> bool {
        match self {
            Token::Char(c) => c.is_ascii_digit(),
            Token::One | Token::Many => true,
        }
    }

    /// Whether a token other than [`Token::Many`] matches `c`.
    fn takes(&self, c: char) -> bool {
        match self {
            Token::Char(p) => *p == c,
            Token::One | Token::Many => true,
        }
    }
}

/// The compiled form of a component pattern. Everything from a `[` to the
/// last `]` of the component is read as [`Token::Many`]: that covers every
/// bracket expression whichever of its characters were quoted. A `[` without
/// a `]` behind it makes the whole component match anything (fail closed).
fn tokens(pattern: &str) -> Vec<Token> {
    let chars: Vec<char> = pattern.chars().collect();
    let last_close = chars.iter().rposition(|&c| c == ']');
    let mut out: Vec<Token> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '*' => {
                if !matches!(out.last(), Some(Token::Many)) {
                    out.push(Token::Many);
                }
            }
            '?' => out.push(Token::One),
            '\\' if i + 1 < chars.len() => {
                i += 1;
                out.push(Token::Char(chars[i]));
            }
            '[' => {
                let Some(end) = last_close.filter(|&end| end > i) else {
                    return vec![Token::Many];
                };
                out.push(Token::Many);
                i = end;
            }
            c => out.push(Token::Char(c)),
        }
        i += 1;
    }
    out
}

/// Shell pattern matching of a short `name` against a compiled component
/// pattern. It works through the name once per token, so a long run of `*`
/// costs no more than a short one.
fn glob_matches(pattern: &[Token], name: &str) -> bool {
    let name: Vec<char> = name.chars().collect();
    // `reach[n]`: the tokens so far can consume the first `n` characters.
    let mut reach = vec![false; name.len() + 1];
    reach[0] = true;
    for token in pattern {
        let mut next = vec![false; name.len() + 1];
        for n in 0..=name.len() {
            if !reach[n] {
                continue;
            }
            if matches!(token, Token::Many) {
                next[n..].iter_mut().for_each(|r| *r = true);
            } else if name.get(n).is_some_and(|&c| token.takes(c)) {
                next[n + 1] = true;
            }
        }
        reach = next;
    }
    reach[name.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_a_word_costs_a_fixed_amount_besides_its_length() {
        let mut budget = Budget::new();
        assert!(budget.charge(0));
        assert_eq!(COMMAND_BUDGET - budget.left, 32);
    }
}
