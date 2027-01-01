//! Where a command runs and where it writes to (Spec 0068, part 2): `cd`
//! targets, directories the text does not determine (`cd -`, `~-`,
//! `/proc/self/cwd`), the secret paths that arguments name from those
//! directories, and targets that print what is written to them.

use std::collections::HashMap;

use super::classifier::{secret_path_match, secret_pattern_match, shell_words, ShellWord};
use super::glob_pattern::glob_may_hit_secret;
use super::lexical_path::{
    descriptor_form, is_bare_option, normalize_path, normalize_word_path, word_paths,
};
use super::patterns::SECRET_RELATIVE_PREFIXES;
use super::secret_directory::glob_segment_matches;
use super::work_budget::{WorkBudget, MATCH_COST};
use crate::filter::{resolve_effective_command, resolved_forms, segment_command};

/// Ausgabe-Ziele, über die auch ein reines Kopieren den Inhalt ausgibt.
const STDOUT_TARGETS: &[&str] = &[
    "/dev/stdout",
    "/dev/stderr",
    "/dev/fd/",
    "/dev/pts/",
    "/dev/tty",
    "/proc/",
];

/// Most alternatives of a brace expression followed before it counts as a
/// possible output target.
const MAX_BRACE_FORMS: usize = 64;

/// Does the command print file content: an input redirection or an output
/// target? A target counts in any spelling [`normalize_path`] reduces to the
/// same path, relative to a `cd` target (`cd /dev && cp x stdout`), below a
/// directory the text does not determine (`~-/stdout`) and as a glob or brace
/// expression. `stripped` is the lower-cased text without quotes and
/// backslashes. Also true once the work budget is used up.
pub(super) fn writes_to_output(
    stripped: &str,
    words: &[ShellWord],
    cd_prefixes: &[String],
    budget: &WorkBudget,
) -> bool {
    stripped.contains('<')
        || names_output(stripped)
        || names_output(&normalize_path(stripped))
        || words
            .iter()
            .filter(|word| !word.stage_start || word.redirection)
            .filter(|word| !is_bare_option(&word.text))
            .any(|word| {
                word_paths(&word.text)
                    .iter()
                    .any(|value| names_output_from(value, word.unquoted_glob, cd_prefixes, budget))
            })
}

fn names_output(text: &str) -> bool {
    STDOUT_TARGETS.iter().any(|target| text.contains(target))
}

/// Can `value` be an output target, as written or from a `cd` target (a
/// relative path, or the rest of a path below a short form)?
fn names_output_from(value: &str, glob: bool, prefixes: &[String], budget: &WorkBudget) -> bool {
    if path_names_output(value, glob, budget) {
        return true;
    }
    let relative = (!value.starts_with(['/', '~'])).then_some(value);
    let rest = below_unknown_directory(value);
    let found = [relative, rest.as_deref()]
        .into_iter()
        .flatten()
        .any(|path| {
            prefixes
                .iter()
                .any(|prefix| path_names_output(&format!("{prefix}{path}"), glob, budget))
        });
    found
}

/// A file name that can be a descriptor number (`1`, `1?`, `*`).
fn can_be_a_number(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_digit() || "*?[]!^-".contains(c))
}

/// A number below a directory given by a variable, substitution or glob, which
/// may be the descriptor directory.
fn numbered_below_unreadable_directory(path: &str) -> bool {
    path.rsplit_once('/').is_some_and(|(directory, name)| {
        !name.is_empty()
            && name.bytes().all(|b| b.is_ascii_digit())
            && directory.contains(['$', '`', '*', '?', '[', '{'])
    })
}

