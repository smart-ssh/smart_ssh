//! The words of a command prefix (`sudo`/`doas` and their options, wrappers,
//! assignments) as the shell reads them (Issue #1208), for
//! `parser::resolve_effective_command`.

use std::iter::Peekable;

/// One word of a command as the shell passes it on: `text` without quotes
/// and backslashes, `start`/`end` its byte range in the command, and
/// whether the shell expands something in it (`$X`, `$(…)`, a backtick, a
/// glob or brace) — then `text` is not what the program sees.
#[derive(Clone)]
pub(super) struct PrefixWord {
    pub(super) text: String,
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) expands: bool,
}

impl PrefixWord {
    fn new(cmd: &str, text: String, start: usize, end: usize) -> Self {
        let expands = has_expansion(&cmd[start..end]);
        Self {
            text,
            start,
            end,
            expands,
        }
    }
}

/// Whether the shell expands something in the word `raw`: a `$` (not
/// starting `$'…'`) or backtick outside single quotes, a glob or brace
/// character (`*`, `?`, `[`, `{`) outside quotes, not escaped, or a removed
/// substitution.
pub(super) fn has_expansion(raw: &str) -> bool {
    let mut chars = raw.chars().peekable();
    let (mut single, mut double) = (false, false);
    while let Some(c) = chars.next() {
        match c {
            '\'' if !double => single = !single,
            _ if single => {}
            '"' => double = !double,
            '\\' => {
                chars.next();
            }
            '`' => return true,
            '$' if !double && chars.next_if_eq(&'\'').is_some() => {
                while let Some(c) = chars.next() {
                    match c {
                        '\\' => {
                            chars.next();
                        }
                        '\'' => break,
                        _ => {}
                    }
                }
            }
            '$' if chars.peek().is_some_and(|c| !is_blank(*c)) => return true,
            '*' | '?' | '[' | '{' if !double => return true,
            // A removed substitution (`parser::resolve_segment_command`).
            '\u{E000}' => return true,
            _ => {}
        }
    }
    false
}

/// Whether `c` separates words for the shell. Only ASCII blanks do; a
/// no-break space or another Unicode space is part of the word.
pub(super) fn is_blank(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n')
}

