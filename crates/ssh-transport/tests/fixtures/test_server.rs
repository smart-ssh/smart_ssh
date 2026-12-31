//! In-process `russh`-Test-Server (Spec 0005, Abschnitt 8, zweiter Punkt;
//! Aufgabenstellung Teil 2, Punkt 4; erweitert um ein SFTP-Subsystem für
//! Spec 0020, Abschnitt 6, zweiter Punkt).
//!
//! Kein Docker, keine externe Infrastruktur: `russh` implementiert Client-
//! *und* Server-Seite, ein echter SSH-Server läuft für die Dauer eines
//! Tests einfach als weiterer Tokio-Task im selben Prozess. Das
//! SFTP-Subsystem ist ebenfalls echt (`russh_sftp::server`), gegen ein
//! reales temporäres Verzeichnis auf der lokalen Festplatte (kein
//! In-Memory-Fake) — Integrationstests bekommen so einen echten
//! SFTP-Protokoll-Roundtrip, nicht nur eine simulierte Kontroll-Logik (die
//! deckt bereits `ssh_manager_core::ssh::mock::MockSftpSession` ab).

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use russh::keys::{Algorithm, PrivateKey};
use russh::server::{Auth, ChannelOpenHandle, Config, Handler, Msg, Session};
use russh::{Channel, ChannelId, Pty};
use russh_sftp::protocol::{
    Data, File as SftpFile, FileAttributes, Handle as SftpHandle, Name, OpenFlags, Status,
    StatusCode, Version,
};
use tempfile::TempDir;
use tokio::fs;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

pub const TEST_USERNAME: &str = "testuser";
pub const TEST_PASSWORD: &str = "testpass";

/// Spec 0085, A2.1: Beobachtet **server-seitig**, ob ein über `exec`
/// geöffneter SFTP-Kanal geschlossen wurde.
///
/// Dass das Verwerfen der Client-Sitzung den Kanal (und damit `sudo` und
/// `sftp-server` auf der Gegenseite) wirklich beendet, hängt allein am `Drop`
/// von `russh`/`russh-sftp` — ein Versions-Update könnte das ändern, ohne
/// dass es irgendwo auffiele. Deshalb hier ein Beobachter: Wenn der Client
/// seine Sitzung fallenlässt, endet der Kanal-Datenstrom, die
/// `russh_sftp::server`-Schleife dieses Kanals endet, und mit ihr wird ihr
/// Handler verworfen — genau das wird gezählt.
#[derive(Default)]
pub struct ExecChannelWatch {
    closed: tokio::sync::Notify,
    closed_count: std::sync::atomic::AtomicUsize,
}

impl ExecChannelWatch {
    pub fn closed_count(&self) -> usize {
        self.closed_count.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// `true`, wenn der Server das Schließen innerhalb von `within` sieht.
    /// `notified()` wird **vor** der Zählerprüfung angelegt, sonst ginge ein
    /// Signal zwischen Prüfung und `await` verloren.
    #[allow(dead_code, reason = "used by tests/sftp_open_channel.rs only")]
    pub async fn closed_within(&self, within: std::time::Duration) -> bool {
        tokio::time::timeout(within, async {
            loop {
                let notified = self.closed.notified();
                if self.closed_count() > 0 {
                    return;
                }
                notified.await;
            }
        })
        .await
        .is_ok()
    }

    fn mark_closed(&self) {
        self.closed_count
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.closed.notify_waiters();
    }
}

/// ADR 0122, R6: Beobachtet, ob der Server für das `"never-ending"`-
/// Testkommando die erste Ausgabezeile schon gesendet hat — ein Test, der
/// danach abbrechen will, wartet auf dieses Signal statt auf eine
/// geschätzte Übertragungszeit über localhost.
#[derive(Default)]
pub struct FirstLineSentWatch {
    sent: tokio::sync::Notify,
    sent_flag: std::sync::atomic::AtomicBool,
}

impl FirstLineSentWatch {
    fn mark_sent(&self) {
        self.sent_flag
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.sent.notify_waiters();
    }

    /// `true`, wenn die erste Zeile innerhalb von `within` gesendet wurde.
    pub async fn sent_within(&self, within: std::time::Duration) -> bool {
        tokio::time::timeout(within, async {
            loop {
                let notified = self.sent.notified();
                if self.sent_flag.load(std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
                notified.await;
            }
        })
        .await
        .is_ok()
    }
}

/// Issue #1846: a one-shot event the server raises and a test waits for
/// (e.g. "a subsystem request arrived", "the client closed that channel").
#[derive(Default)]
pub struct Signal {
    notify: tokio::sync::Notify,
    flag: std::sync::atomic::AtomicBool,
}

impl Signal {
    fn raise(&self) {
        self.flag.store(true, std::sync::atomic::Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    /// `true` if the event happens within `within`.
    #[allow(dead_code, reason = "used by tests/sftp_open_channel.rs only")]
    pub async fn raised_within(&self, within: std::time::Duration) -> bool {
        tokio::time::timeout(within, async {
            loop {
                let notified = self.notify.notified();
                if self.flag.load(std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
                notified.await;
            }
        })
        .await
        .is_ok()
    }
}

/// How the server answers channel-open and `sftp` subsystem requests (issue #1846); set by
/// the exec `sftp-mode <mode>` of the same connection.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SftpMode {
    Normal,
    /// Closes the channel instead of replying.
    CloseInsteadOfReply,
    /// Accepts, then closes the channel before any SFTP byte.
    CloseAfterAccept,
    /// Replies only after this many seconds, then serves SFTP normally.
    SlowReply(u64),
    /// Confirms the channel-open request only after this many seconds.
    SlowOpen(u64),
    /// Accepts the subsystem, then never answers the client's INIT.
    AcceptAndStall,
}

/// Issue #1846: signals of the cancellation tests (see [`Signal`]).
#[derive(Default)]
pub struct SftpOpenSignals {
    /// A channel-open request arrived (before its delayed confirmation).
    pub open_requested: Signal,
    /// The delayed channel-open confirmation has been sent.
    pub open_confirmed: Signal,
    /// A `sftp` subsystem request arrived and is left unanswered.
    pub subsystem_requested: Signal,
    /// In `accept-and-stall` mode: the subsystem was accepted; the SFTP
    /// handshake is under way and will never be answered.
    pub subsystem_accepted: Signal,
    /// In `accept-and-stall` mode: the first bytes of the client's SFTP
    /// INIT arrived. With a one-byte window (which the server never
    /// re-adjusts) the rest of it stays stuck in the client's write.
    pub handshake_started: Signal,
    /// The client closed a channel opened or requested by those tests, a
    /// shell channel, or a `never-ending` or `flood-unread` command channel.
    pub channel_closed: Signal,
    /// A shell request arrived.
    pub shell_requested: Signal,
    /// The client sent a signal (`SIGINT`) on a channel.
    pub signal_received: Signal,
    /// `/promptnow/` sudo command: the first stdin data arrived.
    pub sudo_stdin_received: Signal,
    /// `/promptnow/` sudo command: stdin ended (EOF or close), so everything
    /// the client sent is in `sudo_stdin`.
    pub sudo_stdin_ended: Signal,
}

/// ADR 0122, R4: Hält fest, welchen `permissions`-Wert der Client zuletzt
/// per SFTP-`setstat` gesendet hat — unabhängig davon, ob dieser Testserver
/// ihn überhaupt anwendet. Der Testserver wendet Unix-Mode-Bits nur unter
/// `#[cfg(unix)]` an (s. `SftpTestHandler::setstat`); unter Windows bliebe
/// `test_sftp_set_permissions` sonst ganz ohne Prüfung, ob der Client den
/// Modus überhaupt überträgt.
#[derive(Default)]
pub struct SetstatModeWatch {
    last_mode: std::sync::Mutex<Option<u32>>,
    /// Issue #654: last `(uid, gid)` pair sent by `setstat`.
    last_ids: std::sync::Mutex<Option<(u32, u32)>>,
}

impl SetstatModeWatch {
    pub fn last_mode(&self) -> Option<u32> {
        *self.last_mode.lock().expect("Mutex nicht vergiftet")
    }

    pub fn last_ids(&self) -> Option<(u32, u32)> {
        *self.last_ids.lock().expect("Mutex nicht vergiftet")
    }

    fn record_ids(&self, uid: Option<u32>, gid: Option<u32>) {
        if let (Some(uid), Some(gid)) = (uid, gid) {
            *self.last_ids.lock().expect("Mutex nicht vergiftet") = Some((uid, gid));
        }
    }

    fn record(&self, mode: Option<u32>) {
        if let Some(mode) = mode {
            *self.last_mode.lock().expect("Mutex nicht vergiftet") = Some(mode);
        }
    }
}

/// Issue #1184: how the test server authenticates `TEST_USERNAME`.
///
/// `russh` 0.63's server sends `partial_success` only when a
/// `keyboard-interactive` login ends in `Auth::Reject { partial_success:
/// true, .. }` (its password and public key paths reset the flag), so the
/// multi-step scenarios start with such a login. A `publickey,…` first step
/// is covered against real OpenSSH (issue #1177).
#[allow(dead_code, reason = "each test file uses only some scenarios")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AuthScenario {
    /// Password (and any public key), as before.
    #[default]
    Standard,
    /// Only `keyboard-interactive`: one prompt "Password: " (echo off).
    KeyboardInteractivePassword,
    /// Only `keyboard-interactive`: "Password: ", then "Verification code: "
    /// (echo on, answer `TEST_CODE`).
    KeyboardInteractiveTwoRounds,
    /// Only `keyboard-interactive`: an info request without prompts, then
    /// "Password: ".
    KeyboardInteractiveEmptyRound,
    /// Only `keyboard-interactive`: asks one more question after every answer.
    KeyboardInteractiveEndless,
    /// `keyboard-interactive,password`: the "Password: " round ends with
    /// partial success; the password is then required again.
    KeyboardInteractiveThenPassword,
    /// `keyboard-interactive,keyboard-interactive`: "Password: " ends with
    /// partial success, a second login asks "Verification code: ".
    KeyboardInteractiveTwice,
    /// Only `keyboard-interactive`: every login ends with partial success.
    PartialForever,
}

pub const TEST_CODE: &str = "123456";

type KiRound = &'static [(&'static str, bool)];

const PW: KiRound = &[("Password: ", false)];
const CODE: KiRound = &[("Verification code: ", true)];

impl AuthScenario {
    fn methods(self) -> Option<&'static [russh::MethodKind]> {
        use russh::MethodKind as K;
        match self {
            Self::Standard => None,
            Self::KeyboardInteractiveThenPassword => Some(&[K::KeyboardInteractive, K::Password]),
            _ => Some(&[K::KeyboardInteractive]),
        }
    }

