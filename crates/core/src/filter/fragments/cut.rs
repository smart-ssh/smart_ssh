//! How the text of an ambiguous or over-long command is cut into fragments
//! (Spec 0002, 4.4).
//!
//! First at every operator, group and substitution a command can follow,
//! once without honouring quotes and once outside quotes only. Then each piece is read as shell words, and a
//! word the shell runs as code (the argument of `bash -c`, `eval`, `trap`,
//! `watch`, …, see [`code_words`]) becomes a fragment of its own and is cut
//! again. Other quoted text stays inside its piece: quoted data such as
//! `git log --grep='docker build'` is no command. Where the text feeds a
//! shell reader (`… | sh`, `source <(…)`), every quote cuts.

use std::borrow::Cow;

/// Characters a command can follow: operators, newlines, the closing
/// brackets of subshells, groups and substitutions, `{`, and backticks. A
/// `(` cuts only where it opens a substitution or a subshell (see
/// [`pieces`]), so `see (docker docs)` in a here-doc stays one piece.
const SEPARATORS: [char; 10] = [';', '&', '|', '\n', '\r', ')', '{', '}', '`', '\0'];

/// [`SEPARATORS`], `(` and quotes: the cut for text that feeds a shell
/// reader, where any quoted text can be code.
const ALL_SEPARATORS: [char; 13] = [
    ';', '&', '|', '\n', '\r', '(', ')', '{', '}', '`', '\0', '\'', '"',
];

/// Characters after which a `(` opens a substitution (`$(`, `<(`, `>(`) or
/// a subshell (after an operator, `)` as in `f()(…)`, or at the start).
const OPENS_PAREN: [char; 12] = ['$', '<', '>', '(', ')', ';', '&', '|', '\n', '\r', '{', '`'];

/// Words after which a `(` opens a subshell (`if (…)`, `!(…)`).
const PAREN_KEYWORDS: [&str; 10] = [
    "if", "then", "else", "elif", "do", "while", "until", "!", "time", "coproc",
];

/// Programs whose `-c` (also combined, `-lc`) or `--command` runs the next
/// word as shell code: shells, and `su`, `runuser`, `script`, `flock`.
const SHELL_LIKE: [&str; 14] = [
    "sh", "bash", "zsh", "dash", "ksh", "mksh", "yash", "fish", "ash", "busybox", "su", "runuser",
    "script", "flock",
];

/// Programs that read code from stdin or a file when run without `-c`
/// (`… | sh`, `source <(…)`, `eval "$(…)"`, `… | at now`).
const SHELL_READERS: [&str; 14] = [
    "sh", "bash", "zsh", "dash", "ksh", "mksh", "yash", "fish", "ash", "source", ".", "eval", "at",
    "batch",
];

/// Interpreters whose code flag takes the next word as a program
/// (`python -c`, `perl -e`, also combined like `perl -lne`; `node --eval`,
/// `php -r`). The program is no shell code, but its strings can hold shell
/// commands (`os.system("…")`), so every quote in it cuts.
const INTERPRETERS: [(&str, &[char], &[&str]); 5] = [
    ("python", &['c'], &[]),
    ("perl", &['e', 'E'], &[]),
    ("ruby", &['e'], &[]),
    ("node", &['e', 'p'], &["--eval", "--print"]),
    ("php", &['r'], &[]),
];

/// `awk` and its variants: the first word that is no option is the program.
const AWK: [&str; 4] = ["awk", "gawk", "mawk", "nawk"];

/// Programs that run each later argument as a command line of its own
/// (`watch '…'`, `ssh host '…'`, `tmux new-session '…'`,
/// `parallel ::: '…'`).
const RUNS_ARGUMENTS: [&str; 5] = ["watch", "ssh", "tmux", "screen", "parallel"];

/// How deep code inside code is cut again (`bash -c "bash -c '…'"`).
const MAX_CODE_DEPTH: usize = 8;

