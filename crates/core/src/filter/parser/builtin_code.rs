//! Shell builtins that run code given as their arguments: `eval` runs it
//! now, `trap` and `alias` store it to run later (issue #55).

use super::resolve_effective_command;

/// If the segment is an `eval` call, returns the code `eval` runs: its
/// arguments with quotes removed, joined by single spaces (what the shell
/// passes to its parser). `literal` as for
/// [`opaque_command_word_reason`](super::opaque_command_word_reason).
/// Falls back to the raw argument text when it cannot be tokenised.
pub(crate) fn eval_code(literal: &str) -> Option<String> {
    let resolved = resolve_effective_command(literal);
    let trimmed = resolved.trim_start();
    let rest_start = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
    let (program, rest) = trimmed.split_at(rest_start);
    if !program.eq_ignore_ascii_case("eval") {
        return None;
    }
    let code = match shell_words::split(rest) {
        Ok(words) => words.join(" "),
        Err(_) => rest.trim().to_string(),
    };
    Some(code)
}

/// The codes an `eval` call may run (Issue #1208): [`eval_code`], and the
/// same code without a leading `--` and the parameter expansions in front
/// of the command (`eval -- $X reboot`), whose value may be empty, so the
/// shell drops them. A command substitution in front is dropped when the
/// code is evaluated. Empty for any other segment.
pub(crate) fn eval_codes(literal: &str) -> Vec<String> {
    let Some(code) = eval_code(literal) else {
        return Vec::new();
    };
    let mut codes = vec![code];
    if let Ok(words) = shell_words::split(&codes[0]) {
        let words = words.strip_prefix(&["--".to_string()]).unwrap_or(&words);
        let start = words
            .iter()
            .position(|word| {
                !word.starts_with('$') || !is_only_expansion(word) || word.starts_with("$(")
            })
            .unwrap_or(words.len());
        let variant = words[start..].join(" ");
        if variant != codes[0] {
            codes.push(variant);
        }
    }
    codes
}

/// Whether the argument `word` (quotes removed) is only a parameter
/// expansion or command substitution, which the shell drops when its value
/// is empty.
fn is_only_expansion(word: &str) -> bool {
    let name = |name: &str| {
        !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    };
    (word.starts_with("$(") && word.ends_with(')'))
        || (word.len() > 1 && word.starts_with('`') && word.ends_with('`'))
        || (word.starts_with("${") && word.ends_with('}'))
        || word.strip_prefix('$').is_some_and(name)
}

/// The argument lists `args` may stand for when its arguments that are only
/// an expansion are empty: `args` itself, without all of them, and without
/// each of the first four.
fn without_empty_expansions(args: &[String]) -> Vec<Vec<String>> {
    let expansions: Vec<usize> = (0..args.len())
        .filter(|&i| is_only_expansion(&args[i]))
        .collect();
    let mut variants = vec![args.to_vec()];
    if expansions.is_empty() {
        return variants;
    }
    let without = |skip: &dyn Fn(usize) -> bool| -> Vec<String> {
        (0..args.len())
            .filter(|&i| !skip(i))
            .map(|i| args[i].clone())
            .collect()
    };
    variants.push(without(&|i| expansions.contains(&i)));
    for &e in expansions.iter().take(4) {
        variants.push(without(&|i| i == e));
    }
    variants
}

/// Which shell construct stores code for later execution (issue #55).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeferredCodeKind {
    /// `trap ACTION SIGNAL...`: the action runs when a signal arrives or the
    /// shell exits.
    Trap,
    /// `alias NAME=VALUE`: the value runs whenever a later command starts
    /// with `NAME`.
    Alias,
}

/// A segment that stores shell code to run later (issue #55).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeferredCode {
    pub(crate) kind: DeferredCodeKind,
    /// The stored code, one entry per handler/alias value, quotes removed.
    /// Empty when the code could not be extracted reliably — the segment is
    /// then only floored at `Confirm` (fail closed).
    pub(crate) codes: Vec<String>,
}

/// Whether `word` can be a signal specification (`EXIT`, `INT`, `SIGTERM`,
/// `15`, `RTMIN+1`). A lone `trap WORD` with such a word resets that signal;
/// any other lone operand is treated as code, fail closed.
fn is_signal_spec(word: &str) -> bool {
    !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '+' | '-'))
}

