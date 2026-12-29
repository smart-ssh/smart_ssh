//! Programs that run a command line they get as arguments: `watch`, `su -c`,
//! `find -exec`, `ssh host …`, `tmux`, `screen`, `parallel`, `cmd /C`,
//! `powershell -Command` and others. The command line each of them runs is
//! evaluated like a command of its own, so Deny rules, the hard blacklist and
//! the risk rating see it as they see the bare command. Where it cannot be
//! told for sure (an unknown option, keys sent to a session, commands read
//! from stdin, another shell's syntax), the call needs at least `Confirm`.
//!
//! Wrappers that run their arguments directly and only have options in front
//! (`env`, `timeout`, `systemd-run`, …) are stripped as prefixes instead
//! (`prefix_strip`); this module reads the forms that are left after that.

mod git;
mod languages;
mod parallel;
mod remote;
mod sessions;

use super::engine::FILTER_NO_RULE_MATCHED;
use super::parser::{normalize_whitespace, resolve_effective_command, strip_substitutions};
use super::prefix_strip::option_may_change;
use super::prefix_words::{prefix_words, PrefixWord};
use super::types::{Decision, EvaluationTrace};
use super::wrapper_options::{
    classify_option, passthrough_option_table, sudo_long_option_may_be, OptionTable, OptionWord,
};

/// The programs this module reads (lower-cased basenames, without `.exe`).
pub(crate) const COMMAND_RUNNERS: &[&str] = &[
    "sudo",
    "doas",
    "watch",
    "su",
    "runuser",
    "flock",
    "script",
    "find",
    "at",
    "batch",
    "parallel",
    "cmd",
    "powershell",
    "pwsh",
    "tmux",
    "screen",
    "ssh",
    "mosh",
    "pdsh",
    "kubectl",
    "docker",
    "podman",
    "docker-compose",
    "podman-compose",
    "machinectl",
    "ansible",
    "sg",
    "git",
    "awk",
    "gawk",
    "mawk",
    "nawk",
    "lua",
    "luajit",
    "rscript",
    "osascript",
];

/// Why the command line of a call needs at least `Confirm`.
pub(crate) const UNSURE_OPTIONS: &str =
    "Optionen eines Programms, das ein weiteres Kommando ausführt (watch, ssh, \
     find -exec, ...), ließen sich nicht sicher auswerten";
const READS_STDIN: &str =
    "Programm liest die auszuführenden Kommandos von der Standardeingabe oder aus einer \
     Datei, ihr Inhalt ist nicht prüfbar";
const SENDS_KEYS: &str = "tmux/screen schickt Tastatureingaben an eine Sitzung; was dort \
                          ausgeführt wird, ist nicht sicher prüfbar";
const FOREIGN_SYNTAX: &str =
    "cmd/PowerShell-Kommandozeile folgt eigenen Regeln und ist nicht sicher zerlegbar";
const NEEDS_OWN_RULE: &str = "git startet wegen einer Option, einer Einstellung oder eines \
                              Remote-Helfers ein Programm, für das keine Regel gilt";
const ENCODED: &str = "PowerShell-Code ist kodiert übergeben (-EncodedCommand) und nicht \
                       sicher prüfbar";

/// What the runners among a segment's forms run.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct RunnerCommands {
    /// Each command line a runner runs, to be evaluated as a command.
    pub(crate) codes: Vec<String>,
    /// Why the call needs at least `Confirm`, if it does.
    pub(crate) unsure: Vec<&'static str>,
    /// The keys ([`code_key`]) of the codes that need a rule of their own.
    own_rule: Vec<String>,
}

impl RunnerCommands {
    /// Why the call needs at least `Confirm`, once its codes were evaluated
    /// (`traces`, one per code): the reasons in `unsure`, and a code without
    /// the rule of its own it needs. A program git starts because of an option,
    /// a setting or a remote helper is not what a rule for `git pull *`
    /// names, so no rule matching that program stays a `Confirm` here. A
    /// code left out as reachable has no trace and counts as unmatched.
    pub(super) fn confirm_reasons(&self, traces: &[EvaluationTrace]) -> Vec<&'static str> {
        let evaluated = self.codes.iter().zip(traces);
        let matched: Vec<String> = evaluated
            .filter(|(_, trace)| {
                !matches!(&trace.decision, Decision::Confirm { code, .. }
                    if code == FILTER_NO_RULE_MATCHED)
            })
            .map(|(code, _)| code_key(code))
            .collect();
        let covered = |key: &String| matched.contains(key);
        let missing = !self.own_rule.iter().all(covered);
        let mut reasons = self.unsure.clone();
        reasons.extend(missing.then_some(NEEDS_OWN_RULE));
        reasons
    }
}

