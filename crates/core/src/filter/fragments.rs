//! Deny rules and the hard blacklist on text the splitter cannot analyse
//! (Spec 0002, 4.4 and 4.7).
//!
//! An ambiguous or over-long command is not split into segments, so the
//! regular evaluation does not see the commands in it. Its text is therefore
//! also cut naively at every operator, group and substitution a command can
//! follow (quotes are not honoured: an operator inside quotes cuts too), and
//! at a quote that opens code, such as the argument of `bash -c` or `eval`
//! (see [`opens_code`]). The same is done for the text with line
//! continuations and simple substitutions removed. Each fragment is matched
//! against the `Deny` rules and the hard blacklist. A hit only ever raises
//! the decision.

use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::OnceLock;

use regex::Regex;

use super::blacklist;
use super::engine::{
    bucket_order, combine, push_check, FILTER_COMMAND_TOO_LONG, FILTER_HARD_BLACKLIST,
    FILTER_RULE_DENY, FILTER_SUBSTITUTION_TOO_DEEP,
};
use super::parser::{self, normalize_whitespace};
use super::pattern::CompiledEscalatingPattern;
use super::types::{Decision, EvaluationTrace, Rule, RuleAction, TraceKind};

/// How much of a fragment wrapper resolution reads: at least this many
/// bytes, and at least [`RESOLVE_HEAD_MIN_WORDS`] words after the leading
/// variable assignments. Resolution peels one wrapper at a time and costs
/// the product of wrappers and length, so it only reads the head of a long
/// fragment; the command a wrapper chain longer than that runs stays
/// unknown.
const RESOLVE_HEAD_BYTES: usize = 256;
const RESOLVE_HEAD_MIN_WORDS: usize = 16;

/// Characters a command can follow: operators, newlines, the closing
/// brackets of subshells, groups and substitutions, `{`, and backticks. A
/// `(` cuts only where it opens a substitution or a subshell (see
/// [`cut`]), so `see (docker docs)` in a here-doc stays one fragment.
const SEPARATORS: [char; 10] = [';', '&', '|', '\n', '\r', ')', '{', '}', '`', '\0'];

/// Characters after which a `(` opens a substitution (`$(`, `<(`, `>(`) or
/// a subshell (at the start of a command).
const OPENS_PAREN: [char; 11] = ['$', '<', '>', '(', ';', '&', '|', '\n', '\r', '{', '`'];

/// Shells and programs whose `-c` (also combined, `-lc`) runs its argument
/// as shell code: `bash -c '…'`, `su root -c '…'`, `flock f -c '…'`.
const SHELL_LIKE: [&str; 15] = [
    "sh", "bash", "zsh", "dash", "ksh", "mksh", "yash", "fish", "ash", "busybox", "su", "runuser",
    "script", "flock", "python",
];

/// Interpreters with the flags that take code: `perl -e '…'`, `php -r '…'`.
const CODE_FLAGS: [(&str, &[&str]); 4] = [
    ("perl", &["-e", "-E"]),
    ("ruby", &["-e"]),
    ("node", &["-e", "-p", "--eval", "--print"]),
    ("php", &["-r"]),
];

/// Programs that run every later argument as a command line on their own
/// (`watch '…'`, `ssh host '…'`).
const RUNS_ARGUMENTS: [&str; 2] = ["watch", "ssh"];

/// Words after which a command follows (`then rm -rf /`, `eval rm -rf /`).
const COMMAND_PREFIX_WORDS: [&str; 9] = [
    "if", "then", "else", "elif", "do", "while", "until", "!", "eval",
];

