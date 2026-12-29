//! Check whether a chat history holds untrusted (remote or web) content.

use ssh_manager_core::ai::{ChatMessage, MessageContent};

/// Spec 0039, Abschnitt 5: "Bei Session Resume mit vorbelasteter Historie
/// startet die Sitzung mit `true`." Es gibt aktuell **keinen** Resume-Pfad
/// (`docs/specs/0034-chat-session-persistence.md` ist noch Entwurf,
/// `SessionContext.history` startet in `app_shell::commands::connect` immer
/// mit `Vec::new()`) — diese Funktion ist die dafür vorbereitete Prüfung,
/// heute aber faktisch immer mit einer leeren Historie aufgerufen.
///
/// `MessageContent::CommandResult` zählt IMMER als untrusted-Inhalt: das
/// darin gehaltene `CommandOutput` wird erst beim tatsächlichen Versand an
/// den KI-Provider über `ai::fence_untrusted` in `<stdout>`/`<stderr>`-Tags
/// gepackt (`ai-providers::{anthropic,openai_compatible}::
/// format_command_result`) — im in-memory `ChatMessage` selbst steht noch
/// kein Fence-Text, ein reiner String-Scan würde solche Einträge sonst
/// übersehen. `MessageContent::Text` und `MessageContent::ActionError` (SFTP-Dateiinhalt, Fehlertext, ggf. künftig
/// weitere Fälle) werden dagegen bereits VOR dem Push in die Historie
/// gefenced (s. `orchestration::execute_read_remote_file`), erkennbar am
/// literalen Tag-Text.
pub fn history_contains_untrusted_content(history: &[ChatMessage]) -> bool {
    // Spec 0064 Nachtrag: aus `fence_markers()` abgeleitet statt einer
    // separat hier gepflegten Tag-Liste — ein hartcodiertes Array hätte
    // bei der Einführung von `UntrustedKind::RemoteOsInfo` in diesem
    // Schritt still unvollständig bleiben können (genau die Drift-Gefahr,
    // vor der `fence_markers()`s eigener Doc-Kommentar warnt). Filtert auf
    // öffnende Tags (kein `</...>`, kein gemeinsames `<source>`).
    let open_tags: Vec<String> = ssh_manager_core::ai::fence_markers()
        .into_iter()
        .filter(|marker| {
            marker.starts_with('<') && !marker.starts_with("</") && marker != "<source>"
        })
        .collect();
    history.iter().any(|message| match &message.content {
        MessageContent::CommandResult { .. } => true,
        // Issue #2247: server text in a failure is fenced, so the same tag scan.
        MessageContent::Text(text) | MessageContent::ActionError(text) => {
            open_tags.iter().any(|tag| text.contains(tag.as_str()))
        }
        // Kommando/Grund stammen von der KI selbst bzw. der lokalen
        // Filter-Engine, nie vom Remote-Server (s. `format_action_
        // rejected`-Doc-Kommentar in `ai-providers`) — keine untrusted
        // Quelle.
        MessageContent::ActionRejected { .. } => false,
        // Issue #162: Inhalt aus dem offenen Web (Spec 0039).
        MessageContent::WebActivity(_) => true,
        MessageContent::ProviderActivity(_) => false, // Issue #1639: display only
        // Issue #504 (ADR 0141, decision 4): every extension part, also
        // after resume and whatever its source.
        MessageContent::Extension(_) => true,
        MessageContent::Sealed(_) => true,
        // Issue #545: AI-originated text, like an assistant `Text`.
        MessageContent::Question { .. } => false,
    })
}