/// The commands the runners among `forms` (a segment's resolved forms, see
/// `parser::resolved_segment_forms`) run, each once. A command that another
/// one reaches by itself (`watch watch x` and `watch x`, which readings of
/// an option with an expansion give) is left out: evaluating it at every
/// level of such a chain would take exponential time.
pub(crate) fn runner_commands(forms: &[String]) -> RunnerCommands {
    let mut result = RunnerCommands::default();
    let mut keys: Vec<String> = Vec::new();
    for form in forms {
        let Some(found) = runner_commands_of(form) else {
            continue;
        };
        for reason in found.unsure {
            if !result.unsure.contains(&reason) {
                result.unsure.push(reason);
            }
        }
        for code in found.codes {
            if code.trim().is_empty() {
                continue;
            }
            // The form without substitutions gives the same code without
            // them; the one with them is kept, its evaluation reads both.
            let key = code_key(&code);
            if found.own_rule && !result.own_rule.contains(&key) {
                result.own_rule.push(key.clone());
            }
            match keys.iter().position(|known| *known == key) {
                Some(at) if code.len() > result.codes[at].len() => result.codes[at] = code,
                Some(_) => {}
                None => {
                    keys.push(key);
                    result.codes.push(code);
                }
            }
        }
    }
    if result.codes.len() > 1 {
        result.codes = without_reachable(std::mem::take(&mut result.codes));
    }
    result
}

fn code_key(code: &str) -> String {
    normalize_whitespace(&strip_substitutions(code).0)
}

/// How far [`without_reachable`] follows a chain. The readings of a
/// segment differ in at most this many words (`prefix_strip`), so the
/// command of one reading is at most this many levels below another's.
const MAX_CHAIN: usize = 8;

/// `codes` without those that another one runs by itself, through a chain
/// of single runner calls (main reading only, so the chain is linear).
fn without_reachable(codes: Vec<String>) -> Vec<String> {
    let mut by_length: Vec<&String> = codes.iter().collect();
    by_length.sort_by_key(|code| std::cmp::Reverse(code.len()));
    let mut reachable: Vec<String> = Vec::new();
    let mut dropped: Vec<&String> = Vec::new();
    for code in by_length {
        if reachable.contains(&code_key(code)) {
            dropped.push(code);
            continue;
        }
        let mut current = code.clone();
        for _ in 0..MAX_CHAIN {
            let resolved = resolve_effective_command(&normalize_whitespace(&current));
            match runner_commands_of(&resolved).map(|found| found.codes) {
                Some(inner) if inner.len() == 1 => {
                    current = inner.into_iter().next().unwrap_or_default();
                    reachable.push(code_key(&current));
                }
                _ => break,
            }
        }
    }
    let dropped: Vec<String> = dropped.into_iter().cloned().collect();
    codes
        .into_iter()
        .filter(|code| !dropped.contains(code))
        .collect()
}

/// The decision the evaluation `trace` of a command a runner runs adds to
/// the runner call. That command needs no Allow rule of its own, like the
/// command behind `env` or `timeout`: the rule that matches the call
/// decides what no rule of the command does. Everything else counts as it
/// is, a Deny or Confirm rule, the hard blacklist, a redirection or a part
/// that cannot be analysed. What git starts needs a rule of its own, see
/// [`RunnerCommands::confirm_reasons`].
pub(super) fn covered_by_call(trace: &EvaluationTrace) -> Decision {
    match &trace.decision {
        Decision::Confirm { code, .. } if code == FILTER_NO_RULE_MATCHED => Decision::AutoExec,
        decision => decision.clone(),
    }
}

