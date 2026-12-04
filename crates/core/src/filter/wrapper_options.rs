//! Option arguments of pass-through wrappers (Issue #1230), of `sudo`/`doas`
//! (Issue #1208) and of `env`, and the assignments `env` and `sudo` take
//! from their arguments.

/// Shared by the effective-command resolution and the `sftp-server` word
/// check (Issue #1230), so the two cannot drift apart. `env -S` is left out on
/// purpose: its argument is a command string that must stay visible.
///
/// Whether the (exact, case-sensitive) option `flag` of `program` takes its
/// argument as the next word. Attached forms (`-oL`, `--signal=KILL`) are
/// complete in themselves. Unknown options count as complete: the word after
/// them stays a candidate for the command, which only escalates more.
pub(crate) fn wrapper_option_takes_value(program: &str, flag: &str) -> bool {
    let flags: &[&str] = match program {
        "timeout" => &["-s", "--signal", "-k", "--kill-after"],
        "nice" => &["-n", "--adjustment"],
        "env" => return classify_env_option(flag) == EnvOption::Plain(SudoOption::TakesNext),
        "stdbuf" => &["-i", "-o", "-e", "--input", "--output", "--error"],
        "ionice" => &[
            "-c",
            "-n",
            "-p",
            "-P",
            "-u",
            "--class",
            "--classdata",
            "--pid",
            "--pgid",
            "--uid",
        ],
        "runuser" => &[
            "-u",
            "-g",
            "-G",
            "-s",
            "--user",
            "--group",
            "--supp-group",
            "--shell",
        ],
        "chroot" => &["--userspec", "--groups"],
        "flock" => &["-w", "-E", "--timeout", "--wait", "--conflict-exit-code"],
        "xargs" => &["-n", "-I", "-L", "-P", "-s", "-d", "-E", "-a"],
        "time" => &["-f", "-o", "--format", "--output"],
        "exec" => &["-a"],
        "strace" => &["-e", "-o", "-p", "-s", "-u", "-E", "-a", "-P", "-I"],
        "watch" => &["-n", "--interval"],
        _ => &[],
    };
    flags.contains(&flag)
}

/// Issue #1208: how a `sudo`/`doas` word starting with `-` continues.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SudoOption {
    /// `--`: end of options.
    EndOfOptions,
    /// Option without an argument, or with an attached one (`-uroot`,
    /// `--user=root`).
    Complete,
    /// Option whose argument is the next word (`-u root`, `--prompt 'x'`).
    TakesNext,
}

/// `sudo`'s long options and whether each takes the next word as its value.
/// `--preserve-env` takes only an attached list.
const SUDO_LONG_OPTIONS: &[(&str, bool)] = &[
    ("askpass", false),
    ("auth-type", true),
    ("background", false),
    ("bell", false),
    ("close-from", true),
    ("login-class", true),
    ("chdir", true),
    ("preserve-env", false),
    ("edit", false),
    ("group", true),
    ("set-home", false),
    ("help", false),
    ("host", true),
    ("login", false),
    ("remove-timestamp", false),
    ("reset-timestamp", false),
    ("list", false),
    ("non-interactive", false),
    ("no-update", false),
    ("preserve-groups", false),
    ("prompt", true),
    ("chroot", true),
    ("role", true),
    ("stdin", false),
    ("shell", false),
    ("command-timeout", true),
    ("type", true),
    ("other-user", true),
    ("user", true),
    ("version", false),
    ("validate", false),
];

