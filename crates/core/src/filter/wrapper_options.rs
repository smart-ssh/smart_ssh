//! The pass-through wrappers, the option arguments of these wrappers (Issue
//! #1230), of `sudo`/`doas` (Issue #1208) and of `env`, and the assignments
//! `env` and `sudo` take from their arguments.

/// Bekannte "durchreichende" Kommandos — sie führen ihr letztes Argument
/// unverändert als Kommando aus, ändern selbst aber nichts an der
/// eigentlichen Aktion. Nicht erschöpfend (kein vollständiger CLI-Parser für
/// jeden Wrapper), deckt aber die in der Praxis üblichen
/// Verschleierungsversuche gegen die Hard-Blacklist ab (Spec 0002, Abschnitt
/// 3.1: "unabhängig von Nutzerregeln" — eine fest verdrahtete Blacklist, die
/// ein simples `env rm -rf /` nicht erkennt, hält dieses Versprechen nicht).
/// Erweitert um `timeout`/`xargs`/`setsid`/`stdbuf`/`ionice`/`chroot`/
/// `flock`/`busybox`/`script` (unabhängiger Review-Pass, Spec 0013) und um
/// `systemd-run`/`taskset`/`nsenter`/`chrt`/`unshare`/`setpriv`/`pkexec`/
/// `run0` (Optionen:
/// [`passthrough_option_table`]) und um die Wrapper aus
/// [`super::wrapper_tables`].
pub(super) const PASSTHROUGH_WRAPPERS: &[&str] = &[
    "env",
    "nice",
    "nohup",
    "time",
    "command",
    "timeout",
    "xargs",
    "setsid",
    "stdbuf",
    "ionice",
    "chroot",
    "flock",
    "busybox",
    "script",
    "exec",
    "builtin",
    "runuser",
    "systemd-run",
    "taskset",
    "nsenter",
    "chrt",
    "unshare",
    "setpriv",
    "pkexec",
    "run0",
    "strace",
    "ltrace",
    "fakeroot",
    "sshpass",
    "unbuffer",
    "rlwrap",
    "gosu",
    "su-exec",
    "numactl",
    "prlimit",
    "cpulimit",
    "proxychains",
    "proxychains4",
    "torsocks",
    "eatmydata",
    "bwrap",
    "firejail",
];

/// Wrapper, die vor dem eigentlichen Kommando genau EIN positionales (nicht
/// mit `-` beginnendes) Pflichtargument erwarten — die Zeitdauer bei
/// `timeout`, das neue Wurzelverzeichnis bei `chroot`, die Lock-Datei bei
/// `flock`, die CPU-Maske bei `taskset`, die Priorität bei `chrt`, der
/// Benutzer bei `gosu`/`su-exec`. Ohne diese Sonderbehandlung würde
/// z. B. `timeout 5 rm -rf /` das positionale `5` fälschlich als
/// Kommandoname auffassen und die Wrapper-Erkennung dort abbrechen.
pub(super) const WRAPPERS_WITH_ONE_POSITIONAL_ARG: &[&str] = &[
    "timeout", "chroot", "flock", "taskset", "chrt", "gosu", "su-exec",
];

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

/// Whether the `sudo` long option `word` (`--lo`, `--shell`) may be one of
/// `names`.
pub(super) fn sudo_long_option_may_be(word: &str, names: &[&str]) -> bool {
    let Some(long) = word.strip_prefix("--") else {
        return false;
    };
    let name = long.split('=').next().unwrap_or_default().to_lowercase();
    !name.is_empty()
        && long_option_candidates(SUDO_LONG_OPTIONS, &name)
            .iter()
            .any(|(option, _)| names.contains(option))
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

/// The options of a program that parses them like `getopt_long`: short
/// options in clusters (`-tP`), a value attached (`-uNAME`) or in the next
/// word, long options abbreviated to any unique prefix, `--` ends them.
pub(super) struct OptionTable {
    /// Short options that take a value, attached or the next word.
    pub(super) short_value: &'static str,
    /// Short options whose value can only be attached (`-m/path`): the rest
    /// of the word is the value, the next word is not.
    pub(super) short_optional: &'static str,
    /// Short options without a value.
    pub(super) short_flags: &'static str,
    /// Long options and whether each takes the next word as its value.
    pub(super) long: &'static [(&'static str, bool)],
}

