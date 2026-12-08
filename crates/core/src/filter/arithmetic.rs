//! Places where bash evaluates the content of a variable as code although
//! the command text shows no substitution (Spec 0002, §4.5): an arithmetic
//! expression, whose variables are evaluated recursively and whose array
//! subscripts are expanded, or a prompt string.
//!
//! The parameter expansions and `$[...]` that do this are found by the
//! lexer ([`super::shell_lexer::Lexed::evaluating_expansion`]); this module
//! adds the builtins that evaluate an argument arithmetically or read it as
//! a variable name, where a subscript is evaluated the same way. Each only
//! asks for a confirmation, it never decides on its own.

use super::prefix_words::{prefix_words, PrefixWord};
use super::shell_lexer::{lex, CommentMode, EVALUATING_EXPANSION};

const ARITHMETIC_BUILTIN: &str =
    "Builtin wertet Argumente arithmetisch oder als Variablennamen mit Index aus \
     (let, declare -i/-n, printf -v, read, test -v, ...), führt ein Argument als \
     Shell-Code aus (compgen/complete -W/-C/-F, mapfile -C) oder schaltet die \
     Ablaufverfolgung ein (set -x), was dabei ausgeführt wird, hängt vom Inhalt von \
     Variablen ab und ist nicht sicher prüfbar";

/// Builtins that set or declare the variables named in their arguments.
const DECLARATIONS: &[&str] = &["declare", "typeset", "local", "export", "readonly"];
/// Builtins whose operands are variable names.
const NAME_OPERANDS: &[&str] = &["read", "mapfile", "readarray", "unset", "getopts"];
/// Every builtin [`evaluates_arguments`] looks at.
const BUILTINS: &[&str] = &[
    "let",
    "declare",
    "typeset",
    "local",
    "export",
    "readonly",
    "read",
    "mapfile",
    "readarray",
    "unset",
    "getopts",
    "wait",
    "test",
    "[",
    "printf",
    "set",
    "shopt",
    "compgen",
    "complete",
];
/// Variables bash itself gives the integer attribute: a value assigned to
/// one is evaluated arithmetically.
const INTEGER_VARIABLES: &[&str] = &["RANDOM", "SRANDOM", "HISTCMD", "OPTIND", "BASHPID"];

/// Why the segment `raw` (with its substitutions) or one of its `forms`
/// (the literal and the resolved forms, command word first) lets bash
/// evaluate variable content as code, if it does.
pub(super) fn opaque_reason(raw: &str, forms: &[String]) -> Option<&'static str> {
    if ["${", "$[", "$,", "$}"]
        .iter()
        .any(|start| raw.contains(start))
        && lex(raw, CommentMode::Strip).is_some_and(|lexed| lexed.evaluating_expansion)
    {
        return Some(EVALUATING_EXPANSION);
    }
    (has_named_descriptor(raw)
        || forms
            .iter()
            .any(|form| assigns_evaluated(form) || evaluates_arguments(form)))
    .then_some(ARITHMETIC_BUILTIN)
}

/// Whether `name` (as written, or as the shell passes it on) is one whose
/// assignment bash evaluates: with a subscript, from an expansion, or an
/// integer variable of bash.
fn evaluated_name(name: &str) -> bool {
    name.contains(['$', '`', '[']) || INTEGER_VARIABLES.contains(&name)
}

/// Whether an assignment word `NAME=VALUE` / `NAME+=VALUE` (raw and as the
/// shell passes it on) sets an evaluated name or assigns a compound value
/// with a subscript (`([i]=v)`).
fn evaluated_assignment(raw: &str, text: &str) -> bool {
    let name_of = |word: &str| {
        word.split_once('=')
            .map(|(name, value)| (name.trim_end_matches('+').to_string(), value.to_string()))
    };
    let (Some((raw_name, _)), Some((name, value))) = (name_of(raw), name_of(text)) else {
        return evaluated_name(raw) || evaluated_name(text);
    };
    evaluated_name(&raw_name)
        || evaluated_name(&name)
        || (value.starts_with('(') && value.contains('['))
}

/// Whether the assignments `form` starts with set an evaluated name.
fn assigns_evaluated(form: &str) -> bool {
    let first = form.split([' ', '\t']).next().unwrap_or_default();
    if !first.contains('=') {
        return false;
    }
    prefix_words(form)
        .iter()
        .take_while(|word| {
            word.text
                .split_once('=')
                .is_some_and(|(name, _)| is_assignment_name(name))
        })
        .any(|word| evaluated_assignment(&form[word.start..word.end], &word.text))
}

