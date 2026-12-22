//! Kernschleife eines Chat-Turns (Spec 0007, Abschnitt 6) — bewusst als
//! reine, von Tauri unabhängige `async fn` gehalten (nimmt `&Session` +
//! `&dyn EventEmitter` + `&dyn ProfileStore`, keinen `tauri::AppHandle`
//! direkt), damit sie ohne laufende Tauri-Runtime gegen
//! `MockAiProvider`/`MockSshTransport` testbar ist (Aufgabenstellung Teil
//! 2, Punkt 5).
//!
//! `run_chat_turn` besteht aus 1..n Runden gegen `AiProvider::send()`
//! (`run_one_round`, je genau eine KI-Antwort: 0..n `TextDelta`s, 0..n
//! `ActionProposed`s, dann `Done`/`Error`). **Wurde in einer Runde
//! mindestens eine vorgeschlagene Aktion zu einem der vier Ausgänge aus
//! Spec 0021, Abschnitt 3 geführt** — tatsächlich ausgeführt (`AutoExec`
//! oder vom Nutzer bestätigt, inkl. `EditThenApprove`), vom Nutzer im
//! Bestätigungsdialog abgelehnt, oder automatisch durch die Filter-Engine
//! blockiert —, folgt automatisch eine weitere Runde mit dem inzwischen um
//! einen entsprechenden `MessageContent`-Eintrag (`CommandResult`/
//! Notiz-Zusammenfassung/`ActionRejected`) erweiterten Kontext. Ohne diesen
//! Automatismus bekäme die KI nach einer Ablehnung nie mit, dass (und
//! warum) nichts passiert ist, und der Nutzer bekäme nie eine Reaktion
//! darauf (Spec 0021, Abschnitt 1 — das war der gemeldete Bug: "nach
//! Ablehnen passiert nichts mehr"). Ursprünglich (vor Spec 0021) galt das
//! nur für tatsächlich ausgeführte Aktionen — s.
//! `docs/adr/0014-automatic-followup-round-after-executed-action.md` für die
//! Historie dieses Mechanismus, den Spec 0021 auf alle vier Ausgänge
//! erweitert, aber nicht grundlegend verändert.
//!
//! Das widerspricht nicht der im Projekt durchgehaltenen
//! Transparenz-/Bestätigungs-Philosophie (Spec 0002, Spec 0007 Abschnitt 5:
//! selbst `AutoExec`/`Deny` werden dem Nutzer nur *angezeigt*, nie verborgen
//! weitergesponnen): jede in einer Folgerunde neu vorgeschlagene Aktion
//! durchläuft erneut dieselbe Filter-Engine/Bestätigungslogik wie jede
//! andere auch — "automatisch weiterdenken" heißt nur, dass die KI
//! Ergebnisse automatisch sieht, nie, dass künftige Kommandos automatisch
//! ausgeführt werden (Spec 0021, Abschnitt 2). Begrenzt auf
//! [`chat_turn::MAX_AUTO_FOLLOWUP_ROUNDS`] Runden (Spec 0021, Abschnitt 4)
//! sowie jederzeit manuell abbrechbar über `Session::auto_continue_stop`
//! (Spec 0021, Abschnitt 5, `app_shell::commands::stop_auto_continuation`). Seit
//! Spec 0066 bricht der Stopp auch einen laufenden KI-Stream und die
//! Wartezeit vor dem Send sofort ab (`run_one_round`); ein bereits offener
//! Bestätigungsdialog und ein bereits laufendes Kommando bleiben
//! unangetastet.
//!
//! Spec 0083: die ursprünglich einzelne Datei ist in thematisch
//! geschnittene Module aufgeteilt (`chat_turn`, `action_exec`, `notes`,
//! `remote_files` — reine Umstrukturierung, keine Verhaltensänderung).
//! Diese Wurzel re-exportiert, was andere Module von `app-shell` bisher
//! unter `orchestration::…` erreicht haben, damit deren Aufrufstellen
//! unverändert bleiben.

