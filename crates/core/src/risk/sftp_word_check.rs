//! Quote-aware word check for `sftp-server` invocations (Issues #1208,
//! #1230, #1232).

use std::collections::HashMap;

use super::secret_read::{
    shell_words, shell_words_split_at_operators, ShellWord, RESHELL_COMMANDS,
};
use super::wrapper_state::{WrapperState, WrapperStep};
use crate::filter::{classify_sudo_option, SudoOption};

/// Ergebnis der Wort-Prüfung auf `sftp-server`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WordCheck {
    Found,
    /// Not assessable: nested deeper than the walk goes, more distinct
    /// doubtful descriptor words than it reads, or the work budget is used
    /// up — escalate fail-safe.
    NotAssessable,
    Clean,
}

/// Programme, hinter denen das nächste Nicht-Options-Wort ausgeführt wird.
const COMMAND_PREFIXES: &[&str] = &[
    "sudo", "doas", "env", "nice", "nohup", "time", "command", "exec", "timeout", "setsid",
    "stdbuf", "ionice", "chroot", "flock", "busybox", "xargs", "runuser", "su", "watch", "strace",
    "ltrace", "script", "builtin",
];

/// Quote-aware counterpart of the red pattern (Issue #1232): `true` when
/// `command` starts `sftp-server` at the command position behind wrappers,
/// env assignments and (quoted) option arguments, or inside the code string
/// of a re-shell (`su root -c "…"`). Bare mentions stay `false`.
pub(super) fn quoted_sftp_server_invocation(command: &str) -> bool {
    strict_word_check(command) == WordCheck::Found
}

/// The word check that counts only hits the red pattern would also count
/// (command position, or nested code of a re-shell).
pub(super) fn strict_word_check(command: &str) -> WordCheck {
    word_check_mode(command, 0, true, &mut WorkBudget::new())
}

/// Broad variant: also counts a bare `sftp-server` word anywhere in a
/// command that also contains a re-shell word.
pub(super) fn sftp_server_word_check(command: &str) -> WordCheck {
    word_check_mode(command, 0, false, &mut WorkBudget::new())
}

/// Most distinct doubtful descriptor words read independently (2^n walks).
const MAX_DOUBTFUL_WORDS: usize = 6;

/// Most work of one word check, in bytes of words read. A command at the
/// length limit with every doubtful word at one level stays below it.
const MAX_WALK_WORK: usize = 2_000_000;

/// The work left for one word check, shared by every reading and every
/// nesting level.
struct WorkBudget(usize);

impl WorkBudget {
    fn new() -> Self {
        Self(MAX_WALK_WORK)
    }

    /// `false` once the budget does not cover `work`.
    fn take(&mut self, work: usize) -> bool {
        match self.0.checked_sub(work) {
            Some(left) => {
                self.0 = left;
                true
            }
            None => {
                self.0 = 0;
                false
            }
        }
    }
}

/// The words of one nesting level, split in one way.
struct Level {
    words: Vec<ShellWord>,
    lower_texts: Vec<String>,
    has_reshell: bool,
}

impl Level {
    fn new(words: Vec<ShellWord>) -> Self {
        let lower_texts: Vec<String> = words.iter().map(|w| w.text.to_lowercase()).collect();
        Self {
            has_reshell: lower_texts
                .iter()
                .any(|text| RESHELL_COMMANDS.contains(&program_name(text))),
            words,
            lower_texts,
        }
    }

    /// The work of one reading of these words.
    fn work(&self) -> usize {
        self.words.iter().map(|w| w.text.len() + 1).sum()
    }
}

/// Results of the code strings of a level that a reading has entered: they do
/// not depend on the reading, so each is computed once.
type NestedResults = HashMap<String, WordCheck>;

