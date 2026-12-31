//! Shells, script interpreters and `source`/`.`: where the program they run
//! comes from (code argument, stdin or a script operand), read from each
//! program's own option syntax.

use super::python_modules::{is_stdin_module, module_operands, module_reads_stdin};
use super::shell_option_names::{letter_option, LetterOption};
use super::stdin_path::{
    arguments_name_stdin, can_split, has_expansion, is_stdin_path, mark_expansions,
    rest_names_stdin, unmarked,
};
use super::{normalize_blanks, resolve_effective_command, strip_substitutions_with};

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
    /// `python3 -m pdb script.py`), or may be read from there because an
    /// expansion in the options or the script word can stand for anything, or
    /// a Python module name contains an expansion or pattern, quoted or not
    /// (see [`expansion_reads_stdin`]); its text never appears in the command.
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
            ProgramSource::Operand | ProgramSource::Opaque => ProgramSource::Stdin,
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
pub(super) struct OptionSpec {
    /// Short options that say "the first operand is the code" (POSIX
    /// shells' `-c`, also inside clusters such as `-xc`).
    pub(super) code_operand: &'static str,
    /// Short options that make a shell or interpreter read its program from
    /// stdin (`-s`, csh `-t`/`-i`, Python/Node `-i`, PHP `-a`). In a shell
    /// with `+x` options, `+s` counts as well, on purpose: it only costs a
    /// confirmation.
    pub(super) stdin_flag: &'static str,
    /// Short options whose value is code (`perl -e CODE`, `fish -c CODE`).
    pub(super) code_value: &'static str,
    /// Short options whose value is a script or module to run (`python3 -m`).
    pub(super) script_value: &'static str,
    /// Short options that take a value, attached (the rest of the cluster)
    /// or as the next word. When unsure whether an option takes a value, it
    /// belongs here: swallowing one word too many can only make a script
    /// operand look missing, which reads as "stdin" and escalates.
    pub(super) value: &'static str,
    /// Short options that always take the *next word* as their value, even
    /// inside a cluster, while the rest of the cluster is still read as
    /// options (`bash -oc errexit CODE` runs `CODE`).
    pub(super) next_word_value: &'static str,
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
    pub(super) digit_value: &'static str,
    /// Short options whose value can only be attached and whose end is not
    /// known (`perl -Mstrict`, `ruby -Ku`). If the rest of the cluster
    /// contains a code, stdin or script option character, the call is
    /// [`ProgramSource::Opaque`] (fail closed): the program might read it
    /// as that option.
    pub(super) attached_value: &'static str,
    /// Characters of `attached_value` that also make the program read code
    /// from stdin (`perl -d`: the debugger takes commands from stdin).
    attached_stdin: &'static str,
    /// Modules after `-m` that read code from stdin (`python3 -m code`,
    /// `-m pdb script.py`), with their submodules (`-m asyncio.__main__`).
    /// Where the list is not empty, a module name with an expansion or a
    /// pattern counts as one of them.
    pub(super) stdin_modules: &'static [&'static str],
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
    let source = analyse_program(&kind, args).source;
    Some(if expansion_reads_stdin(literal) {
        source.also_reading_stdin()
    } else {
        source
    })
}

/// Whether a shell, interpreter or `source` call may read stdin because of
/// an expansion: one that can turn into several words stands in an option,
/// an option value, the script word or the code word of `-c`, an option word
/// has any expansion, quoted or not (its letters are unknown), or a Python
/// module name has an expansion or pattern (see [`analyse_options`]). The
/// arguments of a script or module do not count, except the words up to the
/// script of a module that runs one (see [`module_operands`]).
///
/// Command substitutions are read three times: as the expansion `$_`, in the
/// quotes they stand in; as nothing, so that one in front of the program does
/// not hide it; and as nothing in front of the program word only, so that the
/// later ones still count.
fn expansion_reads_stdin(command: &str) -> bool {
    let expanded = strip_substitutions_with(command, "$_").0;
    let dropped = strip_substitutions_with(command, "").0;
    [expanded, dropped, drop_leading_substitutions(command)]
        .iter()
        .any(|text| marked_text_reads_stdin(&resolve_effective_command(&normalize_blanks(text))))
}

/// Stands for a substitution until its reading is chosen.
const SUBSTITUTION: char = '\u{e004}';

