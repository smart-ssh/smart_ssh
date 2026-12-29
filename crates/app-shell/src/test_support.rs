//! Spec 0084, A1/A5: Testhilfen, die bewusst NICHT hinter dem
//! `test-support`-Feature von `app-logic` liegen, sondern hier in
//! `app-shell` bleiben.
//!
//! `elevation` baut `BrowserAccess`-Werte (nur in `crate::commands::
//! elevation` konstruierbar, s. dortiger Kommentar) und Fixtures für den
//! erhöhten Dateibrowser-Kanal — ein Nachbau in `app-logic` würde genau die
//! Garantie unterlaufen, die Spec 0067 A herstellt ("KI und MCP erreichen
//! den erhöhten Kanal nie", Spec 0084 A1: "`app-logic` enthält keinen Typ,
//! keine Funktion und kein Feld, über das der erhöhte Kanal erreichbar
//! ist"). `MockAiProvider` steht ebenfalls hier, weil es außer von
//! `commands::ai_providers`s eigenem Test von nichts sonst gebraucht wird
//! (anders als die geteilten Doubles in `app_logic::test_support`, die
//! `app-logic`s eigene Module UND `app-shell` brauchen).

/// Spec 0050, Fund 3: fest verdrahteter Event-Stream, unabhängig vom
/// übergebenen `SessionContext` — reicht für
/// `commands::classify_credential_test_result`, das führende
/// Bestätigungsanfragen abbricht und `Retrying`, `ProviderActivity`,
/// `RequestUsage`, `Usage`, `WebActivity` und `WebContentIngested`
/// überspringt (zusammen höchstens 8) und dann das erste andere
/// Event auswertet (s. dortiger Doc-Kommentar). `ssh_manager_core::ai`
/// hat mit `MockAiProvider` (`crates/core/src/ai/tests.rs`) bereits ein
/// Äquivalent, das aber modul-privat ist (nur für Cores eigene Tests
/// gedacht) — dieselbe, hier lokal wiederholte Minimal-Implementierung
/// statt eines öffentlichen Exports nur für einen einzigen Testfall in
/// einer anderen Crate.
pub struct MockAiProvider {
    events: Vec<ssh_manager_core::ai::AiEvent>,
    resolved: std::sync::Mutex<Vec<(String, ssh_manager_core::ai::ConfirmationOutcome)>>,
}

impl MockAiProvider {
    pub fn new(events: Vec<ssh_manager_core::ai::AiEvent>) -> Self {
        Self {
            events,
            resolved: Default::default(),
        }
    }

    /// Confirmation answers the code under test gave, in order.
    pub fn resolved(&self) -> Vec<(String, ssh_manager_core::ai::ConfirmationOutcome)> {
        self.resolved.lock().unwrap().clone()
    }
}

impl ssh_manager_core::ai::AiProvider for MockAiProvider {
    fn send(
        &self,
        _context: ssh_manager_core::ai::RedactedContext,
    ) -> std::pin::Pin<Box<dyn futures::Stream<Item = ssh_manager_core::ai::AiEvent> + Send>> {
        Box::pin(futures::stream::iter(self.events.clone()))
    }

    fn resolve_confirmation(
        &self,
        request_id: &str,
        outcome: ssh_manager_core::ai::ConfirmationOutcome,
    ) {
        self.resolved
            .lock()
            .unwrap()
            .push((request_id.to_string(), outcome));
    }
}

/// Spec 0067/0084: geteilte Test-Bausteine für den erhöhten
/// Dateibrowser-Kanal — Sitzung, `SessionManager` und Zuordnung gehören
/// dafür zusammen (Spec 0084, A1: der Kanal hängt nicht mehr am
/// `Session`-Wert). Geteilt statt je Testmodul neu, weil sowohl
/// `crate::elevated_sftp` (Ein-/Ausschalten, A2) als auch
/// `crate::commands::elevation` (Kanalwahl, Widerruf beim Zugriff) denselben
/// Aufbau brauchen — dieselbe Begründung wie beim Moduldoc oben.
#[path = "test_support/tests_log_capture.rs"]
pub(crate) mod log_capture;

pub(crate) mod elevation {
    use std::sync::{Arc, Mutex as StdMutex};

    use async_trait::async_trait;
    use ssh_manager_core::ssh::mock::MockSftpSession;
    use ssh_manager_core::ssh::{
        CommandOutput, InteractiveShell, PtySize, SftpSession, SshError, SshTransport,
    };