/// `depth` is the nesting level of code strings already entered; beyond 3 the
/// result is [`WordCheck::NotAssessable`].
///
/// `strict`: only a hit the red pattern would also count (command position,
/// or nested code of a re-shell), not the broad "anywhere in a command that
/// also contains a re-shell word" hit.
fn word_check_mode(
    command: &str,
    depth: usize,
    strict: bool,
    budget: &mut WorkBudget,
) -> WordCheck {
    if depth > 3 || !budget.take(command.len()) {
        return WordCheck::NotAssessable;
    }
    // Original case (sudo options are case-sensitive); comparisons lowercase.
    let mut level = Level::new(shell_words(command));
    // A hit is a word, or a code string inside a word, that names the
    // program: without one there is nothing to find, however the words are
    // read.
    if !level
        .lower_texts
        .iter()
        .any(|text| text.contains("sftp-server"))
    {
        return WordCheck::Clean;
    }
    let mut nested = NestedResults::new();
    let mut result = WordCheck::Clean;
    // First reading: split at the `&`, `|` and `;` of redirection operators
    // too, and take every word as it stands. The word behind such an operator
    // may then start a command, also behind a keyword or launcher that the
    // walk does not know. It only adds hits.
    let mut split = Level::new(shell_words_split_at_operators(command));
    if !budget.take(split.work()) {
        return WordCheck::NotAssessable;
    }
    let as_they_stand = vec![false; split.words.len()];
    match walk_words(
        &mut split,
        &as_they_stand,
        &mut nested,
        depth,
        strict,
        budget,
    ) {
        WordCheck::Found => return WordCheck::Found,
        WordCheck::NotAssessable => result = WordCheck::NotAssessable,
        WordCheck::Clean => {}
    }
    // A number or `{name}` before a redirection is a descriptor in some
    // shells and an argument in others (`nice -n 10>f sftp-server` hands the
    // program name to `-n` only in the second reading), and each shell
    // decides every such word on its own (by its name, which shells accept
    // differently): walk every combination of readings of the distinct
    // doubtful words, a finding ends the walk. More distinct words than the
    // cap cannot be covered, so the command is not assessable.
    let mut distinct: Vec<(&str, bool)> = Vec::new();
    // Per word: the bit of `readings` that decides it, if it is doubtful.
    let mut bits: Vec<Option<usize>> = Vec::with_capacity(level.words.len());
    for word in &level.words {
        bits.push(word.doubtful_fd.then(|| {
            let key = (word.text.as_str(), word.quoted);
            distinct
                .iter()
                .position(|known| *known == key)
                .unwrap_or_else(|| {
                    distinct.push(key);
                    distinct.len() - 1
                })
        }));
        if distinct.len() > MAX_DOUBTFUL_WORDS {
            return WordCheck::NotAssessable;
        }
    }
    let readings_count = 1u32 << distinct.len();
    let work_per_reading = level.work();
    for readings in 0..readings_count {
        if !budget.take(work_per_reading) {
            return WordCheck::NotAssessable;
        }
        let skipped: Vec<bool> = level
            .words
            .iter()
            .zip(&bits)
            .map(|(word, bit)| word.redirection || bit.is_some_and(|bit| readings >> bit & 1 == 1))
            .collect();
        match walk_words(&mut level, &skipped, &mut nested, depth, strict, budget) {
            WordCheck::Found => return WordCheck::Found,
            WordCheck::NotAssessable => result = WordCheck::NotAssessable,
            WordCheck::Clean => {}
        }
    }
    result
}

/// The program a word names: the part behind the last `/`.
fn program_name(text: &str) -> &str {
    text.rsplit('/').next().unwrap_or("")
}

