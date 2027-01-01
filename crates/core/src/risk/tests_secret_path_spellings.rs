//! Issue #2551: secret paths in every spelling that names the same file
//! (output targets, undeterminable working directories, command runners).

use super::classifier::{is_reshell_name, CommandCheckFinding, RuleBasedRiskClassifier};
use super::secret_path_read_reason;
use super::types::RiskLevel;

/// The filter's command runners whose later arguments are not all read by
/// another shell, each with a command line that hands it a secret path.
const DIRECT_RUNNERS: &[(&str, &str)] = &[
    ("sudo", "sudo cat ~/.ssh/id_rsa"),
    ("doas", "doas cat ~/.ssh/id_rsa"),
    ("find", "find . -exec cat ~/.ssh/id_rsa ';'"),
    ("git", "git -c alias.x='!cat ~-/config' x"),
    ("awk", "awk 'BEGIN{system(\"cat ~-/config\")}'"),
    ("gawk", "gawk 'BEGIN{system(\"cat ~-/config\")}'"),
    ("mawk", "mawk 'BEGIN{system(\"cat ~-/config\")}'"),
    ("nawk", "nawk 'BEGIN{system(\"cat ~-/config\")}'"),
    ("lua", "lua -e 'os.execute(\"cat ~-/config\")'"),
    ("luajit", "luajit -e 'os.execute(\"cat ~-/config\")'"),
    ("rscript", "rscript -e 'system(\"cat ~-/config\")'"),
    (
        "osascript",
        "osascript -e 'do shell script \"cat ~-/config\"'",
    ),
];

/// Every program the filter reads as running a command line is read that way
/// by the classifier (issue #2551).
#[test]
fn test_filter_command_runners_are_read_by_the_classifier() {
    for program in crate::filter::COMMAND_RUNNERS {
        let direct = DIRECT_RUNNERS.iter().find(|(name, _)| name == program);
        match direct {
            Some((_, command)) => {
                assert!(secret_path_read_reason(command).is_some(), "{command}");
            }
            None => assert!(is_reshell_name(program), "{program}"),
        }
    }
}

/// The same for every shell the filter knows, including versioned binaries.
#[test]
fn test_filter_shells_are_read_by_the_classifier() {
    let versioned = ["bash5", "bash-5.2", "zsh-5.9", "ksh93u+m"];
    let shells = crate::filter::shell_names();
    for shell in shells.iter().copied().chain(versioned) {
        assert!(is_reshell_name(shell), "{shell}");
        let command = format!("{shell} -c 'cat /etc/sha*'");
        assert!(secret_path_read_reason(&command).is_some(), "{command}");
        let remote = format!("{shell} x 'cp /etc/sha* /dev/stdout'");
        assert!(secret_path_read_reason(&remote).is_some(), "{remote}");
    }
}

/// Command lines given to the filter's runners are checked for secret paths.
#[test]
fn test_runner_code_is_checked_for_secret_paths() {
    for command in [
        "git -c alias.x='!cat ~-/config' x",
        "awk 'BEGIN{system(\"cat ~-/config\")}'",
        "sg staff 'cat /etc/sha*'",
        "docker-compose exec db cat '/etc/sha*'",
        "powershell -Command 'cat /etc/sha*'",
    ] {
        assert!(secret_path_read_reason(command).is_some(), "{command}");
    }
    assert_eq!(secret_path_read_reason("sudo sed 's/a.*/b/' notes"), None);
    assert_eq!(secret_path_read_reason("git log --grep='fix.*bug'"), None);
}

