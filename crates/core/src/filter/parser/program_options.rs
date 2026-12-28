//! Shells, script interpreters and `source`/`.`: where the program they run
//! comes from (code argument, stdin or a script operand), read from each
//! program's own option syntax.

use super::resolve_effective_command;
use super::stdin_path::{is_stdin_path, mark_splitting_expansions, rest_names_stdin};

/// Where a shell, interpreter or `source` call takes the program it runs
/// from — see [`program_source`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProgramSource {
    /// Code passed as an argument (`sh -c CODE`, `fish --command CODE`,
    /// `python3 -c CODE`, `perl -e CODE`, ...), in the order given.
    Code(Vec<String>),
    /// Code passed as an argument and, in addition, the program reads stdin
    /// (`python3 -i -c CODE`, `node -i -e CODE`, `bash +s -c CODE`,
    /// `bash --rcfile /dev/stdin -c CODE`): the code is checked like
    /// [`ProgramSource::Code`], and what arrives on stdin is not part of
    /// the command, like [`ProgramSource::Stdin`].
    CodeAndStdin(Vec<String>),
    /// The program is read from stdin (`... | sh`, `bash -s`, `python3 -`,
    /// `source /dev/stdin`, `bash /dev/std*`, `python3 -i script.py`,
    /// `python3 -m pdb script.py`); its text never appears in the command.
    Stdin,
    /// A script or module operand the engine can see (`bash deploy.sh`).
    Operand,
    /// The arguments could not be analysed with confidence (an unknown long
    /// option, untokenisable quoting, `-c` without its code argument).
    Opaque,
}

impl ProgramSource {
    fn with_stdin(codes: Vec<String>, reads_stdin: bool) -> Self {
        if reads_stdin {
            ProgramSource::CodeAndStdin(codes)
        } else {
            ProgramSource::Code(codes)
        }
    }

    /// Why the call cannot be fully checked; `None` for a visible script operand.
    pub(crate) fn opaque_reason(&self) -> Option<&'static str> {
        Some(match self {
            ProgramSource::Stdin => {
                "Shell/Interpreter kann sein Programm von der Standardeingabe lesen \
                 (z. B. `... | sh`), der Inhalt ist nicht prüfbar"
            }
            ProgramSource::Opaque => {
                "Shell/Interpreter-Aufruf mit Optionen, die nicht sicher ausgewertet \
                 werden konnten"
            }
            ProgramSource::Code(_) => {
                "Shell/Interpreter führt Code aus einem Argument aus (`-c`, `-e`, ...)"
            }
            ProgramSource::CodeAndStdin(_) => {
                "Shell/Interpreter führt Code aus einem Argument aus (`-c`, `-e`, ...) \
                 und kann weiteren Code von der Standardeingabe lesen, der Inhalt ist nicht prüfbar"
            }
            ProgramSource::Operand => return None,
        })
    }

    /// This result for a call that may read stdin as well.
    fn also_reading_stdin(self) -> Self {
        match self {
            ProgramSource::Code(codes) => ProgramSource::CodeAndStdin(codes),
            ProgramSource::Operand => ProgramSource::Stdin,
            other => other,
        }
    }

    /// The code arguments of the call, whether or not it also reads stdin.
    pub(crate) fn codes(&self) -> &[String] {
        match self {
            ProgramSource::Code(codes) | ProgramSource::CodeAndStdin(codes) => codes,
            _ => &[],
        }
    }
}

/// How a program parses its options, as far as [`program_source`] needs to
/// know. Characters are short options; long options are listed without the
/// leading `--`. A long option that is in none of the lists makes the call
/// [`ProgramSource::Opaque`] (fail closed): the engine cannot tell whether
/// it swallows the next word, and guessing "no" would let an option value
/// pass for the script operand (`| bash -o errexit`).
struct OptionSpec {
    /// Short options that say "the first operand is the code" (POSIX
    /// shells' `-c`, also inside clusters such as `-xc`).
    code_operand: &'static str,
    /// Short options that make a shell or interpreter read its program from
    /// stdin (`-s`, csh `-t`/`-i`, Python/Node `-i`, PHP `-a`). In a shell
    /// with `+x` options, `+s` counts as well, on purpose: it only costs a
    /// confirmation.
    stdin_flag: &'static str,
    /// Short options whose value is code (`perl -e CODE`, `fish -c CODE`).
    code_value: &'static str,
    /// Short options whose value is a script or module to run (`python3 -m`).
    script_value: &'static str,
    /// Short options that take a value, attached (the rest of the cluster)
    /// or as the next word. When unsure whether an option takes a value, it
    /// belongs here: swallowing one word too many can only make a script
    /// operand look missing, which reads as "stdin" and escalates.
    value: &'static str,
    /// Short options that always take the *next word* as their value, even
    /// inside a cluster, while the rest of the cluster is still read as
    /// options (`bash -oc errexit CODE` runs `CODE`).
    next_word_value: &'static str,
    /// Options (among `value`) whose value names a shell option and may be
    /// that option's single letter: ksh93 reads `-oc`, `-o c` as `-c`. A
    /// one-letter value that is a code or stdin option counts as that
    /// option; a negated (`+o c`, `-o noc`) or case-folded one, or one
    /// naming a value-taking option, makes the call
    /// [`ProgramSource::Opaque`] (fail closed). The value is normalised
    /// first (`-`/`_` dropped, so `-o c_` is `-c`), and a multi-letter
    /// value must be a known option name, else the call is `Opaque` too
    /// (see [`letter_option`]).
    letter_name_value: &'static str,
    /// Short options followed by an optional run of digits, after which the
    /// rest of the cluster is still read as options (`perl -l0e CODE`,
    /// `ruby -W2e CODE`). A hexadecimal value (`perl -0x1ff`) makes the
    /// call [`ProgramSource::Opaque`]: hex digits include `e`.
    digit_value: &'static str,
    /// Short options whose value can only be attached and whose end is not
    /// known (`perl -Mstrict`, `ruby -Ku`). If the rest of the cluster
    /// contains a code, stdin or script option character, the call is
    /// [`ProgramSource::Opaque`] (fail closed): the program might read it
    /// as that option.
    attached_value: &'static str,
    /// Characters of `attached_value` that also make the program read code
    /// from stdin (`perl -d`: the debugger takes commands from stdin).
    attached_stdin: &'static str,
    /// Modules after `-m` that read code from stdin (`python3 -m code`,
    /// `-m pdb script.py`), with their submodules (`-m asyncio.__main__`).
    stdin_modules: &'static [&'static str],
    /// Whether `+x`-style options exist (`sh +x`, `bash +o history`).
    plus_options: bool,
    long_code: &'static [&'static str],
    long_script: &'static [&'static str],
    long_value: &'static [&'static str],
    long_flag: &'static [&'static str],
    /// Long options that make the program read its code from stdin.
    long_stdin: &'static [&'static str],
}