/// The trace of a command over the length limit `limit` (Spec 0002, 4.7):
/// it is not parsed, so `Confirm`, raised by what its fragments hit.
pub(super) fn over_long_trace(command: &str, limit: usize, rules: &[Rule]) -> EvaluationTrace {
    let mut trace = EvaluationTrace {
        decision: Decision::Confirm {
            reason: format!("Kommando überschreitet Längenlimit von {limit} Bytes"),
            code: FILTER_COMMAND_TOO_LONG.to_string(),
        },
        matched_rule: None,
        matched_rule_origin: None,
        matched_hard_blacklist_entry: None,
        sub_command_traces: Vec::new(),
        kind: TraceKind::Segment,
        segment_index: None,
        checks: Vec::new(),
    };
    raise_by_hits(&mut trace, command, rules);
    trace
}

/// Raises `trace` by what the naive fragments of `text` hit (Spec 0002, 4.4
/// and 4.7, see the module doc): a matching `Deny` rule gives `Deny`, a hard
/// blacklist entry at least `Confirm`. A fragment whose command is hidden
/// behind a wrapper chain too long to resolve gives `Deny` while any `Deny`
/// rule exists, since it could be the denied command. Never lowers.
pub(super) fn raise_by_hits(trace: &mut EvaluationTrace, text: &str, rules: &[Rule]) {
    let mut deny_rules: Vec<&Rule> = rules
        .iter()
        .filter(|rule| rule.action == RuleAction::Deny)
        .collect();
    deny_rules.sort_by(|a, b| bucket_order(a, b));
    let hits = hits(text, &deny_rules);
    if let Some(entry) = hits.blacklist_entry {
        trace.decision = combine(
            trace.decision.clone(),
            Decision::Confirm {
                reason: "Hard-Blacklist: potenziell gefährliches Kommando".to_string(),
                code: FILTER_HARD_BLACKLIST.to_string(),
            },
        );
        trace.matched_hard_blacklist_entry.get_or_insert(entry);
        push_check(&mut trace.checks, FILTER_HARD_BLACKLIST);
    }
    let deny = if let Some(rule) = hits.deny_rule {
        if !matches!(trace.decision, Decision::Deny { .. }) {
            trace.matched_rule = Some(rule.id.clone());
            trace.matched_rule_origin = Some(rule.origin);
        }
        Decision::Deny {
            reason: format!("Regel '{}' (Deny)", rule.id),
            code: FILTER_RULE_DENY.to_string(),
        }
    } else if hits.unresolved && !deny_rules.is_empty() {
        Decision::Deny {
            reason: "Kommando hinter einer zu langen Wrapper-Kette, konnte nicht gegen \
                     die Deny-Regeln geprüft werden"
                .to_string(),
            code: FILTER_SUBSTITUTION_TOO_DEEP.to_string(),
        }
    } else {
        return;
    };
    trace.decision = combine(trace.decision.clone(), deny);
}

/// What the naive fragments of a text hit.
pub(super) struct FragmentHits<'r> {
    /// The first rule of the given order that matches a fragment.
    pub(super) deny_rule: Option<&'r Rule>,
    /// The display text of the hard blacklist entry a fragment matches.
    pub(super) blacklist_entry: Option<String>,
    /// A fragment starts with a wrapper chain longer than resolution reads:
    /// the command behind it is unknown.
    pub(super) unresolved: bool,
}