    use app_logic::session::{Session, SessionManager};
    use app_logic::state::SessionId;

    use crate::commands::BrowserAccess;
    use crate::elevated_sftp::{ElevatedSftpRegistry, ElevationContext};

    pub(crate) const PATH: &str = "/usr/lib/openssh/sftp-server";

    pub(crate) fn access() -> BrowserAccess {
        BrowserAccess::for_tests()
    }

    /// Beantwortet die Probe-Kommandos nach Präfix und zeichnet alle
    /// Kommandos sowie Exec-SFTP-Starts auf.
    pub(crate) struct ProbeTransport {
        probe: CommandOutput,
        sudo_check: CommandOutput,
        /// Antwort auf die Eigentümer-/Rechte-Prüfung von `sftp-server`
        /// (Spec 0067, A3); Standard: `SAFE`.
        pub(crate) safety: CommandOutput,
        /// The safety check itself fails at the transport (no output at all).
        pub(crate) safety_transport_error: bool,
        pub(crate) start_fails: bool,
        log: Arc<StdMutex<Vec<String>>>,
        /// Spec 0084, T8/T8b: meldet, dass das Öffnen des erhöhten Kanals
        /// erreicht ist — also alle Proben durch sind und nur noch der
        /// Eintrag in die Zuordnung fehlt.
        pub(crate) open_reached: Option<Arc<tokio::sync::Notify>>,
        /// Spec 0084, T8/T8b: hält das Öffnen dort an, bis der Test
        /// freigibt.
        pub(crate) open_gate: Option<Arc<tokio::sync::Notify>>,
        /// Spec 0085, T4: die Kanäle, die dieser Transport der Reihe nach
        /// herausgibt — nötig, wenn ein Test ein **Neu-Aktivieren** über den
        /// echten Weg fahren will und dabei den ersten Kanal weiter
        /// beobachtet (er darf danach keine Operation mehr sehen) und den
        /// zweiten ebenfalls (er darf gar keine sehen). Ist die Reihe leer,
        /// kommt wie bisher ein frisches `MockSftpSession`.
        prepared_channels: Arc<StdMutex<std::collections::VecDeque<Box<dyn SftpSession>>>>,
        /// Issue #1191: how the password path ends; `None` = success.
        pub(crate) password_failure: Option<fn() -> ssh_manager_core::ssh::SudoPromptError>,
        /// Issue #1192: `password_failure` only applies to a command with the
        /// logging arguments (the plain retry then succeeds).
        pub(crate) password_failure_only_logging: bool,
        /// Issue #1192: answer to `sudo -l` for the logging variant, if it
        /// differs from `sudo_check` (which then answers the plain one).
        pub(crate) logging_check: Option<CommandOutput>,
        /// Issue #1191: every password the password path received.
        pub(crate) received_passwords: Arc<StdMutex<Vec<String>>>,
        /// Issue #2337: a request whose log entry starts with this is never
        /// answered; the `Notify` reports that it reached the transport.
        pub(crate) stall_on: Option<(&'static str, Arc<tokio::sync::Notify>)>,
    }

    impl ProbeTransport {
        fn log_entry(&self, entry: String) -> impl std::future::Future<Output = ()> {
            let stall = self
                .stall_on
                .as_ref()
                .filter(|(prefix, _)| entry.starts_with(prefix))
                .map(|(_, reached)| reached.clone());
            self.log.lock().unwrap().push(entry);
            async move {
                if let Some(reached) = stall {
                    reached.notify_one();
                    std::future::pending::<()>().await;
                }
            }
        }
    }

    pub(crate) fn output(exit: i32, stdout: &str, stderr: &str) -> CommandOutput {
        CommandOutput {
            stdout: stdout.as_bytes().to_vec(),
            stderr: stderr.as_bytes().to_vec(),
            exit_code: Some(exit),
            truncated: false,
        }
    }