/// bash, dash and busybox ash: `-o`/`-O` always take the *next word* as
/// the option name, and the rest of the cluster is still read as options
/// (`bash -oc errexit CODE` runs `CODE`).
const BASH_LIKE_SHELL_OPTIONS: OptionSpec = OptionSpec {
    code_operand: "c",
    stdin_flag: "s",
    code_value: "",
    script_value: "",
    value: "",
    next_word_value: "oO",
    letter_name_value: "",
    digit_value: "",
    attached_value: "",
    attached_stdin: "",
    stdin_modules: &[],
    plus_options: true,
    long_code: &[],
    long_script: &[],
    long_value: &["rcfile", "init-file"],
    long_flag: &[
        "norc",
        "noprofile",
        "login",
        "posix",
        "noediting",
        "restricted",
        "verbose",
        "debugger",
        "dump-strings",
        "dump-po-strings",
        "version",
        "help",
    ],
    long_stdin: &[],
};

/// zsh and the ksh family: `-o`/`-O` take the *rest of the cluster* as the
/// option name if it is non-empty (`zsh -oerrexit -c CODE`), and the next
/// word only when they stand alone.
const KSH_LIKE_SHELL_OPTIONS: OptionSpec = OptionSpec {
    code_operand: "c",
    stdin_flag: "s",
    code_value: "",
    script_value: "",
    value: "oO",
    next_word_value: "",
    letter_name_value: "oO",
    digit_value: "",
    attached_value: "",
    attached_stdin: "",
    stdin_modules: &[],
    plus_options: true,
    long_code: &[],
    long_script: &[],
    long_value: &["rcfile", "init-file"],
    long_flag: &[
        "norc",
        "noprofile",
        "login",
        "posix",
        "noediting",
        "restricted",
        "verbose",
        "debugger",
        "dump-strings",
        "dump-po-strings",
        "version",
        "help",
    ],
    long_stdin: &[],
};

const FISH_OPTIONS: OptionSpec = OptionSpec {
    code_operand: "",
    stdin_flag: "",
    code_value: "cC",
    script_value: "",
    value: "dof",
    next_word_value: "",
    letter_name_value: "",
    digit_value: "",
    attached_value: "",
    attached_stdin: "",
    stdin_modules: &[],
    plus_options: false,
    long_code: &["command", "init-command"],
    long_script: &[],
    long_value: &[
        "debug",
        "debug-output",
        "features",
        "profile",
        "profile-startup",
    ],
    long_flag: &[
        "interactive",
        "login",
        "no-execute",
        "no-config",
        "private",
        "print-rusage-self",
        "print-debug-categories",
        "version",
        "help",
    ],
    long_stdin: &[],
};

const CSH_OPTIONS: OptionSpec = OptionSpec {
    code_operand: "c",
    stdin_flag: "sti",
    code_value: "",
    script_value: "",
    value: "",
    next_word_value: "",
    letter_name_value: "",
    digit_value: "",
    attached_value: "",
    attached_stdin: "",
    stdin_modules: &[],
    plus_options: false,
    long_code: &[],
    long_script: &[],
    long_value: &[],
    long_flag: &["version", "help"],
    long_stdin: &[],
};

/// `-i` keeps the interpreter in interactive mode after the script or code,
/// which reads further code from stdin.
const PYTHON_OPTIONS: OptionSpec = OptionSpec {
    code_operand: "",
    stdin_flag: "i",
    code_value: "c",
    script_value: "m",
    value: "WXQ",
    next_word_value: "",
    letter_name_value: "",
    digit_value: "",
    attached_value: "",
    attached_stdin: "",
    stdin_modules: &[
        "code", "pdb", "bpdb", "ipdb", "IPython", "idlelib", "ptpython", "bpython", "asyncio",
        "sqlite3",
    ],
    plus_options: false,
    long_code: &[],
    long_script: &[],
    long_value: &["check-hash-based-pycs"],
    long_flag: &["version", "help", "help-env", "help-xoptions", "help-all"],
    long_stdin: &[],
};