//! **Kein `unwrap`/`expect` im Produktivcode dieses Modulbaums** (Spec
//! 0088, A4.2). Das `#![deny]` unten gilt für alles, was hier lexikalisch
//! darunter hängt — auch für die Untermodule in eigenen Dateien.
//!
//! Testcode ist ausgenommen, aber **nicht von allein**: Ohne
//! `allow-unwrap-in-tests` in einer `clippy.toml` meldet clippy auch jede
//! Stelle in den per `#[cfg(test)] mod …;` eingebundenen Testdateien
//! (nachgemessen: 366 Treffer). Die Ausnahme steht deshalb als `#[allow]`
//! an jeder Testmodul-Deklaration — lokal, statt workspaceweit, damit Lint
//! und Ausnahme vollständig in `orchestration/` bleiben (Spec 0088,
//! Nicht-Ziel „kein Lint außerhalb von `orchestration/`").
//!
//! **Wer hier ein neues Modul anlegt:** Die Ausnahme gehört an die
//! `#[cfg(test)] mod …`-Deklaration, nie als datei-weites `#![allow]` oben
//! in einer Datei — das schaltete den Schutz stillschweigend auch für den
//! Produktivcode derselben Datei ab (spec-reviewer-Fund, Runde 1).
//!
//! Für `test_support`, das auch unter dem Feature `test-support` kompiliert
//! wird (Issue #2248), steht die Deklaration unter
//! `#[cfg(any(test, feature = "test-support"))]`; das `#[expect(…)]` für die
//! Lints und das `#[cfg_attr(not(test), expect(dead_code, …))]` für die vom
//! `turn_harness` ungenutzten Doubles hängen ebenfalls an ihr.

// `unwrap_used` is denied workspace-wide; only `expect_used` is stricter here.
#![deny(clippy::expect_used)]

pub(crate) mod action_exec;
mod approval;
mod attachments;
mod chat_turn;
mod escalation;
mod live_output;
mod new_chat;
mod notes;
mod outgoing;
/// Spec 0088, A1: das Warten auf eine Bestätigung als Wert mit `Drop`.
mod pending_confirmation;
mod provider_notices;
mod remote_files;
#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests_exec_guard;
mod web_activity;
// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
// Issue #2248: also behind `test-support`, so `turn_harness` can build on the
// same doubles as the unit tests.
#[cfg(any(test, feature = "test-support"))]
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "only part of the doubles is used by `turn_harness`"
    )
)]
#[expect(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    reason = "test code"
)]
pub(crate) mod test_support;
#[cfg(any(test, feature = "test-support"))]
mod turn_harness;
#[cfg(any(test, feature = "test-support"))]
pub use turn_harness::{run_chat_turn_with, ChatTurnOutcome, ChatTurnSetup, ConfirmationChoice};

pub use approval::{ApprovedCommand, ApprovedFileWrite};
pub use attachments::{
    accept_extension_content, push_extension_parts, PreparedExtensionParts,
    ATTACHMENTS_REQUEST_TOO_LARGE, ATTACHMENTS_TOO_MANY, ATTACHMENTS_UNAVAILABLE,
    ATTACHMENTS_WHILE_BUSY, ATTACHMENT_INVALID, ATTACHMENT_TOO_LARGE, ATTACHMENT_UNRESOLVED,
};
pub use chat_turn::{run_chat_turn, RETRY_NOT_POSSIBLE};
pub use new_chat::{chat_switching_error, start_new_chat, CHAT_SWITCHING, NEW_CHAT_BUSY};
// `push_history`/`PENDING_ACTION_CONFIRM_TIMEOUT`/`SSH_HOST_KEY_CONFIRM_TIMEOUT`: auch von `app-shell`
// gebraucht (`commands::chat`/`commands::connect`), deshalb `pub` statt
// `pub(crate)` (Spec 0084, A6.4).
pub use chat_turn::{push_history, PENDING_ACTION_CONFIRM_TIMEOUT, SSH_HOST_KEY_CONFIRM_TIMEOUT};
pub(crate) use chat_turn::{
    seal_for_compaction, wait_for_ai_request_slot, wait_for_rate_limit_budget, SIDE_CALL_MAX_TOKENS,
};

