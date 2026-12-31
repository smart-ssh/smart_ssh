use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex as StdMutex;

use super::*;
use crate::backend::ServerSummary;

type RecordedCall = (ServerId, AiAction, Option<String>);

/// Test-Double für [`McpBackend`]: zeichnet jeden `propose_action`-Aufruf
/// auf (für die Mapping-Tests) und liefert ein konfigurierbares
/// Ergebnis — entweder sofort, mit künstlicher Verzögerung (Timeout-Test)
/// oder als `LookupError::UnknownServer` (Allow-Listen-Test).
struct MockBackend {
    servers: Vec<ServerSummary>,
    unknown: bool,
    outcome: ActionOutcome,
    delay: Option<Duration>,
    recorded: Arc<StdMutex<Vec<RecordedCall>>>,
    /// Wird erst NACH `delay` auf `true` gesetzt — beweist im
    /// Timeout-Test, dass der Hintergrund-Aufruf trotz
    /// Tool-Call-Timeout tatsächlich zu Ende lief (Spec 0028,
    /// Abschnitt 7), statt beim Timeout abgebrochen zu werden.
    completed: Arc<AtomicBool>,
    /// Issue #1630: fire the approval signal first, then wait for this
    /// release (the "approved, command still running" case).
    approve_then_wait: Option<Arc<tokio::sync::Notify>>,
}

impl MockBackend {
    fn new(outcome: ActionOutcome) -> Self {
        Self {
            servers: Vec::new(),
            unknown: false,
            outcome,
            delay: None,
            recorded: Arc::new(StdMutex::new(Vec::new())),
            completed: Arc::new(AtomicBool::new(false)),
            approve_then_wait: None,
        }
    }

    fn unknown_server() -> Self {
        Self {
            unknown: true,
            ..Self::new(ActionOutcome::Approved {
                details: None,
                summary: String::new(),
            })
        }
    }

    fn with_servers(mut self, servers: Vec<ServerSummary>) -> Self {
        self.servers = servers;
        self
    }

    fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = Some(delay);
        self
    }
}

#[async_trait::async_trait]
impl McpBackend for MockBackend {
    fn spawn_tool_call(&self, task: ssh_manager_core::ssh::BoxedTask) -> bool {
        tokio::spawn(task);
        true
    }

    async fn list_servers(&self) -> Vec<ServerSummary> {
        self.servers.clone()
    }

    async fn server_notes(&self, server_id: ServerId) -> Result<String, LookupError> {
        if self.unknown {
            return Err(LookupError::UnknownServer);
        }
        Ok(format!("Notizen für {}", server_id.0))
    }

    async fn propose_action(
        &self,
        server_id: ServerId,
        action: AiAction,
        client_name: Option<String>,
        approved: crate::extension::ApprovalSignal,
    ) -> Result<ActionOutcome, LookupError> {
        self.recorded
            .lock()
            .unwrap()
            .push((server_id, action, client_name));
        if let Some(release) = &self.approve_then_wait {
            approved.approve(crate::extension::Approval::Other);
            release.notified().await;
        }
        if let Some(delay) = self.delay {
            tokio::time::sleep(delay).await;
        }
        self.completed.store(true, Ordering::SeqCst);
        if self.unknown {
            return Err(LookupError::UnknownServer);
        }
        Ok(self.outcome.clone())
    }
}

fn server(backend: MockBackend, confirm_timeout: Duration) -> (SmartSshMcpServer, Arc<AtomicBool>) {
    let completed = backend.completed.clone();
    (
        SmartSshMcpServer::new(Arc::new(backend), confirm_timeout),
        completed,
    )
}

fn some_id() -> String {
    Uuid::new_v4().to_string()
}

#[tokio::test]
async fn test_propose_command_maps_to_suggest_command_action() {
    let backend = MockBackend::new(ActionOutcome::Approved {
        details: None,
        summary: "ok".to_string(),
    });
    let recorded = backend.recorded.clone();
    let (server, _) = server(backend, Duration::from_secs(5));
    let id = some_id();

    server
        .run_confirmable(
            "propose_command",
            &id,
            AiAction::SuggestCommand {
                command: "uname -a".to_string(),
            },
            None,
        )
        .await
        .unwrap();

    let calls = recorded.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert!(matches!(
        &calls[0].1,
        AiAction::SuggestCommand { command } if command == "uname -a"
    ));
}

