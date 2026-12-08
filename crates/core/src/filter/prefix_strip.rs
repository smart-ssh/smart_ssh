//! Stripping `sudo`/`doas`, wrapper and assignment prefixes off a command
//! (Issue #1208), for `parser::resolve_effective_command`.

use super::parser::{
    is_var_assignment, normalize_whitespace, resolve_effective_command, strip_substitutions_with,
};
use super::prefix_words::{has_expansion, normalize_blanks, prefix_words, PrefixWord};
use super::wrapper_options::{
    classify_option, passthrough_option_table, OptionWord, PASSTHROUGH_WRAPPERS,
    WRAPPERS_WITH_ONE_POSITIONAL_ARG,
};
use super::wrapper_tables::{extra_values, long_value_attached_only};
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
    read_prefixes(normalized, 0).main
}

/// Like [`strip_prefixes`], the main reading first, followed by the readings
/// in which option words with an expansion (`sudo -"$X" /tmp reboot`,
/// `sudo $OPT …`, `sudo -k{,D} …`) or an ambiguous abbreviated option take a
/// value where the main reading takes none, or the other way round. Which
/// they do depends on the value of the expansion, so each reading is a
/// command the shell may run.
pub(super) fn strip_prefix_readings(normalized: &str) -> Vec<String> {
    let prefixes = read_prefixes(normalized, MAX_READINGS - 1);
    std::iter::once(prefixes.main)
        .chain(prefixes.others)
        .collect()
}

/// Whether an option word of a `sudo`/`doas` or wrapper prefix of
/// `normalized` contains an expansion, so the command behind it cannot be
/// told for sure (see [`strip_prefix_readings`]).
pub(super) fn prefix_option_expands(normalized: &str) -> bool {
    read_prefixes(normalized, MAX_READINGS - 1).expands
}

/// The word of the prefixes of `normalized` that may become other words,
/// the command among them: an `env`/`sudo` assignment whose expansion may
/// split (`env A=$x cmd`), an `env -S` value with escapes, or the text
/// behind more than `MAX_SPLITS` `env -S` values in a row. `None` if there
/// is none.
pub(super) fn unknown_prefix_word(normalized: &str) -> Option<String> {
    read_prefixes(normalized, 0).unknown
}

/// How many `env -S` values in a row are split and read again; the command
/// behind more of them counts as unknown.
const MAX_SPLITS: usize = 16;

/// Where the command starts after the prefixes: at a word of the command,
/// or, after `env -S`, in the text the split value gives (its prefixes not
/// stripped yet), or a command text of its own that `command_runners` reads
/// (a wrapper with a command string, `sudo -i` without a command).
#[derive(Clone, PartialEq, Eq)]
enum End {
    At(usize),
    Split(String),
    Command(String),
}

/// The prefixes of a command as [`read_prefixes`] reads them.
struct Prefixes {
    /// The command in the main reading.
    main: String,
    /// The command in up to `MAX_READINGS - 1` further readings.
    others: Vec<String>,
    /// Whether an option word has an expansion.
    expands: bool,
    /// See [`unknown_prefix_word`].
    unknown: Option<String>,
}

/// Reads the prefixes of `normalized`, with up to `budget` further
/// readings. The text an `env -S` value gives is queued and read like the
/// command itself, in a loop, not nested, at most `MAX_SPLITS` values deep;
/// all readings share the one budget.
fn read_prefixes(normalized: &str, mut budget: usize) -> Prefixes {
    let mut prefixes = Prefixes {
        main: String::new(),
        others: Vec::new(),
        expands: false,
        unknown: None,
    };
    let mut queue = VecDeque::from([(normalized.to_string(), 0, true)]);
    while let Some((text, splits, is_main)) = queue.pop_front() {
        let words = prefix_words(&text);
        let mut readings = Readings::new(&text, &words, budget);
        let mut ends = vec![(readings.command_start(0, None), is_main)];
        while let Some((i, head)) = readings.pending.pop_front() {
            ends.push((readings.command_start(i, Some(&head)), false));
        }
        budget = readings.budget;
        prefixes.expands |= readings.expands;
        if let Some(word) = readings.unknown.take() {
            prefixes.unknown.get_or_insert(word);
        }
        for (end, is_main) in ends {
            if let End::Split(split) = &end {
                if splits < MAX_SPLITS {
                    queue.push_back((split.clone(), splits + 1, is_main));
                    continue;
                }
                prefixes.unknown.get_or_insert_with(|| split.clone());
            }
            let reading = match end {
                // Past the cap the command is unknown; for Deny rules and the
                // blacklist it is still read, on a stream of words.
                End::Split(split) => {
                    let mut stream = WordStream::new(&split);
                    let main = stream.command(&mut budget);
                    while let Some(mut branch) = stream.branches.pop() {
                        let reading = branch.command(&mut budget);
                        stream.branches.append(&mut branch.branches);
                        if !prefixes.others.contains(&reading) {
                            prefixes.others.push(reading);
                        }
                    }
                    main
                }
                end => readings.rest(end),
            };
            if is_main {
                prefixes.main = reading;
            } else if !prefixes.others.contains(&reading) {
                prefixes.others.push(reading);
            }
        }
    }
    let main = prefixes.main.clone();
    prefixes.others.retain(|reading| *reading != main);
    prefixes
}

