//! Destructive SQL statements in a command (issue #1725, ADR 0167).

use crate::filter::resolve_effective_command;

/// Issue #1725 (ADR 0167): a data-destroying SQL statement anywhere in a
/// command. SQL comments may stand in for whitespace (`DROP/**/DATABASE`).
/// The statement is matched without regard to a SQL client, so unknown
/// clients are covered too; `SQL_READ_TOOL` is the only exemption.
const SQL_DESTRUCTIVE: &str = concat!(
    r"(?s)\b(?:drop(?:\s|/\*.*?\*/)+(?:database|schema|table)",
    r"|truncate(?:\s|/\*.*?\*/)+table)\b"
);

/// Issue #1725 (ADR 0167): first command word of a segment that only
/// searches or reads text (`grep -i "drop table" x.sql`); such a segment is
/// not rated for the SQL statement it mentions. `sed` counts only with `-n`.
const SQL_READ_TOOL: &str = concat!(
    r"^(?:\S*/)?(?:grep|egrep|fgrep|zgrep|rg|ag|ack|less|more|cat|zcat|head|tail|bat|awk|gawk",
    r"|sed\s+(?:-[a-z]*n[a-z]*|--quiet|--silent))(?:\s|$)"
);

/// Reason shown for `SQL_DESTRUCTIVE`.
pub(super) const SQL_DESTRUCTIVE_REASON: &str =
    "SQL-Anweisung löscht Daten (drop database/schema/table, truncate table)";

/// Issue #1725 (ADR 0167): the text holds a destructive SQL statement in a
/// stage that is not a search/read tool, or in a read-tool stage whose output
/// is piped on into a stage that is not one (`cat <<< "drop table t" | psql`).
/// A read tool alone (`grep -i "drop table" x.sql`) is exempt. The text is
/// split naively on `;`, `&`, newline and `|` (also inside quotes); that can
/// only rate higher, never lower. The caller passes each pipeline segment and
/// the whole command, so a later `| psql` is seen in the whole-command pass.
pub(super) fn destructive_sql(lower_text: &str) -> bool {
    static STATEMENT: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static READ_TOOL: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let statement = STATEMENT.get_or_init(|| {
        regex::Regex::new(SQL_DESTRUCTIVE).expect("SQL_DESTRUCTIVE is a valid regex")
    });
    if !statement.is_match(lower_text) {
        return false;
    }
    let read_tool = READ_TOOL
        .get_or_init(|| regex::Regex::new(SQL_READ_TOOL).expect("SQL_READ_TOOL is a valid regex"));
    let is_read =
        |stage: &str| read_tool.is_match(resolve_effective_command(stage.trim()).trim_start());
    lower_text.split([';', '&', '\n']).any(|command| {
        let stages: Vec<&str> = command
            .split('|')
            .filter(|stage| !stage.trim().is_empty())
            .collect();
        stages.iter().enumerate().any(|(i, stage)| {
            statement.is_match(stage)
                && (!is_read(stage) || stages[i + 1..].iter().any(|later| !is_read(later)))
        })
    })
}
