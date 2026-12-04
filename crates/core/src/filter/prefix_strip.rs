//! Stripping `sudo`/`doas`, wrapper and assignment prefixes off a command
//! (Issue #1208), for `parser::resolve_effective_command`.

use super::parser::{
    is_var_assignment, normalize_whitespace, resolve_effective_command, strip_substitutions_with,
    PASSTHROUGH_WRAPPERS, WRAPPERS_WITH_ONE_POSITIONAL_ARG,
};
use super::prefix_words::{normalize_blanks, prefix_words, PrefixWord};
use super::{
    classify_env_option, env_split_string, has_splitting_expansion, is_argument_assignment,
    EnvOption, Strip, SudoOption,
};
use std::collections::VecDeque;

/// How many readings [`strip_prefix_readings`] returns at most.
const MAX_READINGS: usize = 8;

/// Stands for a removed substitution in [`resolve_segment_command`]; a
/// private-use character, so it cannot clash with a real word.
pub(super) const SUBSTITUTION_WORD: &str = "\u{E000}";

/// [`resolve_effective_command`] of a raw segment. While wrappers are
/// stripped, each substitution stays part of its word, so in
/// `sudo -D $(…) rm` it is the option value and `rm` stays the command.
/// Afterwards substitutions are removed as in `parser::strip_substitutions`;
/// one at the start of a word in front of the command (`$(…)sudo rm`) is
/// dropped, as removing it would.
pub(super) fn resolve_segment_command(raw_segment: &str) -> String {
    let (literal, _) = strip_substitutions_with(raw_segment, SUBSTITUTION_WORD);
    let resolved = resolve_effective_command(&normalize_whitespace(&literal));
    normalize_whitespace(&resolved.replace(SUBSTITUTION_WORD, " "))
}

/// `normalized` without its `sudo`/`doas`, wrapper and assignment prefixes,
/// stripped one after the other until none is left. The words are read once
/// (`prefix_words`, also where a quote is not closed) and the prefixes
/// stripped by word, so a long chain (`env env … rm '`) takes linear time.
pub(super) fn strip_prefixes(normalized: &str) -> String {
    let words = prefix_words(normalized);
    let mut readings = Readings::new(normalized, &words, 0);
    let end = readings.command_start(0, None);
    readings.rest(end)
}

/// Like [`strip_prefixes`], the main reading first, followed by the readings
/// in which option words with an expansion (`sudo -"$X" /tmp reboot`,
/// `sudo $OPT …`, `sudo -k{,D} …`) or an ambiguous abbreviated option take a
/// value where the main reading takes none, or the other way round. Which
/// they do depends on the value of the expansion, so each reading is a
/// command the shell may run.
pub(super) fn strip_prefix_readings(normalized: &str) -> Vec<String> {
    let words = prefix_words(normalized);
    let (main, others, _) = prefix_ends(normalized, &words);
    let readings = Readings::new(normalized, &words, 0);
    std::iter::once(main)
        .chain(others)
        .map(|end| readings.rest(end))
        .collect()
}

/// Whether an option word of a `sudo`/`doas` or wrapper prefix of
/// `normalized` contains an expansion, so the command behind it cannot be
/// told for sure (see [`strip_prefix_readings`]).
pub(super) fn prefix_option_expands(normalized: &str) -> bool {
    let words = prefix_words(normalized);
    prefix_ends(normalized, &words).2
}

/// The word of the prefixes of `normalized` that may become other words,
/// the command among them: an `env`/`sudo` assignment whose expansion may
/// split (`env A=$x cmd`), or an `env -S` value with escapes. `None` if
/// there is none.
pub(super) fn unknown_prefix_word(normalized: &str) -> Option<String> {
    let words = prefix_words(normalized);
    let mut readings = Readings::new(normalized, &words, 0);
    readings.command_start(0, None);
    readings.unknown
}

/// Where the command starts after the prefixes: at a word of the command,
/// or, after `env -S`, in the text the split value gives.
#[derive(Clone, PartialEq, Eq)]
enum End {
    At(usize),
    Text(String),
}

/// The end of the main reading, up to `MAX_READINGS - 1` further ones, and
/// whether an option word has an expansion.
fn prefix_ends(cmd: &str, words: &[PrefixWord]) -> (End, Vec<End>, bool) {
    let mut readings = Readings::new(cmd, words, MAX_READINGS - 1);
    let main = readings.command_start(0, None);
    let mut others = Vec::new();
    while let Some((i, head)) = readings.pending.pop_front() {
        let end = readings.command_start(i, Some(&head));
        if end != main && !others.contains(&end) {
            others.push(end);
        }
    }
    for text in std::mem::take(&mut readings.split_readings) {
        let end = End::Text(text);
        if end != main && !others.contains(&end) {
            others.push(end);
        }
    }
    (main, others, readings.expands)
}

