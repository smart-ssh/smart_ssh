//! Forms of a command that the quote-sensitive risk patterns miss
//! (issue #1725, ADR 0167): text without quotes and backslashes, and `dd`
//! writing a block device through a relative path after a `cd`.

use super::classifier::cd_prefixes;
use super::patterns::{best_match, server_risk_patterns};
use super::sql_statement::{destructive_sql, SQL_DESTRUCTIVE_REASON};
use super::types::RiskLevel;
use crate::filter::resolve_effective_command;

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
        .map(|segment| {
            let lower = segment.to_lowercase();
            lower
                .chars()
                .filter(|c| !matches!(c, '\'' | '"' | '\\'))
                .collect::<String>()
        })
        .flat_map(|stripped| [resolve_effective_command(&stripped), stripped])
        .collect()
}

pub(super) const DD_DEVICE_REASON: &str = "Direktes Schreiben auf ein Blockgerät (dd of=/dev/...)";

/// Issue #1725: `cd /dev && dd if=x of=sdb` writes a block device through a
/// relative path. Rated when a `cd` of the command leads into a `dev`
/// directory (any path component named `dev`, `..` is not resolved) and a
/// `dd` segment has a relative `of=` target. A `cd` whose target cannot be
/// determined does not count here (it would rate every `dd of=file` after
/// `cd "$dir"`); the absolute form is covered by the `dd` pattern.
pub(super) fn dd_writes_relative_device(command: &str, segments: &[String]) -> bool {
    static DD: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let dd = DD.get_or_init(|| {
        regex::Regex::new(r#"^(?:\S*/)?dd[\s<>](?:.*\s)?["']?of=["']?[^/~\s"'$]"#)
            .expect("builtin dd pattern is valid")
    });
    segments
        .iter()
        .any(|segment| dd.is_match(&segment.to_lowercase()))
        && cd_prefixes(command)
            .is_some_and(|prefixes| prefixes.iter().any(|p| p.split('/').any(|c| c == "dev")))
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
