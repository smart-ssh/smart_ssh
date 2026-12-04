//! Option skipping for pass-through wrappers in the `sftp-server` word check
//! (Issue #1230).

/// Wrapper whose options and arguments the `sftp-server` word check skips
/// (Issue #1230).
const WRAPPERS_WITH_OPTIONS: &[&str] = &[
    "timeout", "nice", "env", "stdbuf", "ionice", "runuser", "chroot", "flock", "xargs", "time",
    "exec", "strace", "watch",
];

pub(super) struct WrapperState {
    program: &'static str,
    /// `timeout DURATION`, `chroot DIR`, `flock FILE`: one positional
    /// argument before the command.
    positional_pending: bool,
    options_done: bool,
}

pub(super) enum WrapperStep {
    /// The word is an option, an option argument or the positional argument.
    Skip,
    /// The word is the wrapped command (or another wrapper).
    Command,
}

impl WrapperState {
    pub(super) fn new(program: &str) -> Option<Self> {
        let program = WRAPPERS_WITH_OPTIONS.iter().find(|p| **p == program)?;
        Some(Self {
            program,
            positional_pending: matches!(*program, "timeout" | "chroot" | "flock"),
            options_done: false,
        })
    }

    /// Consumes one word (original case) behind the wrapper.
    /// `skip_argument` is set while an option's argument is due.
    pub(super) fn step(&mut self, word: &str, skip_argument: &mut bool) -> WrapperStep {
        if std::mem::take(skip_argument) {
            // The argument of an option is not a command — but never swallow
            // the program itself (`nice -n sftp-server`).
            return if word.to_lowercase().rsplit('/').next() == Some("sftp-server") {
                WrapperStep::Command
            } else {
                WrapperStep::Skip
            };
        }
        if !self.options_done && word.starts_with('-') {
            if word == "--" {
                self.options_done = true;
            } else if crate::filter::wrapper_option_takes_value(self.program, word) {
                *skip_argument = true;
            }
            return WrapperStep::Skip;
        }
        if self.positional_pending {
            self.positional_pending = false;
            self.options_done = true;
            return WrapperStep::Skip;
        }
        WrapperStep::Command
    }
}
