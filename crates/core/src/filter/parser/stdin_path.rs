//! Which words name the process's own stdin, by their text only.
//!
//! A word is read as a path of components (see [`Path`]) and compared with
//! the shapes of the names of stdin (see [`SHAPES`]). Two readings count:
//! the components as written, and the components with `.` and `..`
//! resolved by text (a path behind `~` or `$HOME` is also read from the
//! root, as `HOME=/` would have it). Either one is enough, because a `..` behind a symlink
//! (`/dev/fd/..`) leads somewhere else than the text says, and only the
//! reading as written is certain to be stricter than before.

/// Whether `operands` (the words after the options) name the process's own
/// stdin. The first operand is the script, so a wildcard in it counts (see
/// [`is_stdin_path`]); later ones are arguments of the script and only count
/// when they name stdin literally. Conservative: `bash x.sh /dev/stdin` still
/// counts, which only costs a confirmation.
pub(super) fn rest_names_stdin(operands: &[String]) -> bool {
    let mut work = Work::new();
    let found = operands.iter().enumerate().any(|(index, word)| {
        if index == 0 {
            matches_stdin(word, true, &mut work)
        } else {
            matches_stdin(word, false, &mut work)
        }
    });
    found || work.exhausted
}

/// An argument that names the process's own stdin, or that is a pattern the
/// shell could expand to such a name (`/dev/std*`, `/dev/fd/[0-9]`,
/// `/dev/{stdin,null}`, `/proc/*/fd/0`).
pub(super) fn is_stdin_path(word: &str) -> bool {
    let mut work = Work::new();
    matches_stdin(word, true, &mut work) || work.exhausted
}

/// The names of stdin as a text: `-`, `/dev/stdin`, `/dev/fd/…`,
/// `/proc/…/fd/…`.
fn names_stdin_text(word: &str) -> bool {
    matches!(word, "-" | "/dev/stdin")
        || word.starts_with("/dev/fd/")
        || (word.starts_with("/proc/") && word.contains("/fd/"))
}

/// A word longer than this, or a pattern that needs more steps, is taken for
/// stdin.
const MAX_WORD: usize = 2048;
/// The number of brace expansion steps for one word.
const MAX_STEPS: usize = 4096;
/// The work one call may spend on matching components (about one unit per
/// character looked at). A call that needs more is taken for stdin.
const MAX_WORK: usize = 2_000_000;

/// The shared work budget of one call, with what was already computed: the
/// alternatives of a brace pattern repeat most of their components.
struct Work {
    left: usize,
    exhausted: bool,
    tokens: std::collections::HashMap<String, std::rc::Rc<Vec<Token>>>,
    matches: std::collections::HashMap<(String, String), bool>,
}

impl Work {
    fn new() -> Work {
        Work {
            left: MAX_WORK,
            exhausted: false,
            tokens: std::collections::HashMap::new(),
            matches: std::collections::HashMap::new(),
        }
    }

    /// Spends `units`; `false` (and `exhausted`) once the budget is gone.
    fn spend(&mut self, units: usize) -> bool {
        match self.left.checked_sub(units) {
            Some(left) if !self.exhausted => {
                self.left = left;
                true
            }
            _ => {
                self.exhausted = true;
                self.left = 0;
                false
            }
        }
    }
}

fn matches_stdin(word: &str, patterns: bool, work: &mut Work) -> bool {
    if names_stdin_text(word) || word.len() > MAX_WORD {
        return true;
    }
    let has_glob = word.contains(['*', '?', '[', '{', '(']);
    if has_glob && !patterns {
        return false;
    }
    let alternatives = if has_glob {
        brace_alternatives(word)
    } else {
        vec![word.to_string()]
    };
    alternatives.iter().any(|alternative| {
        let path = Path::parse(&extglob_as_star(alternative), patterns);
        path.names_stdin(work) || path.resolved(work).names_stdin(work)
    })
}

