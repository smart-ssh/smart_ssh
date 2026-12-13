//! Redactor rules for whole secret key names, multi-word passphrases and YAML
//! block scalars (issue #1951, Spec 0095 A7/A8, ADR 0179).
//!
//! Two groups of rules, in two places of the rule list (`built_in_patterns`):
//!
//! - [`credential_line_rules`] replace the former single keyword-line rule at
//!   its old position. They match exactly what that rule matched (a keyword
//!   without any name character in front) and replace it exactly as before.
//!   Where the value of a password keyword runs on to the end of the line,
//!   they only leave a marker; the text itself is not touched yet.
//! - [`late_rules`] run **after** every rule that depends on an anchor
//!   (Bearer/Basic, Docker auth, command-line passwords, htpasswd, netrc, URL
//!   userinfo). They mask names that merely contain a keyword
//!   (`db_password=`, `SECRET_KEY=`, `"apiKey":`) with the name kept readable,
//!   extend a marked value to the end of the line and mask the body of a YAML
//!   block scalar. Because they run last they cannot take an anchor away from
//!   a rule that would have masked something else.
//!
//! A regex has no look-behind and no back-reference. Two consequences shape
//! this file: the keyword rule consumes the one character in front of a
//! keyword (`pre`), and a block scalar needs one rule per indentation depth.

use regex::Regex;

use super::keywords::{
    key_name_alternation, keyword_alternation, password_alternation, KEY_NAME_CHAR,
};
use super::redactor::PatternRule;

// Two private-use characters mark a placeholder for the late rules: U+E000
// ("word"): the value was one unquoted word of a password key, the rest of its
// line is part of the secret; U+E001 ("block"): the value was a YAML block
// scalar header, the more deeply indented lines below are the secret. Both are
// removed again by the last late rule.

/// A line break. `\r\r\n` is a line break plus an empty line; a lone `\r`
/// ends a line as well (progress output, old Mac files).
const NL: &str = r"(?:\r\n|\r|\n)";
/// A placeholder with a block marker that an earlier late rule left: the
/// marker is kept (`${keep}`) so that the block body rules still find it.
const KEEP: &str = r"\[REDACTED\](?P<keep>\x{E001})";
/// A value in quotes (up to the closing quote, never across a line break).
const QUOTED: &str = r#""[^"\r\n]*"|'[^'\r\n]*'"#;
/// The part in front of a bare keyword: line start or one character that
/// cannot belong to a key name. Part of the match and written back.
const PRE: &str = r"(?P<pre>^|[^A-Za-z0-9_-])";
/// Block scalar header after the key (`|`, `|-`, `>+`, `|2`, optional
/// comment), up to and including the line break.
const BLOCK_HEADER: &str = r"[|>][0-9+-]*[ \t]*(?:#[^\r\n]*)?(?P<eol>\r\n|\r|\n|\z)";

/// Deepest indentation with an exact block scalar rule. Deeper keys use one
/// coarser rule (Spec 0095 §5).
const MAX_EXACT_INDENT: usize = 32;

fn rule(re: &str, replacement: &'static str) -> PatternRule {
    PatternRule {
        regex: Regex::new(re).unwrap_or_else(|e| panic!("built-in pattern is valid: {e}")),
        replacement,
    }
}

