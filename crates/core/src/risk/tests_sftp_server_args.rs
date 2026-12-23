//! Issue #1192: `sftp-server` with the logging arguments stays red.

use super::classifier::RuleBasedRiskClassifier;
use super::sftp_server_invocation_reason;
use super::types::RiskLevel;
use super::CommandCheckFinding;

#[test]
fn test_sftp_server_with_logging_arguments_is_red() {
    for command in [
        "sudo -n /usr/lib/openssh/sftp-server -l INFO -f AUTHPRIV",
        "sudo -n -u www-data /usr/lib/openssh/sftp-server -l INFO -f AUTHPRIV",
    ] {
        let assessment = RuleBasedRiskClassifier.classify(command);
        assert_eq!(assessment.server_risk, RiskLevel::Red, "not red: {command}");
    }
}

/// Issue #1208: sudo/doas options with (quoted) arguments stay part of the
/// prefix.
const BEHIND_OPTIONS: &[&str] = &[
    "sudo -S -k -p '[sudo] password:' /usr/lib/openssh/sftp-server",
    "sudo -p \"pw: \" sftp-server",
    "sudo --prompt='x y' sftp-server",
    "sudo --prompt 'x' sftp-server",
    "sudo -u root sftp-server",
    "sudo -S -k -p '[sudo] password:' -u root /usr/lib/openssh/sftp-server -l INFO -f AUTHPRIV",
    "doas -u root /usr/libexec/sftp-server",
    "sudo -uroot sftp-server",
    "sudo -p'x' sftp-server",
    "sudo -p'a b' sftp-server",
    "sudo --user=root -- sftp-server",
    "sh -c \"sudo -p 'x' sftp-server\"",
];

#[test]
fn test_sftp_server_behind_sudo_options_is_red_and_detected() {
    for command in BEHIND_OPTIONS {
        let assessment = RuleBasedRiskClassifier.classify(command);
        assert_eq!(assessment.server_risk, RiskLevel::Red, "not red: {command}");
        assert!(
            matches!(
                sftp_server_invocation_reason(command),
                Some(CommandCheckFinding::Match(_))
            ),
            "not detected: {command}"
        );
    }
}

#[test]
fn test_sftp_server_word_check_alone_handles_sudo_options() {
    // The word check must not depend on the red pattern.
    for command in BEHIND_OPTIONS {
        assert_eq!(
            super::sftp_word_check::sftp_server_word_check_for_tests(command),
            "found",
            "word check missed: {command}"
        );
    }
}

#[test]
fn test_sftp_server_word_check_skips_unquoted_option_argument() {
    assert_eq!(
        super::sftp_word_check::sftp_server_word_check_for_tests("sudo -D /tmp -H sftp-server"),
        "found"
    );
}

#[test]
fn test_sftp_server_mentions_stay_harmless() {
    for command in [
        "ls /usr/lib/openssh/sftp-server",
        "grep sftp-server /etc/ssh/sshd_config",
        "sudo cat /usr/lib/openssh/sftp-server",
        "sudo -p 'sftp-server' ls",
        "sudo --prompt 'sftp-server' ls",
        "sudo -u root ls",
    ] {
        assert_eq!(
            sftp_server_invocation_reason(command),
            None,
            "falsely detected: {command}"
        );
    }
}

/// Issue #1230: wrapper arguments before `sftp-server` in a quoted command.
const BEHIND_WRAPPERS_QUOTED: &[&str] = &[
    "timeout 5m /usr/lib/openssh/sftp-server -l 'INFO'",
    "timeout -s KILL 1h /usr/lib/openssh/sftp-server -f \"AUTHPRIV\"",
    "timeout -k 10s 2m sftp-server -l 'INFO'",
    "nice -n 10 timeout 5m sftp-server -l 'INFO'",
    "env -u HOME timeout 1h \"/usr/lib/openssh/sftp-server\"",
    "stdbuf -oL sftp-server -l 'INFO'",
    "ionice -c 2 sftp-server -l 'INFO'",
    "runuser -u root -- sftp-server -l 'INFO'",
];

