/// The line holds only the fixed script and octal digits; `/bin/sh`
/// decodes the exact bytes, including trailing newlines and an empty one.
#[cfg(unix)]
#[test]
fn test_sh_command_with_data_args_delivers_exact_bytes() {
    let args = ["a'b!c$d`e f\n\\", "-rf", "\n\n", "caf\u{e9}", ""];
    let line = sh_command_with_data_args("printf '%s\\0' \"$@\"", &args);
    assert!(!line.contains("rf") && !line.contains("caf"), "{line}");
    let out = std::process::Command::new("sh")
        .args(["-c", &line])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let got: Vec<String> = String::from_utf8(out.stdout)
        .unwrap()
        .split_terminator('\0')
        .map(str::to_string)
        .collect();
    assert_eq!(got, args);
}

/// A path near `PATH_MAX` decodes in linear time (it used to take minutes),
/// the helper has no name a shell predefines (mksh aliases `r`), and
/// `LC_ALL=C` is set before the first command substitution.
#[test]
fn test_sh_command_with_data_args_decodes_long_args_quickly() {
    let long = format!("/{}\n", "a".repeat(4094));
    let line = sh_command_with_data_args("printf '%s' \"$1\"", &[long.as_str()]);
    assert!(!line.contains("r()") && !line.contains("d()"), "{line}");
    // The byte-wise cut must be in force before the first command
    // substitution; otherwise a double-byte locale reads the appended `x` as
    // a trail byte and strips a different tail. The behaviour is checked under
    // zsh, ksh93 and bash in the test below; for the other shells (dash, mksh,
    // busybox, …) this order check is the only guard.
    let c_pos = line.find("LC_ALL=C; export LC_ALL").expect(&line);
    assert!(c_pos < line.find("$(").unwrap(), "{line}");
    let rest = line.strip_prefix("/bin/sh -c ").unwrap();
    for shell in ["sh", "dash", "bash", "mksh", "busybox sh"] {
        // Probe only the executable: `command -v busybox sh` would also
        // succeed when only `sh` exists.
        let exe = shell.split(' ').next().unwrap();
        let start = std::time::Instant::now();
        // Probe only the executable: `command -v busybox sh` has two operands
        // and succeeds on macOS because `sh` exists, even without busybox.
        let exe = shell.split(' ').next().unwrap();
        let Ok(out) = std::process::Command::new("/bin/sh")
            .args([
                "-c",
                &format!("command -v {exe} >/dev/null || exit 99; {shell} -c {rest}"),
            ])
            .env("LC_ALL", "C.UTF-8")
            .output()
        else {
            continue;
        };
        if out.status.code() == Some(99) {
            continue; // shell not installed
        }
        assert!(out.status.success(), "{shell}: {out:?}");
        assert_eq!(out.stdout, long.as_bytes(), "{shell}");
        assert!(
            start.elapsed() < std::time::Duration::from_secs(20),
            "{shell}"
        );
    }
}
use super::*;

/// Issue #1208: the command built for the password path is rated red and
/// detected as an `sftp-server` start by the risk checks.
#[test]
fn password_command_is_rated_red_by_risk_checks() {
    use crate::risk::{
        sftp_server_invocation_reason, CommandCheckFinding, RiskLevel, RuleBasedRiskClassifier,
    };
    let marker = new_sudo_prompt_marker();
    for user in ["root", "www-data"] {
        let cmd =
            elevated_sftp_password_command("/usr/lib/openssh/sftp-server", user, &marker, true)
                .unwrap();
        assert_eq!(
            RuleBasedRiskClassifier.classify(&cmd).server_risk,
            RiskLevel::Red,
            "{cmd}"
        );
        assert!(
            matches!(
                sftp_server_invocation_reason(&cmd),
                Some(CommandCheckFinding::Match(_))
            ),
            "{cmd}"
        );
    }
}

#[test]
fn password_command_and_marker_shape() {
    let marker = new_sudo_prompt_marker();
    assert!(is_valid_sudo_prompt_marker(&marker), "{marker}");
    assert_eq!(marker.len(), "smart-ssh-sudo-".len() + 16 + 1);
    assert_ne!(marker, new_sudo_prompt_marker());
    let cmd =
        elevated_sftp_password_command("/usr/lib/openssh/sftp-server", "root", &marker, false)
            .unwrap();
    assert_eq!(
        cmd,
        format!("sudo -S -k -p '{marker}' /usr/lib/openssh/sftp-server")
    );
    let cmd =
        elevated_sftp_password_command("/usr/lib/openssh/sftp-server", "www-data", &marker, false)
            .unwrap();
    assert!(
        cmd.contains(&format!("-p '{marker}' -u www-data /usr")),
        "{cmd}"
    );
}