const PERL_OPTIONS: OptionSpec = OptionSpec {
    code_operand: "",
    stdin_flag: "",
    code_value: "eE",
    script_value: "",
    value: "I",
    next_word_value: "",
    letter_name_value: "",
    digit_value: "0l",
    attached_value: "CdDimMVx",
    attached_stdin: "d",
    stdin_modules: &[],
    plus_options: false,
    long_code: &[],
    long_script: &[],
    long_value: &[],
    long_flag: &["version", "help"],
    long_stdin: &[],
};

const RUBY_OPTIONS: OptionSpec = OptionSpec {
    code_operand: "",
    stdin_flag: "",
    code_value: "e",
    script_value: "",
    value: "CEIr",
    next_word_value: "",
    letter_name_value: "",
    digit_value: "0TW",
    attached_value: "FKx",
    attached_stdin: "",
    stdin_modules: &[],
    plus_options: false,
    long_code: &[],
    long_script: &[],
    long_value: &[
        "enable",
        "disable",
        "encoding",
        "external-encoding",
        "internal-encoding",
        "dump",
        "backtrace-limit",
        "crash-report",
        "parser",
    ],
    long_flag: &["version", "help", "verbose", "copyright", "yjit", "jit"],
    long_stdin: &[],
};

/// `-i`/`--interactive` opens the REPL after the script or code, which reads
/// further code from stdin.
const NODE_OPTIONS: OptionSpec = OptionSpec {
    code_operand: "",
    stdin_flag: "i",
    code_value: "ep",
    script_value: "",
    value: "Cr",
    next_word_value: "",
    letter_name_value: "",
    digit_value: "",
    attached_value: "",
    attached_stdin: "",
    stdin_modules: &[],
    plus_options: false,
    long_code: &["eval", "print"],
    long_script: &[],
    long_value: &[
        "require",
        "import",
        "loader",
        "experimental-loader",
        "input-type",
        "conditions",
        "env-file",
        "title",
    ],
    long_flag: &[
        "version",
        "help",
        "check",
        "no-warnings",
        "no-deprecation",
        "trace-warnings",
        "enable-source-maps",
    ],
    long_stdin: &["interactive"],
};

/// `-a` runs an interactive shell that reads code from stdin.
const PHP_OPTIONS: OptionSpec = OptionSpec {
    code_operand: "",
    stdin_flag: "a",
    code_value: "BERr",
    script_value: "Ff",
    value: "cdzSt",
    next_word_value: "",
    letter_name_value: "",
    digit_value: "",
    attached_value: "",
    attached_stdin: "",
    stdin_modules: &[],
    plus_options: false,
    long_code: &[],
    long_script: &[],
    long_value: &[],
    long_flag: &["version", "help", "info", "ini"],
    long_stdin: &[],
};

/// Shells with [`BASH_LIKE_SHELL_OPTIONS`]: `-c` makes the first operand
/// the code, `-s` reads stdin, `-o`/`+o` take the next word.
const BASH_LIKE_SHELLS: &[&str] = &["bash", "rbash", "dash", "ash"];

/// Shells with [`KSH_LIKE_SHELL_OPTIONS`]: like [`BASH_LIKE_SHELLS`], but
/// `-o`/`+o` take an attached value. Issue #60 adds the restricted variants
/// `rksh` (ksh93) and `rzsh` (zsh) and `oksh` (OpenBSD ksh, a pdksh
/// descendant).
const KSH_LIKE_SHELLS: &[&str] = &[
    "zsh", "rzsh", "ksh", "ksh93", "rksh", "mksh", "lksh", "pdksh", "oksh",
];

/// POSIX shells whose `-o` syntax is not known for certain: `sh` can be any
/// of the shells above, depending on the system. Both readings are
/// analysed and merged by [`merge_program_sources`] (fail closed).
const UNKNOWN_POSIX_SHELLS: &[&str] = &["sh", "yash", "posh"];

/// What kind of program `program` (lower-cased basename) is.
enum ProgramKind {
    WithOptions(&'static OptionSpec, bool),
    /// A shell whose option syntax may be either of the two.
    EitherShell(&'static OptionSpec, &'static OptionSpec),
    Source,
}

fn program_kind(program: &str) -> Option<ProgramKind> {
    let program = program.rsplit('/').next().unwrap_or(program);
    let program = program.to_ascii_lowercase();
    let program = program.as_str();
    // Issue #60: a versioned binary of a known shell (`bash5`, `bash-5.2`,
    // `zsh-5.9`, `ksh2020`, `ksh93u+m`) gets the family of its base name.
    // Only the exact name and shell base names are looked up, so this can
    // only classify more calls, never fewer.
    exact_program_kind(program)
        .or_else(|| versioned_shell_base(program).and_then(exact_program_kind))
}

/// Shell names whose versioned binaries (`<name><version>`) are recognised
/// by [`versioned_shell_base`].
fn known_shell_names() -> impl Iterator<Item = &'static str> {
    BASH_LIKE_SHELLS
        .iter()
        .chain(KSH_LIKE_SHELLS)
        .chain(UNKNOWN_POSIX_SHELLS)
        .chain(&["fish", "csh", "tcsh"])
        .copied()
}

