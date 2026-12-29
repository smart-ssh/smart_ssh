//! Glob helpers of the secret-read check: splitting words at redirects and
//! turning shell globs into regexes.

use super::patterns::SECRET_PATH_HINTS;

/// Issue #1593: splits a word at every unquoted redirect operator (`<`, `>`)
/// and returns the non-empty parts, so `backup_id_*>/tmp/x` and
/// `<~/.ssh/backup_id_*` each judge the path part on its own.
pub(super) fn split_at_redirects(word: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut quote: Option<char> = None;
    let mut start = 0;
    for (i, c) in word.char_indices() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (None, '"' | '\'') => quote = Some(c),
            (None, '<' | '>') => {
                parts.push(&word[start..i]);
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(&word[start..]);
    parts.retain(|p| !p.is_empty());
    parts
}

/// Heuristik der ersten Fassung: Platzhalter in einem Wort, das auf eine
/// Punktdatei, ein Home-Verzeichnis oder einen Secret-Hinweis zeigt.
pub(super) fn glob_has_secret_hint(word: &str) -> bool {
    let last = word.rsplit('/').next().unwrap_or(word);
    word.contains(['*', '?', '[', '{'])
        && (last.starts_with('.')
            || word.starts_with('~')
            || word.starts_with("$home")
            || word.starts_with("/root")
            || SECRET_PATH_HINTS.iter().any(|hint| word.contains(hint)))
}

/// Shell-Glob eines Pfadteils als verankerte Regex (`*`, `?`, `[…]`,
/// `{a,b}`); `None` bei nicht auswertbarer Syntax (→ Aufrufer eskaliert).
pub(super) fn glob_to_regex(glob: &str) -> Option<regex::Regex> {
    let mut pattern = String::from("^");
    let mut chars = glob.chars().peekable();
    let mut brace_depth = 0usize;
    while let Some(c) = chars.next() {
        match c {
            '*' => pattern.push_str("[^/]*"),
            '?' => pattern.push_str("[^/]"),
            '[' => {
                pattern.push('[');
                if matches!(chars.peek(), Some('!' | '^')) {
                    chars.next();
                    pattern.push('^');
                }
                let mut closed = false;
                for inner in chars.by_ref() {
                    if inner == ']' {
                        closed = true;
                        break;
                    }
                    if matches!(inner, '\\' | '[' | '&' | '~') {
                        pattern.push('\\');
                    }
                    pattern.push(inner);
                }
                if !closed {
                    return None;
                }
                pattern.push(']');
            }
            '{' => {
                brace_depth += 1;
                pattern.push_str("(?:");
            }
            ',' if brace_depth > 0 => pattern.push('|'),
            '}' if brace_depth > 0 => {
                brace_depth -= 1;
                pattern.push(')');
            }
            other => pattern.push_str(&regex::escape(&other.to_string())),
        }
    }
    if brace_depth > 0 {
        return None;
    }
    pattern.push('$');
    regex::Regex::new(&pattern).ok()
}