#[test]
fn password_command_rejects_unsafe_markers() {
    for bad in [
        "",
        "x:",
        "smart-ssh-sudo-a b:",
        "smart-ssh-sudo-%u:",
        "smart-ssh-sudo-a';id:",
    ] {
        assert_eq!(
            elevated_sftp_password_command("/usr/lib/openssh/sftp-server", "root", bad, false),
            Err(ElevationInputError::InvalidMarker),
            "{bad}"
        );
    }
}

/// Pins the exact bytes of the single shared quoting function.
#[test]
fn shell_single_quote_exact_output() {
    for (input, want) in [
        ("", "''"),
        ("plain", "'plain'"),
        ("it's", r"'it'\''s'"),
        ("'", r"''\'''"),
        (r"a\b", r"'a'\\'b'"),
        (r"x\'y", r"'x'\\''\''y'"),
        ("a!b", r"'a'\!'b'"),
        ("a\nb", "'a\nb'"),
        ("äö日本", "'äö日本'"),
    ] {
        assert_eq!(shell_single_quote(input), want);
    }
}

fn out(exit: i32, stdout: &str, stderr: &str) -> CommandOutput {
    CommandOutput {
        stdout: stdout.as_bytes().to_vec(),
        stderr: stderr.as_bytes().to_vec(),
        exit_code: Some(exit),
        truncated: false,
    }
}

#[test]
fn test_elevated_command_uses_sudo_non_interactive() {
    assert_eq!(
        elevated_sftp_command("/usr/lib/openssh/sftp-server", "root", false).unwrap(),
        "sudo -n /usr/lib/openssh/sftp-server"
    );
    assert_eq!(
        elevated_sftp_command("/usr/lib/openssh/sftp-server", "www-data", false).unwrap(),
        "sudo -n -u www-data /usr/lib/openssh/sftp-server"
    );
}

#[test]
fn test_sudo_check_command_lists_exactly_this_path() {
    assert_eq!(
        sudo_check_command("/usr/libexec/openssh/sftp-server", "root", false).unwrap(),
        "env LC_ALL=C sudo -n -l /usr/libexec/openssh/sftp-server"
    );
    assert_eq!(
        sudo_check_command("/usr/libexec/openssh/sftp-server", "www-data", true).unwrap(),
        "env LC_ALL=C sudo -n -u www-data -l /usr/libexec/openssh/sftp-server -l INFO -f AUTHPRIV"
    );
}

#[test]
fn test_logging_commands_append_fixed_arguments() {
    assert_eq!(
        elevated_sftp_command("/usr/lib/openssh/sftp-server", "www-data", true).unwrap(),
        "sudo -n -u www-data /usr/lib/openssh/sftp-server -l INFO -f AUTHPRIV"
    );
    let marker = new_sudo_prompt_marker();
    assert_eq!(
        elevated_sftp_password_command("/usr/lib/openssh/sftp-server", "root", &marker, true)
            .unwrap(),
        format!("sudo -S -k -p '{marker}' /usr/lib/openssh/sftp-server -l INFO -f AUTHPRIV")
    );
}

#[test]
fn test_unsafe_path_or_user_is_rejected_not_escaped() {
    for bad in [
        "sftp-server",
        "/usr/lib/sftp-server; rm -rf /",
        "/usr/lib/$(id)",
        "/usr/lib/../../bin/sh",
        "/usr/lib/sftp server",
        "/usr/lib/sftp-server\n",
    ] {
        assert!(!is_safe_absolute_path(bad), "{bad:?} muss abgelehnt werden");
        assert_eq!(
            elevated_sftp_command(bad, "root", true),
            Err(ElevationInputError::InvalidPath)
        );
    }
    for bad in ["", "Root", "a b", "x;id", "-u", "$(id)", &"a".repeat(33)] {
        assert!(!is_valid_target_user(bad), "{bad:?} muss abgelehnt werden");
        assert_eq!(
            elevated_sftp_command("/usr/lib/openssh/sftp-server", bad, true),
            Err(ElevationInputError::InvalidUser)
        );
    }
}