/// If the segment is a `trap` call that sets a handler, or an `alias` call
/// that defines at least one alias, returns the code it stores. `literal` as
/// for [`opaque_command_word_reason`](super::opaque_command_word_reason);
/// wrappers such as `command`/`builtin` are resolved first, like for
/// [`eval_code`].
///
/// Exempt (returns `None`), because they store no code:
/// - `trap`, `trap -p [SIG...]`, `trap -l` (listing);
/// - `trap - SIG...`, `trap '' SIG...` (reset to default / ignore the
///   signal);
/// - `trap SIG` with a single operand that looks like a signal (reset);
/// - `alias`, `alias NAME...`, `alias -p` (listing — no argument with `=`).
///
/// Everything else that is not clearly one of those forms counts as a
/// definition (fail closed): an unknown `trap` option, a lone `trap`
/// operand that is not a signal name, or input that cannot be tokenised
/// but contains a `=` (alias) or an operand (trap).
pub(crate) fn deferred_code(literal: &str) -> Option<DeferredCode> {
    let resolved = resolve_effective_command(literal);
    let trimmed = resolved.trim_start();
    let rest_start = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
    let (program, rest) = trimmed.split_at(rest_start);
    let kind = if program.eq_ignore_ascii_case("trap") {
        DeferredCodeKind::Trap
    } else if program.eq_ignore_ascii_case("alias") {
        DeferredCodeKind::Alias
    } else {
        return None;
    };
    let Ok(args) = shell_words::split(rest) else {
        // Not tokenisable: no reliable extraction. Read-only forms never
        // need quoting, so anything that might define code is floored.
        let might_define = match kind {
            DeferredCodeKind::Trap => !rest.trim().is_empty(),
            DeferredCodeKind::Alias => rest.contains('='),
        };
        return might_define.then_some(DeferredCode {
            kind,
            codes: Vec::new(),
        });
    };
    let codes = match kind {
        // Issue #1208: an argument that is only an expansion may be empty,
        // and the handler is then a later word (`trap $(true) 'reboot'
        // EXIT`); every such reading counts.
        DeferredCodeKind::Trap => {
            let mut found = false;
            let mut codes: Vec<String> = Vec::new();
            for handler in without_empty_expansions(&args)
                .iter()
                .filter_map(|args| trap_handler(args))
            {
                found = true;
                for code in handler {
                    if !codes.contains(&code) {
                        codes.push(code);
                    }
                }
            }
            if !found {
                return None;
            }
            codes
        }
        DeferredCodeKind::Alias => alias_values(&args)?,
    };
    Some(DeferredCode { kind, codes })
}

/// `trap` arguments → the handler it sets (as a one-element list), or
/// `None` for the read-only and reset forms listed at [`deferred_code`].
/// An unknown option yields an empty list (`Confirm`, nothing to evaluate).
fn trap_handler(args: &[String]) -> Option<Vec<String>> {
    // Only the first argument can be an option: `trap` takes no option
    // values, and its operands start right after it.
    let operands = match args.first().map(String::as_str) {
        Some("--") => &args[1..],
        // `-p`/`-l` only list handlers/signals; with them, the remaining
        // operands are signal names, not an action.
        Some("-p" | "-l" | "-lp" | "-pl") => return None,
        // `-` alone is the reset action, handled below as an operand.
        Some(arg) if arg.starts_with('-') && arg != "-" => return Some(Vec::new()),
        _ => args,
    };
    match operands {
        [] => None,
        [single] if is_signal_spec(single) => None,
        [action, ..] if action == "-" || action.is_empty() => None,
        [action, ..] => Some(vec![action.clone()]),
    }
}

/// `alias` arguments → the value of every `NAME=VALUE` definition, or
/// `None` when there is none (listing forms). Any argument with a `=`
/// counts, even one that starts with `-` (fail closed: shells differ in
/// which options they accept before a definition).
fn alias_values(args: &[String]) -> Option<Vec<String>> {
    let values: Vec<String> = args
        .iter()
        .filter_map(|arg| arg.split_once('=').map(|(_, value)| value.to_string()))
        .collect();
    (!values.is_empty()).then_some(values)
}