/// How an option word of an [`OptionTable`] continues.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OptionWord {
    EndOfOptions,
    Complete,
    TakesNext,
    /// Not in the table, or an abbreviation that matches options with and
    /// without a value: whether it takes the next word is not known.
    Unknown,
}

/// Classifies the option word `word` (starting with `-`) by `table`.
pub(super) fn classify_option(table: &OptionTable, word: &str) -> OptionWord {
    if word == "--" {
        return OptionWord::EndOfOptions;
    }
    if let Some(long) = word.strip_prefix("--") {
        let (name, attached) = match long.split_once('=') {
            Some((name, _)) => (name, true),
            None => (long, false),
        };
        let candidates = long_option_candidates(table.long, name);
        let takes = candidates.iter().filter(|(_, takes)| *takes).count();
        return match (candidates.len(), takes) {
            (0, _) => OptionWord::Unknown,
            (_, 0) => OptionWord::Complete,
            (n, t) if n == t => {
                if attached {
                    OptionWord::Complete
                } else {
                    OptionWord::TakesNext
                }
            }
            _ => OptionWord::Unknown,
        };
    }
    let letters: Vec<char> = word.chars().skip(1).collect();
    for (pos, letter) in letters.iter().enumerate() {
        if table.short_value.contains(*letter) {
            return if pos + 1 == letters.len() {
                OptionWord::TakesNext
            } else {
                OptionWord::Complete
            };
        }
        if table.short_optional.contains(*letter) {
            return OptionWord::Complete;
        }
        if !table.short_flags.contains(*letter) {
            return OptionWord::Unknown;
        }
    }
    OptionWord::Complete
}

/// The option table of the pass-through wrappers that run their arguments
/// as a command and are read by a table (`systemd-run`, `taskset`,
/// `nsenter`, `chrt`); `None` for the others.
pub(super) fn passthrough_option_table(program: &str) -> Option<&'static OptionTable> {
    match program {
        "systemd-run" => Some(&SYSTEMD_RUN_OPTIONS),
        "taskset" => Some(&TASKSET_OPTIONS),
        "nsenter" => Some(&NSENTER_OPTIONS),
        "chrt" => Some(&CHRT_OPTIONS),
        "unshare" => Some(&UNSHARE_OPTIONS),
        "setpriv" => Some(&SETPRIV_OPTIONS),
        "pkexec" => Some(&PKEXEC_OPTIONS),
        "run0" => Some(&RUN0_OPTIONS),
        _ => super::wrapper_tables::option_table(program),
    }
}

const SYSTEMD_RUN_OPTIONS: OptionTable = OptionTable {
    short_value: "HMupEC",
    short_optional: "",
    short_flags: "hrdtPSqG",
    long: &[
        ("help", false),
        ("version", false),
        ("user", false),
        ("system", false),
        ("host", true),
        ("machine", true),
        ("capsule", true),
        ("scope", false),
        ("unit", true),
        ("property", true),
        ("description", true),
        ("slice", true),
        ("slice-inherit", false),
        ("remain-after-exit", false),
        ("send-sighup", false),
        ("service-type", true),
        ("uid", true),
        ("gid", true),
        ("nice", true),
        ("working-directory", true),
        ("same-dir", false),
        ("setenv", true),
        ("pty", false),
        ("pipe", false),
        ("shell", false),
        ("quiet", false),
        ("on-active", true),
        ("on-boot", true),
        ("on-startup", true),
        ("on-unit-active", true),
        ("on-unit-inactive", true),
        ("on-calendar", true),
        ("on-clock-change", false),
        ("on-timezone-change", false),
        ("path-property", true),
        ("socket-property", true),
        ("timer-property", true),
        ("no-block", false),
        ("wait", false),
        ("collect", false),
        ("no-ask-password", false),
        ("json", true),
        ("expand-environment", true),
        ("ignore-failure", false),
        ("background", true),
    ],
};

const TASKSET_OPTIONS: OptionTable = OptionTable {
    short_value: "",
    short_optional: "",
    short_flags: "apchV",
    long: &[
        ("all-tasks", false),
        ("pid", false),
        ("cpu-list", false),
        ("help", false),
        ("version", false),
    ],
};