#[test]
fn test_only_paths_named_sftp_server_are_accepted() {
    assert!(is_plausible_sftp_server_path("/opt/ssh/sftp-server"));
    for bad in [
        "/bin/sh",
        "/bin/bash",
        "/usr/lib/openssh/sftp-server2",
        "/usr/lib/openssh/",
    ] {
        assert!(!is_plausible_sftp_server_path(bad), "{bad}");
        assert_eq!(
            elevated_sftp_command(bad, "root", true),
            Err(ElevationInputError::InvalidPath)
        );
    }
}

#[test]
fn test_sudoers_line_is_tailored_to_login_path_and_user() {
    assert_eq!(
        sudoers_line("stefan", "/usr/lib/openssh/sftp-server", "root").as_deref(),
        Some("stefan ALL=(root) NOPASSWD: /usr/lib/openssh/sftp-server -l INFO -f AUTHPRIV")
    );
    assert_eq!(
        sudoers_line("deploy", "/usr/libexec/sftp-server", "www-data").as_deref(),
        Some("deploy ALL=(www-data) NOPASSWD: /usr/libexec/sftp-server -l INFO -f AUTHPRIV")
    );
    // Sonderzeichen im Login → lieber keine Zeile als eine falsche.
    for login in ["ad\\user", "a b", "x,y", "#1", ""] {
        assert_eq!(
            sudoers_line(login, "/usr/lib/openssh/sftp-server", "root"),
            None
        );
    }
}

#[test]
fn test_probe_command_checks_sshd_config_and_known_paths() {
    let cmd = posix_sftp_server_probe();
    assert!(cmd.contains("/etc/ssh/sshd_config"));
    for path in KNOWN_SFTP_SERVER_PATHS {
        assert!(cmd.contains(path));
    }
    assert!(cmd.contains("-x"));
}

#[test]
fn test_probe_command_runs_under_bin_sh_with_probe_quoted() {
    let cmd = sftp_server_probe_command();
    let rest = cmd.strip_prefix("/bin/sh -c '").expect("prefix");
    assert!(rest.ends_with('\''));
    // Zurück-Entquoten: `'\''` -> `'`.
    let inner = &rest[..rest.len() - 1];
    assert_eq!(inner.replace("'\\''", "'"), posix_sftp_server_probe());
}

#[cfg(unix)]
#[test]
fn test_shell_single_quote_round_trips_through_sh() {
    for s in [
        "plain",
        "it's",
        "'",
        "a$b",
        "x;y",
        "$(id)",
        "`id`",
        "a b\"c\\d",
        "''",
        "",
    ] {
        let out = std::process::Command::new("/bin/sh")
            .args(["-c", &format!("printf %s {}", shell_single_quote(s))])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), s);
    }
}

/// Values that break naive quoting in one of the login shells: `\` and
/// `\'` (fish reads them as escapes inside `'…'`), `!` (csh/tcsh history,
/// also inside `'…'`), and the usual sh metacharacters.
#[cfg(unix)]
const LOGIN_SHELL_CASES: &[&str] = &[
    "plain",
    "/etc/it's here",
    "'",
    "\\",
    "\\'",
    "a\\'b",
    "a\\\\b",
    "x\\';touch /tmp/smart-ssh-quote-escape;echo '",
    "/srv/a'\\''b",
    "$(id)",
    "`id`",
    "a$b",
    "!x",
    "a!#b",
    "!!",
    "a b\"c",
    "''",
    "",
];

/// Login shells installed here (fish and tcsh are optional).
#[cfg(unix)]
fn installed_login_shells() -> Vec<&'static str> {
    ["sh", "bash", "zsh", "dash", "csh", "tcsh", "fish"]
        .into_iter()
        .filter(|shell| {
            std::process::Command::new(shell)
                .args(["-c", "true"])
                .output()
                .is_ok_and(|o| o.status.success())
        })
        .collect()
}

