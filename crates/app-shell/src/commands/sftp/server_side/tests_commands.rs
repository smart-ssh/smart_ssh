//! Spec 0054, part 3: recursive delete/chown on the elevated channel run on
//! the server; when nothing ran (sudo refused, exit 70/71, exec request refused) the
//! checked SFTP steps take over, after any other failure the operation ends as
//! partly done.
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ssh_manager_core::ssh::mock::MockSftpSession;
use ssh_manager_core::ssh::{CommandOutput, InteractiveShell, PtySize, SshTransport};

use super::*;
use crate::elevated_sftp::ElevatedSftp;

/// Exec command and its stdin.
type Seen = Vec<(String, Vec<u8>)>;

/// Records each exec command and its stdin; answers with `exit_code`.
#[derive(Clone)]
struct Exec {
    seen: Arc<Mutex<Seen>>,
    exit_code: i32,
    /// How long the command runs.
    takes: std::time::Duration,
    /// With split start (issue #328): set when the exec channel is open;
    /// the run then waits for `release`.
    split: Option<Split>,
    /// Set when the run was cancelled through its cancel channel.
    cancelled: Arc<std::sync::atomic::AtomicBool>,
    /// The prompt marker of each `start_exec_with_sudo_password` call (the
    /// only entry point that writes the password after sudo's prompt).
    prompt_markers: Arc<Mutex<Vec<String>>>,
    /// Each `start_exec_elevated` call: whether it carried a sudo password.
    /// The elevated recursive command must start through it (issue #2329).
    elevated_starts: Arc<Mutex<Vec<bool>>>,
    /// The start of the exec channel fails with this error.
    start_error: Option<fn() -> SshError>,
    /// The shell under sudo ran (its start marker is on stdout). `false`:
    /// sudo itself refused and exited before that.
    shell_ran: bool,
    /// The run ended without an exit status (the session went away).
    status_lost: bool,
    /// The output was cut at the output cap.
    truncated: bool,
    /// The running command (or `execute`, without split start) fails with
    /// this error, e.g. a connection lost after the request went out.
    run_error: Option<fn() -> SshError>,
    /// A stop is requested for the session while the exec channel starts.
    stop_on_start: Option<(Arc<crate::file_ops::FileOps>, SessionId)>,
}

#[derive(Clone)]
struct Split {
    started: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
}

struct Running {
    exec: Exec,
    split: Split,
    command: String,
}

#[async_trait]
impl ssh_manager_core::ssh::RunningExec for Running {
    async fn run(
        self: Box<Self>,
        cancel: tokio::sync::oneshot::Receiver<()>,
        _sink: ssh_manager_core::ssh::ExecOutputSink,
    ) -> Result<ssh_manager_core::ssh::ExecOutcome, SshError> {
        self.split.started.notify_one();
        if let Some(error) = self.exec.run_error {
            return Err(error());
        }
        tokio::select! {
            () = self.split.release.notified() => Ok(self.exec.outcome(&self.command)),
            Ok(()) = cancel => {
                self.exec.cancelled.store(true, std::sync::atomic::Ordering::SeqCst);
                let mut outcome = self.exec.outcome(&self.command);
                outcome.cancelled = true;
                outcome.output.exit_code = None;
                Ok(outcome)
            }
        }
    }
}

impl Exec {
    /// What the shell under sudo prints first: the command's own start marker.
    fn stdout(&self, command: &str) -> Vec<u8> {
        const PREFIX: &str = "smart-ssh-started-";
        match command.find(PREFIX) {
            Some(at) if self.shell_ran => {
                format!("{}\n", &command[at..at + PREFIX.len() + 17]).into_bytes()
            }
            _ => Vec::new(),
        }
    }

    fn outcome(&self, command: &str) -> ssh_manager_core::ssh::ExecOutcome {
        ssh_manager_core::ssh::ExecOutcome {
            output: CommandOutput {
                stdout: self.stdout(command),
                stderr: b"sudo: a password is required".to_vec(),
                exit_code: (!self.status_lost).then_some(self.exit_code),
                truncated: self.truncated,
            },
            cancelled: false,
            sudo_password_written: None,
        }
    }
}