/// `command` with nothing in place of the substitutions in front of the first
/// word that names a program, and `$_` in place of the later ones.
fn drop_leading_substitutions(command: &str) -> String {
    let (text, _) = strip_substitutions_with(command, &SUBSTITUTION.to_string());
    let mut out = String::with_capacity(text.len());
    let mut behind_program = false;
    for (index, chunk) in text.split(SUBSTITUTION).enumerate() {
        if index > 0 && behind_program {
            out.push_str("$_");
        }
        behind_program = behind_program
            || chunk.split_whitespace().any(|word| {
                // An assignment is no program word, whatever its value.
                !word.contains('=') && program_kind(word.trim_matches(['"', '\''])).is_some()
            });
        out.push_str(chunk);
    }
    out
}

/// [`expansion_reads_stdin`] for one reading of the substitutions.
fn marked_text_reads_stdin(resolved: &str) -> bool {
    let Some(kind) = resolved.split_whitespace().next().and_then(program_kind) else {
        return false;
    };
    let Ok(marked) = shell_words::split(&mark_expansions(resolved)) else {
        return false;
    };
    let marked = marked.get(1..).unwrap_or_default();
    let words: Vec<String> = marked.iter().map(|word| unmarked(word)).collect();
    let analysis = analyse_program(&kind, &words);
    // The words behind a Python module are its arguments, unless the module
    // runs a script file: then the words up to the script can become it.
    let options_end = analysis
        .module
        .as_ref()
        .map_or(analysis.options_end, |module| {
            module.end.min(analysis.options_end)
        });
    let module_splits = analysis.module.as_ref().is_some_and(|module| {
        module_operands(&module.name, &words[module.end..])
            .iter()
            .zip(&marked[module.end..])
            .any(|(_, word)| can_split(word, false))
    });
    module_splits
        || matches!(
            analysis.source,
            ProgramSource::Stdin | ProgramSource::CodeAndStdin(_)
        )
        || marked.iter().enumerate().any(|(index, word)| {
            let is_option_word = words[index].starts_with(['-', '+']);
            (index < options_end
                && (can_split(word, true) || (is_option_word && has_expansion(word))))
                || (Some(index) == analysis.script_word && can_split(word, false))
        })
}

/// What [`analyse_program`] reads from the words behind a program name.
struct Analysis {
    source: ProgramSource,
    /// The words before this index are options and option values.
    options_end: usize,
    /// The word that is the script, the file to read or the code behind
    /// `-c`, if there is one.
    script_word: Option<usize>,
    /// The Python module behind `-m`, if there is one.
    module: Option<Module>,
}

/// The module of `-m`.
struct Module {
    name: String,
    /// The index of the first word behind the name.
    end: usize,
}

impl Analysis {
    /// A call whose words cannot be told apart: all of them may be options.
    fn opaque(words: usize) -> Analysis {
        Analysis {
            source: ProgramSource::Opaque,
            options_end: words,
            script_word: None,
            module: None,
        }
    }
}