    #[async_trait]
    impl SshTransport for ProbeTransport {
        async fn execute(&mut self, command: &str) -> Result<CommandOutput, SshError> {
            self.log_entry(format!("exec:{command}")).await;
            if command.contains("-prune") {
                if self.safety_transport_error {
                    return Err(SshError::ChannelError("safety probe lost".to_string()));
                }
                Ok(self.safety.clone())
            } else if ["rm -rf --", "chmod -R --", "chown -R -P"]
                .iter()
                .any(|tool| command.contains(tool))
            {
                // Spec 0054, part 3: the server-side recursive change is not
                // allowed here (sudo refuses: exit 1 without the start marker, so
                // nothing ran), so the browser
                // tests run the checked steps.
                Ok(CommandOutput {
                    stdout: Vec::new(),
                    stderr: b"not allowed".to_vec(),
                    exit_code: Some(1),
                    truncated: false,
                })
            } else if command.contains("sudo -n") && command.contains(" -l ") {
                match &self.logging_check {
                    Some(logging) if command.ends_with("-l INFO -f AUTHPRIV") => {
                        Ok(logging.clone())
                    }
                    _ => Ok(self.sudo_check.clone()),
                }
            } else {
                Ok(self.probe.clone())
            }
        }
        async fn open_shell(
            &mut self,
            _size: PtySize,
        ) -> Result<Box<dyn InteractiveShell>, SshError> {
            unreachable!()
        }
        async fn open_sftp_via_exec(
            &mut self,
            command: &str,
        ) -> Result<Box<dyn SftpSession>, SshError> {
            self.log_entry(format!("sftp-exec:{command}")).await;
            if let Some(reached) = &self.open_reached {
                reached.notify_one();
            }
            if let Some(gate) = &self.open_gate {
                gate.notified().await;
            }
            if self.start_fails {
                Err(SshError::ChannelError(
                    "SFTP-Init fehlgeschlagen".to_string(),
                ))
            } else {
                match self.prepared_channels.lock().unwrap().pop_front() {
                    Some(channel) => Ok(channel),
                    None => Ok(Box::new(MockSftpSession::new())),
                }
            }
        }
        async fn open_sftp_via_exec_with_sudo_password(
            &mut self,
            command: &str,
            _marker: &str,
            password: &secrecy::SecretString,
        ) -> Result<Box<dyn SftpSession>, ssh_manager_core::ssh::SudoPromptError> {
            self.received_passwords
                .lock()
                .unwrap()
                .push(secrecy::ExposeSecret::expose_secret(password).to_string());
            self.log_entry(format!("sftp-exec-pw:{command}")).await;
            let applies =
                !self.password_failure_only_logging || command.ends_with("-l INFO -f AUTHPRIV");
            match self.password_failure.filter(|_| applies) {
                Some(make) => Err(make()),
                None => Ok(Box::new(MockSftpSession::new())),
            }
        }
        async fn disconnect(&mut self) -> Result<(), SshError> {
            Ok(())
        }
    }

    pub(crate) fn transport(
        probe: CommandOutput,
        sudo_check: CommandOutput,
    ) -> (ProbeTransport, Arc<StdMutex<Vec<String>>>) {
        let log = Arc::new(StdMutex::new(Vec::new()));
        (
            ProbeTransport {
                probe,
                sudo_check,
                safety: output(0, "SAFE\n", ""),
                safety_transport_error: false,
                start_fails: false,
                log: log.clone(),
                open_reached: None,
                open_gate: None,
                prepared_channels: Arc::new(StdMutex::new(std::collections::VecDeque::new())),
                password_failure: None,
                password_failure_only_logging: false,
                logging_check: None,
                received_passwords: Arc::new(StdMutex::new(Vec::new())),
                stall_on: None,
            },
            log,
        )
    }

    /// Eine geglückte Probe plus geglückte sudo-Prüfung.
    pub(crate) fn working_probes() -> (CommandOutput, CommandOutput) {
        (
            output(0, "/usr/lib/openssh/sftp-server\n", ""),
            output(0, PATH, ""),
        )
    }

    /// Ein Transport, der jede Aktivierung gelingen lässt.
    pub(crate) fn working_transport() -> ProbeTransport {
        let (probe, check) = working_probes();
        transport(probe, check).0
    }

    /// Sitzung + `SessionManager` + Zuordnung, wie die Tauri-Befehle sie zur
    /// Laufzeit vorfinden.
    pub(crate) struct ElevationFixture {
        pub(crate) sessions: SessionManager,
        pub(crate) registry: ElevatedSftpRegistry,
        pub(crate) session_id: SessionId,
        pub(crate) session: Arc<Session>,
    }

    pub(crate) fn fixture(transport: Box<dyn SshTransport>) -> ElevationFixture {
        fixture_with_sudo_password(transport, None)
    }