#[tokio::test]
async fn test_read_remote_file_maps_to_read_remote_file_action() {
    let backend = MockBackend::new(ActionOutcome::Approved {
        details: None,
        summary: "ok".to_string(),
    });
    let recorded = backend.recorded.clone();
    let (server, _) = server(backend, Duration::from_secs(5));

    server
        .run_confirmable(
            "read_remote_file",
            &some_id(),
            AiAction::ReadRemoteFile {
                path: "/etc/nginx/nginx.conf".to_string(),
            },
            None,
        )
        .await
        .unwrap();

    let calls = recorded.lock().unwrap();
    assert!(matches!(
        &calls[0].1,
        AiAction::ReadRemoteFile { path } if path == "/etc/nginx/nginx.conf"
    ));
}

#[tokio::test]
async fn test_write_remote_file_maps_to_write_remote_file_action() {
    let backend = MockBackend::new(ActionOutcome::Approved {
        details: None,
        summary: "ok".to_string(),
    });
    let recorded = backend.recorded.clone();
    let (server, _) = server(backend, Duration::from_secs(5));

    server
        .run_confirmable(
            "write_remote_file",
            &some_id(),
            AiAction::WriteRemoteFile {
                path: "/etc/nginx/nginx.conf".to_string(),
                content: "server {}".to_string(),
            },
            None,
        )
        .await
        .unwrap();

    let calls = recorded.lock().unwrap();
    assert!(matches!(
        &calls[0].1,
        AiAction::WriteRemoteFile { path, content }
            if path == "/etc/nginx/nginx.conf" && content == "server {}"
    ));
}

#[tokio::test]
async fn test_propose_note_update_maps_to_current_server_target() {
    let backend = MockBackend::new(ActionOutcome::Approved {
        details: None,
        summary: "ok".to_string(),
    });
    let recorded = backend.recorded.clone();
    let (server, _) = server(backend, Duration::from_secs(5));

    server
        .run_confirmable(
            "propose_note_update",
            &some_id(),
            AiAction::ProposeNoteUpdate {
                target: NoteTargetSelector::CurrentServer,
                new_content: "gepatcht am 2026-09-03".to_string(),
            },
            Some("Claude Code".to_string()),
        )
        .await
        .unwrap();

    let calls = recorded.lock().unwrap();
    assert!(matches!(
        &calls[0].1,
        AiAction::ProposeNoteUpdate { target: NoteTargetSelector::CurrentServer, new_content }
            if new_content == "gepatcht am 2026-09-03"
    ));
    assert_eq!(calls[0].2.as_deref(), Some("Claude Code"));
}

/// Spec 0028, Abschnitt 6: ein nicht auf der Allow-Liste stehender (oder
/// tatsächlich nicht existierender) Server liefert "unbekannter
/// Server", nie eine Formulierung, die auf "existiert, aber
/// verweigert" hindeutet — sonst wäre die Existenz nicht freigegebener
/// Server über die Fehlermeldung erkennbar.
#[tokio::test]
async fn test_unknown_server_yields_unbekannter_server_not_access_denied() {
    let (server, _) = server(MockBackend::unknown_server(), Duration::from_secs(5));

    let result = server
        .run_confirmable(
            "propose_command",
            &some_id(),
            AiAction::SuggestCommand {
                command: "ls".to_string(),
            },
            None,
        )
        .await
        .unwrap();

    assert_eq!(result.is_error, Some(true));
    let text = tool_result_text(&result);
    assert!(text.contains("unbekannter Server"), "war: {text}");
    assert!(!text.to_lowercase().contains("zugriff verweigert"));
}

