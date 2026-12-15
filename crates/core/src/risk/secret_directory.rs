//! Archive/transfer commands that pack a whole directory with credentials
//! (issue #1725): the directory names and how arguments are resolved
//! against `cd` targets and `tar -C`.

use super::classifier::{normalize_path, ShellWord, ARCHIVE_COMMANDS};
use super::patterns::SECRET_DIRECTORY_NAMES;

/// Ein ganzes Verzeichnis mit Zugangsdaten (`~/.ssh`, `.gnupg`, `.aws`,
/// `.kube`, `.docker`, `.azure`, `.terraform.d`, `.config/gcloud`,
/// `/etc/ssl/private`). Trailing `/` and `/.` components name the same
/// directory (`~/.ssh/.`).
fn is_secret_directory(word: &str) -> bool {
    let trimmed = strip_trailing_current_dir(word);
    SECRET_DIRECTORY_NAMES
        .iter()
        .any(|dir| trimmed == *dir || trimmed.ends_with(&format!("/{dir}")))
}

/// Drops trailing `/` and `/.` components (`~/.ssh/./` names `~/.ssh`).
fn strip_trailing_current_dir(word: &str) -> &str {
    let mut trimmed = word.trim_end_matches('/');
    while let Some(parent) = trimmed.strip_suffix("/.") {
        trimmed = parent.trim_end_matches('/');
    }
    trimmed
}

fn has_glob_chars(word: &str) -> bool {
    word.contains(['*', '?', '['])
}

/// Does a shell glob segment match one path segment? A leading `*` or `?`
/// never matches a leading dot (shell rule); anything else may, which only
/// errs towards asking.
fn glob_segment_matches(pattern: &str, segment: &str) -> bool {
    if segment.starts_with('.') && pattern.starts_with(['*', '?']) {
        return false;
    }
    let chars: Vec<char> = pattern.chars().collect();
    let mut regex = String::from("^");
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        index += 1;
        match ch {
            '*' => regex.push_str(".*"),
            '?' => regex.push('.'),
            '[' => {
                // A bracket expression: `!`/`^` negate, `a-z` is a range. A
                // `]` right after the opening is a member, not the end.
                let start = index + usize::from(matches!(chars.get(index), Some('!' | '^')));
                let close = chars
                    .iter()
                    .enumerate()
                    .skip(start + 1)
                    .find(|(_, c)| **c == ']')
                    .map(|(position, _)| position);
                let Some(close) = close else {
                    regex.push_str("\\[");
                    continue;
                };
                regex.push('[');
                if start > index {
                    regex.push('^');
                }
                for member in &chars[start..close] {
                    match member {
                        '-' => regex.push('-'),
                        other => regex.push_str(&regex::escape(&other.to_string())),
                    }
                }
                regex.push(']');
                index = close + 1;
            }
            other => regex.push_str(&regex::escape(&other.to_string())),
        }
    }
    regex.push('$');
    // An unparsable bracket expression errs towards asking.
    regex::Regex::new(&regex).map_or(true, |re| re.is_match(segment))
}

/// Can a glob word expand to a secret directory? The last path components of
/// the word (joined to its base) are matched against each secret directory
/// name, component by component.
fn glob_names_secret_directory(path: &str) -> bool {
    let segments: Vec<&str> = strip_trailing_current_dir(path).split('/').collect();
    SECRET_DIRECTORY_NAMES.iter().any(|name| {
        let names: Vec<&str> = name.split('/').collect();
        segments.len() >= names.len()
            && segments[segments.len() - names.len()..]
                .iter()
                .zip(&names)
                .all(|(pattern, name)| glob_segment_matches(pattern, name))
    })
}

/// Most candidate base directories followed before the check gives up and asks.
const MAX_BASES: usize = 64;

