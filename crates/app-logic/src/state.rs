//! Von Tauri verwalteter Shared State (Spec 0007, Abschnitt 3).

use std::sync::Arc;

use uuid::Uuid;

use credentials_keyring::KeychainAvailability;
use persistence_sqlite::{
    SqliteAiProviderStore, SqliteChatSessionStore, SqlitePolicyStore, SqlitePromptHistoryStore,
};
use ssh_manager_core::entitlements::EntitlementProvider;
use ssh_manager_core::profiles::{CredentialStore, ProfileStore};
use ssh_manager_core::shared::ServerId;
use ssh_manager_core::ssh::{HostKeyStore, KeyFileReader};

use crate::confirmation::ConfirmationRegistry;
use crate::dto::{ActionUserDecision, HostKeyUserDecision};
use crate::session::SessionManager;

/// Spec 0084, §4 (Schnitt `state` → `ssh_config_apply::PendingImport`):
/// hierher verschoben, weil `AppState` (Tauri-frei, zieht mit `state.rs` nach
/// `app-logic`) diesen Typ als Feld trägt, während `ssh_config_apply` selbst
/// Tauri-gebunden bleibt — die entgegengesetzte Abhängigkeitsrichtung (ein
/// Tauri-freies Modul, das einen Typ aus einem Tauri-gebundenen Modul
/// importiert) wäre nach dem Umzug in `app-logic` nicht mehr erfüllbar.
///
/// Der Plan der letzten Vorschau, wie er im `AppState` liegt (Spec 0075,
/// §5.1).
///
/// Er wird **hier** gehalten und nicht im Frontend, damit beim Bestätigen
/// nur Indizes zurückkommen. Was die Vorschau nicht genannt hat, kann
/// dadurch nicht geöffnet werden — auch nicht, wenn sich die
/// Konfigurationsdatei zwischenzeitlich geändert hat.
///
/// Trägt bewusst **nur** den Plan: Die Dateiliste ist mit der Vorschau
/// schon beim Frontend und wird beim Bestätigen nicht mehr gebraucht — was
/// hier nicht liegt, kann auch nicht versehentlich erneut geöffnet werden.
#[derive(Debug, Clone)]
pub struct PendingImport {
    pub plan: ssh_manager_core::profiles::ssh_config::ImportPlan,
}

pub use crate::ids::{ActionId, SessionId};

