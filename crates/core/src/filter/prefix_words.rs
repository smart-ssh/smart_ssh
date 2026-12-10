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
                ansi_c_body(chars, &mut text, AnsiCReading::BASH)?;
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

/// What a decoded NUL does in `$'…'`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum NulEnds {
    /// The NUL is dropped and the string goes on.
    Dropped,
    /// The rest of the string is dropped, the word goes on (bash, ksh93, mksh).
    String,
    /// The rest of the word is dropped, as the C string a program gets ends
    /// there (zsh, tcsh).
    Word,
}

/// What `\x`, `\u` and `\U` without digits are in `$'…'`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum EmptyHex {
    /// The escape as written, backslash included (bash).
    Kept,
    /// The plain letter (mksh).
    Letter,
    /// Nothing (ksh93, tcsh).
    Nothing,
    /// A NUL character (zsh).
    Nul,
}

/// How the escapes in `$'…'` are read. The shells differ in several points at
/// once, so a reading is one shell's whole behaviour (as tried against the
/// shells themselves); bash is the one a session most likely uses. The
/// readings of [`AnsiCReading::ALL`] are matched in addition to each other
/// (Issue #1982): a pattern that matches any reading is a match.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct AnsiCReading {
    pub nul: NulEnds,
    /// An unrecognised escape loses its backslash (`\q` is `q`).
    pub unknown_drops_backslash: bool,
    /// `\x{41}` is a hex escape with the digits in braces.
    pub braced_hex: bool,
    /// `\x` takes any number of digits (the low byte is kept).
    pub long_hex: bool,
    /// `\u{41}` and `\U{41}` are the character with that code point.
    pub braced_unicode: bool,
    pub empty_hex: EmptyHex,
}

impl AnsiCReading {
    pub(crate) const BASH: Self = Self {
        nul: NulEnds::String,
        unknown_drops_backslash: false,
        braced_hex: true,
        long_hex: false,
        braced_unicode: false,
        empty_hex: EmptyHex::Kept,
    };
    pub(crate) const ZSH: Self = Self {
        nul: NulEnds::Word,
        unknown_drops_backslash: true,
        braced_hex: false,
        long_hex: false,
        braced_unicode: false,
        empty_hex: EmptyHex::Nul,
    };
    pub(crate) const KSH93: Self = Self {
        nul: NulEnds::String,
        unknown_drops_backslash: true,
        braced_hex: true,
        long_hex: true,
        braced_unicode: true,
        empty_hex: EmptyHex::Nothing,
    };
    pub(crate) const MKSH: Self = Self {
        nul: NulEnds::String,
        unknown_drops_backslash: true,
        braced_hex: false,
        long_hex: true,
        braced_unicode: false,
        empty_hex: EmptyHex::Letter,
    };
    /// mksh ends the word at a byte escape that overflows to NUL (`\400`).
    pub(crate) const MKSH_OVERFLOW: Self = Self {
        nul: NulEnds::Word,
        ..Self::MKSH
    };
    pub(crate) const TCSH: Self = Self {
        nul: NulEnds::Word,
        unknown_drops_backslash: true,
        braced_hex: true,
        long_hex: false,
        braced_unicode: false,
        empty_hex: EmptyHex::Nothing,
    };

    /// bash with a NUL that is dropped, the string goes on.
    pub(crate) const NUL_DROPPED: Self = Self {
        nul: NulEnds::Dropped,
        ..Self::BASH
    };

    pub(crate) const ALL: [Self; 7] = [
        Self::BASH,
        Self::NUL_DROPPED,
        Self::ZSH,
        Self::KSH93,
        Self::MKSH,
        Self::MKSH_OVERFLOW,
        Self::TCSH,
    ];
}