/// `NAME`, `NAME[...]`, optionally with the `+` of `+=`.
fn is_assignment_name(name: &str) -> bool {
    let name = name.strip_suffix('+').unwrap_or(name);
    let name = name
        .strip_suffix(']')
        .and_then(|name| name.split_once('[').map(|(name, _)| name))
        .unwrap_or(name);
    name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Whether a redirection names the variable for its file descriptor with
/// a subscript or an expansion (`{name[i]}<file`).
fn has_named_descriptor(raw: &str) -> bool {
    raw.match_indices(['<', '>']).any(|(i, _)| {
        raw[..i].strip_suffix('}').is_some_and(|before| {
            before
                .rfind('{')
                .is_some_and(|open| before[open + 1..].contains(['[', '$', '`']))
        })
    })
}

/// Whether the command `form` (its command word first) is a builtin that
/// evaluates an argument arithmetically, reads one as an evaluated variable
/// name (see [`evaluated_name`]; also an expansion that may give one) or as
/// code (`mapfile -C`, `compgen`/`complete -W/-C/-F`), or turns on tracing.
fn evaluates_arguments(form: &str) -> bool {
    let first = form.split([' ', '\t']).next().unwrap_or_default();
    if !BUILTINS.contains(&first) {
        return false;
    }
    let words = prefix_words(form);
    let Some((program, args)) = words.split_first() else {
        return false;
    };
    let name_like = |i: usize| {
        args.get(i)
            .is_some_and(|word| word.expands || evaluated_name(&word.text))
    };
    let any_name_like = || (0..args.len()).any(name_like);
    let has = |option: &str| args.iter().any(|word| word.text == option);
    // A word that expands (a variable, a brace or glob) can become any
    // option at run time, so it counts as the option asked for. Options end
    // at `--`.
    let option_with = |letter: char| {
        args.iter()
            .take_while(|word| word.expands || word.text != "--")
            .any(|word| {
                word.expands
                    || (word.text.starts_with('-')
                        && !word.text.starts_with("--")
                        && word.text.contains(letter))
            })
    };
    let any_expands = || args.iter().any(|word| word.expands);
    match program.text.as_str() {
        "let" => true,
        name if DECLARATIONS.contains(&name) => args.iter().any(|word| {
            evaluated_assignment(&form[word.start..word.end], &word.text)
                || (word.text.starts_with(['-', '+']) && word.text[1..].contains(['i', 'n']))
        }),
        // `-C` runs its argument as code.
        "mapfile" | "readarray" => any_name_like() || option_with('C'),
        name if NAME_OPERANDS.contains(&name) => any_name_like(),
        "wait" => option_with('p') && any_name_like(),
        // `-W`, `-C` and `-F` take shell code (a word list that is expanded,
        // a command, a function).
        "compgen" | "complete" => option_with('W') || option_with('C') || option_with('F'),
        "test" | "[" => {
            ((has("-v") || has("-R")) && any_name_like()) || expanding_unary_operator(form, args)
        }
        // Tracing expands `PS4` as a prompt string before each command.
        "set" => has("xtrace") || option_with('x') || any_expands(),
        "shopt" => has("xtrace") || any_expands(),
        // bash uses the last `-v`; check every one before the format, and
        // an expanding word up to the format may be a `-v` itself.
        "printf" => {
            let mut i = 0;
            while let Some(word) = args.get(i) {
                let option = word.text.as_str();
                match option {
                    _ if word.expands => return true,
                    "-v" if name_like(i + 1) => return true,
                    "-v" => i += 2,
                    _ if option.starts_with("-v") && name_like(i) => return true,
                    _ if option.starts_with("-v") => i += 1,
                    _ => break,
                }
            }
            false
        }
        _ => false,
    }
}

/// Binary operators of `test`/`[`: a word before one of them is its left
/// operand, not a unary operator.
const TEST_BINARY_OPERATORS: &[&str] = &[
    "=", "==", "!=", "<", ">", "=~", "-eq", "-ne", "-lt", "-le", "-gt", "-ge", "-nt", "-ot", "-ef",
    "-a", "-o",
];

/// Whether an expanding word of `test`/`[` may be `-v`/`-R` with a variable
/// name after it. A word that can split into several arguments (an unquoted
/// variable, a brace or glob) may bring its own name, so it counts wherever
/// it stands. A word wholly inside double quotes stays one argument: it
/// counts when another word follows that is not a literal binary operator
/// (the closing `]` does not count).
fn expanding_unary_operator(form: &str, args: &[PrefixWord]) -> bool {
    let args = match args.split_last() {
        Some((last, rest)) if last.text == "]" && !last.expands => rest,
        _ => args,
    };
    let splits =
        |word: &PrefixWord| word.expands && !wholly_double_quoted(&form[word.start..word.end]);
    args.iter().any(splits)
        || args.windows(2).any(|pair| {
            pair[0].expands
                && !(TEST_BINARY_OPERATORS.contains(&pair[1].text.as_str()) && !pair[1].expands)
        })
}

/// Whether the raw `word` is one double-quoted string (`"$x"`), which the
/// shell neither splits nor globs.
fn wholly_double_quoted(word: &str) -> bool {
    word.len() >= 2
        && word.starts_with('"')
        && word.ends_with('"')
        && !word[1..word.len() - 1].contains(['"', '\\'])
}