/// One component of a path.
#[derive(Clone, Debug, PartialEq)]
enum Part {
    /// A name, or a pattern for one.
    Name(String),
    /// The home directory (`~`, `~user`, `$HOME`): one or more components.
    Home,
    /// Zero or more components of unknown name (an expansion in a pattern,
    /// `**`).
    Any,
}

/// A word as a path. `rooted` is whether it can start at the root.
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
            .map(|(index, c)| {
                let home = c.starts_with('~') || matches!(c, "$HOME" | "${HOME}");
                if index == 0 && home {
                    Part::Home
                } else if patterns
                    && (c.contains(['$', '`']) || (c.len() > 1 && c.bytes().all(|b| b == b'*')))
                {
                    Part::Any
                } else {
                    Part::Name(c.to_string())
                }
            })
            .collect();
        Path {
            rooted: word.starts_with('/') || parts.first() == Some(&Part::Any),
            parts,
        }
    }

    /// The path with `.` and `..` resolved by text. What cannot be resolved
    /// fails closed: a `..` before the first name of a relative path or
    /// behind a home directory can reach the root, so the path counts as
    /// rooted; `/proc/<pid>/root` and `/proc/<pid>/cwd` lead back to the
    /// root or to a directory not known by text, so what follows them is
    /// matched like a path from the root.
    fn resolved(&self, work: &mut Work) -> Path {
        let mut rooted = self.rooted;
        let mut out: Vec<Part> = Vec::new();
        for part in &self.parts {
            if *part != Part::Name("..".to_string()) {
                out.push(part.clone());
                if let Some(exact) = starts_over(&out, work) {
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
                Some(Part::Any) => {}
                Some(Part::Name(_)) => {
                    out.pop();
                }
                None => rooted = true,
            }
        }
        Path { rooted, parts: out }
    }

    fn names_stdin(&self, work: &mut Work) -> bool {
        // The home directory can be the root (`HOME=/`), so what follows it
        // is also read as a path from the root (`~/dev/stdin`).
        if self.parts.first() == Some(&Part::Home) {
            let from_root = Path {
                rooted: true,
                parts: self.parts[1..].to_vec(),
            };
            if from_root.names_stdin(work) {
                return true;
            }
        }
        let mut parts: Vec<Part> = Vec::new();
        for part in &self.parts {
            if *part == Part::Home {
                parts.extend([Part::Name("*".to_string()), Part::Any]);
            } else {
                parts.push(part.clone());
            }
        }
        SHAPES.iter().any(|(needs_root, shape)| {
            (self.rooted || !needs_root) && intersects(&parts, shape, work)
        })
    }
}