#[async_trait]
impl SshTransport for Exec {
    async fn execute(&mut self, command: &str) -> Result<CommandOutput, SshError> {
        self.execute_with_stdin(command, b"").await
    }
    async fn execute_with_stdin(
        &mut self,
        command: &str,
        stdin: &[u8],
    ) -> Result<CommandOutput, SshError> {
        self.seen
            .lock()
            .unwrap()
            .push((command.to_string(), stdin.to_vec()));
        tokio::time::sleep(self.takes).await;
        if let Some(error) = self.run_error {
            return Err(error());
        }
        Ok(CommandOutput {
            stdout: self.stdout(command),
            stderr: b"sudo: a password is required".to_vec(),
            exit_code: (!self.status_lost).then_some(self.exit_code),
            truncated: self.truncated,
        })
    }
    async fn start_exec(
        &mut self,
        command: &str,
        stdin: Option<&[u8]>,
    ) -> Result<Option<Box<dyn ssh_manager_core::ssh::RunningExec>>, SshError> {
        if let Some((ops, session_id)) = &self.stop_on_start {
            ops.stop_elevated(*session_id, crate::file_ops::StopReason::Stopped);
        }
        if let Some(error) = self.start_error {
            return Err(error());
        }
        let Some(split) = self.split.clone() else {
            return Ok(None);
        };
        self.seen
            .lock()
            .unwrap()
            .push((command.to_string(), stdin.unwrap_or_default().to_vec()));
        Ok(Some(Box::new(Running {
            exec: self.clone(),
            split,
            command: command.to_string(),
        })))
    }
    /// Spec 0018, section 5: records the command and what the transport
    /// writes after sudo's prompt (the stored password plus a newline).
    async fn start_exec_with_sudo_password(
        &mut self,
        command: &str,
        marker: &str,
        password: &secrecy::SecretString,
    ) -> Result<Option<Box<dyn ssh_manager_core::ssh::RunningExec>>, SshError> {
        if let Some((ops, session_id)) = &self.stop_on_start {
            ops.stop_elevated(*session_id, crate::file_ops::StopReason::Stopped);
        }
        if let Some(error) = self.start_error {
            return Err(error());
        }
        let Some(split) = self.split.clone() else {
            return Ok(None);
        };
        self.prompt_markers.lock().unwrap().push(marker.to_string());
        let mut line = secrecy::ExposeSecret::expose_secret(password)
            .as_bytes()
            .to_vec();
        line.push(b'\n');
        self.seen.lock().unwrap().push((command.to_string(), line));
        Ok(Some(Box::new(Running {
            exec: self.clone(),
            split,
            command: command.to_string(),
        })))
    }
    async fn start_exec_elevated(
        &mut self,
        command: &str,
        sudo: Option<(&str, &secrecy::SecretString)>,
    ) -> Result<Option<Box<dyn ssh_manager_core::ssh::RunningExec>>, SshError> {
        self.elevated_starts.lock().unwrap().push(sudo.is_some());
        match sudo {
            Some((marker, password)) => {
                self.start_exec_with_sudo_password(command, marker, password)
                    .await
            }
            None => self.start_exec(command, None).await,
        }
    }
    async fn open_shell(&mut self, _size: PtySize) -> Result<Box<dyn InteractiveShell>, SshError> {
        unreachable!()
    }
    async fn disconnect(&mut self) -> Result<(), SshError> {
        Ok(())
    }
}

struct Fixture {
    session: Session,
    registry: ElevatedSftpRegistry,
    session_id: SessionId,
    exec: Exec,
    elevated: MockSftpSession,
}

fn elevated_sftp(sudo_auth: SudoAuth, sftp: &MockSftpSession) -> ElevatedSftp {
    ElevatedSftp {
        target_user: "root".to_string(),
        sudo_auth,
        server_logging: false,
        sftp: Box::new(sftp.clone()),
    }
}

fn fixture(exit_code: i32, sudo_auth: SudoAuth) -> Fixture {
    let exec = Exec {
        seen: Arc::default(),
        exit_code,
        takes: std::time::Duration::ZERO,
        split: None,
        cancelled: Arc::default(),
        prompt_markers: Arc::default(),
        elevated_starts: Arc::default(),
        start_error: None,
        shell_ran: true,
        status_lost: false,
        truncated: false,
        run_error: None,
        stop_on_start: None,
    };
    let mut session = app_logic::test_support::session_with_transport(Box::new(exec.clone()));
    session.set_sudo_password_for_tests(Some(secrecy::SecretString::from("hunter2".to_string())));
    let elevated = MockSftpSession::new()
        .with_file("/t", "x")
        .with_real_path(".", "/home/u");
    let registry = ElevatedSftpRegistry::default();
    let session_id = SessionId::new_v4();
    registry.insert_for_tests(session_id, elevated_sftp(sudo_auth, &elevated));
    Fixture {
        session,
        registry,
        session_id,
        exec,
        elevated,
    }
}

