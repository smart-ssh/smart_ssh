//! Die einzige Schnittstelle zwischen dem MCP-Protokoll (`tool_server.rs`)
//! und der tatsächlichen Ausführungslogik der App (Spec 0028, Abschnitt 3:
//! "Wiederverwendung statt Parallelstruktur").
//!
//! Diese Crate hängt bewusst **nicht** von `crates/app-shell` ab (das würde
//! eine zyklische Abhängigkeit erzeugen, sobald `app-shell` seinerseits
//! diese Crate einbindet, um den Server zu starten). Stattdessen definiert
//! sie nur diesen schmalen Trait; `app-shell` implementiert ihn in einem
//! eigenen Modul, das direkt `orchestration::handle_mcp_action_proposed`
//! aufruft — denselben Code-Pfad, den auch der interne Chat-Flow nutzt. Es
//! gibt dadurch strukturell exakt eine Implementierung dieses Traits im
//! Produktivbetrieb, keinen zweiten Ausführungspfad; die Trait-Grenze ist
//! reine Abhängigkeitsrichtung, keine fachliche Parallelstruktur.

use async_trait::async_trait;
use ssh_manager_core::profiles::AiAction;
use ssh_manager_core::shared::ServerId;

/// Ergebnis eines Nachschlagens per `ServerId`, das fehlschlagen kann, weil
/// der Server nicht existiert **oder** nicht auf der MCP-Allow-Liste steht
/// (Spec 0028, Abschnitt 6) — bewusst **ein** Fehlerfall für beide Ursachen,
/// damit ein MCP-Client aus der Antwort nicht ableiten kann, ob ein Server
/// mit dieser ID überhaupt existiert (kein Informationsleck über nicht
/// freigegebene Server).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LookupError {
    UnknownServer,
}

impl std::fmt::Display for LookupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LookupError::UnknownServer => write!(f, "unbekannter Server"),
        }
    }
}

impl std::error::Error for LookupError {}

/// Minimale, für `list_servers` benötigte Information — bewusst kein
/// vollständiges `ServerDto`, MCP-Clients brauchen nur genug, um dem Nutzer
/// einen Server zur Auswahl zu nennen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerSummary {
    pub id: ServerId,
    pub name: String,
}

/// Ergebnis eines über MCP angestoßenen `propose_action`-Aufrufs, nachdem er
/// vollständig entschieden wurde (genehmigt, abgelehnt, oder bei der
/// Ausführung fehlgeschlagen) — nicht zu verwechseln mit einem Timeout beim
/// *Warten* auf diese Entscheidung (Spec 0028, Abschnitt 7), das auf einer
/// Ebene darüber (`tool_server.rs`) behandelt wird, ohne dass diese
/// Ausführung selbst abgebrochen wird.
#[derive(Debug, Clone, PartialEq)]
pub enum ActionOutcome {
    /// Automatisch ausgeführt oder vom Nutzer genehmigt; `summary` ist der
    /// für den MCP-Client lesbare Ergebnistext (Kommando-Output,
    /// Datei-Inhalt, Schreib-Zusammenfassung, Notiz-Zusammenfassung — je
    /// nach `AiAction`-Variante).
    Approved {
        summary: String,
        /// How a shell command ended; `None` for the other actions.
        details: Option<CommandOutcomeDetails>,
    },
    /// Vom Nutzer abgelehnt.
    Rejected { reason: String },
    /// Von der Filter-Engine automatisch blockiert (`Decision::Deny`); der
    /// Nutzer wurde nicht gefragt (issue #1633).
    Denied { reason: String },
    /// Genehmigt, aber die eigentliche Ausführung ist fehlgeschlagen (z. B.
    /// SFTP-Fehler, SSH-Verbindungsfehler).
    Failed {
        message: String,
        /// Set for a shell command whose run produced no result (timeout,
        /// error before or while running); `None` for the other actions.
        details: Option<CommandOutcomeDetails>,
    },
}

/// How a shell command ended, as plain values (issue #1740). Content-free by
/// construction: no output, no command text, no server data, so it is safe
/// to log and to hand to an extension next to the formatted result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandOutcomeDetails {
    /// The exit code of the run; `None` unless it
    /// [`Completed`](CommandEnd::Completed) and its result carries one. Not
    /// trustworthy for a run stopped at the output cap (see
    /// [`CommandEnd::Completed`]).
    pub exit_code: Option<i64>,
    pub end: CommandEnd,
}

/// The way a shell command ended (see [`CommandOutcomeDetails`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandEnd {
    /// The command produced a result; `exit_code` says how it went. It is
    /// `None` when the result has no status, for example when the SSH stream
    /// ended without one.
    ///
    /// A run the app stopped at the output cap is also reported as
    /// `Completed`, and its `exit_code` is not trustworthy, locally or
    /// remotely: it may be `None`, the code of the kill, or a status that was
    /// already reported before the cap. These values do not tell such a run
    /// apart from a normal end, so check the result text for truncation. The
    /// command's own output can imitate that notice.
    Completed,
    /// The user stopped it (the app's stop button or
    /// [`ApprovedCommand::cancel`](crate::extension::ApprovedCommand::cancel)).
    /// Never has an exit code, its output is incomplete.
    Cancelled,
    /// The server did not answer in time; the command has no result.
    TimedOut,
    /// No result: the command could not be run or its run broke off (error
    /// before the start, a connection lost before any result, session
    /// closed). A result without a status is [`Completed`](Self::Completed).
    Failed,
}

