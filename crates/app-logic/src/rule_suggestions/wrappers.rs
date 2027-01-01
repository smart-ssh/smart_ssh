//! Which programs the quick suggestions treat as wrappers (Spec 0011,
//! section 2). This only withholds suggestions: how the filter engine matches
//! commands and rules does not depend on it, so the lists can be wider than
//! the engine's.

use ssh_manager_core::filter::is_elevation_or_passthrough_wrapper;

use crate::dto::{PatternSuggestionDto, PatternType};

/// Names that run the command given to them, beyond the engine's
/// [`is_elevation_or_passthrough_wrapper`]. A finite list, not every such
/// program there is. Programs with a purpose of their own that can also start
/// a command (`git`, `docker`, `kubectl`, `find`, `ssh`, `tmux`, ...) are not
/// in it.
const ALSO_WRAPPERS: &[&str] = &[
    // Other implementations and installs of elevation and wrapper programs.
    "su",
    "sudo-rs",
    "sudo.ws",
    "su-rs",
    "gsudo",
    "opendoas",
    "toybox",
    "scriptlive",
    // Further wrapper programs.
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
    // Programs that only exist to run a given command.
    "watch",
    "parallel",
    "sg",
    "at",
    "batch",
    "pdsh",
    "ansible",
    "cmd",
    "powershell",
    "pwsh",
    // util-linux and similar tools.
    "setarch",
    "linux32",
    "linux64",
    "uname26",
    "i386",
    "x86_64",
    "choom",
    "uclampset",
    "runcon",
    "capsh",
    "cgexec",
    "chronic",
    "faketime",
    "dbus-run-session",
    "xvfb-run",
    "systemd-inhibit",
    "start-stop-daemon",
    "daemonize",
    // Tracing and profiling tools.
    "valgrind",
    "perf",
    "latrace",
    "catchsegv",
    // Shell words that run the command after them (zsh, tcsh, fish, POSIX).
    "noglob",
    "nocorrect",
    "coproc",
    "repeat",
    "hup",
    "eval",
    "and",
    "or",
    "not",
    "begin",
    "if",
    "then",
    "elif",
    "else",
    "while",
    "until",
    "do",
];

/// Wrappers that are also installed under a prefixed name (`genv`,
/// `gnutimeout`, `uu-nice`), and the [`INSTALL_PREFIXES`].
const PREFIXED_WRAPPERS: &[&str] = &[
    "chroot", "env", "nice", "nohup", "runcon", "stdbuf", "time", "timeout", "xargs",
];
const INSTALL_PREFIXES: &[&str] = &["g", "gnu", "u", "uu-"];

/// Whether `program` is a wrapper that runs another command, so that a
/// `<program> *` rule would open any command. Covers the engine's wrappers,
/// [`ALSO_WRAPPERS`] and the prefixed names of [`PREFIXED_WRAPPERS`], by base
/// name, ignoring letter case and a `.exe` suffix.
pub(super) fn is_wrapper_program(program: &str) -> bool {
    let base = program.rsplit('/').next().unwrap_or(program);
    let lower = base.to_ascii_lowercase();
    let name = lower.strip_suffix(".exe").unwrap_or(&lower);
    is_elevation_or_passthrough_wrapper(name)
        || ALSO_WRAPPERS.contains(&name)
        || INSTALL_PREFIXES.iter().any(|prefix| {
            name.strip_prefix(prefix)
                .is_some_and(|rest| PREFIXED_WRAPPERS.contains(&rest))
        })
}

/// Whether a glob pattern of the suggestion names a wrapper as a literal word
/// in front of an open `*`: such a rule would open any command that wrapper
/// runs, wherever the word stands (`ssh host env *`).
pub(super) fn opens_wrapper(suggestion: &PatternSuggestionDto) -> bool {
    suggestion
        .patterns
        .iter()
        .filter(|p| p.pattern_type == PatternType::Glob)
        .any(|p| {
            let words: Vec<&str> = p.pattern_value.split_whitespace().collect();
            words
                .iter()
                .rposition(|word| word.contains('*'))
                .is_some_and(|open| words[..open].iter().any(|word| is_wrapper_program(word)))
        })
}