    /// Questions per round of the given login (`stage` counts completed
    /// partial logins).
    fn rounds(self, stage: usize) -> &'static [KiRound] {
        match (self, stage) {
            (Self::KeyboardInteractiveTwoRounds, _) => &[PW, CODE],
            (Self::KeyboardInteractiveEmptyRound, _) => &[&[], PW],
            (Self::KeyboardInteractiveTwice, 1) => &[CODE],
            (Self::Standard | Self::KeyboardInteractiveEndless, _) => &[],
            _ => &[PW],
        }
    }

    /// Expected answers of that round.
    fn answers(self, stage: usize, round: usize) -> &'static [&'static str] {
        match (self, stage, round) {
            (Self::KeyboardInteractiveTwoRounds, _, 1) | (Self::KeyboardInteractiveTwice, 1, _) => {
                &[TEST_CODE]
            }
            (Self::KeyboardInteractiveEmptyRound, _, 0) => &[],
            _ => &[TEST_PASSWORD],
        }
    }

    /// What follows when the last round of a login was answered correctly.
    fn after_last_round(self, stage: usize) -> Auth {
        use russh::{MethodKind as K, MethodSet};
        match (self, stage) {
            (Self::KeyboardInteractiveThenPassword, _) => Auth::Reject {
                proceed_with_methods: Some(MethodSet::from(&[K::Password][..])),
                partial_success: true,
            },
            (Self::KeyboardInteractiveTwice, 0) | (Self::PartialForever, _) => Auth::Reject {
                proceed_with_methods: Some(MethodSet::from(&[K::KeyboardInteractive][..])),
                partial_success: true,
            },
            _ => Auth::Accept,
        }
    }
}

/// Issue #632: wie der Test-Server `none` und ein leeres Passwort behandelt.
#[derive(Debug, Clone, Copy, Default)]
pub struct AuthBehavior {
    /// Methode `none` für `TEST_USERNAME` annehmen.
    pub accept_none: bool,
    /// `password` mit leerem Wert für `TEST_USERNAME` annehmen.
    pub accept_empty_password: bool,
}

/// Issue #632: die beim Server eingegangenen Anmeldeversuche, in
/// Reihenfolge ("none", "password:empty", "password:nonempty", "publickey").
#[derive(Default)]
pub struct AuthAttemptLog {
    attempts: std::sync::Mutex<Vec<&'static str>>,
}

impl AuthAttemptLog {
    pub fn attempts(&self) -> Vec<&'static str> {
        self.attempts.lock().expect("attempt log lock").clone()
    }
    fn record(&self, what: &'static str) {
        self.attempts.lock().expect("attempt log lock").push(what);
    }
}

/// Läuft ein `RunningTestServer` und stoppt ihn beim Droppen (best effort —
/// der Shutdown-Kanal wird geschlossen, der Accept-Loop-Task beendet sich
/// dadurch spätestens beim nächsten `select!`-Durchlauf).
/// PTY width that makes the test server refuse the following shell request.
pub const REFUSE_SHELL_COLS: u32 = 13;
/// PTY width that makes the test server never answer the following shell
/// request (issue #1767).
pub const SILENT_SHELL_COLS: u32 = 17;
/// PTY width that makes the test server refuse the PTY request itself; the
/// server then reports the client's close of that channel through
/// [`RunningTestServer::refused_pty_channel`].
pub const REFUSE_PTY_COLS: u32 = 29;
/// PTY width that makes the test server send output and `Eof` before it
/// answers the following shell request (issue #1843).
pub const EARLY_SHELL_COLS: u32 = 19;
/// PTY width that makes the test server send [`CAP_HALF_BYTES`] of output
/// before the reply to the PTY request and again before the reply to the
/// shell request (issue #1843).
pub const CAP_SHELL_COLS: u32 = 23;
/// Output size that fits the client's early-output cap once, but not twice.
pub const CAP_HALF_BYTES: usize = 600 * 1024;

pub struct RunningTestServer {
    pub addr: SocketAddr,
    /// Roh-Bytes des Host-Public-Keys, den dieser Server präsentiert — für
    /// Tests, die `HostKeyStore::trust()` gezielt mit dem *richtigen* Key
    /// vorbefüllen wollen, ohne selbst einen Handshake führen zu müssen.
    pub host_public_key: Vec<u8>,
    /// Wurzelverzeichnis des SFTP-Subsystems dieses Servers — alle
    /// SFTP-Pfade (`"/foo"`) werden relativ dazu aufgelöst (Spec 0020,
    /// Abschnitt 6, zweiter Punkt). Tests nutzen dies, um Dateien vor einem
    /// Transfer vorzubelegen bzw. das Ergebnis danach direkt auf der
    /// lokalen Festplatte zu prüfen, ohne selbst SFTP sprechen zu müssen.
    /// Als `TempDir` gehalten (nicht nur `PathBuf`), damit das Verzeichnis
    /// automatisch aufgeräumt wird, sobald der Server (und mit ihm dieser
    /// Wert) gedroppt wird.
    pub sftp_root: TempDir,
    /// Spec 0085, A2.1/T14 — s. [`ExecChannelWatch`].
    pub exec_channel: Arc<ExecChannelWatch>,
    /// Observes the client's close of a channel whose PTY request was refused
    /// ([`REFUSE_PTY_COLS`]); same watch type, separate from `exec_channel`.
    #[allow(dead_code)]
    pub refused_pty_channel: Arc<ExecChannelWatch>,
    /// Issue #1191: every byte a simulated `sudo -S` received on stdin.
    #[allow(
        dead_code,
        reason = "read by tests/sudo_password.rs and channel_close_on_drop.rs only"
    )]
    pub sudo_stdin: Arc<std::sync::Mutex<Vec<u8>>>,
    /// ADR 0122, R4 — s. [`SetstatModeWatch`].
    pub setstat_mode: Arc<SetstatModeWatch>,
    /// ADR 0122, R6 — s. [`FirstLineSentWatch`].
    pub first_line_sent: Arc<FirstLineSentWatch>,
    /// Issue #1846 — s. [`SftpOpenSignals`].
    #[allow(dead_code, reason = "read by tests/sftp_open_channel.rs only")]
    pub sftp_open_signals: Arc<SftpOpenSignals>,
    /// Issue #632 — s. [`AuthAttemptLog`].
    pub auth_attempts: Arc<AuthAttemptLog>,
    shutdown: Option<oneshot::Sender<()>>,
    accept_task: JoinHandle<()>,
}

