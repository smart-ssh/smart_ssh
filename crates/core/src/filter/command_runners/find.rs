//! `find`: the commands of `-exec` and its variants, and `-delete`.

use super::{braces_may_hold_option, has_braces, Found, PrefixWord, Words};

/// The actions that run the words behind them.
const EXEC_ACTIONS: &[&str] = &["-exec", "-execdir", "-ok", "-okdir"];

/// Tests, options and actions that take the next word as their argument
/// (GNU and BSD).
const WITH_ARGUMENT: &[&str] = &[
    "-amin",
    "-anewer",
    "-atime",
    "-cmin",
    "-cnewer",
    "-context",
    "-ctime",
    "-files0-from",
    "-flags",
    "-fls",
    "-fprint",
    "-fprint0",
    "-fstype",
    "-gid",
    "-group",
    "-ilname",
    "-iname",
    "-inum",
    "-ipath",
    "-iregex",
    "-iwholename",
    "-links",
    "-lname",
    "-maxdepth",
    "-mindepth",
    "-mmin",
    "-mtime",
    "-name",
    "-newer",
    "-path",
    "-perm",
    "-printf",
    "-regex",
    "-regextype",
    "-samefile",
    "-size",
    "-type",
    "-uid",
    "-used",
    "-user",
    "-wholename",
    "-xattrname",
    "-xtype",
];

/// Words of a `find` expression that are not a starting point.
fn is_expression(word: &str) -> bool {
    (word.starts_with('-') && word.len() > 1) || matches!(word, "(" | ")" | "!" | ",")
}

/// Whether the shell can still make `word`, which is no argument of a test,
/// an action that runs a command: `$X-exec`, `-ex$X`, `-e*`. The value of a
/// variable alone (`$DIR`) and a longer name (`$DIR-old`) are left alone.
fn may_become_exec(word: &PrefixWord) -> bool {
    if !word.expands {
        return false;
    }
    let mut text = word.text.as_str();
    while let Some(rest) = text.strip_prefix('$') {
        let braced = rest.strip_prefix('{').and_then(|rest| rest.split_once('}'));
        text = braced.map_or_else(
            || rest.trim_start_matches(|c: char| c == '_' || c.is_ascii_alphanumeric()),
            |(_, rest)| rest,
        );
    }
    if !text.starts_with('-') {
        return false;
    }
    match text.find(['$', '`', '{', '*', '?', '[']) {
        Some(end) => EXEC_ACTIONS
            .iter()
            .any(|name| name.starts_with(&text[..end])),
        None => EXEC_ACTIONS.contains(&text),
    }
}

/// `find`: the command of each `-exec`/`-execdir`/`-ok`/`-okdir` (up to `;`
/// or `{} +`) runs directly, with `{}` standing for a found path: the
/// starting points stand in for it. It needs a rule of its own. `-delete`
/// removes what it finds, like `rm -r` on the starting points.
pub(super) fn find(words: &Words, found: &mut Found) {
    let len = words.len();
    let mut i = 1;
    while i < len {
        match words.text(i) {
            "-H" | "-L" | "-P" => i += 1,
            "-D" => i += 2,
            text if text.starts_with("-O") => i += 1,
            _ => break,
        }
    }
    let first_path = i;
    while i < len && !is_expression(words.text(i)) {
        i += 1;
    }
    let paths = if i > first_path {
        words.raw(first_path, i)
    } else {
        ".".to_string()
    };
    let mut is_argument = false;
    for word in words.words.get(1..i).unwrap_or_default() {
        found.unsure_if(braces_may_hold_option(word) || may_become_exec(word) || word.text == ";");
    }
    while i < len {
        let word = &words.words[i];
        found.unsure_if(braces_may_hold_option(word));
        // A `;` that ends no command seen here ends one the shell makes of
        // an expansion (`find . $X prog \;`).
        found.unsure_if(!is_argument && (may_become_exec(word) || word.text == ";"));
        is_argument = !is_argument && WITH_ARGUMENT.contains(&word.text.as_str());
        match word.text.as_str() {
            text if EXEC_ACTIONS.contains(&text) => {
                let start = i + 1;
                let mut end = start;
                while end < len
                    && words.text(end) != ";"
                    && !(words.text(end) == "+" && end > start && words.text(end - 1) == "{}")
                {
                    let word = &words.words[end];
                    // The end of the command may be in there (`{\;,-exec}`).
                    found.unsure_if(has_braces(word) && word.text.contains([';', '+']));
                    end += 1;
                }
                found.own_code(with_paths(&words.raw(start, end), &paths));
                i = end + 1;
                is_argument = false;
            }
            "-delete" => {
                found.code(format!("rm -r {paths}"));
                i += 1;
            }
            _ => i += 1,
        }
    }
}

/// `code` with each `{}` replaced by `paths`, as long as that keeps the text
/// within a bound of its length (and `paths` holds no `{}` itself, which
/// would grow it at every level of nested calls).
pub(super) fn with_paths(code: &str, paths: &str) -> String {
    let count = code.matches("{}").count();
    if count == 0
        || paths.contains('{')
        || count.saturating_mul(paths.len()) > code.len().saturating_mul(2) + 4096
    {
        return code.to_string();
    }
    code.replace("{}", paths)
}