/// Matches each naive fragment of `text` (see the module doc) against
/// `deny_rules` (in the order given: the first matching rule is reported)
/// and the hard blacklist, in the three views the regular evaluation uses
/// (original, without `sudo`/`doas`, wrappers resolved).
pub(super) fn hits<'r>(text: &str, deny_rules: &[&'r Rule]) -> FragmentHits<'r> {
    let compiled: Vec<CompiledEscalatingPattern> = deny_rules
        .iter()
        .map(|rule| CompiledEscalatingPattern::new(&rule.pattern))
        .collect();
    let mut result = FragmentHits {
        deny_rule: None,
        blacklist_entry: None,
        unresolved: false,
    };
    let mut first_rule = compiled.len();
    let mut seen = HashSet::new();
    let joined = without_line_continuations(text);
    let plain = without_substitutions(&joined);
    let mut sources: Vec<&str> = vec![text];
    for source in [&*joined, &*plain] {
        if !sources.contains(&source) {
            sources.push(source);
        }
    }
    for source in sources {
        for fragment in std::iter::once(Cow::Borrowed(source)).chain(cut(source)) {
            let fragment = strip_command_prefix_words(&normalize_whitespace(&fragment));
            if fragment.is_empty() || !seen.insert(fragment.clone()) {
                continue;
            }
            let (_, stripped) = parser::detect_elevation(&fragment);
            let resolved = resolve_with_prefix_words(&fragment);
            result.unresolved |= resolved.is_none();
            let mut views: Vec<&str> = vec![&fragment];
            for view in [Some(stripped.as_str()), resolved.as_deref()]
                .into_iter()
                .flatten()
            {
                if !views.contains(&view) {
                    views.push(view);
                }
            }
            if result.blacklist_entry.is_none() {
                result.blacklist_entry = views
                    .iter()
                    .find_map(|view| blacklist::matching_entry(view));
            }
            if let Some(index) = compiled[..first_rule]
                .iter()
                .position(|pattern| views.iter().any(|view| pattern.matches(view)))
            {
                first_rule = index;
            }
        }
    }
    result.deny_rule = deny_rules.get(first_rule).copied();
    result
}

/// `source` cut at [`SEPARATORS`] and at a `(` after one of [`OPENS_PAREN`]
/// (or at the start); and each of those pieces once more after every quote
/// that [`opens_code`].
fn cut(source: &str) -> Vec<Cow<'_, str>> {
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut previous = None;
    for (index, c) in source.char_indices() {
        let opens_paren = c == '(' && previous.is_none_or(|p: char| OPENS_PAREN.contains(&p));
        if SEPARATORS.contains(&c) || opens_paren {
            pieces.push(&source[start..index]);
            start = index + c.len_utf8();
        }
        if !c.is_whitespace() {
            previous = Some(c);
        }
    }
    pieces.push(&source[start..]);
    let code: Vec<Cow<'_, str>> = pieces
        .iter()
        .flat_map(|piece| {
            code_starts(piece)
                .into_iter()
                .map(|start| quoted(piece, start))
        })
        .collect();
    pieces.into_iter().map(Cow::Borrowed).chain(code).collect()
}

/// The text from `start` (right after a quote) up to the quote that closes
/// it, or to the end of `piece`, as the shell reads it: in double quotes
/// `\"` does not close and stands for `"` (also `\\`, `\$`, `` \` ``).
/// Each quote reads only up to the next one, so all of them together read
/// `piece` about twice.
fn quoted(piece: &str, start: usize) -> Cow<'_, str> {
    let rest = &piece[start..];
    if !piece[..start].ends_with('"') {
        return Cow::Borrowed(rest.find('\'').map_or(rest, |end| &rest[..end]));
    }
    let mut text = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some(next @ ('"' | '\\' | '$' | '`')) => text.push(next),
                Some(next) => {
                    text.push('\\');
                    text.push(next);
                }
                None => text.push('\\'),
            },
            '"' => break,
            _ => text.push(c),
        }
    }
    Cow::Owned(text)
}

/// Where code starts in `piece`: right after each quote that
/// [`opens_code`]. One pass over the words, so linear in the length.
fn code_starts(piece: &str) -> Vec<usize> {
    let mut context = CodeContext::default();
    let mut starts = Vec::new();
    let mut word_start = None;
    for (index, c) in piece.char_indices() {
        if c.is_whitespace() {
            if let Some(start) = word_start.take() {
                context.push(&piece[start..index]);
            }
            continue;
        }
        if matches!(c, '\'' | '"') {
            let partial = word_start.map_or("", |start| &piece[start..index]);
            if context.opens_code(partial) {
                starts.push(index + 1);
            }
        }
        word_start.get_or_insert(index);
    }
    starts
}

/// Longest word [`CodeContext::opens_code`] reads in front of a quote.
const MAX_CONTEXT_WORD: usize = 64;