/// Whether `program` runs a command given to it: a shell or interpreter, a
/// pass-through wrapper, `eval` or one of [`COMMAND_RUNNERS`].
#[cfg(test)]
pub(crate) fn runs_given_commands(program: &str) -> bool {
    COMMAND_RUNNERS.contains(&program)
        || super::parser::is_elevation_or_passthrough_wrapper(program)
        || !super::parser::eval_codes(&format!("{program} x")).is_empty()
        || matches!(
            super::parser::program_source(&format!("{program} -c x")),
            Some(super::parser::ProgramSource::Code(_))
        )
}

/// What one runner call runs.
#[derive(Default)]
struct Found {
    codes: Vec<String>,
    unsure: Vec<&'static str>,
    /// Whether the rule of the call does not cover the codes.
    own_rule: bool,
}

impl Found {
    fn code(&mut self, code: impl Into<String>) {
        self.codes.push(code.into());
    }

    fn unsure(&mut self, reason: &'static str) {
        if !self.unsure.contains(&reason) {
            self.unsure.push(reason);
        }
    }

    fn unsure_if(&mut self, condition: bool) {
        if condition {
            self.unsure(UNSURE_OPTIONS);
        }
    }
}

/// The words of a form, with the text they come from.
struct Words<'a> {
    form: &'a str,
    words: Vec<PrefixWord>,
}

impl Words<'_> {
    fn len(&self) -> usize {
        self.words.len()
    }

    fn text(&self, i: usize) -> &str {
        self.words.get(i).map_or("", |word| word.text.as_str())
    }

    /// Words `from..to` as the program gets them, joined by blanks: the
    /// command line a program passes on to a shell (`watch`, `ssh`).
    fn joined(&self, from: usize, to: usize) -> String {
        let to = to.min(self.len());
        self.words
            .get(from..to)
            .unwrap_or_default()
            .iter()
            .map(|word| word.text.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Words `from..to` as written, quotes and expansions kept: the command
    /// a program runs directly with these words as its arguments.
    fn raw(&self, from: usize, to: usize) -> String {
        let to = to.min(self.len());
        if from >= to {
            return String::new();
        }
        self.form[self.words[from].start..self.words[to - 1].end].to_string()
    }
}

/// One option read by [`walk`]: its letter or (complete) long name, and its
/// value if it takes one.
struct Opt {
    name: String,
    value: Option<String>,
}

/// The options read by [`walk`].
struct Walked {
    opts: Vec<Opt>,
    /// The words that are not options (with `permute`).
    operands: Vec<usize>,
    /// The first word after the options (without `permute`).
    end: usize,
    /// Whether an option was unknown or an expansion may change one.
    unknown: bool,
}

impl Walked {
    fn has(&self, names: &[&str]) -> bool {
        self.opts
            .iter()
            .any(|opt| names.contains(&opt.name.as_str()))
    }

    fn values<'a>(&'a self, names: &'a [&str]) -> impl Iterator<Item = &'a str> + 'a {
        self.opts
            .iter()
            .filter(|opt| names.contains(&opt.name.as_str()))
            .filter_map(|opt| opt.value.as_deref())
    }
}

/// Reads the options of words `from..to` by `table`, like `getopt_long`:
/// up to the first word that is not an option, or with `permute` all of
/// them up to `--`.
fn walk(words: &Words, from: usize, to: usize, table: &OptionTable, permute: bool) -> Walked {
    let to = to.min(words.len());
    let mut walked = Walked {
        opts: Vec::new(),
        operands: Vec::new(),
        end: to,
        unknown: false,
    };
    let mut i = from;
    while i < to {
        let word = &words.words[i];
        let text = word.text.as_str();
        walked.unknown |= option_may_change(words.form, word);
        if text == "--" {
            i += 1;
            if permute {
                walked.operands.extend(i..to);
                i = to;
            }
            break;
        }
        if !text.starts_with('-') || text == "-" {
            if !permute {
                break;
            }
            walked.operands.push(i);
            i += 1;
            continue;
        }
        let (mut opts, takes_next, unknown) = parse_option(table, text);
        walked.unknown |= unknown;
        i += 1;
        if takes_next {
            if let Some(last) = opts.last_mut() {
                last.value = Some(words.text(i).to_string());
            }
            i += 1;
        }
        walked.opts.append(&mut opts);
    }
    walked.end = i.min(to);
    walked
}

