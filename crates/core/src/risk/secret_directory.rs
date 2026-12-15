//! Archive/transfer commands that pack a whole directory with credentials
//! (issue #1725): the directory names and how arguments are resolved
//! against `cd` targets and `tar -C`.

use super::classifier::{normalize_path, ShellWord};
use super::patterns::SECRET_DIRECTORY_NAMES;

/// Ein ganzes Verzeichnis mit Zugangsdaten (`~/.ssh`, `.gnupg`, `.aws`,
/// `.kube`, `.docker`, `.azure`, `.terraform.d`, `.config/gcloud`,
/// `/etc/ssl/private`). Trailing `/` and `/.` components name the same
/// directory (`~/.ssh/.`).
fn is_secret_directory(word: &str) -> bool {
    let mut trimmed = word.trim_end_matches('/');
    while let Some(parent) = trimmed.strip_suffix("/.") {
        trimmed = parent.trim_end_matches('/');
    }
    SECRET_DIRECTORY_NAMES
        .iter()
        .any(|dir| trimmed == *dir || trimmed.ends_with(&format!("/{dir}")))
        || trimmed.ends_with("/etc/ssl/private")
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
    let mut regex = String::from("^");
    let mut chars = pattern.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '*' => regex.push_str(".*"),
            '?' => regex.push('.'),
            '[' => regex.push('['),
            ']' => regex.push(']'),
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
    let mut trimmed = path.trim_end_matches('/');
    while let Some(parent) = trimmed.strip_suffix("/.") {
        trimmed = parent.trim_end_matches('/');
    }
    let segments: Vec<&str> = trimmed.split('/').collect();
    SECRET_DIRECTORY_NAMES
        .iter()
        .chain(std::iter::once(&"etc/ssl/private"))
        .any(|name| {
            let names: Vec<&str> = name.split('/').collect();
            segments.len() >= names.len()
                && segments[segments.len() - names.len()..]
                    .iter()
                    .zip(&names)
                    .all(|(pattern, name)| glob_segment_matches(pattern, name))
        })
}

/// Directory values a tar-style word hands out. Words are lower-cased, so
/// `-C` shows as `-c`. Covers `-C dir`, a glued `-Cdir`, the letter anywhere
/// in an option cluster (`-czCf dir …`, `-cC`), `--directory dir` and
/// `--directory=dir`, and GNU's unambiguous long-option prefixes
/// (`--dir`, `--direct…`). Reading more words as directories than tar does
/// only errs towards asking.
fn directory_option_values<'a>(words: &'a [ShellWord], index: usize) -> Vec<&'a str> {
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
    } else if let Some(cluster) = text.strip_prefix('-') {
        if let Some(position) = cluster.find('c') {
            values.push(&cluster[position + 1..]);
            values.extend(next);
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
