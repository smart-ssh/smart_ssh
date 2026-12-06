//! Code in another language that can start a command: `awk` programs, Lua,
//! R, AppleScript, and the code of `python -c`, `perl -e` and the like. The
//! language itself is not read; the shell commands its usual calls
//! (`system("…")`, `os.execute("…")`, `subprocess.run([…])`, backticks)
//! pass as string literals are evaluated where they can be found.

use std::sync::OnceLock;

use regex::Regex;

use super::{walk, Found, Words, READS_STDIN};
use crate::filter::parser::{program_source, ProgramSource};
use crate::filter::wrapper_options::OptionTable;

const OTHER_LANGUAGE: &str = "Programm führt Code einer anderen Sprache aus (awk, Lua, R, \
                              AppleScript, ...), der weitere Kommandos starten kann";

/// A call that starts a command, followed by its string argument(s).
fn command_call() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?:\bsystem2?|\bos\.execute|\bpopen|\bPopen|\bexec(?:Sync|FileSync|vp?|lp?)?|\bspawn(?:Sync)?|\bshell_exec|\bpassthru|\bproc_open|\bcheck_call|\bcheck_output|\bcall|\brun|\bgetoutput|\bgetstatusoutput|\bshell\s+script)\s*\(?\s*(\[[^\]]*\]|"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*')"#,
        )
        .expect("command call regex is valid")
    })
}

fn string_literal() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#""((?:[^"\\]|\\.)*)"|'((?:[^'\\]|\\.)*)'"#).expect("string regex is valid")
    })
}

/// Backticks (`` `cmd` ``, Perl/Ruby/PHP) and awk's `print | "cmd"` /
/// `"cmd" | getline`.
fn piped_or_backticked() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"`([^`]*)`|\|&?\s*"((?:[^"\\]|\\.)*)"|"((?:[^"\\]|\\.)*)"\s*\|&?\s*getline"#)
            .expect("pipe regex is valid")
    })
}

/// The shell commands `code` passes to the calls above as string literals;
/// a list (`["docker", "rm", "x"]`) is one command of its strings.
pub(super) fn embedded_commands(code: &str) -> Vec<String> {
    let unescape = |text: &str| text.replace("\\\"", "\"").replace("\\'", "'");
    let mut commands = Vec::new();
    for call in command_call().captures_iter(code) {
        let argument = &call[1];
        let strings: Vec<String> = string_literal()
            .captures_iter(argument)
            .filter_map(|s| s.get(1).or_else(|| s.get(2)))
            .map(|s| unescape(s.as_str()))
            .collect();
        if !strings.is_empty() {
            commands.push(strings.join(" "));
        }
    }
    for found in piped_or_backticked().captures_iter(code) {
        if let Some(text) = found
            .get(1)
            .or_else(|| found.get(2))
            .or_else(|| found.get(3))
        {
            commands.push(unescape(text.as_str()));
        }
    }
    commands
}

/// Whether `code` (an awk program) can start a command: `system()`, a pipe
/// to or from a command (`print | cmd`, `cmd | getline`, `|&`) or an
/// indirect call (`@name()`, gawk), wherever the command string comes from.
/// Whether a `/` starts a regular expression or divides depends on awk's
/// grammar (`a / 2`, `print /x/`, `x++/2`); the text is read both ways and
/// either reading counts.
fn awk_runs_commands(code: &str) -> bool {
    [false, true].into_iter().any(|by_grammar| {
        let code = awk_without_literals(code, by_grammar);
        let bytes = code.as_bytes();
        let pipe = bytes.iter().enumerate().any(|(i, &b)| {
            b == b'|' && bytes.get(i + 1) != Some(&b'|') && (i == 0 || bytes[i - 1] != b'|')
        });
        pipe || code.contains("system") || code.contains('@')
    })
}

/// awk keywords after which a `/` starts a regular expression.
const AWK_KEYWORDS: &[&str] = &[
    "BEGIN",
    "END",
    "BEGINFILE",
    "ENDFILE",
    "function",
    "func",
    "if",
    "else",
    "while",
    "for",
    "do",
    "break",
    "continue",
    "next",
    "nextfile",
    "exit",
    "return",
    "delete",
    "in",
    "getline",
    "print",
    "printf",
    "case",
    "default",
    "switch",
];

/// `code` without its string and regular-expression literals, so a `|` in
/// `/a|b/` is no pipe. Without `by_grammar`, a `/` only starts a regular
/// expression where no operand can end before it (at the start, after `(`,
/// `,`, `~`, `!`, `{`, `}`, `;`, `&&`, `||` or a line break). With it, as
/// awk reads it: a `/` divides only after a number, a name that is no
/// keyword, `]` or a literal, and starts a regular expression elsewhere
/// (also after `=`, `$`, `+`, `?`). After `)` it can be either (`(a)/2`,
/// `if (x) /re/`), so this reading takes it as a regular expression.
fn awk_without_literals(code: &str, by_grammar: bool) -> String {
    let mut result = String::with_capacity(code.len());
    let mut chars = code.chars().peekable();
    let mut last: Option<char> = None;
    let mut word = String::new();
    let mut after_literal = false;
    while let Some(c) = chars.next() {
        let regex = c == '/' && {
            if by_grammar {
                let operand = after_literal
                    || last.is_some_and(|l| l.is_ascii_digit() || matches!(l, '.' | ']'))
                    || (last.is_some_and(|l| l.is_alphanumeric() || l == '_')
                        && !AWK_KEYWORDS.contains(&word.as_str()));
                !operand
            } else {
                last.is_none_or(|l| {
                    matches!(
                        l,
                        '(' | ',' | '~' | '!' | '{' | '}' | ';' | '&' | '|' | '\n'
                    )
                })
            }
        };
        if c == '"' || regex {
            while let Some(inner) = chars.next() {
                if inner == '\\' {
                    chars.next();
                } else if inner == c || inner == '\n' {
                    break;
                }
            }
            result.push(' ');
            after_literal = true;
            last = Some(c);
            word.clear();
            continue;
        }
        result.push(c);
        if c.is_alphanumeric() || c == '_' {
            if !last.is_some_and(|l| l.is_alphanumeric() || l == '_') {
                word.clear();
            }
            word.push(c);
        }
        if c == '\n' || !c.is_whitespace() {
            after_literal = false;
            last = Some(c);
        }
    }
    result
}