impl Fixture {
    fn channel(&self) -> BrowserChannel {
        BrowserChannel::for_tests(&self.registry, self.session_id, Some("root".to_string()))
    }
    fn commands(&self) -> Seen {
        self.exec.seen.lock().unwrap().clone()
    }
    /// Registers a new password-less elevated channel over the given file
    /// system.
    fn use_elevated(&mut self, elevated: MockSftpSession) {
        self.registry.insert_for_tests(
            self.session_id,
            elevated_sftp(SudoAuth::Nopasswd, &elevated),
        );
        self.elevated = elevated;
    }
}

#[tokio::test]
async fn test_elevated_delete_and_chown_run_as_one_command_on_the_server() {
    let f = fixture(0, SudoAuth::Nopasswd);
    delete_impl(&f.session, &f.channel(), "/t").await.unwrap();
    // Started through the elevated entry point (issue #2329: its stricter
    // refusal and channel-close rules apply only there), without a password.
    assert_eq!(*f.exec.elevated_starts.lock().unwrap(), [false]);
    let count = chown_impl(&f.session, &f.channel(), "/t", Some("0"), Some("5"), true)
        .await
        .unwrap();
    assert_eq!(count, 0, "no count from the server");
    let commands: Vec<String> = f.commands().into_iter().map(|(c, _)| c).collect();
    assert_eq!(commands.len(), 2, "{commands:?}");
    assert!(
        commands[0].contains("sudo -n -u root -- /bin/sh -c ") && commands[0].contains("rm -rf --"),
        "{}",
        commands[0]
    );
    assert!(
        commands[1].contains(r#"chown -R -P -h -- "$o""#) && commands[1].contains("+0:+5"),
        "{}",
        commands[1]
    );
    assert!(f.elevated.file_content("/t").is_some(), "SFTP untouched");
    assert!(
        !f.elevated
            .calls()
            .iter()
            .any(|c| c.starts_with("remove") || c.starts_with("set_")),
        "{:?}",
        f.elevated.calls()
    );
}

/// A relative selection (`./name`, `name`) is made absolute
/// once: the server command works on the absolute path for delete, chmod and
/// chown, instead of the operation ending in the checked steps.
#[tokio::test]
async fn test_a_relative_selection_runs_on_the_server_as_an_absolute_path() {
    let f = fixture(0, SudoAuth::Nopasswd);
    let channel = f.channel();
    delete_impl(&f.session, &channel, "./t").await.unwrap();
    chmod_impl(&f.session, &channel, "./t", 0o700, true, false)
        .await
        .unwrap();
    chown_impl(&f.session, &channel, "t", Some("0"), None, true)
        .await
        .unwrap();
    let commands: Vec<String> = f.commands().into_iter().map(|(c, _)| c).collect();
    assert_eq!(commands.len(), 3, "{commands:?}");
    // Delete enters the parent and removes the entry by its name there.
    for command in &commands {
        assert!(command.contains("/home/u"), "{command}");
    }
    assert!(commands[2].contains("/home/u/t"), "{}", commands[2]);
}

/// Issue #2013: the default home view sends relative paths. A recursive delete
/// of a folder there is one server command on the absolute path, started
/// through the split exec, with no SFTP change.
#[tokio::test]
async fn test_a_recursive_delete_in_the_home_view_runs_as_one_server_command() {
    for selected in ["./d", "d"] {
        let mut f = fixture(0, SudoAuth::Nopasswd);
        finishing_split(&mut f);
        delete_impl(&f.session, &f.channel(), selected)
            .await
            .unwrap();
        let commands = f.commands();
        assert_eq!(commands.len(), 1, "{selected}: {commands:?}");
        let command = &commands[0].0;
        assert!(command.contains("rm -rf --"), "{command}");
        assert!(command.contains("/home/u"), "{command}");
        // The removed name is the selected one.
        assert!(command.contains(&quoted_twice("; n='d';")), "{command}");
        assert_eq!(*f.exec.elevated_starts.lock().unwrap(), [false]);
        assert_no_sftp_change(&f);
    }
}

/// Issue #2013: the home folder cannot be resolved (no answer, or an answer
/// that is not absolute): delete, chmod and chown end without changes, with
/// neither a server command nor the checked steps.
#[tokio::test]
async fn test_an_unresolved_home_folder_ends_the_action_without_changes() {
    for answer in [None, Some("home/u")] {
        let mut f = fixture(0, SudoAuth::Nopasswd);
        let mut elevated = MockSftpSession::new().with_file("/t", "x");
        if let Some(answer) = answer {
            elevated = elevated.with_real_path(".", answer);
        }
        f.use_elevated(elevated);
        let channel = f.channel();
        let errors = [
            delete_impl(&f.session, &channel, "./t").await.unwrap_err(),
            chmod_impl(&f.session, &channel, "./t", 0o700, true, false)
                .await
                .unwrap_err(),
            chown_impl(&f.session, &channel, "./t", Some("0"), None, true)
                .await
                .unwrap_err(),
        ];
        for err in errors {
            assert_eq!(
                err.code,
                Some("SSH_SFTP_TREE_CHANGED"),
                "{answer:?}: {err:?}"
            );
        }
        assert!(f.commands().is_empty(), "{answer:?}: {:?}", f.commands());
        assert_no_sftp_change(&f);
    }
}

/// Issue #2013: a link in the home path. The server answers the lookup with
/// the link's target, so the server command is built from the target; the
/// error of a refused run still names the path as selected.
#[tokio::test]
async fn test_a_link_in_the_home_path_builds_the_server_command_from_the_target() {
    use app_logic::sftp_ops::server_side::EXIT_PATH_CHANGED;
    for exit_code in [0, EXIT_PATH_CHANGED] {
        let mut f = fixture(exit_code, SudoAuth::Nopasswd);
        // Models only the answer for `.` of a home `/home/u` that links to
        // `/data/u`.
        f.use_elevated(
            MockSftpSession::new()
                .with_file("/t", "x")
                .with_real_path(".", "/data/u"),
        );
        finishing_split(&mut f);
        let result = delete_impl(&f.session, &f.channel(), "./d").await;
        if exit_code == 0 {
            result.unwrap();
        } else {
            let err = result.unwrap_err();
            assert_eq!(err.code, Some("SSH_SFTP_TREE_CHANGED"), "{err:?}");
            assert!(err.message.contains("./d"), "{}", err.message);
            assert!(!err.message.contains("/data/u"), "{}", err.message);
        }
        let commands = f.commands();
        assert_eq!(commands.len(), 1, "{commands:?}");
        assert!(commands[0].0.contains("/data/u"), "{}", commands[0].0);
        assert!(!commands[0].0.contains("/home/u"), "{}", commands[0].0);
        assert!(
            commands[0].0.contains(&quoted_twice("; n='d';")),
            "{}",
            commands[0].0
        );
        assert_no_sftp_change(&f);
    }
}

/// `fragment` of the script as it appears inside the two `sh -c` quotings of a
/// server command.
fn quoted_twice(fragment: &str) -> String {
    use ssh_manager_core::ssh::elevated::shell_single_quote;
    let inside = |s: &str| {
        let quoted = shell_single_quote(s);
        quoted[1..quoted.len() - 1].to_string()
    };
    inside(&inside(fragment))
}

/// A split-start transport that finishes at once.
fn finishing_split(f: &mut Fixture) -> Split {
    let split = Split {
        started: Arc::default(),
        release: Arc::default(),
    };
    split.release.notify_one();
    f.exec.split = Some(split.clone());
    f.session = app_logic::test_support::session_with_transport(Box::new(f.exec.clone()));
    f.session
        .set_sudo_password_for_tests(Some(secrecy::SecretString::from("hunter2".to_string())));
    split
}

/// Spec 0018, section 5: the stored password goes to the transport together
/// with sudo's prompt marker (it writes it only after that prompt), the
/// command asks sudo once (`-v`) and the tool never reads stdin.
#[tokio::test]
async fn test_password_channel_feeds_the_password_only_through_sudos_prompt() {
    let mut f = fixture(0, SudoAuth::Password);
    finishing_split(&mut f);
    delete_impl(&f.session, &f.channel(), "/t").await.unwrap();
    let (command, stdin) = f.commands().remove(0);
    assert!(command.contains("sudo -S -p "), "{command}");
    assert!(command.contains(" -v && printf "), "{command}");
    assert!(command.contains("sudo -k; exit \"$s\""), "{command}");
    assert!(!command.contains("hunter2"), "{command}");
    assert_eq!(stdin, b"hunter2\n");
    // Handed over through the prompt-waiting entry point, with the very
    // marker that sudo's `-p` shows; plain stdin (`start_exec`) would feed the
    // password before sudo asks.
    let markers = f.exec.prompt_markers.lock().unwrap().clone();
    assert_eq!(markers.len(), 1, "{markers:?}");
    assert_eq!(*f.exec.elevated_starts.lock().unwrap(), [true]);
    assert!(
        command.contains(&format!("sudo -S -p '\\''{}'\\'' -v", markers[0])),
        "{command}"
    );
    assert!(f.elevated.file_content("/t").is_some(), "SFTP untouched");
}

/// A transport that cannot wait for sudo's prompt never gets the password:
/// nothing is started and the checked steps run.
#[tokio::test]
async fn test_a_transport_without_prompt_wait_never_gets_the_password() {
    let f = fixture(0, SudoAuth::Password);
    delete_impl(&f.session, &f.channel(), "/t").await.unwrap();
    assert!(f.commands().is_empty(), "{:?}", f.commands());
    assert!(f.elevated.file_content("/t").is_none(), "deleted over SFTP");
}

/// Spec 0085: a stop (confirmed dialog) or a revocation while the command
/// runs cancels its exec channel; the operation ends as stopped (revoked:
/// with the message of the inactive elevated mode) and does not continue
/// with the checked steps.
#[tokio::test]
async fn test_stop_and_revocation_cancel_the_running_server_command() {
    for revoke in [false, true] {
        let mut f = fixture(0, SudoAuth::Nopasswd);
        let split = Split {
            started: Arc::default(),
            release: Arc::default(),
        };
        f.exec.split = Some(split.clone());
        f.session = app_logic::test_support::session_with_transport(Box::new(f.exec.clone()));
        let channel = f.channel();
        let delete = delete_impl(&f.session, &channel, "/t");
        let meanwhile = async {
            split.started.notified().await;
            if revoke {
                f.registry.revoke_session(f.session_id);
            } else {
                f.registry
                    .ops()
                    .stop_elevated(f.session_id, crate::file_ops::StopReason::Stopped);
            }
        };
        let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(20), async {
            tokio::join!(delete, meanwhile)
        })
        .await
        .expect("the stop must end the run");
        let err = result.unwrap_err();
        let expected = if revoke {
            "ELEVATED_CHANNEL_INACTIVE"
        } else {
            super::super::transfer::FILE_OPERATION_STOPPED
        };
        assert_eq!(err.code, Some(expected), "revoke {revoke}");
        assert!(
            f.exec.cancelled.load(std::sync::atomic::Ordering::SeqCst),
            "exec channel cancelled"
        );
        assert!(f.elevated.file_content("/t").is_some(), "no SFTP fallback");
    }
}

