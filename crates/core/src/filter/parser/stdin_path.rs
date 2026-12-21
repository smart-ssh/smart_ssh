//! Which words name the process's own stdin, by their text only.

/// Whether `operands` (the words after the options) name the process's own
/// stdin. The first operand is the script, so a wildcard in it counts (see
/// [`is_stdin_path`]); later ones are arguments of the script and only count
/// when they name stdin literally. Conservative: `bash x.sh /dev/stdin` still
/// counts, which only costs a confirmation.
pub(super) fn rest_names_stdin(operands: &[String]) -> bool {
    operands.iter().enumerate().any(|(index, word)| {
        if index == 0 {
            is_stdin_path(word)
        } else {
            names_stdin(&normalise_path(word))
        }
    })
}

/// A path as text only, without a file system: for an absolute path,
/// repeated slashes and `.` are dropped and `..` removes the component
/// before it (at the root it stays at the root). Other words are returned
/// unchanged (`-`, relative paths).
fn normalise_path(word: &str) -> String {
    if !word.starts_with('/') {
        return word.to_string();
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in word.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    format!("/{}", parts.join("/"))
}

/// Whether a normalised word is one of the names of stdin.
fn names_stdin(word: &str) -> bool {
    matches!(word, "-" | "/dev/stdin")
        || word.starts_with("/dev/fd/")
        || (word.starts_with("/proc/") && word.contains("/fd/"))
}

/// An argument that names the process's own stdin, or that is a pattern the
/// shell could expand to such a name (`/dev/std*`, `/dev/fd/[0-9]`,
/// `/dev/{stdin,null}`). The word is compared in its normalised form (see
/// [`normalise_path`]).
pub(super) fn is_stdin_path(word: &str) -> bool {
    if names_stdin(&normalise_path(word)) {
        return true;
    }
    if !word.contains(['*', '?', '[', '{', '(']) {
        return false;
    }
    brace_alternatives(word).iter().any(|alternative| {
        let pattern = normalise_path(&extglob_as_star(alternative));
        stdin_name_candidates()
            .iter()
            .any(|name| glob_matches(&pattern, name))
    })
}

/// The names of stdin a pattern is tried against: `-`, `/dev/stdin`,
/// `/dev/fd/N` and `/proc/<pid>/fd/N` for the usual numbers.
fn stdin_name_candidates() -> &'static [String] {
    static NAMES: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    NAMES.get_or_init(|| {
        let fds: Vec<String> = (0..100).chain([255, 1023]).map(|n| n.to_string()).collect();
        let pids: Vec<String> = ["self".to_string(), "thread-self".to_string()]
            .into_iter()
            .chain(
                (0..100)
                    .chain([123, 999, 1000, 1234, 9999, 12345, 65535, 99999, 4194304])
                    .map(|n| n.to_string()),
            )
            .collect();
        let mut names = vec!["-".to_string(), "/dev/stdin".to_string()];
        names.extend(fds.iter().map(|fd| format!("/dev/fd/{fd}")));
        for pid in &pids {
            names.extend(fds.iter().map(|fd| format!("/proc/{pid}/fd/{fd}")));
        }
        names
    })
}

/// The words a brace pattern stands for (`/dev/{stdin,null}`), at most 512;
/// a numeric sequence (`{0..3}`) and everything past the cap becomes `*`,
/// which matches at least as much.
fn brace_alternatives(word: &str) -> Vec<String> {
    expand_braces(word)
        .into_iter()
        .map(|w| w.replace('\u{1}', "{").replace('\u{2}', "}"))
        .collect()
}

/// [`brace_alternatives`] with a brace group that is not a list kept as
/// `\u{1}…\u{2}` so the recursion does not read it again.
fn expand_braces(word: &str) -> Vec<String> {
    const CAP: usize = 512;
    let chars: Vec<char> = word.chars().collect();
    let Some(open) = chars.iter().position(|&c| c == '{') else {
        return vec![word.to_string()];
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
        return vec![word.to_string()];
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
        for rest in expand_braces(&format!("{option}{tail}")) {
            if out.len() >= CAP {
                out.push("*".to_string());
                return out;
            }
            out.push(format!("{head}{rest}"));
        }
    }
    out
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

/// Shell pattern matching of `text` against `pattern` (`*`, `?`, `[...]`,
/// backslash escape); wildcards do not match `/`, as in path expansion.
fn glob_matches(pattern: &str, text: &str) -> bool {
    fn go(p: &[char], t: &[char]) -> bool {
        match p.first() {
            None => t.is_empty(),
            Some('*') => (0..=t.len())
                .take_while(|&n| t[..n].iter().all(|&c| c != '/'))
                .any(|n| go(&p[1..], &t[n..])),
            Some('?') => t.first().is_some_and(|&c| c != '/') && go(&p[1..], &t[1..]),
            Some('[') => match bracket(p, t.first().copied()) {
                Some((matched, len)) => matched && go(&p[len..], &t[1..]),
                None => t.first() == Some(&'[') && go(&p[1..], &t[1..]),
            },
            Some('\\') if p.len() > 1 => t.first() == Some(&p[1]) && go(&p[2..], &t[1..]),
            Some(&c) => t.first() == Some(&c) && go(&p[1..], &t[1..]),
        }
    }
    /// Whether `c` is in the bracket expression at the start of `p`, and the
    /// expression's length; `None` if it is not closed (a literal `[`).
    fn bracket(p: &[char], c: Option<char>) -> Option<(bool, usize)> {
        let mut i = 1;
        let negated = matches!(p.get(i), Some('!' | '^'));
        if negated {
            i += 1;
        }
        let first = i;
        let mut hit = false;
        loop {
            let &item = p.get(i)?;
            if item == ']' && i > first {
                break;
            }
            let low = if item == '\\' && i + 1 < p.len() {
                i += 1;
                p[i]
            } else {
                item
            };
            if p.get(i + 1) == Some(&'-') && p.get(i + 2).is_some_and(|&e| e != ']') {
                let high = p[i + 2];
                hit |= c.is_some_and(|c| low <= c && c <= high);
                i += 3;
            } else {
                hit |= c == Some(low);
                i += 1;
            }
        }
        let matched = match c {
            None => false,
            Some('/') => hit && !negated,
            Some(_) => hit != negated,
        };
        Some((matched, i + 1))
    }
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    go(&p, &t)
}
