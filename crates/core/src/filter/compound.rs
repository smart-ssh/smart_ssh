//! Shell syntax in front of a command that the engine reads through, so
//! Deny rules and the hard blacklist see the command behind it: redirections
//! before the command word, reserved words (`!`, `time`, `if`, `then`,
//! `while`, `do`, …), `case` patterns, `coproc`, function headers and the
//! subshell or group a segment starts with.

use super::parser::is_var_assignment;
use super::prefix_words::{group_body, prefix_words, PrefixWord};

/// Reserved words after which a command list starts.
const LIST_OPENERS: &[&str] = &["!", "if", "then", "elif", "else", "while", "until", "do"];

/// Reserved words that open a compound command (`coproc NAME while …`).
const COMPOUND_OPENERS: &[&str] = &["if", "while", "until", "for", "case", "select"];

/// How many words the redirection that the raw word `raw` starts with
/// takes: one with the target attached (`2>/dev/null`, `>&2`, `&>log`), two
/// when the target is the next word (`> file`). `None` for any other word,
/// and for here-documents, here-strings and process substitutions. The
/// `{name}>` form only with `braced`: dash and older bash read `{name}` as
/// the command word.
fn redirection_words(raw: &str, braced: bool) -> Option<usize> {
    let rest = if let Some(rest) = raw.strip_prefix('&').filter(|r| r.starts_with('>')) {
        rest
    } else if let Some((name, rest)) = raw.strip_prefix('{').and_then(|r| r.split_once('}')) {
        (braced && is_var_assignment(&format!("{name}="))).then_some(rest)?
    } else {
        raw.trim_start_matches(|c: char| c.is_ascii_digit())
    };
    if rest.starts_with("<<") || rest.starts_with("<(") || rest.starts_with(">(") {
        return None;
    }
    let operator = [">>", ">|", ">&", "<>", "<&", ">", "<"]
        .into_iter()
        .find(|op| rest.starts_with(op))?;
    let target = &rest[operator.len()..];
    let open = target.is_empty()
        || [">", "<", ">&", "<&", ">|"]
            .into_iter()
            .any(|op| target.ends_with(op));
    Some(if open { 2 } else { 1 })
}

/// `raw` (one segment) with the redirections in front of its command word,
/// also between assignments, moved to its end: the shell applies a
/// redirection wherever it stands, so `2>/dev/null docker ps` runs as
/// `docker ps 2>/dev/null` does. Only plain redirections are moved (an fd
/// number or a plain file name as the target); the text from the command
/// word on is kept as it is. `None` if there is no such redirection, no
/// command word after it, another redirection or substitution in front of
/// it, or a `#` anywhere (the end may be a comment).
pub(super) fn leading_redirections_moved(raw: &str) -> Option<String> {
    if raw.contains('#') {
        return None;
    }
    let words = prefix_words(raw);
    let text = |word: &PrefixWord| &raw[word.start..word.end];
    let (mut kept, mut moved) = (Vec::new(), Vec::new());
    let mut i = 0;
    while let Some(word) = words.get(i) {
        if let Some(n) = redirection_words(text(word), false) {
            let last = words.get(i + n - 1)?;
            let redirection = &raw[word.start..last.end];
            if !is_plain_redirection(redirection) {
                return None;
            }
            moved.push(redirection);
            i += n;
        } else if is_var_assignment(text(word)) {
            kept.push(text(word));
            i += 1;
        } else {
            break;
        }
    }
    let command = words.get(i).filter(|_| !moved.is_empty())?;
    if text(command).starts_with(['<', '>']) {
        return None;
    }
    kept.push(raw[command.start..].trim_end());
    kept.extend(moved);
    Some(kept.join(" "))
}

/// Whether the raw text of one redirection has only operator characters,
/// blanks and a plain target (`2>/dev/null`, `> out.log`, `>&2`, `<&-`):
/// no quote, expansion or substitution the move could cut apart.
fn is_plain_redirection(text: &str) -> bool {
    text.chars().all(|c| {
        c.is_ascii_alphanumeric()
            || matches!(
                c,
                '<' | '>'
                    | '&'
                    | '|'
                    | ' '
                    | '\t'
                    | '/'
                    | '.'
                    | '_'
                    | '-'
                    | '+'
                    | ':'
                    | '@'
                    | '%'
                    | ','
            )
    })
}

/// `raw` with every redirection moved behind its last word, for the forms
/// Deny rules and the hard blacklist are matched against
/// (`sudo >/dev/null docker rm …`). `None` if there is none, or in `[[ … ]]`
/// and `(( … ))`, where `<` and `>` compare.
pub(super) fn redirections_moved(raw: &str) -> Option<String> {
    let words = prefix_words(raw);
    let text = |word: &PrefixWord| &raw[word.start..word.end];
    if words
        .iter()
        .any(|word| text(word) == "[[" || text(word).starts_with("(("))
    {
        return None;
    }
    let (mut kept, mut moved) = (Vec::new(), Vec::new());
    let mut i = 0;
    while let Some(word) = words.get(i) {
        match redirection_words(text(word), true) {
            Some(n) => {
                moved.push(&raw[word.start..words.get(i + n - 1).map_or(word.end, |w| w.end)]);
                i += n;
            }
            None => {
                kept.push(text(word));
                i += 1;
            }
        }
    }
    (!moved.is_empty() && !kept.is_empty()).then(|| [kept, moved].concat().join(" "))
}