/// The known shell `program` (lower-cased basename) is a versioned binary
/// of: the shell name, optionally `-` or `_`, then a version that starts
/// with a digit and contains only ASCII letters, digits, `.`, `+`, `-` and
/// `_` (`bash5`, `bash-5.2`, `zsh-5.9`, `ksh2020`, `ksh93u+m`). Requiring a
/// digit right after the name keeps unrelated names (`sha1sum`, `shred`,
/// `bashbug`) out.
fn versioned_shell_base(program: &str) -> Option<&'static str> {
    known_shell_names().find(|&shell| {
        program.strip_prefix(shell).is_some_and(|rest| {
            let version = rest
                .strip_prefix('-')
                .or_else(|| rest.strip_prefix('_'))
                .unwrap_or(rest);
            version.starts_with(|c: char| c.is_ascii_digit())
                && version
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '+' | '-' | '_'))
        })
    })
}

/// [`program_kind`] for an exact lower-cased basename.
fn exact_program_kind(program: &str) -> Option<ProgramKind> {
    if BASH_LIKE_SHELLS.contains(&program) {
        return Some(ProgramKind::WithOptions(&BASH_LIKE_SHELL_OPTIONS, true));
    }
    if KSH_LIKE_SHELLS.contains(&program) {
        return Some(ProgramKind::WithOptions(&KSH_LIKE_SHELL_OPTIONS, true));
    }
    if UNKNOWN_POSIX_SHELLS.contains(&program) {
        return Some(ProgramKind::EitherShell(
            &BASH_LIKE_SHELL_OPTIONS,
            &KSH_LIKE_SHELL_OPTIONS,
        ));
    }
    let interpreter = |spec| Some(ProgramKind::WithOptions(spec, false));
    match program {
        "fish" => Some(ProgramKind::WithOptions(&FISH_OPTIONS, true)),
        "csh" | "tcsh" => Some(ProgramKind::WithOptions(&CSH_OPTIONS, true)),
        "perl" => interpreter(&PERL_OPTIONS),
        "ruby" => interpreter(&RUBY_OPTIONS),
        "node" | "nodejs" => interpreter(&NODE_OPTIONS),
        "php" => interpreter(&PHP_OPTIONS),
        "source" | "." => Some(ProgramKind::Source),
        // `python`, `python3`, `python3.12`, `pypy3`, ...
        _ if ["python", "pypy"].iter().any(|name| {
            program
                .strip_prefix(name)
                .is_some_and(|v| v.chars().all(|c| c.is_ascii_digit() || c == '.'))
        }) =>
        {
            interpreter(&PYTHON_OPTIONS)
        }
        _ => None,
    }
}

/// Whether `literal` (after wrappers and `sudo`) runs a known shell or
/// `source`/`.` — a program whose stdin program is shell code. Interpreters
/// (`python3`, `perl`, ...) and unclassified names are not.
pub(super) fn is_shell_program(literal: &str) -> bool {
    let resolved = resolve_effective_command(literal);
    let Some(program) = resolved.split_whitespace().next() else {
        return false;
    };
    matches!(
        program_kind(program),
        Some(
            ProgramKind::WithOptions(_, true) | ProgramKind::EitherShell(..) | ProgramKind::Source
        )
    )
}

/// [`program_source`] of a segment's `literal` text, with the code found in
/// its further resolved forms (see
/// [`resolved_segment_forms`](super::resolved_segment_forms)) added (Issue
/// #1208): code behind an option value that is a substitution (`sudo -p $(x)
/// bash -c '…'`) only shows in the form that keeps it. Such code is added
/// to a `Stdin` result of the literal text as well, and it replaces an
/// `Opaque` one: both ask, and the code is checked in addition.
pub(crate) fn program_source_in_forms(literal: &str, resolved: &[String]) -> Option<ProgramSource> {
    let mut extra: Vec<String> = Vec::new();
    for form in resolved.iter().skip(1) {
        if let Some(source) = program_source(form) {
            extra.extend(source.codes().iter().cloned());
        }
    }
    match program_source(literal) {
        Some(source @ (ProgramSource::Code(_) | ProgramSource::CodeAndStdin(_))) => {
            let reads_stdin = matches!(source, ProgramSource::CodeAndStdin(_));
            let mut codes = source.codes().to_vec();
            for code in extra {
                if !codes.contains(&code) {
                    codes.push(code);
                }
            }
            Some(ProgramSource::with_stdin(codes, reads_stdin))
        }
        None | Some(ProgramSource::Operand | ProgramSource::Opaque) if !extra.is_empty() => {
            Some(ProgramSource::Code(extra))
        }
        Some(ProgramSource::Stdin) if !extra.is_empty() => Some(ProgramSource::CodeAndStdin(extra)),
        other => other,
    }
}