/// Whether `path` is `/proc/<pid>/root`, `/proc/<pid>/cwd` or the same
/// behind `task/<tid>`: a name that leads back to the root or to a
/// directory not known by text. `Some(true)` if the names are written out,
/// `Some(false)` if a wildcard can stand for them.
fn starts_over(path: &[Part], work: &mut Work) -> Option<bool> {
    let mut is = |part: &Part, text: &str| match part {
        Part::Name(n) => Some(n == text).filter(|&exact| exact).or_else(|| {
            n.contains(['*', '?', '['])
                .then_some(false)
                .filter(|_| glob_matches(work, n, text))
        }),
        _ => Some(false),
    };
    let last = match path.len() {
        3 => 2,
        5 if is(&path[2], "task").is_some() => 4,
        _ => return None,
    };
    let steps = [
        is(&path[0], "proc"),
        is(&path[last], "root").or(is(&path[last], "cwd")),
    ];
    let exact = steps.iter().all(|step| *step == Some(true));
    steps.iter().all(Option::is_some).then_some(exact)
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

/// Whether some name matches both `parts` and `shape`.
fn intersects(parts: &[Part], shape: &[Item], work: &mut Work) -> bool {
    let mut seen = std::collections::HashSet::new();
    let mut todo = vec![(0usize, 0usize)];
    while let Some((i, j)) = todo.pop() {
        if !seen.insert((i, j)) {
            continue;
        }
        if !work.spend(1) {
            return true;
        }
        if i == parts.len() && shape[j..].iter().all(|item| matches!(item, Item::Star)) {
            return true;
        }
        if matches!(parts.get(i), Some(Part::Any)) {
            todo.push((i + 1, j));
        }
        if matches!(shape.get(j), Some(Item::Star)) {
            todo.push((i, j + 1));
        }
        match (parts.get(i), shape.get(j)) {
            (Some(Part::Name(pattern)), Some(Item::Name(name)))
                if glob_matches(work, pattern, name) =>
            {
                todo.push((i + 1, j + 1));
            }
            (Some(Part::Name(_)), Some(Item::One)) => todo.push((i + 1, j + 1)),
            (Some(Part::Name(_)), Some(Item::Star)) => todo.push((i + 1, j)),
            (Some(Part::Any), Some(Item::Name(_) | Item::One)) => todo.push((i, j + 1)),
            _ => {}
        }
    }
    false
}

/// The words a brace pattern stands for (`/dev/{stdin,null}`). A numeric
/// sequence (`{0..3}`) becomes `*`; a pattern that needs more than
/// [`MAX_STEPS`] expansion steps becomes `**`, which matches at least as
/// much.
fn brace_alternatives(word: &str) -> Vec<String> {
    let mut budget = MAX_STEPS;
    match expand_braces(word, &mut budget) {
        Some(words) => words
            .into_iter()
            .map(|w| w.replace('\u{1}', "{").replace('\u{2}', "}"))
            .collect(),
        None => vec!["**".to_string()],
    }
}

/// [`brace_alternatives`] with a brace group that is not a list kept as
/// `\u{1}…\u{2}` so the recursion does not read it again; `None` when the
/// budget of steps is used up.
fn expand_braces(word: &str, budget: &mut usize) -> Option<Vec<String>> {
    *budget = budget.checked_sub(1)?;
    let chars: Vec<char> = word.chars().collect();
    let Some(open) = chars.iter().position(|&c| c == '{') else {
        return Some(vec![word.to_string()]);
    };
    let mut depth = 0usize;
    let mut close = None;
    let mut commas: Vec<usize> = Vec::new();
    for (pos, &c) in chars.iter().enumerate().skip(open) {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(pos);
                    break;
                }
            }
            ',' if depth == 1 => commas.push(pos),
            _ => {}
        }
    }
    let Some(close) = close else {
        return Some(vec![word.to_string()]);
    };
    let head: String = chars[..open].iter().collect();
    let tail: String = chars[close + 1..].iter().collect();
    let inner: String = chars[open + 1..close].iter().collect();
    let options: Vec<String> = if commas.is_empty() {
        vec![if inner.contains("..") {
            "*".to_string()
        } else {
            format!("\u{1}{inner}\u{2}")
        }]
    } else {
        let mut bounds = vec![open];
        bounds.extend(&commas);
        bounds.push(close);
        bounds
            .windows(2)
            .map(|w| chars[w[0] + 1..w[1]].iter().collect())
            .collect()
    };
    let mut out = Vec::new();
    for option in options {
        for rest in expand_braces(&format!("{option}{tail}"), budget)? {
            out.push(format!("{head}{rest}"));
        }
    }
    Some(out)
}

