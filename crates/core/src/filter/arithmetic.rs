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
    let words = without_redirections(form, prefix_words(form));
    let Some((program, args)) = words.split_first() else {
        return false;
    };
    let name_like = |i: usize| {
        args.get(i)
            .is_some_and(|word| word.expands || evaluated_name(&word.text))
    };
    let any_name_like = || (0..args.len()).any(name_like);
    let has = |option: &str| args.iter().any(|word| word.text == option);
    let kind = |word: &PrefixWord| operand_kind(&form[word.start..word.end], word);
    // Only a literal word is judged by its text and a double-quoted number
    // parameter is never an option; any other word can become any option at
    // run time, so it counts as the option asked for. Options end at a
    // literal `--` unless that is the value of an option taking an argument
    // (`takes_value` lists their letters; bash keeps parsing after it).
    let option_with = |letter: char, takes_value: &str| {
        let mut value_pending = false;
        for word in args {
            let is_value = std::mem::take(&mut value_pending);
            match kind(word) {
                Operand::Literal if word.text == "--" => {
                    if is_value {
                        continue;
                    }
                    return false;
                }
                Operand::Literal => {
                    let Some(cluster) = word.text.strip_prefix('-') else {
                        continue;
                    };
                    if cluster.contains(letter) {
                        return true;
                    }
                    // The first letter taking a value ends the cluster; the
                    // value is the rest of the word or else the next word.
                    value_pending = cluster
                        .find(|c| takes_value.contains(c))
                        .is_some_and(|i| i + 1 == cluster.len());
                }
                Operand::Number => {}
                Operand::QuotedName | Operand::Other => return true,
            }
        }
        false
    };
    let any_expands = || args.iter().any(|word| word.expands);
    match program.text.as_str() {
        "let" => true,
        name if DECLARATIONS.contains(&name) => args.iter().any(|word| {
            evaluated_assignment(&form[word.start..word.end], &word.text)
                || (word.text.starts_with(['-', '+']) && word.text[1..].contains(['i', 'n']))
        }),
        // `-C` runs its argument as code.
        "mapfile" | "readarray" => any_name_like() || option_with('C', "dnOsuCc"),
        name if NAME_OPERANDS.contains(&name) => any_name_like(),
        // `wait $!` has no word after it that could become an option.
        "wait" if args.len() == 1 && form[args[0].start..args[0].end] == *"$!" => false,
        "wait" => option_with('p', "p") && any_name_like(),
        // `-W`, `-C` and `-F` take shell code (a word list that is expanded,
        // a command, a function).
        "compgen" | "complete" => {
            option_with('W', VALUE_OPTIONS)
                || option_with('C', VALUE_OPTIONS)
                || option_with('F', VALUE_OPTIONS)
        }
        "test" | "[" => {
            ((has("-v") || has("-R")) && any_name_like()) || expanding_unary_operator(args, kind)
        }
        // Tracing expands `PS4` as a prompt string before each command.
        "set" => has("xtrace") || option_with('x', "") || any_expands(),
        "shopt" => has("xtrace") || any_expands(),
        // bash uses the last `-v`; check every one before the format, and
        // an expanding word up to the format may be a `-v` itself.
        "printf" => {
            // Digits glued to an `&`-started redirection (`2&>file`) are a
            // word for bash, but zsh/mksh take them as a descriptor: such a
            // word neither ends the option scan nor counts as a `-v` value.
            let glued_digits = |word: &PrefixWord| {
                word.text.chars().all(|c| c.is_ascii_digit()) && form[word.end..].starts_with('&')
            };
            let mut i = 0;
            while let Some(word) = args.get(i) {
                let option = word.text.as_str();
                match kind(word) {
                    Operand::Literal => {}
                    // The format.
                    Operand::Number => break,
                    Operand::QuotedName | Operand::Other => return true,
                }
                match option {
                    _ if glued_digits(word) => i += 1,
                    "-v" => {
                        let mut value = i + 1;
                        while args.get(value).is_some_and(glued_digits) {
                            value += 1;
                        }
                        if name_like(value) {
                            return true;
                        }
                        i = value + 1;
                    }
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

/// Letters of the `compgen`/`complete` options that take a value.
const VALUE_OPTIONS: &str = "oAGWFCXPS";

/// `words` without the redirections (`2>file`, `>&2`, `<<< text`, with the
/// target of one whose operator stands alone), which bash removes before it
/// reads the options. A word that starts with something else and runs into a
/// redirection (`-v>file`) keeps that part: it is still an argument.
fn without_redirections(form: &str, words: Vec<PrefixWord>) -> Vec<PrefixWord> {
    let mut kept = Vec::new();
    let mut target_next = false;
    for word in words {
        if std::mem::take(&mut target_next) {
            continue;
        }
        let raw = &form[word.start..word.end];
        let Some(at) = first_redirection(raw) else {
            kept.push(word);
            continue;
        };
        let (before, operator) = raw.split_at(at);
        if !is_descriptor(before, operator) {
            // Read the part before the operator as a word of its own.
            let own = prefix_words(before);
            kept.extend(own.into_iter().map(|part| PrefixWord {
                start: part.start + word.start,
                end: part.end + word.start,
                ..part
            }));
        }
        target_next = operator.chars().all(|c| matches!(c, '<' | '>' | '&' | '|'));
    }
    kept
}

/// Whether `text` in front of the redirection `operator` belongs to it:
/// nothing, a file descriptor number or a `{name}` variable. Digits stay a
/// word in front of an operator that starts with `&` (`2&>file`), as in bash.
fn is_descriptor(text: &str, operator: &str) -> bool {
    text.is_empty()
        || (!operator.starts_with('&') && text.chars().all(|c| c.is_ascii_digit()))
        || text
            .strip_prefix('{')
            .and_then(|rest| rest.strip_suffix('}'))
            .is_some_and(|name| {
                name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                    && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            })
}

/// Byte offset where the first redirection operator in the word `raw` starts:
/// its first `<` or `>` that is not quoted, escaped, inside a `$(…)`/`${…}`
/// expansion or the start of a process substitution, or the unquoted `&` right
/// in front of a `>` (`&>`, `&>>`). Backticks and `$[…]` are not tracked: a
/// word with one is read from the first operator outside quotes.
fn first_redirection(raw: &str) -> Option<usize> {
    let mut chars = raw.char_indices().peekable();
    let (mut single, mut double) = (false, false);
    let mut depth = 0usize;
    // Offset of an unquoted `&` that is the previous character.
    let mut ampersand = None;
    while let Some((i, c)) = chars.next() {
        let before = ampersand.take();
        match c {
            '\\' if !single => {
                chars.next();
            }
            _ if single => single = c != '\'',
            '\'' if !double => single = true,
            '"' => double = !double,
            '$' if chars.next_if(|&(_, n)| n == '(' || n == '{').is_some() => depth += 1,
            '(' if depth > 0 => depth += 1,
            ')' | '}' if depth > 0 => depth -= 1,
            _ if depth > 0 || double => {}
            '&' => ampersand = Some(i),
            '<' | '>' => {
                if chars.peek().is_some_and(|&(_, n)| n == '(') {
                    chars.next();
                    depth += 1;
                } else if c == '>' {
                    return Some(before.unwrap_or(i));
                } else {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// Binary operators of `test`/`[`: a word before one of them is its left
/// operand, not a unary operator.
const TEST_BINARY_OPERATORS: &[&str] = &[
    "=", "==", "!=", "<", ">", "=~", "-eq", "-ne", "-lt", "-le", "-gt", "-ge", "-nt", "-ot", "-ef",
    "-a", "-o",
];

/// How a word in the option area of `printf`, `wait`, `test`, `compgen`,
/// `complete` and `mapfile`/`readarray` may expand. Only the first two are known not to become an
/// option at run time.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Operand {
    /// No expansion at all (no `$`, backtick, glob, brace or tilde prefix):
    /// judged by its text.
    Literal,
    /// `"$?"`, `"$#"`, `"$$"` or `"$!"`, double-quoted: always one number.
    /// Unquoted they may expand to nothing and so count as `Other`.
    Number,
    /// Exactly `"$name"` or `"${name}"`: one argument of any value.
    QuotedName,
    /// Anything else, which may become several arguments or an option.
    Other,
}

/// The [`Operand`] kind of the raw `text` of `word`.
fn operand_kind(text: &str, word: &PrefixWord) -> Operand {
    if !word.expands && !text.starts_with('~') {
        return Operand::Literal;
    }
    if matches!(text, "\"$?\"" | "\"$#\"" | "\"$$\"" | "\"$!\"") {
        return Operand::Number;
    }
    let name = text
        .strip_prefix("\"$")
        .and_then(|rest| rest.strip_suffix('"'))
        .map(|name| {
            name.strip_prefix('{')
                .and_then(|name| name.strip_suffix('}'))
                .unwrap_or(name)
        });
    match name {
        Some(name)
            if name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') =>
        {
            Operand::QuotedName
        }
        _ => Operand::Other,
    }
}

/// Whether a word of `test`/`[` may be `-v`/`-R` with a variable name after
/// it. Literal words and double-quoted number parameters never are
/// (an unquoted one may vanish, see below). `"$name"` is one
/// argument: it counts when another word follows that is not a literal
/// binary operator (the closing `]` does not count). Any other expanding
/// word may bring its own name, so it counts wherever it stands.
fn expanding_unary_operator(args: &[PrefixWord], kind: impl Fn(&PrefixWord) -> Operand) -> bool {
    let args = match args.split_last() {
        Some((last, rest)) if last.text == "]" && kind(last) == Operand::Literal => rest,
        _ => args,
    };
    args.iter().enumerate().any(|(i, word)| match kind(word) {
        Operand::Literal | Operand::Number => false,
        // An unquoted number parameter that may vanish is harmless in front
        // of a binary operator, which then still has its left operand.
        Operand::Other if matches!(word.text.as_str(), "$?" | "$#" | "$$" | "$!") => {
            !followed_by_binary_operator(args, i, &kind)
        }
        Operand::Other => true,
        Operand::QuotedName => !followed_by_binary_operator(args, i, &kind) && i + 1 < args.len(),
    })
}

/// Whether the word after `args[i]` is a literal binary operator of `test`.
fn followed_by_binary_operator(
    args: &[PrefixWord],
    i: usize,
    kind: &impl Fn(&PrefixWord) -> Operand,
) -> bool {
    args.get(i + 1).is_some_and(|next| {
        kind(next) == Operand::Literal && TEST_BINARY_OPERATORS.contains(&next.text.as_str())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digits_are_a_descriptor_only_before_an_operator_not_starting_with_ampersand() {
        assert!(is_descriptor("2", ">file"));
        assert!(is_descriptor("2", "<file"));
        assert!(is_descriptor("", "&>file"));
        assert!(!is_descriptor("2", "&>file"));
        assert!(!is_descriptor("2", "&>>file"));
        assert!(is_descriptor("{fd}", ">file"));
    }
}