/// One reading of the words of a level (see [`word_check_mode`]):
/// `skipped_words[i]` says whether word `i` is read as a redirection word.
fn walk_words(
    level: &mut Level,
    skipped_words: &[bool],
    nested: &mut NestedResults,
    depth: usize,
    strict: bool,
    budget: &mut WorkBudget,
) -> WordCheck {
    let Level {
        words,
        lower_texts,
        has_reshell,
    } = level;
    let has_reshell = *has_reshell;
    let mut at_command_position = true;
    // `Some(program)` while the options of a `sudo`/`doas` at the command
    // position are being skipped.
    let mut in_sudo_options: Option<&'static str> = None;
    let mut skip_argument = false;
    // A re-shell seen in the current pipeline stage (Issue #1285).
    let mut stage_reshell = false;
    // Same for other wrappers (`timeout 5m`, `nice -n 10`, Issue #1230).
    let mut in_wrapper: Option<WrapperState> = None;
    for (idx, (word, text)) in words.iter().zip(lower_texts.iter()).enumerate() {
        if word.stage_start {
            stage_reshell = false;
            at_command_position = true;
            in_sudo_options = None;
            in_wrapper = None;
            skip_argument = false;
        }
        // The shell removes redirection words before it runs the program
        // (`true &>/dev/null >/dev/null sftp-server`), so one between the
        // prefix words and the program must not end the command position.
        // The word behind `&>` is both a redirection target (bash) and the
        // start of a new stage (dash), so it is still looked at below.
        // Such a word is still looked at for the program name and for code
        // it hands to a shell (`sh <<< "sftp-server"`); only its effect on
        // the command position is skipped.
        let is_redirection = skipped_words[idx];
        let skipped = is_redirection && !word.stage_start;
        if at_command_position && !skipped {
            if let Some(state) = in_wrapper.as_mut() {
                match state.step(&word.text, &mut skip_argument) {
                    WrapperStep::Skip => continue,
                    WrapperStep::Command => in_wrapper = None,
                }
            }
            if let Some(program) = in_sudo_options {
                if skip_argument {
                    // The argument of a sudo option (`-p 'sftp-server'`) is
                    // not a command.
                    skip_argument = false;
                    continue;
                }
                if word.text.starts_with('-') {
                    match classify_sudo_option(program, &word.text) {
                        SudoOption::EndOfOptions => in_sudo_options = None,
                        SudoOption::Complete => {}
                        SudoOption::TakesNext => skip_argument = true,
                    }
                    continue;
                }
                in_sudo_options = None;
            }
        }
        let word_name = program_name(text);
        // Issue #1285: the single word after a re-shell's `-c` is a code
        // string even without whitespace (`su root -c "sftp-server"`).
        let after_reshell_c = strict
            && stage_reshell
            && idx > 0
            && lower_texts[idx - 1] == "-c"
            && !words[idx].stage_start;
        if word_name == "sftp-server" && after_reshell_c {
            return WordCheck::Found;
        }
        if RESHELL_COMMANDS.contains(&word_name) {
            stage_reshell = true;
        }
        if word_name == "sftp-server" && (at_command_position || (has_reshell && !strict)) {
            return WordCheck::Found;
        }
        if text.contains(char::is_whitespace)
            && text.contains("sftp-server")
            && (!strict || has_reshell)
        {
            let inner = *nested
                .entry(text.clone())
                .or_insert_with(|| word_check_mode(text, depth + 1, strict, budget));
            if inner != WordCheck::Clean {
                return inner;
            }
        }
        if at_command_position && !skipped {
            if word_name == "sudo" || word_name == "doas" {
                in_sudo_options = Some(if word_name == "sudo" { "sudo" } else { "doas" });
            }
            let is_prefix = COMMAND_PREFIXES.contains(&word_name)
                || RESHELL_COMMANDS.contains(&word_name)
                || text.starts_with('-')
                || is_env_assignment(text)
                || text
                    .chars()
                    .all(|c| c.is_ascii_digit() || c == '.' || c == 's');
            if let Some(state) = WrapperState::new(word_name) {
                in_wrapper = Some(state);
            }
            at_command_position = is_prefix;
        }
        if is_redirection && word.stage_start {
            // Dash reading of `&>f`: `f` is a redirection target, the
            // command position of the new stage is still ahead.
            at_command_position = true;
            in_sudo_options = None;
            in_wrapper = None;
        }
    }
    WordCheck::Clean
}

/// Test access to the word check alone (Issue #1208).
#[cfg(test)]
pub(super) fn sftp_server_word_check_for_tests(command: &str) -> &'static str {
    match sftp_server_word_check(command) {
        WordCheck::Found => "found",
        WordCheck::NotAssessable => "not assessable",
        WordCheck::Clean => "clean",
    }
}

/// `NAME=wert` vor einem Kommando.
fn is_env_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty()
            && name
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}
