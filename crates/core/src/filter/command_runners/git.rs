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
    "interactive.difffilter",
    "core.alternaterefscommand",
    "gpg.ssh.defaultkeycommand",
    "gc.recentobjectshook",
];

/// Settings `section.NAME.key` whose value is a command line.
const NAMED_COMMAND_KEYS: &[(&str, &[&str])] = &[
    ("filter", &["clean", "smudge", "process"]),
    ("diff", &["command", "textconv"]),
    ("difftool", &["cmd", "path"]),
    ("mergetool", &["cmd", "path"]),
    ("merge", &["driver"]),
    ("gpg", &["program"]),
    ("remote", &["uploadpack", "receivepack", "proxy"]),
    ("credential", &["helper"]),
    ("trailer", &["cmd", "command"]),
    ("browser", &["cmd", "path"]),
    ("man", &["cmd", "path"]),
    ("tar", &["command"]),
];

/// Settings that make git run programs from elsewhere (a hooks directory,
/// another config file, the `ext::` transport).
const UNREADABLE_KEYS: &[&str] = &[
    "core.hookspath",
    "include.path",
    "protocol.allow",
    "init.templatedir",
];

/// `--to` and `--cc` are options of their own, not short for `--to-cmd`.
const SEND_EMAIL_OPTIONS: &[&str] = &["sendmail-cmd", "to-cmd", "cc-cmd", "header-cmd"];

/// The filters of `filter-branch`, each run by a shell.
const FILTER_BRANCH_OPTIONS: &[&str] = &[
    "setup",
    "env-filter",
    "tree-filter",
    "index-filter",
    "parent-filter",
    "msg-filter",
    "commit-filter",
    "tag-name-filter",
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
    "PAGER",
    "EDITOR",
    "VISUAL",
    "SSH_ASKPASS",
];

