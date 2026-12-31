//! Where a command runs and where it writes to (Spec 0068, part 2): `cd`
//! targets, directories the text does not determine (`cd -`, `~-`,
//! `/proc/self/cwd`) and targets that print what is written to them.

use super::classifier::{normalize_path, shell_words, ShellWord};
use super::patterns::{secret_path_patterns, SECRET_RELATIVE_PREFIXES};
use crate::filter::{resolve_effective_command, segment_command};

/// Ausgabe-Ziele, über die auch ein reines Kopieren den Inhalt ausgibt.
const STDOUT_TARGETS: &[&str] = &[
    "/dev/stdout",
    "/dev/stderr",
    "/dev/fd/",
    "/dev/pts/",
    "/dev/tty",
    "/proc/",
];

/// Does the command print file content: an input redirection or an output
/// target, in any spelling [`normalize_path`] reduces to the same path, also
/// relative to a `cd` target (`cd /dev && cp x stdout`)? `stripped` is the
/// lower-cased text without quotes and backslashes.
pub(super) fn writes_to_output(
    stripped: &str,
    words: &[ShellWord],
    cd_prefixes: &[String],
) -> bool {
    let names_output = |text: &str| STDOUT_TARGETS.iter().any(|target| text.contains(target));
    stripped.contains('<')
        || names_output(stripped)
        || names_output(&normalize_path(stripped))
        || words
            .iter()
            .filter(|word| !word.stage_start && !word.text.starts_with(['/', '~', '-']))
            .any(|word| {
                cd_prefixes
                    .iter()
                    .any(|prefix| names_output(&normalize_path(&format!("{prefix}{}", word.text))))
            })
}

/// The part of `path` below a directory the text does not determine: the
/// current or previous directory (`~+`, `~-`, `~2`, `$PWD`, `$OLDPWD`) or a
/// process's working directory (`/proc/…/cwd`). `None` for other paths.
pub(super) fn below_unknown_directory(path: &str) -> Option<&str> {
    static BASE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let base = BASE.get_or_init(|| {
        regex::Regex::new(concat!(
            r"(?:^(?:~(?:[+-][0-9]*|[0-9]+)|\$(?:old)?pwd|\$\{(?:old)?pwd\})",
            r"|(?:^|/)proc/+(?:[^/]+/+)+?cwd)(?:/+|$)",
        ))
        .expect("builtin unknown-directory pattern is valid")
    });
    let mut rest = &path[base.find(path)?.end()..];
    while let Some(shorter) = ["../", "./", "/"]
        .iter()
        .find_map(|lead| rest.strip_prefix(lead))
    {
        rest = shorter;
    }
    Some(rest)
}

/// Directories besides [`SECRET_RELATIVE_PREFIXES`] that an unknown directory
/// may be, so that the rest of a path names a secret file there.
const FURTHER_SECRET_DIRECTORIES: &[&str] = &[
    "/",
    "~/.config/",
    "/etc/mysql/",
    "/etc/kubernetes/",
    "/proc/self/",
];

/// Reason if `path` starts from an unknown directory and its rest can name a
/// secret file. A directory whose every file counts as secret (`~/.azure/`)
/// is not assumed: it would make every name a hit.
pub(super) fn unknown_directory_secret(path: &str) -> Option<&'static str> {
    let rest = normalize_path(below_unknown_directory(path)?);
    if rest.is_empty() {
        return None;
    }
    let patterns = secret_path_patterns();
    let matching = |text: &str| patterns.iter().find(|(pattern, _)| pattern.is_match(text));
    SECRET_RELATIVE_PREFIXES
        .iter()
        .chain(FURTHER_SECRET_DIRECTORIES)
        .filter(|directory| matching(directory).is_none())
        .find_map(|directory| matching(&format!("{directory}{rest}")))
        .map(|(_, reason)| *reason)
}

