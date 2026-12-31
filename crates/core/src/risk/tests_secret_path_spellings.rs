//! Issue #2551: secret paths in every spelling that names the same file
//! (output targets, undeterminable working directories, command runners).

use super::classifier::RuleBasedRiskClassifier;
use super::secret_path_read_reason;
use super::types::RiskLevel;

/// Every program the filter reads as running a command line is read that way
/// by the classifier (issue #2551).
#[test]
fn test_filter_command_runners_are_read_by_the_classifier() {
    use super::classifier::{DIRECT_RUNNERS, RESHELL_COMMANDS};
    let missing: Vec<&str> = crate::filter::COMMAND_RUNNERS
        .iter()
        .copied()
        .filter(|program| !RESHELL_COMMANDS.contains(program) && !DIRECT_RUNNERS.contains(program))
        .collect();
    assert!(
        missing.is_empty(),
        "not read by the classifier: {missing:?}"
    );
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