impl RunningTestServer {
    /// Startet einen frischen Server auf einem zufälligen, freien Port
    /// (`127.0.0.1:0`) mit frisch generiertem Host-Key. Akzeptiert
    /// Passwort-Auth für `TEST_USERNAME`/`TEST_PASSWORD`, beantwortet
    /// Exec-Requests mit einem vorhersagbaren Echo (`echo:<command>\n`,
    /// Exit-Code 0), PTY/Shell-Requests mit einem einfachen Echo-Loop,
    /// leitet `direct-tcpip`-Kanäle (Jump-Host-Tunneling) an echte
    /// TCP-Ziele weiter, und bedient ein `sftp`-Subsystem gegen ein
    /// temporäres lokales Verzeichnis (`sftp_root`).
    pub async fn start() -> Self {
        Self::start_with_auth(AuthBehavior::default()).await
    }

    /// Wie [`Self::start`], mit festgelegtem Verhalten für `none` und leeres
    /// Passwort (Issue #632).
    pub async fn start_with_auth(auth_behavior: AuthBehavior) -> Self {
        Self::start_inner(auth_behavior, AuthScenario::Standard).await
    }

    /// Issue #1184: a server with a `keyboard-interactive` or multi-step login.
    #[allow(dead_code, reason = "used by interactive_auth only")]
    pub async fn start_with_scenario(scenario: AuthScenario) -> Self {
        Self::start_inner(AuthBehavior::default(), scenario).await
    }

    /// Issue #1846: a server that grants its channels a one-byte
    /// client-to-server window and never re-adjusts it: the first byte of the
    /// client's first write, the SFTP INIT, arrives and the rest stays blocked.
    #[allow(dead_code, reason = "used by tests/sftp_open_channel.rs only")]
    pub async fn start_with_tiny_channel_window() -> Self {
        Self::start_inner_with(AuthBehavior::default(), AuthScenario::Standard, 1).await
    }

    async fn start_inner(auth_behavior: AuthBehavior, scenario: AuthScenario) -> Self {
        Self::start_inner_with(auth_behavior, scenario, Config::default().window_size).await
    }

    async fn start_inner_with(
        auth_behavior: AuthBehavior,
        scenario: AuthScenario,
        window_size: u32,
    ) -> Self {
        let key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519)
            .expect("Ed25519-Testschlüssel sollte immer erzeugbar sein");
        let host_public_key = key
            .public_key()
            .to_bytes()
            .expect("Public Key sollte immer kodierbar sein");

        static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let instance_id = COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let methods = match scenario.methods() {
            Some(list) => russh::MethodSet::from(list),
            None => Config::default().methods,
        };
        let config = Arc::new(Config {
            methods,
            // Rejections otherwise take a second each, which would eat the
            // authentication limits the scenario tests set.
            auth_rejection_time: if scenario == AuthScenario::Standard {
                Config::default().auth_rejection_time
            } else {
                std::time::Duration::from_millis(10)
            },
            keys: vec![key],
            window_size,
            server_id: russh::SshId::Standard(format!("SSH-2.0-testfixture{instance_id}").into()),
            ..Default::default()
        });

        let sftp_root = TempDir::new().expect("temporäres SFTP-Root sollte immer anlegbar sein");
        let sftp_root_path = sftp_root.path().to_path_buf();

        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("Bind auf 127.0.0.1:0 sollte immer klappen");
        let addr = listener
            .local_addr()
            .expect("local_addr sollte immer verfügbar sein");

        let (shutdown_tx, mut shutdown_rx) = oneshot::channel();
        let exec_channel = Arc::new(ExecChannelWatch::default());
        let exec_channel_for_loop = exec_channel.clone();
        let refused_pty_channel = Arc::new(ExecChannelWatch::default());
        let refused_pty_for_loop = refused_pty_channel.clone();
        let sudo_stdin = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sudo_stdin_for_loop = sudo_stdin.clone();
        let setstat_mode = Arc::new(SetstatModeWatch::default());
        let setstat_mode_for_loop = setstat_mode.clone();
        let first_line_sent = Arc::new(FirstLineSentWatch::default());
        let first_line_sent_for_loop = first_line_sent.clone();
        let sftp_open_signals = Arc::new(SftpOpenSignals::default());
        let sftp_open_signals_for_loop = sftp_open_signals.clone();
        let auth_attempts = Arc::new(AuthAttemptLog::default());
        let auth_attempts_for_loop = auth_attempts.clone();

        let accept_task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut shutdown_rx => break,
                    accepted = listener.accept() => {
                        let Ok((stream, _peer)) = accepted else { break };
                        // Nagle deaktivieren: `russh`s eigener `nodelay`-Config-Schalter
                        // greift nur bei `client::connect()` (das den Socket selbst
                        // aufbaut), nicht wenn wir wie hier einen bereits akzeptierten
                        // `TcpStream` an `run_stream` übergeben.
                        let _ = stream.set_nodelay(true);
                        let config = config.clone();
                        let sftp_root = sftp_root_path.clone();
                        let exec_channel = exec_channel_for_loop.clone();
                        let refused_pty_channel = refused_pty_for_loop.clone();
                        let sudo_stdin = sudo_stdin_for_loop.clone();
                        let setstat_mode = setstat_mode_for_loop.clone();
                        let first_line_sent = first_line_sent_for_loop.clone();
                        let sftp_open_signals = sftp_open_signals_for_loop.clone();
                        let auth_attempts = auth_attempts_for_loop.clone();
                        tokio::spawn(async move {
                            let handler = TestHandler {
                                channels: HashMap::new(),
                                no_echo: HashSet::new(),
                refuse_shell: HashSet::new(),
                refused_pty: HashSet::new(),
                silent_shell: HashSet::new(),
                early_shell: HashSet::new(),
                cap_shell: HashSet::new(),
                silent_subsystem: false,
                sftp_mode: SftpMode::Normal,
                watched_channels: HashSet::new(),
                close_watched: HashSet::new(),
                sftp_open_signals,
                                sftp_root,
                                exec_channel,
                                refused_pty_channel,
                                sudo_stdin,
                                setstat_mode,
                                first_line_sent,
                                auth_attempts,
                                auth_behavior,
                                scenario,
                                ki_round: 0,
                                ki_stage: 0,
                            };
                            let _ = russh::server::run_stream(config, stream, handler).await;
                        });
                    }
                }
            }
        });

        Self {
            addr,
            host_public_key,
            sftp_root,
            exec_channel,
            refused_pty_channel,
            sudo_stdin,
            setstat_mode,
            first_line_sent,
            sftp_open_signals,
            auth_attempts,
            shutdown: Some(shutdown_tx),
            accept_task,
        }
    }
}

impl Drop for RunningTestServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        self.accept_task.abort();
    }
}

