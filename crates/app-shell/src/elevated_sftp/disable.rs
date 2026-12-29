//! Switching the elevated channel off (Spec 0084, §9; issue #622).

use super::{ElevatedSftpRegistry, ElevationDisableDto};
use crate::commands::BrowserAccess;
use crate::file_ops::{StopReason, STOP_WAIT};
use app_logic::error::CommandResult;
use app_logic::session::SessionManager;
use app_logic::state::SessionId;

/// Schaltet den erhöhten Kanal einer Sitzung aus und **widerruft** ihn.
///
/// Spec 0084, §9 (Klarstellungen 2026-09-28):
/// * Der Widerruf wartet, bis ein gerade laufender Vorgang auf dem Kanal
///   fertig ist, und nimmt den Kanal dann heraus — ein Befehl, der ihn noch
///   festhält, scheitert danach beim Zugriff, statt weiter erhöht zu
///   arbeiten.
/// * Eine **unbekannte** Sitzungskennung liefert
///   `Err("session not found")`; „nicht aktiv“ (also `Ok`, ohne dass
///   etwas passiert) gilt nur für eine bekannte Sitzung ohne Kanal (T9).
///
/// Issue #622: Laufen noch erhöhte Operationen, passiert ohne `confirm_stop`
/// **nichts** — die Liste kommt zurück (`disabled == false`) und der Kanal
/// bleibt offen, nur für diese Operationen. Mit `confirm_stop` werden sie
/// zuerst gestoppt (und räumen ihre Teilergebnisse über den noch gültigen
/// Kanal auf), erst danach wird widerrufen.
pub(crate) async fn disable(
    sessions: &SessionManager,
    registry: &ElevatedSftpRegistry,
    session_id: SessionId,
    confirm_stop: bool,
    access: &BrowserAccess,
) -> CommandResult<ElevationDisableDto> {
    app_logic::session::require_session(sessions, session_id)?;
    let running = registry.ops().running_elevated(session_id);
    if !running.is_empty() {
        if !confirm_stop {
            return Ok(ElevationDisableDto {
                disabled: false,
                running_operations: running,
            });
        }
        stop_running_and_wait(registry, session_id).await;
    }
    if let Some(slot) = registry.take(session_id, access) {
        if slot.revoke().await {
            tracing::info!(
                source = "manual",
                reason = "manual",
                "file browser elevated rights disabled"
            );
        }
    }
    Ok(ElevationDisableDto {
        disabled: true,
        running_operations: Vec::new(),
    })
}

/// Nur für Tests: das Ausschalten ohne Bestätigungsdialog und ohne die
/// laufenden Operationen vorher zu stoppen — der reine Widerruf des Kanals,
/// wie ihn Trennen und Neu-Aktivieren auslösen. Die Widerrufs-Tests (Spec
/// 0084/0085) prüfen damit, dass ein Widerruf mitten in einem Befehl sofort
/// wirkt.
#[cfg(test)]
pub(crate) async fn disable_now(
    sessions: &SessionManager,
    registry: &ElevatedSftpRegistry,
    session_id: SessionId,
    access: &BrowserAccess,
) -> CommandResult<()> {
    app_logic::session::require_session(sessions, session_id)?;
    if let Some(slot) = registry.take(session_id, access) {
        slot.revoke().await;
    }
    Ok(())
}

/// Issue #622: bestätigtes Stoppen — Transfers enden beim nächsten Stück,
/// Rekursionen beim nächsten Eintrag; danach bleibt Zeit fürs Aufräumen
/// (Temp-Datei, Teil-Upload), das noch den Kanal braucht. Bleibt eine
/// Operation hängen, wird nach [`STOP_WAIT`] trotzdem widerrufen
/// (Sicherheit vor Aufräumen).
pub(super) async fn stop_running_and_wait(registry: &ElevatedSftpRegistry, session_id: SessionId) {
    registry
        .ops()
        .stop_elevated(session_id, StopReason::Stopped);
    registry
        .ops()
        .wait_elevated_idle(session_id, STOP_WAIT)
        .await;
}
