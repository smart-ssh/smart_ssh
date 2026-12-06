//! `tmux` and `screen`: the command a new session, window or pane runs, the
//! shell commands of `run-shell`/`if-shell`, and keys sent to a session.

use super::{walk, Found, Words, SENDS_KEYS, UNSURE_OPTIONS};
use crate::filter::wrapper_options::OptionTable;

const TMUX_OPTIONS: OptionTable = OptionTable {
    short_value: "cfLST",
    short_optional: "",
    short_flags: "2CDdhlNquUvV",
    long: &[],
};

/// What a tmux command does with its operands.
#[derive(Clone, Copy)]
enum TmuxKind {
    /// Runs them as a shell command.
    Run,
    /// Types them into a pane.
    Keys,
    /// `if-shell`: a shell command, then tmux commands.
    If,
    /// Binds or hooks the tmux command after the first operand.
    Later,
    /// Runs the tmux command in its first operand.
    Then,
    /// Sets an option; `default-command` is a shell command.
    Set,
    /// Reads tmux commands from a file.
    Unreadable,
}

/// The tmux commands that run something: name, alias, kind and the options
/// that take a value and those that do not.
type TmuxCommand = (
    &'static str,
    &'static str,
    TmuxKind,
    &'static str,
    &'static str,
);

const TMUX_COMMANDS: &[TmuxCommand] = &[
    ("new-session", "new", TmuxKind::Run, "cefFnstxy", "AdDEPX"),
    ("new-window", "neww", TmuxKind::Run, "ceFnt", "abdkPS"),
    (
        "split-window",
        "splitw",
        TmuxKind::Run,
        "ceFlpt",
        "bdfhIPvZ",
    ),
    ("respawn-pane", "respawnp", TmuxKind::Run, "cet", "k"),
    ("respawn-window", "respawnw", TmuxKind::Run, "cet", "k"),
    ("run-shell", "run", TmuxKind::Run, "cdt", "bCE"),
    (
        "display-popup",
        "popup",
        TmuxKind::Run,
        "bcdehsStTwxy",
        "BCEkN",
    ),
    ("pipe-pane", "pipep", TmuxKind::Run, "t", "IOo"),
    ("send-keys", "send", TmuxKind::Keys, "cNt", "FHKlMRX"),
    ("if-shell", "if", TmuxKind::If, "t", "bF"),
    ("bind-key", "bind", TmuxKind::Later, "NT", "nr"),
    ("set-hook", "set-hook", TmuxKind::Later, "t", "agpRuw"),
    ("confirm-before", "confirm", TmuxKind::Then, "cpt", "by"),
    ("command-prompt", "", TmuxKind::Then, "IptT", "1bFikN"),
    ("set-option", "set", TmuxKind::Set, "t", "aFgopqsuUw"),
    ("set-window-option", "setw", TmuxKind::Set, "t", "aFgoqu"),
    ("source-file", "source", TmuxKind::Unreadable, "t", "Fnqv"),
];

/// Names of other tmux commands that a prefix of a command above could be
/// taken for (an exact name or alias wins over a prefix).
const TMUX_OTHER_NAMES: &[&str] = &["display"];

/// `tmux [options] [command [args]] [; command …]`: `-c` and the shell
/// commands of the commands above. A word `;`, or a word ending in `;`,
/// ends a command. tmux accepts a unique prefix of a command name.
pub(super) fn tmux(words: &Words, found: &mut Found) {
    let walked = walk(words, 1, usize::MAX, &TMUX_OPTIONS, false);
    found.unsure_if(walked.unknown);
    for code in walked.values(&["c"]) {
        found.code(code);
    }
    let mut words = Words {
        form: words.form,
        words: words.words.clone(),
    };
    // `#(command)` in a format runs a shell command, in any tmux command.
    for i in walked.end..words.len() {
        format_commands(words.text(i), found);
    }
    let mut start = walked.end;
    for i in walked.end..=words.len() {
        let ends = i < words.len() && {
            let text = &mut words.words[i].text;
            let ends = text.ends_with(';') && !text.ends_with("\\;");
            if ends {
                text.pop();
            }
            ends
        };
        if i == words.len() || ends {
            let to = if ends && !words.text(i).is_empty() {
                i + 1
            } else {
                i
            };
            tmux_command(&words, start, to, found);
            start = i + 1;
        }
    }
}