/// No SFTP call that changes anything ran on the elevated channel.
fn assert_no_sftp_change(f: &Fixture) {
    assert!(f.elevated.file_content("/t").is_some(), "file still there");
    let calls = f.elevated.calls();
    assert!(
        !calls
            .iter()
            .any(|c| c.starts_with("remove") || c.starts_with("set_")),
        "{calls:?}"
    );
}

/// Any exit other than 70/71 of a shell that started may come from a tool
/// that already changed part of the tree: the operation ends as partly done,
/// with no SFTP call.
#[tokio::test]
async fn test_a_failing_server_command_ends_as_partly_done_without_the_checked_steps() {
    let f = fixture(1, SudoAuth::Nopasswd);
    let err = delete_impl(&f.session, &f.channel(), "/t")
        .await
        .unwrap_err();
    assert_eq!(err.code, Some("SSH_SFTP_TREE_CHANGED"), "{}", err.message);
    assert_eq!(f.commands().len(), 1);
    assert_no_sftp_change(&f);
    let err = chown_impl(&f.session, &f.channel(), "/t", Some("0"), Some("5"), true)
        .await
        .unwrap_err();
    assert_eq!(err.code, Some("SSH_SFTP_TREE_CHANGED"), "{}", err.message);
    assert_no_sftp_change(&f);
    let err = chmod_impl(&f.session, &f.channel(), "/t", 0o755, true, false)
        .await
        .unwrap_err();
    assert_eq!(err.code, Some("SSH_SFTP_TREE_CHANGED"), "{}", err.message);
    assert_no_sftp_change(&f);
}