/// The options in one option word, whether the last takes the next word as
/// its value, and whether one is unknown.
fn parse_option(table: &OptionTable, word: &str) -> (Vec<Opt>, bool, bool) {
    if let Some(long) = word.strip_prefix("--") {
        let (name, attached) = match long.split_once('=') {
            Some((name, value)) => (name, Some(value.to_string())),
            None => (long, None),
        };
        let class = classify_option(table, word);
        let full = table
            .long
            .iter()
            .find(|(option, _)| *option == name)
            .or_else(|| {
                let mut matching = table.long.iter().filter(|(o, _)| o.starts_with(name));
                matching.next().filter(|_| matching.next().is_none())
            })
            .map_or(name, |(option, _)| option);
        let opt = Opt {
            name: full.to_string(),
            value: attached,
        };
        return (
            vec![opt],
            class == OptionWord::TakesNext,
            class == OptionWord::Unknown,
        );
    }
    let mut opts = Vec::new();
    let mut unknown = false;
    for (pos, letter) in word.char_indices().skip(1) {
        let rest = &word[pos + letter.len_utf8()..];
        let name = letter.to_string();
        if table.short_value.contains(letter) {
            let takes_next = rest.is_empty();
            let value = (!takes_next).then(|| rest.to_string());
            opts.push(Opt { name, value });
            return (opts, takes_next, unknown);
        }
        if table.short_optional.contains(letter) {
            let value = (!rest.is_empty()).then(|| rest.to_string());
            opts.push(Opt { name, value });
            return (opts, false, unknown);
        }
        unknown |= !table.short_flags.contains(letter);
        opts.push(Opt { name, value: None });
    }
    (opts, false, unknown)
}

/// The basename of a program word, lower-cased and without `.exe`.
fn program_name(word: &str) -> String {
    let base = word.rsplit(['/', '\\']).next().unwrap_or(word);
    let lower = base.to_ascii_lowercase();
    lower
        .strip_suffix(".exe")
        .map_or(lower.clone(), str::to_string)
}

/// What the runner call `form` (a resolved form, its command word first)
/// runs; `None` if it is no runner call.
fn runner_commands_of(form: &str) -> Option<Found> {
    let words = Words {
        form,
        words: prefix_words(form),
    };
    let name = program_name(words.text(0));
    let mut found = Found::default();
    if languages::is_interpreter(&name) {
        languages::interpreter(form, &mut found);
        return Some(found);
    }
    // `sudo -i`, `nsenter -t 1 -a` and the like without a command start a
    // shell that reads stdin; `prefix_strip` gives them as `HEAD -s`.
    if words.len() == 2 && words.text(1) == "-s" && name != "su" {
        let shell = ["sudo", "doas", "systemd-run"].contains(&name.as_str())
            || SHELL_WITHOUT_COMMAND.contains(&name.as_str());
        if shell {
            found.unsure(READS_STDIN);
            return Some(found);
        }
    }
    // `GIT_SSH_COMMAND=… [wrappers] git …`: the literal of a segment keeps
    // the assignments the resolved forms strip.
    if name != "git" {
        if let Some(git) = (1..words.len()).find(|&i| program_name(words.text(i)) == "git") {
            git::variables(&words, git, &mut found);
            // `ssh host GIT_SSH_COMMAND=… git …`: read as an `ssh` call as well.
            let read = !found.codes.is_empty() || !found.unsure.is_empty();
            if read && !COMMAND_RUNNERS.contains(&name.as_str()) {
                return Some(found);
            }
        }
    }
    if !COMMAND_RUNNERS.contains(&name.as_str()) {
        return None;
    }
    match name.as_str() {
        "watch" => watch(&words, &mut found),
        "su" | "runuser" => su(&words, &name, &mut found),
        "flock" | "script" => code_option_only(&words, &name, &mut found),
        "find" => find(&words, &mut found),
        "at" | "batch" => at(&words, &mut found),
        "parallel" => parallel::parallel(&words, &mut found),
        "cmd" => cmd(&words, &mut found),
        "powershell" | "pwsh" => powershell(&words, &mut found),
        "tmux" => sessions::tmux(&words, &mut found),
        "screen" => sessions::screen(&words, &mut found),
        "ssh" => remote::ssh(&words, &mut found),
        "mosh" => remote::mosh(&words, &mut found),
        "pdsh" => remote::pdsh(&words, &mut found),
        "kubectl" => remote::kubectl(&words, &mut found),
        "docker" | "podman" => remote::docker(&words, 1, &mut found),
        "docker-compose" | "podman-compose" => remote::compose(&words, 1, &mut found),
        "machinectl" => remote::machinectl(&words, &mut found),
        "ansible" => remote::ansible(&words, &mut found),
        "sg" => sg(&words, &mut found),
        "git" => git::git(&words, &mut found),
        "awk" | "gawk" | "mawk" | "nawk" => languages::awk(&words, &mut found),
        "lua" | "luajit" | "rscript" | "osascript" => {
            languages::other_language(&words, &name, &mut found);
        }
        _ if found.codes.is_empty() && found.unsure.is_empty() => return None,
        _ => {}
    }
    Some(found)
}