#[test]
fn test_equivalent_spellings_of_an_output_target_give_the_same_finding() {
    let expected = secret_path_read_reason("cp ~/.ssh/id_rsa /dev/stdout");
    assert!(expected.is_some());
    for command in [
        "cp ~/.ssh/id_rsa //dev/stdout",
        "cp ~/.ssh/id_rsa /dev//stdout",
        "cp ~/.ssh/id_rsa /dev/./stdout",
        "cp ~/.ssh/id_rsa /./dev/././stdout",
        "cp ~/.ssh/id_rsa /dev/shm/../stdout",
        "cp ~/.ssh/id_rsa /tmp/../dev/stdout",
        "cp ~/.ssh/id_rsa /dev/a/b/../../stdout",
        "cp ~/.ssh/id_rsa '/dev'/./\"stdout\"",
        "cp ~/.ssh/id_rsa /dev/./s\\tdout",
        "cd /dev && cp ~/.ssh/id_rsa stdout",
        "cd /dev/shm && cp ~/.ssh/id_rsa ../stdout",
    ] {
        assert_eq!(secret_path_read_reason(command), expected, "{command}");
    }
    for target in ["stderr", "tty", "fd/1", "pts/0"] {
        let plain = secret_path_read_reason(&format!("cp .env /dev/{target}"));
        assert!(plain.is_some(), "{target}");
        let spelled = secret_path_read_reason(&format!("cp .env /dev/./{target}"));
        assert_eq!(spelled, plain, "{target}");
    }
    assert_eq!(secret_path_read_reason("cp ~/.ssh/id_rsa /tmp/./x"), None);
}

#[test]
fn test_secret_file_below_an_unknown_working_directory_escalates() {
    for command in [
        "cat ~-/config",
        "cat ~+/config",
        "cat ~0/config",
        "cat ~1/config",
        "cat ~+1/config",
        "cat ~-2/config",
        "cat $PWD/config",
        "cat ${OLDPWD}/config",
        "cat /proc/self/cwd/config",
        "cat /proc/thread-self/cwd/config",
        "cat /proc/1234/cwd/config",
        "cat /proc/self/task/12/cwd/config",
        "cat //proc/./self//cwd/config",
        "cat /proc/self/../self/cwd/config",
        "cat /proc/self/cwd/../config",
        "cp ~-/config /dev/stdout",
        "cp ~+/config /dev/stdout",
        "cp $PWD/config /dev/stdout",
        "cp $(pwd)/config /dev/stdout",
        "cp /proc/self/cwd/config /dev/stdout",
        "cp x /dev/stdout < ~-/config",
        "cat ~-/sha*",
        "cp ~-/e?viron /dev/stdout",
        "cp ~+/envir* /dev/stdout",
        "cp ~-/enviro? /dev/stdout",
        "cp ~-/debian.c* /dev/stdout",
        "cp ~-/*.conf /dev/stdout",
        "cp ~-/key.p* /dev/stdout",
        "cp /proc/self/cwd/con* /dev/stdout",
        "cp /proc/self/cwd/hosts.y* /dev/stdout",
        "cd ~-/.. && cat config",
        "cd - && cat config",
        "cd -P - && cat config",
        "cd -- - && cat config",
        "cd ~- && cat config",
        "cd ~+ && cat config",
        "cd ~2 && cat config",
        "cd -2 && cat config",
        "cd +1 && cat config",
        "pushd +1 && cat config",
        "pushd && cat config",
        "popd && cat config",
        "builtin cd - && cat config",
        "cd /proc/self/cwd && cat config",
        "cd /proc/self && cat cwd/config",
        "cd ~-/gh && cat hosts.yml",
        "cd - && cp config /dev/stdout",
        "cd - && sh -c 'cat config'",
        "cat ~-/hosts.yml",
        "cat ~-/debian.cnf",
        "cat ~-/environ",
        "cat ~-/key.pem",
    ] {
        assert!(secret_path_read_reason(command).is_some(), "{command}");
    }
}

#[test]
fn test_ordinary_directory_changes_keep_their_rating() {
    for command in [
        "cd /tmp && cat notes.txt",
        "cd /var/log && cat syslog",
        "cd - && cat notes.txt",
        "popd && cat notes.txt",
        "cat ~-/notes.txt",
        "cat /proc/self/cwd/notes.txt",
        "cp ~-/notes.txt /dev/stdout",
        "cd - && cp notes.txt /dev/stdout",
        "cd -",
        "cd /tmp && cp notes.txt /dev/stdout",
    ] {
        assert_eq!(secret_path_read_reason(command), None, "{command}");
    }
}