/// What the word a prefix may start at is.
enum Prefix {
    /// An assignment or a command substitution: one word.
    Word,
    /// `sudo`/`doas` or a wrapper (lower-cased basename), with options.
    Command(String),
}

/// Walks the prefixes of a command. Each option word with an expansion adds
/// its other readings to `pending` (where the options of `head` go on), as
/// long as `budget` lasts.
struct Readings<'a> {
    cmd: &'a str,
    words: &'a [PrefixWord],
    pending: VecDeque<(usize, String)>,
    budget: usize,
    expands: bool,
    unknown: Option<String>,
    /// Further readings of the text an `env -S` value gives.
    split_readings: Vec<String>,
}

impl<'a> Readings<'a> {
    fn new(cmd: &'a str, words: &'a [PrefixWord], budget: usize) -> Self {
        Self {
            cmd,
            words,
            pending: VecDeque::new(),
            budget,
            expands: false,
            unknown: None,
            split_readings: Vec::new(),
        }
    }

    /// The text of the command from `end` on; `cmd` itself when no prefix
    /// was stripped.
    fn rest(&self, end: End) -> String {
        match end {
            End::At(0) => self.cmd.to_string(),
            End::At(i) => self.words.get(i).map_or_else(String::new, |word| {
                normalize_blanks(&self.cmd[word.start..])
            }),
            End::Text(text) => text,
        }
    }

    /// Adds a further reading in which the options of `head` go on at word
    /// `i`, while the budget lasts.
    fn branch(&mut self, i: usize, head: &str) {
        if self.budget > 0 {
            self.budget -= 1;
            self.pending
                .push_back((i.min(self.words.len()), head.to_string()));
        }
    }

    /// Where the command starts, from word `i` on; with `head`, `i` is
    /// within the options of that prefix.
    fn command_start(&mut self, mut i: usize, head: Option<&str>) -> End {
        if let Some(head) = head {
            match self.options_end(i, head) {
                End::At(end) => i = end,
                text => return text,
            }
        }
        while let Some(prefix) = self.prefix_at(i) {
            i += 1;
            if let Prefix::Command(head) = prefix {
                match self.options_end(i, &head) {
                    End::At(end) => i = end,
                    text => return text,
                }
            }
        }
        End::At(i)
    }

    fn prefix_at(&self, i: usize) -> Option<Prefix> {
        let first = self.words.get(i)?;
        // A command substitution as the whole first word (`$(true) sudo …`)
        // is dropped like an assignment, as the substitution-free view of
        // the segment drops it; so is one in front of the word.
        let raw_head = &self.cmd[first.start..first.end];
        let is_substitution = (raw_head.starts_with("$(") && raw_head.ends_with(')'))
            || (raw_head.len() > 1 && raw_head.starts_with('`') && raw_head.ends_with('`'));
        let head = first.text.trim_start_matches(SUBSTITUTION_WORD);
        if is_var_assignment(raw_head) || is_substitution || head.is_empty() {
            return Some(Prefix::Word);
        }
        // Issue #13: wrappers are recognised by their lower-cased basename,
        // so `/usr/bin/env rm`, `SUDO rm` or `Env rm` (case-insensitive file
        // systems) are unwrapped like `env rm`. The result only feeds Deny/
        // Confirm rules, the hard blacklist and the risk classifier (never an
        // Allow rule, see `engine::evaluate_rules_explained`), so recognising
        // more wrappers can only escalate.
        let head = head.rsplit('/').next().unwrap_or(head).to_ascii_lowercase();
        (head == "sudo" || head == "doas" || PASSTHROUGH_WRAPPERS.contains(&head.as_str()))
            .then_some(Prefix::Command(head))
    }