/// `python -c`, `perl -e`, `ruby -e`, `node -e`, `php -r`: the engine
/// already asks for `Confirm` and evaluates the code as a command; here the
/// commands it passes to `system` and the like are added.
pub(super) fn interpreter(form: &str, found: &mut Found) {
    if let Some(ProgramSource::Code(codes)) = program_source(form) {
        for code in codes {
            embedded_commands(&code)
                .into_iter()
                .for_each(|command| found.code(command));
        }
    }
}

/// Whether `name` is a script interpreter that `program_source` reads.
pub(super) fn is_interpreter(name: &str) -> bool {
    ["python", "pypy"].iter().any(|prefix| {
        name.strip_prefix(prefix)
            .is_some_and(|v| v.chars().all(|c| c.is_ascii_digit() || c == '.'))
    }) || matches!(name, "perl" | "ruby" | "node" | "nodejs" | "php")
}

const AWK_OPTIONS: OptionTable = OptionTable {
    short_value: "FvfeEilW",
    short_optional: "",
    short_flags: "bcCdDghMnNoOpPrsStV",
    long: &[
        ("field-separator", true),
        ("assign", true),
        ("file", true),
        ("source", true),
        ("exec", true),
        ("include", true),
        ("load", true),
        ("characters-as-bytes", false),
        ("traditional", false),
        ("copyright", false),
        ("dump-variables", false),
        ("debug", false),
        ("gen-pot", false),
        ("help", false),
        ("lint", false),
        ("bignum", false),
        ("use-lc-numeric", false),
        ("non-decimal-data", false),
        ("optimize", false),
        ("profile", false),
        ("pretty-print", false),
        ("posix", false),
        ("re-interval", false),
        ("no-optimize", false),
        ("sandbox", false),
        ("version", false),
    ],
};

/// `awk [options] 'program' files…`, `-e`/`--source` programs: a program
/// that can start a command (`system()`, a pipe to or from a command)
/// needs `Confirm`; the commands found in it are evaluated.
pub(super) fn awk(words: &Words, found: &mut Found) {
    let walked = walk(words, 1, usize::MAX, &AWK_OPTIONS, true);
    found.unsure_if(walked.unknown);
    let mut programs: Vec<&str> = walked.values(&["e", "source"]).collect();
    if programs.is_empty() && !walked.has(&["f", "file", "E", "exec"]) {
        programs.extend(walked.operands.first().map(|&i| words.text(i)));
    }
    for program in programs {
        if awk_runs_commands(program) {
            found.unsure(OTHER_LANGUAGE);
            embedded_commands(program)
                .into_iter()
                .for_each(|command| found.code(command));
        }
    }
}

/// Options of `lua`, `Rscript` and `osascript` that take code, and those
/// that take another value.
const LUA_OPTIONS: OptionTable = OptionTable {
    short_value: "el",
    short_optional: "",
    short_flags: "iEvW",
    long: &[],
};

const OSASCRIPT_OPTIONS: OptionTable = OptionTable {
    short_value: "els",
    short_optional: "",
    short_flags: "i",
    long: &[],
};

const RSCRIPT_OPTIONS: OptionTable = OptionTable {
    short_value: "e",
    short_optional: "",
    short_flags: "",
    long: &[
        ("verbose", false),
        ("default-packages", false),
        ("no-environ", false),
        ("no-site-file", false),
        ("no-init-file", false),
        ("vanilla", false),
        ("help", false),
        ("version", false),
    ],
};

/// `lua -e CODE`, `Rscript -e EXPR`, `osascript -e STATEMENT`: code in
/// another language, `Confirm`; without code or a script operand the
/// program is read from stdin.
pub(super) fn other_language(words: &Words, name: &str, found: &mut Found) {
    let table = match name {
        "osascript" => &OSASCRIPT_OPTIONS,
        "rscript" => &RSCRIPT_OPTIONS,
        _ => &LUA_OPTIONS,
    };
    let walked = walk(words, 1, usize::MAX, table, false);
    let codes: Vec<&str> = walked.values(&["e"]).collect();
    if codes.is_empty() {
        if walked.end >= words.len() || words.text(walked.end) == "-" {
            found.unsure(READS_STDIN);
        }
        return;
    }
    found.unsure(OTHER_LANGUAGE);
    for code in codes {
        embedded_commands(code)
            .into_iter()
            .for_each(|command| found.code(command));
    }
}