/// Like `parser::normalize_whitespace`, but only ASCII blanks separate
/// words ([`is_blank`]).
pub(super) fn normalize_blanks(s: &str) -> String {
    s.split(is_blank)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// How often [`prefix_words`] starts reading again after a word whose quote
/// or substitution is not closed. Each start may read to the end of the
/// text, so the bound keeps the reading linear.
const MAX_RESTARTS: usize = 4;

/// Splits `cmd` into words at unquoted blanks as the shell does: quotes,
/// backslash escapes, `$'...'`, `$(...)`, `${...}` and backticks belong to
/// the word they are in, and a `#` at the start of a word ends the command.
/// A word whose quote or substitution is not closed is read with its quotes
/// as plain characters and its substitutions kept together, or else up to
/// the next blank; the words after it are read as before. After
/// [`MAX_RESTARTS`] such words the rest is split at blanks, each word losing
/// its quotes where it is complete in itself (`'sudo'`). Every character is
/// read a bounded number of times, so a long text takes linear time.
pub(super) fn prefix_words(cmd: &str) -> Vec<PrefixWord> {
    let mut words = Vec::new();
    let mut from = 0;
    for _ in 0..MAX_RESTARTS {
        let (read, failed_at) = read_words(cmd, from, true);
        words.extend(read);
        let Some(start) = failed_at else {
            return words;
        };
        let word = unclosed_word(cmd, start);
        from = word.end;
        words.push(word);
    }
    for word in cmd[from..].split(is_blank).filter(|word| !word.is_empty()) {
        let start = word.as_ptr() as usize - cmd.as_ptr() as usize;
        let text = match read_words(word, 0, true) {
            (mut own, None) if own.len() == 1 => own.remove(0).text,
            _ => word.to_string(),
        };
        words.push(PrefixWord::new(cmd, text, start, start + word.len()));
    }
    words
}

/// The word at `start` whose quote or substitution is not closed: quotes
/// read as plain characters with substitutions kept together, or else up to
/// the next blank.
fn unclosed_word(cmd: &str, start: usize) -> PrefixWord {
    let mut chars = cmd[start..]
        .char_indices()
        .map(|(i, c)| (i + start, c))
        .peekable();
    if let Some(text) = read_word(&mut chars, false) {
        let end = chars.peek().map_or(cmd.len(), |&(i, _)| i);
        return PrefixWord::new(cmd, text, start, end);
    }
    let end = cmd[start..].find(is_blank).map_or(cmd.len(), |i| start + i);
    PrefixWord::new(cmd, cmd[start..end].to_string(), start, end)
}

/// The words of `cmd` from byte `from` on; with `quotes` unset, quotes,
/// backslashes and comments are plain characters. If a quote or
/// substitution is not closed, the words before the word it is in and that
/// word's start.
fn read_words(cmd: &str, from: usize, quotes: bool) -> (Vec<PrefixWord>, Option<usize>) {
    let mut words = Vec::new();
    let mut chars = cmd[from..]
        .char_indices()
        .map(|(i, c)| (i + from, c))
        .peekable();
    while let Some(&(start, first)) = chars.peek() {
        if chars.next_if(|&(_, c)| is_blank(c)).is_some() {
            continue;
        }
        if quotes && first == '#' {
            break;
        }
        let Some(text) = read_word(&mut chars, quotes) else {
            return (words, Some(start));
        };
        let end = chars.peek().map_or(cmd.len(), |&(i, _)| i);
        words.push(PrefixWord::new(cmd, text, start, end));
    }
    (words, None)
}

/// Reads one word from `chars` (see [`read_words`]). `None` if a quote or
/// substitution in it is not closed.
fn read_word(
    chars: &mut Peekable<impl Iterator<Item = (usize, char)>>,
    quotes: bool,
) -> Option<String> {
    let mut text = String::new();
    while let Some((_, c)) = chars.next_if(|&(_, c)| !is_blank(c)) {
        match c {
            '\'' if quotes => loop {
                match chars.next()?.1 {
                    '\'' => break,
                    c => text.push(c),
                }
            },
            '"' if quotes => loop {
                match chars.next()?.1 {
                    '"' => break,
                    '\\' => text.push(chars.next()?.1),
                    c @ ('$' | '`') => {
                        text.push(c);
                        skip_expansion(c, chars, &mut text)?;
                    }
                    c => text.push(c),
                }
            },
            '\\' if quotes => text.push(chars.next()?.1),
            '$' if quotes && chars.next_if(|&(_, c)| c == '\'').is_some() => {
                ansi_c_body(chars, &mut text, true)?;
            }
            '$' | '`' => {
                text.push(c);
                skip_expansion(c, chars, &mut text)?;
            }
            c => text.push(c),
        }
    }
    Some(text)
}

/// Reads the body of a `$'…'` string (the opening quote is consumed) up to
/// and including the closing quote, decoding the escapes ([`ansi_c_escape`]).
/// A decoded NUL ends the string in bash, so with `nul_ends` the rest of the
/// body is dropped; without it only the NUL itself is dropped (the other
/// reading, matched in addition). `None` if the quote is not closed.
pub(super) fn ansi_c_body(
    chars: &mut Peekable<impl Iterator<Item = (usize, char)>>,
    text: &mut String,
    nul_ends: bool,
) -> Option<()> {
    let mut ended = false;
    loop {
        match chars.next()?.1 {
            '\'' => return Some(()),
            '\\' if ended => {
                chars.next()?;
            }
            _ if ended => {}
            '\\' => {
                let before = text.len();
                ansi_c_escape(chars, text)?;
                if text[before..].starts_with('\0') {
                    text.truncate(before);
                    ended = nul_ends;
                }
            }
            '\0' => ended = nul_ends,
            c => text.push(c),
        }
    }
}

/// Decodes the escape after a backslash in `$'…'` as bash does (`\x44`,
/// `\104`, `\u0044`, `\n`, `\cA`, …) into `text`. `None` at the end of the
/// input.
pub(super) fn ansi_c_escape(
    chars: &mut Peekable<impl Iterator<Item = (usize, char)>>,
    text: &mut String,
) -> Option<()> {
    let c = chars.next()?.1;
    let decoded = match c {
        'a' => Some('\u{7}'),
        'b' => Some('\u{8}'),
        'e' | 'E' => Some('\u{1b}'),
        'f' => Some('\u{c}'),
        'n' => Some('\n'),
        'r' => Some('\r'),
        't' => Some('\t'),
        'v' => Some('\u{b}'),
        'x' if chars.next_if(|&(_, n)| n == '{').is_some() => {
            // `\x{41}`: any number of digits, the closing brace optional;
            // the value is taken modulo 256 like every byte escape.
            let value = escaped_number(chars, 16, usize::MAX, None, 0xff);
            chars.next_if(|&(_, n)| n == '}');
            Some(value.unwrap_or('\0'))
        }
        'x' => escaped_number(chars, 16, 2, None, 0xff),
        'u' => escaped_number(chars, 16, 4, None, u32::MAX),
        'U' => escaped_number(chars, 16, 8, None, u32::MAX),
        '0'..='7' => escaped_number(chars, 8, 3, c.to_digit(8), 0xff),
        'c' => {
            let control = chars.next()?.1;
            char::from_u32(u32::from(control) & 0x1f)
        }
        '\\' | '\'' | '"' | '?' => Some(c),
        _ => None,
    };
    match decoded {
        Some(decoded) => text.push(decoded),
        None => {
            text.push('\\');
            text.push(c);
        }
    }
    Some(())
}

/// The character of a numeric escape in `$'…'`: up to `max` digits in
/// `radix`, `first` already read, the value masked with `mask` (bash keeps
/// the low byte of `\400` and `\x141`). `None` without digits.
fn escaped_number(
    chars: &mut Peekable<impl Iterator<Item = (usize, char)>>,
    radix: u32,
    max: usize,
    first: Option<u32>,
    mask: u32,
) -> Option<char> {
    let mut value = first.unwrap_or(0);
    let mut digits = usize::from(first.is_some());
    while digits < max {
        let Some((_, c)) = chars.next_if(|(_, c)| c.is_digit(radix)) else {
            break;
        };
        value = value
            .wrapping_mul(radix)
            .wrapping_add(c.to_digit(radix).unwrap_or(0))
            & mask;
        digits += 1;
    }
    (digits > 0).then(|| char::from_u32(value)).flatten()
}

/// The command list of the subshell (`( … )`) or group (`{ …`) that `text`
/// starts with, read as the shell reads it: up to the last closing bracket
/// outside quotes and substitutions, or to the end without one, so the `)`
/// of `( x=$(a) docker rm -f prod` does not end it. `None` for any other
/// text, an empty list, or a quote or substitution that is not closed.
pub(super) fn group_body(text: &str) -> Option<&str> {
    let text = text.trim();
    let (rest, close) = match text.strip_prefix('(') {
        Some(rest) => (rest, ')'),
        None => (
            text.strip_prefix('{')
                .filter(|rest| rest.starts_with(char::is_whitespace))?,
            '}',
        ),
    };
    let mut end = rest.len();
    let mut chars = rest.char_indices().peekable();
    let mut skipped = String::new();
    while let Some((i, c)) = chars.next() {
        match c {
            '\\' => {
                chars.next()?;
            }
            '\'' => while chars.next()?.1 != '\'' {},
            '"' => loop {
                match chars.next()?.1 {
                    '"' => break,
                    '\\' => {
                        chars.next()?;
                    }
                    c @ ('$' | '`') => skip_expansion(c, &mut chars, &mut skipped)?,
                    _ => {}
                }
            },
            '$' | '`' => skip_expansion(c, &mut chars, &mut skipped)?,
            c if c == close => end = i,
            _ => {}
        }
    }
    Some(&rest[..end]).filter(|body| !body.trim().is_empty())
}

/// After a `$` or backtick in [`read_words`]: copies a following `$(...)`,
/// `${...}` or `` `...` `` into `text` up to its closing character, with
/// quotes inside it. `None` if it is not closed.
fn skip_expansion(
    opener: char,
    chars: &mut Peekable<impl Iterator<Item = (usize, char)>>,
    text: &mut String,
) -> Option<()> {
    let (open, close) = if opener == '`' {
        (None, '`')
    } else {
        match chars.next_if(|(_, c)| matches!(c, '(' | '{')) {
            Some((_, '(')) => (Some('('), ')'),
            Some(_) => (Some('{'), '}'),
            None => return Some(()),
        }
    };
    text.extend(open);
    let mut depth = 1usize;
    let mut quote: Option<char> = None;
    loop {
        let c = chars.next()?.1;
        text.push(c);
        match (quote, c) {
            (Some('\''), '\'') | (Some('"'), '"') => quote = None,
            (Some('\''), _) => {}
            (_, '\\') => text.push(chars.next()?.1),
            (Some(_), _) => {}
            (None, '\'' | '"') if open.is_some() => quote = Some(c),
            (None, c) if c == close => {
                depth -= 1;
                if depth == 0 {
                    return Some(());
                }
            }
            (None, c) if Some(c) == open => depth += 1,
            _ => {}
        }
    }
}