/// The command lists that the compound syntax at the start of the segment
/// runs, each to be evaluated as a command of its own: the body of a
/// subshell or group (read from `raw_text`, or else from `raw_literal`,
/// the segment without its substitutions), and the commands after reserved
/// words, a `case` pattern, `coproc` or a function header in `raw_text`.
pub(super) fn bodies(raw_text: &str, raw_literal: &str) -> Vec<String> {
    let mut bodies: Vec<String> = group_body(raw_text)
        .or_else(|| literal_group_body(raw_literal))
        .map(str::to_string)
        .into_iter()
        .collect();
    bodies.extend(commands_after_keywords(raw_text));
    bodies
}

/// The commands after the reserved words, `case` patterns, `coproc` and
/// function headers `text` starts with (`if ! time docker rm …` gives
/// `docker rm …`). `coproc NAME { … }` gives the group, and the words after
/// `coproc` as a command too. A lone `time` (with `-p`) in front of a plain
/// command gives nothing: it is stripped as a wrapper.
fn commands_after_keywords(text: &str) -> Vec<String> {
    let words = prefix_words(text);
    let raw = |i: usize| words.get(i).map_or("", |word| &text[word.start..word.end]);
    let mut commands = Vec::new();
    let mut only_time = true;
    let mut i = 0;
    while i < words.len() {
        let word = raw(i);
        let skip = match word {
            "time" => {
                let mut n = 1;
                while matches!(raw(i + n), "-p" | "--") {
                    n += 1;
                }
                n
            }
            _ if LIST_OPENERS.contains(&word) => 1,
            // `case WORD in`, then a pattern.
            "case" if raw(i + 2) == "in" => 3,
            // POSIX `for NAME do …`.
            "for" | "select" if raw(i + 2) == "do" => 3,
            "function" if raw(i + 2) == "()" => 3,
            "function" => 2,
            "coproc" => {
                let name = raw(i + 1);
                let next = raw(i + 2);
                if is_var_assignment(&format!("{name}="))
                    && (next.starts_with(['{', '(']) || COMPOUND_OPENERS.contains(&next))
                {
                    commands.extend(words.get(i + 2).map(|w| text[w.start..].to_string()));
                }
                1
            }
            _ if raw(i + 1) == "()" && is_var_assignment(&format!("{word}=")) => 2,
            _ if is_function_header(word) => 1,
            // A pattern with its `)` as a word of its own (`x )`).
            _ if raw(i + 1) == ")" && case_pattern_end(&format!("{word})")).is_some() => 2,
            _ => match case_pattern_end(word) {
                Some(end) if end == word.len() => 1,
                // The command glued to the pattern (`x)docker rm …`).
                Some(end) => {
                    let start = words[i].start + end;
                    commands.push(text[start..].to_string());
                    return commands;
                }
                None => 0,
            },
        };
        if skip == 0 {
            break;
        }
        only_time &= word == "time";
        i += skip;
    }
    let rest = words.get(i).filter(|_| i > 0);
    let syntax = |word: &PrefixWord| text[word.start..].starts_with(['(', '{']);
    if let Some(word) = rest.filter(|word| !only_time || syntax(word)) {
        commands.push(text[word.start..].to_string());
    }
    commands
}

/// Whether the raw word is a function header with its parentheses
/// (`deploy()`).
fn is_function_header(word: &str) -> bool {
    word.strip_suffix("()").is_some_and(|name| {
        !name.is_empty() && !name.contains(['(', ')', '$', '`', '\'', '"', '='])
    })
}

/// Where the `case` pattern the raw word starts with (`x)`, `*.log)`,
/// `(x)`, `x)cmd`) ends: the byte after its `)`. The pattern has no other
/// parenthesis than a leading `(` and no `$` or backtick, so a substitution
/// (`$(x)`) is none.
fn case_pattern_end(word: &str) -> Option<usize> {
    let close = word.find(')')?;
    let pattern = &word[..close];
    let pattern = pattern.strip_prefix('(').unwrap_or(pattern);
    (!pattern.contains(['(', '$', '`'])).then_some(close + 1)
}

/// The command list of the subshell (`( ... )`) or group (`{ ...`, the
/// closing `}` is a segment of its own) that `literal` starts with: up to
/// the last closing bracket, or to the end without one. `None` for any
/// other segment or an empty list.
fn literal_group_body(literal: &str) -> Option<&str> {
    let literal = literal.trim();
    let body = if let Some(rest) = literal.strip_prefix('(') {
        &rest[..rest.rfind(')').unwrap_or(rest.len())]
    } else {
        let rest = literal
            .strip_prefix('{')
            .filter(|rest| rest.starts_with(char::is_whitespace))?;
        &rest[..rest.rfind('}').unwrap_or(rest.len())]
    };
    Some(body).filter(|body| !body.trim().is_empty())
}