struct TestHandler {
    /// Offene Session-Channels, indiziert nach `ChannelId` — `russh`
    /// verlangt für ein Subsystem-Request (`subsystem_request`) den
    /// tatsächlichen `Channel<Msg>`, den `channel_open_session` zuvor schon
    /// entgegengenommen hat; ohne diese Zwischenablage wäre er zu diesem
    /// späteren Zeitpunkt nicht mehr erreichbar (nur noch die `ChannelId`).
    channels: HashMap<ChannelId, Channel<Msg>>,
    /// Kanäle, deren Bytes ein eigener Stream-Konsument bedient (SFTP-
    /// Subsystem, Exec-SFTP, `direct-tcpip`-Tunnel). `russh` liefert
    /// `CHANNEL_DATA` auch an `Handler::data` — dort darf das Echo für diese
    /// Kanäle nicht laufen, sonst landet jeder Client-Schreibvorgang als
    /// Fremddaten wieder im Stream und erschöpft das Kanalfenster (#179).
    no_echo: HashSet<ChannelId>,
    /// Issue #1665: channels whose shell request is refused (PTY width
    /// [`REFUSE_SHELL_COLS`]).
    refuse_shell: HashSet<ChannelId>,
    /// Issue #1767: channels whose shell request is never answered.
    silent_shell: HashSet<ChannelId>,
    /// Channels whose PTY request was refused (PTY width
    /// [`REFUSE_PTY_COLS`]); their close is reported to `refused_pty_channel`.
    refused_pty: HashSet<ChannelId>,
    /// Issue #1843: channels whose shell request is preceded by output and
    /// `Eof` (PTY width [`EARLY_SHELL_COLS`]).
    early_shell: HashSet<ChannelId>,
    /// Issue #1843: channels that send output before each reply (PTY width
    /// [`CAP_SHELL_COLS`]).
    cap_shell: HashSet<ChannelId>,
    /// Issue #1767: set by the `silent-sftp` exec; the connection's later
    /// subsystem requests are never answered.
    silent_subsystem: bool,
    /// Issue #1846: set by `sftp-mode <mode>`.
    sftp_mode: SftpMode,
    /// Issue #1846: channels the cancellation tests watch (subsystem request
    /// left unanswered, or open confirmation delayed).
    watched_channels: HashSet<ChannelId>,
    /// Channels whose close raises `channel_closed`, without the no-echo
    /// behaviour of `watched_channels`.
    close_watched: HashSet<ChannelId>,
    sftp_open_signals: Arc<SftpOpenSignals>,
    sftp_root: PathBuf,
    /// Spec 0085, A2.1/T14: bekommt nur das SFTP-Subsystem des über `exec`
    /// geöffneten Kanals mit — das normale `sftp`-Subsystem soll den Zähler
    /// nicht mitbewegen.
    exec_channel: Arc<ExecChannelWatch>,
    refused_pty_channel: Arc<ExecChannelWatch>,
    sudo_stdin: Arc<std::sync::Mutex<Vec<u8>>>,
    /// ADR 0122, R4 — beide SFTP-Subsysteme (normal und über `exec`)
    /// bewegen hier denselben Beobachter, s. `SftpTestHandler::setstat`.
    setstat_mode: Arc<SetstatModeWatch>,
    /// ADR 0122, R6 — s. [`FirstLineSentWatch`].
    first_line_sent: Arc<FirstLineSentWatch>,
    auth_attempts: Arc<AuthAttemptLog>,
    auth_behavior: AuthBehavior,
    scenario: AuthScenario,
    /// Issue #1184: index of the next `keyboard-interactive` round.
    ki_round: usize,
    /// Issue #1184: completed partial `keyboard-interactive` logins.
    ki_stage: usize,
}

impl TestHandler {
    /// `/promptnow/`: prompts before the exec handler returns, so the marker
    /// is on the wire ahead of any later reply, and only logs stdin.
    fn prompt_now(
        &self,
        channel: ChannelId,
        mut chan: Channel<Msg>,
        marker: &str,
        session: &mut Session,
    ) -> Result<(), russh::Error> {
        session.extended_data(channel, 1, marker.as_bytes().to_vec())?;
        let log = self.sudo_stdin.clone();
        let signals = self.sftp_open_signals.clone();
        tokio::spawn(async move {
            while let Some(msg) = chan.wait().await {
                match msg {
                    russh::ChannelMsg::Data { data } => {
                        log.lock().unwrap().extend_from_slice(&data);
                        signals.sudo_stdin_received.raise();
                    }
                    russh::ChannelMsg::Eof | russh::ChannelMsg::Close => break,
                    _ => {}
                }
            }
            signals.sudo_stdin_ended.raise();
        });
        Ok(())
    }

    /// Issue #1846: `sftp-mode <mode>` arms how later `sftp` channel-open and
    /// subsystem requests of this connection are answered.
    fn arm_sftp_mode(
        &mut self,
        channel: ChannelId,
        mode: &str,
        session: &mut Session,
    ) -> Result<(), russh::Error> {
        self.sftp_mode = match mode {
            "close-instead-of-reply" => SftpMode::CloseInsteadOfReply,
            "close-after-accept" => SftpMode::CloseAfterAccept,
            "accept-and-stall" => SftpMode::AcceptAndStall,
            other => match other
                .split_once(' ')
                .and_then(|(kind, secs)| Some((kind, secs.parse().ok()?)))
            {
                Some(("slow-reply", secs)) => SftpMode::SlowReply(secs),
                Some(("slow-open", secs)) => SftpMode::SlowOpen(secs),
                _ => {
                    session.channel_failure(channel)?;
                    return Ok(());
                }
            },
        };
        session.channel_success(channel)?;
        session.exit_status_request(channel, 0)?;
        session.eof(channel)?;
        session.close(channel)?;
        Ok(())
    }

    /// Spec 0018: an AI command `sudo -S -p '<marker>' -v && printf '%s\n'
    /// '<done>' && sudo -n … <mode>; exit $?` (no sftp-server), played
    /// as `sudo -v` followed by the command:
    /// - `ask`: `sudo -v` prompts with the marker and takes "secret" (a
    ///   wrong password gets a second marker); then `<done>` and "ran".
    /// - `noprompt`: credentials cached or NOPASSWD: `<done>` and "ran" at
    ///   once.
    /// - `forged`: no prompt; after `<done>` the started command prints 9 KiB
    ///   on stderr and then the marker itself, as if it were sudo asking.
    /// - `silent`: neither prompt nor output (e.g. a PAM module asking with
    ///   its own prompt, not the marker).
    ///
    /// All then read stdin up to EOF; every byte is logged.
    fn simulated_sudo_command(
        &mut self,
        channel: ChannelId,
        command: &str,
        session: &mut Session,
    ) -> Result<(), russh::Error> {
        let quoted = |after: &str| {
            command
                .split_once(after)
                .and_then(|(_, rest)| rest.split('\'').next())
                .unwrap_or("")
                .to_string()
        };
        let marker = quoted("sudo -S -p '");
        let done = format!("{}\n", quoted("printf '%s\\n' '"));
        let mode = command
            .trim_end_matches("; exit $?")
            .rsplit(' ')
            .next()
            .unwrap_or("")
            .to_string();
        let Some(mut chan) = self.channels.remove(&channel) else {
            session.channel_failure(channel)?;
            return Ok(());
        };
        session.channel_success(channel)?;
        self.no_echo.insert(channel);
        let log = self.sudo_stdin.clone();
        tokio::spawn(async move {
            let mut err = chan.make_writer_ext(Some(1));
            let asks = mode == "ask";
            match mode.as_str() {
                "ask" => {
                    let _ = err.write_all(marker.as_bytes()).await;
                }
                // Text without a newline right before the prompt: the marker
                // is not the whole last line, so nothing may be written.
                "glued" => {
                    let _ = err.write_all(format!("warning{marker}").as_bytes()).await;
                }
                "noprompt" => {
                    let _ = chan.data(done.as_bytes()).await;
                    let _ = chan.data(&b"ran\n"[..]).await;
                }
                "forged" => {
                    let _ = chan.data(done.as_bytes()).await;
                    let mut noise = vec![b'x'; 9 * 1024];
                    noise.extend_from_slice(marker.as_bytes());
                    let _ = err.write_all(&noise).await;
                }
                _ => {}
            }
            let mut ok = !asks;
            let mut line = Vec::new();
            loop {
                match chan.wait().await {
                    Some(russh::ChannelMsg::Data { data }) => {
                        log.lock().unwrap().extend_from_slice(&data);
                        line.extend_from_slice(&data);
                        if asks && !ok && line.ends_with(b"\n") {
                            if line == b"secret\n" {
                                ok = true;
                                let _ = chan.data(done.as_bytes()).await;
                                let _ = chan.data(&b"ran\n"[..]).await;
                            } else {
                                let _ = err.write_all(b"Sorry, try again.\n").await;
                                let _ = err.write_all(marker.as_bytes()).await;
                                line.clear();
                            }
                        }
                    }
                    Some(russh::ChannelMsg::Eof | russh::ChannelMsg::Close) | None => break,
                    Some(_) => {}
                }
            }
            let _ = chan.exit_status(u32::from(!ok)).await;
            let _ = chan.eof().await;
            let _ = chan.close().await;
        });
        Ok(())
    }

    fn ki_partial(round: KiRound) -> Auth {
        Auth::Partial {
            name: "test".into(),
            instructions: "".into(),
            prompts: round
                .iter()
                .map(|(t, e)| (std::borrow::Cow::Borrowed(*t), *e))
                .collect::<Vec<_>>()
                .into(),
        }
    }
}