/// sudo itself refused (exit 1 before the shell under it printed its start
/// marker: not allowed, `-n` needs a password, wrong stored password):
/// nothing ran, so the checked steps take over, for all three operations.
#[tokio::test]
async fn test_a_sudo_refusal_falls_back_to_the_checked_steps() {
    let mut f = fixture(1, SudoAuth::Nopasswd);
    f.exec.shell_ran = false;
    f.session = app_logic::test_support::session_with_transport(Box::new(f.exec.clone()));
    chown_impl(&f.session, &f.channel(), "/t", Some("0"), Some("5"), true)
        .await
        .unwrap();
    chmod_impl(&f.session, &f.channel(), "/t", 0o755, true, false)
        .await
        .unwrap();
    assert!(
        f.elevated.calls().iter().any(|c| c.starts_with("set_")),
        "{:?}",
        f.elevated.calls()
    );
    delete_impl(&f.session, &f.channel(), "/t").await.unwrap();
    assert_eq!(f.commands().len(), 3, "each tried the server command once");
    assert!(f.elevated.file_content("/t").is_none(), "deleted over SFTP");
}

/// A folder above the selected entry is not the selected one physically
/// (exit 72): delete, chmod and chown end with the tree-changed error; the
/// checked steps do not run and nothing was changed over SFTP.
#[tokio::test]
async fn test_a_replaced_parent_ends_the_operation_instead_of_falling_back() {
    use app_logic::sftp_ops::server_side::EXIT_PATH_CHANGED;
    let f = fixture(EXIT_PATH_CHANGED, SudoAuth::Nopasswd);
    let channel = f.channel();
    let errors = [
        delete_impl(&f.session, &channel, "/t").await.unwrap_err(),
        chmod_impl(&f.session, &channel, "/t", 0o700, true, false)
            .await
            .unwrap_err(),
        chown_impl(&f.session, &channel, "/t", Some("0"), None, true)
            .await
            .unwrap_err(),
    ];
    for err in errors {
        assert_eq!(err.code, Some("SSH_SFTP_TREE_CHANGED"), "{err:?}");
    }
    assert_eq!(f.commands().len(), 3);
    assert!(f.elevated.file_content("/t").is_some());
    assert!(
        !f.elevated
            .calls()
            .iter()
            .any(|c| c.starts_with("remove") || c.starts_with("set_")),
        "{:?}",
        f.elevated.calls()
    );
}