#[test]
fn test_sftp_server_behind_quoted_wrapper_arguments_is_red_and_detected() {
    for command in BEHIND_WRAPPERS_QUOTED {
        let assessment = RuleBasedRiskClassifier.classify(command);
        assert_eq!(assessment.server_risk, RiskLevel::Red, "not red: {command}");
        assert!(
            matches!(
                sftp_server_invocation_reason(command),
                Some(CommandCheckFinding::Match(_))
            ),
            "not detected: {command}"
        );
    }
}

#[test]
fn test_sftp_server_wrapper_mentions_stay_harmless() {
    for command in [
        "timeout 5m cat '/usr/lib/openssh/sftp-server'",
        "sudo -p 'sftp-server' ls",
        "timeout -s KILL 1h ls 'sftp-server'",
    ] {
        assert!(
            sftp_server_invocation_reason(command).is_none(),
            "false positive: {command}"
        );
    }
}

#[test]
fn test_sftp_server_behind_su_user_command_is_detected() {
    assert!(matches!(
        sftp_server_invocation_reason("su root -c 'sftp-server -l INFO'"),
        Some(CommandCheckFinding::Match(_))
    ));
}

/// Issue #1232: quoted segments behind wrappers are rated red too.
const QUOTED_RED: &[&str] = &[
    "timeout 5m env FOO='a b' sftp-server -l 'x'",
    "su root -c \"timeout 5m sftp-server -l x\"",
    "env A='1 2' B=\"3 4\" nice -n 5 timeout 1m /usr/lib/openssh/sftp-server -l 'x'",
    "su root -c \"env X='a b' sh -c 'timeout 5m sftp-server -l y'\"",
    "echo hi && timeout 5m env FOO='a b' sftp-server",
];

#[test]
fn test_quoted_sftp_server_behind_wrappers_is_red_and_detected() {
    for command in QUOTED_RED {
        assert_eq!(
            RuleBasedRiskClassifier.classify(command).server_risk,
            RiskLevel::Red,
            "not red: {command}"
        );
        assert!(
            super::sftp_word_check::quoted_sftp_server_invocation(command),
            "pattern walk missed: {command}"
        );
        assert!(
            matches!(
                sftp_server_invocation_reason(command),
                Some(CommandCheckFinding::Match(_))
            ),
            "not detected: {command}"
        );
    }
}

#[test]
fn test_quoted_sftp_server_mentions_stay_harmless() {
    for command in [
        "sudo -p 'sftp-server' ls",
        "timeout 5m cat '/usr/lib/openssh/sftp-server'",
        "env FOO='sftp-server x' ls",
        "echo 'sftp-server -l x'",
        "timeout 5m env FOO='a b' ls 'sftp-server'",
    ] {
        assert!(
            !super::sftp_word_check::quoted_sftp_server_invocation(command),
            "walk false positive: {command}"
        );
        // The broad word check (b) deliberately flags quoted code strings.
        if !command.starts_with("echo") {
            assert_eq!(
                sftp_server_invocation_reason(command),
                None,
                "falsely detected: {command}"
            );
        }
    }
}

/// Issue #1285: a single-word code string after a re-shell's `-c`.
#[test]
fn test_single_word_nested_code_string_is_red_and_detected() {
    for command in [
        "su root -c \"sftp-server\"",
        "su root -c sftp-server",
        "sh -c 'sftp-server'",
        "bash -c \"/usr/lib/openssh/sftp-server\"",
        "sudo sh -c sftp-server",
    ] {
        assert!(
            super::sftp_word_check::quoted_sftp_server_invocation(command),
            "walk missed: {command}"
        );
        let assessment = RuleBasedRiskClassifier.classify(command);
        assert_eq!(assessment.server_risk, RiskLevel::Red, "not red: {command}");
    }
    for command in ["su root -c \"sftp-server\"", "su root -c sftp-server"] {
        assert!(
            matches!(
                sftp_server_invocation_reason(command),
                Some(CommandCheckFinding::Match(_))
            ),
            "pattern side missed: {command}"
        );
    }
}

