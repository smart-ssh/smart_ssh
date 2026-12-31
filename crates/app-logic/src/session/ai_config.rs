//! AI-related state of a session: provider, budget, context, summary and
//! open provider confirmations (cancelled on drop).

use std::sync::{Arc, Mutex as StdMutex};

use ssh_manager_core::ai::{AiProvider, SessionContext};
use tokio::sync::Mutex as AsyncMutex;

/// The chat provider of a session with what belongs to it: rate-limit budget
/// and the name and model it was chosen with at connect time.
pub struct SessionProvider {
    pub provider: Box<dyn AiProvider>,
    /// Spec 0061: der Rate-Limit-Budget-Wächter für `provider` (aus
    /// `AppState.rate_limit_registry` bei `connect()` aufgelöst; s.
    /// `SafetyState::risk_second_opinion_budget` zur Begründung, warum der
    /// Wächter ein eigenes Feld ist).
    pub budget: Arc<ai_providers::ProviderBudgetGuard>,
    /// Für `NoteEditor::Ai { provider, model }` bei `ProposeNoteUpdate`
    /// (Spec 0003, Abschnitt 5.3) — aus der aktiven `AiProviderConfig` zum
    /// Verbindungszeitpunkt übernommen, damit spätere Notiz-Historie
    /// nachvollziehbar bleibt, welcher Provider/welches Modell den
    /// Vorschlag gemacht hat.
    pub label: String,
    pub model: String,
}

