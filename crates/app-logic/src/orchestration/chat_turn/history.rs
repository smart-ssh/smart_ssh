//! Adding to a session's history: the one place that also keeps
//! `mcp_origin_flags` in step and persists the entry.

use ssh_manager_core::ai::{ChatMessage, MessageContent, Role};

use crate::session::Session;

/// Spec 0034, Abschnitt 4: Jede Nachricht wird sofort gespeichert, nicht erst
/// am Verbindungsende. Zentrale Stelle statt an jedem der zahlreichen
/// `history.push(...)`-Aufrufer einzeln zu duplizieren — sonst reicht ein
/// vergessener Aufrufer, um eine Nachrichtenart lautlos nie zu
/// persistieren. Persistiert nur, wenn diese Session überhaupt an eine
/// `chat_sessions`-Zeile gebunden ist (`chat_session_store`/
/// `chat_session_id` beide `Some`, s. `Session`-Doc-Kommentar) — Tests
/// bleiben dadurch unverändert reines In-Memory-Verhalten. MCP-Herkunft
/// wird NICHT hier abgefangen, sondern vom Aufrufer entschieden — dafür gibt
/// es `push_history_scoped` mit explizitem `persist: false`.
///
/// Ein Persistenzfehler beendet den Chat-Turn nicht (nur geloggt) — ein
/// DB-Schreibfehler mitten in einer laufenden KI-Antwort dem Nutzer als
/// harten Turn-Abbruch zu zeigen wäre unverhältnismäßig; die Nachricht
/// bleibt im In-Memory-`SessionContext` in jedem Fall korrekt sichtbar,
/// nur ihre Persistenz fehlt dann für diesen einen Eintrag.
pub async fn push_history(session: &Session, message: ChatMessage) {
    push_history_scoped(session, message, true).await;
}

/// Where [`push_history_at`] puts an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryPlacement {
    /// At the end; `persist: false` for MCP origin (Spec 0034, section 10).
    Append { persist: bool },
    /// In front of the user text ending the history (else at the end); in
    /// memory only and not MCP-originated, as stored behind that text it would
    /// make a restored chat unretryable.
    BeforeLastUserText,
}

/// Whether `message` is a text the user sent.
pub fn is_user_text(message: &ChatMessage) -> bool {
    matches!(
        message,
        ChatMessage {
            role: Role::User,
            content: MessageContent::Text(_),
        }
    )
}

/// Wie [`push_history`], mit expliziter Kontrolle darüber, ob die
/// Nachricht auch persistiert wird (Spec 0040, Abschnitt 4): `persist:
/// false` für MCP-Herkunft — Spec 0034, Abschnitt 10 verlangt, dass
/// MCP-Aktionen keine persistierte, wiederaufnehmbare Historie erzeugen.
/// Eine MCP-Sitzung hat ohnehin keine `chat_sessions`-Zeile und nutzt nie
/// die Sitzung eines Nutzer-Tabs (`mcp_backend::AppMcpBackend::
/// ensure_session`); das Flag hält die Regel unabhängig davon ein. Der In-Memory-
/// `SessionContext` wird in JEDEM Fall aktualisiert — nur der DB-
/// Schreibzugriff wird unterdrückt, s. Aufrufer in `handle_action_
/// proposed`/`handle_user_decision`/`execute_*`.
///
/// Hands out [`push_history_at`]'s future itself: another `async` layer would
/// hold `message` a second time and grow every action future that pushes.
pub(crate) fn push_history_scoped(
    session: &Session,
    message: ChatMessage,
    persist: bool,
) -> impl std::future::Future<Output = ()> + '_ {
    push_history_at(session, message, HistoryPlacement::Append { persist })
}

/// The one place that adds to `context.history` and keeps
/// `mcp_origin_flags` in step (see [`push_history_scoped`]).
pub(crate) async fn push_history_at(
    session: &Session,
    message: ChatMessage,
    placement: HistoryPlacement,
) {
    let persist = placement == HistoryPlacement::Append { persist: true };
    let mcp_origin = placement == HistoryPlacement::Append { persist: false };
    {
        // `mcp_origin_flags` (Spec 0057 §2.1) and the "last entry is a user
        // text" check are under the SAME `context` lock as the insert, see the
        // doc comment of `SafetyState::mcp_origin_flags`.
        let mut ctx = session.ai.context.lock().await;
        let mut at = ctx.history.len();
        if placement == HistoryPlacement::BeforeLastUserText
            && ctx.history.last().is_some_and(is_user_text)
        {
            at -= 1;
        }
        ctx.history.insert(at, message.clone());
        session // Issue #2047: an entry inserted into the outdated prefix is new.
            .ai
            .outdated_note_prefix
            .fetch_min(at, std::sync::atomic::Ordering::SeqCst);
        // Spec 0088, A4.1: vergiftungstolerant — ein Panic hier liesse
        // `history` und `mcp_origin_flags` dauerhaft verschieden lang
        // zurück, und die Kompaktierung müsste jede Nachricht defensiv als
        // MCP-originiert behandeln (s. `group_mcp_flags_by_round`).
        let mut flags =
            ssh_manager_core::sync::lock_tolerating_poison(&session.safety.mcp_origin_flags);
        let flag_at = at.min(flags.len());
        flags.insert(flag_at, mcp_origin);
    }
    if !persist {
        return;
    }

    let Some(store) = &session.persistence.chat_session_store else {
        return;
    };
    let Some(chat_session_id) = *session.persistence.chat_session_id.lock().await else {
        return;
    };
    if let Err(err) = store.append_message(chat_session_id, &message).await {
        tracing::warn!(error = %err, "chat message persistence failed");
    }
}