/// The keyword-line rules at the position of the former single rule (applied
/// twice by the caller, see below). All of them need a keyword without a name
/// character in front, as before; a keyword inside a longer name belongs to
/// [`late_rules`].
///
/// `pre` is part of the match and written back. A match can therefore not
/// supply the first character of the next one (`"a"password=b`): the caller
/// applies the rules a second time, as for the query-parameter and
/// command-line rules.
///
/// Order matters: block header, quoted value and unquoted word of a password
/// keyword first (they leave a marker or are the same as the last rule), the
/// rule for all other keywords last.
pub(super) fn credential_line_rules() -> Vec<PatternRule> {
    let pw = password_alternation();
    let kw = keyword_alternation();
    vec![
        rule(
            &format!(r#"(?im){PRE}(?:{pw})['"]?[ \t]*[:=][ \t]*{BLOCK_HEADER}"#),
            "${pre}[REDACTED]\u{E001}${eol}",
        ),
        rule(
            &format!(r#"(?im){PRE}(?:{pw})['"]?\s*[:=]\s*(?:{QUOTED})"#),
            "${pre}[REDACTED]",
        ),
        rule(
            &format!(r#"(?im){PRE}(?:{pw})['"]?\s*[:=]\s*\S+"#),
            "${pre}[REDACTED]\u{E000}",
        ),
        rule(
            &format!(r#"(?im){PRE}(?:{kw})['"]?\s*[:=]\s*(?:{QUOTED}|\S+)"#),
            "${pre}[REDACTED]",
        ),
    ]
}

/// The rules for the end of the list. See the module documentation.
pub(super) fn late_rules() -> Vec<PatternRule> {
    let name = KEY_NAME_CHAR;
    let pw = password_alternation();
    let key = key_name_alternation();
    let mut rules = Vec::new();

    // Query parameter with an `@` in the value (Spec 0078, A1) for the whole
    // key name. The early rule keeps the plain keywords; this one runs after
    // the URL userinfo rules, so `https://u:p?apiKey=a@b@h/` is first read as
    // userinfo as before. Twice, for the same reason as the early rule.
    let query = format!(
        r#"(?i)(?P<sep>\?(?:[^\s,;"'#?@&]*&)*)(?P<key>{name}*(?:{key}))=(?:'[^'\r\n]*@[^'\r\n]*'|"[^"\r\n]*@[^"\r\n]*"|[^&#\s,;"']*@[^&#\s,;"']*)"#
    );
    rules.push(rule(&query, "${sep}${key}=[REDACTED]"));
    rules.push(rule(&query, "${sep}${key}=[REDACTED]"));

    // Password key inside a longer name: a block scalar header leaves the
    // marker for the body rules below, otherwise the value is masked up to the
    // closing quote or, unquoted, up to the end of the line.
    let pw_head = format!(r#"(?P<head>{name}*(?:{pw}){name}*['"]?"#);
    rules.push(rule(
        &format!(r#"(?im){pw_head}[ \t]*[:=][ \t]*){BLOCK_HEADER}"#),
        "${head}[REDACTED]\u{E001}${eol}",
    ));
    rules.push(rule(
        &format!(r#"(?i){pw_head}\s*[:=]\s*)(?:{KEEP}|{QUOTED}|\S[^\r\n]*)"#),
        "${head}[REDACTED]${keep}",
    ));

    // Any other key name that contains a keyword or ends in a typical secret
    // stem (`SECRET_KEY`, `clientSecret`, `"apiKey"`): one word or a quoted
    // value.
    rules.push(rule(
        &format!(r#"(?i)(?P<head>{name}*(?:{key})['"]?\s*[:=]\s*)(?:{KEEP}|{QUOTED}|\S+)"#),
        "${head}[REDACTED]${keep}",
    ));

    // The marked word of a bare password keyword: the rest of its line.
    rules.push(rule(
        r"\[REDACTED\]\x{E000}(?:[ \t]+[^\r\n]*)?",
        "[REDACTED]",
    ));

    // Block scalar body: every following line that is indented deeper than
    // the key line. One rule per depth of the key line (a regex cannot count),
    // exact up to `MAX_EXACT_INDENT`; indentation counts spaces and tabs
    // alike. Blank lines belong to the body only when a deeper line follows.
    let body = |deeper: usize| format!(r"(?:(?:{NL}[ \t]*)*{NL}[ \t]{{{deeper}}}[^\r\n]*)*");
    for n in 0..=MAX_EXACT_INDENT {
        rules.push(rule(
            &format!(
                r"(?m)(?P<lead>^|\r)(?P<ind>[ \t]{{{n}}})(?P<line>(?:[^ \t\r\n][^\r\n]*)?\[REDACTED\]\x{{E001}}){}",
                body(n + 1)
            ),
            "${lead}${ind}${line}",
        ));
    }
    let deep = MAX_EXACT_INDENT + 1;
    rules.push(rule(
        &format!(
            r"(?m)(?P<lead>^|\r)(?P<ind>[ \t]{{{deep},}})(?P<line>(?:[^ \t\r\n][^\r\n]*)?\[REDACTED\]\x{{E001}}){}",
            body(deep + 1)
        ),
        "${lead}${ind}${line}",
    ));

    // Markers that no rule above used.
    rules.push(rule(r"\[REDACTED\][\x{E000}\x{E001}]", "[REDACTED]"));
    rules
}