fn analyse_program(kind: &ProgramKind, args: &[String]) -> Analysis {
    match *kind {
        ProgramKind::Source => {
            // A leading `--` ends the options of `source` and `.`.
            let options_end = usize::from(args.first().is_some_and(|first| first == "--"));
            let operands = &args[options_end..];
            let source = if rest_names_stdin(operands) {
                ProgramSource::Stdin
            } else {
                ProgramSource::Operand
            };
            Analysis {
                source,
                options_end,
                script_word: (!operands.is_empty()).then_some(options_end),
                module: None,
            }
        }
        ProgramKind::WithOptions(spec, is_shell) => analyse_options(spec, is_shell, args),
        ProgramKind::EitherShell(a, b) => {
            let a = analyse_options(a, true, args);
            let b = analyse_options(b, true, args);
            Analysis {
                source: merge_program_sources(a.source, b.source),
                options_end: a.options_end.max(b.options_end),
                script_word: a.script_word.max(b.script_word),
                module: a.module.or(b.module),
            }
        }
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
            analyse_options(&BASH_LIKE_SHELL_OPTIONS, true, args).source,
            analyse_options(&KSH_LIKE_SHELL_OPTIONS, true, args).source,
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

fn analyse_options(spec: &OptionSpec, is_shell: bool, args: &[String]) -> Analysis {
    let mut analysis = analyse_words(spec, is_shell, args);
    if let Some(module) = &analysis.module {
        if module_reads_stdin(spec, &module.name, &args[module.end..]) {
            analysis.source = analysis.source.also_reading_stdin();
        }
    }
    analysis
}

/// [`analyse_options`] without what a module does with its arguments. The
/// words behind a module are still read as options, so that they never ask
/// less than an option would; but only a written name of stdin among them
/// counts as reading it.
fn analyse_words(spec: &OptionSpec, is_shell: bool, args: &[String]) -> Analysis {
    let mut module: Option<Module> = None;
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
                    None => return opaque_behind(module, args),
                }
            } else if in_list(spec.long_script) || in_list(spec.long_value) {
                script |= in_list(spec.long_script);
                let value = inline.or_else(|| take_value("", &mut i));
                stdin |= value.is_some_and(|v| value_names_stdin(&module, &v));
            } else if !in_list(spec.long_flag) {
                return opaque_behind(module, args);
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
                stdin |= module.is_none();
            } else if spec.code_value.contains(c) {
                match take_value(attached, &mut i) {
                    Some(code) => codes.push(code),
                    None => return opaque_behind(module, args),
                }
                break;
            } else if spec.script_value.contains(c) || spec.value.contains(c) {
                script |= spec.script_value.contains(c);
                let value = take_value(attached, &mut i);
                stdin |= value
                    .as_deref()
                    .is_some_and(|v| value_names_stdin(&module, v));
                if c == 'm' && module.is_none() {
                    stdin |= value
                        .as_deref()
                        .is_some_and(|name| is_stdin_module(spec, name));
                    module = value.clone().map(|name| Module { name, end: i });
                }
                if spec.letter_name_value.contains(c) {
                    match value.as_deref().and_then(|v| letter_option(spec, v, minus)) {
                        Some(LetterOption::CodeOperand) => code_operand = true,
                        Some(LetterOption::Stdin) => stdin = true,
                        Some(LetterOption::Opaque) => return opaque_behind(module, args),
                        None => {}
                    }
                }
                break;
            } else if spec.next_word_value.contains(c) {
                stdin |= take_value("", &mut i).is_some_and(|v| is_stdin_path(&v));
            } else if spec.digit_value.contains(c) {
                if c == '0' && attached.starts_with(['x', 'X']) {
                    return opaque_behind(module, args);
                }
                let digits = attached.len()
                    - attached
                        .trim_start_matches(|d: char| d.is_ascii_digit())
                        .len();
                skip = digits;
            } else if spec.attached_value.contains(c) {
                match attached_value_reads_stdin(spec, c, attached) {
                    Some(reads) => stdin |= reads,
                    None => return opaque_behind(module, args),
                }
                break;
            }
        }
    }

    let options_end = i.min(args.len());
    let rest = &args[options_end..];
    // Behind a module or code given as a value, the first operand is an
    // argument of it, not a script word.
    let has_script_word = code_operand || (codes.is_empty() && !script);
    Analysis {
        script_word: (has_script_word && !rest.is_empty()).then_some(options_end),
        options_end,
        module,
        source: source_of_rest(codes, code_operand, stdin, script, rest),
    }
}

/// [`Analysis::opaque`] for a call whose module is known already.
fn opaque_behind(module: Option<Module>, args: &[String]) -> Analysis {
    Analysis {
        module,
        ..Analysis::opaque(args.len())
    }
}

/// Whether the short option `c` with its `attached` value makes the program
/// read stdin; `None` if the value holds letters that would run code.
fn attached_value_reads_stdin(spec: &OptionSpec, c: char, attached: &str) -> Option<bool> {
    let dangerous = |d: char| {
        spec.code_operand.contains(d)
            || spec.code_value.contains(d)
            || spec.stdin_flag.contains(d)
            || spec.script_value.contains(d)
    };
    if attached.contains(dangerous) {
        return None;
    }
    Some(spec.attached_stdin.contains(c) || is_stdin_path(attached))
}

/// Whether an option value names stdin. Behind a module it is one of the
/// module's arguments.
fn value_names_stdin(module: &Option<Module>, value: &str) -> bool {
    match module {
        None => is_stdin_path(value),
        Some(_) => arguments_name_stdin(&[value.to_string()]),
    }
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
    // Behind a module or script given as an option value, all of `rest` are
    // arguments of it.
    let rest_reads_stdin = if script {
        arguments_name_stdin(rest)
    } else {
        rest_names_stdin(rest)
    };
    if stdin || rest_reads_stdin {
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