const WATCH_OPTIONS: OptionTable = OptionTable {
    short_value: "nq",
    short_optional: "d",
    short_flags: "bcCegprtwxhv",
    long: &[
        ("interval", true),
        ("equexit", true),
        ("differences", false),
        ("beep", false),
        ("color", false),
        ("no-color", false),
        ("errexit", false),
        ("chgexit", false),
        ("exec", false),
        ("precise", false),
        ("no-rerun", false),
        ("no-title", false),
        ("no-wrap", false),
        ("help", false),
        ("version", false),
    ],
};

/// `watch [options] command…`: the words are joined and run by `sh -c`
/// (with `-x` directly).
fn watch(words: &Words, found: &mut Found) {
    let walked = walk(words, 1, usize::MAX, &WATCH_OPTIONS, false);
    found.unsure_if(walked.unknown);
    if walked.end < words.len() {
        // `-x` runs the words directly instead of through `sh -c`.
        if walked.has(&["x", "exec"]) {
            found.code(words.raw(walked.end, words.len()));
        } else {
            found.code(words.joined(walked.end, words.len()));
        }
    }
}

const SU_LONG_OPTIONS: &[(&str, bool)] = &[
    ("command", true),
    ("session-command", true),
    ("fast", false),
    ("group", true),
    ("supp-group", true),
    ("login", false),
    ("preserve-environment", false),
    ("pty", false),
    ("shell", true),
    ("whitelist-environment", true),
    ("help", false),
    ("version", false),
];

const SU_OPTIONS: OptionTable = OptionTable {
    short_value: "cCgGsw",
    short_optional: "",
    short_flags: "flmpPhV",
    long: SU_LONG_OPTIONS,
};

const RUNUSER_OPTIONS: OptionTable = OptionTable {
    short_value: "cCgGswu",
    short_optional: "",
    short_flags: "flmpPhV",
    long: &[
        ("command", true),
        ("session-command", true),
        ("fast", false),
        ("group", true),
        ("supp-group", true),
        ("login", false),
        ("preserve-environment", false),
        ("pty", false),
        ("shell", true),
        ("whitelist-environment", true),
        ("user", true),
        ("help", false),
        ("version", false),
    ],
};

const FLOCK_OPTIONS: OptionTable = OptionTable {
    short_value: "wEc",
    short_optional: "",
    short_flags: "sexnuoFhV",
    long: &[
        ("shared", false),
        ("exclusive", false),
        ("nonblock", false),
        ("nb", false),
        ("unlock", false),
        ("timeout", true),
        ("wait", true),
        ("conflict-exit-code", true),
        ("close", false),
        ("command", true),
        ("no-fork", false),
        ("verbose", false),
        ("help", false),
        ("version", false),
    ],
};

const SCRIPT_OPTIONS: OptionTable = OptionTable {
    short_value: "cEImoOBT",
    short_optional: "t",
    short_flags: "aefqhV",
    long: &[
        ("append", false),
        ("command", true),
        ("echo", true),
        ("return", false),
        ("flush", false),
        ("force", false),
        ("log-in", true),
        ("log-out", true),
        ("log-io", true),
        ("log-timing", true),
        ("logging-format", true),
        ("output-limit", true),
        ("quiet", false),
        ("timing", false),
        ("help", false),
        ("version", false),
    ],
};