/// Longest word whose program name is looked at; longer words are no
/// program, flag or keyword.
const MAX_NAME_LEN: usize = 64;

/// The fragments of `source`; see the module doc.
pub(super) fn cut(source: &str) -> Vec<Cow<'_, str>> {
    let mut fragments = Vec::new();
    let mut feeds_reader = false;
    cut_at_depth(source, 0, &mut fragments, &mut feeds_reader);
    if feeds_reader {
        fragments.extend(source.split(ALL_SEPARATORS).map(Cow::Borrowed));
    }
    fragments
}

fn cut_at_depth<'a>(
    source: &'a str,
    depth: usize,
    fragments: &mut Vec<Cow<'a, str>>,
    feeds_reader: &mut bool,
) {
    fragments.extend(pieces(source).into_iter().map(Cow::Borrowed));
    for command in commands(source) {
        fragments.push(Cow::Borrowed(command));
        let words = shell_words(command);
        *feeds_reader |= runs_shell_reader(&words);
        if depth >= MAX_CODE_DEPTH {
            continue;
        }
        for code in code_words(&words) {
            if code.all_quotes {
                fragments.extend(
                    code.text
                        .split(ALL_SEPARATORS)
                        .map(|part| Cow::Owned(part.to_string())),
                );
            }
            let mut inner = Vec::new();
            cut_at_depth(&code.text, depth + 1, &mut inner, feeds_reader);
            fragments.extend(inner.into_iter().map(|f| Cow::Owned(f.into_owned())));
            fragments.push(Cow::Owned(code.text));
        }
    }
}

/// `source` cut where the shell starts a new command: at [`SEPARATORS`]
/// and `(` outside quotes. These are fragments too (`sudo -u "a;b" rm`),
/// and their words are read for code ([`code_words`]), so code in a quoted
/// word is found whole even if it holds an operator
/// (`python3 -c 'import os; os.system("…")'`).
fn commands(source: &str) -> Vec<&str> {
    split(source, true)
}

/// `source` cut at [`SEPARATORS`] and at a `(` after one of
/// [`OPENS_PAREN`], after one of [`PAREN_KEYWORDS`] or at the start.
pub(super) fn pieces(source: &str) -> Vec<&str> {
    split(source, false)
}

/// [`pieces`], or with `honour_quotes` [`commands`]: inside quotes nothing
/// cuts, and a backslash outside single quotes escapes the next character.
fn split(source: &str, honour_quotes: bool) -> Vec<&str> {
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut previous = None;
    let mut quote = None;
    // Start of the word in front of the current position, and the word
    // before it (for `if (`).
    let mut word_start = None;
    let mut last_word = "";
    let mut chars = source.char_indices();
    while let Some((index, c)) = chars.next() {
        if honour_quotes {
            match (quote, c) {
                (Some(q), _) if c == q => quote = None,
                (Some('"') | None, '\\') => {
                    chars.next();
                }
                (None, '\'' | '"') => quote = Some(c),
                _ => {}
            }
            if quote.is_some() || c == '\'' || c == '"' {
                word_start.get_or_insert(index);
                previous = Some(c);
                continue;
            }
        }
        if c == '(' {
            let partial = word_start.map_or("", |s| &source[s..index]);
            let keyword = if partial.is_empty() {
                last_word
            } else {
                partial
            };
            let opens = previous.is_none_or(|p: char| OPENS_PAREN.contains(&p))
                || PAREN_KEYWORDS.contains(&keyword);
            if opens {
                pieces.push(&source[start..index]);
                start = index + 1;
                word_start = None;
                last_word = "";
                previous = Some(c);
                continue;
            }
        }
        if SEPARATORS.contains(&c) {
            pieces.push(&source[start..index]);
            start = index + c.len_utf8();
            word_start = None;
            last_word = "";
        } else if c.is_whitespace() {
            if let Some(s) = word_start.take() {
                last_word = &source[s..index];
            }
        } else if word_start.is_none() {
            word_start = Some(index);
        }
        if !c.is_whitespace() {
            previous = Some(c);
        }
    }
    pieces.push(&source[start..]);
    pieces
}