impl TestHandler {
    /// Issue #2329: commands whose end is unusual. Returns `true` when the
    /// command was handled.
    fn exec_ending_oddly(
        &mut self,
        channel: ChannelId,
        command: &str,
        session: &mut Session,
    ) -> Result<bool, russh::Error> {
        // Output before the refusal, so the command may have run.
        if command == "output-then-refused" {
            session.data(channel, b"started\n".to_vec())?;
            session.channel_failure(channel)?;
            return Ok(true);
        }
        // An exit status, then the session ends without the server closing
        // the channel.
        if command == "status-then-disconnect" {
            session.channel_success(channel)?;
            // Later, so the client's own EOF after the accepted request is out.
            let handle = session.handle();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                let _ = handle.exit_status_request(channel, 1).await;
                let _ = handle
                    .disconnect(russh::Disconnect::ByApplication, "bye".into(), "en".into())
                    .await;
            });
            return Ok(true);
        }
        Ok(false)
    }

    /// Exec commands whose reply is scripted around exit status and `Eof`
    /// (issues #1767, #1843). Returns whether `command` was one of them.
    fn scripted_exec_before_reply(
        &mut self,
        channel: ChannelId,
        command: &str,
        session: &mut Session,
    ) -> Result<bool, russh::Error> {
        match command {
            // Issue #1767: accepted, but this connection never answers a
            // later subsystem request.
            "silent-sftp" => {
                self.silent_subsystem = true;
                session.channel_success(channel)?;
                session.exit_status_request(channel, 0)?;
            }
            // Issue #1843: output, exit status and `Eof` arrive before the
            // reply.
            "early-exec" => {
                session.data(channel, b"early\n".to_vec())?;
                session.exit_status_request(channel, 7)?;
                session.eof(channel)?;
                session.channel_success(channel)?;
                session.close(channel)?;
                return Ok(true);
            }
            _ => return Ok(false),
        }
        session.eof(channel)?;
        session.close(channel)?;
        Ok(true)
    }
}

impl Handler for TestHandler {
    type Error = russh::Error;