/// Exits 70 and 71 of the probe and the root check (shell started, tool not
/// reached) also leave the work to the checked steps.
#[tokio::test]
async fn test_a_probe_or_root_check_exit_falls_back_to_the_checked_steps() {
    for code in [70, 71] {
        let f = fixture(code, SudoAuth::Nopasswd);
        chown_impl(&f.session, &f.channel(), "/t", Some("0"), Some("5"), true)
            .await
            .unwrap();
        chmod_impl(&f.session, &f.channel(), "/t", 0o755, true, false)
            .await
            .unwrap();
        assert!(
            f.elevated.calls().iter().any(|c| c.starts_with("set_")),
            "exit {code}: {:?}",
            f.elevated.calls()
        );
        delete_impl(&f.session, &f.channel(), "/t").await.unwrap();
        assert!(f.elevated.file_content("/t").is_none(), "exit {code}");
    }
}

/// The server refused the exec request: nothing ran, the checked steps do.
#[tokio::test]
async fn test_a_refused_exec_request_falls_back_to_the_checked_steps() {
    let mut f = fixture(0, SudoAuth::Nopasswd);
    f.exec.start_error = Some(|| SshError::ExecUnavailable("refused".to_string()));
    f.exec.split = Some(Split {
        started: Arc::default(),
        release: Arc::default(),
    });
    f.session = app_logic::test_support::session_with_transport(Box::new(f.exec.clone()));
    delete_impl(&f.session, &f.channel(), "/t").await.unwrap();
    assert!(f.elevated.file_content("/t").is_none(), "deleted over SFTP");
}

/// The server refused to open the channel (session limit): nothing ran either.
#[tokio::test]
async fn test_a_refused_channel_open_falls_back_to_the_checked_steps() {
    let mut f = fixture(0, SudoAuth::Nopasswd);
    f.exec.start_error = Some(|| SshError::ExecChannelRefused("refused".to_string()));
    f.exec.split = Some(Split {
        started: Arc::default(),
        release: Arc::default(),
    });
    f.session = app_logic::test_support::session_with_transport(Box::new(f.exec.clone()));
    delete_impl(&f.session, &f.channel(), "/t").await.unwrap();
    assert!(f.elevated.file_content("/t").is_none(), "deleted over SFTP");
}

/// No start marker only proves a sudo refusal for a complete result. With no
/// exit status or cut-off output the shell may have run: partly done, no SFTP
/// call.
#[tokio::test]
async fn test_a_missing_start_marker_without_a_complete_result_ends_as_partly_done() {
    for (status_lost, truncated) in [(true, false), (false, true), (true, true)] {
        let mut f = fixture(1, SudoAuth::Nopasswd);
        f.exec.shell_ran = false;
        f.exec.status_lost = status_lost;
        f.exec.truncated = truncated;
        f.session = app_logic::test_support::session_with_transport(Box::new(f.exec.clone()));
        let err = delete_impl(&f.session, &f.channel(), "/t")
            .await
            .unwrap_err();
        assert_eq!(err.code, Some("SSH_SFTP_TREE_CHANGED"), "{}", err.message);
        assert_no_sftp_change(&f);
    }
}