/// Spec 0028, Abschnitt 5 (Regressionstest gehört zur eigentlichen
/// Downgrade-Durchsetzung — siehe
/// `app-shell::orchestration::tests::test_mcp_origin_downgrades_autoexec_to_confirm`,
/// die die reale Filter-Engine/`handle_action_proposed`-Logik prüft;
/// hier wird nur sichergestellt, dass diese Crate selbst keinen
/// zweiten, das Downgrade umgehenden Ausführungspfad hat — die
/// `AiAction` geht unverändert und ohne eigene Vorab-Auswertung an
/// [`McpBackend::propose_action`].)
#[tokio::test(start_paused = true)]
async fn test_confirm_timeout_returns_timeout_message_without_cancelling_backend_call() {
    let backend = MockBackend::new(ActionOutcome::Approved {
        details: None,
        summary: "zu spät".to_string(),
    })
    .with_delay(Duration::from_millis(150));
    let (server, completed) = server(backend, Duration::from_millis(20));

    let result = server
        .run_confirmable(
            "propose_command",
            &some_id(),
            AiAction::SuggestCommand {
                command: "long-running-thing".to_string(),
            },
            None,
        )
        .await
        .unwrap();

    assert_eq!(result.is_error, Some(true));
    assert!(tool_result_text(&result).contains(TIMEOUT_MESSAGE));
    assert!(
        !completed.load(Ordering::SeqCst),
        "Backend-Aufruf sollte beim Timeout noch nicht fertig sein"
    );

    // Der Hintergrund-Aufruf läuft unabhängig vom bereits
    // zurückgegebenen Timeout weiter — nach Ablauf der künstlichen
    // Verzögerung muss er trotzdem durchgelaufen sein.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        completed.load(Ordering::SeqCst),
        "Backend-Aufruf hätte im Hintergrund trotzdem zu Ende laufen müssen"
    );
}

/// Issue #1630: once the action is approved, the confirmation timeout no
/// longer applies; the tool call returns the real outcome even when the
/// execution outlasts the timeout. Runs on paused tokio time, so it does
/// not depend on real-clock scheduling: the clock only advances once every
/// task is idle, i.e. after the approval signal was delivered.
#[tokio::test(start_paused = true)]
async fn test_approved_action_running_longer_than_confirm_timeout_returns_outcome() {
    let release = Arc::new(tokio::sync::Notify::new());
    let mut backend = MockBackend::new(ActionOutcome::Approved {
        details: None,
        summary: "echtes Ergebnis".to_string(),
    });
    backend.approve_then_wait = Some(release.clone());
    let timeout = Duration::from_millis(300);
    let (server, _) = server(backend, timeout);

    let id = some_id();
    let call = server.run_confirmable(
        "propose_command",
        &id,
        AiAction::SuggestCommand {
            command: "sleep 600".to_string(),
        },
        None,
    );
    // Release the "command" only after the confirmation timeout has
    // passed twice over.
    let release_later = async {
        tokio::time::sleep(timeout * 2).await;
        release.notify_one();
    };
    let (result, ()) = tokio::join!(call, release_later);
    let result = result.unwrap();

    assert_ne!(result.is_error, Some(true));
    let text = tool_result_text(&result);
    assert!(text.contains("echtes Ergebnis"), "got: {text}");
    assert!(!text.contains(TIMEOUT_MESSAGE));
}

#[tokio::test]
async fn test_list_servers_returns_configured_servers() {
    let backend = MockBackend::new(ActionOutcome::Approved {
        details: None,
        summary: String::new(),
    })
    .with_servers(vec![ServerSummary {
        id: ServerId(Uuid::new_v4()),
        name: "web-01".to_string(),
    }]);
    let (server, _) = server(backend, Duration::from_secs(5));

    let result = server.list_servers().await.unwrap();
    let text = tool_result_text(&result);
    assert!(text.contains("web-01"));
}

#[tokio::test]
async fn test_get_server_notes_unknown_server_yields_unbekannter_server() {
    let (server, _) = server(MockBackend::unknown_server(), Duration::from_secs(5));

    let result = server
        .get_server_notes(Parameters(GetServerNotesArgs {
            server_id: some_id(),
        }))
        .await
        .unwrap();

    assert_eq!(result.is_error, Some(true));
    assert!(tool_result_text(&result).contains("unbekannter Server"));
}

#[tokio::test]
async fn test_get_server_notes_success() {
    let (server, _) = server(
        MockBackend::new(ActionOutcome::Approved {
            details: None,
            summary: String::new(),
        }),
        Duration::from_secs(5),
    );

    let result = server
        .get_server_notes(Parameters(GetServerNotesArgs {
            server_id: some_id(),
        }))
        .await
        .unwrap();

    assert_eq!(result.is_error, Some(false));
    assert!(tool_result_text(&result).starts_with("Notizen für"));
}

#[test]
fn test_invalid_server_id_is_rejected_as_invalid_params() {
    let err = parse_server_id("not-a-uuid").unwrap_err();
    assert!(err.message.contains("UUID"));
}