/// The command a tmux command name stands for: its exact name or alias, or
/// the one command above it is a prefix of. `None` with `unsure` if it may
/// be several of them.
fn tmux_command_named(name: &str) -> Result<Option<&'static TmuxCommand>, ()> {
    if let Some(exact) = TMUX_COMMANDS
        .iter()
        .find(|(full, alias, ..)| *full == name || *alias == name)
    {
        return Ok(Some(exact));
    }
    if TMUX_OTHER_NAMES.contains(&name) {
        return Ok(None);
    }
    let mut matching = TMUX_COMMANDS
        .iter()
        .filter(|(full, ..)| full.starts_with(name));
    match (matching.next(), matching.next()) {
        (Some(only), None) => Ok(Some(only)),
        (Some(_), Some(_)) => Err(()),
        _ => Ok(None),
    }
}

fn tmux_command(words: &Words, from: usize, to: usize, found: &mut Found) {
    let name = words.text(from);
    if name.is_empty() || from >= to {
        return;
    }
    let Ok(command) = tmux_command_named(name) else {
        found.unsure(UNSURE_OPTIONS);
        return;
    };
    let Some(&(_, _, kind, value, flags)) = command else {
        return;
    };
    let table = OptionTable {
        short_value: value,
        short_optional: "",
        short_flags: flags,
        long: &[],
    };
    let walked = walk(words, from + 1, to, &table, false);
    found.unsure_if(walked.unknown);
    let end = walked.end;
    if end >= to {
        return;
    }
    match kind {
        TmuxKind::Run => found.code(words.joined(end, to)),
        TmuxKind::Keys => {
            found.code(keys(words, end, to));
            found.unsure(SENDS_KEYS);
        }
        TmuxKind::If => {
            found.code(words.text(end));
            for i in end + 1..to {
                found.code(format!("tmux {}", words.text(i)));
            }
        }
        TmuxKind::Later => found.code(format!("tmux {}", words.joined(end + 1, to))),
        TmuxKind::Then => found.code(format!("tmux {}", words.joined(end, to))),
        TmuxKind::Set => {
            // tmux takes a unique prefix of an option name.
            let name = words.text(end);
            let options = [
                "default-command",
                "default-shell",
                "default-size",
                "default-terminal",
            ];
            let matching: Vec<&str> = options
                .into_iter()
                .filter(|option| !name.is_empty() && option.starts_with(name))
                .collect();
            if matching == ["default-command"] {
                found.code(words.joined(end + 1, to));
            } else if matching
                .iter()
                .any(|option| *option == "default-command" || *option == "default-shell")
            {
                found.unsure(UNSURE_OPTIONS);
            }
        }
        TmuxKind::Unreadable => found.unsure(UNSURE_OPTIONS),
    }
}

/// The shell commands of the `#(…)` in a tmux format `text`; a format
/// expanded again needs `Confirm`.
fn format_commands(text: &str, found: &mut Found) {
    // `#{E:…}`/`#{T:…}` expand a value as a format again.
    found.unsure_if(text.contains("#{E:") || text.contains("#{T:"));
    let mut rest = text;
    while let Some(open) = rest.find("#(") {
        let inner = &rest[open + 2..];
        let mut depth = 1;
        let close = inner.char_indices().find_map(|(at, c)| {
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            (depth == 0).then_some(at)
        });
        match close {
            Some(close) => {
                found.code(&inner[..close]);
                rest = &inner[close + 1..];
            }
            None => {
                found.code(inner);
                found.unsure(UNSURE_OPTIONS);
                return;
            }
        }
    }
}

