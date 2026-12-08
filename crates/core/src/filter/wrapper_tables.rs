//! Option tables of further pass-through wrappers: tracers (`strace`,
//! `ltrace`), privilege and sandbox tools (`fakeroot`, `gosu`, `su-exec`,
//! `bwrap`, `firejail`), resource limits (`numactl`, `prlimit`, `cpulimit`),
//! proxies (`proxychains`, `torsocks`) and others (`sshpass`, `unbuffer`,
//! `rlwrap`, `eatmydata`). Each runs the command after its options. An
//! option that is not in a table is read both with and without a value
//! (`prefix_strip`), so a missing entry only adds readings.

use super::wrapper_options::OptionTable;

/// The table of the wrapper `program`; `None` if it has none here.
pub(super) fn option_table(program: &str) -> Option<&'static OptionTable> {
    match program {
        "strace" => Some(&STRACE_OPTIONS),
        "ltrace" => Some(&LTRACE_OPTIONS),
        "fakeroot" => Some(&FAKEROOT_OPTIONS),
        "sshpass" => Some(&SSHPASS_OPTIONS),
        "unbuffer" => Some(&UNBUFFER_OPTIONS),
        "rlwrap" => Some(&RLWRAP_OPTIONS),
        "gosu" | "su-exec" | "eatmydata" => Some(&NO_OPTIONS),
        "numactl" => Some(&NUMACTL_OPTIONS),
        "prlimit" => Some(&PRLIMIT_OPTIONS),
        "cpulimit" => Some(&CPULIMIT_OPTIONS),
        "proxychains" | "proxychains4" => Some(&PROXYCHAINS_OPTIONS),
        "torsocks" => Some(&TORSOCKS_OPTIONS),
        "bwrap" => Some(&BWRAP_OPTIONS),
        "firejail" => Some(&FIREJAIL_OPTIONS),
        _ => None,
    }
}

/// How many words beyond the first an option of `program` takes as its
/// value: `bwrap --bind SRC DEST` takes two, `--overlay RWSRC WORKDIR DEST`
/// three.
pub(super) fn extra_values(program: &str, option: &str) -> usize {
    match (program, option) {
        ("bwrap", "--overlay") => 2,
        (
            "bwrap",
            "--bind" | "--bind-try" | "--dev-bind" | "--dev-bind-try" | "--ro-bind"
            | "--ro-bind-try" | "--bind-fd" | "--ro-bind-fd" | "--file" | "--bind-data"
            | "--ro-bind-data" | "--symlink" | "--setenv" | "--chmod",
        ) => 1,
        _ => 0,
    }
}

/// Whether the long option `flag` of `program` is complete with its value
/// attached: `firejail` options with a value (`--private=DIR`) are not in
/// its table.
pub(super) fn long_value_attached_only(program: &str, flag: &str) -> bool {
    program == "firejail" && flag.starts_with("--") && flag.contains('=')
}

const NO_OPTIONS: OptionTable = OptionTable {
    short_value: "",
    short_optional: "",
    short_flags: "",
    long: &[("help", false), ("version", false)],
};

const STRACE_OPTIONS: OptionTable = OptionTable {
    short_value: "abeEIoOpPsSuUX",
    short_optional: "",
    short_flags: "AcCdDfFhiknqrtTvVwxyzZ",
    long: &[
        ("abbrev", true),
        ("absolute-timestamps", false),
        ("attach", true),
        ("columns", true),
        ("const-print-style", true),
        ("daemonize", false),
        ("debug", false),
        ("decode-fds", false),
        ("env", true),
        ("failed-only", false),
        ("fault", true),
        ("follow-forks", false),
        ("help", false),
        ("inject", true),
        ("instruction-pointer", false),
        ("interruptible", true),
        ("kill-on-exit", false),
        ("no-abbrev", false),
        ("output", true),
        ("output-separately", false),
        ("quiet", false),
        ("raw", true),
        ("read", true),
        ("relative-timestamps", false),
        ("seccomp-bpf", false),
        ("signal", true),
        ("stack-trace", false),
        ("status", true),
        ("string-limit", true),
        ("successful-only", false),
        ("summary", false),
        ("summary-only", false),
        ("summary-sort-by", true),
        ("summary-wall-clock", false),
        ("syscall-limit", true),
        ("syscall-times", false),
        ("timestamps", false),
        ("trace", true),
        ("trace-fds", true),
        ("trace-path", true),
        ("user", true),
        ("verbose", true),
        ("version", false),
        ("write", true),
    ],
};