/// Reads the body of a `$'…'` string (the opening quote is consumed) up to
/// and including the closing quote and decodes the escapes
/// ([`ansi_c_escape`]) into `text`. The end of the body is found first, a
/// backslash taking the character after it (`\'` does not close the string,
/// and `\c` cannot take the closing quote as its control character), as bash
/// reads it. An unclosed quote runs to the end of the input; what was read is
/// decoded all the same. Returns `None` if the quote is not closed, else
/// whether the rest of the word is to be dropped ([`NulEnds::Word`]).
pub(super) fn ansi_c_body(
    chars: &mut Peekable<impl Iterator<Item = (usize, char)>>,
    text: &mut String,
    reading: AnsiCReading,
) -> Option<bool> {
    let mut body = String::new();
    let mut closed = false;
    while let Some((_, c)) = chars.next() {
        match c {
            '\'' => {
                closed = true;
                break;
            }
            '\\' => {
                body.push('\\');
                body.extend(chars.next().map(|(_, c)| c));
            }
            c => body.push(c),
        }
    }
    let mut body = body.char_indices().peekable();
    while let Some((_, c)) = body.next() {
        let before = text.len();
        if c == '\\' {
            ansi_c_escape(&mut body, text, reading);
        } else {
            text.push(c);
        }
        // A decoded NUL ends the string (or the word) for the shells that
        // read it as a C string.
        if text[before..].starts_with('\0') {
            text.truncate(before);
            if reading.nul != NulEnds::Dropped {
                return closed.then_some(reading.nul == NulEnds::Word);
            }
        }
    }
    closed.then_some(false)
}

/// Decodes the escape after a backslash in `$'…'` (`\x44`, `\104`,
/// `D`, `\n`, `\cA`, …) into `text` as `reading` says. An escape that
/// is not recognised stays as it is, or loses its backslash in the readings
/// that say so; `\c` at the end stays as it is.
fn ansi_c_escape(
    chars: &mut Peekable<impl Iterator<Item = (usize, char)>>,
    text: &mut String,
    reading: AnsiCReading,
) {
    let Some((_, c)) = chars.next() else {
        text.push('\\');
        return;
    };
    let braced = match c {
        'x' => reading.braced_hex,
        'u' | 'U' => reading.braced_unicode,
        _ => false,
    } && chars.next_if(|&(_, n)| n == '{').is_some();
    let decoded = match c {
        'a' => Some('\u{7}'),
        'b' => Some('\u{8}'),
        'e' | 'E' => Some('\u{1b}'),
        'f' => Some('\u{c}'),
        'n' => Some('\n'),
        'r' => Some('\r'),
        't' => Some('\t'),
        'v' => Some('\u{b}'),
        'x' if braced => {
            // `\x{41}`: any number of digits, the closing brace optional;
            // the value is taken modulo 256 like every byte escape.
            let value = escaped_number(chars, 16, usize::MAX, None, 0xff);
            chars.next_if(|&(_, n)| n == '}');
            Some(value.unwrap_or('\0'))
        }
        'u' | 'U' if braced => {
            let value = escaped_number(chars, 16, usize::MAX, None, u32::MAX);
            chars.next_if(|&(_, n)| n == '}');
            value
        }
        'x' if reading.long_hex => escaped_number(chars, 16, usize::MAX, None, 0xff),
        'x' => escaped_number(chars, 16, 2, None, 0xff),
        'u' => escaped_number(chars, 16, 4, None, u32::MAX),
        'U' => escaped_number(chars, 16, 8, None, u32::MAX),
        '0'..='7' => escaped_number(chars, 8, 3, c.to_digit(8), 0xff),
        'c' => match chars.next() {
            Some((_, control)) => char::from_u32(u32::from(control) & 0x1f),
            None => {
                text.push_str("\\c");
                return;
            }
        },
        '\\' | '\'' | '"' | '?' => Some(c),
        _ => None,
    };
    match decoded {
        Some(decoded) => text.push(decoded),
        None if matches!(c, 'x' | 'u' | 'U') => match reading.empty_hex {
            EmptyHex::Kept => text.extend(['\\', c]),
            EmptyHex::Letter => text.push(c),
            EmptyHex::Nothing => {}
            EmptyHex::Nul => text.push('\0'),
        },
        None => {
            if !reading.unknown_drops_backslash {
                text.push('\\');
            }
            text.push(c);
        }
    }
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
