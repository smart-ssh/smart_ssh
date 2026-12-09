//! Issue #1982: words without quotes and escapes, as the shell passes them
//! to a program, for matching rules, the hard blacklist and risk patterns.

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
        let form = unquote_all_words(text);
        if seen.insert(form.clone()) {
            forms.push(form);
        }
    }
    forms
}

/// Issue #1982: `text` with single quotes, double quotes, `$'…'`/`$"…"`
/// and backslash escapes removed from every word, as the shell does before it
/// passes the words to the program; the words are joined by single spaces
/// (empty words are dropped). Only whitespace outside quotes separates words.
/// A `$` expansion inside the text stays as it is (its value is unknown, the
/// text is not treated as safer); an unterminated quote runs to the end.
/// Escapes inside `$'…'` are not decoded: such text is already rated as not
/// analysable ([`super::parser::opaque_encoding_reason`]).
pub(crate) fn unquote_all_words(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut words: Vec<String> = Vec::new();
    let mut word = String::new();
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '\'' => {
                i += 1;
                while i < chars.len() && chars[i] != '\'' {
                    word.push(chars[i]);
                    i += 1;
                }
            }
            '"' => {
                i += 1;
                while i < chars.len() && chars[i] != '"' {
                    if chars[i] == '\\'
                        && chars
                            .get(i + 1)
                            .is_some_and(|n| matches!(n, '$' | '`' | '"' | '\\'))
                    {
                        i += 1;
                    }
                    word.push(chars[i]);
                    i += 1;
                }
            }
            '$' if matches!(chars.get(i + 1), Some('\'' | '"')) => {}
            '\\' => {
                if let Some(next) = chars.get(i + 1) {
                    word.push(*next);
                    i += 1;
                }
            }
            c if c.is_ascii_whitespace() => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            }
            c => word.push(c),
        }
        i += 1;
    }
    if !word.is_empty() {
        words.push(word);
    }
    words.join(" ")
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