/// `+name` is a directory, not an entry of the directory stack.
#[test]
fn test_directory_starting_with_plus_is_still_followed() {
    let risk = RuleBasedRiskClassifier.classify("cd +x/dev && dd if=a of=sdb");
    assert_eq!(risk.server_risk, RiskLevel::Red);
}

fn assert_all_found(commands: &[&str]) {
    for command in commands {
        assert!(secret_path_read_reason(command).is_some(), "{command}");
    }
}

fn server_risk(command: &str) -> RiskLevel {
    RuleBasedRiskClassifier.classify(command).server_risk
}

/// A `cd` below an unknown directory keeps the plain prefix as well.
#[test]
fn test_target_below_an_unknown_directory_keeps_the_normalised_prefix() {
    assert_all_found(&[
        "cd ~-/.. && cp shadow /dev/stdout",
        "cd ~-/../etc && cat shadow",
        "cd /tmp && cd ~+/../../etc && cp shadow /dev/stdout",
        // Found only through the `cd` target chained to the earlier one.
        "cd /etc/ssl && cd ~-/../private && cp x /dev/stdout",
    ]);
}

#[test]
fn test_nested_code_is_checked_again_in_another_directory() {
    assert_all_found(&[
        "sh -c 'cp config /dev/stdout'; sg g \"cd ~/.kube && sh -c 'cp config /dev/stdout'\"",
    ]);
}

/// A stack entry does not hide the word after it.
#[test]
fn test_word_after_a_stack_entry_is_followed() {
    assert_all_found(&[
        "cd -2 ~/.kube && cp config /dev/stdout",
        "cd +1 ~/.kube && cp config /dev/stdout",
        "cd -2 && cp .ssh/x /dev/stdout",
    ]);
    assert_eq!(server_risk("cd +1 /dev && dd if=a of=sdb"), RiskLevel::Red);
}

#[test]
fn test_many_directory_changes_still_count_as_maybe_a_device_directory() {
    let many: String = (0..40).map(|i| format!("cd d{i}; ")).collect();
    let command = format!("{many}cd /dev; dd if=a of=sdb");
    assert_eq!(server_risk(&command), RiskLevel::Red);
}

#[test]
fn test_directory_checks_stop_at_the_work_budget() {
    let changes: String = (0..60).map(|i| format!("cd /p{i}; ")).collect();
    let words: String = (0..2400).map(|i| format!("w{i} ")).collect();
    for command in [
        format!("{changes}cp {words}> /dev/tty"),
        format!("{changes}cat {words}"),
    ] {
        let finding = secret_path_read_reason(&command);
        assert!(
            matches!(finding, Some(CommandCheckFinding::NotAssessable(_))),
            "{finding:?}"
        );
    }
}

#[test]
fn test_output_target_below_unknown_directory_or_as_glob() {
    assert_all_found(&[
        "cp .env ~-/stdout",
        "cp .env ~+/stderr",
        "cp .env $PWD/tty",
        "cp .env ~-/fd/1",
        "cp .env ~-/self/fd/1",
        "cd - && cp .env stdout",
        "cd $X && cp .env stdout",
        "cp .env /dev/std*",
        "cp .env /dev/std???",
        "cp .env /de?/stdout",
        "cp .env /dev/{stdout,x}",
        "cp .env /{dev,x}/stdout",
        "cd /dev && cp .env std*",
        "cp .env '/tmp/a b/../../dev/stdout'",
    ]);
    for command in ["cp .env /tmp/*", "cp .env ~-/backup", "cp .env {a,b}.bak"] {
        assert_eq!(secret_path_read_reason(command), None, "{command}");
    }
}

/// Every `cd` target the text does not determine counts as such, also for
/// output targets and nested code.
#[test]
fn test_undeterminable_cd_target() {
    assert_all_found(&[
        "cd $X && cp config /dev/stdout",
        "cd \"$OLDPWD\" && cp config /dev/stdout",
        "cd ${PWD} && cp config /dev/stdout",
        "cd /t* && cp config /dev/stdout",
        "cd $(x) && cp config /dev/stdout",
        "cd `x` && cp config /dev/stdout",
        "cd $X && sh -c 'cat config'",
        "cd $X/.ssh && cp deploy /dev/stdout",
    ]);
}