/// The words read so far in a piece, as far as [`opens_code`] needs them.
#[derive(Default)]
struct CodeContext {
    /// Program names of interest ([`SHELL_LIKE`], [`CODE_FLAGS`],
    /// [`RUNS_ARGUMENTS`], `alias`) among the words before the last one.
    earlier: HashSet<String>,
    /// The last complete word: its program name and its raw text.
    last: Option<(String, String)>,
}

impl CodeContext {
    fn push(&mut self, raw: &str) {
        if let Some((name, _)) = self.last.take() {
            if is_context_program(&name) {
                self.earlier.insert(name);
            }
        }
        self.last = Some((program_name(raw), raw.to_string()));
    }

    /// Whether a quote opens code; `partial` is the part of the current
    /// word in front of it (`alias x=` gives `x=`), maybe empty.
    fn opens_code(&self, partial: &str) -> bool {
        let follows_last = |names: &[&str]| {
            self.last
                .as_ref()
                .is_some_and(|(name, _)| names.contains(&name.as_str()))
        };
        let (last, before_is_earlier) = if partial.is_empty() {
            match &self.last {
                Some((name, raw)) => {
                    if raw.ends_with("<<<") {
                        return true;
                    }
                    (name.clone(), false)
                }
                None => return false,
            }
        } else {
            if partial.ends_with("<<<") {
                return true;
            }
            // A long word is no flag or keyword; only its `=` counts.
            let name = if partial.len() <= MAX_CONTEXT_WORD {
                program_name(partial)
            } else if partial.ends_with('=') {
                "=".to_string()
            } else {
                String::new()
            };
            (name, true)
        };
        let follows = |names: &[&str]| {
            names.iter().any(|name| self.earlier.contains(*name))
                || (before_is_earlier && follows_last(names))
        };
        opens_code(&last, follows)
    }
}

fn is_context_program(name: &str) -> bool {
    SHELL_LIKE.contains(&name)
        || RUNS_ARGUMENTS.contains(&name)
        || name == "alias"
        || CODE_FLAGS.iter().any(|(program, _)| *program == name)
}

/// Whether a quote right after the word `last` (a [`program_name`]) starts
/// code the shell runs, where `follows` tells whether one of the given
/// programs comes earlier in the piece: after `eval`, `trap`, `alias NAME=`,
/// a code flag of a shell or interpreter ([`SHELL_LIKE`], [`CODE_FLAGS`]),
/// or anywhere behind [`RUNS_ARGUMENTS`] (a quote right after `<<<` is
/// checked by the caller). Quoted data elsewhere (`git log
/// --grep='docker build'`) is not cut.
fn opens_code(last: &str, follows: impl Fn(&[&str]) -> bool) -> bool {
    if matches!(last, "eval" | "trap") || follows(&RUNS_ARGUMENTS) {
        return true;
    }
    if last.ends_with('=') && follows(&["alias"]) {
        return true;
    }
    let is_short_c = last.starts_with('-') && !last.starts_with("--") && last.contains('c');
    ((is_short_c || last == "--command") && follows(&SHELL_LIKE))
        || CODE_FLAGS
            .iter()
            .any(|(program, flags)| flags.contains(&last) && follows(&[program]))
}

/// A word as a program name: quotes and backslashes removed, the path cut
/// off, lower case, a version suffix dropped (`/usr/bin/Python3.12` is
/// `python`). Options and other words pass through lower-cased.
fn program_name(word: &str) -> String {
    let word: String = word
        .chars()
        .filter(|c| !matches!(c, '\'' | '"' | '\\'))
        .collect::<String>()
        .to_ascii_lowercase();
    if word.starts_with('-') || word.contains('=') {
        return word;
    }
    let base = word.rsplit('/').next().unwrap_or(&word);
    base.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.')
        .to_string()
}

/// `text` without backslash-newline line continuations, which the shell
/// removes before it reads words (`r\<LF>m` is `rm`).
fn without_line_continuations(text: &str) -> Cow<'_, str> {
    if text.contains("\\\n") {
        Cow::Owned(text.replace("\\\n", ""))
    } else {
        Cow::Borrowed(text)
    }
}