/// Analyses one segment that starts (after wrappers, `sudo` and variable
/// assignments) with a shell, a script interpreter, or `source`/`.`, and
/// says where the program it runs comes from. Returns `None` for any other
/// command. `literal` as for
/// [`opaque_command_word_reason`](super::opaque_command_word_reason).
///
/// Options are parsed per program ([`OptionSpec`]), so option values
/// (`bash -o errexit`, `python3 -W ignore`), `+` options (`sh +x`) and an
/// option before `-c` (`bash -e -c CODE`) are not mistaken for the script
/// operand or missed.
pub(crate) fn program_source(literal: &str) -> Option<ProgramSource> {
    let resolved = resolve_effective_command(literal);
    let program = resolved.split_whitespace().next()?;
    let Some(kind) = program_kind(program) else {
        return unclassified_shell_source(program, &resolved);
    };
    let Ok(words) = shell_words::split(&resolved) else {
        return Some(ProgramSource::Opaque);
    };
    let args = words.get(1..).unwrap_or_default();
    let source = analyse_program(&kind, args);
    // Once more with the expansions that can become several words marked
    // (see `mark_splitting_expansions`): that reading only adds stdin.
    let splits_to_stdin = mark_splitting_expansions(&resolved)
        .and_then(|marked| shell_words::split(&marked).ok())
        .is_some_and(|words| {
            matches!(
                analyse_program(&kind, words.get(1..).unwrap_or_default()),
                ProgramSource::Stdin | ProgramSource::CodeAndStdin(_)
            )
        });
    Some(if splits_to_stdin {
        source.also_reading_stdin()
    } else {
        source
    })
}

fn analyse_program(kind: &ProgramKind, args: &[String]) -> ProgramSource {
    match *kind {
        ProgramKind::Source => {
            // A leading `--` ends the options of `source` and `.`.
            let operands = match args.split_first() {
                Some((first, rest)) if first == "--" => rest,
                _ => args,
            };
            if rest_names_stdin(operands) {
                ProgramSource::Stdin
            } else {
                ProgramSource::Operand
            }
        }
        ProgramKind::WithOptions(spec, is_shell) => analyse_options(spec, is_shell, args),
        ProgramKind::EitherShell(a, b) => merge_program_sources(
            analyse_options(a, true, args),
            analyse_options(b, true, args),
        ),
    }
}

/// Basenames that end in `sh` but are not shells, so the fail-closed
/// fallback in [`unclassified_shell_source`] leaves them alone. `ssh` and
/// its relatives take a cipher with `-c`; `chsh -s` sets a login shell; the
/// others are ordinary commands and shell builtins whose `-c`/`-s` (if any)
/// has nothing to do with running code.
const NON_SHELL_SH_NAMES: &[&str] = &[
    "ssh", "autossh", "lsh", "chsh", "lchsh", "ypchsh", "flush", "fdflush", "crash", "push",
    "publish", "refresh", "rehash", "hash", "finish",
];

/// Issue #60: fail-closed fallback for a command whose basename looks like a
/// shell [`program_kind`] does not know (`mysh`, `pwsh`, `xonsh`, ...): it
/// ends in `sh`, consists only of ASCII letters, digits, `-` and `_` (so
/// `deploy.sh` and other script files are not covered), and is not in
/// [`NON_SHELL_SH_NAMES`].
///
/// Such a call is only flagged when it carries a short option cluster with
/// `c` or `s` (`-c`, `-s`, `-xc`, `+s`) before `--`. It is then read like
/// `sh` (both option readings, merged fail closed): code found that way is
/// returned as [`ProgramSource::Code`], so it is evaluated recursively and a
/// `Deny` rule still applies; otherwise it is at least
/// [`ProgramSource::Stdin`] or [`ProgramSource::Opaque`], i.e. `Confirm`.
/// Any other call returns `None`, exactly as before.
fn unclassified_shell_source(program: &str, resolved: &str) -> Option<ProgramSource> {
    let name = program.rsplit('/').next().unwrap_or(program);
    let name = name.to_ascii_lowercase();
    let looks_like_shell = name.len() > 2
        && name.ends_with("sh")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        && !NON_SHELL_SH_NAMES.contains(&name.as_str());
    if !looks_like_shell {
        return None;
    }
    let words = shell_words::split(resolved)
        .unwrap_or_else(|_| resolved.split_whitespace().map(str::to_string).collect());
    let args = words.get(1..).unwrap_or_default();
    let has_code_or_stdin_option = args
        .iter()
        .take_while(|arg| arg.as_str() != "--")
        .any(|arg| {
            let cluster = arg
                .strip_prefix('-')
                .filter(|rest| !rest.starts_with('-'))
                .or_else(|| arg.strip_prefix('+'));
            cluster.is_some_and(|c| c.contains(['c', 's']))
        });
    if !has_code_or_stdin_option {
        return None;
    }
    Some(
        match merge_program_sources(
            analyse_options(&BASH_LIKE_SHELL_OPTIONS, true, args),
            analyse_options(&KSH_LIKE_SHELL_OPTIONS, true, args),
        ) {
            source @ (ProgramSource::Code(_)
            | ProgramSource::CodeAndStdin(_)
            | ProgramSource::Stdin) => source,
            ProgramSource::Operand | ProgramSource::Opaque => ProgramSource::Opaque,
        },
    )
}