/// The options of `su`/`runuser`, `flock` and `script` that carry a command
/// string.
const CODE_OPTIONS: &[&str] = &["c", "C", "command", "session-command"];

fn code_option_table(program: &str) -> Option<&'static OptionTable> {
    match program {
        "su" => Some(&SU_OPTIONS),
        "runuser" => Some(&RUNUSER_OPTIONS),
        "flock" => Some(&FLOCK_OPTIONS),
        "script" => Some(&SCRIPT_OPTIONS),
        _ => None,
    }
}

/// Whether the option word `word` of the pass-through wrapper `program`
/// (`runuser`, `flock`, `script`) gives it a command string (`-c CMD`): the
/// wrapper then runs that string, not the words after it, so the prefix
/// stripping stops there and leaves the call to this module.
pub(super) fn wrapper_code_option(program: &str, word: &str) -> bool {
    let Some(table) = code_option_table(program).filter(|_| program != "su") else {
        return false;
    };
    word.starts_with('-')
        && word != "--"
        && parse_option(table, word)
            .0
            .iter()
            .any(|opt| CODE_OPTIONS.contains(&opt.name.as_str()))
}

/// Whether the option word `word` of a wrapper starts a shell (`sudo -i`,
/// `sudo -s`, `sudo --login`, `doas -s`, `systemd-run --shell`): without a
/// command, the shell reads its commands from stdin.
pub(super) fn starts_shell(program: &str, word: &str) -> bool {
    let (letters, value_letters) = match program {
        "sudo" => ("is", "aCcDghpRrTtUu"),
        "doas" => ("s", "aCu"),
        "systemd-run" => {
            return passthrough_option_table(program).is_some_and(|table| {
                word != "--"
                    && parse_option(table, word)
                        .0
                        .iter()
                        .any(|opt| opt.name == "S" || opt.name == "shell")
            });
        }
        _ => return false,
    };
    if word.starts_with("--") {
        return program == "sudo" && sudo_long_option_may_be(word, &["login", "shell"]);
    }
    word.chars()
        .skip(1)
        .take_while(|c| !value_letters.contains(*c))
        .any(|c| letters.contains(c))
}

/// Whether the option word `word` of `runuser` names the user (`-u USER`),
/// so that `runuser` runs the words after the options directly.
pub(super) fn runuser_names_user(word: &str) -> bool {
    word.starts_with('-')
        && word != "--"
        && parse_option(&RUNUSER_OPTIONS, word)
            .0
            .iter()
            .any(|opt| opt.name == "u" || opt.name == "user")
}

/// Wrappers that start a shell when no command follows (`nsenter`,
/// `chroot`), and the form `prefix_strip` gives that call.
pub(super) const SHELL_WITHOUT_COMMAND: &[&str] =
    &["nsenter", "chroot", "unshare", "pkexec", "run0"];

/// Shells `su -s` may start that read `-c` like `sh`.
const POSIX_SHELLS: &[&str] = &["sh", "bash", "dash", "ash", "ksh", "mksh", "zsh"];

/// `su`/`runuser`: the string of `-c`/`--command`/`--session-command` runs
/// in the user's shell. Without one, the shell reads its commands from
/// stdin (`runuser -u USER cmd` runs `cmd` directly and is stripped as a
/// prefix).
fn su(words: &Words, program: &str, found: &mut Found) {
    let table = code_option_table(program).unwrap_or(&SU_OPTIONS);
    let walked = walk(words, 1, usize::MAX, table, true);
    found.unsure_if(walked.unknown);
    let other_shell = walked.values(&["s", "shell"]).any(|shell| {
        let shell = program_name(shell);
        !POSIX_SHELLS.contains(&shell.as_str())
    });
    found.unsure_if(other_shell);
    // Arguments after the user go to the shell as well.
    let operands = walked
        .operands
        .iter()
        .filter(|&&i| words.text(i) != "-")
        .count();
    found.unsure_if(operands > 1);
    for code in walked.values(CODE_OPTIONS) {
        found.code(code);
    }
    // `su USER -- -c CMD`: the words after `--` go to the shell.
    if let Some(dashes) = (1..words.len()).find(|&i| words.text(i) == "--") {
        for i in dashes + 1..words.len() {
            let text = words.text(i);
            if text == "-c" {
                found.code(words.text(i + 1));
            } else if let Some(code) = text.strip_prefix("-c").filter(|c| !c.is_empty()) {
                found.code(code);
            }
        }
    }
    if found.codes.is_empty() && !(program == "runuser" && walked.has(&["u", "user"])) {
        found.unsure(READS_STDIN);
    }
}