/// [`unknown_directory_secret`] for every word of a lower-cased segment.
pub(super) fn secret_below_unknown_directory(segment: &str) -> Option<&'static str> {
    let segment = segment.replace("$(pwd)", "$pwd").replace("`pwd`", "$pwd");
    shell_words(&segment).iter().find_map(|word| {
        let value = word.text.split_once('=').map_or(&*word.text, |(_, v)| v);
        unknown_directory_secret(value)
    })
}

/// A relative argument after a change into an unknown directory
/// (`cd - && cp config /dev/stdout`).
pub(super) fn relative_secret_below_unknown(
    words: &[ShellWord],
    cd_prefixes: &[String],
) -> Option<&'static str> {
    words
        .iter()
        .filter(|word| !word.stage_start && !word.text.starts_with(['/', '~', '-']))
        .find_map(|word| {
            cd_prefixes
                .iter()
                .find_map(|prefix| unknown_directory_secret(&format!("{prefix}{}", word.text)))
        })
}

/// `-`, `-2` or `+1` as the argument of `cd`/`pushd`.
fn is_stack_entry(word: &str) -> bool {
    word == "-"
        || word
            .strip_prefix(['-', '+'])
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// The prefix for "the directory before" (`cd -`, `popd`, a `pushd` swap).
const PREVIOUS_DIRECTORY: &str = "~-/";

/// Ziele von `cd`/`pushd` als Präfixe (`"/etc/"`), je Teilkommando; ohne
/// Ziel bzw. `~` das Home-Verzeichnis. A change back to an earlier directory
/// (`cd -`, `popd`, `cd +1`) adds [`PREVIOUS_DIRECTORY`]. `None`, wenn ein
/// Ziel nicht prüfbar ist (Variable, Platzhalter, Kommando-Substitution).
pub(super) fn cd_prefixes(command: &str) -> Option<Vec<String>> {
    let mut prefixes = Vec::new();
    for segment in segment_command(command) {
        // Through the wrapper/assignment resolver, so `builtin cd x` and
        // `FOO=1 cd x` count like `cd x`.
        let words = shell_words(&resolve_effective_command(&segment.to_lowercase()));
        let Some(first) = words.first() else { continue };
        if first.text == "popd" {
            prefixes.push(PREVIOUS_DIRECTORY.to_string());
        }
        if !matches!(first.text.as_str(), "cd" | "pushd") {
            continue;
        }
        let target = words[1..]
            .iter()
            .find(|word| !word.text.starts_with('-') || is_stack_entry(&word.text));
        match target {
            None => {
                prefixes.push("~/".to_string());
                // A bare `pushd` swaps the two top directories.
                if first.text == "pushd" {
                    prefixes.push(PREVIOUS_DIRECTORY.to_string());
                }
            }
            Some(word) if word.expands || word.unquoted_glob || word.text.contains('`') => {
                return None;
            }
            Some(word) if word.text == "~" => prefixes.push("~/".to_string()),
            // `-`, `-2`, `+1`: an entry of the directory stack. `+name` is
            // a directory like any other.
            Some(word) if is_stack_entry(&word.text) => {
                prefixes.push(PREVIOUS_DIRECTORY.to_string());
            }
            Some(word) => {
                let written = word.text.trim_end_matches('/');
                // `~-/..` must not be shortened away.
                let target = if below_unknown_directory(written).is_some() {
                    written.to_string()
                } else {
                    normalize_path(written)
                };
                // Mehrstufig: `cd /etc/ssl && cd private` → auch
                // `/etc/ssl/private/`.
                if !target.starts_with(['/', '~']) {
                    let chained: Vec<String> = prefixes
                        .iter()
                        .map(|prefix| format!("{prefix}{target}/"))
                        .collect();
                    prefixes.extend(chained);
                }
                prefixes.push(format!("{target}/"));
            }
        }
        prefixes.sort();
        prefixes.dedup();
        if prefixes.len() > 64 {
            return None;
        }
    }
    Some(prefixes)
}