/// A shell word: its raw text and its value as the shell reads it.
pub(super) struct Word<'a> {
    raw: &'a str,
    text: String,
}

/// The words of `piece` as the shell reads them: quotes (`'…'`, `"…"`,
/// `$'…'`, `$"…"`) and backslash escapes are resolved, quoted parts of one
/// word are joined. An open quote runs to the end. Linear in the length.
pub(super) fn shell_words(piece: &str) -> Vec<Word<'_>> {
    let mut words = Vec::new();
    let mut chars = piece.char_indices().peekable();
    let mut start = None;
    let mut text = String::new();
    while let Some((index, c)) = chars.next() {
        if c.is_whitespace() {
            if let Some(s) = start.take() {
                words.push(Word {
                    raw: &piece[s..index],
                    text: std::mem::take(&mut text),
                });
            }
            continue;
        }
        start.get_or_insert(index);
        match c {
            '\\' => {
                if let Some((_, next)) = chars.next() {
                    text.push(next);
                }
            }
            '\'' => read_until(&mut chars, &mut text, '\'', false),
            '"' => read_until(&mut chars, &mut text, '"', true),
            '$' if chars.peek().is_some_and(|&(_, n)| n == '\'' || n == '"') => {
                let (_, quote) = chars.next().unwrap_or((index, '"'));
                read_until(&mut chars, &mut text, quote, true);
            }
            _ => text.push(c),
        }
    }
    if let Some(s) = start {
        words.push(Word {
            raw: &piece[s..],
            text,
        });
    }
    words
}

/// Reads a quoted part up to `quote`; with `escapes`, a backslash takes the
/// next character as it is (`\"` is `"`). `$'…'` sequences like `\n` are
/// kept as the letter; that only adds fragments.
fn read_until(
    chars: &mut std::iter::Peekable<std::str::CharIndices<'_>>,
    text: &mut String,
    quote: char,
    escapes: bool,
) {
    while let Some((_, c)) = chars.next() {
        if c == quote {
            return;
        }
        if c == '\\' && escapes {
            match chars.next() {
                Some((_, next)) if matches!(next, '"' | '\\' | '$' | '`' | '\'') => {
                    text.push(next);
                }
                Some((_, next)) => {
                    text.push('\\');
                    text.push(next);
                }
                None => text.push('\\'),
            }
            continue;
        }
        text.push(c);
    }
}

/// A word the shell runs as code, and whether every quote in it cuts.
pub(super) struct Code {
    pub(super) text: String,
    all_quotes: bool,
}