/// The words of a command read as one stream, the way the prefixes see
/// them: an `env -S` value is split and its words take its place in front
/// of the remaining ones, as `env` does it. Each value is read once, so a
/// long chain of them takes linear time.
#[derive(Clone)]
struct WordStream {
    /// The words still to read, the next one last: text and whether it
    /// has an expansion.
    words: Vec<(String, bool)>,
    /// The prefix whose options are being read: name, whether it takes
    /// assignments, whether options may still follow.
    head: Option<(String, bool, bool)>,
    /// Further readings, as for [`Readings::branch`].
    branches: Vec<WordStream>,
    /// How many more bytes of split values may be read as words.
    lex_budget: usize,
}

impl WordStream {
    fn new(text: &str) -> Self {
        let mut stream = Self {
            words: Vec::new(),
            head: None,
            branches: Vec::new(),
            lex_budget: 2 * text.len(),
        };
        stream.push_text(text);
        stream
    }

    /// Puts the words `env -S VALUE` runs with in front of the stream, and
    /// whether it could. A value without blanks, quotes, escapes or a
    /// leading `#` is one word as it is, as `prefix_words` would read it;
    /// any other is read with `prefix_words`, within `lex_budget`. So a
    /// chain of values glued into one word (`-S-S-S…`) takes linear time.
    fn push_split(&mut self, value: String) -> bool {
        if !value.contains([' ', '\t', '\n', '\'', '"', '\\']) && !value.starts_with('#') {
            // `env -S ''` adds no word.
            if !value.is_empty() {
                let expands = has_expansion(&value);
                self.words.push((value, expands));
            }
            self.words.push(("env".to_string(), false));
            return true;
        }
        if value.len() > self.lex_budget {
            self.words.push((value, true));
            return false;
        }
        self.lex_budget -= value.len();
        // The split text starts with `env` again.
        let (Strip::Rest(split) | Strip::Expanding { rest: split, .. }) =
            env_split_string(&value, "");
        self.push_text(&split);
        true
    }

    fn push_text(&mut self, text: &str) {
        let words = prefix_words(text);
        self.words.extend(
            words
                .into_iter()
                .rev()
                .map(|word| (word.text, word.expands)),
        );
    }

    /// A further reading in which the next `skip` words are dropped and the
    /// options of the current prefix go on, while `budget` lasts.
    fn branch(&mut self, skip: usize, budget: &mut usize) {
        if *budget > 0 {
            *budget -= 1;
            let mut other = Self {
                words: self.words.clone(),
                head: self.head.clone(),
                branches: Vec::new(),
                lex_budget: self.lex_budget,
            };
            other.words.truncate(other.words.len().saturating_sub(skip));
            self.branches.push(other);
        }
    }