/// Can one path of a word be an output target?
fn path_names_output(path: &str, glob: bool, budget: &WorkBudget) -> bool {
    if !budget.spend(path.len() + MATCH_COST) {
        return true;
    }
    let names = |path: &str| {
        let normalized = normalize_word_path(path);
        names_output(&normalized) || (glob && glob_matches_output(&normalized, budget))
    };
    if names(path) || numbered_below_unreadable_directory(path) {
        return true;
    }
    // The unknown directory may be `/`, `/dev` or the descriptor directory;
    // `/proc` only with a descriptor in the rest, as every file there counts
    // as output.
    below_unknown_directory(path).is_some_and(|rest| {
        (!rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
            || ["/", "/dev/"]
                .iter()
                .any(|directory| names(&format!("{directory}{rest}")))
            || (rest.contains("fd/") && names(&format!("/proc/{rest}")))
    })
}

/// `a{b,c}d` as `abd` and `acd`. A brace without a list (`{1..9}`) becomes
/// `*`. `None` for too many forms.
fn brace_forms(path: &str) -> Option<Vec<String>> {
    let mut done = Vec::new();
    let mut open = vec![path.to_string()];
    while let Some(form) = open.pop() {
        let braces = form
            .find('}')
            .and_then(|end| form[..end].rfind('{').map(|start| (start, end)));
        match braces {
            None => done.push(form),
            Some((start, end)) => {
                let list = &form[start + 1..end];
                let alternatives = if list.contains(',') {
                    list.split(',').collect()
                } else {
                    vec!["*"]
                };
                for alternative in alternatives {
                    open.push(format!(
                        "{}{alternative}{}",
                        &form[..start],
                        &form[end + 1..]
                    ));
                }
            }
        }
        if done.len() + open.len() > MAX_BRACE_FORMS {
            return None;
        }
    }
    Some(done)
}

fn glob_matches_output(path: &str, budget: &WorkBudget) -> bool {
    let Some(forms) = brace_forms(path) else {
        return true;
    };
    forms.iter().any(|form| {
        // Normalising and matching the form once per kind of target.
        if !budget.spend(form.len().saturating_mul(STDOUT_TARGETS.len())) {
            return true;
        }
        glob_names_output(&normalize_word_path(form))
    })
}

/// Matches an output glob by the structure of the path: `/dev/stdout`,
/// `/dev/stderr`, a terminal, a numbered entry of the descriptor or terminal
/// directory, and a descriptor below any form of `/proc/<process>`. Leading
/// parent steps may lead to the root.
fn glob_names_output(path: &str) -> bool {
    let mut rest = path;
    while let Some(shorter) = rest.strip_prefix("../") {
        rest = shorter;
    }
    let absolute = rest.len() != path.len();
    let Some(rest) = rest.strip_prefix('/').or(absolute.then_some(rest)) else {
        return false;
    };
    let parts: Vec<&str> = rest.split('/').collect();
    let is = |index: usize, name: &str| {
        parts
            .get(index)
            .is_some_and(|part| glob_segment_matches(part, name))
    };
    let device = is(0, "dev")
        && match parts.len() {
            2 => ["stdout", "stderr", "tty", "tty0", "ttys0"]
                .iter()
                .any(|name| is(1, name)),
            3 => (is(1, "fd") || is(1, "pts")) && can_be_a_number(parts[2]),
            _ => false,
        };
    let process = parts.len() >= 4
        && is(0, "proc")
        && is(parts.len() - 2, "fd")
        && can_be_a_number(parts[parts.len() - 1]);
    device || process
}

/// The part of `path` below a directory the text does not determine: the
/// current or previous directory (`~+`, `~-`, `~2`, `~pwd`, `$PWD`,
/// `$OLDPWD`) or a process's working directory (`/proc/…/cwd`, also through
/// [`descriptor_form`]). The rest is normalised and has no leading `/`, `./`
/// or `../`. `None` for other paths.
pub(super) fn below_unknown_directory(path: &str) -> Option<String> {
    static BASE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let base = BASE.get_or_init(|| {
        regex::Regex::new(concat!(
            r"(?:^(?:~(?:[+-][0-9]*|[0-9]+|(?:old)?pwd)|\$(?:old)?pwd|\$\{(?:old)?pwd\})",
            r"|(?:^|/)proc/+(?:[^/]+/+)+?cwd)(?:/+|$)",
        ))
        .expect("builtin unknown-directory pattern is valid")
    });
    let after_base = |path: &str| {
        let rest = normalize_word_path(&path[base.find(path)?.end()..]);
        let mut next = rest.as_str();
        while let Some(shorter) = ["../", "./", "/"]
            .iter()
            .find_map(|lead| next.strip_prefix(lead))
        {
            next = shorter;
        }
        Some(next.to_string())
    };
    after_base(path).or_else(|| after_base(&descriptor_form(path)?))
}

/// Directories besides [`SECRET_RELATIVE_PREFIXES`] that an unknown directory
/// may be, so that the rest of a path names a secret file there.
const FURTHER_SECRET_DIRECTORIES: &[&str] = &[
    "/",
    "~/.config/",
    "/etc/mysql/",
    "/etc/kubernetes/",
    "/etc/ssl/",
    "/proc/",
    "/proc/self/",
];

/// Reason if `path` starts from an unknown directory and its rest can name a
/// secret file. A directory whose every file counts as secret (`~/.azure/`)
/// is not assumed: it would make every name a hit.
pub(super) fn unknown_directory_secret(path: &str, budget: &WorkBudget) -> Option<&'static str> {
    let rest = below_unknown_directory(path)?;
    if rest.is_empty() {
        return None;
    }
    SECRET_RELATIVE_PREFIXES
        .iter()
        .chain(FURTHER_SECRET_DIRECTORIES)
        .find_map(|directory| {
            let joined = format!("{directory}{rest}");
            // Twice the cost: the directory alone is matched as well.
            if !budget.spend(2 * (joined.len() + MATCH_COST)) {
                return None;
            }
            secret_pattern_match(&joined).filter(|_| secret_pattern_match(directory).is_none())
        })
}