#[test]
fn test_rest_below_short_forms_is_normalised() {
    assert_all_found(&[
        "cat ~-/a/../../config",
        "cat ~-/./../config",
        "cat ~-/a/..//config",
    ]);
}

#[test]
fn test_redirection_is_not_the_cd_target() {
    assert_all_found(&[
        "cd >/dev/null ~/.kube && cp config /dev/stdout",
        "cd 2>/dev/null ~/.kube && cp config /dev/stdout",
    ]);
}

#[test]
fn test_quoted_path_with_blank_is_one_path() {
    assert_all_found(&[
        "cat '/etc/a b/../shadow'",
        "cat \"/home/u/.ssh/a b/../x\"",
        "cp .env '/dev/a b/../stdout'",
        "cat '/proc/self/a b/../environ'",
        "cat '/etc/mysql/a b/../debian.cnf'",
        "cat '/home/u/.kube/a b/../config'",
        "cd '/etc/a b/..' && cp shadow /dev/stdout",
    ]);
}

#[test]
fn test_rest_below_short_forms_is_joined_with_cd_targets() {
    assert_all_found(&[
        "cd /etc/ssl && cat ~+/private/server",
        "cd /home/u/.ssh && cp ~+/deploy /dev/stdout",
        "cd ~/.config && tar c ~+/gcloud",
        "cat ~-/self/environ",
        "cat ~-/private/x.y",
        "cd ~/.ssh && cp deploy /dev/stdout",
    ]);
}

#[test]
fn test_further_short_forms_and_cd_names() {
    assert_all_found(&[
        "cat /dev/fd/../cwd/config",
        "cd /dev/fd/.. && cat cwd/config",
        "cat ~pwd/config",
        "cat ~oldpwd/config",
        "chdir ~/.kube && cp config /dev/stdout",
        "cd /proc/self/cwd && cp e* /dev/stdout",
        "cp /proc/self/cwd/env* /dev/stdout",
        "cp ~-/debian.* /dev/stdout",
        "cp /dev/fd/../cwd/env* /dev/stdout",
    ]);
}

/// Building the directories a glob is matched below is charged as well, also
/// when the glob matches no secret name.
#[test]
fn test_glob_directories_are_charged_to_the_work_budget() {
    let long = "p".repeat(100);
    let changes: String = (0..60).map(|i| format!("cd /{long}{i}; ")).collect();
    // A leading `-` keeps the words out of the other directory checks.
    let globs: String = (0..1000).map(|i| format!("-z{i}* ")).collect();
    let finding = secret_path_read_reason(&format!("{changes}cp {globs}> /dev/tty"));
    assert!(
        matches!(finding, Some(CommandCheckFinding::NotAssessable(_))),
        "{finding:?}"
    );
}

#[test]
fn test_output_glob_after_an_undeterminable_cd_escalates() {
    assert_eq!(
        secret_path_read_reason("cd $X && cp zz* /dev/stdout"),
        Some(CommandCheckFinding::Match(
            "Umleitung mit Platzhalter nach nicht prüfbarem Verzeichniswechsel"
        ))
    );
}

/// A list of `cd` targets that was cut says nothing about what follows.
#[test]
fn test_too_many_directory_changes_are_not_assessable() {
    let many: String = (0..40).map(|i| format!("cd d{i}; ")).collect();
    for rest in [
        "cd ~/.kube; sh -c 'cp config /dev/stdout'",
        "cd ~/.ssh; cp deploy /dev/stdout",
        "cd /dev; cp .env stdout",
    ] {
        let finding = secret_path_read_reason(&format!("{many}{rest}"));
        assert!(
            matches!(finding, Some(CommandCheckFinding::NotAssessable(_))),
            "{rest}: {finding:?}"
        );
    }
}