    /// Issue #1191: like [`fixture`], with a stored sudo password.
    pub(crate) fn fixture_with_sudo_password(
        transport: Box<dyn SshTransport>,
        password: Option<&str>,
    ) -> ElevationFixture {
        let sessions = SessionManager::new();
        // Spec 0084, A5: `session_with_transport` baut den `Session`-
        // Struct-Literal drüben in `app_logic::test_support` — der eine
        // kanonische Bauplan, statt ihn hier ein zweites Mal zu pflegen.
        let mut session = app_logic::test_support::session_with_transport(transport);
        if let Some(password) = password {
            session.set_sudo_password_for_tests(Some(secrecy::SecretString::from(
                password.to_string(),
            )));
        }
        let session = Arc::new(session);
        let session_id = SessionId::new_v4();
        sessions.insert(session_id, session.clone());
        ElevationFixture {
            sessions,
            registry: ElevatedSftpRegistry::default(),
            session_id,
            session,
        }
    }

    /// Spec 0085, T4: wie [`fixture`], aber jede Aktivierung gelingt und gibt
    /// der Reihe nach die übergebenen Kanäle heraus.
    pub(crate) fn fixture_with_channels(channels: Vec<Box<dyn SftpSession>>) -> ElevationFixture {
        let mut transport = working_transport();
        transport.prepared_channels = Arc::new(StdMutex::new(channels.into()));
        fixture(Box::new(transport))
    }

    impl ElevationFixture {
        pub(crate) fn ctx(&self) -> ElevationContext<'_> {
            ElevationContext {
                sessions: &self.sessions,
                registry: &self.registry,
                session_id: self.session_id,
                session: &self.session,
            }
        }

        /// Ist für diese Sitzung ein erhöhter Kanal eingetragen und belegt?
        pub(crate) async fn is_active(&self) -> bool {
            match self.registry.slot(self.session_id, &access()) {
                Some(slot) => slot.lock_owned(&access()).await.is_some(),
                None => false,
            }
        }
    }
}

/// Issue #114: Warten auf ein Ereignis statt auf ein festes Zeitbudget, für
/// die Tests des erhöhten Kanals (`commands::elevation`,
/// `commands::sftp::revocation_tests`).
///
/// Die Tests dort warteten in festen 5-s-Fristen und scheiterten unter der
/// Last eines vollen `cargo test --workspace` gelegentlich, obwohl das
/// erwartete Ereignis nur später kam. Hier wartet jeder Test auf das
/// Ereignis selbst; [`HANG_GUARD`] greift nur, wenn es nie kommt, und die
/// Meldung nennt dann das erwartete Ereignis und listet auf, was
/// stattdessen ankam (dasselbe Muster wie `chat_turn::test_events`,
/// Issue #2).
pub(crate) mod waiting {
    use std::future::Future;
    use std::time::Duration;

    use app_logic::events::{EventEmitter, TestEmitter};
    use tokio::sync::Notify;

    /// Obergrenze gegen Hängen. Großzügig, weil der gute Fall sofort endet:
    /// sie entscheidet nie über Bestehen oder Scheitern eines korrekten
    /// Ablaufs, nur darüber, wann ein kaputter sichtbar abbricht. Deutlich
    /// über den alten 5 s, damit eine Verzögerung am erwarteten Ereignis
    /// (Verzögerungsprobe, ADR 0122) keinen falschen Fehlschlag auslöst.
    pub(crate) const HANG_GUARD: Duration = Duration::from_secs(60);

    /// Längste Payload-Darstellung je Event in der Fehlermeldung.
    const MAX_PAYLOAD_CHARS: usize = 300;

    /// Wartet höchstens [`HANG_GUARD`] auf `fut`. Läuft die Zeit ab, scheitert
    /// der Test mit einer Meldung, die `expected` nennt und `received()`
    /// (was bis dahin tatsächlich ankam) auflistet.
    pub(crate) async fn expect_within<F: Future>(
        expected: &str,
        received: impl FnOnce() -> String,
        fut: F,
    ) -> F::Output {
        match tokio::time::timeout(HANG_GUARD, fut).await {
            Ok(output) => output,
            Err(_) => panic!("{}", timeout_message(expected, &received())),
        }
    }

    fn timeout_message(expected: &str, received: &str) -> String {
        format!(
            "Zeitüberschreitung nach {} s beim Warten auf erwartetes Ereignis: {expected}\n\
             Stattdessen empfangen: {received}",
            HANG_GUARD.as_secs()
        )
    }