/// The text a command line reaches the login shell as, run there exactly
/// like the SSH exec channel does (`<shell> -c <line>`): stdout.
#[cfg(unix)]
fn run_in_login_shell(shell: &str, line: &str) -> String {
    let out = std::process::Command::new(shell)
        .args(["-c", line])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// The quoting reads back the same in every installed login shell, also
/// nested under `/bin/sh -c` as the privileged commands use it.
#[cfg(unix)]
#[test]
fn test_shell_single_quote_round_trips_through_every_login_shell() {
    let shells = installed_login_shells();
    assert!(shells.contains(&"sh"));
    for shell in shells {
        for s in LOGIN_SHELL_CASES {
            let direct = format!("printf %s {}", shell_single_quote(s));
            assert_eq!(
                run_in_login_shell(shell, &direct),
                *s,
                "{shell} direct {s:?}"
            );
            let nested = format!("/bin/sh -c {}", shell_single_quote(&direct));
            assert_eq!(
                run_in_login_shell(shell, &nested),
                *s,
                "{shell} nested {s:?}"
            );
        }
    }
}

#[cfg(unix)]
#[test]
fn test_probe_command_under_real_sh_prints_sshd_config_path() {
    use std::os::unix::fs::PermissionsExt;
    // Der Probe liest /etc/ssh/sshd_config; ist dort kein absoluter,
    // ausführbarer Subsystem-Pfad, würde das Ergebnis vom Host abhängen.
    // Deshalb: Probe-Text mit ersetztem Config-Pfad durch dieselbe
    // Quoting-Funktion und echte `/bin/sh`.
    let dir = std::env::temp_dir().join(format!("probe-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let fake = dir.join("sftp-server");
    std::fs::write(&fake, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let conf = dir.join("sshd_config");
    std::fs::write(&conf, format!("Subsystem sftp {}\n", fake.display())).unwrap();

    let probe =
        posix_sftp_server_probe().replace("/etc/ssh/sshd_config", &conf.display().to_string());
    let cmd = format!("/bin/sh -c {}", shell_single_quote(&probe));
    let out = std::process::Command::new("/bin/sh")
        .args(["-c", &cmd])
        .output()
        .unwrap();
    std::fs::remove_dir_all(&dir).ok();
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        fake.display().to_string()
    );
}

#[test]
fn test_parse_probe_accepts_safe_path_and_rejects_everything_else() {
    assert_eq!(
        parse_sftp_server_probe(&out(0, "/usr/lib/openssh/sftp-server\n", "")),
        Some("/usr/lib/openssh/sftp-server".to_string())
    );
    assert_eq!(parse_sftp_server_probe(&out(3, "", "")), None);
    assert_eq!(parse_sftp_server_probe(&out(0, "", "")), None);
    // `internal-sftp` aus sshd_config ist kein ausführbarer Pfad — die
    // Probe würde es gar nicht ausgeben, aber auch eine manipulierte
    // Ausgabe darf nie ungeprüft in ein sudo-Kommando.
    assert_eq!(
        parse_sftp_server_probe(&out(0, "internal-sftp\n", "")),
        None
    );
    assert_eq!(
        parse_sftp_server_probe(&out(0, "/tmp/x; reboot\n", "")),
        None
    );
}

#[test]
fn test_classify_sudo_check_recognises_each_failure() {
    assert_eq!(
        classify_sudo_check(&out(0, "/usr/lib/openssh/sftp-server\n", "")),
        SudoCheck::Allowed
    );
    assert_eq!(
        classify_sudo_check(&out(1, "", "sudo: a password is required\n")),
        SudoCheck::PasswordRequired
    );
    assert_eq!(
        classify_sudo_check(&out(
            1,
            "",
            "sudo: sorry, you must have a tty to run sudo\n"
        )),
        SudoCheck::RequireTty
    );
    assert_eq!(
        classify_sudo_check(&out(127, "", "sh: 1: sudo: not found\n")),
        SudoCheck::SudoMissing
    );
    assert_eq!(
        classify_sudo_check(&out(
            1,
            "",
            "Sorry, user stefan is not allowed to execute '/usr/lib/openssh/sftp-server' as root.\n"
        )),
        SudoCheck::NotAllowed
    );
    assert_eq!(classify_sudo_check(&out(1, "", "")), SudoCheck::NotAllowed);
    assert_eq!(
        classify_sudo_check(&out(1, "", "sudo: unable to resolve host\n")),
        SudoCheck::Failed("sudo: unable to resolve host".to_string())
    );
}

const SAFETY_PATH: &str = "/usr/lib/openssh/sftp-server";

#[test]
fn test_safety_parser_reports_safe_tree() {
    assert_eq!(
        parse_sftp_server_safety_probe(&out(0, "SAFE\n", ""), SAFETY_PATH),
        SftpServerSafety::Safe
    );
}

#[test]
fn test_safety_parser_reports_each_unsafe_entry_with_its_path() {
    // Datei nicht root-eigen / gruppen- / welt-beschreibbar und
    // welt-beschreibbares Elternverzeichnis: die Probe nennt den Eintrag.
    for entry in [
        "/usr/lib/openssh/sftp-server",
        "/usr/lib/openssh",
        "/usr",
        "/",
    ] {
        assert_eq!(
            parse_sftp_server_safety_probe(&out(0, &format!("UNSAFE {entry}\n"), ""), SAFETY_PATH),
            SftpServerSafety::Unsafe {
                path: entry.to_string()
            }
        );
    }
}

#[test]
fn test_safety_parser_reports_symlink_target_path() {
    assert_eq!(
        parse_sftp_server_safety_probe(
            &out(0, "UNSAFE /opt/real/sftp-server\n", ""),
            "/usr/lib/openssh/sftp-server"
        ),
        SftpServerSafety::Unsafe {
            path: "/opt/real/sftp-server".to_string()
        }
    );
}

#[test]
fn test_safety_parser_treats_every_unsafe_report_as_unsafe_entry() {
    // Ein unbrauchbarer Pfad ist trotzdem ein unsicherer Eintrag, kein
    // gescheiterter Check; verschiedene Meldungen bleiben verschieden.
    let cases = [
        ("UNSAFE /tmp/x; reboot\n", "/tmp/x; reboot"),
        ("UNSAFE relative\n", "relative"),
        ("UNSAFE\n", ""),
        ("SAFE\nUNSAFE /usr\n", "/usr"),
        ("UNSAFE /a\u{202e}b\n", "/a\\u{202e}b"),
    ];
    let mut seen = Vec::new();
    for (stdout, want) in cases {
        let got = parse_sftp_server_safety_probe(&out(0, stdout, ""), SAFETY_PATH);
        assert_eq!(
            got,
            SftpServerSafety::Unsafe {
                path: want.to_string()
            },
            "{stdout:?}"
        );
        assert!(!seen.contains(&got));
        seen.push(got);
    }
}

#[test]
fn test_safety_parser_fails_closed_on_garbage_and_failure() {
    let fallback = SftpServerSafety::CheckFailed {
        path: SAFETY_PATH.to_string(),
    };
    for o in [
        out(0, "", ""),
        out(0, "garbage\n", ""),
        out(0, "SAFE\nSAFE\n", ""),
        out(0, "SAFE extra\n", ""),
        out(4, "", "find: no such file"),
        out(1, "SAFE\n", ""),
        CommandOutput {
            stdout: b"SAFE\n".to_vec(),
            stderr: Vec::new(),
            exit_code: None,
            truncated: false,
        },
    ] {
        assert_eq!(
            parse_sftp_server_safety_probe(&o, SAFETY_PATH),
            fallback,
            "{o:?}"
        );
    }
}

#[test]
fn test_safety_probe_command_validates_path_and_wraps_in_sh() {
    assert_eq!(sftp_server_safety_probe_command("/bin/sh"), None);
    assert_eq!(sftp_server_safety_probe_command("/x; id/sftp-server"), None);
    let cmd = sftp_server_safety_probe_command(SAFETY_PATH).unwrap();
    assert!(cmd.starts_with("/bin/sh -c '"));
    assert!(cmd.contains("-prune"));
    assert!(!cmd.contains("sudo"));
    assert!(!cmd.contains("stat -c"));
}

/// Führt die Probe unter `/bin/sh` aus. „Gehört root“ gilt hier für den
/// aktuellen Nutzer, und der Aufstieg endet am (nicht geprüften)
/// Testverzeichnis: `/tmp` und Co. sind nie root-eigen und sicher.
#[cfg(unix)]
fn run_probe(path: &std::path::Path, stop: &std::path::Path) -> (Option<i32>, String) {
    use std::os::unix::fs::MetadataExt;
    let uid = std::fs::metadata(path.ancestors().find(|a| a.parent() == Some(stop)).unwrap())
        .unwrap()
        .uid()
        .to_string();
    let script = safety_probe_script(
        &path.display().to_string(),
        &uid,
        Some(&stop.display().to_string()),
    );
    let o = std::process::Command::new("/bin/sh")
        .args(["-c", &script])
        .output()
        .unwrap();
    (
        o.status.code(),
        String::from_utf8_lossy(&o.stdout).trim().to_string(),
    )
}

#[cfg(unix)]
fn mode(p: &std::path::Path, m: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
}

#[cfg(unix)]
struct Tree(std::path::PathBuf);
#[cfg(unix)]
impl Tree {
    fn new(name: &str) -> Self {
        let d = std::env::temp_dir().join(format!("safety-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(&d).unwrap();
        mode(&d, 0o755);
        Tree(std::fs::canonicalize(&d).unwrap())
    }
    fn dir(&self, rel: &str) -> std::path::PathBuf {
        let d = self.0.join(rel);
        std::fs::create_dir_all(&d).unwrap();
        mode(&d, 0o755);
        d
    }
    fn bin(&self, rel: &str) -> std::path::PathBuf {
        let f = self.0.join(rel);
        std::fs::write(&f, "#!/bin/sh\n").unwrap();
        mode(&f, 0o755);
        f
    }
}
#[cfg(unix)]
impl Drop for Tree {
    fn drop(&mut self) {
        // Schreibrechte zurück, damit das Aufräumen nie hängen bleibt.
        std::fs::remove_dir_all(&self.0).ok();
    }
}

#[cfg(unix)]
fn unsafe_at(p: &std::path::Path) -> (Option<i32>, String) {
    (Some(0), format!("UNSAFE {}", p.display()))
}

#[cfg(unix)]
#[test]
fn test_safety_probe_real_sh_plain_tree_safe_and_writable_file_unsafe() {
    let t = Tree::new("plain");
    let real = t.dir("real");
    let bin = t.bin("real/sftp-server");
    let stop = t.0.parent().unwrap().to_path_buf();
    assert_eq!(run_probe(&bin, &stop), (Some(0), "SAFE".to_string()));
    mode(&bin, 0o757);
    assert_eq!(run_probe(&bin, &stop), unsafe_at(&bin));
    mode(&bin, 0o755);
    mode(&real, 0o775);
    assert_eq!(run_probe(&bin, &stop), unsafe_at(&real));
    // Fehlende Datei: Exit != 0 (fail closed durch den Parser).
    assert_ne!(
        run_probe(&real.join("missing/sftp-server"), &stop).0,
        Some(0)
    );
}

#[cfg(unix)]
#[test]
fn test_safety_probe_real_sh_link_in_writable_dir_is_unsafe_with_link_path() {
    let t = Tree::new("linkdir");
    let bin = t.bin("sftp-server-real");
    let ld = t.dir("links");
    let link = ld.join("sftp-server");
    std::os::unix::fs::symlink(&bin, &link).unwrap();
    let stop = t.0.parent().unwrap().to_path_buf();
    assert_eq!(run_probe(&link, &stop), (Some(0), "SAFE".to_string()));
    mode(&ld, 0o777);
    // Das Ziel ist sicher; gemeldet wird das Verzeichnis des Links.
    assert_eq!(run_probe(&link, &stop), unsafe_at(&ld));
    mode(&ld, 0o770);
    assert_eq!(run_probe(&link, &stop), unsafe_at(&ld));
}

#[cfg(unix)]
#[test]
fn test_safety_probe_real_sh_link_owned_by_other_user_is_unsafe() {
    let t = Tree::new("owner");
    let bin = t.bin("real");
    let link = t.0.join("sftp-server");
    std::os::unix::fs::symlink(&bin, &link).unwrap();
    // Gegenprobe: „root“ ist hier eine fremde UID → der Link selbst
    // fällt vor Ziel und Eltern auf.
    use std::os::unix::fs::MetadataExt;
    let other = (std::fs::metadata(&bin).unwrap().uid() + 1).to_string();
    let script = safety_probe_script(
        &link.display().to_string(),
        &other,
        Some(&t.0.parent().unwrap().display().to_string()),
    );
    let o = std::process::Command::new("/bin/sh")
        .args(["-c", &script])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&o.stdout).trim(),
        format!("UNSAFE {}", link.display())
    );
}

#[cfg(unix)]
#[test]
fn test_safety_probe_real_sh_chain_flags_only_intermediate_link_dir() {
    let t = Tree::new("chain");
    let bin = t.bin("target");
    let d1 = t.dir("a");
    let d2 = t.dir("b");
    let d3 = t.dir("c");
    // c/l3 -> ../target ; b/l2 -> ../c/l3 (relativ) ; a/l1 -> b/l2 (relativ)
    std::os::unix::fs::symlink("../target", d3.join("l3")).unwrap();
    std::os::unix::fs::symlink("../c/l3", d2.join("l2")).unwrap();
    std::os::unix::fs::symlink("../b/l2", d1.join("l1")).unwrap();
    let _ = bin;
    let stop = t.0.parent().unwrap().to_path_buf();
    let entry = d1.join("l1");
    assert_eq!(run_probe(&entry, &stop), (Some(0), "SAFE".to_string()));
    mode(&d2, 0o757);
    assert_eq!(run_probe(&entry, &stop), unsafe_at(&d2));
    mode(&d2, 0o755);
    mode(&d3, 0o775);
    assert_eq!(run_probe(&entry, &stop), unsafe_at(&d3));
    mode(&d3, 0o755);
    // Verzeichnis-Symlink als Pfad-Komponente zählt ebenfalls.
    let dl = t.0.join("dirlink");
    std::os::unix::fs::symlink(&d1, &dl).unwrap();
    assert_eq!(
        run_probe(&dl.join("l1"), &stop),
        (Some(0), "SAFE".to_string())
    );
    mode(&t.0, 0o777);
    // Das Verzeichnis, das den Link enthält, ist jetzt beschreibbar.
    assert_eq!(run_probe(&dl.join("l1"), &stop), unsafe_at(&t.0));
}

#[cfg(unix)]
#[test]
fn test_safety_probe_real_sh_loops_and_depth_limit_fail_closed() {
    let t = Tree::new("loop");
    let stop = t.0.parent().unwrap().to_path_buf();
    let (a, b) = (t.0.join("a"), t.0.join("b"));
    std::os::unix::fs::symlink(&b, &a).unwrap();
    std::os::unix::fs::symlink(&a, &b).unwrap();
    assert_eq!(run_probe(&a, &stop).0, Some(4));
    // 21 Links hintereinander überschreiten die Grenze, 20 nicht.
    let bin = t.bin("target");
    let mut prev = bin;
    for i in 0..21 {
        let l = t.0.join(format!("l{i}"));
        std::os::unix::fs::symlink(&prev, &l).unwrap();
        if i == 19 {
            assert_eq!(run_probe(&l, &stop), (Some(0), "SAFE".to_string()));
        }
        prev = l;
    }
    assert_eq!(run_probe(&prev, &stop).0, Some(4));
}

#[cfg(unix)]
#[test]
fn test_safety_probe_production_script_flags_non_root_tree() {
    // Produktiv gilt „gehört root“ wörtlich; ein Test-Nutzer ist nie root.
    if std::env::var("USER").as_deref() == Ok("root") {
        return;
    }
    let t = Tree::new("prod");
    let bin = t.bin("sftp-server");
    let script = posix_sftp_server_safety_probe(&bin.display().to_string());
    let o = std::process::Command::new("/bin/sh")
        .args(["-c", &script])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&o.stdout).starts_with("UNSAFE "));
}

/// A double-byte locale (the charset name `BIG5` makes the C library convert
/// with its own tables) reads the `x` the decoder appends as a trail byte
/// when the preceding byte is a lead byte, so a shell that cuts the sentinel
/// per character would keep the `x`. The decoder pins `LC_ALL=C` first. The
/// test generates such a locale in a temp dir (no system locale sources are
/// needed) and runs the decoder under zsh, ksh93 and bash, which honour it.
/// Locally, a shell or locale that is unavailable, or a locale that does not
/// show the old bug (checked against the line without the pin), is skipped
/// with a printed reason. On a Linux CI runner (`CI` set) the test fails when the
/// locale cannot be generated or no shell was exercised, so a runner without
/// the shells cannot pass silently. With `SMART_SSH_REQUIRE_ALL_SHELLS` set
/// (the Ubuntu job), it fails unless every listed shell was exercised.
#[cfg(unix)]
#[test]
fn test_sh_command_with_data_args_is_independent_of_a_double_byte_locale() {
    use std::process::Command;
    // Only the Linux runner is required to have the shells and `localedef`;
    // on macOS a missing one stays a skip.
    let in_linux_ci =
        cfg!(target_os = "linux") && std::env::var_os("CI").is_some_and(|v| !v.is_empty());
    let dir = std::env::temp_dir().join(format!("smart-ssh-locale-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    struct RemoveOnDrop(std::path::PathBuf);
    impl Drop for RemoveOnDrop {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = RemoveOnDrop(dir.clone());
    // Single bytes 0x20..0x7e are ASCII; `0xa4 0x40..0x7e` is one character,
    // which makes the sentinel `x` (0x78) a trail byte after a lead byte.
    let mut charmap = String::from(
        "<code_set_name> BIG5\n<mb_cur_max> 2\n<mb_cur_min> 1\n<escape_char> /\n\
         <comment_char> %\nCHARMAP\n",
    );
    for c in 0x20u32..0x7f {
        charmap.push_str(&format!("<U{c:04X}> /x{c:02x} A\n"));
    }
    for (name, c) in [
        ("<U000A>", "0a"),
        ("<U0009>", "09"),
        ("<form-feed>", "0c"),
        ("<carriage-return>", "0d"),
        ("<vertical-tab>", "0b"),
    ] {
        charmap.push_str(&format!("{name} /x{c} C\n"));
    }
    for (i, t) in (0x40u32..0x7f).enumerate() {
        charmap.push_str(&format!("<U{:04X}> /xa4/x{t:02x} D\n", 0x3000 + i));
    }
    charmap.push_str("END CHARMAP\n");
    std::fs::write(dir.join("charmap"), charmap).unwrap();
    std::fs::write(dir.join("source"), "LC_CTYPE\nEND LC_CTYPE\n").unwrap();
    let built = Command::new("localedef")
        .args(["-c", "-f"])
        .arg(dir.join("charmap"))
        .arg("-i")
        .arg(dir.join("source"))
        .arg(dir.join("dbl"))
        .output();
    if !matches!(&built, Ok(o) if dir.join("dbl/LC_CTYPE").exists() || o.status.success()) {
        assert!(
            !in_linux_ci,
            "CI is set but localedef cannot generate a double-byte locale: {built:?}"
        );
        eprintln!("skipped: localedef cannot generate a double-byte locale");
        return;
    }

    // U+0924 is UTF-8 `e0 a4 a4`: the first two bytes form one character, so
    // the last byte is a lone lead byte right before the sentinel.
    let arg = "\u{924}";
    let line = sh_command_with_data_args("printf '%s' \"$1\"", &[arg]);
    let pinned = line.strip_prefix("/bin/sh -c ").unwrap().to_string();
    let unpinned = pinned.replacen("LC_ALL=C; export LC_ALL; ", "", 1);
    assert_ne!(pinned, unpinned, "{pinned}");
    // `rest` is the quoted script plus its arguments; run it as `<shell> -c`.
    let run = |shell: &str, rest: &str| {
        Command::new("/bin/sh")
            .args(["-c", &format!("{shell} -c {rest}")])
            .env("LOCPATH", &dir)
            .env("LC_ALL", "dbl")
            .output()
    };
    let mut exercised = 0;
    let shells = ["zsh", "ksh93", "bash"];
    for shell in shells {
        // The shell must see the locale: `a 0xa4 x` is two characters there.
        let probe = "v=$(printf 'a\\244x'); echo ${#v}";
        match run(shell, &shell_single_quote(probe)) {
            Ok(o) if o.stdout == b"2\n" => {}
            _ => {
                eprintln!("skipped {shell}: not installed or the generated locale is not used");
                continue;
            }
        }
        // Without the pin the locale changes the result; otherwise the
        // check below would prove nothing for this shell.
        let old = run(shell, &unpinned).unwrap();
        if old.stdout == arg.as_bytes() {
            eprintln!("skipped {shell}: the generated locale does not change the decoding");
            continue;
        }
        let out = run(shell, &pinned).unwrap();
        assert!(out.status.success(), "{shell}: {out:?}");
        assert_eq!(out.stdout, arg.as_bytes(), "{shell}");
        exercised += 1;
    }
    eprintln!("double-byte locale decoder check ran under {exercised} shell(s)");
    assert!(
        !in_linux_ci || exercised > 0,
        "CI is set but no shell was exercised: install zsh, ksh93 and bash on the runner"
    );
    // The community workflow installs every listed shell and sets this, so a
    // shell that is missing or ignores the locale fails there instead of
    // leaving a single exercised shell.
    assert!(
        std::env::var_os("SMART_SSH_REQUIRE_ALL_SHELLS").is_none_or(|v| v.is_empty())
            || exercised == shells.len(),
        "SMART_SSH_REQUIRE_ALL_SHELLS is set but only {exercised} of {} shells were exercised",
        shells.len()
    );
}