/// Merges two readings of the same call into one that is at least as
/// strict as each (fail closed): the code of both readings if either finds
/// code, and stdin if either reads it (the engine adds a `Confirm` floor for
/// code and evaluates each part, so a `Deny` behind either reading still
/// applies). Stdin next to a script operand stays stdin, so a here-string is
/// still checked. Otherwise the common result if both agree, and
/// [`ProgramSource::Opaque`] if not.
fn merge_program_sources(a: ProgramSource, b: ProgramSource) -> ProgramSource {
    let has_code =
        |s: &ProgramSource| matches!(s, ProgramSource::Code(_) | ProgramSource::CodeAndStdin(_));
    if has_code(&a) || has_code(&b) {
        let reads_stdin = [&a, &b]
            .iter()
            .any(|s| matches!(s, ProgramSource::CodeAndStdin(_) | ProgramSource::Stdin));
        let mut codes = a.codes().to_vec();
        for code in b.codes() {
            if !codes.contains(code) {
                codes.push(code.clone());
            }
        }
        return ProgramSource::with_stdin(codes, reads_stdin);
    }
    if matches!(
        (&a, &b),
        (ProgramSource::Stdin, ProgramSource::Operand)
            | (ProgramSource::Operand, ProgramSource::Stdin)
    ) {
        ProgramSource::Stdin
    } else if a == b {
        a
    } else {
        ProgramSource::Opaque
    }
}

/// Option names (normalised: lower case, without `-`/`_`) that zsh and the
/// ksh family accept for `-o`/`+o` and that do not change where the shell
/// reads its program from. Any other multi-letter name makes the call
/// [`ProgramSource::Opaque`] (fail closed): the shell might read it as a
/// short option (ksh93 ignores `-`/`_` in names, so `-o c_` means `-c`),
/// as an abbreviation, or as a name this list does not know yet.
const KNOWN_SHELL_OPTION_NAMES: &[&str] = &[
    // ksh93, mksh and the POSIX `set -o` names.
    "allexport",
    "bgnice",
    "braceexpand",
    "emacs",
    "errexit",
    "errtrace",
    "functrace",
    "globstar",
    "gmacs",
    "hashall",
    "histexpand",
    "history",
    "ignoreeof",
    "inheritxtrace",
    "interactive",
    "keyword",
    "letoctal",
    "login",
    "markdirs",
    "monitor",
    "multiline",
    "noclobber",
    "noexec",
    "noglob",
    "nohup",
    "nolog",
    "notify",
    "nounset",
    "physical",
    "pipefail",
    "posix",
    "privileged",
    "restricted",
    "sh",
    "showme",
    "trackall",
    "utf8mode",
    "verbose",
    "vi",
    "viesccomplete",
    "viraw",
    "vitabcomplete",
    "xtrace",
    // zsh (names that are not already listed above).
    "aliases",
    "alwayslastprompt",
    "alwaystoend",
    "appendhistory",
    "autocd",
    "autolist",
    "automenu",
    "autonamedirs",
    "autoparamkeys",
    "autoparamslash",
    "autopushd",
    "autoremoveslash",
    "autoresume",
    "badpattern",
    "banghist",
    "bareglobqual",
    "bashautolist",
    "bashrematch",
    "beep",
    "braceccl",
    "bsdecho",
    "caseglob",
    "casematch",
    "cbases",
    "cdablevars",
    "chasedots",
    "chaselinks",
    "checkjobs",
    "checkrunningjobs",
    "clobber",
    "combiningchars",
    "completealiases",
    "completeinword",
    "correct",
    "correctall",
    "cprecedences",
    "cshjunkiehistory",
    "cshjunkieloops",
    "cshjunkiequotes",
    "cshnullcmd",
    "cshnullglob",
    "equals",
    "errreturn",
    "evallineno",
    "exec",
    "extendedglob",
    "extendedhistory",
    "flowcontrol",
    "functionargzero",
    "glob",
    "globalexport",
    "globalrcs",
    "globassign",
    "globcomplete",
    "globdots",
    "globsubst",
    "hashcmds",
    "hashdirs",
    "hashexecutablesonly",
    "hashlistall",
    "histallowclobber",
    "histbeep",
    "histexpiredupsfirst",
    "histfcntllock",
    "histfindnodups",
    "histignorealldups",
    "histignoredups",
    "histignorespace",
    "histlexwords",
    "histnofunctions",
    "histnostore",
    "histreduceblanks",
    "histsavebycopy",
    "histsavenodups",
    "histsubstpattern",
    "histverify",
    "hup",
    "ignorebraces",
    "ignoreclosebraces",
    "incappendhistory",
    "incappendhistorytime",
    "interactivecomments",
    "ksharrays",
    "kshautoload",
    "kshglob",
    "kshoptionprint",
    "kshtypeset",
    "kshzerosubscript",
    "listambiguous",
    "listbeep",
    "listpacked",
    "listrowsfirst",
    "listtypes",
    "localloops",
    "localoptions",
    "localpatterns",
    "localtraps",
    "longlistjobs",
    "magicequalsubst",
    "mailwarning",
    "menucomplete",
    "multibyte",
    "multifuncdef",
    "multios",
    "nomatch",
    "nullglob",
    "numericglobsort",
    "octalzeroes",
    "overstrike",
    "pathdirs",
    "pathscript",
    "posixaliases",
    "posixargzero",
    "posixbuiltins",
    "posixcd",
    "posixidentifiers",
    "posixjobs",
    "posixstrings",
    "posixtraps",
    "printeightbit",
    "printexitvalue",
    "promptbang",
    "promptcr",
    "promptpercent",
    "promptsp",
    "promptsubst",
    "pushdignoredups",
    "pushdminus",
    "pushdsilent",
    "pushdtohome",
    "rcexpandparam",
    "rcquotes",
    "rcs",
    "recexact",
    "rematchpcre",
    "rmstarsilent",
    "rmstarwait",
    "sharehistory",
    "shfileexpansion",
    "shglob",
    "shnullcmd",
    "shoptionletters",
    "shortloops",
    "shortrepeat",
    "shwordsplit",
    "singlecommand",
    "singlelinezle",
    "sourcetrace",
    "sunkeyboardhack",
    "transientrprompt",
    "trapsasync",
    "typesetsilent",
    "typesettounset",
    "unset",
    "warncreateglobal",
    "warnnestedvar",
    "zle",
];