    /// Where the options of the prefix `head` that start at word `i` end,
    /// with its positional argument, in the main reading. An option word
    /// with an expansion is read as an option that takes a value or not,
    /// and a word that starts with one (`$OPT`) also as such an option.
    /// `env` and `sudo` take every argument with a `=` as an assignment,
    /// `env` after its options, `sudo` also between them (not after `--`).
    fn options_end(&mut self, mut i: usize, head: &str) -> End {
        let len = self.words.len();
        let mut assignments = head == "env" || head == "sudo";
        let mut options = true;
        while let Some(word) = self.words.get(i) {
            // A substitution in front of an option (`$(…)-D`) may expand to
            // nothing; read the rest as the option.
            let text = word.text.trim_start_matches(SUBSTITUTION_WORD);
            let raw = &self.cmd[word.start..word.end];
            let is_option = options && text.starts_with('-');
            if !is_option && assignments && is_argument_assignment(head, text) {
                i += 1;
                options &= head == "sudo";
                if has_splitting_expansion(raw) {
                    self.unknown.get_or_insert_with(|| raw.to_string());
                }
                continue;
            }
            let takes = is_option && takes_value(head, text);
            if option_may_change(self.cmd, word) || (is_option && ambiguous(head, text)) {
                self.expands |= option_may_change(self.cmd, word);
                if is_option {
                    self.branch(i + 1 + usize::from(!takes), head);
                } else {
                    self.branch(i + 1, head);
                    self.branch(i + 2, head);
                }
            }
            if !is_option {
                break;
            }
            i += 1;
            if head == "env" {
                if let EnvOption::SplitString(attached) = classify_env_option(text) {
                    return self.env_split(i, attached);
                }
            }
            match classify(head, text) {
                SudoOption::EndOfOptions => {
                    options = false;
                    assignments &= head == "env";
                }
                SudoOption::Complete => {}
                SudoOption::TakesNext => i = (i + 1).min(len),
            }
        }
        if WRAPPERS_WITH_ONE_POSITIONAL_ARG.contains(&head) && i < len {
            i += 1;
        }
        End::At(i)
    }

    /// `env -S VALUE REST…` after the option word, with the value attached
    /// or the word at `i`: the split value takes the option's place, and the
    /// prefixes of the resulting text are stripped in turn.
    fn env_split(&mut self, i: usize, attached: Option<String>) -> End {
        let next = i + usize::from(attached.is_none());
        let value = attached
            .or_else(|| self.words.get(i).map(|word| word.text.clone()))
            .unwrap_or_default();
        let rest = self
            .words
            .get(next)
            .map_or("", |word| &self.cmd[word.start..]);
        let text = match env_split_string(&value, rest) {
            Strip::Rest(text) => text,
            Strip::Expanding { word, rest } => {
                self.unknown.get_or_insert(word);
                rest
            }
        };
        // Read like the command itself, with its readings and findings.
        let words = prefix_words(&text);
        let mut inner = Readings::new(&text, &words, self.budget);
        let main = inner.command_start(0, None);
        while let Some((i, head)) = inner.pending.pop_front() {
            let end = inner.command_start(i, Some(&head));
            let reading = inner.rest(end);
            self.split_readings.push(reading);
        }
        self.budget = inner.budget;
        self.expands |= inner.expands;
        if let Some(word) = inner.unknown.take() {
            self.unknown.get_or_insert(word);
        }
        self.split_readings.append(&mut inner.split_readings);
        End::Text(inner.rest(main))
    }
}

/// Whether the shell may turn `word` into another option, or into one at
/// all: an option word with an expansion in it (`-"$X"`, `-k$X`, `-k{,D}`,
/// `-*`), or a word that starts with one (`$OPT`, `"$(…)"`, `*`).
/// `FOO=$x` stays what it is.
fn option_may_change(cmd: &str, word: &PrefixWord) -> bool {
    let raw = cmd[word.start..word.end].trim_start_matches('"');
    word.expands
        && (word.text.starts_with('-')
            || raw.starts_with(['$', '`', '*', '?', '[', '{'])
            || raw.starts_with(SUBSTITUTION_WORD))
}

/// How the option `flag` of the prefix `head` continues. Issue #1208: the
/// same option tables as the `sftp-server` word check in `crate::risk`.
fn classify(head: &str, flag: &str) -> SudoOption {
    match head {
        "sudo" | "doas" => super::classify_sudo_option(head, flag),
        "env" => match classify_env_option(flag) {
            EnvOption::Plain(option) => option,
            EnvOption::SplitString(_) => SudoOption::TakesNext,
        },
        _ if super::wrapper_option_takes_value(head, flag) => SudoOption::TakesNext,
        _ => SudoOption::Complete,
    }
}

/// Whether the option `flag` of the prefix `head` takes the next word as its
/// value.
fn takes_value(head: &str, flag: &str) -> bool {
    classify(head, flag) == SudoOption::TakesNext
}

/// Whether `flag` is an abbreviated long option of `sudo` that matches
/// options with and without a value: `sudo` refuses it, and it is read both
/// ways.
fn ambiguous(head: &str, flag: &str) -> bool {
    head == "sudo" && super::wrapper_options::sudo_long_option_is_ambiguous(flag)
}

/// One prefix stripped and the rest read again: the reference that
/// [`strip_prefixes`] is tested against.
#[cfg(test)]
pub(super) fn strip_one_elevation_wrapper_or_assignment(cmd: &str) -> String {
    let words = prefix_words(cmd);
    let mut readings = Readings::new(cmd, &words, 0);
    let end = match readings.prefix_at(0) {
        Some(Prefix::Word) => End::At(1),
        Some(Prefix::Command(head)) => readings.options_end(1, &head),
        None => End::At(0),
    };
    readings.rest(end)
}
