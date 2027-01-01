//! Glob helpers of the secret-read check: splitting words at redirects,
//! turning shell globs into regexes and finding the secret files a glob can
//! reach.

use super::classifier::secret_path_match;
use super::lexical_path::normalize_path;
use super::patterns::{SECRET_FILE_CANDIDATES, SECRET_PATH_HINTS, SECRET_RELATIVE_PREFIXES};
use super::work_budget::{WorkBudget, MATCH_COST};
use super::working_directory::{below_unknown_directory, unknown_directory_secret};

/// Issue #1593: splits a word at every unquoted redirect operator (`<`, `>`)
/// and returns the non-empty parts, so `backup_id_*>/tmp/x` and
/// `<~/.ssh/backup_id_*` each judge the path part on its own.
pub(super) fn split_at_redirects(word: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut quote: Option<char> = None;
    let mut start = 0;
    for (i, c) in word.char_indices() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (None, '"' | '\'') => quote = Some(c),
            (None, '<' | '>') => {
                parts.push(&word[start..i]);
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(&word[start..]);
    parts.retain(|p| !p.is_empty());
    parts
}

/// Heuristik der ersten Fassung: Platzhalter in einem Wort, das auf eine
/// Punktdatei, ein Home-Verzeichnis oder einen Secret-Hinweis zeigt.
pub(super) fn glob_has_secret_hint(word: &str) -> bool {
    let last = word.rsplit('/').next().unwrap_or(word);
    word.contains(['*', '?', '[', '{'])
        && (last.starts_with('.')
            || word.starts_with('~')
            || word.starts_with("$home")
            || word.starts_with("/root")
            || SECRET_PATH_HINTS.iter().any(|hint| word.contains(hint)))
}

/// Shell-Glob eines Pfadteils als verankerte Regex (`*`, `?`, `[…]`,
/// `{a,b}`); `None` bei nicht auswertbarer Syntax (→ Aufrufer eskaliert).
pub(super) fn glob_to_regex(glob: &str) -> Option<regex::Regex> {
    let mut pattern = String::from("^");
    let mut chars = glob.chars().peekable();
    let mut brace_depth = 0usize;
    while let Some(c) = chars.next() {
        match c {
            '*' => pattern.push_str("[^/]*"),
            '?' => pattern.push_str("[^/]"),
            '[' => {
                pattern.push('[');
                if matches!(chars.peek(), Some('!' | '^')) {
                    chars.next();
                    pattern.push('^');
                }
                let mut closed = false;
                for inner in chars.by_ref() {
                    if inner == ']' {
                        closed = true;
                        break;
                    }
                    if matches!(inner, '\\' | '[' | '&' | '~') {
                        pattern.push('\\');
                    }
                    pattern.push(inner);
                }
                if !closed {
                    return None;
                }
                pattern.push(']');
            }
            '{' => {
                brace_depth += 1;
                pattern.push_str("(?:");
            }
            ',' if brace_depth > 0 => pattern.push('|'),
            '}' if brace_depth > 0 => {
                brace_depth -= 1;
                pattern.push(')');
            }
            other => pattern.push_str(&regex::escape(&other.to_string())),
        }
    }
    if brace_depth > 0 {
        return None;
    }
    pattern.push('$');
    regex::Regex::new(&pattern).ok()
}

/// Platzhalter in einem Pfad: im Verzeichnisteil immer verdächtig; im
/// letzten Teil, wenn er einen bekannten Secret-Dateinamen trifft.
pub(super) fn glob_may_hit_secret(
    arg: &str,
    cd_prefixes: &[String],
    budget: &WorkBudget,
) -> Option<&'static str> {
    // Below an undeterminable directory, the rest is also checked like a
    // relative path: in addition to the path as written, never instead of it.
    glob_path_may_hit_secret(arg, cd_prefixes, budget).or_else(|| {
        let rest = below_unknown_directory(arg)?;
        glob_path_may_hit_secret(&rest, cd_prefixes, budget)
            .or_else(|| glob_path_may_hit_secret(&format!("~-/{rest}"), cd_prefixes, budget))
    })
}

/// Secret file names besides [`SECRET_FILE_CANDIDATES`] a glob below an
/// undeterminable directory is matched against.
const FURTHER_GLOB_CANDIDATES: &[&str] = &[
    "environ",
    "debian.cnf",
    "admin.conf",
    "wp-config.php",
    ".env.local",
    "x.keystore",
    ".bash_history",
    ".zsh_history",
    ".sh_history",
    ".mysql_history",
    ".psql_history",
];

fn glob_path_may_hit_secret(
    arg: &str,
    cd_prefixes: &[String],
    budget: &WorkBudget,
) -> Option<&'static str> {
    const GLOB: [char; 4] = ['*', '?', '[', '{'];
    if !arg.contains(GLOB) {
        return None;
    }
    let arg_owned = normalize_path(arg);
    let arg = arg_owned.as_str();
    let (dir, last) = match arg.rsplit_once('/') {
        Some((dir, last)) => (Some(dir), last),
        None => (None, arg),
    };
    if glob_has_secret_hint(arg) {
        return Some("Lesebefehl mit Platzhalter auf einen möglichen Secret-Pfad");
    }
    if dir.is_some_and(|dir| dir.contains(GLOB)) {
        return Some("Lesebefehl mit Platzhalter im Verzeichnispfad");
    }
    let Some(last_regex) = glob_to_regex(last) else {
        return Some("Lesebefehl mit nicht prüfbarem Platzhalter");
    };
    let dir_part = dir.map(|dir| format!("{dir}/")).unwrap_or_default();
    let prefixes: Vec<String> = if arg.starts_with('/') || below_unknown_directory(arg).is_some() {
        vec![dir_part]
    } else {
        cd_prefixes
            .iter()
            .map(String::as_str)
            .chain(SECRET_RELATIVE_PREFIXES.iter().copied())
            .map(|prefix| format!("{prefix}{dir_part}"))
            .collect()
    };
    // Building the prefixes is work too, whether a candidate matches or not.
    if !budget.spend(prefixes.iter().map(String::len).sum()) {
        return None;
    }
    SECRET_FILE_CANDIDATES
        .iter()
        .chain(FURTHER_GLOB_CANDIDATES)
        .enumerate()
        .filter(|(_, candidate)| last_regex.is_match(candidate))
        .find_map(|(index, candidate)| {
            let further = index >= SECRET_FILE_CANDIDATES.len();
            prefixes.iter().find_map(|prefix| {
                let joined = format!("{prefix}{candidate}");
                if !budget.spend(joined.len() + MATCH_COST)
                    || (further && below_unknown_directory(&joined).is_none())
                {
                    return None;
                }
                secret_path_match(&normalize_path(&joined))
                    .or_else(|| unknown_directory_secret(&joined, budget))
            })
        })
}