const LTRACE_OPTIONS: OptionTable = OptionTable {
    short_value: "aADeFlnopsuwx",
    short_optional: "",
    short_flags: "bcCfhiLrStTV",
    long: &[
        ("align", true),
        ("config", true),
        ("debug", true),
        ("demangle", false),
        ("help", false),
        ("indent", true),
        ("library", true),
        ("no-signals", false),
        ("output", true),
        ("version", false),
        ("where", true),
    ],
};

const FAKEROOT_OPTIONS: OptionTable = OptionTable {
    short_value: "lfisb",
    short_optional: "",
    short_flags: "uvh",
    long: &[
        ("lib", true),
        ("faked", true),
        ("unknown-is-real", false),
        ("fd-base", true),
        ("version", false),
        ("help", false),
    ],
};

const SSHPASS_OPTIONS: OptionTable = OptionTable {
    short_value: "fdpP",
    short_optional: "e",
    short_flags: "hvV",
    long: &[],
};

const UNBUFFER_OPTIONS: OptionTable = OptionTable {
    short_value: "",
    short_optional: "",
    short_flags: "p",
    long: &[],
};

const RLWRAP_OPTIONS: OptionTable = OptionTable {
    short_value: "bCDefFgHlMOPqsStwz",
    short_optional: "adpm",
    short_flags: "chiInNorRUvW",
    long: &[
        ("always-readline", false),
        ("ansi-colour-aware", false),
        ("break-chars", true),
        ("case-insensitive", false),
        ("command-name", true),
        ("complete-filenames", false),
        ("debug", false),
        ("extra-char-after-completion", true),
        ("file", true),
        ("filter", true),
        ("forget-matching", true),
        ("help", false),
        ("histsize", true),
        ("history-filename", true),
        ("history-format", true),
        ("logfile", true),
        ("mirror-arguments", false),
        ("multi-line", false),
        ("multi-line-ext", true),
        ("no-children", false),
        ("no-warnings", false),
        ("one-shot", false),
        ("only-cook", true),
        ("polling", false),
        ("pre-given", true),
        ("prompt-colour", false),
        ("quote-characters", true),
        ("remember", false),
        ("renice", false),
        ("set-term-name", true),
        ("substitute-prompt", true),
        ("version", false),
        ("wait-before-prompt", true),
    ],
};

const NUMACTL_OPTIONS: OptionTable = OptionTable {
    short_value: "CfIiLMmNoPpSw",
    short_optional: "",
    short_flags: "abDdHhlstTuV",
    long: &[
        ("all", false),
        ("balancing", false),
        ("cpubind", true),
        ("cpunodebind", true),
        ("dump", false),
        ("dump-nodes", false),
        ("file", true),
        ("hardware", false),
        ("help", false),
        ("huge", false),
        ("interleave", true),
        ("length", true),
        ("localalloc", false),
        ("membind", true),
        ("offset", true),
        ("physcpubind", true),
        ("preferred", true),
        ("preferred-many", true),
        ("shm", true),
        ("shmid", true),
        ("shmmode", true),
        ("show", false),
        ("strict", false),
        ("touch", false),
        ("version", false),
        ("weighted-interleave", true),
    ],
};

/// The resource options take their limits attached only (`--nofile=10`,
/// `-n10`).
const PRLIMIT_OPTIONS: OptionTable = OptionTable {
    short_value: "op",
    short_optional: "acdefilmnqrstuvxy",
    short_flags: "hV",
    long: &[
        ("as", false),
        ("core", false),
        ("cpu", false),
        ("data", false),
        ("fsize", false),
        ("help", false),
        ("locks", false),
        ("memlock", false),
        ("msgqueue", false),
        ("nice", false),
        ("nofile", false),
        ("noheadings", false),
        ("nproc", false),
        ("output", true),
        ("pid", true),
        ("raw", false),
        ("rss", false),
        ("rtprio", false),
        ("rttime", false),
        ("sigpending", false),
        ("stack", false),
        ("verbose", false),
        ("version", false),
    ],
};