/// Classifies one `sudo`/`doas` option word. Shared by the effective-command
/// resolution and the `sftp-server` word check, so the filter and the risk
/// classifier read the same word as the command. `word` keeps its original
/// case (`-H` takes no argument, `-h` does). Unknown options are `Complete`,
/// so the next word still counts as the command.
pub(crate) fn classify_sudo_option(program: &str, word: &str) -> SudoOption {
    if word == "--" {
        return SudoOption::EndOfOptions;
    }
    if let Some(long) = word.strip_prefix("--") {
        if long.contains('=') || program != "sudo" {
            return SudoOption::Complete;
        }
        let candidates = long_option_candidates(SUDO_LONG_OPTIONS, &long.to_lowercase());
        return if takes_next_value(&candidates) {
            SudoOption::TakesNext
        } else {
            SudoOption::Complete
        };
    }
    let with_arg: &[char] = if program == "doas" {
        &['a', 'C', 'u']
    } else {
        &[
            'a', 'C', 'c', 'D', 'g', 'h', 'p', 'R', 'r', 'T', 't', 'U', 'u',
        ]
    };
    // Cluster such as `-Sk`: the first option letter that takes an argument
    // ends it; letters after it are the attached argument.
    let letters: Vec<char> = word.chars().skip(1).collect();
    match letters.iter().position(|c| with_arg.contains(c)) {
        Some(pos) if pos + 1 == letters.len() => SudoOption::TakesNext,
        _ => SudoOption::Complete,
    }
}

/// The entries of `options` the long option `name` selects: its exact match,
/// or else every option it is a prefix of (`getopt_long` also accepts an
/// unambiguous prefix such as `--chd`).
fn long_option_candidates<'a>(
    options: &'a [(&'a str, bool)],
    name: &str,
) -> Vec<&'a (&'a str, bool)> {
    match options.iter().find(|(option, _)| *option == name) {
        Some(exact) => vec![exact],
        None => options
            .iter()
            .filter(|(option, _)| option.starts_with(name))
            .collect(),
    }
}

/// Whether `word` is an abbreviated `sudo` long option that matches options
/// with and without a value (`--p`: `--prompt`, `--preserve-env`). `sudo`
/// refuses it; the effective-command resolution reads it both ways.
pub(super) fn sudo_long_option_is_ambiguous(word: &str) -> bool {
    let Some(long) = word.strip_prefix("--").filter(|long| !long.contains('=')) else {
        return false;
    };
    let candidates = long_option_candidates(SUDO_LONG_OPTIONS, &long.to_lowercase());
    candidates.iter().any(|(_, takes)| *takes) && candidates.iter().any(|(_, takes)| !*takes)
}

/// Whether the selected long option takes the next word as its value; an
/// ambiguous prefix only if every candidate does.
fn takes_next_value(candidates: &[&(&str, bool)]) -> bool {
    !candidates.is_empty() && candidates.iter().all(|(_, takes_value)| *takes_value)
}

/// How an `env` word starting with `-` continues.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum EnvOption {
    Plain(SudoOption),
    /// `-S`/`--split-string`: `env` splits the value into further arguments
    /// (options, assignments, the command) in place of the option. `Some`
    /// for an attached value, `None` when it is the next word.
    SplitString(Option<String>),
}

/// GNU `env`'s long options and whether each takes the next word as its
/// value; the signal options take only an attached one.
const ENV_LONG_OPTIONS: &[(&str, bool)] = &[
    ("argv0", true),
    ("block-signal", false),
    ("chdir", true),
    ("debug", false),
    ("default-signal", false),
    ("env0-from", true),
    ("help", false),
    ("ignore-environment", false),
    ("ignore-signal", false),
    ("list-signal-handling", false),
    ("null", false),
    ("split-string", true),
    ("unset", true),
    ("version", false),
];