#[test]
fn test_single_word_nested_code_string_mentions_stay_harmless() {
    for command in [
        "echo \"sftp-server\"",
        "su root -c \"echo sftp-server\"",
        "sudo -p 'sftp-server' ls",
        "cat sftp-server",
    ] {
        assert!(
            !super::sftp_word_check::quoted_sftp_server_invocation(command),
            "walk false positive: {command}"
        );
    }
}

/// Bash reads `&>f` as one redirection, a POSIX shell such as dash as `&`
/// followed by `>f`: both readings stay, so the word behind the operator keeps
/// so the word behind the operator is still read as the start of a new stage.
#[test]
fn an_ampersand_redirection_keeps_the_stage_start_reading() {
    for command in ["true &> sftp-server", "true &>> sftp-server"] {
        assert!(
            matches!(
                sftp_server_invocation_reason(command),
                Some(CommandCheckFinding::Match(_))
            ),
            "{command}"
        );
    }
}

/// A second redirection between `&>f` (read by a POSIX shell as `&` and
/// `>f`) and the program must not hide `sftp-server`: the shell removes the
/// redirection words before it runs the program.
#[test]
fn a_redirection_between_the_prefix_and_sftp_server_stays_red() {
    for command in [
        "true &>/dev/null >/dev/null sftp-server",
        "true &>/dev/null 2>/dev/null sftp-server",
        "true &>>log >/dev/null sftp-server -l INFO",
        "&>/dev/null >/dev/null sftp-server",
        "sudo &>/dev/null >/dev/null sftp-server",
        "sudo -n >/dev/null 2>&1 sftp-server",
        "sudo >/dev/null -n sftp-server",
        "env X=1 </dev/null >/dev/null sftp-server",
        "nice -n 10 2>/dev/null sftp-server",
        "true &>/dev/null >/dev/null /usr/lib/openssh/sftp-server",
    ] {
        assert!(
            matches!(
                sftp_server_invocation_reason(command),
                Some(CommandCheckFinding::Match(_))
            ),
            "{command}"
        );
        assert_eq!(
            RuleBasedRiskClassifier.classify(command).server_risk,
            RiskLevel::Red,
            "not red: {command}"
        );
    }
}

/// A redirection word that the shell hands to the program as input (here
/// string, process substitution) can be code for a shell, and a quoted or
/// escaped number before `>` is read as an argument as well.
#[test]
fn redirection_words_keep_their_nested_code_and_quoted_numbers_stay_arguments() {
    for command in [
        "sh <<< 'sftp-server'",
        "bash <<< \"sudo -n sftp-server\"",
        "sudo bash <<< \"sftp-server -e\"",
        "sh <<<sftp-server",
        "sudo -n 2>/dev/null sh <<< 'exec sftp-server'",
        // a quoted, escaped or empty-quote-glued number is no descriptor
        "timeout '5'>/dev/null sftp-server",
        "nice -n '10'>/dev/null sftp-server",
        "nice -n \\1\\0>/dev/null sftp-server",
        "nice -n ''10>/dev/null sftp-server",
        "nice -n '{fd}'>/dev/null 10 sftp-server",
    ] {
        assert!(
            matches!(
                sftp_server_invocation_reason(command),
                Some(CommandCheckFinding::Match(_))
            ),
            "{command}"
        );
        assert_eq!(
            RuleBasedRiskClassifier.classify(command).server_risk,
            RiskLevel::Red,
            "not red: {command}"
        );
    }
}