const CPULIMIT_OPTIONS: OptionTable = OptionTable {
    short_value: "celpP",
    short_optional: "",
    short_flags: "bhikqrvz",
    long: &[
        ("background", false),
        ("cpu", true),
        ("exe", true),
        ("help", false),
        ("include-children", false),
        ("kill", false),
        ("lazy", false),
        ("limit", true),
        ("path", true),
        ("pid", true),
        ("quiet", false),
        ("restore", false),
        ("verbose", false),
    ],
};

const PROXYCHAINS_OPTIONS: OptionTable = OptionTable {
    short_value: "f",
    short_optional: "",
    short_flags: "hq",
    long: &[],
};

const TORSOCKS_OPTIONS: OptionTable = OptionTable {
    short_value: "aPpu",
    short_optional: "",
    short_flags: "6dhiq",
    long: &[
        ("address", true),
        ("debug", false),
        ("help", false),
        ("ipv6", false),
        ("isolate", false),
        ("pass", true),
        ("port", true),
        ("quiet", false),
        ("shell", false),
        ("user", true),
        ("version", false),
    ],
};

/// `bwrap` takes long options only, by their full name; the options with
/// more than one value are in [`extra_values`].
const BWRAP_OPTIONS: OptionTable = OptionTable {
    short_value: "",
    short_optional: "",
    short_flags: "",
    long: &[
        ("add-seccomp-fd", true),
        ("args", true),
        ("argv0", true),
        ("as-pid-1", false),
        ("assert-userns-disabled", false),
        ("bind", true),
        ("bind-data", true),
        ("bind-fd", true),
        ("bind-try", true),
        ("block-fd", true),
        ("cap-add", true),
        ("cap-drop", true),
        ("chdir", true),
        ("chmod", true),
        ("clearenv", false),
        ("dev", true),
        ("dev-bind", true),
        ("dev-bind-try", true),
        ("die-with-parent", false),
        ("dir", true),
        ("disable-userns", false),
        ("exec-label", true),
        ("file", true),
        ("file-label", true),
        ("gid", true),
        ("help", false),
        ("hostname", true),
        ("info-fd", true),
        ("json-status-fd", true),
        ("level-prefix", false),
        ("lock-file", true),
        ("mqueue", true),
        ("new-session", false),
        ("overlay", true),
        ("overlay-src", true),
        ("perms", true),
        ("pidns", true),
        ("proc", true),
        ("remount-ro", true),
        ("ro-bind", true),
        ("ro-bind-data", true),
        ("ro-bind-fd", true),
        ("ro-bind-try", true),
        ("ro-overlay", true),
        ("seccomp", true),
        ("setenv", true),
        ("share-net", false),
        ("size", true),
        ("symlink", true),
        ("sync-fd", true),
        ("tmp-overlay", true),
        ("tmpfs", true),
        ("uid", true),
        ("unsetenv", true),
        ("unshare-all", false),
        ("unshare-cgroup", false),
        ("unshare-cgroup-try", false),
        ("unshare-ipc", false),
        ("unshare-net", false),
        ("unshare-pid", false),
        ("unshare-user", false),
        ("unshare-user-try", false),
        ("unshare-uts", false),
        ("userns", true),
        ("userns-block-fd", true),
        ("userns2", true),
        ("version", false),
    ],
};

/// `firejail`: its options with a value take it attached
/// ([`long_value_attached_only`]); the flags below take none. `-c` runs the
/// words after it as a command string (`command_runners`).
const FIREJAIL_OPTIONS: OptionTable = OptionTable {
    short_value: "",
    short_optional: "",
    short_flags: "?",
    long: &[
        ("allusers", false),
        ("apparmor", false),
        ("debug", false),
        ("deterministic-exit-code", false),
        ("disable-mnt", false),
        ("help", false),
        ("ipc-namespace", false),
        ("keep-dev-shm", false),
        ("machine-id", false),
        ("memory-deny-write-execute", false),
        ("no3d", false),
        ("nodbus", false),
        ("nodvd", false),
        ("nogroups", false),
        ("noinput", false),
        ("nonewprivs", false),
        ("noprofile", false),
        ("noroot", false),
        ("nosound", false),
        ("notv", false),
        ("nou2f", false),
        ("novideo", false),
        ("private", false),
        ("private-cache", false),
        ("private-dev", false),
        ("private-tmp", false),
        ("quiet", false),
        ("seccomp", false),
        ("version", false),
        ("writable-etc", false),
        ("writable-var", false),
        ("x11", false),
    ],
};
