//! The shell that reads the commands sent over a transport. The command
//! filter reads a command as a POSIX shell does; another shell (zsh, fish,
//! csh, `cmd.exe`, PowerShell) can read the same text differently, so on
//! such a target no command runs without confirmation.

use super::types::CommandOutput;

/// Shells whose reading of a command the filter follows.
const POSIX_SHELLS: &[&str] = &["sh", "bash", "dash", "ksh", "ash", "mksh", "posh"];

/// Shells that are not POSIX but have the built-in `$status` (the exit code
/// of the last command), so a stored sudo password can be fed there with
/// `exit $status` as the ending (Spec 0018, section 5).
const STATUS_SHELLS: &[&str] = &["fish", "csh", "tcsh", "zsh"];

/// Marker in front of the shell name in the probe output.
const PROBE_MARKER: &str = "shell:";

/// Run once at connect, outside the filter: prints the marker and the name
/// the account's shell runs as. Other shells print something else or fail.
pub const SHELL_PROBE: &str = "echo \"shell:$0\"";

/// Second probe, run only when [`SHELL_PROBE`] names no known shell: fish has
/// no `$0`, so the first probe prints an empty name there, but it sets
/// `$FISH_VERSION`. Shells that cannot read the line fail or print an empty
/// version, which stays [`CommandShell::Other`].
pub const FISH_PROBE: &str = "echo \"fish:$FISH_VERSION\"";

/// The shell a transport runs commands with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandShell {
    /// sh, bash, dash, ksh, ash (also BusyBox), mksh or posh.
    Posix,
    /// fish, csh, tcsh or zsh: read differently from POSIX, but with the
    /// built-in `$status`. Commands need confirmation as on [`Self::Other`].
    Status,
    /// Any other shell, or one that could not be determined.
    Other,
}

impl CommandShell {
    /// Reads the output of [`SHELL_PROBE`]. A successful run whose last marker
    /// line names a POSIX shell gives [`CommandShell::Posix`], one that names
    /// fish, csh, tcsh or zsh [`CommandShell::Status`]; anything else is
    /// [`CommandShell::Other`].
    /// Lines before it (a login script printing text) are ignored.
    pub fn from_probe(output: &CommandOutput) -> Self {
        if output.exit_code != Some(0) {
            return Self::Other;
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let name = stdout
            .lines()
            .filter_map(|line| line.trim_end().strip_prefix(PROBE_MARKER))
            .next_back()
            .map(|path| path.rsplit('/').next().unwrap_or_default())
            .map(|name| name.strip_prefix('-').unwrap_or(name));
        match name {
            Some(name) if POSIX_SHELLS.contains(&name) => Self::Posix,
            Some(name) if STATUS_SHELLS.contains(&name) => Self::Status,
            _ => Self::Other,
        }
    }
}

impl CommandShell {
    /// Reads the output of [`FISH_PROBE`]: a successful run with a non-empty
    /// version on its last `fish:` line is [`CommandShell::Status`].
    pub fn from_fish_probe(output: &CommandOutput) -> Self {
        if output.exit_code != Some(0) {
            return Self::Other;
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let version = stdout
            .lines()
            .filter_map(|line| line.trim_end().strip_prefix("fish:"))
            .next_back();
        match version {
            Some(version) if !version.trim().is_empty() => Self::Status,
            _ => Self::Other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(stdout: &str, exit_code: Option<i32>) -> CommandOutput {
        CommandOutput {
            stdout: stdout.as_bytes().to_vec(),
            stderr: Vec::new(),
            exit_code,
            truncated: false,
        }
    }

    #[test]
    fn posix_shells_are_recognised() {
        for stdout in [
            "shell:sh\n",
            "shell:bash\n",
            "shell:-bash\n",
            "shell:/bin/dash\n",
            "shell:/usr/bin/ksh\r\n",
            "shell:ash\n",
            "shell:/bin/ash\n",
            "shell:mksh\n",
            "shell:posh\n",
            "welcome\nshell:bash\n",
        ] {
            assert_eq!(
                CommandShell::from_probe(&output(stdout, Some(0))),
                CommandShell::Posix,
                "{stdout:?}"
            );
        }
    }

    #[test]
    fn status_shells_are_not_posix_but_known() {
        for stdout in [
            "shell:zsh\n",
            "shell:-zsh\n",
            "shell:/usr/bin/fish\n",
            "shell:tcsh\n",
            "shell:-csh\n",
        ] {
            assert_eq!(
                CommandShell::from_probe(&output(stdout, Some(0))),
                CommandShell::Status,
                "{stdout:?}"
            );
        }
        assert_eq!(
            CommandShell::from_probe(&output("shell:zsh\n", Some(1))),
            CommandShell::Other
        );
    }

    #[test]
    fn fish_probe_needs_a_version() {
        assert_eq!(
            CommandShell::from_fish_probe(&output("fish:3.7.1\n", Some(0))),
            CommandShell::Status
        );
        for (stdout, code) in [
            ("fish:\n", Some(0)),
            ("", Some(0)),
            ("fish:3.7.1\n", Some(1)),
            ("fish:3.7.1\n", None),
        ] {
            assert_eq!(
                CommandShell::from_fish_probe(&output(stdout, code)),
                CommandShell::Other,
                "{stdout:?} {code:?}"
            );
        }
    }

    #[test]
    fn other_or_unknown_shells_are_not_posix() {
        for stdout in [
            "shell:rbash\n",
            "shell:busybox\n",
            "shell:ksh93\n",
            "shell:\n",
            // cmd.exe keeps the quotes and the `$0`.
            "\"shell:$0\"\r\n",
            "bash\n",
            "",
            "shell:bash extra\n",
        ] {
            assert_eq!(
                CommandShell::from_probe(&output(stdout, Some(0))),
                CommandShell::Other,
                "{stdout:?}"
            );
        }
        assert_eq!(
            CommandShell::from_probe(&output("shell:bash\n", Some(1))),
            CommandShell::Other
        );
        assert_eq!(
            CommandShell::from_probe(&output("shell:bash\n", None)),
            CommandShell::Other
        );
    }
}