// `app-shell::mcp_backend` ruft dies direkt auf.
pub(crate) use action_exec::state_independent_escalation_code;
#[cfg(any(test, feature = "test-support"))]
pub use action_exec::{decide_proposed_command, ProposedCommandDecision};
pub use action_exec::{handle_mcp_action_proposed, ApprovalObserver, NoApprovalObserver};
pub(crate) use outgoing::outgoing_scope;

pub use notes::{
    backfill_missing_chat_titles, execute_note_shrink_request, fallback_title_from_message,
    generate_session_title_after_first_answer, generate_session_title_on_disconnect,
    should_suggest_note_shrink, suggest_note_shrink_on_disconnect,
    suggest_note_update_on_disconnect, DisconnectNoteSuggestion, LocalNotes, NoteShrinkTarget,
    ProfileStoreNoteShrinkTarget,
};
// `app-shell::commands::{chat, notes}` brauchen beide direkt.
pub use notes::{propose_note_from_chat_content, LARGE_NOTE_DIALOG_THRESHOLD_CHARS};

// `app-shell::commands::elevation` ruft dies direkt auf.
pub use remote_files::ensure_sftp_open;

/// Issue #544: parses the output of the connect-time `id -u` probe. `Some(true)`
/// only for uid 0, `Some(false)` for another numeric uid, `None` (unknown) for
/// empty, non-numeric or otherwise odd output. Unknown never counts as root.
pub fn parse_id_u_output(raw: &str) -> Option<bool> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 10 || !trimmed.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    trimmed.parse::<u32>().ok().map(|uid| uid == 0)
}

/// Spec 0084, §4 (Schnitt `orchestration` → `commands::sanitize_uname_output`):
/// hierher verschoben, weil `orchestration` (Tauri-frei, zieht nach
/// `app-logic`) diese Funktion in Tests braucht (Spec 0013, SEC-02, T5) und
/// die Funktion selbst Tauri-frei ist — sie gehörte vorher zu
/// `commands::diagnostics_export` (Tauri-gebunden, bleibt in `app-shell`),
/// das `commands::connect` weiterhin über diesen Pfad aufruft.
///
/// Validiert und bereinigt `uname -a` Output vor der Aufnahme in den
/// privilegierten System-Prompt: max 256 Zeichen, nur erlaubte Zeichen
/// (alphanumerisch, . _ - # : space tab), keine Steuerzeichen oder
/// Zeilenumbrüche.
pub fn sanitize_uname_output(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 256 {
        return None;
    }
    if trimmed.chars().all(|c| {
        c.is_ascii_alphanumeric()
            || c == '.'
            || c == '_'
            || c == '-'
            || c == ' '
            || c == '\t'
            || c == '#'
            || c == ':'
    }) {
        Some(trimmed.to_string())
    } else {
        None
    }
}

#[cfg(test)]
mod id_u_tests {
    use super::parse_id_u_output;

    #[test]
    fn parses_uid() {
        assert_eq!(parse_id_u_output("0\n"), Some(true));
        assert_eq!(parse_id_u_output("1000\n"), Some(false));
        assert_eq!(parse_id_u_output("00"), Some(true));
    }

    #[test]
    fn unknown_for_garbage() {
        for raw in [
            "",
            "  \n",
            "root",
            "0 1",
            "-1",
            "uid=0(root)",
            "0x0",
            "99999999999",
        ] {
            assert_eq!(parse_id_u_output(raw), None, "{raw:?}");
        }
    }
}