/// `git [-c KEY=VALUE]… subcommand …`: command-valued settings
/// (`alias.x='!cmd'`, `core.sshCommand`, `filter.x.smudge`, …), options of
/// the subcommand (`--upload-pack`, `rebase --exec`), `submodule foreach`,
/// `bisect run` and `ext::` URLs.
pub(super) fn git(words: &Words, found: &mut Found) {
    found.own_rule = true;
    let len = words.len();
    let mut i = 1;
    while i < len {
        let text = words.text(i);
        // Programs of git itself are taken from that directory.
        found.unsure_if(text.starts_with("--exec-path=") || option_may_appear(words, i));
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
    // An expansion in the subcommand name leaves open which one it is.
    found.unsure_if(words.words.get(i).is_some_and(|word| word.expands));
    subcommand(words, i, found);
}

/// Whether the shell can still make the word at `i` an option other than
/// the one written: an expansion in the name of an option, or in front of a
/// `-` (`--up$X=…`, `{--exec=…,x}`, `$X--exec=…`). The value of an option
/// and an operand without a `-` stay what they are.
fn option_may_appear(words: &Words, i: usize) -> bool {
    const EXPANSION: [char; 6] = ['$', '`', '{', '*', '?', '['];
    let Some(word) = words.words.get(i).filter(|word| word.expands) else {
        return false;
    };
    let text = word.text.as_str();
    if text.starts_with('-') {
        let name = text.split('=').next().unwrap_or_default();
        return name.contains(EXPANSION);
    }
    text.starts_with(EXPANSION) && text.contains('-')
}

/// The command line a `KEY=VALUE` setting runs, if it is one.
fn setting_commands(setting: &str, found: &mut Found) {
    let Some((key, value)) = setting.split_once('=') else {
        return;
    };
    let key = key.to_ascii_lowercase();
    let value = value.trim();
    if let Some(command) = value.strip_prefix('!') {
        if ["alias.", "credential.", "submodule."]
            .iter()
            .any(|section| key.starts_with(section))
        {
            found.code(command);
            return;
        }
    }
    // Any other alias is a git command line, its options included.
    if key.starts_with("alias.") {
        found.code(format!("git {value}"));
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
        || key.starts_with("includeif.")
        || key.contains(['$', '`', '{'])
        || key.contains("ext::")
        || value.starts_with("ext::");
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
        "clone" => (&["upload-pack"], "u"),
        "ls-remote" => (&["upload-pack", "exec"], "u"),
        "fetch" | "pull" => (&["upload-pack"], ""),
        "fetch-pack" => (&["upload-pack", "exec"], ""),
        "push" | "send-pack" => (&["receive-pack", "exec"], ""),
        "archive" => (&["exec"], ""),
        "rebase" => (&["exec"], "x"),
        "difftool" => (&["extcmd"], "x"),
        "send-email" => (SEND_EMAIL_OPTIONS, ""),
        "filter-branch" => (FILTER_BRANCH_OPTIONS, ""),
        _ => (&[], ""),
    };
    // These run programs that several of their arguments name.
    found.unsure_if(matches!(name, "remote-ext" | "daemon" | "instaweb"));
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
        found.unsure_if(!(long.is_empty() && short.is_empty()) && option_may_appear(words, i));
        match name {
            "clone" => clone_setting(words, i, found),
            "grep" => grep_pager(text, found),
            // A stored setting runs its command at a later call.
            "config" => setting_commands(&format!("{text}={}", words.text(i + 1)), found),
            _ => {}
        }
        // Also as an option value: `--repo=ext::…`, `--remote=ext::…`.
        let url = match text.split_once('=') {
            Some((option, value)) if option.starts_with('-') => value,
            _ => text,
        };
        if let Some(url) = url.strip_prefix("ext::") {
            found.code(url.replace("% ", " ").replace("%%", "%"));
        }
        if let Some(option) = text.strip_prefix("--") {
            let (option, value) = match option.split_once('=') {
                Some((option, value)) => (option, Some(value)),
                None => (option, None),
            };
            let address = name == "send-email" && ["to", "cc"].contains(&option);
            if !option.is_empty() && !address && long.iter().any(|full| full.starts_with(option)) {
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

/// `clone -c KEY=VALUE`/`--config KEY=VALUE`: a setting like that of `git -c`.
fn clone_setting(words: &Words, i: usize, found: &mut Found) {
    let text = words.text(i);
    let (option, value) = match text.split_once('=') {
        Some((option, value)) if option.starts_with("--") => (option, value),
        _ => (text, words.text(i + 1)),
    };
    if option.len() > 3 && "--config".starts_with(option) {
        setting_commands(value, found);
    } else if let Some((_, attached)) = text
        .strip_prefix('-')
        .filter(|letters| !letters.starts_with('-'))
        .and_then(|letters| letters.split_once('c'))
    {
        let next = attached.is_empty().then(|| words.text(i + 1));
        setting_commands(next.unwrap_or(attached), found);
    }
}

/// `grep -O[PAGER]`/`--open-files-in-pager[=PAGER]`: the pager is only taken
/// from the same word.
fn grep_pager(text: &str, found: &mut Found) {
    if let Some(long) = text.strip_prefix("--") {
        if let Some((option, pager)) = long.split_once('=') {
            if option.len() > 1 && "open-files-in-pager".starts_with(option) {
                found.code(pager);
            }
        }
    } else if let Some((flags, pager)) = text.strip_prefix('-').and_then(|t| t.split_once('O')) {
        // `-eFOO`, `-fO`: the letters after such an option are its value.
        if !flags.contains(['e', 'f', 'm', 'A', 'B', 'C']) {
            found.code(pager);
        }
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
            found.own_rule = true;
            found.code(value);
        }
        found.unsure_if(
            name.starts_with("GIT_CONFIG") || name == "GIT_TEMPLATE_DIR" || name == "GIT_EXEC_PATH",
        );
    }
}
