//! `git`: settings, options and subcommands whose value is a command line.

use super::{Found, Words, UNSURE_OPTIONS};

/// Settings whose value is a command line (lower case).
const COMMAND_KEYS: &[&str] = &[
    "core.sshcommand",
    "core.pager",
    "core.editor",
    "core.fsmonitor",
    "core.askpass",
    "core.gitproxy",
    "sequence.editor",
    "diff.external",
    "gpg.program",
    "credential.helper",
    "uploadpack.packobjectshook",
];

/// Settings `section.NAME.key` whose value is a command line.
const NAMED_COMMAND_KEYS: &[(&str, &[&str])] = &[
    ("filter", &["clean", "smudge", "process"]),
    ("diff", &["command", "textconv"]),
    ("difftool", &["cmd"]),
    ("mergetool", &["cmd"]),
    ("merge", &["driver"]),
    ("gpg", &["program"]),
    ("remote", &["uploadpack", "receivepack", "proxy"]),
    ("credential", &["helper"]),
];

/// Settings that make git run programs from elsewhere (a hooks directory,
/// another config file, the `ext::` transport).
const UNREADABLE_KEYS: &[&str] = &[
    "core.hookspath",
    "include.path",
    "protocol.allow",
    "init.templatedir",
];

/// Global options that take the next word as their value.
const VALUE_OPTIONS: &[&str] = &[
    "-C",
    "--git-dir",
    "--work-tree",
    "--namespace",
    "--super-prefix",
    "--attr-source",
    "--list-cmds",
];

/// Environment variables whose value is a command line for git.
const COMMAND_VARIABLES: &[&str] = &[
    "GIT_SSH_COMMAND",
    "GIT_SSH",
    "GIT_PAGER",
    "GIT_EDITOR",
    "GIT_SEQUENCE_EDITOR",
    "GIT_EXTERNAL_DIFF",
    "GIT_ASKPASS",
    "GIT_PROXY_COMMAND",
];

/// `git [-c KEY=VALUE]… subcommand …`: command-valued settings
/// (`alias.x='!cmd'`, `core.sshCommand`, `filter.x.smudge`, …), options of
/// the subcommand (`--upload-pack`, `rebase --exec`), `submodule foreach`,
/// `bisect run` and `ext::` URLs.
pub(super) fn git(words: &Words, found: &mut Found) {
    let len = words.len();
    let mut i = 1;
    while i < len {
        let text = words.text(i);
        if VALUE_OPTIONS.contains(&text) {
            i += 2;
            continue;
        }
        let setting = match text {
            "-c" => {
                i += 1;
                words.text(i)
            }
            "--config-env" => {
                found.unsure(UNSURE_OPTIONS);
                i += 2;
                continue;
            }
            _ if text.starts_with("--config-env=") => {
                found.unsure(UNSURE_OPTIONS);
                i += 1;
                continue;
            }
            _ if text.starts_with("-c") => &text[2..],
            _ if text.starts_with('-') => {
                i += 1;
                continue;
            }
            _ => break,
        };
        i += 1;
        setting_commands(setting, found);
    }
    subcommand(words, i, found);
}

/// The command line a `KEY=VALUE` setting runs, if it is one.
fn setting_commands(setting: &str, found: &mut Found) {
    let Some((key, value)) = setting.split_once('=') else {
        return;
    };
    let key = key.to_ascii_lowercase();
    let value = value.trim();
    if let Some(command) = value.strip_prefix('!') {
        if key.starts_with("alias.") || key.starts_with("credential.") {
            found.code(command);
            return;
        }
    }
    let named = |section: &str, keys: &[&str]| {
        key.strip_prefix(section)
            .and_then(|rest| rest.strip_prefix('.'))
            .and_then(|rest| rest.rsplit_once('.'))
            .is_some_and(|(_, last)| keys.contains(&last))
    };
    if COMMAND_KEYS.contains(&key.as_str())
        || key.starts_with("pager.")
        || NAMED_COMMAND_KEYS.iter().any(|(s, keys)| named(s, keys))
    {
        found.code(value);
    }
    let unreadable = UNREADABLE_KEYS.contains(&key.as_str())
        || (key.starts_with("protocol.") && key.ends_with(".allow"))
        || key.starts_with("includeif.");
    found.unsure_if(unreadable);
}

/// Options and arguments of the subcommand at word `at` that run commands.
/// git takes a unique prefix of a long option and clustered short options;
/// any prefix of an option below counts.
fn subcommand(words: &Words, at: usize, found: &mut Found) {
    let len = words.len();
    let name = words.text(at);
    let mut next = at + 1;
    while words.text(next).starts_with('-') {
        next += 1;
    }
    match (name, words.text(next)) {
        ("submodule", "foreach") => {
            let mut from = next + 1;
            while words.text(from).starts_with('-') {
                from += 1;
            }
            found.code(words.joined(from, len));
            return;
        }
        ("bisect", "run") => {
            found.code(words.raw(next + 1, len));
            return;
        }
        _ => {}
    }
    let (long, short): (&[&str], &str) = match name {
        "clone" | "ls-remote" => (&["upload-pack"], "u"),
        "fetch" | "pull" => (&["upload-pack"], ""),
        "push" | "send-pack" => (&["receive-pack", "exec"], ""),
        "archive" => (&["exec"], ""),
        "rebase" => (&["exec"], "x"),
        "difftool" => (&["extcmd"], "x"),
        _ => (&[], ""),
    };
    // `--template DIR`: hooks from there run.
    let template = matches!(name, "clone" | "init")
        && (at + 1..len).any(|i| {
            let option = words.text(i).split('=').next().unwrap_or_default();
            option.len() > 3 && "--template".starts_with(option)
        });
    found.unsure_if(template);
    let mut i = at + 1;
    while i < len {
        let text = words.text(i);
        if let Some(url) = text.strip_prefix("ext::") {
            found.code(url.replace("% ", " ").replace("%%", "%"));
        }
        if let Some(option) = text.strip_prefix("--") {
            let (option, value) = match option.split_once('=') {
                Some((option, value)) => (option, Some(value)),
                None => (option, None),
            };
            if !option.is_empty() && long.iter().any(|full| full.starts_with(option)) {
                match value {
                    Some(value) => found.code(value),
                    None => {
                        found.code(words.text(i + 1));
                        i += 1;
                    }
                }
            }
        } else if let Some(letters) = text.strip_prefix('-') {
            if let Some(at) = letters.find(|c| short.contains(c)) {
                let value = &letters[at + 1..];
                if value.is_empty() {
                    found.code(words.text(i + 1));
                    i += 1;
                } else {
                    found.code(value);
                }
            }
        }
        i += 1;
    }
}

/// Assignments in front of the `git` word at `git` (`GIT_SSH_COMMAND=… git`,
/// also behind or between wrappers such as `env`, `sudo` or `timeout`) whose
/// value is a command line, a set of settings or a place git runs programs
/// from (hooks of a template, `git-*` commands).
pub(super) fn variables(words: &Words, git: usize, found: &mut Found) {
    for i in 0..git {
        let Some((name, value)) = words.text(i).split_once('=') else {
            continue;
        };
        if COMMAND_VARIABLES.contains(&name) {
            found.code(value);
        }
        found.unsure_if(
            name.starts_with("GIT_CONFIG") || name == "GIT_TEMPLATE_DIR" || name == "GIT_EXEC_PATH",
        );
    }
}