/// Shared application state.
///
/// Extension crates do not use the fields (they stay `pub` for `app-shell`
/// and may change without notice): use the accessors and re-exports of
/// [`crate::ext`].
pub struct AppState {
    pub sessions: SessionManager,
    /// Spec 0038, section 2a: the session extension an edition registered
    /// through `Wiring`; `None` for Community.
    pub session_extension: Option<Arc<dyn crate::session_extension::SessionExtension>>,
    /// Spec 0101, Klarstellung 9: die Kennung des K, mit dem die Datenbank
    /// **tatsächlich** offen ist (s.
    /// [`ssh_manager_core::crypto::root_key_fingerprint`]).
    ///
    /// Bewusst die Kennung und nicht K: Sie beantwortet „ist das derselbe
    /// Schlüssel?" und taugt zu nichts anderem. K hier zu halten wäre eine
    /// weitere Stelle, an der er die ganze Sitzung liegt — das Gegenteil von
    /// A19.
    pub root_key_fingerprint: [u8; 32],
    pub profile_store: Arc<dyn ProfileStore>,
    // `CredentialStore` deklariert (anders als `ProfileStore`) keinen
    // `Send + Sync`-Bound im Trait selbst (s. `core::profiles::credentials`)
    // — hier explizit im Objekttyp ergänzt, damit `Arc<dyn CredentialStore
    // + Send + Sync>` als Tauri-`State` (verlangt `Send + Sync + 'static`)
    // taugt, ohne den Trait selbst (der auch synchron/nicht-App-spezifisch
    // bleiben soll) anzufassen.
    pub credential_store: Arc<dyn CredentialStore + Send + Sync>,
    /// Spec 0076, §4.2: die äußere Grenze zum Dateisystem für
    /// [`ssh_manager_core::profiles::AuthMethod::IdentityFile`]. Gebaut wie
    /// `credential_store` und mit derselben Lebensdauer — sie reist auf
    /// jedem Verbindungspfad neben ihm mit, weil `resolve_auth` beide
    /// zusammen braucht.
    ///
    /// `Send + Sync` steht wie bei `credential_store` am Objekttyp, nicht
    /// am Trait: `KeyFileReader` soll synchron und app-unabhängig bleiben.
    pub key_file_reader: Arc<dyn KeyFileReader + Send + Sync>,
    /// Spec 0071, A16: ob der OS-Schlüsselbund bei diesem Programmstart
    /// erreichbar war — **einmal** in `lib::build_app_state` ermittelt und
    /// danach nur noch gelesen. Kein Kommando probiert den Schlüsselbund
    /// zusätzlich ab, um diesen Zustand zu erfahren; das würde sich sonst
    /// ausgerechnet auf dem `list_servers`-Pfad summieren, der
    /// `ServerDto::from_server` pro Server aufruft.
    ///
    /// Gelesen von `error::keychain_aware_credential_error` (A13),
    /// `dto::ServerDto::from_server` (A14) und `commands::get_keychain_
    /// status` für die Diagnose-Ansicht (A15).
    pub keychain: KeychainAvailability,
    pub ai_provider_store: Arc<SqliteAiProviderStore>,
    pub host_key_store: Arc<dyn HostKeyStore>,
    /// Issue #672: coalesced notification after committed changes to the user
    /// data set. Rust subscribers register here; the shell forwards it to the
    /// frontend as `data-changed`.
    pub data_changes: ssh_manager_core::data_change::DataChangeNotifier,
    /// Issue #664: the same store as `host_key_store`, concretely typed so the
    /// backup snapshot can list the trusted keys (Spec 0109, C1).
    pub database_host_keys: Arc<crate::host_key_store::DatabaseHostKeyStore>,
    /// Issue #1719 (Spec 0101, A12.1): the security settings (confirmation
    /// switches, risk classifier, MCP allowlist, …) in the encrypted database.
    pub security_store: persistence_sqlite::SqliteSecurityStore,
    /// Issue #664: consistent snapshot and backup key access (Spec 0109).
    pub backup_store: persistence_sqlite::SqliteBackupStore,
    /// Issue #259: der Verbindungsaufbau von `connect_session`. Produktion
    /// verdrahtet [`crate::test_connection::RealConnector`]; Tests setzen
    /// einen Mock ein, damit Verbinden und Fortsetzen ohne echtes Netzwerk
    /// laufen. Der äußere Timeout und `SSH_CONNECT_LIMITS` bleiben beim
    /// Aufrufer — der Connector tauscht nur den Aufbau selbst aus.
    pub connector: Arc<dyn crate::test_connection::Connector>,
    /// Spec 0009: echte, persistente Filter-Regeln statt des bisherigen
    /// `NoRulesPolicyStore`-Platzhalters (s. `crate::policy`-Moduldoc). Kein
    /// `Arc<dyn PolicyStore>` wie bei `profile_store`: `SqlitePolicyStore`
    /// ist `Clone` (s. dortiger Doc-Kommentar) und wird an mehreren Stellen
    /// per Wert in eine neue `FilterEngine` verschoben (`connect`,
    /// `evaluate_explained`) — ein zusätzlicher `Arc` bräuchte es dafür
    /// nicht, ein `.clone()` reicht (klont nur den intern bereits
    /// referenzgezählten `SqlitePool`).
    pub policy_store: SqlitePolicyStore,
    /// Spec 0015: pro-Server-Prompt-Historie für die Pfeiltasten-Navigation
    /// im Chat-Eingabefeld — wie `policy_store` `Clone` statt `Arc<dyn ...>`
    /// (kein eigener Trait, teilt sich nur den `SqlitePool`).
    ///
    /// **Kein `Option` mehr** (Issue #113): Früher fehlte der Store, wenn
    /// der Schlüssel der feldweisen Verschlüsselung nicht aufzulösen war.
    /// Seit Spec 0101 ist die Datenbank nur offen, wenn K vorlag, und seit
    /// Issue #113 braucht kein Store mehr einen eigenen Schlüssel.
    pub prompt_history_store: SqlitePromptHistoryStore,
    /// Spec 0034: persistente Chat-Sitzungen/-Nachrichten — wie
    /// `policy_store`/`prompt_history_store` `Clone` statt `Arc<dyn ...>`.
    pub chat_session_store: SqliteChatSessionStore,
    /// Spec 0037, Abschnitt 2/3 (D5): aktueller Entitlement-Stand — die
    /// Community Edition kennt aktuell nur den einen festen Zustand
    /// `FixedEntitlements(Entitlements::free())`, kein Lizenzschlüssel-
    /// Mechanismus in diesem Schritt (s. `lib::build_app_state`). `Arc<dyn
    /// ...>` wie `profile_store`/`credential_store`, nicht `Clone` wie
    /// `policy_store`: ein künftiges Lizenzschlüssel-/Managed-Backend
    /// (privates Repo) wird keinen billig klonbaren `SqlitePool`-artigen
    /// internen Zustand haben.
    ///
    /// Seit Spec 0038, Abschnitt 4 tatsächlich gelesen:
    /// `commands::get_entitlements` liefert `current()` ans Frontend,
    /// `lib::run`s Setup-Task abonniert `watch()` fürs `entitlements:
    /// changed`-Event. Kein tatsächlich gegatetes Feature existiert davon
    /// unabhängig weiterhin nicht (Word-Export, der einzige Kandidat, wurde
    /// komplett entfernt statt gegatet, s. Spec 0037 Abschnitt 4) — nur
    /// `Entitlements::require(...)` selbst bleibt bis zum ersten echten
    /// gegateten Command unbenutzt.
    pub entitlements: Arc<dyn EntitlementProvider>,