/// Keys typed into a session, as the line they make: a key that ends a line
/// (`Enter`, `C-m`, `\n`, `^M`) separates commands.
fn keys(words: &Words, from: usize, to: usize) -> String {
    (from..to)
        .map(|i| match words.text(i) {
            "Enter" | "KPEnter" | "C-m" | "C-M" | "C-j" | "C-J" | "^M" | "^J" => "\n".to_string(),
            text => text
                .replace("\\n", "\n")
                .replace("\\r", "\n")
                .replace("^M", "\n")
                .replace("^J", "\n"),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// `screen` options that take a value.
const SCREEN_VALUE_LETTERS: &str = "cehpSsTt";
const SCREEN_FLAG_LETTERS: &str = "aAdDfiIlLmOqrRUwx46";
const SCREEN_WORD_OPTIONS: &[&str] = &["-ls", "-list", "-wipe", "-ln", "-fn", "-fa", "-version"];

/// `screen [options] [command [args]]`: the command of a new session runs
/// directly (`-s` names the program it starts without one); with `-X`/`-Q`,
/// the operands are a screen command sent to a session (`stuff` types keys,
/// `exec`/`screen` run a command, `eval` runs screen commands).
pub(super) fn screen(words: &Words, found: &mut Found) {
    let len = words.len();
    let mut i = 1;
    let mut send = false;
    'options: while i < len {
        let text = words.text(i);
        if !text.starts_with('-') || text == "-" {
            break;
        }
        i += 1;
        if text == "--" {
            break;
        }
        if SCREEN_WORD_OPTIONS.contains(&text) {
            continue;
        }
        if text == "-Logfile" {
            i += 1;
            continue;
        }
        for (pos, letter) in text.char_indices().skip(1) {
            let rest = &text[pos + 1..];
            if letter == 'X' || letter == 'Q' {
                send = true;
                continue;
            }
            if SCREEN_VALUE_LETTERS.contains(letter) {
                let value = if rest.is_empty() {
                    i += 1;
                    words.text(i - 1)
                } else {
                    rest
                };
                if letter == 's' {
                    found.code(value);
                }
                continue 'options;
            }
            found.unsure_if(!SCREEN_FLAG_LETTERS.contains(letter));
            // `-r`, `-x`, `-d`, … take a session name from the next word.
            let next = words.text(i);
            if rest.is_empty()
                && "rRxdD".contains(letter)
                && !next.is_empty()
                && !next.starts_with('-')
            {
                i += 1;
            }
        }
    }
    if send {
        let command: Vec<&str> = (i..len).map(|j| words.text(j)).collect();
        screen_command(&command, found);
    } else if i < len {
        found.code(words.raw(i, len));
    }
}

/// A screen command sent with `-X`.
fn screen_command(command: &[&str], found: &mut Found) {
    let Some((name, args)) = command.split_first() else {
        return;
    };
    match *name {
        "stuff" => {
            let text = args
                .join(" ")
                .replace("\\n", "\n")
                .replace("\\r", "\n")
                .replace("^M", "\n")
                .replace("^J", "\n");
            found.code(text);
            found.unsure(SENDS_KEYS);
        }
        "exec" => {
            let args = match args.first() {
                Some(first) if first.chars().all(|c| ".!:|".contains(c)) => &args[1..],
                _ => args,
            };
            found.code(args.join(" "));
        }
        "screen" => found.code(format!("screen {}", args.join(" "))),
        "eval" => {
            for arg in args {
                found.code(format!("screen -X {arg}"));
            }
        }
        "source" | "bind" | "bindkey" | "register" | "paste" | "readreg" | "readbuf" => {
            found.unsure(UNSURE_OPTIONS);
        }
        _ => {}
    }
}