impl ActionOutcome {
    /// Die **Art** des Ergebnisses als fester Bezeichner, ohne den Text.
    ///
    /// Spec 0094, A1.6 („Art des Ergebnisses"): Jede Variante trägt Inhalt —
    /// `summary` die Kommando-Ausgabe bzw. den Dateiinhalt, `reason` den
    /// Ablehnungsgrund, `message` die Chat-Fehlermeldung, die das Kommando
    /// wörtlich enthält. Das `Debug` eines `ActionOutcome` darf deshalb ab
    /// `info` nicht mehr geloggt werden; das hier steht stattdessen dort.
    ///
    /// Ausgeschriebenes `match` mit `&'static str`, damit eine neue Variante
    /// eine Entscheidung erzwingt, statt stillschweigend ihren Text
    /// mitzunehmen.
    pub fn kind(&self) -> &'static str {
        match self {
            ActionOutcome::Approved { .. } => "approved",
            ActionOutcome::Rejected { .. } => "rejected",
            ActionOutcome::Denied { .. } => "denied",
            ActionOutcome::Failed { .. } => "failed",
        }
    }

    /// Länge des Textes, den diese Variante trägt — Spec 0094, A1.6
    /// („Länge der Zusammenfassung bzw. Meldung"). In Zeichen, nicht Bytes,
    /// wie an den übrigen Stellen dieser Spec.
    pub fn text_len(&self) -> usize {
        match self {
            ActionOutcome::Approved { summary, .. } => summary.chars().count(),
            ActionOutcome::Rejected { reason } | ActionOutcome::Denied { reason } => {
                reason.chars().count()
            }
            ActionOutcome::Failed { message, .. } => message.chars().count(),
        }
    }
}

/// Schnittstelle, die `crates/app-shell` implementiert, um MCP-Tool-Calls an
/// die reale App-Logik anzubinden (Session-Verwaltung, Filter-Engine,
/// Bestätigungsdialog). Jede Methode entspricht einer Gruppe von Tools aus
/// Spec 0028, Abschnitt 4.
#[async_trait]
pub trait McpBackend: Send + Sync + 'static {
    /// Nur die Server, die auf der MCP-Allow-Liste stehen (Spec 0028,
    /// Abschnitt 6) — **nicht** alle verwalteten Server. Alles andere würde
    /// die Existenz nicht freigegebener Server bereits über dieses Tool
    /// verraten, obwohl `propose_action`/`server_notes` sie korrekt als
    /// "unbekannt" behandeln.
    async fn list_servers(&self) -> Vec<ServerSummary>;

    /// Die effektiven Notizen (Spec 0003, Abschnitt 5.1) des angegebenen
    /// Servers, so wie sie auch die eingebaute KI sieht: je Abschnitt
    /// redigiert und danach als `server_note` gefenct (Issue #18, ADR 0103).
    /// Ein externer MCP-Client ist ein KI-Empfänger wie jeder andere —
    /// Notizen sind nach Spec 0039 nicht vertrauenswürdiger Inhalt.
    async fn server_notes(&self, server_id: ServerId) -> Result<String, LookupError>;

    /// Übersetzt einen der vier aktionsauslösenden Tool-Calls in die
    /// jeweilige `AiAction` und führt sie über denselben Orchestrierungs-
    /// Pfad wie der interne Chat-Flow aus (Spec 0028, Abschnitt 3). Läuft
    /// bis zur endgültigen Entscheidung — der Aufrufer in `tool_server.rs`
    /// ist dafür verantwortlich, diesen Aufruf mit dem Timeout aus
    /// Abschnitt 7 zu umgeben, ohne ihn dabei tatsächlich abzubrechen.
    ///
    /// `approved` is fired as soon as the action is approved and about to run;
    /// the caller then waits for the outcome without the confirmation timeout
    /// (Spec 0028, §7). Implementations that never reach an approval simply
    /// drop it.
    ///
    /// Once the session is acquired, implementations report it through
    /// `ApprovalSignal::session_acquired`, and they must report a session as
    /// closed there before they send its close notification.
    ///
    /// `client_name` ist der optionale `clientInfo.name` aus dem
    /// MCP-Handshake (Spec 0028, Abschnitt 9a) — für die
    /// Ursprungs-Kennzeichnung im Bestätigungsdialog.
    async fn propose_action(
        &self,
        server_id: ServerId,
        action: AiAction,
        client_name: Option<String>,
        approved: crate::extension::ApprovalSignal,
    ) -> Result<ActionOutcome, LookupError>;

    /// The client name as the app keys its MCP sessions (Spec 0104): trimmed
    /// and shortened. The default trims only; the app overrides it.
    fn normalize_client_name(&self, raw: Option<&str>) -> Option<String> {
        raw.map(str::trim)
            .filter(|n| !n.is_empty())
            .map(str::to_string)
    }

    /// Issue #881: starts the task that runs one `propose_action` call, so
    /// the application owns it (cancelled at app exit) instead of a bare
    /// `tokio::spawn`. Returns `false` when the task was refused (the app is
    /// shutting down); the tool call then fails without running.
    fn spawn_tool_call(&self, task: ssh_manager_core::ssh::BoxedTask) -> bool;
}