/// A number of several digits or a `{name}` before `>` is a descriptor in
/// some shells and an argument in others: both readings are walked, so a
/// wrapper option that takes the number as its value, or the program name
/// behind it, keeps the rating either way.
#[test]
fn shell_dependent_descriptor_words_are_read_both_ways() {
    for command in [
        "nice -n 10>/dev/null sftp-server",
        "nice -n 10>/dev/null sudo sftp-server",
        "sudo -u 10>/dev/null sftp-server",
        "timeout 10>/dev/null sftp-server",
        "timeout 10>/dev/null 5 sftp-server",
        "nice -n {fd}>/dev/null sftp-server",
        "nice -n '10'>/dev/null sftp-server",
        "sudo 10>/dev/null sftp-server",
    ] {
        assert!(
            matches!(
                sftp_server_invocation_reason(command),
                Some(CommandCheckFinding::Match(_))
            ),
            "{command}"
        );
        assert_eq!(
            RuleBasedRiskClassifier.classify(command).server_risk,
            RiskLevel::Red,
            "not red: {command}"
        );
    }
}
/// The word walk itself (not the regex pattern next to it) keeps the hit
/// when a sudo option takes a shell-dependent descriptor word as its value.
#[test]
fn word_walk_reads_shell_dependent_descriptor_words_both_ways() {
    for command in [
        "sudo -u 10>/dev/null sftp-server",
        "sudo -g 10>/dev/null sftp-server",
        "sudo -u {fd}>/dev/null sftp-server",
        "doas -u 10>/dev/null sftp-server",
        "sudo -u 10>/dev/null sudo sftp-server",
    ] {
        assert_eq!(
            super::sftp_word_check::sftp_server_word_check_for_tests(command),
            "found",
            "{command}"
        );
    }
    // Only the descriptor reading finds these: read as an argument, the word
    // ends the command position of the wrapper.
    for command in [
        "sudo {fd}>/dev/null sftp-server",
        "env {fd}>/dev/null sftp-server",
        "nice {fd}>/dev/null sftp-server",
        "sudo -n {fd}>/dev/null sftp-server",
        "nohup {my_fd}>&- sftp-server",
    ] {
        assert_eq!(
            super::sftp_word_check::sftp_server_word_check_for_tests(command),
            "found",
            "{command}"
        );
    }
}

/// Real shells decide the kinds of doubtful descriptor words (quoted number,
/// several digits, `{name}`) independently, so one command can read them
/// differently. Neither "all descriptors" nor "all arguments" finds these.
#[test]
fn word_walk_reads_each_kind_of_descriptor_word_on_its_own() {
    for command in [
        // several digits are a descriptor, the quoted number is `-n`'s value
        "sudo -u 10>/dev/null '2'>/dev/null sftp-server",
        // the quoted number is a descriptor, the several digits are `-n`'s value
        "sudo -u '2'>/dev/null 10>/dev/null sftp-server",
        "sudo -u {fd}>/dev/null 10>/dev/null sftp-server",
        "sudo -u 10>/dev/null {fd}>/dev/null sftp-server",
        "sudo -u '2'>/dev/null {fd}>/dev/null sftp-server",
        "sudo -u {fd}>/dev/null '2'>/dev/null sftp-server",
    ] {
        assert_eq!(
            super::sftp_word_check::sftp_server_word_check_for_tests(command),
            "found",
            "{command}"
        );
        assert_eq!(
            RuleBasedRiskClassifier.classify(command).server_risk,
            RiskLevel::Red,
            "not red: {command}"
        );
    }
}