/// Issue #871: the AI configuration and conversation state of a session
/// (chat provider, context, summary, request pacing, open
/// provider confirmations, which are cancelled on drop). Each field keeps
/// its own mutex.
pub struct AiConfig {
    /// `None`: the session was connected without an active AI provider and has
    /// no AI (Spec 0007). Whatever needs the provider goes through
    /// [`crate::session::Session::chat_provider`] and does nothing or fails
    /// with `AI_NO_ACTIVE_PROVIDER`; the checks on an action (filter engine,
    /// risk classification, confirmation, second opinion, redaction, fencing)
    /// do not depend on it.
    pub chat: Option<SessionProvider>,
    /// Issue #1639: provider questions the user has not answered yet.
    pub provider_confirmations: crate::provider_confirmation::ProviderConfirmations,
    pub context: AsyncMutex<SessionContext>,
    /// Spec 0057, §4.1: die ungefencten Rohbestandteile des aktuellen
    /// System-Prompts (Basis-Text, Notiz-Sektionen nach Scope geordnet; die
    /// Remote-OS-Info gehört nicht dazu, sie steht als eigene, gefencte
    /// Verlaufs-Nachricht im Kontext, Spec 0064) — parallel zu
    /// `context.system_context` (dem bereits zusammengesetzten String)
    /// gepflegt; s. `crate::compaction::SystemContextParts` zur Begründung,
    /// warum das getrennt statt nur aus dem fertigen String gehalten wird.
    /// Gebaut beim Verbinden (`connect::session_builder`) und mit
    /// `context.system_context` zusammen neu zusammengesetzt: bei jeder
    /// Nachricht (`app_shell::commands::chat`, dort wird auch
    /// `untrusted_content_ingested` gesetzt). Issue #2047: Die Notiz-Abschnitte
    /// darin bleiben der Snapshot der ersten beantworteten Anfrage (s.
    /// `note_snapshot_open`) bzw. der letzten Kompaktierung (beim Schließen eines Tabs lädt die Notiz-Vorschlags-
    /// Anfrage sie neu); Änderungen laufen über `announced_notes` und den
    /// Verlauf.
    pub system_context_parts: AsyncMutex<crate::compaction::SystemContextParts>,
    /// Issue #2047 (Spec 0064, Part 8): the note sections the model has been
    /// told about — those in the system text plus every change announced in
    /// the history since. `system_context_parts.note_sections` is the snapshot
    /// inside the system text and, once `note_snapshot_open` is cleared, stays
    /// frozen so the cached history behind it stays valid; this field is what the current notes
    /// are compared with at send time. Compaction, connect and the note reload
    /// on disconnect set both equal, as does every send while
    /// `note_snapshot_open`. The lock is held across each change together with its history
    /// change (`orchestration::announce_note_changes`).
    pub announced_notes: AsyncMutex<Vec<ssh_manager_core::profiles::NoteSection>>,
    /// Issue #2047: `true` as long as the provider has answered no chat
    /// request, so a send takes the current notes into the snapshot instead of
    /// announcing a change. Set on connect and by "new chat", cleared by the
    /// first stream event of a chat request that is neither an error nor a
    /// retry notice.
    pub note_snapshot_open: std::sync::atomic::AtomicBool,
    /// Issue #2047: the first this many history entries are older than the
    /// notes in the system text, so their note entries go to the provider
    /// without note text ([`crate::compaction::compact_for_send`]). The
    /// history itself keeps it for the transcript. Set on resume, by the note
    /// reload on disconnect and by a send while `note_snapshot_open`, `0`
    /// otherwise; an insert in front of the
    /// last user text lowers it to the insert position.
    pub outdated_note_prefix: std::sync::atomic::AtomicUsize,
    /// Spec 0057, §3.1: geschätztes Kontextfenster (Token) des bei
    /// `connect()` aktiven KI-Providers/-Modells — einmalig aufgelöst über
    /// `crate::compaction::model_context_window_tokens`, analog zu
    /// [`SessionProvider::label`] (ein während der Sitzung geänderter aktiver
    /// Provider greift wie dort erst bei der nächsten `connect()`). `0` ohne
    /// Provider; dann wird keine Anfrage gebaut und daher nie kompaktiert.
    pub model_context_window_tokens: usize,
    /// Spec 0057, §2: die aktuelle rollierende Zusammenfassung alter,
    /// bereits aus dem KI-Kontext verdichteter Gesprächsrunden — `None`,
    /// solange Schritt 1 der Kompaktierungs-Leiter (`compaction::
    /// compact_for_send`) noch nie greifen musste, oder nach einem
    /// wiederaufgenommenen Resume ohne zuvor gespeicherte Summary.
    /// Aktualisiert ausschließlich von `compaction::
    /// compact_rounds_with_summary` (nie direkt), persistiert
    /// wie die Chat-Historie/das Ledger, geschützt durch die Verschlüsselung
    /// der Datenbankdatei (Spec 0036, Spec 0057 §2.3),
    /// s. `persistence_sqlite::SqliteChatSessionStore::save_summary`.
    pub summary: AsyncMutex<Option<crate::compaction::RollingSummary>>,
    /// Issue #601: real input sizes reported by the provider, used to
    /// correct the compaction estimate (in memory, per session).
    pub context_usage: StdMutex<crate::compaction::ContextUsageTracker>,
    /// Issue #2120: `true` once a command ran in this session (or chat) after
    /// the last applied note update; the note suggestion on disconnect is
    /// only requested then. Set when a command result is recorded after the
    /// command was started, cleared when a note update is applied and by
    /// "new chat". A flag instead of the history: compaction rewrites the
    /// history and `cancelled` does not tell a denied command from a stopped one.
    pub commands_since_note_update: std::sync::atomic::AtomicBool,
    /// Spec 0051, Teil 2: Zeitpunkt des letzten `AiProvider::send()`-
    /// Aufrufs dieser Sitzung — über alle KI-Anfrage-Arten hinweg
    /// (Haupt-Chat, Risiko-Zweitmeinung, Einschleusungs-Check, Auto-Titel,
    /// Notiz-Vorschlag) und unabhängig von der konkreten `AiProvider`-
    /// Instanz: `SafetyState::risk_second_opinion_provider`/
    /// `injection_check_provider` können denselben API-Key/dasselbe
    /// Rate-Limit-Kontingent wie der Chat-Provider teilen, ohne dass die App das unterscheiden könnte —
    /// s. `orchestration::wait_for_ai_request_slot`, das dieses Feld unmittelbar
    /// vor jedem `send()`-Aufruf konsultiert. `None` vor dem ersten Aufruf.
    pub request_paced_at: AsyncMutex<Option<tokio::time::Instant>>,
}