    /// The command behind the prefixes, as [`Readings::command_start`]
    /// finds it in the main reading.
    fn command(&mut self, budget: &mut usize) -> String {
        loop {
            let Some((head, mut assignments, mut options)) = self.head.take() else {
                let Some((first, expands)) = self.words.pop() else {
                    break;
                };
                let word = first.trim_start_matches(SUBSTITUTION_WORD);
                if word.is_empty() || is_var_assignment(word) {
                    continue;
                }
                let head = word.rsplit('/').next().unwrap_or(word).to_ascii_lowercase();
                if !(head == "sudo"
                    || head == "doas"
                    || PASSTHROUGH_WRAPPERS.contains(&head.as_str()))
                {
                    self.words.push((first, expands));
                    break;
                }
                let assignments = head == "env" || head == "sudo";
                self.head = Some((head, assignments, true));
                continue;
            };
            while let Some((word, expands)) = self.words.last().cloned() {
                let text = word.trim_start_matches(SUBSTITUTION_WORD);
                let is_option = options && text.starts_with('-');
                if is_option && head == "env" && !expands {
                    if let Some(value) = glued_split_value(text) {
                        // `env -S-S…VALUE` runs as `env VALUE`.
                        let value = value.to_string();
                        self.words.pop();
                        if !value.is_empty() {
                            self.words.push((value, false));
                        }
                        (assignments, options) = (true, true);
                        continue;
                    }
                }
                if !is_option && assignments && is_argument_assignment(&head, text) {
                    self.words.pop();
                    options &= head == "sudo";
                    continue;
                }
                let takes = is_option && takes_value(&head, text);
                let may_change = expands
                    && (is_option
                        || text.starts_with(['$', '`', '*', '?', '[', '{'])
                        || text.starts_with(SUBSTITUTION_WORD));
                if may_change || (is_option && ambiguous(&head, text)) {
                    self.head = Some((head.clone(), assignments, options));
                    if is_option {
                        self.branch(1 + usize::from(!takes), budget);
                    } else {
                        self.branch(1, budget);
                        self.branch(2, budget);
                    }
                    self.head = None;
                }
                if !is_option {
                    break;
                }
                self.words.pop();
                if head == "env" {
                    if let EnvOption::SplitString(attached) = classify_env_option(text) {
                        let value = attached
                            .or_else(|| self.words.pop().map(|(word, _)| word))
                            .unwrap_or_default();
                        if !self.push_split(value) {
                            // Past the budget the rest stays as it is.
                            return self.text();
                        }
                        break;
                    }
                }
                match classify(&head, text) {
                    SudoOption::EndOfOptions => {
                        options = false;
                        assignments &= head == "env";
                    }
                    SudoOption::Complete => {}
                    SudoOption::TakesNext => {
                        for _ in 0..=extra_values(&head, text) {
                            self.words.pop();
                        }
                    }
                }
            }
            if WRAPPERS_WITH_ONE_POSITIONAL_ARG.contains(&head.as_str()) {
                self.words.pop();
            }
        }
        self.text()
    }

    /// The words still to read, as text.
    fn text(&self) -> String {
        let words = self.words.iter().rev().map(|(word, _)| word.as_str());
        words.collect::<Vec<_>>().join(" ")
    }
}