// --- Spec 0094: T7, T9 (mcp-server) ---------------------------------

/// s. `ssh_manager_core::filter::tests::SECRET_0094` — eine Form, die der
/// Redactor **nicht** erkennt, damit der Test A1 prüft und nicht die
/// Redaction.
const SECRET_0094: &str = "geheim-0094";

/// Spec 0095 §5: `sshpass -p <wert>` erkennt der Redactor seit Spec 0095.
/// Stattdessen `mysql -u root -p <wert>` — die Form mit Leerzeichen, die
/// Spec 0095 §5 als Grenze führt (der Wert hinter `-p ` ist für den
/// MySQL-Client der Datenbankname, also kein erkennbares Passwort).
fn secret_command_0094() -> String {
    format!("mysql -u root -p {SECRET_0094} -h host")
}

/// Spec 0094, T7, Erfolgsfall: `ActionOutcome::Approved::summary` trägt
/// die Kommando-Ausgabe.
#[tokio::test(flavor = "multi_thread")]
async fn test_t7_0094_successful_mcp_call_logs_no_output_at_info() {
    let _guard = crate::test_support::start_recording();

    let backend = MockBackend::new(ActionOutcome::Approved {
        details: None,
        summary: format!("verbunden als {SECRET_0094}"),
    });
    let (server, _) = server(backend, Duration::from_secs(5));
    // Der Mitschnitt ist prozessweit (s. `test_support`) und enthält auch
    // die Zeilen der gleichzeitig laufenden Mapping-Tests. Die eigene
    // Zeile wird deshalb über die in diesem Test erzeugte `server_id`
    // herausgesucht, nicht über die Nachricht allein — sonst prüfte der
    // Test unter Umständen die Zeile eines fremden Aufrufs.
    let id = some_id();

    server
        .run_confirmable(
            "propose_command",
            &id,
            AiAction::SuggestCommand {
                command: secret_command_0094(),
            },
            None,
        )
        .await
        .unwrap();

    let info_or_above = crate::test_support::recorded_lines_at_info_or_above();
    assert!(
        !info_or_above.iter().any(|l| l.contains(SECRET_0094)),
        "die Kommando-Ausgabe darf ab info nicht im Log stehen: {info_or_above:?}"
    );
    let line = info_or_above
        .iter()
        .find(|l| l.contains("mcp tool call completed") && l.contains(&id))
        .expect("die Abschlusszeile muss weiterhin ab info entstehen");
    assert!(
        line.contains("\"outcome_kind\":\"approved\"") && line.contains("\"outcome_len\":"),
        "Art des Ergebnisses und Textlänge müssen erhalten bleiben (A1.6): {line}"
    );
}

/// Spec 0094, T7, Fehlerfall: `ActionOutcome::Failed::message` ist die
/// Chat-Fehlermeldung, die das Kommando wörtlich und **unredigiert**
/// enthält (`app_logic::orchestration::action_exec`, übernommen in
/// `app_shell::mcp_backend`) — der schwerste Teil dieser Stelle.
#[tokio::test(flavor = "multi_thread")]
async fn test_t7_0094_failed_mcp_call_logs_no_command_text_at_info() {
    let _guard = crate::test_support::start_recording();

    let backend = MockBackend::new(ActionOutcome::Failed {
        details: None,
        message: format!(
            "Kommando '{}' konnte nicht ausgeführt werden: Verbindung abgebrochen",
            secret_command_0094()
        ),
    });
    let (server, _) = server(backend, Duration::from_secs(5));
    // s. T7-Erfolgsfall: eigene Zeile über die `server_id` finden.
    let id = some_id();

    server
        .run_confirmable(
            "propose_command",
            &id,
            AiAction::SuggestCommand {
                command: secret_command_0094(),
            },
            None,
        )
        .await
        .unwrap();

    let info_or_above = crate::test_support::recorded_lines_at_info_or_above();
    assert!(
        !info_or_above.iter().any(|l| l.contains(SECRET_0094)),
        "die Fehlermeldung mit dem Kommandotext darf ab info nicht im Log stehen: \
         {info_or_above:?}"
    );
    let line = info_or_above
        .iter()
        .find(|l| l.contains("mcp tool call completed") && l.contains(&id))
        .expect("die Abschlusszeile muss weiterhin ab info entstehen");
    assert!(
        line.contains("\"outcome_kind\":\"failed\""),
        "die Art des Ergebnisses muss erhalten bleiben (A1.6): {line}"
    );
}

