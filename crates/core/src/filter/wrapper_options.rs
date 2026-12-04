//! Option arguments of pass-through wrappers (Issue #1230) and of
//! `sudo`/`doas` (Issue #1208).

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
        "env" => &["-u", "--unset", "-C", "--chdir"],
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
        let long = long.to_lowercase();
        // `getopt_long` also accepts an unambiguous prefix (`--chd`).
        let takes_value = match SUDO_LONG_OPTIONS.iter().find(|(name, _)| *name == long) {
            Some(&(_, takes_value)) => takes_value,
            None => {
                let mut candidates = SUDO_LONG_OPTIONS
                    .iter()
                    .filter(|(name, _)| name.starts_with(long.as_str()))
                    .map(|&(_, takes_value)| takes_value);
                let first = candidates.next();
                first == Some(true) && candidates.all(|takes_value| takes_value)
            }
        };
        return if takes_value {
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