    /// Alle Events eines [`TestEmitter`] in Sende-Reihenfolge, lange
    /// Payloads gekürzt — für `received` in [`expect_within`].
    pub(crate) fn render_events(emitter: &TestEmitter) -> String {
        // Vergiftete Sperre (ein anderer Task ist mit ihr gepanickt): die
        // Liste trotzdem zeigen statt einer zweiten, nichtssagenden Panik.
        let events = emitter
            .events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if events.is_empty() {
            return "(keine Events)".to_string();
        }
        let mut rendered = format!("{} Events:", events.len());
        for (index, (name, payload)) in events.iter().enumerate() {
            let mut payload = payload.to_string();
            if payload.chars().count() > MAX_PAYLOAD_CHARS {
                payload = payload.chars().take(MAX_PAYLOAD_CHARS).collect::<String>() + "…";
            }
            rendered.push_str(&format!("\n  {}. {name}: {payload}", index + 1));
        }
        rendered
    }

    /// [`TestEmitter`], der jedes gesendete Event zusätzlich meldet. Ein
    /// Test wartet damit auf ein Event, statt die Liste in einer
    /// `yield_now`-Schleife abzufragen.
    #[derive(Default)]
    pub(crate) struct NotifyingEmitter {
        pub(crate) inner: TestEmitter,
        emitted: Notify,
    }

    impl EventEmitter for NotifyingEmitter {
        fn emit_event(&self, event: &str, payload: serde_json::Value) {
            self.inner.emit_event(event, payload);
            self.emitted.notify_waiters();
        }
    }

    impl NotifyingEmitter {
        /// Wartet, bis ein Event namens `name` gesendet wurde, und gibt
        /// dessen (erste) Payload zurück. Scheitert nach [`HANG_GUARD`] mit
        /// der Liste der stattdessen gesendeten Events.
        pub(crate) async fn wait_for_event(&self, name: &str) -> serde_json::Value {
            expect_within(name, || render_events(&self.inner), async {
                loop {
                    // `notified()` vor der Prüfung anlegen, sonst ginge
                    // ein Event zwischen Prüfung und `await` verloren.
                    let notified = self.emitted.notified();
                    if let Some(payload) = self.find(name) {
                        return payload;
                    }
                    notified.await;
                }
            })
            .await
        }

        fn find(&self, name: &str) -> Option<serde_json::Value> {
            self.inner
                .events
                .lock()
                .unwrap()
                .iter()
                .find(|(event, _)| event == name)
                .map(|(_, payload)| payload.clone())
        }
    }

    #[tokio::test]
    async fn test_wait_for_event_returns_an_event_sent_after_waiting_began() {
        let emitter = std::sync::Arc::new(NotifyingEmitter::default());
        let sender = emitter.clone();
        let send = tokio::spawn(async move {
            sender.emit_event("chat-text-delta", serde_json::json!({"text": "a"}));
            sender.emit_event("chat-action-proposed", serde_json::json!({"actionId": "x"}));
        });
        let payload = emitter.wait_for_event("chat-action-proposed").await;
        assert_eq!(payload["actionId"], "x");
        send.await.unwrap();
    }

    /// Die Meldung nennt das erwartete Ereignis und listet die empfangenen
    /// Events auf. `start_paused`, damit die Obergrenze ohne echte Wartezeit
    /// abläuft.
    #[tokio::test(start_paused = true)]
    async fn test_a_missing_event_names_the_expected_event_and_lists_the_received_ones() {
        let emitter = std::sync::Arc::new(NotifyingEmitter::default());
        emitter.emit_event("chat-text-delta", serde_json::json!({"text": "hallo"}));
        let waiting = emitter.clone();
        let outcome =
            tokio::spawn(async move { waiting.wait_for_event("chat-action-result").await }).await;

        let message = outcome
            .expect_err("das Warten muss an der Obergrenze scheitern")
            .into_panic()
            .downcast::<String>()
            .map(|message| *message)
            .expect("panic!-Meldung mit Format-Argumenten ist ein String");
        assert!(message.contains("chat-action-result"), "{message}");
        assert!(
            message.contains(r#"1. chat-text-delta: {"text":"hallo"}"#),
            "{message}"
        );
    }

    #[test]
    fn test_render_events_says_none_and_truncates_long_payloads() {
        assert_eq!(render_events(&TestEmitter::default()), "(keine Events)");
        let long = TestEmitter::default();
        long.emit_event("chat-text-delta", serde_json::json!("a".repeat(1000)));
        let rendered = render_events(&long);
        assert!(rendered.ends_with('…'), "{rendered}");
        assert!(rendered.len() < 600, "{rendered}");
    }
}