/// The words of a piece that the shell runs as code: after `<<<`; after
/// `eval` (all its words); the handler of `trap`; the value of `alias
/// NAME=…`; the word after the `-c`/`--command` of a [`SHELL_LIKE`]
/// program (or of a program the shell finds through `$`, `$SHELL -c`),
/// skipping shell options like `--`, `-e`, `+x`, `-o name`; the program of
/// an [`INTERPRETERS`] code flag or of `awk`; the split string of `env -S`;
/// and every word after one of [`RUNS_ARGUMENTS`].
pub(super) fn code_words(words: &[Word<'_>]) -> Vec<Code> {
    let mut scan = CodeScan {
        code: Vec::new(),
        expect: Expect::Nothing,
        command_position: true,
        shell_seen: words.first().is_some_and(|w| w.raw.starts_with('-')),
        interpreter: None,
        alias_seen: false,
        env_seen: false,
        runs_arguments: false,
        eval_from: None,
    };
    for (index, word) in words.iter().enumerate() {
        let name = program_name(word.raw);
        if let Some((_, after)) = word.raw.split_once("<<<") {
            match shell_words(after).first() {
                Some(here) => scan.push(&here.text, false),
                None => {
                    if let Some(next) = words.get(index + 1) {
                        scan.push(&next.text, false);
                    }
                }
            }
        }
        if scan.runs_arguments && !word.raw.starts_with('-') {
            scan.push(&word.text, false);
        }
        if !scan.expected(word, &name) {
            scan.context(index, word, &name);
        }
    }
    if let Some(from) = scan.eval_from {
        let rest: Vec<&str> = words[from.min(words.len())..]
            .iter()
            .map(|w| w.text.as_str())
            .filter(|t| *t != "--")
            .collect();
        scan.push(&rest.join(" "), false);
    }
    scan.code
}

/// What the next word is, once a code-taking word has been read.
#[derive(Clone, Copy, PartialEq)]
enum Expect {
    Nothing,
    /// A shell's code, after options; `true` while an option value
    /// (`-o name`) follows.
    ShellCode(bool),
    /// The code of `trap`, `env -S` or an interpreter flag, after `--`.
    Next {
        all_quotes: bool,
    },
    /// The program of `awk`, after its options; `true` while an option
    /// value (`-F :`) follows.
    AwkProgram(bool),
}

/// State of [`code_words`] while it reads the words of one command.
struct CodeScan {
    code: Vec<Code>,
    expect: Expect,
    /// No word yet except wrappers, options and assignments.
    command_position: bool,
    shell_seen: bool,
    /// Index into [`INTERPRETERS`].
    interpreter: Option<usize>,
    alias_seen: bool,
    env_seen: bool,
    runs_arguments: bool,
    /// The words after `eval`, from this index.
    eval_from: Option<usize>,
}

impl CodeScan {
    fn push(&mut self, text: &str, all_quotes: bool) {
        if !text.trim().is_empty() {
            self.code.push(Code {
                text: text.to_string(),
                all_quotes,
            });
        }
    }

    /// Reads `word` as the word an earlier one announced; `false` if none
    /// was announced.
    fn expected(&mut self, word: &Word<'_>, name: &str) -> bool {
        match self.expect {
            Expect::Nothing => return false,
            Expect::ShellCode(true) => self.expect = Expect::ShellCode(false),
            Expect::ShellCode(false) => {
                if matches!(name, "-o" | "-O" | "+o" | "+O") {
                    self.expect = Expect::ShellCode(true);
                } else if !word.raw.starts_with(['-', '+']) {
                    self.push(&word.text, false);
                    self.expect = Expect::Nothing;
                }
            }
            Expect::Next { all_quotes } => {
                if word.raw != "--" {
                    self.push(&word.text, all_quotes);
                    self.expect = Expect::Nothing;
                }
            }
            Expect::AwkProgram(true) => self.expect = Expect::AwkProgram(false),
            Expect::AwkProgram(false) => {
                if matches!(name, "-f" | "-v" | "-F") {
                    self.expect = Expect::AwkProgram(true);
                } else if !word.raw.starts_with('-') {
                    self.push(&word.text, true);
                    self.expect = Expect::Nothing;
                }
            }
        }
        true
    }

    /// Reads `word` for what it announces or holds itself.
    fn context(&mut self, index: usize, word: &Word<'_>, name: &str) {
        let command_position = self.command_position;
        self.command_position &= name.starts_with('-')
            || name.contains('=')
            || super::parser::is_elevation_or_passthrough_wrapper(name);
        match name {
            "eval" => {
                self.eval_from.get_or_insert(index + 1);
                return;
            }
            "trap" => {
                self.expect = Expect::Next { all_quotes: false };
                return;
            }
            "alias" => {
                self.alias_seen = true;
                return;
            }
            "env" => self.env_seen = true,
            _ => {}
        }
        if self.alias_seen {
            if let Some((_, value)) = word.text.split_once('=') {
                self.push(value, false);
            }
        }
        if RUNS_ARGUMENTS.contains(&name) {
            self.runs_arguments = true;
        } else if SHELL_LIKE.contains(&name) || (command_position && word.raw.contains('$')) {
            self.shell_seen = true;
        } else if AWK.contains(&name) {
            self.expect = Expect::AwkProgram(false);
        } else if let Some(found) = INTERPRETERS.iter().position(|(n, _, _)| *n == name) {
            self.interpreter = Some(found);
        } else if let Some(code) = word.text.strip_prefix("--command=") {
            self.push(code, false);
        } else if self.env_seen && is_env_split(word, name) {
            let value = word
                .text
                .split_once('=')
                .map(|(_, v)| v)
                .or_else(|| word.text.strip_prefix("-S").filter(|rest| !rest.is_empty()));
            match value {
                Some(value) => self.push(value, false),
                None => self.expect = Expect::Next { all_quotes: false },
            }
        } else {
            self.code_flag(word, name);
        }
    }

    /// A `-c` after a shell, or the code flag of an interpreter.
    fn code_flag(&mut self, word: &Word<'_>, name: &str) {
        let short = name.starts_with('-') && !name.starts_with("--");
        if self.shell_seen && ((short && name.contains('c')) || name == "--command") {
            self.expect = Expect::ShellCode(false);
            return;
        }
        let Some((_, letters, long)) = self.interpreter.map(|i| INTERPRETERS[i]) else {
            return;
        };
        if (short && name.ends_with(letters)) || long.contains(&name) {
            self.expect = Expect::Next { all_quotes: true };
        } else if let Some((flag, value)) = word.text.split_once('=') {
            if long.contains(&flag) {
                self.push(value, true);
            }
        }
    }
}

/// `env -S`, `-S'…'` glued, or `--split-string[=…]`.
fn is_env_split(word: &Word<'_>, name: &str) -> bool {
    word.raw.starts_with("-S") || name.starts_with("--split-string")
}

/// Whether the piece runs a shell reader in command position: a
/// [`SHELL_READERS`] word first, or behind wrappers, options and
/// assignments; for a shell, only without code (`-c`) and without a script
/// file, that is with options and `<` redirections only (`… | sudo bash`,
/// `bash <(…)`, `source <(…)`, `eval "$(…)"`).
fn runs_shell_reader(words: &[Word<'_>]) -> bool {
    let mut names = words.iter().map(|w| program_name(w.raw));
    for name in names.by_ref() {
        if SHELL_READERS.contains(&name.as_str()) {
            if matches!(name.as_str(), "source" | "." | "eval" | "at" | "batch") {
                return true;
            }
            return names.all(|n| {
                let code_flag = n == "--command"
                    || (n.starts_with('-') && !n.starts_with("--") && n.contains('c'));
                !code_flag && (n.starts_with(['-', '+', '<']) || n.is_empty())
            });
        }
        let skippable = name.starts_with('-')
            || name.contains('=')
            || super::parser::is_elevation_or_passthrough_wrapper(&name);
        if !skippable {
            return false;
        }
    }
    false
}

/// A word as a program name: quotes and backslashes removed, the path cut
/// off, lower case, a version suffix dropped (`/usr/bin/Python3.12` is
/// `python`). Options and other words pass through lower-cased; words
/// longer than [`MAX_NAME_LEN`] give an empty name.
fn program_name(raw: &str) -> String {
    if raw.len() > MAX_NAME_LEN {
        return String::new();
    }
    let word: String = raw
        .chars()
        .filter(|c| !matches!(c, '\'' | '"' | '\\'))
        .collect::<String>()
        .to_ascii_lowercase();
    if word.starts_with(['-', '+']) || word.contains('=') || word == "." {
        return word;
    }
    let base = word.rsplit('/').next().unwrap_or(&word);
    base.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.')
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code_of(piece: &str) -> Vec<String> {
        code_words(&shell_words(piece))
            .into_iter()
            .map(|code| code.text)
            .collect()
    }

    #[test]
    fn code_words_follow_code_contexts() {
        for (piece, code) in [
            ("bash -c 'docker rm'", "docker rm"),
            ("sudo sh -xc \"docker rm\"", "docker rm"),
            ("bash -c -- 'docker rm'", "docker rm"),
            ("sh -c -o pipefail +x 'docker rm'", "docker rm"),
            ("bash -c ''\"docker rm\"", "docker rm"),
            ("bash -c $'docker rm'", "docker rm"),
            ("$SHELL -c 'docker rm'", "docker rm"),
            ("sudo -- \"$SHELL\" -c 'docker rm'", "docker rm"),
            (" -c 'docker rm'", "docker rm"),
            ("su root -c 'docker rm'", "docker rm"),
            ("bash --command='docker rm'", "docker rm"),
            ("python3 -c 'docker rm'", "docker rm"),
            ("perl -lne 'docker rm'", "docker rm"),
            ("node --eval='docker rm'", "docker rm"),
            ("php -r 'docker rm'", "docker rm"),
            ("awk -F: 'docker rm'", "docker rm"),
            ("eval -- ' '\"docker rm\"", "docker rm"),
            ("trap -- 'docker rm' EXIT", "docker rm"),
            ("alias x='docker rm'", "docker rm"),
            ("cat <<< 'docker rm'", "docker rm"),
            ("bash<<<'docker rm'", "docker rm"),
            ("watch 'docker rm'", "docker rm"),
            ("ssh -p 22 host 'docker rm'", "docker rm"),
            ("tmux new-session -d 'docker rm'", "docker rm"),
            ("parallel ::: 'docker rm'", "docker rm"),
            ("env -S'docker rm'", "docker rm"),
            ("env --split-string='docker rm'", "docker rm"),
            ("env -S 'docker rm'", "docker rm"),
        ] {
            let found = code_of(piece);
            assert!(
                found.iter().any(|c| c.trim() == code),
                "{piece:?}: {found:?}"
            );
        }
    }

    #[test]
    fn quoted_data_is_no_code() {
        for piece in [
            "git log --grep='docker build'",
            "grep -e 'docker ps' log.txt",
            "curl -c 'docker rm' -d '{\"a\": \"docker rm\"}' http://x",
            "docker run -e 'X=docker rm' img",
            "echo 'docker rm'",
            "node --check 'docker rm'",
            "grep $PATTERN -c 'docker rm' log.txt",
        ] {
            assert!(code_of(piece).is_empty(), "{piece:?}: {:?}", code_of(piece));
        }
    }

    #[test]
    fn a_paren_cuts_only_where_it_opens_a_substitution_or_subshell() {
        assert_eq!(
            pieces("see (docker docs) now"),
            ["see (docker docs", " now"]
        );
        assert_eq!(pieces("(a)"), ["", "a", ""]);
        assert_eq!(pieces("x=$(a) <(b)"), ["x=$", "a", " <", "b", ""]);
        assert_eq!(pieces("if (a)"), ["if ", "a", ""]);
        assert_eq!(pieces("!(a)"), ["!", "a", ""]);
        assert_eq!(pieces("f()(a)"), ["f(", "", "a", ""]);
    }

    #[test]
    fn shell_readers_are_found_in_command_position() {
        for piece in [" sh", " sudo -E bash", "source <", ". ./x", "eval \"$"] {
            assert!(runs_shell_reader(&shell_words(piece)), "{piece:?}");
        }
        for piece in [
            "bash -c 'x'",
            "bash -lc 'x'",
            "echo bash",
            "ls",
            "bash deploy.sh",
        ] {
            assert!(!runs_shell_reader(&shell_words(piece)), "{piece:?}");
        }
    }
}