impl Drop for AiConfig {
    /// Issue #1639: a session that goes away resolves its open provider
    /// questions as cancelled, so the provider never waits for an answer that
    /// cannot come.
    fn drop(&mut self) {
        if let Some(chat) = &self.chat {
            self.provider_confirmations.cancel_all(&*chat.provider);
        }
    }
}

impl crate::session::Session {
    /// The chat provider, `None` for a session without AI.
    pub(crate) fn chat_provider(&self) -> Option<&SessionProvider> {
        self.ai.chat.as_ref()
    }

    /// The chat provider for a command that needs the AI; a session without
    /// one refuses it with `AI_NO_ACTIVE_PROVIDER`.
    pub fn require_chat_provider(&self) -> Result<&SessionProvider, crate::error::CommandError> {
        self.chat_provider()
            .ok_or_else(crate::error::no_active_provider_error)
    }

    /// `true` while a provider confirmation with this id is open.
    pub(crate) fn provider_confirmation_is_open(&self, request_id: &str) -> bool {
        self.ai.provider_confirmations.is_open(request_id)
    }

    /// The provider confirmations that are still open, as shown to the user
    /// (key and sanitized request), in registration order.
    pub fn open_provider_confirmations(
        &self,
    ) -> Vec<(String, ssh_manager_core::ai::ProviderConfirmation)> {
        self.ai.provider_confirmations.open_requests()
    }

    /// Registers an open provider confirmation and returns its key; `None`
    /// when its request id is already open.
    pub(crate) fn register_provider_confirmation(
        &self,
        request: &ssh_manager_core::ai::ProviderConfirmation,
        tab: crate::state::SessionId,
    ) -> Option<String> {
        use crate::pending_request_notifier::{ActionCategory, PendingRequestKind, RequestSource};
        // A reused open id is ignored, so it must not be reported either: the
        // report starts only for a request that is going to be registered.
        // (The registry lock is not held while the notifier runs; a racing
        // duplicate still ends its report when `register` refuses it.)
        if self.ai.provider_confirmations.is_open(&request.request_id) {
            return None;
        }
        // Issue #1709: reported like an action confirmation; the content is
        // the provider's, so only the kind is named.
        let notice = self.begin_pending_request(
            PendingRequestKind::ActionConfirmation(ActionCategory::Provider),
            RequestSource::AiChat,
            Some(tab),
        );
        self.ai.provider_confirmations.register(request, notice)
    }

    /// The user's answer to a provider confirmation (by registration key),
    /// handed to the provider. An unknown key or option is ignored and logged.
    pub fn answer_provider_confirmation(
        &self,
        key: &str,
        option_id: &str,
    ) -> crate::provider_confirmation::ProviderAnswerResult {
        // Without a provider nothing was ever registered.
        let Some(chat) = self.chat_provider() else {
            return crate::provider_confirmation::ProviderAnswerResult::UnknownRequest;
        };
        self.ai
            .provider_confirmations
            .answer(&*chat.provider, key, option_id)
    }

    /// Resolves a request that is never shown (malformed, side call without a
    /// chat) as cancelled. An id that is open in the chat turn gets no outcome
    /// here (logged and ignored): the open request's answer is the one
    /// outcome for that id.
    pub(crate) fn refuse_provider_confirmation(
        &self,
        request: &ssh_manager_core::ai::ProviderConfirmation,
    ) {
        let Some(chat) = self.chat_provider() else {
            return;
        };
        if !self
            .ai
            .provider_confirmations
            .refuse_unless_open(&*chat.provider, &request.request_id)
        {
            tracing::warn!("provider confirmation ignored: request id is already open");
        }
    }

    /// Resolves every open provider confirmation as cancelled (turn stopped
    /// or ended, session closed). Returns their keys.
    pub fn cancel_provider_confirmations(&self) -> Vec<String> {
        self.chat_provider().map_or_else(Vec::new, |chat| {
            self.ai.provider_confirmations.cancel_all(&*chat.provider)
        })
    }
}
