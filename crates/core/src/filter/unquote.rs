//! Issue #1982: words without quotes and escapes, as the shell passes them
//! to a program, for matching rules, the hard blacklist and risk patterns.

use std::iter::Peekable;

use super::prefix_words::{ansi_c_body, AnsiCReading};

/// Issue #1982: the forms of `texts` with the quotes and escapes removed from
/// every word ([`unquote_all_words`]), without the ones already in `texts`.
/// The shell passes the unquoted words to the program, so `rm -r"f" /` runs
/// `rm -rf /`. Only for matching patterns, in addition to the forms with
/// quotes: the other readers of a command (wrapper options, `-c` code) need
/// to see where a quoted word begins and ends. The forms only grow, so no
/// verdict becomes less strict.
pub(crate) fn unquoted_word_forms(texts: &[String]) -> Vec<String> {
    // Rated texts compared by their words: a form that only differs in
    // whitespace matches the same patterns, so it adds no work.
    let squash = |text: &str| text.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
    let mut seen: std::collections::HashSet<String> =
        texts.iter().map(|text| squash(text)).collect();
    let mut forms: Vec<String> = Vec::new();
    for text in texts.iter().filter(|text| text.contains(['\'', '"', '\\'])) {
        // The readings differ only in `$'…'`.
        let readings = if text.contains("$'") {
            &AnsiCReading::ALL[..]
        } else {
            &[AnsiCReading::BASH][..]
        };
        for &reading in readings {
            let form = unquote_words(text, reading);
            if seen.insert(form.clone()) {
                forms.push(form);
            }
        }
    }
    forms
}

/// Issue #1982: `text` with single quotes, double quotes, `$'…'`/`$"…"`
/// and backslash escapes removed from every word, as the shell does before it
/// passes the words to the program; the words are joined by single spaces
/// (empty words are dropped). Only whitespace outside quotes separates words.
/// Escapes inside `$'…'` are decoded as bash does (`$'\x72m'` is `rm`). A `$`
/// expansion inside the text stays as it is (its value is unknown, the text
/// is not treated as safer); an unterminated quote runs to the end.
#[cfg(test)]
pub(crate) fn unquote_all_words(text: &str) -> String {
    unquote_words(text, AnsiCReading::BASH)
}

/// [`unquote_all_words`] with the escapes in `$'…'` read as `reading` says.
pub(crate) fn unquote_words(text: &str, reading: AnsiCReading) -> String {
    let mut chars = text.chars().enumerate().peekable();
    let mut words: Vec<String> = Vec::new();
    let mut word = String::new();
    while let Some((_, c)) = chars.next() {
        match c {
            '\'' => {
                while let Some((_, c)) = chars.next_if(|&(_, c)| c != '\'') {
                    word.push(c);
                }
                chars.next();
            }
            '"' => {
                while let Some((_, c)) = chars.next_if(|&(_, c)| c != '"') {
                    if c == '\\' {
                        match chars.next_if(|&(_, n)| matches!(n, '$' | '`' | '"' | '\\')) {
                            Some((_, escaped)) => word.push(escaped),
                            None => word.push(c),
                        }
                    } else {
                        word.push(c);
                    }
                }
                chars.next();
            }
            '$' if chars.next_if(|&(_, n)| n == '\'').is_some() => {
                // An unclosed quote runs to the end, as for the other quotes.
                if ansi_c_body(&mut chars, &mut word, reading) == Some(true) {
                    // The rest of the word is dropped, quoted parts too.
                    drop_rest_of_word(&mut chars);
                }
            }
            // `$"…"` (locale translation) reads like `"…"`: drop only the `$`.
            '$' if chars.peek().is_some_and(|&(_, n)| n == '"') => {}
            '\\' => {
                if let Some((_, next)) = chars.next() {
                    word.push(next);
                }
            }
            c if c.is_ascii_whitespace() => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            }
            c => word.push(c),
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    words.join(" ")
}

/// Skips to the next unquoted whitespace character (quoted parts and
/// backslash escapes are skipped as in [`unquote_words`]).
fn drop_rest_of_word(chars: &mut Peekable<impl Iterator<Item = (usize, char)>>) {
    while let Some((_, c)) = chars.next_if(|&(_, c)| !c.is_ascii_whitespace()) {
        match c {
            '\'' => {
                while chars.next_if(|&(_, n)| n != '\'').is_some() {}
                chars.next();
            }
            '"' => {
                // A backslash takes the next character, a quote included.
                while let Some((_, n)) = chars.next_if(|&(_, n)| n != '"') {
                    if n == '\\' {
                        chars.next();
                    }
                }
                chars.next();
            }
            '\\' => {
                chars.next();
            }
            _ => {}
        }
    }
}

/// `resolved` plus the unquoted forms ([`unquoted_word_forms`]) of it and of
/// the `original` and sudo-`stripped` text of a segment: what Deny and
/// Confirm rules and the hard blacklist are matched against besides those two.
pub(super) fn with_unquoted(original: &str, stripped: &str, resolved: &[String]) -> Vec<String> {
    let texts = [
        vec![original.to_string(), stripped.to_string()],
        resolved.to_vec(),
    ]
    .concat();
    [resolved, &unquoted_word_forms(&texts)].concat()
}
