use std::pin::Pin;

use futures::Stream;

use super::provider_interaction::ConfirmationOutcome;
use super::redacted_context::RedactedContext;
use super::types::AiEvent;

/// Einheitliche Abstraktion über eine frei wählbare KI (OpenAI, Anthropic,
/// lokale Modelle via Ollama, generischer OpenAI-kompatibler Endpoint),
/// Spec 0006 Abschnitt 3.
///
/// **Wichtige Abgrenzung** (Spec 0006, Abschnitt 1): dieser Trait schlägt
/// Aktionen nur vor. Er führt nichts aus und umgeht nie die Filter-Engine
/// (Spec 0002) — jede `SuggestCommand`-Aktion durchläuft unverändert deren
/// Präzedenz-Kette, unabhängig davon, welcher Provider sie erzeugt hat.
///
/// Bewusst **ohne** `#[async_trait]`, obwohl die Spec-Skizze das Attribut
/// zeigt: `send()` selbst ist keine `async fn` (die einzige Methode, die
/// `async_trait` transformieren würde), sondern eine synchrone Methode, die
/// einen bereits dyn-kompatiblen `Pin<Box<dyn Stream<...> + Send>>`
/// zurückgibt — die eigentliche Netzwerk-I/O passiert beim *Pollen* dieses
/// Streams, nicht beim Aufruf von `send()` selbst. `async_trait` hätte hier
/// nichts zu transformieren.
pub trait AiProvider: Send + Sync {
    /// Starts one request for the redacted `context`; the events arrive on
    /// the returned stream.
    fn send(&self, context: RedactedContext) -> Pin<Box<dyn Stream<Item = AiEvent> + Send>>;

    /// Issue #169 (Spec 0105 §7): bietet ab jetzt für den Rest der Lebenszeit
    /// dieser Instanz (= der Sitzung) kein Web-Werkzeug mehr an. Aufgerufen,
    /// nachdem der Provider eine Anfrage mit
    /// [`AiError::WebResearchRejected`](super::types::AiError::WebResearchRejected)
    /// abgelehnt hat. Ändert keine gespeicherte Einstellung. Default: nichts
    /// (Provider ohne Web-Werkzeuge).
    fn disable_web_research(&self) {}

    /// Issue #599: id of the most recent request this provider started, the
    /// same value that its own log lines carry as `request_id`. Lets the chat
    /// turn log its final error with a correlatable id. Default: none.
    fn last_request_id(&self) -> Option<uuid::Uuid> {
        None
    }

    /// Issue #1639 (Spec 0006): the answer to an
    /// [`AiEvent::ConfirmationRequested`] of this provider. `Cancelled` when
    /// the turn was stopped, the session closed, the stream ended or the
    /// request id is unknown — unanswered means rejected. Use a fresh
    /// request id for every request on one instance (never reuse one, not after
    /// settlement, not across concurrent streams) and treat the first outcome
    /// per id as final. A request refused before it was registered can get a
    /// second outcome later (the user's answer, or a later cancel: turn
    /// stopped or ended, session closed or dropped); ignore it.
    ///
    /// When the session resolves through its registry it calls this while the
    /// registry lock is held, so an implementation must not block and must not
    /// call back into the session (answer, cancel, register): that would
    /// deadlock. Default: nothing (built-in providers never ask).
    fn resolve_confirmation(&self, _request_id: &str, _outcome: ConfirmationOutcome) {}
}