/// The shell could not print its start marker and ended with its own exit
/// code: the missing marker is not a sudo refusal, so the operation ends as
/// partly done and no SFTP call follows (issue #2329).
#[tokio::test]
async fn test_a_failed_marker_print_ends_as_partly_done() {
    let mut f = fixture(
        app_logic::sftp_ops::server_side::EXIT_MARKER_NOT_PRINTED,
        SudoAuth::Nopasswd,
    );
    f.exec.shell_ran = false;
    f.session = app_logic::test_support::session_with_transport(Box::new(f.exec.clone()));
    let err = delete_impl(&f.session, &f.channel(), "/t")
        .await
        .unwrap_err();
    assert_eq!(err.code, Some("SSH_SFTP_TREE_CHANGED"), "{}", err.message);
    assert_no_sftp_change(&f);
}

/// Any other start error may come after the request went out (reply timeout,
/// a closed connection): the command may have run, so the operation ends as
/// partly done and no SFTP call follows.
#[tokio::test]
async fn test_a_start_error_after_the_request_ends_as_partly_done() {
    let errors: [fn() -> SshError; 4] = [
        // A refusal after output (issue #2329) is a channel error.
        || SshError::ChannelError("refused after output".to_string()),
        || SshError::Timeout,
        || SshError::SessionClosed("closed".to_string()),
        || SshError::ConnectionFailed("write failed".to_string()),
    ];
    for error in errors {
        let mut f = fixture(0, SudoAuth::Nopasswd);
        f.exec.start_error = Some(error);
        f.exec.split = Some(Split {
            started: Arc::default(),
            release: Arc::default(),
        });
        f.session = app_logic::test_support::session_with_transport(Box::new(f.exec.clone()));
        let err = delete_impl(&f.session, &f.channel(), "/t")
            .await
            .unwrap_err();
        assert_eq!(err.code, Some("SSH_SFTP_TREE_CHANGED"), "{}", err.message);
        let err = chmod_impl(&f.session, &f.channel(), "/t", 0o755, true, false)
            .await
            .unwrap_err();
        assert_eq!(err.code, Some("SSH_SFTP_TREE_CHANGED"), "{}", err.message);
        assert_no_sftp_change(&f);
    }
}

/// A command lost after it started (the run fails, or `execute` of a
/// transport without split start fails) may have run: partly done, no SFTP
/// call.
#[tokio::test]
async fn test_a_command_lost_after_it_started_ends_as_partly_done() {
    for split in [true, false] {
        let mut f = fixture(0, SudoAuth::Nopasswd);
        f.exec.run_error = Some(|| SshError::SessionClosed("lost".to_string()));
        f.exec.split = split.then(|| Split {
            started: Arc::default(),
            release: Arc::default(),
        });
        f.session = app_logic::test_support::session_with_transport(Box::new(f.exec.clone()));
        let err = delete_impl(&f.session, &f.channel(), "/t")
            .await
            .unwrap_err();
        assert_eq!(err.code, Some("SSH_SFTP_TREE_CHANGED"), "split {split}");
        assert_no_sftp_change(&f);
    }
}

/// A start error that does not prove "nothing ran" ends as stopped, not as
/// partly done, when a stop was requested meanwhile.
#[tokio::test]
async fn test_a_start_error_with_a_stop_requested_ends_as_stopped() {
    let mut f = fixture(0, SudoAuth::Nopasswd);
    f.exec.start_error = Some(|| SshError::Timeout);
    f.exec.stop_on_start = Some((f.registry.ops().clone(), f.session_id));
    f.session = app_logic::test_support::session_with_transport(Box::new(f.exec.clone()));
    let err = delete_impl(&f.session, &f.channel(), "/t")
        .await
        .unwrap_err();
    assert_eq!(
        err.code,
        Some(super::super::transfer::FILE_OPERATION_STOPPED)
    );
    assert_no_sftp_change(&f);
}

#[tokio::test]
async fn test_normal_channel_never_runs_a_server_command() {
    let f = fixture(0, SudoAuth::Nopasswd);
    f.session
        .set_sftp_for_tests(Box::new(MockSftpSession::new().with_file("/t", "x")))
        .await;
    let normal = BrowserChannel::for_tests(&f.registry, f.session_id, None);
    delete_impl(&f.session, &normal, "/t").await.unwrap();
    assert!(f.commands().is_empty());
}

fn entries_events(emitter: &app_logic::events::TestEmitter) -> Vec<serde_json::Value> {
    emitter
        .events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|(_, p)| {
            p.get("progress")
                .filter(|e| e["kind"] == "entries")
                .cloned()
        })
        .map(|mut e| {
            e.as_object_mut().unwrap().remove("kind");
            e
        })
        .collect()
}

