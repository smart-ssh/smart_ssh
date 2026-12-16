//! The shell that reads the commands sent over a transport. The command
//! filter reads a command as a POSIX shell does; another shell (zsh, fish,
//! csh, `cmd.exe`, PowerShell) can read the same text differently, so on
//! such a target no command runs without confirmation.

use super::types::CommandOutput;

/// Shells whose reading of a command the filter follows.
const POSIX_SHELLS: &[&str] = &["sh", "bash", "dash", "ksh", "ash", "mksh", "posh"];

/// Shells that are not POSIX but have the built-in `$status` (the exit code
/// of the last command) and name themselves in the first probe (fish is
/// recognised by its own probe), so a stored sudo password can be fed there with
/// `exit $status` as the ending (Spec 0018, section 5).
const STATUS_SHELLS: &[&str] = &["csh", "tcsh", "zsh"];

/// Marker in front of the shell name in the probe output.
const PROBE_MARKER: &str = "shell:";

/// Run once at connect, outside the filter: prints the marker and the name
/// the account's shell runs as. Other shells print something else or fail.
pub const SHELL_PROBE: &str = "echo \"shell:$0\"";

/// Second probe, run only when [`SHELL_PROBE`] printed an empty name
/// ([`CommandShell::needs_fish_probe`]): fish has no `$0`, but it sets
/// `$FISH_VERSION`. Shells that cannot read the line fail or print no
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
    /// zsh, csh or tcsh [`CommandShell::Status`]; anything else is
    /// [`CommandShell::Other`]. fish prints an empty name and is recognised by
    /// [`Self::from_fish_probe`] (see [`Self::needs_fish_probe`]).
    /// Lines before it (a login script printing text) are ignored.
    pub fn from_probe(output: &CommandOutput) -> Self {
        match probe_name(output).as_deref() {
            Some(name) if POSIX_SHELLS.contains(&name) => Self::Posix,
            Some(name) if STATUS_SHELLS.contains(&name) => Self::Status,
            _ => Self::Other,
        }
    }

    /// Whether [`FISH_PROBE`] is worth running: [`SHELL_PROBE`] succeeded and
    /// printed the marker with an *empty* name, which is what fish does. A
    /// shell that names itself (an unrecognised POSIX shell) or prints the
    /// probe text literally (nushell, elvish) is never asked, so a variable
    /// inherited from the environment cannot make it pass for fish.
    pub fn needs_fish_probe(output: &CommandOutput) -> bool {
        probe_name(output).is_some_and(|name| name.is_empty())
    }

    /// Reads the output of [`FISH_PROBE`]: a successful run whose last `fish:`
    /// line holds a version (it starts with a digit) is
    /// [`CommandShell::Status`].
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
            Some(version) if version.starts_with(|c: char| c.is_ascii_digit()) => Self::Status,
            _ => Self::Other,
        }
    }
}

/// The shell name on the last marker line of a successful [`SHELL_PROBE`]
/// run, without path and login dash.
fn probe_name(output: &CommandOutput) -> Option<String> {
    if output.exit_code != Some(0) {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let path = stdout
        .lines()
        .filter_map(|line| line.trim_end().strip_prefix(PROBE_MARKER))
        .next_back()?;
    let name = path.rsplit('/').next().unwrap_or_default();
    Some(name.strip_prefix('-').unwrap_or(name).to_owned())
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
            // A shell that prints the probe text literally, or a name.
            ("fish:$FISH_VERSION\n", Some(0)),
            ("fish:fish\n", Some(0)),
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
    fn fish_probe_runs_only_after_an_empty_name() {
        assert!(CommandShell::needs_fish_probe(&output("shell:\n", Some(0))));
        assert!(CommandShell::needs_fish_probe(&output(
            "welcome\nshell:\n",
            Some(0)
        )));
        for (stdout, code) in [
            // An unrecognised POSIX shell names itself: an inherited
            // `FISH_VERSION` must not matter.
            ("shell:ksh93\n", Some(0)),
            ("shell:rbash\n", Some(0)),
            // A shell that does not interpolate prints the text literally.
            ("shell:$0\n", Some(0)),
            ("\"shell:$0\"\n", Some(0)),
            ("", Some(0)),
            ("shell:\n", Some(1)),
            ("shell:\n", None),
        ] {
            assert!(
                !CommandShell::needs_fish_probe(&output(stdout, code)),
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