/// Option names (normalised as above) that make the shell read its program
/// from stdin, like `-s`: zsh's `SHIN_STDIN`, mksh's `stdin`.
const STDIN_SHELL_OPTION_NAMES: &[&str] = &["shinstdin", "stdin"];

/// What an option name given to `-o` means (see
/// [`OptionSpec::letter_name_value`]).
enum LetterOption {
    CodeOperand,
    Stdin,
    Opaque,
}

/// Reads `name`, the value of an `-o`-style option (`minus` is false for
/// `+o`). The name is normalised first, the way ksh93 and zsh compare
/// option names: `-`/`_` are dropped (`no-c`, `c_` → `noc`, `c`) and a
/// leading `no` negates.
///
/// - A known option name ([`KNOWN_SHELL_OPTION_NAMES`]) or a harmless
///   single letter (`x`) gives `None`.
/// - A name meaning "read from stdin" ([`STDIN_SHELL_OPTION_NAMES`]) or the
///   letter of a stdin option gives `Stdin`, the letter of the code option
///   gives `CodeOperand`.
/// - Everything else fails closed (`Opaque`): an unknown multi-letter name,
///   an empty name, or a negated (`+o c`, `-o no-c`), case-folded (`-o C`)
///   or value-taking (`-o o`) dangerous letter.
fn letter_option(spec: &OptionSpec, name: &str, minus: bool) -> Option<LetterOption> {
    let normalised: String = name.chars().filter(|&c| c != '-' && c != '_').collect();
    let lower = normalised.to_ascii_lowercase();
    let (negated, stripped) = match lower.strip_prefix("no") {
        Some(rest) => (true, rest),
        None => (false, lower.as_str()),
    };
    if STDIN_SHELL_OPTION_NAMES.contains(&lower.as_str()) {
        return Some(if minus {
            LetterOption::Stdin
        } else {
            LetterOption::Opaque
        });
    }
    if negated && STDIN_SHELL_OPTION_NAMES.contains(&stripped) {
        return Some(LetterOption::Opaque);
    }
    if KNOWN_SHELL_OPTION_NAMES.contains(&lower.as_str())
        || (negated && KNOWN_SHELL_OPTION_NAMES.contains(&stripped))
    {
        return None;
    }
    // Single letter, case kept (ksh93 option letters are case-sensitive).
    let letter = if normalised.chars().count() == 1 {
        normalised.as_str()
    } else if negated && stripped.chars().count() == 1 {
        &normalised[2..]
    } else {
        return Some(LetterOption::Opaque);
    };
    let negated = letter.len() < normalised.len();
    let c = letter.chars().next()?;
    let dangerous = |d: char| {
        spec.code_operand.contains(d)
            || spec.stdin_flag.contains(d)
            || spec.code_value.contains(d)
            || spec.script_value.contains(d)
            || spec.value.contains(d)
            || spec.next_word_value.contains(d)
            || spec.attached_value.contains(d)
            || spec.digit_value.contains(d)
    };
    let folded = |d: char| dangerous(d.to_ascii_lowercase()) || dangerous(d.to_ascii_uppercase());
    if !dangerous(c) {
        return folded(c).then_some(LetterOption::Opaque);
    }
    if negated || !minus {
        return Some(LetterOption::Opaque);
    }
    if spec.code_operand.contains(c) {
        Some(LetterOption::CodeOperand)
    } else if spec.stdin_flag.contains(c) {
        Some(LetterOption::Stdin)
    } else {
        Some(LetterOption::Opaque)
    }
}

