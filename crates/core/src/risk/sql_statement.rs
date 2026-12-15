//! Destructive SQL statements in a command (issue #1725, ADR 0167).

use crate::filter::resolve_effective_command;

/// Issue #1725 (ADR 0167): a data-destroying SQL statement anywhere in a
/// command. SQL comments may stand in for whitespace (`DROP/**/DATABASE`,
/// `DROP -- x` + newline + `TABLE t`).
/// The statement is matched without regard to a SQL client, so unknown
/// clients are covered too; `SQL_READ_TOOL` is the only exemption.
const SQL_DESTRUCTIVE: &str = concat!(
    r"(?s)\b(?:drop(?:\s|/\*.*?\*/|--[^\n]*\n|#[^\n]*\n)+(?:database|schema|table)",
    r"|truncate(?:\s|/\*.*?\*/|--[^\n]*\n|#[^\n]*\n)+table)\b"
);

/// Issue #1725 (ADR 0167): a piece of the naive split (see `destructive_sql`)
/// that starts with a tool which only searches or reads text
/// (`grep -i "drop table" x.sql`). Only a text made of such pieces alone is
/// not rated for the SQL statement it mentions; a piece with process
/// substitution is never a read piece. `sed` counts only with `-n`.
const SQL_READ_TOOL: &str = concat!(
    r"^(?:\S*/)?(?:grep|egrep|fgrep|zgrep|rg|ag|ack|less|more|cat|zcat|head|tail|bat|awk|gawk",
    r"|sed\s+(?:-[a-z]*n[a-z]*|--quiet|--silent))(?:\s|$)"
);

/// Openers of process substitution (`>(cmd)`, `<(cmd)`, zsh `=(cmd)`).
const PROCESS_SUBSTITUTION: [&str; 3] = [">(", "<(", "=("];

/// Reason shown for `SQL_DESTRUCTIVE`.
pub(super) const SQL_DESTRUCTIVE_REASON: &str =
    "SQL-Anweisung löscht Daten (drop database/schema/table, truncate table)";

/// Issue #1725 (ADR 0167): the text holds a destructive SQL statement and is
/// not a pure read. The statement is matched once on the unsplit text, so
/// quoting, `;` inside a statement or a comment cannot hide it. The only
/// exemption (`grep -i "drop table" x.sql`) applies only when the text
/// contains no process substitution (`>(`, `<(`, `=(`; always rated, also
/// for `grep 'drop table' <(zcat f)`) and every non-empty
/// piece of a naive split on `;`, `&`, `|` and newline (also inside quotes
/// and in `|&`, `2>&1`) starts with a read tool; any other piece, such as a
/// `psql` the output is piped into, makes the text rated. The naive split
/// can only turn an exemption into a rating, never the reverse.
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
    // Process substitution can feed the statement to a client from inside a
    // read piece (`cat <<< "drop table t" > >(psql)`), so it is never exempt.
    if PROCESS_SUBSTITUTION.iter().any(|p| lower_text.contains(p)) {
        return true;
    }
    !lower_text
        .split([';', '&', '|', '\n'])
        .map(str::trim)
        .filter(|piece| !piece.is_empty())
        .all(|piece| read_tool.is_match(resolve_effective_command(piece).trim_start()))
}
