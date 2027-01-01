//! Forms of a command that the quote-sensitive risk patterns miss
//! (issue #1725, ADR 0167): text without quotes and backslashes, and `dd`
//! writing a block device through a relative path after a `cd`.

use super::patterns::{best_match, server_risk_patterns};
use super::sql_statement::{destructive_sql, SQL_DESTRUCTIVE_REASON};
use super::types::RiskLevel;
use super::working_directory::cd_targets;
use crate::filter::resolve_effective_command;

fn strip_quotes_and_escapes(text: &str) -> String {
    text.chars()
        .filter(|c| !matches!(c, '\'' | '"' | '\\'))
        .collect()
}

/// Quote- and escape-free forms of the segments (with their wrapper-resolved
/// forms), rated for the server axis only (a match can only raise the
/// rating). They catch `fi"nd" . -delete`, `zfs des\troy` and
/// `drop\ table t`, which the quote-sensitive patterns miss. A set, because
/// the raw, lower-case, resolved and whole-command forms mostly strip to the
/// same text.
fn unquoted_forms(segments: &[String]) -> std::collections::BTreeSet<String> {
    segments
        .iter()
        .filter(|segment| segment.contains(['\'', '"', '\\']))
        .map(|segment| strip_quotes_and_escapes(&segment.to_lowercase()))
        .flat_map(|stripped| [resolve_effective_command(&stripped), stripped])
        .collect()
}

/// Does a `cd`/`chdir`/`pushd` of `command` lead into a path with a component
/// named `dev` (`..` is resolved lexically; targets below an unknown directory
/// or through `dev/fd/..` are also kept as written)? A bare `cd` goes to `$HOME`, which the
/// command may have set (`HOME=/dev cd`), so it counts when the command
/// assigns `HOME`. It also counts when there are too many targets to follow.
/// Used for relative `dd` targets (issue #1725).
pub(super) fn cd_into_dev(command: &str) -> bool {
    let targets = cd_targets(command);
    let prefixes = &targets.prefixes;
    targets.incomplete
        || prefixes
            .iter()
            .any(|p| p.split('/').any(|component| component == "dev"))
        || (command.to_lowercase().contains("home=") && prefixes.iter().any(|p| p == "~/"))
}

/// Issue #1725: `cd /dev && dd if=x of=sdb` writes a block device through a
/// relative path. Rated when a `cd` of the command (or of an enclosing
/// command, `outer_cd_into_dev`) leads into a `dev` directory (see
/// [`cd_into_dev`]) and a `dd` segment has a relative `of=` target, also in
/// its quote- and backslash-free form. An undetermined target counts
/// only if its written text has a `dev` component (`cd "$dir"` does not, it
/// would rate every `dd of=file` after it); the absolute form is covered by
/// the `dd` pattern.
pub(super) fn dd_writes_relative_device(
    command: &str,
    segments: &[String],
    outer_cd_into_dev: bool,
) -> bool {
    static DD: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let dd = DD.get_or_init(|| {
        regex::Regex::new(r#"^(?:\S*/)?dd[\s<>&](?:.*\s)?["']?of=["']?[^/~\s"'$]"#)
            .expect("builtin dd pattern is valid")
    });
    (outer_cd_into_dev || cd_into_dev(command))
        && segments.iter().any(|segment| {
            let lower = segment.to_lowercase();
            dd.is_match(&lower) || dd.is_match(&strip_quotes_and_escapes(&lower))
        })
}

/// The highest server rating that any quote-free form of `segments` gets.
pub(super) fn unquoted_server_risk(segments: &[String]) -> Option<(RiskLevel, &'static str)> {
    unquoted_forms(segments)
        .iter()
        .flat_map(|form| {
            let sql = destructive_sql(form).then_some((RiskLevel::Red, SQL_DESTRUCTIVE_REASON));
            best_match(server_risk_patterns(), form)
                .into_iter()
                .chain(sql)
        })
        .max_by_key(|(level, _)| *level)
}