/// `text` with every substitution that holds no bracket or backtick
/// (`$(…)`, `<(…)`, `>(…)`, `` `…` ``) replaced by a space, as the regular
/// evaluation does, so `docker$(true) rm` reads `docker rm`. Nested ones are
/// removed from the inside out, up to [`parser::MAX_SUBSTITUTION_DEPTH`]
/// levels.
fn without_substitutions(text: &str) -> Cow<'_, str> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"[$<>]\([^()`]*\)|`[^`()]*`").expect("substitution regex is valid")
    });
    let mut current = Cow::Borrowed(text);
    for _ in 0..=parser::MAX_SUBSTITUTION_DEPTH {
        match re.replace_all(&current, " ") {
            Cow::Borrowed(_) => break,
            Cow::Owned(next) => current = Cow::Owned(next),
        }
    }
    current
}

/// How often [`resolve_with_prefix_words`] strips prefix words behind
/// wrappers; more rounds count as a wrapper chain too long to resolve.
const PREFIX_ROUNDS: usize = 8;

/// [`resolve_head`], repeated while the result starts with a prefix word
/// (`sudo eval docker …`). `None` as for [`resolve_head`], or after
/// [`PREFIX_ROUNDS`] rounds, so the cost stays linear.
fn resolve_with_prefix_words(fragment: &str) -> Option<String> {
    let mut resolved = resolve_head(fragment)?;
    for _ in 0..PREFIX_ROUNDS {
        let stripped = strip_command_prefix_words(&resolved);
        if stripped == resolved {
            return Some(resolved);
        }
        resolved = resolve_head(&stripped)?;
    }
    None
}

fn strip_command_prefix_words(fragment: &str) -> String {
    let mut rest = fragment;
    while let Some((word, tail)) = rest.split_once(' ') {
        if !COMMAND_PREFIX_WORDS.contains(&word) {
            break;
        }
        rest = tail;
    }
    if COMMAND_PREFIX_WORDS.contains(&rest) {
        return String::new();
    }
    rest.to_string()
}

/// [`parser::resolve_effective_command`] on the head of `fragment`, with
/// the rest appended unchanged. The head is the leading variable
/// assignments plus at least [`RESOLVE_HEAD_MIN_WORDS`] words and
/// [`RESOLVE_HEAD_BYTES`] bytes, cut between words as the resolution reads
/// them (a quoted value with spaces stays one word). `None` if the head is
/// wrappers only. Equal to resolving the whole fragment whenever it gives a
/// result and the fragment's quotes are closed.
fn resolve_head(fragment: &str) -> Option<String> {
    if fragment.len() <= RESOLVE_HEAD_BYTES {
        return Some(parser::resolve_effective_command(fragment));
    }
    let words = parser::command_words(fragment);
    // Resolution drops leading assignments one by one; skipping them here
    // gives the same result in linear time.
    let rest = &words[words
        .iter()
        .take_while(|word| parser::is_var_assignment(word))
        .count()..];
    let Some(first) = rest.first() else {
        return Some(String::new());
    };
    let start = offset(fragment, first);
    let last = rest
        .iter()
        .enumerate()
        .take_while(|&(index, word)| {
            index < RESOLVE_HEAD_MIN_WORDS || offset(fragment, word) - start <= RESOLVE_HEAD_BYTES
        })
        .map(|(_, word)| word)
        .last()
        .unwrap_or(first);
    let cut = offset(fragment, last) + last.len();
    let resolved = parser::resolve_effective_command(&fragment[start..cut]);
    if cut == fragment.len() {
        return Some(resolved);
    }
    (!resolved.is_empty()).then(|| format!("{resolved}{}", &fragment[cut..]))
}