/// `flock … -c CMD`, `script -c CMD`: the string runs in a shell.
fn code_option_only(words: &Words, program: &str, found: &mut Found) {
    let table = code_option_table(program).unwrap_or(&FLOCK_OPTIONS);
    let walked = walk(words, 1, usize::MAX, table, true);
    found.unsure_if(walked.unknown);
    for code in walked.values(CODE_OPTIONS) {
        found.code(code);
    }
    // `script` without a command starts a shell that reads stdin.
    if program == "script" && found.codes.is_empty() {
        found.unsure(READS_STDIN);
    }
}

/// `sg [-] [group [-c] command]`: the command string runs in `sh -c`;
/// without one, `sg` starts a shell that reads stdin.
fn sg(words: &Words, found: &mut Found) {
    let mut i = 1;
    if words.text(i) == "-" {
        i += 1;
    }
    i += 1;
    if words.text(i) == "-c" {
        i += 1;
    }
    if i < words.len() {
        found.code(words.joined(i, words.len()));
    } else {
        found.unsure(READS_STDIN);
    }
}

/// Words of a `find` expression that are not a starting point.
fn is_find_expression(word: &str) -> bool {
    (word.starts_with('-') && word.len() > 1) || matches!(word, "(" | ")" | "!" | ",")
}

/// `find`: the command of each `-exec`/`-execdir`/`-ok`/`-okdir` (up to `;`
/// or `{} +`) runs directly, with `{}` standing for a found path: the
/// starting points stand in for it. `-delete` removes what it finds, like
/// `rm -r` on the starting points.
fn find(words: &Words, found: &mut Found) {
    let len = words.len();
    let mut i = 1;
    while i < len {
        match words.text(i) {
            "-H" | "-L" | "-P" => i += 1,
            "-D" => i += 2,
            text if text.starts_with("-O") => i += 1,
            _ => break,
        }
    }
    let first_path = i;
    while i < len && !is_find_expression(words.text(i)) {
        i += 1;
    }
    let paths = if i > first_path {
        words.raw(first_path, i)
    } else {
        ".".to_string()
    };
    while i < len {
        match words.text(i) {
            "-exec" | "-execdir" | "-ok" | "-okdir" => {
                let start = i + 1;
                let mut end = start;
                while end < len
                    && words.text(end) != ";"
                    && !(words.text(end) == "+" && end > start && words.text(end - 1) == "{}")
                {
                    end += 1;
                }
                found.code(with_paths(&words.raw(start, end), &paths));
                i = end + 1;
            }
            "-delete" => {
                found.code(format!("rm -r {paths}"));
                i += 1;
            }
            _ => i += 1,
        }
    }
}

/// `code` with each `{}` replaced by `paths`, as long as that keeps the text
/// within a bound of its length (and `paths` holds no `{}` itself, which
/// would grow it at every level of nested calls).
fn with_paths(code: &str, paths: &str) -> String {
    let count = code.matches("{}").count();
    if count == 0
        || paths.contains('{')
        || count.saturating_mul(paths.len()) > code.len().saturating_mul(2) + 4096
    {
        return code.to_string();
    }
    code.replace("{}", paths)
}

const AT_OPTIONS: OptionTable = OptionTable {
    short_value: "qft",
    short_optional: "",
    short_flags: "mMlrdbcvVo",
    long: &[],
};

/// `at`/`batch` read the commands they schedule from stdin (or `-f FILE`);
/// listing, removing and printing jobs runs nothing.
fn at(words: &Words, found: &mut Found) {
    let walked = walk(words, 1, usize::MAX, &AT_OPTIONS, true);
    found.unsure_if(walked.unknown);
    if !walked.has(&["l", "r", "d", "c"]) {
        found.unsure(READS_STDIN);
    }
}

