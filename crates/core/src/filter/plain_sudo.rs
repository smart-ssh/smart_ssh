//! Spec 0018, Abschnitt 5: the only command form the stored sudo password is
//! fed to — one simple `sudo` call, read with the filter parser.

use super::prefix_words::prefix_words;
use super::shell_lexer::{lex, lexed_segments, CommentMode};
use super::wrapper_options::{classify_sudo_option, sudo_long_option_may_be, SudoOption};

/// Whether `command` is exactly one simple `sudo` invocation that leaves the
/// password prompt to the caller: one segment for the filter parser (no `;`,
/// `&&`, `||`, `|`, `&` or line break), no command substitution, no
/// redirection, subshell or group, no comment or line continuation, no parameter expansion beyond a plain
/// `$name`, `${name}` or special parameter (bash and dash read `${a:-b}`,
/// `${a[1]}`, `$[…]` differently), the first
/// word the plain word `sudo`, and none of sudo's own options that read the
/// password elsewhere, set the prompt or forbid it (`-S`, `-A`, `-p`, `-n`
/// and their long forms). Anything the parser cannot read for sure is
/// `false`. The parser reads POSIX shell syntax; a login shell with other
/// rules (fish, csh) may read the command differently (Spec 0018,
/// Abschnitt 9).
pub fn is_plain_sudo_invocation(command: &str) -> bool {
    let trimmed = command.trim_start();
    if !trimmed
        .strip_prefix("sudo")
        .is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', '\t']))
    {
        return false;
    }
    let Some(lexed) = lex(trimmed, CommentMode::Strip) else {
        return false;
    };
    if lexed.escape
        || lexed.continuation
        || lexed.comment
        || lexed.escape_in_backticks
        || lexed.bad_substitution
        || lexed.evaluating_expansion
        || !lexed.substitutions.is_empty()
        || lexed.top_level != lexed.top_level_in_parameters
    {
        return false;
    }
    let has_operator = lexed
        .canonical
        .chars()
        .zip(&lexed.top_level)
        .any(|(c, &top)| {
            top && matches!(
                c,
                ';' | '&' | '|' | '<' | '>' | '(' | ')' | '{' | '}' | '\n' | '\r'
            )
        });
    if has_operator || !lexed_segments(trimmed).is_some_and(|segments| segments.len() == 1) {
        return false;
    }
    sudo_options_leave_prompt(trimmed)
}

/// Reads the options of the `sudo` call `command` up to its command: `false`
/// if one of them reads the password from stdin or a helper, or sets the
/// prompt, or if a word in them is expanded by the shell.
fn sudo_options_leave_prompt(command: &str) -> bool {
    let mut words = prefix_words(command).into_iter().skip(1);
    while let Some(word) = words.next() {
        if word.expands {
            return false;
        }
        let text = word.text.as_str();
        if !text.starts_with('-') || text == "-" {
            return true;
        }
        if text.starts_with("--") {
            if sudo_long_option_may_be(text, &["stdin", "askpass", "prompt", "non-interactive"]) {
                return false;
            }
        } else if short_cluster_reads_password(text) {
            return false;
        }
        match classify_sudo_option("sudo", text) {
            SudoOption::EndOfOptions => return true,
            SudoOption::TakesNext => {
                if words.next().is_some_and(|value| value.expands) {
                    return false;
                }
            }
            SudoOption::Complete => {}
        }
    }
    true
}

/// Whether the short option cluster `word` (`-Su`, `-kp`) holds `-S`, `-A`,
/// `-p` or `-n` before its first option that takes a value.
fn short_cluster_reads_password(word: &str) -> bool {
    const WITH_ARG: &[char] = &[
        'a', 'C', 'c', 'D', 'g', 'h', 'p', 'R', 'r', 'T', 't', 'U', 'u',
    ];
    for c in word.chars().skip(1) {
        if matches!(c, 'S' | 'A' | 'p' | 'n') {
            return true;
        }
        if WITH_ARG.contains(&c) {
            return false;
        }
    }
    false
}

/// Characters after `sudo` that another login shell (csh, tcsh, fish, zsh)
/// may read differently from a POSIX shell, also inside quotes (so no quote
/// reading is needed, which differs between these shells):
/// - a backslash does not escape inside csh double quotes, so a quote can
///   end earlier there and an operator behind it splits the command;
/// - `$<` reads a line from stdin in csh;
/// - `=` and `~` expand at the start of a word (`=cmd` in zsh, the home
///   directory in csh, tcsh, fish and zsh); where a word starts depends on
///   the shell's quote reading, so they are refused anywhere;
/// - `^` is a glob operator in tcsh (and zsh with `extendedglob`) and a
///   redirection in fish 3.0 to 3.2;
/// - `%` starts a process expansion in fish;
/// - `?` is the no-clobber redirection `>?` in fish 3.x and a single-character
///   wildcard in fish 3.x, csh, tcsh and zsh.
const OTHER_SHELL_SPECIAL: &[char] = &[
    '&', '|', ';', '\\', '#', '(', ')', '`', '$', '<', '>', '!', '\n', '\r', '=', '~', '^', '%',
    '?',
];