/// Long arguments made of parent steps, below many known directories and below
/// an undeterminable one, are normalised in one pass.
#[test]
fn test_long_parent_steps_do_not_stall() {
    let limit = crate::filter::DEFAULT_MAX_COMMAND_LENGTH;
    let changes: String = (0..60).map(|i| format!("cd /p{i}; ")).collect();
    let steps = "a/".repeat((limit - 1200) / 5) + &"../".repeat((limit - 1200) / 5);
    for command in [
        format!("{changes}cat {steps}x"),
        format!("{changes}cat ~-/{steps}x"),
        format!("cd - && cp ~-/{steps}x /dev/stdout"),
        // Many `.ssh/` in one word, each below every directory.
        format!("{changes}cat {}.pub", ".ssh/".repeat((limit - 1200) / 5)),
    ] {
        assert!(command.len() <= limit);
        let started = std::time::Instant::now();
        let _ = secret_path_read_reason(&command);
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }
}

/// A value that starts with `-` is a path all the same.
#[test]
fn test_value_starting_like_an_option_is_joined() {
    assert_all_found(&[
        "cd ~/.kube && cat if=-/../config",
        "cd ~/.kube && cat --file=-/../config",
    ]);
}

/// A relative path with a process directory in it stays a relative path.
#[test]
fn test_relative_path_with_process_directory_is_joined_as_a_whole() {
    assert_all_found(&["cd /etc/ssl && cat private/proc/1/cwd/../../../x"]);
}

#[test]
fn test_output_globs_and_numbers_by_path_structure() {
    assert_all_found(&[
        "cp .env /dev/fd/?",
        "cp .env /dev/pts/[0-9]",
        "cp .env /d?v/fd/7",
        "cp .env /proc/thread-self/fd/?",
        "cp .env /proc/1234/task/5/f?/2",
        "cp .env ../../dev/std*",
        "cp .env ../../../d?v/stdout",
        "cd /proc/self && cp .env ~+/1",
        "cd /proc/self && cp .env ~+/fd/1",
        "cp .env $X/1",
        "cp .env /d*/x/2",
        "cd $X && cp .env 1",
        "cd - && cp .env 2",
        "cp .env /d?v/fd/?",
        "cp .env /pr?c/self/fd/?",
        "cd /proc && cp /etc/shadow ~+/1/mem",
    ]);
    for command in ["cp .env /tmp/?", "cp .env $X/backup", "cp .env ../*"] {
        assert_eq!(secret_path_read_reason(command), None, "{command}");
    }
}

#[test]
fn test_spellings_of_the_process_directory_behind_the_descriptors() {
    assert_all_found(&[
        "cat /dev//fd/../cwd/config",
        "cat /dev/./fd/./../cwd/config",
        "cat /dev/x/../fd/../cwd/config",
        "cat /dev/fd/../environ",
        "cp /dev/fd/../environ /dev/stdout",
        "cat /dev/fd/../task/1/cwd/config",
        "cd /dev/fd && cat ../environ",
        "cd /dev && cat fd/../environ",
        "cd /dev//fd/.. && cat environ",
        "cd /dev && cat fd/../cwd/config",
    ]);
}

#[test]
fn test_quoted_operator_characters_are_part_of_the_path() {
    assert_all_found(&[
        "cat '/etc/mysql/a;b/../debian.cnf'",
        "cat /etc/mysql/a\\;b/../debian.cnf",
        "cat '/home/u/.kube/a|b/../config'",
        "cat '/home/u/.kube/a&b/../config'",
        "cat '/home/u/.kube/(a)/../config'",
        "cat '/home/u/.kube/a>b/../config'",
        "tar c '/home/u/.ssh/a;b/..'",
        // Only the directory check sees this one, no file pattern.
        "tar c '/home/u/.aws/a;b/..'",
    ]);
}

/// `=` can be part of a path: the word counts as well as the value.
#[test]
fn test_word_with_an_equals_sign_is_checked_as_a_whole() {
    assert_all_found(&[
        "cd /etc && cat mysql/a=b/../debian.cnf",
        "cd ~/.config && cat gh/a=b/../hosts.yml",
        "cd ~/.config && cat gh/a=b/../host*",
        "cd /etc && cp mysql/a=b/../debian.cnf /dev/stdout",
        "cd /dev && cp .env pts/a=b/../0",
    ]);
}