/// Byte offset of `word`, a slice of `text`, in `text`.
fn offset(text: &str, word: &str) -> usize {
    word.as_ptr() as usize - text.as_ptr() as usize
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    /// Words that wrapper resolution treats specially, plus plain ones and a
    /// long word, so heads and cuts land in every position.
    fn word() -> impl Strategy<Value = String> {
        prop_oneof![
            proptest::sample::select(vec![
                "sudo",
                "doas",
                "env",
                "timeout",
                "nice",
                "nohup",
                "xargs",
                "chroot",
                "-u",
                "-n",
                "-i",
                "--",
                "root",
                "5",
                "X=1",
                "/usr/bin/env",
                "\"sudo\"",
                "-D",
                "/tmp",
                "a=1,",
                "A='x y'",
                "\"a b\"",
                "'q",
                "docker",
                "rm",
                "-rf",
                "/",
            ])
            .prop_map(String::from),
            "[a-z]{100,400}",
            "'[a-z ]{50,200}'",
            "B=\"[a-z ]{50,200}\"",
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        /// Resolving only the head gives the same text as resolving it all,
        /// whenever it gives a result.
        #[test]
        fn resolve_head_matches_full_resolution(
            words in proptest::collection::vec(word(), 1..300),
        ) {
            let fragment = normalize_whitespace(&words.join(" "));
            // An open quote makes resolution split at whitespace, and the
            // head may close it: no equivalence there (the shell rejects
            // such text; the cut at quotes yields fragments without them).
            prop_assume!(fragment.matches(['\'', '"']).count().is_multiple_of(2));
            if let Some(resolved) = resolve_head(&fragment) {
                prop_assert_eq!(resolved, parser::resolve_effective_command(&fragment));
            }
        }
    }

    #[test]
    fn resolve_head_gives_up_only_on_a_long_wrapper_chain() {
        let chain = "sudo env ".repeat(1000);
        let fragment = format!("{chain}docker rm");
        assert_eq!(resolve_head(&fragment), None);
        assert_eq!(
            resolve_head(&fragment[chain.len() - 9..]),
            Some("docker rm".to_string())
        );
        let long_value = format!("A={} B=1 docker rm", "x".repeat(10_000));
        assert_eq!(resolve_head(&long_value), Some("docker rm".to_string()));
    }

    #[test]
    fn quotes_open_code_only_after_a_code_context() {
        for before in [
            "bash -c ",
            "sudo sh -xc ",
            "/usr/bin/Python3.12 -c ",
            "su root -c ",
            "perl -w -e ",
            "php -r ",
            "eval ",
            "trap ",
            "alias x=",
            "cat <<< ",
            "bash<<<",
            "watch -n 5 ",
            "ssh -p 22 host ",
        ] {
            let starts = code_starts(&format!("{before}'x'"));
            assert!(starts.contains(&(before.len() + 1)), "{before:?}");
        }
        for before in [
            "",
            "echo ",
            "git log --grep=",
            "grep -e ",
            "curl -c ",
            "docker run -e ",
            "node --check ",
        ] {
            assert!(
                code_starts(&format!("{before}'x'")).is_empty(),
                "{before:?}"
            );
        }
    }

    #[test]
    fn a_paren_cuts_only_where_it_opens_a_substitution_or_subshell() {
        assert_eq!(cut("see (docker docs) now"), ["see (docker docs", " now"]);
        assert_eq!(cut("(a)"), ["", "a", ""]);
        assert_eq!(cut("x=$(a) <(b)"), ["x=$", "a", " <", "b", ""]);
        assert_eq!(cut("bash -c 'a b'"), ["bash -c 'a b'", "a b"]);
        // Only the quote after `-c` opens code, not the next argument.
        assert_eq!(code_starts("bash -c 'a' 'b'"), [9]);
    }

    #[test]
    fn command_prefix_words_are_stripped() {
        assert_eq!(strip_command_prefix_words("then ! rm -rf /"), "rm -rf /");
        assert_eq!(strip_command_prefix_words("do"), "");
        assert_eq!(strip_command_prefix_words("done"), "done");
    }
}