/// Spec 0018, Abschnitt 5 and 9: whether `command`, a plain `sudo` call by
/// [`is_plain_sudo_invocation`], is also one simple call for a login shell
/// that is not read as POSIX: no character after `sudo` that such a shell
/// may treat as syntax or expand ([`OTHER_SHELL_SPECIAL`]), quoted or not.
pub fn is_plain_sudo_for_other_shells(command: &str) -> bool {
    command
        .trim_start()
        .strip_prefix("sudo")
        .is_some_and(|rest| !rest.contains(OTHER_SHELL_SPECIAL))
}

#[cfg(test)]
mod tests {
    use super::{is_plain_sudo_for_other_shells, is_plain_sudo_invocation};

    #[test]
    fn other_shells_get_only_calls_without_shell_syntax() {
        for command in [
            "sudo apt update",
            "sudo -u www-data ls -la /var/www",
            "sudo cat 'a b'",
        ] {
            assert!(is_plain_sudo_for_other_shells(command), "{command}");
        }
        for command in [
            "sudo echo \"A\\\" & true ; echo '\"'\\'",
            "sudo grep 'a|b' /etc/hosts",
            "sudo cat \"$HOME/x\"",
            "sudo echo \"$<\"",
            "sudo echo 'a#b'",
            "sudo echo \"(x)\"",
            "sudo echo '`id`'",
            "sudo echo 'a\nb'",
            "sudo --user=root id",
            "sudo ls a=b a~b",
            "sudo =id",
            "sudo \"\"=id",
            "sudo ''~root/x",
            "sudo rm ^keep",
            "sudo ls %self",
            "sudo ls =ls",
            "sudo -u root ~root/x",
            "sudo ls ~",
            "ls",
        ] {
            assert!(!is_plain_sudo_for_other_shells(command), "{command}");
        }
    }

    #[test]
    fn other_shells_refuse_every_special_character_individually() {
        for c in [
            '&', '|', ';', '\\', '#', '(', ')', '$', '<', '>', '!', '`', '\n', '\r', '=', '~', '^',
            '%', '?',
        ] {
            let command = format!("sudo echo a{c}b");
            assert!(!is_plain_sudo_for_other_shells(&command), "{c:?}");
        }
    }

    #[test]
    fn single_sudo_calls_are_plain() {
        for command in [
            "sudo apt update",
            "  sudo systemctl restart nginx",
            "sudo -u www-data ls -la /var/www",
            "sudo -k true",
            "sudo --user=root -- id",
            "sudo grep 'a|b; c' /etc/hosts",
            "sudo sh -c 'echo hi'",
            "sudo cat \"$HOME/x\"",
            "sudo echo $1 $? $@ $HOME",
        ] {
            assert!(is_plain_sudo_invocation(command), "{command}");
        }
    }

    /// Issue #2194: bash and dash read these parameter expansions differently
    /// (or bash evaluates their content), so the gate refuses them.
    #[test]
    fn expansions_beyond_a_plain_name_are_not_plain() {
        for command in [
            "sudo echo ${a:-b}",
            "sudo echo ${a[1]}",
            "sudo echo ${!a}",
            "sudo echo ${a@P}",
            "sudo echo ${a:1}",
            "sudo echo ${#a}",
            "sudo echo \"${a/x/y}\"",
            "sudo echo $[1+1]",
            "sudo echo {$,}{a}",
        ] {
            assert!(!is_plain_sudo_invocation(command), "{command}");
        }
    }

    #[test]
    fn chains_pipes_substitutions_and_redirections_are_not_plain() {
        for command in [
            "sudo true; cat",
            "sudo true && base64",
            "sudo true || cat",
            "sudo true | base64",
            "sudo true & cat",
            "sudo true &",
            "sudo ls;",
            "sudo ls |",
            "sudo true\ncat",
            "sudo echo $(cat)",
            "sudo echo `cat`",
            "sudo tee x < /dev/stdin",
            "sudo cat <<< x",
            "sudo cat <(cat)",
            "sudo true > /tmp/x",
            "sudo true # comment",
            "sudo true \\\n; cat",
            "sudo ${x:-a;cat}",
            "sudo { cat; }",
            "sudo 'unclosed",
            "cd /tmp && sudo ls",
            "doas ls",
            "sudoku",
            "/usr/bin/sudo ls",
        ] {
            assert!(!is_plain_sudo_invocation(command), "{command:?}");
        }
    }

    #[test]
    fn only_sudos_own_options_count() {
        for command in [
            "sudo -S ls",
            "sudo -A ls",
            "sudo -p 'pw:' ls",
            "sudo -kS ls",
            "sudo -nA ls",
            "sudo -n ls",
            "sudo --non-interactive ls",
            "sudo --stdin ls",
            "sudo --std ls",
            "sudo --askpass ls",
            "sudo --prompt=x ls",
            "sudo -u root -S ls",
            "sudo -u $U ls",
        ] {
            assert!(!is_plain_sudo_invocation(command), "{command}");
        }
        // `-S`/`-A`/`-p` of the command run by sudo are not sudo's own.
        for command in [
            "sudo sort -S 1M file",
            "sudo ls -A /root",
            "sudo mkdir -p /opt/x",
            "sudo -u alice -- grep -S x",
            "sudo -uSA ls",
        ] {
            assert!(is_plain_sudo_invocation(command), "{command}");
        }
    }
}