const NSENTER_OPTIONS: OptionTable = OptionTable {
    short_value: "tNGWS",
    short_optional: "muinpCUTrw",
    short_flags: "aPkeFZchV",
    long: &[
        ("all", false),
        ("target", true),
        ("mount", false),
        ("uts", false),
        ("ipc", false),
        ("net", false),
        ("net-socket", true),
        ("pid", false),
        ("cgroup", false),
        ("user", false),
        ("time", false),
        ("user-parent", false),
        ("setgroups", true),
        ("preserve-credentials", false),
        ("keep-caps", false),
        ("root", false),
        ("wd", false),
        ("wdns", true),
        ("env", false),
        ("no-fork", false),
        ("follow-context", false),
        ("join-cgroup", false),
        ("setuid", true),
        ("setgid", true),
        ("help", false),
        ("version", false),
    ],
};

const CHRT_OPTIONS: OptionTable = OptionTable {
    short_value: "TPD",
    short_optional: "",
    short_flags: "abdefimoprRvhV",
    long: &[
        ("all-tasks", false),
        ("batch", false),
        ("deadline", false),
        ("ext", false),
        ("fifo", false),
        ("idle", false),
        ("max", false),
        ("other", false),
        ("pid", false),
        ("rr", false),
        ("reset-on-fork", false),
        ("sched-runtime", true),
        ("sched-period", true),
        ("sched-deadline", true),
        ("verbose", false),
        ("help", false),
        ("version", false),
    ],
};

const UNSHARE_OPTIONS: OptionTable = OptionTable {
    short_value: "RwSGl",
    short_optional: "",
    short_flags: "muinpUCTfrchV",
    long: &[
        ("mount", false),
        ("uts", false),
        ("ipc", false),
        ("net", false),
        ("pid", false),
        ("user", false),
        ("cgroup", false),
        ("time", false),
        ("fork", false),
        ("kill-child", false),
        ("mount-proc", false),
        ("mount-binfmt", false),
        ("map-root-user", false),
        ("map-current-user", false),
        ("map-auto", false),
        ("map-user", true),
        ("map-group", true),
        ("map-users", true),
        ("map-groups", true),
        ("owner", true),
        ("propagation", true),
        ("setgroups", true),
        ("keep-caps", false),
        ("root", true),
        ("wd", true),
        ("setuid", true),
        ("setgid", true),
        ("monotonic", true),
        ("boottime", true),
        ("load-interp", true),
        ("help", false),
        ("version", false),
    ],
};

const SETPRIV_OPTIONS: OptionTable = OptionTable {
    short_value: "",
    short_optional: "",
    short_flags: "dhV",
    long: &[
        ("dump", false),
        ("clear-groups", false),
        ("groups", true),
        ("inh-caps", true),
        ("ambient-caps", true),
        ("bounding-set", true),
        ("keep-groups", false),
        ("init-groups", false),
        ("list-caps", false),
        ("no-new-privs", false),
        ("nnp", false),
        ("regid", true),
        ("reuid", true),
        ("rgid", true),
        ("ruid", true),
        ("egid", true),
        ("euid", true),
        ("securebits", true),
        ("pdeathsig", true),
        ("selinux-label", true),
        ("apparmor-profile", true),
        ("landlock-access", true),
        ("landlock-rule", true),
        ("seccomp-filter", true),
        ("reset-env", false),
        ("rlimit", true),
        ("ptracer", true),
        ("help", false),
        ("version", false),
    ],
};

const PKEXEC_OPTIONS: OptionTable = OptionTable {
    short_value: "",
    short_optional: "",
    short_flags: "",
    long: &[
        ("user", true),
        ("disable-internal-agent", false),
        ("keep-cwd", false),
        ("help", false),
        ("version", false),
    ],
};

const RUN0_OPTIONS: OptionTable = OptionTable {
    short_value: "ugDi",
    short_optional: "",
    short_flags: "hV",
    long: &[
        ("help", false),
        ("version", false),
        ("no-ask-password", false),
        ("machine", true),
        ("unit", true),
        ("property", true),
        ("description", true),
        ("slice", true),
        ("slice-inherit", false),
        ("user", true),
        ("group", true),
        ("nice", true),
        ("chdir", true),
        ("setenv", true),
        ("background", true),
        ("pty", false),
        ("pipe", false),
        ("shell-prompt-prefix", true),
        ("lightweight", true),
        ("area", true),
        ("via-shell", false),
        ("same-root-dir", false),
        ("empower", false),
    ],
};