/// One shell reads `{name}` words of different kinds of name (ASCII
/// identifier, non-ASCII name, leading digit) differently, so the kinds are
/// walked independently of each other and of the other doubtful words.
#[test]
fn word_walk_reads_each_kind_of_named_descriptor_on_its_own() {
    for command in [
        // the ASCII name is a descriptor, the non-ASCII one is `-u`'s value
        "sudo -u {fd}>/dev/null {é}>/dev/null sftp-server",
        // the other way round
        "sudo -u {é}>/dev/null {fd}>/dev/null sftp-server",
        "sudo -u {fd}>/dev/null {1a}>/dev/null sftp-server",
        "sudo -u {1a}>/dev/null {fd}>/dev/null sftp-server",
        "sudo -u {é}>/dev/null {1a}>/dev/null sftp-server",
        "sudo -u {1a}>/dev/null {é}>/dev/null sftp-server",
        // three kinds of name and a number in one command
        "sudo -u {1a}>/dev/null {fd}>/dev/null {é}>/dev/null 10>/dev/null sftp-server",
        "sudo -u 10>/dev/null {é}>/dev/null {fd}>/dev/null {1a}>/dev/null sftp-server",
    ] {
        assert_eq!(
            super::sftp_word_check::sftp_server_word_check_for_tests(command),
            "found",
            "{command}"
        );
        assert_eq!(
            RuleBasedRiskClassifier.classify(command).server_risk,
            RiskLevel::Red,
            "not red: {command}"
        );
    }
}

/// Shells accept different names for `{name}>` (non-ASCII, a leading digit,
/// `a.b`, `a[1]`), so every distinct `{...}` word before a redirection is
/// read on its own, whatever is inside the braces. `>&-` has no file target
/// that another rule would rate.
#[test]
fn word_walk_reads_each_distinct_braced_word_on_its_own() {
    for command in [
        "sudo -u {fd}>&- {a.b}>&- sftp-server",
        "sudo -u {a.b}>&- {fd}>&- sftp-server",
        "sudo -u {a[1]}>&- {fd}>&- sftp-server",
        "sudo -u {fd}>&- {a[1]}>&- sftp-server",
        "sudo -u {é}>&- {ß}>&- sftp-server",
        "sudo -u {ß}>&- {é}>&- sftp-server",
        "sudo -u {é}>&- {fd}>&- sftp-server",
        "sudo -u {fd}>&- {é}>&- sftp-server",
        "sudo -u {1a}>&- {é}>&- sftp-server",
        "sudo -u {fd}>&- '2'>&- 10>&- sftp-server",
        "sudo -u 10>&- {fd}>&- sftp-server",
        "sudo -u {fd}>&- 10>&- sftp-server",
        "sudo -u '2'>&- {fd}>&- sftp-server",
        "sudo -u {fd}>&- '2'>&- sftp-server",
        "nohup {my_fd}>&- sftp-server",
        "sudo {a.b}>&- sftp-server",
    ] {
        assert_eq!(
            super::sftp_word_check::sftp_server_word_check_for_tests(command),
            "found",
            "{command}"
        );
        assert_eq!(
            RuleBasedRiskClassifier.classify(command).server_risk,
            RiskLevel::Red,
            "not red: {command}"
        );
    }
}

/// More distinct doubtful words than the walk can cover are not assessable
/// (the command then asks); repeats of one word share a reading and do not
/// count again, so a clean command with many of them stays clean.
#[test]
fn word_walk_fails_safe_beyond_the_cap_of_doubtful_words() {
    let many = (0..7)
        .map(|i| format!("{{f{i}}}>&-"))
        .collect::<Vec<_>>()
        .join(" ");
    assert_eq!(
        super::sftp_word_check::sftp_server_word_check_for_tests(&format!("ls {many}")),
        "too deep"
    );
    let repeated = "{fd}>&- ".repeat(40);
    assert_eq!(
        super::sftp_word_check::sftp_server_word_check_for_tests(&format!("ls {repeated}")),
        "clean"
    );
    let six = (0..6)
        .map(|i| format!("{{f{i}}}>&-"))
        .collect::<Vec<_>>()
        .join(" ");
    assert_eq!(
        super::sftp_word_check::sftp_server_word_check_for_tests(&format!("ls {six}")),
        "clean"
    );
}