fn analyse_options(spec: &OptionSpec, is_shell: bool, args: &[String]) -> ProgramSource {
    let mut codes: Vec<String> = Vec::new();
    let mut code_operand = false;
    let mut stdin = false;
    let mut script = false;
    let mut i = 0usize;

    // Takes an option's value: the rest of the cluster if non-empty, else
    // the next word. `None` if the value is missing.
    let take_value = |attached: &str, i: &mut usize| -> Option<String> {
        if !attached.is_empty() {
            return Some(attached.to_string());
        }
        let value = args.get(*i).cloned();
        if value.is_some() {
            *i += 1;
        }
        value
    };

    while i < args.len() {
        let arg = args[i].as_str();
        i += 1;
        if arg == "--" {
            break;
        }
        if arg == "-" {
            // A shell treats a lone `-` like `--`; an interpreter reads its
            // program from stdin.
            if !is_shell {
                stdin = true;
            }
            break;
        }
        if let Some(long) = arg.strip_prefix("--") {
            let (name, inline) = match long.split_once('=') {
                Some((name, value)) => (name, Some(value.to_string())),
                None => (long, None),
            };
            let in_list = |list: &[&str]| list.contains(&name);
            if in_list(spec.long_stdin) {
                stdin = true;
            } else if in_list(spec.long_code) {
                match inline.or_else(|| take_value("", &mut i)) {
                    Some(code) => codes.push(code),
                    None => return ProgramSource::Opaque,
                }
            } else if in_list(spec.long_script) || in_list(spec.long_value) {
                script |= in_list(spec.long_script);
                let value = inline.or_else(|| take_value("", &mut i));
                stdin |= value.is_some_and(|v| is_stdin_path(&v));
            } else if !in_list(spec.long_flag) {
                return ProgramSource::Opaque;
            }
            continue;
        }
        let cluster = match arg.strip_prefix('-') {
            Some(cluster) => cluster,
            None => match arg.strip_prefix('+') {
                Some(cluster) if spec.plus_options && !cluster.is_empty() => cluster,
                // First operand: options end here.
                _ => {
                    i -= 1;
                    break;
                }
            },
        };
        let minus = arg.starts_with('-');
        // Bytes of the cluster already consumed as a digit value.
        let mut skip = 0usize;
        for (pos, c) in cluster.char_indices() {
            if skip > 0 {
                skip -= c.len_utf8();
                continue;
            }
            let attached = &cluster[pos + c.len_utf8()..];
            if spec.code_operand.contains(c) {
                code_operand = true;
            } else if spec.stdin_flag.contains(c) {
                stdin = true;
            } else if spec.code_value.contains(c) {
                match take_value(attached, &mut i) {
                    Some(code) => codes.push(code),
                    None => return ProgramSource::Opaque,
                }
                break;
            } else if spec.script_value.contains(c) || spec.value.contains(c) {
                script |= spec.script_value.contains(c);
                let value = take_value(attached, &mut i);
                stdin |= value.as_deref().is_some_and(is_stdin_path);
                if c == 'm' {
                    stdin |= value.as_deref().is_some_and(|module| {
                        let package = module.split('.').next().unwrap_or(module);
                        spec.stdin_modules.contains(&package)
                    });
                }
                if spec.letter_name_value.contains(c) {
                    match value.as_deref().and_then(|v| letter_option(spec, v, minus)) {
                        Some(LetterOption::CodeOperand) => code_operand = true,
                        Some(LetterOption::Stdin) => stdin = true,
                        Some(LetterOption::Opaque) => return ProgramSource::Opaque,
                        None => {}
                    }
                }
                break;
            } else if spec.next_word_value.contains(c) {
                stdin |= take_value("", &mut i).is_some_and(|v| is_stdin_path(&v));
            } else if spec.digit_value.contains(c) {
                if c == '0' && attached.starts_with(['x', 'X']) {
                    return ProgramSource::Opaque;
                }
                let digits = attached.len()
                    - attached
                        .trim_start_matches(|d: char| d.is_ascii_digit())
                        .len();
                skip = digits;
            } else if spec.attached_value.contains(c) {
                let dangerous = |d: char| {
                    spec.code_operand.contains(d)
                        || spec.code_value.contains(d)
                        || spec.stdin_flag.contains(d)
                        || spec.script_value.contains(d)
                };
                stdin |= spec.attached_stdin.contains(c);
                if attached.contains(dangerous) {
                    return ProgramSource::Opaque;
                }
                stdin |= is_stdin_path(attached);
                break;
            }
        }
    }

    let rest = &args[i.min(args.len())..];
    source_of_rest(codes, code_operand, stdin, script, rest)
}

/// The result of [`analyse_options`] once the options are read: `rest` are
/// the words after them.
fn source_of_rest(
    mut codes: Vec<String>,
    code_operand: bool,
    stdin: bool,
    script: bool,
    rest: &[String],
) -> ProgramSource {
    if code_operand {
        match rest.first() {
            Some(code) => codes.push(code.clone()),
            None if codes.is_empty() => return ProgramSource::Opaque,
            None => {}
        }
    }
    if !codes.is_empty() {
        // Stdin counts only when an option says so: operands after the code
        // are its arguments, which the program does not read as code.
        return ProgramSource::with_stdin(codes, stdin);
    }
    // Conservative: any argument naming stdin counts, even one meant for
    // the script (`bash x.sh /dev/stdin`) — that only costs a confirmation.
    if stdin || rest_names_stdin(rest) {
        return ProgramSource::Stdin;
    }
    if script || !rest.is_empty() {
        ProgramSource::Operand
    } else {
        ProgramSource::Stdin
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_merge_of_code_and_stdin_keeps_both() {
        let code = || ProgramSource::Code(vec!["rm x".to_string()]);
        let both = ProgramSource::CodeAndStdin(vec!["rm x".to_string()]);
        assert_eq!(merge_program_sources(code(), ProgramSource::Stdin), both);
        assert_eq!(merge_program_sources(ProgramSource::Stdin, code()), both);
        assert_eq!(merge_program_sources(code(), code()), code());
    }
}