    /// Wartende `connect()`-Aufrufe, die auf `confirm_host_key` warten (s.
    /// `app_shell::commands::connect`). Schlüssel ist die `SessionId`, die
    /// `connect()` bereits vor dem eigentlichen Verbindungsaufbau vergibt
    /// (s. dortiger Kommentar) — pro `SessionId` kann zu jedem Zeitpunkt
    /// höchstens ein `connect()`-Versuch aktiv sein, ein flacher Schlüssel
    /// reicht daher.
    pub pending_host_key_confirmations: ConfirmationRegistry<SessionId, HostKeyUserDecision>,
    /// Issue #1185: login prompts (password, one-time code, …) waiting for
    /// `answer_auth_prompt` / `cancel_auth_prompt`, by prompt id.
    pub pending_auth_prompts: Arc<crate::auth_prompter::AuthPromptRegistry>,
    /// Issue #546: running `connect` attempts by frontend-generated attempt
    /// id, so `cancel_connect` can abort them.
    pub connect_attempts: crate::connect_attempts::ConnectAttempts,
    /// Wartende `respond_to_action`-Aufrufe (Confirm-Pfad der Kernschleife,
    /// Spec 0007 Abschnitt 6).
    pub pending_action_confirmations: ConfirmationRegistry<ActionId, ActionUserDecision>,
    /// Issue #1709: where requests that wait for the user are reported.
    /// The platform side is installed once the window exists
    /// ([`AppState::pending_request_notifier`] hands it out); until then
    /// and on platforms without one it does nothing.
    pub pending_request_hub: Arc<crate::pending_request_notifier::DeferredPendingRequestNotifier>,
    /// Spec 0027: ein Eintrag pro aktuell laufendem, abbrechbarem
    /// `SuggestCommand`-Aufruf (`execute_suggested_command` registriert vor
    /// `execute_cancellable`, `commands::cancel_running_command` löst auf).
    /// Denselben generischen Typ wiederverwendet wie die beiden Registries
    /// oben — hier trägt der Wert keine Nutzdaten (`()`), nur "jetzt
    /// abbrechen". `Arc`, weil `Session` (die `execute_suggested_command`
    /// tatsächlich aufruft) sich bei `connect()` einen eigenen, billigen
    /// Klon hält, statt dass jede Aufrufkette bis dorthin extra
    /// `AppState` durchreichen müsste (dieselbe Begründung wie bei
    /// `Session::risk_second_opinion_provider`, Spec 0026).
    pub running_command_cancellations: Arc<ConfirmationRegistry<ActionId, ()>>,
    /// Spec 0028: Zustand des lokalen MCP-Servers — getrennt von den
    /// übrigen, rein persistenten Einstellungen (`tauri-plugin-store`,
    /// s. `app_shell::mcp_settings`), weil Token/Allow-Liste/laufender Server
    /// **live** sein müssen (ein "Neu generieren" muss das alte Token
    /// sofort invalidieren, kein Neustart der App nötig).
    pub mcp: McpState,
    /// Spec 0061: geteiltes Rate-Limit-Budget pro Provider-Identität
    /// (Key/Endpunkt/Modell, s. `ai_providers::provider_identity_key`) —
    /// einmal pro App-Prozess, damit ALLE Aufrufer (Haupt-Chat, Session-
    /// Zweitmeinung/Einschleusungs-Check, aber auch der session-
    /// unabhängige Notiz-Kürzungs-Aufruf, s. `commands::
    /// request_note_shrink`) denselben Wächter treffen, sobald sie
    /// denselben Key/Endpunkt/Modell nutzen.
    pub rate_limit_registry: ai_providers::RateLimitRegistry,
    /// Spec 0075, §5.1: Der Importplan der letzten Vorschau bleibt **im
    /// Backend**. Das Frontend bekommt ihn nur zur Anzeige und schickt beim
    /// Bestätigen ausschließlich Indizes zurück, nie einen Pfad.
    ///
    /// Das ist derselbe Gedanke wie bei `commands::read_credential_file`
    /// (Spec 0013/SEC-06): Käme der Pfad vom Frontend, könnte beliebiger
    /// Code im Webview eine Datei unterschieben, die die Vorschau nie
    /// genannt hat — und §5.1 verlangt ausdrücklich, dass **nur** die
    /// angekündigten Dateien geöffnet werden, „auch dann nicht, wenn sich
    /// die Konfigurationsdatei zwischenzeitlich geändert hat".
    pub pending_ssh_config_import: std::sync::Mutex<Option<PendingImport>>,
    /// Issue #464 (Spec 0038): the edition's transform for approved text right
    /// before it is sent; handed to every new session. `None` in Community.
    pub outgoing_transform: Option<Arc<dyn ssh_manager_core::outgoing::OutgoingTransform>>,
    /// Issue #505 (ADR 0141): chat content extensions an edition registered;
    /// empty in Community. Handed to every new session.
    pub chat_content: Arc<crate::chat_content_extension::ChatContentRegistry>,
    /// Issue #922: chat sessions whose title attempt already ran; entries
    /// are removed when the chat session is deleted.
    pub title_attempts: Arc<crate::session::TitleAttempts>,
    /// Issue #610 (Spec 0038 §2): observers of completed AI requests an
    /// edition registered; empty in Community. Handed to every new session.
    pub ai_usage_observers: Arc<Vec<Arc<dyn crate::ai_usage::AiUsageObserver>>>,
    /// Issue #1505: observers of session activity an edition registered and
    /// the queue that delivers to them; inactive in Community.
    pub activity: Arc<crate::activity::ActivityHub>,
    /// Issue #1246 (Spec 0038 §2): decorators applied to every AI provider
    /// the app builds, in registration order; empty in Community.
    pub ai_provider_decorators:
        Arc<Vec<Arc<dyn crate::ai_provider_decorator::AiProviderDecorator>>>,
    /// Issue #1637 (Spec 0038 §2): AI provider kinds the embedding app
    /// registered, validated at startup; empty in Community.
    pub ai_provider_kinds: Arc<crate::ai_provider_kind::AiProviderKindRegistry>,
}

