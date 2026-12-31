//! Where a command runs and where it writes to (Spec 0068, part 2): `cd`
//! targets, directories the text does not determine (`cd -`, `~-`,
//! `/proc/self/cwd`) and targets that print what is written to them.

use std::collections::HashMap;

use super::classifier::{
    normalize_path, normalize_word_path, secret_path_match, secret_pattern_match, shell_words,
    word_value, ShellWord,
};
use super::glob_pattern::glob_may_hit_secret;
use super::patterns::SECRET_RELATIVE_PREFIXES;
use super::secret_directory::{glob_segment_matches, WorkBudget};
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

/// Paths an output glob is matched against.
const OUTPUT_EXAMPLES: &[&str] = &[
    "/dev/stdout",
    "/dev/stderr",
    "/dev/tty",
    "/dev/fd/1",
    "/dev/pts/0",
    "/proc/self/fd/1",
];

/// Fixed cost charged to the work budget per path matched against the secret
/// patterns, on top of its length.
const MATCH_COST: usize = 32;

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
            .any(|word| {
                let value = word_value(&word.text);
                let glob = word.unquoted_glob;
                if value.starts_with('-') {
                    return false;
                }
                if path_names_output(value, glob, budget) {
                    return true;
                }
                !value.starts_with(['/', '~'])
                    && cd_prefixes
                        .iter()
                        .any(|prefix| path_names_output(&format!("{prefix}{value}"), glob, budget))
            })
}

fn names_output(text: &str) -> bool {
    STDOUT_TARGETS.iter().any(|target| text.contains(target))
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
    if names(path) {
        return true;
    }
    // The unknown directory may be `/` or `/dev`; `/proc` only with a
    // descriptor in the rest, as every file there counts as output.
    below_unknown_directory(path).is_some_and(|rest| {
        ["/", "/dev/"]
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
        if !budget.spend(form.len().saturating_mul(OUTPUT_EXAMPLES.len())) {
            return true;
        }
        let form = normalize_word_path(form);
        names_output(&form)
            || OUTPUT_EXAMPLES.iter().any(|example| {
                form.split('/').count() == example.split('/').count()
                    && form
                        .split('/')
                        .zip(example.split('/'))
                        .all(|(pattern, name)| glob_segment_matches(pattern, name))
            })
    })
}

/// The part of `path` below a directory the text does not determine: the
/// current or previous directory (`~+`, `~-`, `~2`, `~pwd`, `$PWD`,
/// `$OLDPWD`) or a process's working directory (`/proc/…/cwd`,
/// `/dev/fd/../cwd`). The rest is normalised and has no leading `/`, `./` or
/// `../`. `None` for other paths.
pub(super) fn below_unknown_directory(path: &str) -> Option<String> {
    static BASE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let base = BASE.get_or_init(|| {
        regex::Regex::new(concat!(
            r"(?:^(?:~(?:[+-][0-9]*|[0-9]+|(?:old)?pwd)|\$(?:old)?pwd|\$\{(?:old)?pwd\})",
            r"|(?:^|/)proc/+(?:[^/]+/+)+?cwd",
            r"|(?:^|/)dev/+fd/+\.\./+cwd)(?:/+|$)",
        ))
        .expect("builtin unknown-directory pattern is valid")
    });
    let mut rest = path[base.find(path)?.end()..].to_string();
    // Normalising can bring a new leading step to the front and the other way
    // round, so both are repeated until nothing changes.
    loop {
        let normalized = normalize_word_path(&rest);
        let mut next = normalized.as_str();
        while let Some(shorter) = ["../", "./", "/"]
            .iter()
            .find_map(|lead| next.strip_prefix(lead))
        {
            next = shorter;
        }
        if next == rest {
            return Some(rest);
        }
        rest = next.to_string();
    }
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
        if arg.is_empty() || arg.starts_with('-') {
            return None;
        }
        if let Some(found) = self.checked.get(arg) {
            return *found;
        }
        let rest = match below_unknown_directory(arg) {
            Some(rest) => Some(rest),
            None => (!arg.starts_with(['/', '~'])).then(|| arg.to_string()),
        };
        let budget = self.budget;
        let found = rest.filter(|rest| !rest.is_empty()).and_then(|rest| {
            self.prefixes.iter().find_map(|prefix| {
                let joined = format!("{prefix}{rest}");
                if !budget.spend(joined.len() + MATCH_COST) {
                    return None;
                }
                secret_path_match(&normalize_word_path(&joined))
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
            .find_map(|word| self.find(word_value(&word.text)))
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
        .find_map(|word| unknown_directory_secret(word_value(&word.text), budget))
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
    /// `cd`/`pushd` targets as prefixes (`"/etc/"`); without a target or for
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

    /// One `cd`/`pushd` command (`words[0]`).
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