/// Spec 0094, T9 (`mcp-server`): Auf `debug` steht das Ergebnis weiterhin,
/// und dort greift der Redactor — hier mit einem Muster, das er
/// **kennt**.
#[tokio::test(flavor = "multi_thread")]
async fn test_t9_0094_outcome_moves_to_a_redacted_debug_line() {
    let _guard = crate::test_support::start_recording();

    let backend = MockBackend::new(ActionOutcome::Approved {
        details: None,
        summary: format!("connect --password={SECRET_0094} ok"),
    });
    let (server, _) = server(backend, Duration::from_secs(5));
    // s. T7-Erfolgsfall: eigene Zeile über die `server_id` finden.
    let id = some_id();

    server
        .run_confirmable(
            "propose_command",
            &id,
            AiAction::SuggestCommand {
                command: "uptime".to_string(),
            },
            None,
        )
        .await
        .unwrap();

    let debug_lines = crate::test_support::recorded_debug_lines();
    let line = debug_lines
        .iter()
        .find(|l| l.contains("mcp tool call completed (outcome)") && l.contains(&id))
        .expect("A2 verlangt eine debug-Zeile mit dem Ergebnis");
    assert!(
        line.contains("Approved"),
        "die debug-Zeile muss das Ergebnis tragen, sonst ist die Diagnose weg: {line}"
    );
    assert!(
        !line.contains(SECRET_0094) && line.contains("REDACTED"),
        "ein dem Redactor bekanntes Geheimnis muss auf der debug-Zeile ersetzt sein: {line}"
    );
}