    async fn auth_none(&mut self, user: &str) -> Result<Auth, Self::Error> {
        self.auth_attempts.record("none");
        if user == TEST_USERNAME && self.auth_behavior.accept_none {
            Ok(Auth::Accept)
        } else {
            Ok(Auth::reject())
        }
    }

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        self.auth_attempts.record(if password.is_empty() {
            "password:empty"
        } else {
            "password:nonempty"
        });
        let scenario = self.scenario;
        let allowed = match scenario {
            AuthScenario::Standard => true,
            AuthScenario::KeyboardInteractiveThenPassword => self.ki_stage > 0,
            _ => false,
        };
        if !allowed {
            return Ok(Auth::reject());
        }
        if user == TEST_USERNAME
            && (password == TEST_PASSWORD
                || (password.is_empty() && self.auth_behavior.accept_empty_password))
        {
            Ok(Auth::Accept)
        } else {
            Ok(Auth::reject())
        }
    }

    /// Spec 0076, §6.3.7/§6.3.8: Für die Schlüsseldatei-Tests muss dieser
    /// Server **irgendeinen** öffentlichen Schlüssel annehmen — welcher es
    /// ist, prüft er bewusst nicht.
    ///
    /// Das ist hier keine Nachlässigkeit, sondern der Punkt: Geprüft wird
    /// der Weg **bis** zur Signatur — Datei lesen, Passphrase auflösen,
    /// Schlüssel entschlüsseln. Ob der Server den Schlüssel kennt, ist eine
    /// andere Frage und würde den Test nur daran scheitern lassen, dass
    /// niemand den frisch erzeugten Testschlüssel hinterlegt hat. Ein
    /// **falsches** Passphrase-Ergebnis kommt hier gar nicht erst an: Dann
    /// scheitert schon das Entschlüsseln, vor jedem Netzverkehr.
    async fn auth_publickey(
        &mut self,
        user: &str,
        _key: &russh::keys::PublicKey,
    ) -> Result<Auth, Self::Error> {
        if user == TEST_USERNAME && self.scenario == AuthScenario::Standard {
            Ok(Auth::Accept)
        } else {
            Ok(Auth::reject())
        }
    }

    async fn auth_keyboard_interactive<'a>(
        &'a mut self,
        user: &str,
        _submethods: &str,
        response: Option<russh::server::Response<'a>>,
    ) -> Result<Auth, Self::Error> {
        let scenario = self.scenario;
        let rounds = scenario.rounds(self.ki_stage);
        if user != TEST_USERNAME {
            return Ok(Auth::reject());
        }
        if scenario == AuthScenario::KeyboardInteractiveEndless {
            return Ok(Self::ki_partial(&[("More: ", true)]));
        }
        if rounds.is_empty() {
            return Ok(Auth::reject());
        }
        let Some(response) = response else {
            self.auth_attempts.record("keyboard-interactive");
            self.ki_round = 0;
            return Ok(Self::ki_partial(rounds[0]));
        };
        let given: Vec<String> = response
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .collect();
        let expected = scenario.answers(self.ki_stage, self.ki_round);
        let ok = scenario == AuthScenario::PartialForever
            || (given.len() == expected.len() && given.iter().zip(expected).all(|(g, e)| g == e));
        if !ok {
            return Ok(Auth::reject());
        }
        self.ki_round += 1;
        if let Some(next) = rounds.get(self.ki_round) {
            return Ok(Self::ki_partial(next));
        }
        let outcome = scenario.after_last_round(self.ki_stage);
        if matches!(outcome, Auth::Reject { .. }) {
            self.ki_stage += 1;
        }
        Ok(outcome)
    }

    /// Muss explizit überschrieben werden: der *Default* von
    /// `channel_open_session` nutzt (wie bei `channel_open_direct_tcpip`,
    /// s. u.) das übergebene `ChannelOpenHandle` nicht — ungenutzt gedroppt
    /// bedeutet automatische Ablehnung ("AdministrativelyProhibited"), nicht
    /// automatisches Akzeptieren, wie ein erster (falscher) Blick auf den
    /// Default-Rumpf (`async { Ok(()) }`) nahelegt.
    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        // Für ein evtl. folgendes `subsystem_request` vorhalten (s.
        // `TestHandler::channels`-Doc-Kommentar) — Exec/PTY/Shell brauchen
        // den gespeicherten Channel selbst nicht (sie arbeiten über
        // `session`+`ChannelId`), das Vorhalten stört sie also nicht.
        let id = channel.id();
        self.channels.insert(id, channel);
        if let SftpMode::SlowOpen(secs) = self.sftp_mode {
            self.watched_channels.insert(id);
            self.sftp_open_signals.open_requested.raise();
            tokio::time::sleep(std::time::Duration::from_secs(secs)).await;
        }
        reply.accept().await;
        if matches!(self.sftp_mode, SftpMode::SlowOpen(_)) {
            self.sftp_open_signals.open_confirmed.raise();
        }
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let command = String::from_utf8_lossy(data).to_string();
        // Spec 0067, Teil A: SFTP über einen Exec-Kanal (`sudo -n
        // <sftp-server>`). Bedient ein eigenes Unterverzeichnis
        // `elevated/`, damit ein Test sieht, dass wirklich DIESER Kanal
        // benutzt wurde und nicht das normale Subsystem.
        if command == "sudo -n /usr/lib/openssh/sftp-server" {
            let Some(chan) = self.channels.remove(&channel) else {
                session.channel_failure(channel)?;
                return Ok(());
            };
            session.channel_success(channel)?;
            self.no_echo.insert(channel);
            let handler = SftpTestHandler {
                root: self.sftp_root.join("elevated"),
                open_files: HashMap::new(),
                open_dirs: HashMap::new(),
                next_handle: 0,
                closed: Some(self.exec_channel.clone()),
                setstat_mode: self.setstat_mode.clone(),
            };
            russh_sftp::server::run(chan.into_stream(), handler).await;
            return Ok(());
        }
        if command.starts_with("sudo -S -p '") && command.contains("' -v && printf ") {
            return self.simulated_sudo_command(channel, &command, session);
        }
        // Issue #1191: simulated `sudo -S -k -p '<marker>' … <path>`. The
        // sftp-server path selects the behaviour: `/pw/` asks for the
        // password "secret" (marker on stderr) and serves SFTP after it,
        // answering a wrong one with a second marker; `/noprompt/` never
        // asks; `/notallowed/` refuses. Every stdin byte is logged.
        if let Some(rest) = command.strip_prefix("sudo -S -k -p '") {
            let marker = rest.split('\'').next().unwrap_or("").to_string();
            let Some(mut chan) = self.channels.remove(&channel) else {
                session.channel_failure(channel)?;
                return Ok(());
            };
            session.channel_success(channel)?;
            self.no_echo.insert(channel);
            let log = self.sudo_stdin.clone();
            let root = self.sftp_root.join("elevated");
            let (closed, setstat_mode) = (self.exec_channel.clone(), self.setstat_mode.clone());
            if command.contains("/promptnow/") {
                return self.prompt_now(channel, chan, &marker, session);
            }
            let mode = if command.contains("/noprompt/") {
                1
            } else if command.contains("/notallowed/") {
                2
            } else {
                0
            };
            tokio::spawn(async move {
                let mut err = chan.make_writer_ext(Some(1));
                match mode {
                    2 => {
                        let _ = err
                            .write_all(b"sudo: deploy is not allowed to run sudo on host.\n")
                            .await;
                        let _ = chan.exit_status(1).await;
                        let _ = chan.close().await;
                        return;
                    }
                    0 => {
                        let _ = err.write_all(marker.as_bytes()).await;
                    }
                    _ => {}
                }
                let mut line = Vec::new();
                while !line.ends_with(b"\n") {
                    match chan.wait().await {
                        Some(russh::ChannelMsg::Data { data }) => {
                            log.lock().unwrap().extend_from_slice(&data);
                            line.extend_from_slice(&data);
                        }
                        Some(russh::ChannelMsg::Eof | russh::ChannelMsg::Close) | None => return,
                        Some(_) => {}
                    }
                }
                if mode == 0 && line == b"secret\n" {
                    let handler = SftpTestHandler {
                        root,
                        open_files: HashMap::new(),
                        open_dirs: HashMap::new(),
                        next_handle: 0,
                        closed: Some(closed),
                        setstat_mode,
                    };
                    russh_sftp::server::run(chan.into_stream(), handler).await;
                } else {
                    let _ = err.write_all(b"Sorry, try again.\n").await;
                    let _ = err.write_all(marker.as_bytes()).await;
                    // Keep the channel open until the client closes it.
                    while chan.wait().await.is_some() {}
                }
            });
            return Ok(());
        }
        // Issue #1721: `open-server-channels <kind> <n>` opens `n` channels
        // towards the client, which never asked for them. The seven kinds
        // are listed in `spawn_server_channel_opens`; an unknown kind panics
        // at once. It reports how many were refused with
        // `AdministrativelyProhibited` as `refused:<count>` on stdout.
        if let Some(rest) = command.strip_prefix("open-server-channels ") {
            session.channel_success(channel)?;
            spawn_server_channel_opens(session.handle(), channel, rest);
            return Ok(());
        }
        // Issue #1767: a server that never answers the exec request.
        if command == "silent-exec" {
            return Ok(());
        }
        if self.scripted_exec_before_reply(channel, &command, session)? {
            return Ok(());
        }
        if let Some(mode) = command.strip_prefix("sftp-mode ") {
            return self.arm_sftp_mode(channel, mode, session);
        }
        // Issue #1665: a server that refuses the exec request.
        if command == "refused-exec" {
            session.channel_failure(channel)?;
            return Ok(());
        }
        if self.exec_ending_oddly(channel, &command, session)? {
            return Ok(());
        }
        // Issue #1665: like every real server, accept the request before any
        // output; the client waits for this reply.
        session.channel_success(channel)?;
        // Spec 0067, Teil A: sudo verweigert ohne Passwort — Meldung nur auf
        // stderr, dann Ende. Der Client darf dabei nie hängen.
        if command == "sudo -n /denied/sftp-server" {
            session.extended_data(channel, 1, b"sudo: a password is required\n".to_vec())?;
            session.exit_status_request(channel, 1)?;
            session.eof(channel)?;
            session.close(channel)?;
            return Ok(());
        }
        // Spec 0027: simuliert ein nie von selbst endendes Kommando
        // (`journalctl -f`/`tail -f`) — sendet eine erste Zeile, danach
        // absichtlich weder `exit_status_request` noch `eof`/`close`. Der
        // Kanal bleibt offen, bis der *Client* ihn schließt (genau das
        // Verhalten, das `drain_channel_cancellable` testet).
        // Issue #325: like `never-ending`, but with one line on stdout AND
        // one on stderr — a live-output test sees both streams arrive while
        // the command is still running.
        if command == "never-ending-mixed" {
            session.data(channel, b"out line\n".to_vec())?;
            session.extended_data(channel, 1, b"err line\n".to_vec())?;
            self.first_line_sent.mark_sent();
            return Ok(());
        }
        if command == "never-ending" {
            self.close_watched.insert(channel);
            session.data(channel, b"first line\n".to_vec())?;
            self.first_line_sent.mark_sent();
            return Ok(());
        }
        // Spec 0043, Fund A: simuliert einen feindlichen/fehlerhaften
        // Server, der weit mehr als jedes sinnvolle Limit an stdout liefert
        // (analog zum adversarialen `yes AAAA | head -c 5G` aus der Spec,
        // nur endlich, damit der Test selbst nicht unbegrenzt läuft) — sendet
        // absichtlich mehrere Chunks VOR `exit_status_request`/`eof`/
        // `close`, damit der Test beobachten kann, dass der Client (über
        // `SshTransport::set_max_output_bytes`, deutlich kleiner als die
        // hier gesendete Gesamtmenge) selbst abbricht, statt alles
        // entgegenzunehmen.
        if command == "flood" {
            let chunk = vec![b'F'; 4096];
            for _ in 0..32 {
                // 32 * 4096 = 128 KiB, best effort — ein bereits vom Client
                // geschlossener Channel lässt spätere `data()`-Aufrufe
                // schlicht fehlschlagen, das ist hier erwartet und kein
                // Testfehler.
                if session.data(channel, chunk.clone()).is_err() {
                    break;
                }
            }
            let _ = session.exit_status_request(channel, 0);
            let _ = session.eof(channel);
            let _ = session.close(channel);
            return Ok(());
        }
        // Its close is observable (`channel_closed`).
        if command == "flood-unread" {
            self.close_watched.insert(channel);
        }
        answer_exec(channel, &command, session)
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        _term: &str,
        col_width: u32,
        _row_height: u32,
        _pix_width: u32,
        _pix_height: u32,
        _modes: &[(Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if col_width == REFUSE_PTY_COLS {
            self.refused_pty.insert(channel);
            session.channel_failure(channel)?;
            return Ok(());
        }
        if col_width == REFUSE_SHELL_COLS {
            self.refuse_shell.insert(channel);
        }
        if col_width == SILENT_SHELL_COLS {
            self.silent_shell.insert(channel);
        }
        if col_width == EARLY_SHELL_COLS {
            self.early_shell.insert(channel);
        }
        if col_width == CAP_SHELL_COLS {
            self.cap_shell.insert(channel);
            session.data(channel, vec![b'x'; CAP_HALF_BYTES])?;
        }
        session.channel_success(channel)?;
        Ok(())
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.close_watched.insert(channel);
        self.sftp_open_signals.shell_requested.raise();
        if self.refuse_shell.contains(&channel) {
            session.channel_failure(channel)?;
            return Ok(());
        }
        if self.silent_shell.contains(&channel) {
            return Ok(());
        }
        if self.early_shell.contains(&channel) {
            session.data(channel, b"one".to_vec())?;
            session.data(channel, b"two".to_vec())?;
            session.eof(channel)?;
        }
        if self.cap_shell.contains(&channel) {
            session.data(channel, vec![b'y'; CAP_HALF_BYTES])?;
        }
        session.channel_success(channel)?;
        Ok(())
    }

    async fn window_change_request(
        &mut self,
        channel: ChannelId,
        _col_width: u32,
        _row_height: u32,
        _pix_width: u32,
        _pix_height: u32,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        Ok(())
    }

    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if self.watched_channels.contains(&channel) {
            self.sftp_open_signals.handshake_started.raise();
            return Ok(());
        }
        if self.no_echo.contains(&channel) {
            return Ok(());
        }
        // Einfache Echo-Shell: alles, was der Client in die PTY tippt, geht
        // unverändert zurück — reicht als vorhersagbares Verhalten für den
        // Integrationstest (kein echtes Betriebssystem-Shell-Backend nötig).
        session.data(channel, data.to_vec())?;
        Ok(())
    }

    /// Jump-Host-Tunneling (Spec 0005 Abschnitt 5): der *default*
    /// `channel_open_direct_tcpip` lehnt still ab (Doc-Kommentar von
    /// `russh::server::Handler`: "Dropping the handle ... automatically
    /// rejects the channel") — dieser Server agiert also selbst wie eine
    /// Bastion und öffnet eine echte TCP-Verbindung zum angeforderten Ziel,
    /// dann werden Bytes in beide Richtungen transparent durchgereicht
    /// (reine Byte-Bridge, kein SSH-Wissen nötig).
    ///
    /// Die Channel-ID wird in `tunnel_channels` vermerkt, damit
    /// `data` die Bytes nicht als Echo-Shell zurückspiegelt (das war
    /// die Ursache des früheren „Bad packet size“-Fehlers, s.
    /// `docs/adr/0008-russh-nested-tunnel-limitation.md`, Update 2026-10-09).
    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host_to_connect: &str,
        port_to_connect: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        let target = format!("{host_to_connect}:{port_to_connect}");
        match TcpStream::connect(&target).await {
            Ok(mut tcp) => {
                let _ = tcp.set_nodelay(true);
                reply.accept().await;
                self.no_echo.insert(channel.id());
                let mut channel_stream = channel.into_stream();
                tokio::spawn(async move {
                    let _ = tokio::io::copy_bidirectional(&mut channel_stream, &mut tcp).await;
                });
            }
            Err(_) => {
                // `reply` einfach droppen -> automatische Ablehnung laut
                // Doc-Kommentar, kein Panic.
                drop(reply);
            }
        }
        Ok(())
    }

    async fn signal(
        &mut self,
        _channel: ChannelId,
        _signal: russh::Sig,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.sftp_open_signals.signal_received.raise();
        Ok(())
    }

    /// Issue #1846: tells the cancellation tests that the client closed a
    /// watched channel.
    async fn channel_close(
        &mut self,
        channel_id: ChannelId,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        if self.refused_pty.contains(&channel_id) {
            self.refused_pty_channel.mark_closed();
        }
        if self.watched_channels.contains(&channel_id) || self.close_watched.contains(&channel_id) {
            self.sftp_open_signals.channel_closed.raise();
        }
        Ok(())
    }

    /// Spec 0020, Abschnitt 3/6: `sftp`-Subsystem — bedient von
    /// [`SftpTestHandler`] gegen `self.sftp_root`. `russh_sftp::server::run`
    /// spawnt seine eigene Verarbeitungsschleife und kehrt sofort zurück
    /// (s. dessen Quelltext) — blockiert hier also nicht die Bearbeitung
    /// anderer, gleichzeitig offener Channels derselben Verbindung (z. B.
    /// ein parallel offenes Exec/PTY).
    async fn subsystem_request(
        &mut self,
        channel_id: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if self.silent_subsystem {
            self.watched_channels.insert(channel_id);
            self.sftp_open_signals.subsystem_requested.raise();
            return Ok(());
        }
        if name != "sftp" {
            session.channel_failure(channel_id)?;
            return Ok(());
        }
        match self.sftp_mode {
            SftpMode::Normal | SftpMode::SlowOpen(_) => {}
            SftpMode::AcceptAndStall => {
                session.channel_success(channel_id)?;
                self.watched_channels.insert(channel_id);
                self.sftp_open_signals.subsystem_accepted.raise();
                return Ok(());
            }
            SftpMode::CloseInsteadOfReply => {
                session.close(channel_id)?;
                return Ok(());
            }
            SftpMode::CloseAfterAccept => {
                session.channel_success(channel_id)?;
                session.close(channel_id)?;
                return Ok(());
            }
            SftpMode::SlowReply(secs) => {
                tokio::time::sleep(std::time::Duration::from_secs(secs)).await;
            }
        }
        let Some(channel) = self.channels.remove(&channel_id) else {
            session.channel_failure(channel_id)?;
            return Ok(());
        };
        session.channel_success(channel_id)?;
        self.no_echo.insert(channel_id);
        let handler = SftpTestHandler {
            root: self.sftp_root.clone(),
            open_files: HashMap::new(),
            open_dirs: HashMap::new(),
            next_handle: 0,
            // Das normale Subsystem bewegt den Zähler aus T14 nicht.
            closed: None,
            setstat_mode: self.setstat_mode.clone(),
        };
        russh_sftp::server::run(channel.into_stream(), handler).await;
        Ok(())
    }
}