/// `cmd [/switches] /C|/K|/R command…`: the rest of the line is the
/// command; `cmd` reads it by its own rules (`^` escapes, `%VAR%`), so the
/// call needs at least `Confirm`. Without `/C`, `cmd` reads its commands
/// from stdin.
fn cmd(words: &Words, found: &mut Found) {
    for i in 1..words.len() {
        let text = words.text(i);
        let lower = text.to_ascii_lowercase();
        if ["/c", "/k", "/r"]
            .iter()
            .any(|switch| lower.starts_with(switch))
        {
            let attached = &text[2..];
            let rest = words.joined(i + 1, words.len());
            found.code(format!("{attached} {rest}").trim().to_string());
            found.unsure(FOREIGN_SYNTAX);
            return;
        }
    }
    found.unsure(READS_STDIN);
}

/// PowerShell parameters that take a value (full name, accepted short
/// forms); a parameter may also be abbreviated to a unique prefix.
const POWERSHELL_VALUE_PARAMETERS: &[(&str, &[&str])] = &[
    ("executionpolicy", &["ex", "ep"]),
    ("windowstyle", &["w"]),
    ("outputformat", &["o", "of"]),
    ("inputformat", &["if"]),
    ("configurationname", &["config"]),
    ("configurationfile", &[]),
    ("version", &["v"]),
    ("psconsolefile", &[]),
    ("settingsfile", &["settings"]),
    ("workingdirectory", &["wd", "wo"]),
    ("custompipename", &[]),
    ("encodedarguments", &["ea", "encodeda"]),
];

const POWERSHELL_FLAG_PARAMETERS: &[(&str, &[&str])] = &[
    ("noprofile", &["nop"]),
    ("noninteractive", &["noni"]),
    ("nologo", &[]),
    ("noexit", &["noe"]),
    ("sta", &[]),
    ("mta", &[]),
    ("login", &["l"]),
    ("interactive", &[]),
    ("help", &["h", "?"]),
];

fn powershell_parameter(name: &str, table: &[(&str, &[&str])]) -> bool {
    table
        .iter()
        .any(|(full, short)| short.contains(&name) || (name.len() >= 2 && full.starts_with(name)))
}

/// `powershell`/`pwsh`: the words after `-Command`/`-c` (or the first
/// positional one) are PowerShell code, read here like a command line but
/// at least `Confirm`, since PowerShell has its own syntax. The code of
/// `-EncodedCommand` (Base64 of UTF-16LE) is decoded for the checks where
/// it can be. `-File` runs a script operand.
fn powershell(words: &Words, found: &mut Found) {
    let len = words.len();
    let mut i = 1;
    while i < len {
        let text = words.text(i);
        let Some(name) = text
            .strip_prefix(['-', '/', '\u{2013}', '\u{2014}'])
            .map(|name| name.trim_start_matches('-').to_ascii_lowercase())
        else {
            found.code(words.joined(i, len));
            found.unsure(FOREIGN_SYNTAX);
            return;
        };
        let next = words.text(i + 1);
        if name.is_empty() || ((name == "f" || "file".starts_with(&name)) && next == "-") {
            found.unsure(READS_STDIN);
            return;
        }
        if "command".starts_with(&name) || name == "cwa" || name.starts_with("commandw") {
            if next == "-" {
                found.unsure(READS_STDIN);
            } else {
                found.code(words.joined(i + 1, len));
                found.unsure(FOREIGN_SYNTAX);
            }
            return;
        }
        if name == "e" || name == "ec" || (name.len() >= 2 && "encodedcommand".starts_with(&name)) {
            found.unsure(ENCODED);
            if let Some(code) = decode_encoded_command(next) {
                found.code(code);
            }
            return;
        }
        if name == "f" || "file".starts_with(&name) {
            return;
        }
        if powershell_parameter(&name, POWERSHELL_VALUE_PARAMETERS) {
            i += 2;
            continue;
        }
        found.unsure_if(!powershell_parameter(&name, POWERSHELL_FLAG_PARAMETERS));
        i += 1;
    }
    found.unsure(READS_STDIN);
}

/// The code of a `-EncodedCommand` value: Base64 of UTF-16LE text.
fn decode_encoded_command(value: &str) -> Option<String> {
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(value.trim())
        .ok()?;
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    Some(String::from_utf16_lossy(&units))
}

#[cfg(test)]
mod tests;