/// Secret paths a command's arguments name from the directories it may run
/// in: a relative argument, or the rest of a path below a short form, joined
/// with every `cd` target. One per command line, so that each argument is
/// checked once.
pub(super) struct DirectorySecrets<'a> {
    prefixes: &'a [String],
    budget: &'a WorkBudget,
    checked: HashMap<String, Option<&'static str>>,
}

impl<'a> DirectorySecrets<'a> {
    pub(super) fn new(prefixes: &'a [String], budget: &'a WorkBudget) -> Self {
        Self {
            prefixes,
            budget,
            checked: HashMap::new(),
        }
    }

    pub(super) fn find(&mut self, arg: &str) -> Option<&'static str> {
        if arg.is_empty() {
            return None;
        }
        if let Some(found) = self.checked.get(arg) {
            return *found;
        }
        // A relative argument as a whole, and the rest below a short form.
        let relative = (!arg.starts_with(['/', '~'])).then_some(arg);
        let rest = below_unknown_directory(arg);
        let budget = self.budget;
        let found = [relative, rest.as_deref()]
            .into_iter()
            .flatten()
            .filter(|path| !path.is_empty())
            .find_map(|path| {
                self.prefixes.iter().find_map(|prefix| {
                    let joined = format!("{prefix}{path}");
                    if !budget.spend(joined.len() + MATCH_COST) {
                        return None;
                    }
                    secret_path_match(&normalize_word_path(&joined))
                        .or_else(|| secret_path_match(&descriptor_form(&joined)?))
                        .or_else(|| unknown_directory_secret(&joined, budget))
                })
            });
        self.checked.insert(arg.to_string(), found);
        found
    }

    /// A wildcard in `arg` that can reach a secret file.
    pub(super) fn glob(&self, arg: &str) -> Option<&'static str> {
        glob_may_hit_secret(arg, self.prefixes, self.budget)
    }

    /// [`Self::find`] for every argument among `words`.
    pub(super) fn find_in(&mut self, words: &[ShellWord]) -> Option<&'static str> {
        words
            .iter()
            .filter(|word| !word.stage_start || word.redirection)
            .filter(|word| !is_bare_option(&word.text))
            .flat_map(|word| word_paths(&word.text))
            .find_map(|path| self.find(&path))
    }
}

/// [`unknown_directory_secret`] for every word of a lower-cased segment.
pub(super) fn secret_below_unknown_directory(
    segment: &str,
    budget: &WorkBudget,
) -> Option<&'static str> {
    let segment = segment.replace("$(pwd)", "$pwd").replace("`pwd`", "$pwd");
    shell_words(&segment)
        .iter()
        .flat_map(|word| word_paths(&word.text))
        .find_map(|path| unknown_directory_secret(&path, budget))
}

