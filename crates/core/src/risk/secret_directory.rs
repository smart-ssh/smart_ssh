//! Archive/transfer commands that pack a whole directory with credentials
//! (issue #1725): the directory names and how arguments are resolved
//! against `cd` targets and `tar -C`.

use super::patterns::SECRET_DIRECTORY_NAMES;
use super::secret_read::{normalize_path, ShellWord};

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
/// never matches a leading dot (shell rule). A segment with a bracket
/// expression is not emulated (classes, negation and ranges): it matches
/// everything, which only errs towards asking.
fn glob_segment_matches(pattern: &str, segment: &str) -> bool {
    if pattern.contains('[') {
        return true;
    }
    if segment.starts_with('.') && pattern.starts_with(['*', '?']) {
        return false;
    }
    let pattern: Vec<char> = pattern.chars().collect();
    let segment: Vec<char> = segment.chars().collect();
    let (mut p, mut s) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while s < segment.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == segment[s]) {
            p += 1;
            s += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some((p, s));
            p += 1;
        } else if let Some((star_p, star_s)) = star {
            p = star_p + 1;
            s = star_s + 1;
            star = Some((star_p, star_s + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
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
const MAX_BASES: usize = 512;

/// Work (bytes of paths built, normalised and matched) all archive checks of
/// one command may spend before they give up and ask, so a long crafted
/// command cannot stall the classifier.
const WORK_BUDGET: usize = 4_000_000;

/// Counts the work of one command (shared by all its segments and nested code
/// strings); `spend` is false once the budget is gone.
pub(super) struct WorkBudget(std::cell::Cell<usize>);

impl Default for WorkBudget {
    fn default() -> Self {
        Self(std::cell::Cell::new(WORK_BUDGET))
    }
}

impl WorkBudget {
    fn spend(&self, amount: usize) -> bool {
        match self.0.get().checked_sub(amount.max(1)) {
            Some(rest) => {
                self.0.set(rest);
                true
            }
            None => {
                self.0.set(0);
                false
            }
        }
    }

    /// Normalises `path`, charging its real cost: every `..` or `//`
    /// can cost one more pass over the whole path. `None` once the budget is gone.
    fn normalized(&self, path: &str) -> Option<String> {
        let passes = 1 + path.matches("..").count() + path.matches("//").count();
        self.spend(path.len().saturating_mul(passes))
            .then(|| normalize_path(path))
    }
}

/// Is this word a plain literal for sure? Only then can the window be counted
/// word by word. Anything else may change how many words reach `tar` (a
/// redirection part, an expansion or glob that can vanish, a word next to an
/// unusual blank), or hides shell syntax the word splitter turned into
/// separators (a parenthesised glob group, `>|`: the following word starts a
/// new stage) or that only some shells read (zsh `^`, `~`, `#`, `!`).
fn plain_literal(word: &ShellWord) -> bool {
    word.certainly_an_argument()
        && !word.stage_start
        && word.text.chars().all(|c| {
            c.is_alphanumeric()
                || matches!(c, '_' | '-' | '.' | '/' | ',' | '+' | ':' | '@' | '%' | '=')
        })
}

/// The words after an option bundle that `tar` may read as its option
/// arguments: the next `letters` words while every word so far is a plain
/// literal. At the first word that is not, every following word is a
/// candidate (no further emulation of single shell forms), so reading never
/// rates lower than reading every word.
fn bundle_argument_window(words: &[ShellWord], letters: usize) -> Vec<&str> {
    let mut window = Vec::new();
    for (position, word) in words.iter().enumerate() {
        if position >= letters {
            break;
        }
        if !plain_literal(word) {
            window.extend(words[position..].iter().map(|w| w.text.as_str()));
            break;
        }
        window.push(word.text.as_str());
    }
    window
}

/// Is `words[index]` the first argument of `tar`/`gtar`, either right behind
/// the archiver or behind redirection words that stand between them?
fn follows_archiver(words: &[ShellWord], index: usize) -> bool {
    let is_archiver =
        |word: &ShellWord| matches!(word.text.rsplit('/').next().unwrap_or(""), "tar" | "gtar");
    index.checked_sub(1).is_some_and(|previous| {
        is_archiver(&words[previous])
            || [false, true].into_iter().any(|wide| {
                !words[index].skipped(wide)
                    && words[..index]
                        .iter()
                        .rposition(|word| !word.skipped(wide))
                        .is_some_and(|archiver| is_archiver(&words[archiver]))
            })
    })
}

/// Directory values a tar-style word hands out. Words are lower-cased, so
/// `-C` shows as `-c`. Covers `-C dir`, a glued `-Cdir`, the letter anywhere
/// in an option cluster (`-czCf dir …`, `-cC`), `--directory dir` and
/// `--directory=dir`, and GNU's unambiguous long-option prefixes
/// (`--dir`, `--direct…`). The value (and the bundle behind `tar`/`gtar`) is read
/// both with and without the redirection words next to it. The first argument of `tar`/`gtar` without a dash
/// is an old-style bundle (`tar czCf dir x.tgz`): as many following words as
/// the bundle has letters may be its arguments, until a word that is not a
/// plain literal: from there on every following word is read too. Every `c` of a
/// cluster counts as the directory letter, since the create letter looks the
/// same lower-cased. Reading more words as directories than tar does only
/// errs towards asking.
fn directory_option_values(words: &[ShellWord], index: usize) -> Vec<&str> {
    let text = words[index].text.as_str();
    // The next word and, when redirection words follow, the first word behind
    // them (the shell removes them before `tar` runs): read both ways.
    let next = words.get(index + 1).map(|next| next.text.as_str());
    // Also read without the words only some shells take for a descriptor.
    let behind_redirections: Vec<&str> = [false, true]
        .into_iter()
        .filter_map(|wide| words[index + 1..].iter().find(|word| !word.skipped(wide)))
        .map(|word| word.text.as_str())
        .collect();
    let mut values = Vec::new();
    if let Some(long) = text.strip_prefix("--") {
        let (name, glued) = match long.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (long, None),
        };
        if name.len() >= 3 && "directory".starts_with(name) {
            match glued {
                Some(value) => values.push(value),
                None => values.extend(next.into_iter().chain(behind_redirections.iter().copied())),
            }
        }
    } else if let Some(cluster) = text.strip_prefix('-').or_else(|| {
        // Only `tar`/`gtar` read their first argument as option letters.
        follows_archiver(words, index).then_some(text)
    }) {
        let dashed = text.starts_with('-');
        if dashed {
            for (position, _) in cluster.match_indices('c') {
                values.push(&cluster[position + 1..]);
            }
        }
        if cluster.contains('c') {
            // An old-style bundle takes its option arguments (`f`, `C`, `b`, …)
            // from the words after it, in letter order: read as many words as
            // it has letters. A dashed cluster reads only the next word.
            let following = if dashed { 1 } else { cluster.chars().count() };
            values.extend(bundle_argument_window(&words[index + 1..], following));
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
pub(super) fn archives_secret_directory(
    words: &[ShellWord],
    cd_prefixes: &[String],
    budget: &WorkBudget,
) -> bool {
    let mut bases: Vec<String> = cd_prefixes.to_vec();
    for index in 0..words.len() {
        for dir in directory_option_values(words, index) {
            let Some(dir) = budget.normalized(dir.trim_end_matches('/')) else {
                return true;
            };
            let mut added = vec![format!("{dir}/")];
            if !dir.starts_with(['/', '~']) {
                added.extend(bases.iter().map(|base| format!("{base}{dir}/")));
            }
            let cost: usize = added.iter().map(String::len).sum::<usize>() + dir.len();
            bases.extend(added);
            bases.sort();
            bases.dedup();
            // Too many candidate directories to follow, or too much work: ask.
            if bases.len() > MAX_BASES || !budget.spend(cost + bases.len()) {
                return true;
            }
        }
    }
    let names_secret = |path: &str| {
        is_secret_directory(path) || (has_glob_chars(path) && glob_names_secret_directory(path))
    };
    for word in words {
        if !budget.spend(word.text.len()) {
            return true;
        }
        let Some(normalized) = budget.normalized(&word.text) else {
            return true;
        };
        if names_secret(&normalized) {
            return true;
        }
        if word.text.starts_with(['/', '~', '-']) {
            continue;
        }
        // A bracket glob relative to a base is not followed: it asks.
        if !bases.is_empty() && word.text.contains('[') {
            return true;
        }
        for base in &bases {
            let Some(joined) = budget.normalized(&format!("{base}{}", word.text)) else {
                return true;
            };
            if names_secret(&joined) {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::glob_segment_matches;

    #[test]
    fn wildcards_match_like_the_shell_and_brackets_match_everything() {
        assert!(glob_segment_matches(".s*", ".ssh"));
        assert!(glob_segment_matches(".ss?", ".ssh"));
        assert!(!glob_segment_matches("*ssh", ".ssh"));
        assert!(!glob_segment_matches(".s?", ".ssh"));
        assert!(glob_segment_matches("[!a]ssh", ".ssh"));
        assert!(glob_segment_matches(".[!s]sh", ".ssh"));
    }
}