impl AppState {
    /// Issue #1709: the notifier for requests that wait for the user, as a
    /// trait object (the hub forwards to the installed platform side).
    pub fn pending_request_notifier(
        &self,
    ) -> Arc<dyn crate::pending_request_notifier::PendingRequestNotifier> {
        self.pending_request_hub.clone()
    }

    /// Issue #1709: reporting for requests of the server `server_name`.
    pub fn pending_request_reporting(
        &self,
        server_name: &str,
    ) -> crate::pending_request_notifier::PendingRequestReporting {
        crate::pending_request_notifier::PendingRequestReporting::new(
            self.pending_request_notifier(),
            server_name.to_string(),
        )
    }
}

/// Spec 0028, §8a: why the last start of the MCP server failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpStartFailure {
    /// The port was taken by another program.
    pub port_in_use: bool,
    /// The token was renewed; `false` when renewal failed or no renewal was
    /// needed (then the server stays off, see `start_server`).
    pub token_renewed: bool,
}

pub struct McpState {
    /// Live-veränderlich (s. `mcp_server::SharedToken`-Doc-Kommentar) —
    /// bei "Neu generieren" wird hier direkt hineingeschrieben, ein bereits
    /// laufender HTTP-Server sieht die Änderung beim nächsten Tool-Call.
    pub token: mcp_server::SharedToken,
    /// Spec 0028, Abschnitt 6: welche Server über MCP ansprechbar sind —
    /// im Speicher gehalten (nicht bei jedem Tool-Call aus dem Store
    /// gelesen), damit `app_shell::mcp_backend` sie synchron ohne zusätzliche
    /// Async-I/O prüfen kann; `app_shell::mcp_settings` hält diesen Cache und
    /// den persistierten Store synchron.
    pub allowed_servers: std::sync::Mutex<std::collections::HashSet<ServerId>>,
    /// `Some`, während der HTTP-Server läuft — `app_shell::mcp_settings`
    /// startet/stoppt ihn und ersetzt diesen Wert entsprechend.
    pub runtime: tokio::sync::Mutex<Option<mcp_server::McpServerHandle>>,
    /// Spec 0104 / Issue #50: welche offenen Sitzungen MCP-Sitzungen sind
    /// und welche je (Server, MCP-Client) aktuell zu verwenden ist.
    pub sessions: crate::mcp_sessions::McpSessionRegistry,
    /// Spec 0028, §8a: why the last start failed; `None` after a successful
    /// start or once MCP is switched off.
    pub start_failure: std::sync::Mutex<Option<McpStartFailure>>,
    /// Spec 0028, §8a: set before every bind and cleared once a successful
    /// start has stored the clean marker; while set, the next start in this
    /// session renews the token first.
    pub token_suspect: std::sync::atomic::AtomicBool,
    /// Issue #1718: Der Nutzer hat in diesem Start die Umwandlung einer
    /// Klartext-Datenbank bestätigt. Nur dann darf ein MCP-Token aus
    /// `settings.json` übernommen werden (Spec 0101, A12); sonst wird es
    /// nur entfernt.
    pub plaintext_conversion_confirmed: bool,
}

impl Default for McpState {
    /// Der `SharedToken`-Startwert ist irrelevant, solange kein Server
    /// läuft (`runtime` startet als `None`) — `app_shell::mcp_settings::
    /// get_mcp_server_settings` synchronisiert ihn beim ersten Aufruf mit
    /// dem persistierten (oder frisch generierten) Token.
    fn default() -> Self {
        Self {
            token: mcp_server::SharedToken::new(Uuid::new_v4().to_string()),
            allowed_servers: std::sync::Mutex::new(std::collections::HashSet::new()),
            runtime: tokio::sync::Mutex::new(None),
            sessions: crate::mcp_sessions::McpSessionRegistry::new(),
            start_failure: std::sync::Mutex::new(None),
            token_suspect: std::sync::atomic::AtomicBool::new(false),
            plaintext_conversion_confirmed: false,
        }
    }
}