/// Classifies one `env` option word (GNU and BSD `env`), with clusters
/// (`-iu NAME`) and abbreviated long options (`--uns NAME`) as `getopt`
/// reads them. Unknown options are complete, so the next word still counts
/// as the command.
pub(super) fn classify_env_option(word: &str) -> EnvOption {
    if word == "--" {
        return EnvOption::Plain(SudoOption::EndOfOptions);
    }
    if let Some(long) = word.strip_prefix("--") {
        let (name, value) = match long.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (long, None),
        };
        let candidates = long_option_candidates(ENV_LONG_OPTIONS, name);
        if let [("split-string", _)] = candidates.as_slice() {
            return EnvOption::SplitString(value.map(str::to_string));
        }
        return EnvOption::Plain(if value.is_none() && takes_next_value(&candidates) {
            SudoOption::TakesNext
        } else {
            SudoOption::Complete
        });
    }
    // `-P` (BSD) and `-L`/`-U` (FreeBSD) also take a value.
    let letters: Vec<char> = word.chars().skip(1).collect();
    let Some(pos) = letters.iter().position(|c| "CLPSUau".contains(*c)) else {
        return EnvOption::Plain(SudoOption::Complete);
    };
    let attached: String = letters[pos + 1..].iter().collect();
    match (letters[pos], attached.is_empty()) {
        ('S', true) => EnvOption::SplitString(None),
        ('S', false) => EnvOption::SplitString(Some(attached)),
        (_, true) => EnvOption::Plain(SudoOption::TakesNext),
        (_, false) => EnvOption::Plain(SudoOption::Complete),
    }
}

/// One step of the wrapper stripping in `parser`.
pub(super) enum Strip {
    /// What follows the stripped prefix; `cmd` itself if there is none.
    Rest(String),
    /// `word` may become other words than it shows (an `env`/`sudo`
    /// assignment `A=$x`, an `env -S` value with escapes), the command among
    /// them; `rest` reads past it.
    Expanding { word: String, rest: String },
}

/// The arguments `env -S VALUE REST…` runs with, as text for the wrapper
/// stripping: `\_` separates arguments like a space, `\c` ends the value and
/// so does a `#` comment at the start of a word. Other escapes, a comment or
/// `${…}` leave the command word unknown.
pub(super) fn env_split_string(value: &str, rest: &str) -> Strip {
    let text = value
        .split("\\c")
        .next()
        .unwrap_or_default()
        .replace("\\_", " ");
    let comment = text
        .char_indices()
        .find(|&(i, c)| c == '#' && (i == 0 || text[..i].ends_with(char::is_whitespace)));
    let text = comment.map_or(text.as_str(), |(i, _)| &text[..i]);
    let split = format!("env {text} {rest}");
    let rest = super::parser::normalize_whitespace(&split);
    if value.contains(['\\', '#', '$']) {
        return Strip::Expanding {
            word: value.to_string(),
            rest,
        };
    }
    Strip::Rest(rest)
}

/// Whether `program` (`env` or `sudo`) takes the argument `word` (quotes
/// removed) as a variable assignment: both take every argument before the
/// command that contains a `=` after its first character, whatever the name
/// and quoting (`'A=1 2'`, `A.B=1`); `sudo` not a path starting with `/`.
/// The shell itself only takes an unquoted `NAME=`.
pub(super) fn is_argument_assignment(program: &str, word: &str) -> bool {
    word.find('=').is_some_and(|pos| pos > 0) && !(program == "sudo" && word.starts_with('/'))
}

/// Whether the shell may split `word` into several words or drop its `=`:
/// an unquoted parameter or command expansion, brace expansion or bracket
/// glob, or `$@`/`${a[@]}` inside double quotes.
pub(super) fn has_splitting_expansion(word: &str) -> bool {
    let mut quote = None;
    let mut chars = word.chars().peekable();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some('\'' | '$'), '\'') | (Some('"'), '"') => quote = None,
            (Some('"' | '$'), '\\') | (None, '\\') => {
                chars.next();
            }
            (Some('"'), '$') => {
                let rest: String = chars.clone().collect();
                let braced = rest.strip_prefix('{').and_then(|r| r.split('}').next());
                if rest.starts_with('@') || braced.is_some_and(|inner| inner.contains('@')) {
                    return true;
                }
            }
            (Some(_), _) => {}
            (None, '$') if chars.peek() == Some(&'\'') => {
                chars.next();
                quote = Some('$');
            }
            (None, '\'' | '"') => quote = Some(c),
            (None, c) => {
                if matches!(c, '$' | '`' | '{' | '[')
                    || super::prefix_strip::SUBSTITUTION_WORD.contains(c)
                {
                    return true;
                }
            }
        }
    }
    false
}