fn tool_result_text(result: &CallToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text(text) => Some(text.text.clone()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

struct LogExt;

#[async_trait::async_trait]
impl crate::McpExtension for LogExt {
    fn tools(&self) -> Vec<rmcp::model::Tool> {
        ["propose_command", "zz_log_tool_1632"]
            .iter()
            .map(|n| rmcp::model::Tool::new(*n, "t", serde_json::Map::new()))
            .collect()
    }
    async fn call_tool(
        &self,
        _ctx: McpCallContext,
        _name: &str,
        _arguments: Option<serde_json::Map<String, serde_json::Value>>,
    ) -> CallToolResult {
        CallToolResult::success(vec![ContentBlock::text("ok")])
    }
}

/// Issue #1632: an extension tool named like a built-in one is not offered
/// (warning, name only); a call of an extension tool is logged with
/// `origin: "mcp"` and the tool name, never with its arguments.
#[tokio::test(flavor = "multi_thread")]
async fn test_extension_tool_call_is_logged_without_content_and_collision_warns() {
    use rmcp::ServiceExt;
    let _guard = crate::test_support::start_recording();
    let set = Arc::new(ExtensionSet::new(vec![Arc::new(LogExt)]));
    let warned = crate::test_support::recorded_lines_at_info_or_above();
    assert!(
        warned.iter().any(|l| l.contains("\"level\":\"WARN\"")
            && l.contains("mcp extension tool not offered")
            && l.contains("propose_command")),
        "collision warning missing: {warned:?}"
    );
    let backend = Arc::new(MockBackend::new(ActionOutcome::Approved {
        details: None,
        summary: String::new(),
    }));
    let server = SmartSshMcpServer::with_extensions(backend, Duration::from_secs(5), set);
    let (client_io, server_io) = tokio::io::duplex(65536);
    tokio::spawn(async move {
        if let Ok(running) = server.serve(server_io).await {
            let _ = running.waiting().await;
        }
    });
    let client = rmcp::model::ClientConfig::new(
        rmcp::model::ClientCapabilities::default(),
        Implementation::new("log-test", "0"),
    )
    .serve(client_io)
    .await
    .unwrap();
    let names: Vec<String> = client
        .list_tools(Default::default())
        .await
        .unwrap()
        .tools
        .iter()
        .map(|t| t.name.to_string())
        .collect();
    assert_eq!(names.iter().filter(|n| *n == "propose_command").count(), 1);
    assert!(names.contains(&"zz_log_tool_1632".to_string()));
    let args = serde_json::json!({ "secret": "ARG-CONTENT-1632" });
    client
        .call_tool(
            rmcp::model::CallToolRequestParams::new("zz_log_tool_1632")
                .with_arguments(args.as_object().unwrap().clone()),
        )
        .await
        .unwrap();
    let lines = crate::test_support::recorded_lines_at_info_or_above();
    assert!(
        lines.iter().any(|l| l.contains("\"origin\":\"mcp\"")
            && l.contains("zz_log_tool_1632")
            && l.contains("mcp tool call received")),
        "{lines:?}"
    );
    assert!(!lines.iter().any(|l| l.contains("ARG-CONTENT-1632")));
    client.cancel().await.ok();
}

/// Issue #1722: a 1 MiB `clientInfo.name` reaches the log only in its
/// normalised form (at most 64 characters).
#[tokio::test(flavor = "multi_thread")]
async fn test_oversized_client_name_is_logged_in_its_normalised_form() {
    let _guard = crate::test_support::start_recording();

    let backend = MockBackend::new(ActionOutcome::Approved {
        details: None,
        summary: "ok".into(),
    });
    let (server, _) = server(backend, Duration::from_secs(5));
    let id = some_id();
    let long_name = format!("cap1722{}", "x".repeat(1 << 20));

    server
        .run_confirmable(
            "propose_command",
            &id,
            AiAction::SuggestCommand {
                command: "ls".into(),
            },
            Some(long_name),
        )
        .await
        .unwrap();

    let lines = crate::test_support::recorded_lines_at_info_or_above();
    let line = lines
        .iter()
        .find(|l| l.contains("mcp tool call received") && l.contains(&id))
        .expect("the call line is logged");
    assert!(line.contains("cap1722"), "the prefix stays: {line}");
    assert!(
        line.len() < 1024,
        "the log line must not carry the 1 MiB name: {} bytes",
        line.len()
    );
    assert!(!line.contains(&"x".repeat(65)), "at most 64 characters");
}

/// Issue #1722: `get_server_notes` rejects a 1 MiB id as invalid and does
/// not log its text.
#[tokio::test(flavor = "multi_thread")]
async fn test_get_server_notes_with_an_oversized_id_logs_no_id_text() {
    let _guard = crate::test_support::start_recording();

    let backend = MockBackend::new(ActionOutcome::Approved {
        details: None,
        summary: "ok".into(),
    });
    let (server, _) = server(backend, Duration::from_secs(5));
    let bad_id = format!("bad1722{}", "y".repeat(1 << 20));

    let err = server
        .get_server_notes(Parameters(GetServerNotesArgs { server_id: bad_id }))
        .await
        .unwrap_err();
    assert!(err.message.contains("UUID"));

    let lines = crate::test_support::recorded_lines_at_info_or_above();
    assert!(
        !lines
            .iter()
            .any(|l| l.contains("bad1722") || l.contains("yyyyyyyy")),
        "the invalid id text must not be logged"
    );
    assert!(lines
        .iter()
        .any(|l| l.contains("get_server_notes") && l.contains("\"server_id\":\"invalid\"")));
}

/// Issue #1740: the tool result of `propose_command` does not change with the
/// structured details of the outcome (default path byte-identical).
#[test]
fn test_tool_result_is_identical_with_and_without_details() {
    let result = |details| {
        serde_json::to_string(&outcome_to_tool_result(ActionOutcome::Approved {
            summary: "Exit-Code: 2\n\nout".to_string(),
            details,
        }))
        .unwrap()
    };
    let with = Some(crate::CommandOutcomeDetails {
        exit_code: Some(2),
        end: crate::CommandEnd::Completed,
    });
    let plain = result(None);
    assert_eq!(plain, result(with));
    assert!(plain.contains("Exit-Code: 2"), "{plain}");
    assert!(!plain.contains("Completed"), "{plain}");
    let failed = |details| {
        serde_json::to_string(&outcome_to_tool_result(ActionOutcome::Failed {
            message: "boom".to_string(),
            details,
        }))
        .unwrap()
    };
    let timed_out = Some(crate::CommandOutcomeDetails {
        exit_code: None,
        end: crate::CommandEnd::TimedOut,
    });
    let plain = failed(None);
    assert_eq!(plain, failed(timed_out));
    assert!(plain.contains("boom"), "{plain}");
    assert!(!plain.contains("TimedOut"), "{plain}");
}