/// `-`, `-2` or `+1` as the argument of `cd`/`pushd`.
fn is_stack_entry(word: &str) -> bool {
    word == "-"
        || word
            .strip_prefix(['-', '+'])
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// The prefix for "the directory before" (`cd -`, `popd`, a `pushd` swap),
/// and for any other target the text does not determine.
const UNKNOWN_DIRECTORY: &str = "~-/";

/// Most prefixes followed.
const MAX_PREFIXES: usize = 64;

/// The directories a command changes into.
#[derive(Debug, Default)]
pub(super) struct CdTargets {
    /// `cd`/`chdir`/`pushd` targets as prefixes (`"/etc/"`); without a target or for
    /// `~` the home directory. A target the text does not determine adds
    /// [`UNKNOWN_DIRECTORY`].
    pub(super) prefixes: Vec<String>,
    /// A target is a variable, glob or substitution, or there are too many.
    pub(super) unresolved: bool,
    /// More targets than [`MAX_PREFIXES`]: `prefixes` is incomplete.
    pub(super) incomplete: bool,
}

impl CdTargets {
    fn push_unresolved(&mut self) {
        self.unresolved = true;
        self.prefixes.push(UNKNOWN_DIRECTORY.to_string());
    }

    /// Adds `target/`, and for a relative one also below every earlier prefix
    /// (`cd /etc/ssl && cd private`).
    fn push_target(&mut self, target: &str) {
        if !target.starts_with(['/', '~']) {
            let chained: Vec<String> = self
                .prefixes
                .iter()
                .map(|prefix| format!("{prefix}{target}/"))
                .collect();
            self.prefixes.extend(chained);
        }
        self.prefixes.push(format!("{target}/"));
    }

    /// One `cd`/`chdir`/`pushd` command (`words[0]`).
    fn change(&mut self, words: &[ShellWord]) {
        let is_target = |word: &&ShellWord| !word.text.starts_with('-') || word.text == "-";
        let arguments = || words[1..].iter().filter(|word| !word.redirection);
        let target = arguments().find(is_target);
        // Some shells read `-2`/`+1` as a stack entry, others go on to the
        // next word, so both are followed.
        let next = arguments()
            .filter(is_target)
            .find(|word| !is_stack_entry(&word.text));
        let stack: Vec<&ShellWord> = arguments().filter(|w| is_stack_entry(&w.text)).collect();
        if !stack.is_empty() {
            self.prefixes.push(UNKNOWN_DIRECTORY.to_string());
        }
        if target.is_none() || (next.is_none() && stack.iter().any(|w| w.text != "-")) {
            self.prefixes.push("~/".to_string());
            // A bare `pushd` swaps the two top directories.
            if words[0].text == "pushd" {
                self.prefixes.push(UNKNOWN_DIRECTORY.to_string());
            }
        }
        // The first word counts too, should it be a redirection the split
        // misread: more prefixes only add findings.
        let written_first = words[1..].iter().find(is_target);
        let mut seen: Vec<&str> = Vec::new();
        for word in [written_first, target, next].into_iter().flatten() {
            if word.text == "-" || seen.contains(&word.text.as_str()) {
                continue;
            }
            seen.push(&word.text);
            if word.expands || word.unquoted_glob || word.text.contains('`') {
                self.push_unresolved();
            }
            if word.text == "~" {
                self.prefixes.push("~/".to_string());
                continue;
            }
            let written = word.text.trim_end_matches('/');
            let normalized = normalize_path(written);
            let as_word = normalize_word_path(written);
            self.push_target(&normalized);
            if as_word != normalized {
                self.push_target(&as_word);
            }
            if let Some(process) = descriptor_form(written) {
                self.push_target(&process);
            }
            // `~-/..` must not only be shortened away.
            if written != normalized
                && (below_unknown_directory(written).is_some() || written.contains("dev/fd/.."))
            {
                self.push_target(written);
            }
        }
    }
}

fn is_directory_change(word: &str) -> bool {
    matches!(word, "cd" | "chdir" | "pushd")
}

/// Where the commands of `command` change to.
pub(super) fn cd_targets(command: &str) -> CdTargets {
    let mut targets = CdTargets::default();
    let segments = segment_command(command);
    for segment in &segments {
        // Through the wrapper/assignment resolver, so `builtin cd x` and
        // `FOO=1 cd x` count like `cd x`.
        let words = shell_words(&resolve_effective_command(&segment.to_lowercase()));
        let Some(first) = words.first() else { continue };
        if first.text == "popd" {
            targets.prefixes.push(UNKNOWN_DIRECTORY.to_string());
        }
        if is_directory_change(&first.text) {
            targets.change(&words);
        }
        // Only a directory change adds prefixes; sorting them after every
        // other segment would repeat that work for nothing.
        if !is_directory_change(&first.text) && first.text != "popd" {
            continue;
        }
        targets.prefixes.sort();
        targets.prefixes.dedup();
        if targets.prefixes.len() > MAX_PREFIXES {
            targets.prefixes.truncate(MAX_PREFIXES);
            targets.unresolved = true;
            targets.incomplete = true;
            return targets;
        }
    }
    // The segments above have command substitutions removed, so `cd $(x)`
    // reads as a bare `cd` there.
    let substituted = resolved_forms(command, &segments).iter().any(|form| {
        let words = shell_words(&form.to_lowercase());
        words.first().is_some_and(|w| is_directory_change(&w.text))
            && words[1..]
                .iter()
                .any(|w| !w.redirection && (w.expands || w.text.contains('`')))
    });
    if substituted {
        targets.push_unresolved();
        targets.prefixes.sort();
        targets.prefixes.dedup();
    }
    targets
}