/// Issue #1721: `rest` is `<kind> <n>`; see the `open-server-channels` exec
/// command.
fn spawn_server_channel_opens(handle: russh::server::Handle, channel: ChannelId, rest: &str) {
    let mut parts = rest.split(' ');
    let kind = parts.next().unwrap_or("").to_string();
    let count: usize = parts.next().and_then(|n| n.parse().ok()).unwrap_or(0);
    // Parsed before spawning, so a typo fails at once instead of after the
    // client's timeout; the task then matches exhaustively.
    enum Kind {
        X11,
        Agent,
        Session,
        DirectTcpip,
        DirectStreamlocal,
        ForwardedTcpip,
        ForwardedStreamlocal,
    }
    let kind = match kind.as_str() {
        "x11" => Kind::X11,
        "agent" => Kind::Agent,
        "session" => Kind::Session,
        "direct-tcpip" => Kind::DirectTcpip,
        "direct-streamlocal" => Kind::DirectStreamlocal,
        "forwarded-tcpip" => Kind::ForwardedTcpip,
        "forwarded-streamlocal" => Kind::ForwardedStreamlocal,
        other => panic!("unknown server channel kind {other:?}"),
    };
    tokio::spawn(async move {
        let mut refused = 0usize;
        for _ in 0..count {
            let opened = match kind {
                Kind::X11 => handle.channel_open_x11("127.0.0.1", 6000).await,
                Kind::Agent => handle.channel_open_agent().await,
                Kind::Session => handle.channel_open_session().await,
                Kind::DirectTcpip => {
                    handle
                        .channel_open_direct_tcpip("localhost", 8080, "127.0.0.1", 40000)
                        .await
                }
                Kind::DirectStreamlocal => {
                    handle.channel_open_direct_streamlocal("/tmp/x.sock").await
                }
                Kind::ForwardedTcpip => {
                    handle
                        .channel_open_forwarded_tcpip("localhost", 8080, "127.0.0.1", 40000)
                        .await
                }
                Kind::ForwardedStreamlocal => {
                    handle
                        .channel_open_forwarded_streamlocal("/tmp/x.sock")
                        .await
                }
            };
            if matches!(
                opened,
                Err(russh::Error::ChannelOpenFailure(
                    russh::ChannelOpenFailure::AdministrativelyProhibited
                ))
            ) {
                refused += 1;
            }
        }
        let _ = handle
            .data(channel, format!("refused:{refused}\n").into_bytes())
            .await;
        let _ = handle.exit_status_request(channel, 0).await;
        let _ = handle.eof(channel).await;
        let _ = handle.close(channel).await;
    });
}

/// Bedient das `SSH_FXP_*`-Protokoll gegen ein echtes lokales Verzeichnis
/// (`root`) — SFTP-Pfade (`"/foo/bar"`) werden relativ dazu aufgelöst.
/// Deckt genau die Operationen ab, die [`ssh_manager_core::ssh::SftpSession`]
/// (Spec 0020, Abschnitt 3) braucht; alle anderen `Handler`-Methoden nutzen
/// die Trait-Defaults (liefern `StatusCode::OpUnsupported`).
struct SftpTestHandler {
    root: PathBuf,
    open_files: HashMap<String, fs::File>,
    open_dirs: HashMap<String, VecDeque<PathBuf>>,
    next_handle: u64,
    /// Spec 0085, A2.1/T14: `Some` für das SFTP-Subsystem eines über `exec`
    /// geöffneten Kanals. Das `Drop` dieses Handlers ist der Moment, in dem
    /// der Server das Ende dieses Kanals sieht: `russh_sftp::server::run`
    /// besitzt ihn, und seine Schleife endet, wenn der Kanal-Datenstrom
    /// endet.
    closed: Option<Arc<ExecChannelWatch>>,
    /// ADR 0122, R4 — s. [`SetstatModeWatch`].
    setstat_mode: Arc<SetstatModeWatch>,
}

impl Drop for SftpTestHandler {
    fn drop(&mut self) {
        if let Some(watch) = &self.closed {
            watch.mark_closed();
        }
    }
}

impl SftpTestHandler {
    fn resolve(&self, path: &str) -> PathBuf {
        let trimmed = path.trim_start_matches('/');
        if trimmed.is_empty() {
            self.root.clone()
        } else {
            self.root.join(trimmed)
        }
    }

    fn fresh_handle(&mut self) -> String {
        self.next_handle += 1;
        format!("h{}", self.next_handle)
    }
}

fn ok_status(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: "Ok".to_string(),
        language_tag: "en-US".to_string(),
    }
}

fn map_io_err(err: std::io::Error) -> StatusCode {
    match err.kind() {
        ErrorKind::NotFound => StatusCode::NoSuchFile,
        ErrorKind::PermissionDenied => StatusCode::PermissionDenied,
        _ => StatusCode::Failure,
    }
}