/// `pattern` with every ksh-style extended group (`@(a|b)`, `!(x)`, `+(x)`,
/// `?(x)`, `*(x)`) replaced by `*`, which matches at least as much.
fn extglob_as_star(pattern: &str) -> String {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if matches!(chars[i], '?' | '*' | '+' | '@' | '!') && chars.get(i + 1) == Some(&'(') {
            let mut depth = 0usize;
            let mut end = None;
            for (pos, &c) in chars.iter().enumerate().skip(i + 1) {
                match c {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            end = Some(pos);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            if let Some(end) = end {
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
    /// A bracket expression; `any` for one with a character class or
    /// collating element (`[[:digit:]]`), which is taken to match any
    /// character.
    Set {
        negated: bool,
        any: bool,
        items: Vec<(char, char)>,
    },
}

fn tokens(pattern: &str, work: &mut Work) -> Option<Vec<Token>> {
    let chars: Vec<char> = pattern.chars().collect();
    work.spend(chars.len()).then_some(())?;
    // A `[` behind the last `]` cannot be closed: no scan for it.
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
                // A scan that fails has looked at the rest of the pattern.
                let closable = last_close.is_some_and(|close| close > i);
                let found = if closable {
                    work.spend(chars.len() - i).then_some(())?;
                    set(&chars, i)
                } else {
                    None
                };
                match found {
                    Some((token, end)) => {
                        out.push(token);
                        i = end;
                    }
                    None => out.push(Token::Char('[')),
                }
            }
            c => out.push(Token::Char(c)),
        }
        i += 1;
    }
    Some(out)
}

/// The bracket expression at `chars[start]` and the index of its closing
/// `]`; `None` if it is not closed (a literal `[`).
fn set(chars: &[char], start: usize) -> Option<(Token, usize)> {
    let mut i = start + 1;
    let negated = matches!(chars.get(i), Some('!' | '^'));
    if negated {
        i += 1;
    }
    let first = i;
    let mut any = false;
    let mut items = Vec::new();
    loop {
        let &item = chars.get(i)?;
        if item == ']' && i > first {
            return Some((
                Token::Set {
                    negated,
                    any,
                    items,
                },
                i,
            ));
        }
        if item == '[' && matches!(chars.get(i + 1), Some(':' | '.' | '=')) {
            let kind = chars[i + 1];
            let close = (i + 2..chars.len().saturating_sub(1))
                .find(|&p| chars[p] == kind && chars[p + 1] == ']')?;
            any = true;
            i = close + 2;
            continue;
        }
        let low = if item == '\\' && i + 1 < chars.len() {
            i += 1;
            chars[i]
        } else {
            item
        };
        if chars.get(i + 1) == Some(&'-') && chars.get(i + 2).is_some_and(|&e| e != ']') {
            items.push((low, chars[i + 2]));
            i += 3;
        } else {
            items.push((low, low));
            i += 1;
        }
    }
}

/// Shell pattern matching of the component `text` against `pattern` (`*`,
/// `?`, `[...]`, backslash escape). It works through the text once per
/// pattern element, so a long run of `*` costs no more than a short one; a
/// pattern longer than [`MAX_WORD`] matches, and so does every pattern once
/// the shared budget `work` is used up. Each pair is computed once.
fn glob_matches(work: &mut Work, pattern: &str, text: &str) -> bool {
    if pattern.len() > MAX_WORD {
        return true;
    }
    let key = (pattern.to_string(), text.to_string());
    if let Some(&hit) = work.matches.get(&key) {
        return hit;
    }
    let compiled = match work.tokens.get(pattern) {
        Some(tokens) => tokens.clone(),
        None => match tokens(pattern, work) {
            Some(tokens) => {
                let tokens = std::rc::Rc::new(tokens);
                work.tokens.insert(pattern.to_string(), tokens.clone());
                tokens
            }
            None => return true,
        },
    };
    let text: Vec<char> = text.chars().collect();
    if !work.spend(compiled.len() * (text.len() + 1)) {
        return true;
    }
    // `reach[n]`: the tokens so far can consume the first `n` characters.
    let mut reach = vec![false; text.len() + 1];
    reach[0] = true;
    for token in compiled.iter() {
        let mut next = vec![false; text.len() + 1];
        for n in 0..=text.len() {
            if !reach[n] {
                continue;
            }
            match token {
                Token::Many => next[n..].iter_mut().for_each(|r| *r = true),
                _ => {
                    if let Some(&c) = text.get(n) {
                        let hit = match token {
                            Token::Char(p) => *p == c,
                            Token::One => true,
                            Token::Set {
                                negated,
                                any,
                                items,
                            } => {
                                *any || items.iter().any(|&(low, high)| low <= c && c <= high)
                                    != *negated
                            }
                            Token::Many => unreachable!(),
                        };
                        next[n + 1] |= hit;
                    }
                }
            }
        }
        reach = next;
    }
    let hit = reach[text.len()];
    work.matches.insert(key, hit);
    hit
}