/// The value an `env` option word ends in when it starts a chain of `-S`
/// values glued into one word (`-S-S…-Scmd`, `-vS-iSFOO=1`): `env -SVALUE`
/// with a value without blanks, quotes, escapes, expansions or a leading
/// `#` runs as `env VALUE`, so the whole chain is read in one pass. `None`
/// if the word is no such option.
fn glued_split_value(word: &str) -> Option<&str> {
    if word.contains([' ', '\t', '\n', '\'', '"', '\\']) || has_expansion(word) {
        return None;
    }
    let mut found = None;
    let mut text = word;
    loop {
        let value = if let Some(long) = text.strip_prefix("--") {
            let Some(eq) = long.find('=') else { break };
            match classify_env_option(&text[..eq + 3]) {
                EnvOption::SplitString(_) => &long[eq + 1..],
                EnvOption::Plain(_) => break,
            }
        } else if let Some(letters) = text.strip_prefix('-') {
            let Some(pos) = letters.find(|c| "CLPSUau".contains(c)) else {
                break;
            };
            match letters[pos..].strip_prefix('S') {
                Some(value) if !value.is_empty() => value,
                _ => break,
            }
        } else {
            break;
        };
        if value.starts_with('#') {
            break;
        }
        found = Some(value);
        text = value;
    }
    found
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
            End::Split(text) | End::Command(text) => text,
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
        let mut login_shell = false;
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
            if is_option && super::command_runners::wrapper_code_option(head, text) {
                return self.code_runner(head, word.start);
            }
            login_shell |= is_option && super::command_runners::starts_shell(head, text);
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
                // `runuser USER -c CMD`, `script FILE -c CMD`: options may
                // also follow the operands.
                if let Some(start) = self.later_code_option(i, head) {
                    return self.code_runner(head, start);
                }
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
                SudoOption::TakesNext => i = (i + 1 + extra_values(head, text)).min(len),
            }
        }
        if login_shell && i >= len {
            // `sudo -i`/`sudo -s` without a command: a shell that reads its
            // commands from stdin, read by `command_runners`.
            return End::Command(format!("{head} -s"));
        }
        let shell_without_command = super::command_runners::SHELL_WITHOUT_COMMAND.contains(&head);
        if WRAPPERS_WITH_ONE_POSITIONAL_ARG.contains(&head) && i < len {
            i += 1;
            if shell_without_command && i >= len {
                return End::Command(format!("{head} -s"));
            }
            // `flock FILE -c CMD`
            if let Some(word) = self.words.get(i) {
                if super::command_runners::wrapper_code_option(head, &word.text) {
                    return self.code_runner(head, word.start);
                }
            }
        }
        if shell_without_command && i >= len && !WRAPPERS_WITH_ONE_POSITIONAL_ARG.contains(&head) {
            return End::Command(format!("{head} -s"));
        }
        End::At(i)
    }

    /// Where (byte) the words from `i` on start if a code option of the
    /// wrapper `head` follows among them and `head` reads its options after
    /// its operands: `runuser` (not with `-u USER`, which runs the words after
    /// it; after `--`, the words go to the user's shell, whose `-c` runs a
    /// command as well) and `script` (before `--`).
    fn later_code_option(&self, i: usize, head: &str) -> Option<usize> {
        let names_user = |word: &PrefixWord| super::command_runners::runuser_names_user(&word.text);
        if !matches!(head, "runuser" | "script")
            || (head == "runuser" && self.words[..i].iter().any(names_user))
        {
            return None;
        }
        let rest = self.words.get(i..)?;
        let mut options = true;
        for word in rest {
            if word.text == "--" {
                options = head == "runuser";
            } else if options && super::command_runners::wrapper_code_option(head, &word.text) {
                return rest.first().map(|word| word.start);
            }
        }
        None
    }

    /// The wrapper `head` with the option at byte `start` that gives it a
    /// command string, and the words after it: the wrapper runs that string,
    /// so it stays the command, read by `command_runners`.
    fn code_runner(&self, head: &str, start: usize) -> End {
        End::Command(format!("{head} {}", normalize_blanks(&self.cmd[start..])))
    }

    /// `env -S VALUE REST…` after the option word, with the value attached
    /// or the word at `i`: the split value takes the option's place, and
    /// [`read_prefixes`] reads the resulting text again.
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
        End::Split(text)
    }
}

/// Whether the shell may turn `word` into another option, or into one at
/// all: an option word with an expansion in it (`-"$X"`, `-k$X`, `-k{,D}`,
/// `-*`), or a word that starts with one (`$OPT`, `"$(…)"`, `*`).
/// `FOO=$x` stays what it is.
pub(super) fn option_may_change(cmd: &str, word: &PrefixWord) -> bool {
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
        _ => match passthrough_option_table(head).map(|table| classify_option(table, flag)) {
            Some(OptionWord::EndOfOptions) => SudoOption::EndOfOptions,
            Some(OptionWord::TakesNext) => SudoOption::TakesNext,
            Some(OptionWord::Complete | OptionWord::Unknown) => SudoOption::Complete,
            None if super::wrapper_option_takes_value(head, flag) => SudoOption::TakesNext,
            None => SudoOption::Complete,
        },
    }
}

/// Whether the option `flag` of the prefix `head` takes the next word as its
/// value.
fn takes_value(head: &str, flag: &str) -> bool {
    classify(head, flag) == SudoOption::TakesNext
}

/// Whether `flag` is an abbreviated long option of `sudo` that matches
/// options with and without a value (`sudo` refuses it), or an option of a
/// wrapper read by a table that is not in it: it is read both ways.
fn ambiguous(head: &str, flag: &str) -> bool {
    (head == "sudo" && super::wrapper_options::sudo_long_option_is_ambiguous(flag))
        || (passthrough_option_table(head)
            .is_some_and(|table| classify_option(table, flag) == OptionWord::Unknown)
            && !long_value_attached_only(head, flag))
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