impl russh_sftp::server::Handler for SftpTestHandler {
    type Error = StatusCode;

    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported
    }

    async fn init(
        &mut self,
        _version: u32,
        _extensions: HashMap<String, String>,
    ) -> Result<Version, Self::Error> {
        Ok(Version::new())
    }

    async fn open(
        &mut self,
        id: u32,
        filename: String,
        pflags: OpenFlags,
        _attrs: FileAttributes,
    ) -> Result<SftpHandle, Self::Error> {
        let path = self.resolve(&filename);
        let std_opts: std::fs::OpenOptions = pflags.into();
        let tokio_opts: fs::OpenOptions = std_opts.into();
        let file = tokio_opts.open(&path).await.map_err(map_io_err)?;
        let handle = self.fresh_handle();
        self.open_files.insert(handle.clone(), file);
        Ok(SftpHandle { id, handle })
    }

    async fn close(&mut self, id: u32, handle: String) -> Result<Status, Self::Error> {
        // ADR 0122, R12: erst bestätigen, wenn zuvor gepufferte Schreiben
        // wirklich abgeschlossen sind — sonst kann ein direkt danach vom
        // Client gelesenes `on_disk` (außerhalb von SFTP, s.
        // `sftp_local_path`) auf noch nicht geschriebene Daten treffen (s.
        // `write` unten).
        if let Some(mut file) = self.open_files.remove(&handle) {
            file.flush().await.map_err(map_io_err)?;
        }
        self.open_dirs.remove(&handle);
        Ok(ok_status(id))
    }

    async fn read(
        &mut self,
        id: u32,
        handle: String,
        offset: u64,
        len: u32,
    ) -> Result<Data, Self::Error> {
        let file = self
            .open_files
            .get_mut(&handle)
            .ok_or(StatusCode::Failure)?;
        file.seek(std::io::SeekFrom::Start(offset))
            .await
            .map_err(map_io_err)?;
        let mut buf = vec![0u8; len as usize];
        let n = file.read(&mut buf).await.map_err(map_io_err)?;
        if n == 0 {
            return Err(StatusCode::Eof);
        }
        buf.truncate(n);
        Ok(Data { id, data: buf })
    }

    async fn write(
        &mut self,
        id: u32,
        handle: String,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, Self::Error> {
        let file = self
            .open_files
            .get_mut(&handle)
            .ok_or(StatusCode::Failure)?;
        file.seek(std::io::SeekFrom::Start(offset))
            .await
            .map_err(map_io_err)?;
        file.write_all(&data).await.map_err(map_io_err)?;
        // ADR 0122, R12: erst bestätigen, wenn die Daten tatsächlich
        // geschrieben sind — `tokio::fs::File` puffert sonst intern, ein
        // `write`/`close` ohne `flush` kann zurückkehren, bevor der Inhalt
        // für einen direkt danach lesenden Beobachter sichtbar ist.
        file.flush().await.map_err(map_io_err)?;
        Ok(ok_status(id))
    }

    async fn opendir(&mut self, id: u32, path: String) -> Result<SftpHandle, Self::Error> {
        let dir_path = self.resolve(&path);
        let mut entries = VecDeque::new();
        let mut read_dir = fs::read_dir(&dir_path).await.map_err(map_io_err)?;
        while let Some(entry) = read_dir.next_entry().await.map_err(map_io_err)? {
            entries.push_back(entry.path());
        }
        let handle = self.fresh_handle();
        self.open_dirs.insert(handle.clone(), entries);
        Ok(SftpHandle { id, handle })
    }

    async fn readdir(&mut self, id: u32, handle: String) -> Result<Name, Self::Error> {
        let entries = self.open_dirs.get_mut(&handle).ok_or(StatusCode::Failure)?;
        // Alle verbleibenden Einträge in einer Antwort zurückgeben (statt
        // z. B. nur einen); der nächste Aufruf liefert dann `Eof` — genügt
        // für die in Tests realistischen Verzeichnisgrößen und hält diesen
        // Test-Handler einfach.
        if entries.is_empty() {
            return Err(StatusCode::Eof);
        }
        let mut files = Vec::new();
        while let Some(entry_path) = entries.pop_front() {
            let name = entry_path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            let metadata = fs::metadata(&entry_path).await.map_err(map_io_err)?;
            files.push(SftpFile::new(name, FileAttributes::from(&metadata)));
        }
        Ok(Name { id, files })
    }

    async fn lstat(
        &mut self,
        id: u32,
        path: String,
    ) -> Result<russh_sftp::protocol::Attrs, Self::Error> {
        self.stat(id, path).await
    }

    async fn stat(
        &mut self,
        id: u32,
        path: String,
    ) -> Result<russh_sftp::protocol::Attrs, Self::Error> {
        let resolved = self.resolve(&path);
        let metadata = fs::metadata(&resolved).await.map_err(map_io_err)?;
        Ok(russh_sftp::protocol::Attrs {
            id,
            attrs: FileAttributes::from(&metadata),
        })
    }

    /// Spec 0054, Teil 3 (chmod): einzig die `permissions`-Bits werden
    /// angewendet (`std::fs::set_permissions`, unix-`mode`-Bits) — reicht
    /// für `test_sftp_set_permissions`, ein echter SFTP-Server würde hier
    /// auch `uid`/`gid`/Zeitstempel aus `attrs` anwenden, die
    /// `set_permissions`-Trait-Methode selbst setzt aber ohnehin nur
    /// `permissions` (s. `RusshSftpSession::set_permissions`).
    async fn setstat(
        &mut self,
        id: u32,
        path: String,
        attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        // ADR 0122, R4: für den Test auf allen Plattformen sichtbar machen,
        // was der Client tatsächlich sendet — unabhängig davon, ob dieser
        // Testserver es anwendet.
        self.setstat_mode.record(attrs.permissions);
        self.setstat_mode.record_ids(attrs.uid, attrs.gid);
        // Windows kennt keine Unix-`mode`-Bits; `path` bliebe dort sonst
        // unbenutzt (ADR 0122, R1) — der Testserver wendet dort schlicht
        // keine Rechte an, unverändert für Unix (Spec 0054, Teil 3).
        #[cfg(unix)]
        {
            if let Some(mode) = attrs.permissions {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(self.resolve(&path), std::fs::Permissions::from_mode(mode))
                    .await
                    .map_err(map_io_err)?;
            }
        }
        #[cfg(not(unix))]
        {
            let _ = &path;
        }
        Ok(ok_status(id))
    }

    async fn remove(&mut self, id: u32, filename: String) -> Result<Status, Self::Error> {
        fs::remove_file(self.resolve(&filename))
            .await
            .map_err(map_io_err)?;
        Ok(ok_status(id))
    }

    async fn mkdir(
        &mut self,
        id: u32,
        path: String,
        _attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        fs::create_dir(self.resolve(&path))
            .await
            .map_err(map_io_err)?;
        Ok(ok_status(id))
    }

    async fn rmdir(&mut self, id: u32, path: String) -> Result<Status, Self::Error> {
        fs::remove_dir(self.resolve(&path))
            .await
            .map_err(map_io_err)?;
        Ok(ok_status(id))
    }

    async fn rename(
        &mut self,
        id: u32,
        oldpath: String,
        newpath: String,
    ) -> Result<Status, Self::Error> {
        fs::rename(self.resolve(&oldpath), self.resolve(&newpath))
            .await
            .map_err(map_io_err)?;
        Ok(ok_status(id))
    }

    async fn realpath(&mut self, id: u32, path: String) -> Result<Name, Self::Error> {
        let normalized = if path.is_empty() || path == "." {
            "/".to_string()
        } else {
            path
        };
        Ok(Name {
            id,
            files: vec![SftpFile::dummy(normalized)],
        })
    }
}

/// Nur für Integrationstests, die sich per Pfad direkt gegen das
/// SFTP-Root eines laufenden Testservers verifizieren wollen (Roundtrip-
/// Assertions), ohne selbst SFTP zu sprechen.
pub fn sftp_local_path(server: &RunningTestServer, remote_path: &str) -> PathBuf {
    Path::new(server.sftp_root.path()).join(remote_path.trim_start_matches('/'))
}

/// The reply to a command without a behaviour of its own: its echo.
fn answer_exec(
    channel: ChannelId,
    command: &str,
    session: &mut Session,
) -> Result<(), russh::Error> {
    // Issue #2337: the channel stays open and nothing is sent.
    if command == "stay-open" {
        return Ok(());
    }
    // More messages than a russh channel buffers (100), and the channel stays
    // open: a client that does not read them stalls its connection.
    if command == "flood-unread" {
        for _ in 0..300 {
            session.data(channel, b"F".to_vec())?;
        }
        return Ok(());
    }
    session.data(channel, format!("echo:{command}\n").into_bytes())?;
    session.exit_status_request(channel, 0)?;
    session.eof(channel)?;
    session.close(channel)?;
    Ok(())
}