/// A command that takes a while gets a row that says it runs on the server
/// (no counts); a quick one gets no row at all.
#[tokio::test(start_paused = true)]
async fn test_a_long_server_command_shows_a_running_row_a_quick_one_none() {
    for (secs, row) in [(0, false), (5, true)] {
        let mut f = fixture(0, SudoAuth::Nopasswd);
        f.exec.takes = std::time::Duration::from_secs(secs);
        f.session = app_logic::test_support::session_with_transport(Box::new(f.exec.clone()));
        let emitter = app_logic::events::TestEmitter::default();
        delete_impl_reporting(
            Some((&emitter, f.session_id)),
            &f.session,
            &f.channel(),
            "/t",
        )
        .await
        .unwrap();
        let entries = entries_events(&emitter);
        if row {
            assert_eq!(
                entries,
                vec![serde_json::json!({"done": 0, "total": null, "onServer": true})]
            );
            assert!(
                emitter.events.lock().unwrap().len() >= 3,
                "started, running, finished"
            );
        } else {
            assert!(emitter.events.lock().unwrap().is_empty(), "no row");
        }
    }
}

/// A recursive chmod runs on the server with the symbolic mode; with
/// special bits (or when they are to be applied) the checked steps run.
#[tokio::test]
async fn test_elevated_chmod_runs_on_the_server_unless_special_bits_are_involved() {
    let f = fixture(0, SudoAuth::Nopasswd);
    let count = chmod_impl(&f.session, &f.channel(), "/t", 0o640, true, false)
        .await
        .unwrap();
    assert_eq!(count, 0, "no count from the server");
    let commands: Vec<String> = f.commands().into_iter().map(|(c, _)| c).collect();
    assert_eq!(commands.len(), 1, "{commands:?}");
    assert!(
        commands[0].contains("chmod -R -- a-x,u=rwX,g=rX,o-rwx"),
        "{}",
        commands[0]
    );

    for (mode, apply_special_bits) in [(0o2750, true), (0o750, true), (0o4755, false)] {
        let f = fixture(0, SudoAuth::Nopasswd);
        chmod_impl(
            &f.session,
            &f.channel(),
            "/t",
            mode,
            true,
            apply_special_bits,
        )
        .await
        .unwrap();
        assert!(f.commands().is_empty(), "{mode:o} {apply_special_bits}");
        assert!(
            f.elevated
                .calls()
                .iter()
                .any(|c| c.starts_with("set_permissions")),
            "{mode:o}: {:?}",
            f.elevated.calls()
        );
    }
}

/// The server command must not hold the transport lock while it runs: a
/// second exec (terminal, probe, another operation) gets the transport.
#[tokio::test]
async fn test_the_server_command_does_not_hold_the_transport_lock_while_it_runs() {
    let mut f = fixture(0, SudoAuth::Nopasswd);
    let split = Split {
        started: Arc::default(),
        release: Arc::default(),
    };
    f.exec.split = Some(split.clone());
    f.session = app_logic::test_support::session_with_transport(Box::new(f.exec.clone()));
    let channel = f.channel();
    let delete = delete_impl(&f.session, &channel, "/t");
    let meanwhile = async {
        split.started.notified().await;
        let second = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            f.session.transport.lock(),
        )
        .await;
        let free = second.is_ok();
        drop(second);
        split.release.notify_one();
        free
    };
    let (result, free) = tokio::join!(delete, meanwhile);
    result.unwrap();
    assert!(free, "the transport was locked while the command ran");
    assert_eq!(f.commands().len(), 1);
}

/// Tools that are not known to be safe (exit 70) or a root that is not a
/// plain folder (exit 71): the checked steps run, and a row that already
/// said "on the server" stops saying so right away.
#[tokio::test(start_paused = true)]
async fn test_a_refused_server_command_falls_back_and_clears_the_indicator() {
    use app_logic::sftp_ops::server_side::{EXIT_ROOT_NOT_PLAIN, EXIT_TOOLS_NOT_SAFE};
    for code in [EXIT_TOOLS_NOT_SAFE, EXIT_ROOT_NOT_PLAIN] {
        let mut f = fixture(code, SudoAuth::Nopasswd);
        f.exec.takes = std::time::Duration::from_secs(5);
        f.session = app_logic::test_support::session_with_transport(Box::new(f.exec.clone()));
        let emitter = app_logic::events::TestEmitter::default();
        delete_impl_reporting(
            Some((&emitter, f.session_id)),
            &f.session,
            &f.channel(),
            "/t",
        )
        .await
        .unwrap();
        assert!(f.elevated.file_content("/t").is_none(), "deleted over SFTP");
        let flags: Vec<bool> = entries_events(&emitter)
            .iter()
            .map(|e| e["onServer"].as_bool().unwrap())
            .collect();
        assert_eq!(flags.first(), Some(&true), "{code}: {flags:?}");
        assert_eq!(flags.get(1), Some(&false), "{code}: {flags:?}");
    }
}