/// Directory values a tar-style word hands out. Words are lower-cased, so
/// `-C` shows as `-c`. Covers `-C dir`, a glued `-Cdir`, the letter anywhere
/// in an option cluster (`-czCf dir …`, `-cC`), `--directory dir` and
/// `--directory=dir`, and GNU's unambiguous long-option prefixes
/// (`--dir`, `--direct…`). The first argument of an archiver without a dash
/// is an old-style bundle (`tar czCf dir x.tgz`) and is read the same way.
/// Every `c` of a cluster counts as the directory letter, since the create
/// letter looks the same lower-cased. Reading more words as directories than
/// tar does only errs towards asking.
fn directory_option_values(words: &[ShellWord], index: usize) -> Vec<&str> {
    let text = words[index].text.as_str();
    let next = words.get(index + 1).map(|next| next.text.as_str());
    let mut values = Vec::new();
    if let Some(long) = text.strip_prefix("--") {
        let (name, glued) = match long.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (long, None),
        };
        if name.len() >= 3 && "directory".starts_with(name) {
            values.extend(glued.or(next));
        }
    } else if let Some(cluster) = text.strip_prefix('-').or_else(|| {
        let archiver = index
            .checked_sub(1)
            .map(|previous| words[previous].text.rsplit('/').next().unwrap_or(""));
        archiver
            .is_some_and(|name| ARCHIVE_COMMANDS.contains(&name))
            .then_some(text)
    }) {
        let dashed = text.starts_with('-');
        if dashed {
            for (position, _) in cluster.match_indices('c') {
                values.push(&cluster[position + 1..]);
            }
        }
        if cluster.contains('c') {
            // An old-style bundle takes its option arguments (`f`, `C`) from
            // the words after it, in letter order.
            let following = if dashed { 1 } else { 2 };
            values.extend(
                words[index + 1..]
                    .iter()
                    .take(following)
                    .map(|word| word.text.as_str()),
            );
        }
    }
    values.retain(|value| !value.is_empty());
    values
}

/// Does an archive/transfer command name a whole secret directory, either
/// literally, as a glob (`.s*`), or relative to a `cd` target of the command
/// or its `-C` / `--directory` options (`cd ~/.config && tar c gcloud`,
/// `tar -C /etc/ssl c private`, `tar -C ~ -C .config c gcloud`)? A relative
/// directory option is resolved against every earlier base, as tar does for
/// repeated `-C`.
pub(super) fn archives_secret_directory(words: &[ShellWord], cd_prefixes: &[String]) -> bool {
    let mut bases: Vec<String> = cd_prefixes.to_vec();
    for index in 0..words.len() {
        for dir in directory_option_values(words, index) {
            let dir = normalize_path(dir.trim_end_matches('/'));
            let mut added = vec![format!("{dir}/")];
            if !dir.starts_with(['/', '~']) {
                added.extend(bases.iter().map(|base| format!("{base}{dir}/")));
            }
            bases.extend(added);
            bases.sort();
            bases.dedup();
            if bases.len() > MAX_BASES {
                // Too many candidate directories to follow: ask.
                return true;
            }
        }
    }
    words.iter().any(|word| {
        let normalized = normalize_path(&word.text);
        if is_secret_directory(&normalized)
            || (has_glob_chars(&normalized) && glob_names_secret_directory(&normalized))
        {
            return true;
        }
        !word.text.starts_with(['/', '~', '-'])
            && bases.iter().any(|base| {
                let joined = normalize_path(&format!("{base}{}", word.text));
                is_secret_directory(&joined)
                    || (has_glob_chars(&joined) && glob_names_secret_directory(&joined))
            })
    })
}

#[cfg(test)]
mod tests {
    use super::glob_segment_matches;

    #[test]
    fn bracket_negation_and_ranges_match_like_the_shell() {
        assert!(glob_segment_matches(".[!a]sh", ".ssh"));
        assert!(glob_segment_matches(".[^a]sh", ".ssh"));
        assert!(glob_segment_matches(".[r-t]sh", ".ssh"));
        assert!(!glob_segment_matches(".[!s]sh", ".ssh"));
        assert!(!glob_segment_matches(".[a-c]sh", ".ssh"));
        assert!(glob_segment_matches(".[s]sh", ".ssh"));
    }
}
