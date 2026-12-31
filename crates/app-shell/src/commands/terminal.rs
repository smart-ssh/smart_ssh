//! Spec 0005: interaktives Terminal — Teil der Spec-0083-Aufteilung von
//! `commands.rs`. Issue #2241: ein Terminal wird durch Sitzungs- und
//! Terminal-ID adressiert.

use std::sync::Arc;

use tauri::{AppHandle, State};

use ssh_manager_core::ssh::PtySize;

use crate::event_emitter::TauriEventEmitter;
use app_logic::error::CommandResult;
use app_logic::events::EventEmitter;
use app_logic::session::{TerminalCommand, TerminalId};
use app_logic::start_directory::TerminalStartDto;
use app_logic::state::{AppState, SessionId};
use app_logic::terminal::send_terminal_command;

/// Spec 0102: öffnet eine Shell und wechselt ggf. sichtbar ins
/// Startverzeichnis des Servers (s. `app_logic::start_directory::
/// open_shell_in_start_directory`). Das Ergebnis trägt den einmaligen
/// Hinweis, falls das Verzeichnis fehlt.
#[tauri::command]
pub async fn open_terminal(
    app: AppHandle,
    state: State<'_, AppState>,
    session_id: SessionId,
    terminal_id: TerminalId,
) -> CommandResult<TerminalStartDto> {
    app_logic::terminal::open_terminal(
        &state.mcp.sessions,
        &state.sessions,
        session_id,
        terminal_id,
        Arc::new(TauriEventEmitter(app.clone())) as Arc<dyn EventEmitter>,
        || crate::background_tasks::session_scope(&app, session_id),
    )
    .await
}

/// Forwards raw keyboard input to one terminal (Spec 0005).
#[tauri::command]
pub async fn terminal_input(
    state: State<'_, AppState>,
    session_id: SessionId,
    terminal_id: TerminalId,
    data: Vec<u8>,
) -> CommandResult<()> {
    let command = TerminalCommand::Write(data);
    send_terminal_command(&state.sessions, session_id, terminal_id, command).await
}

/// Resizes the PTY of one terminal to the size the frontend reports (Spec 0005).
#[tauri::command]
pub async fn terminal_resize(
    state: State<'_, AppState>,
    session_id: SessionId,
    terminal_id: TerminalId,
    cols: u16,
    rows: u16,
) -> CommandResult<()> {
    let command = TerminalCommand::Resize(PtySize { cols, rows });
    send_terminal_command(&state.sessions, session_id, terminal_id, command).await
}

/// Ends one shell; unknown and closed ids are harmless (issue #2241).
#[tauri::command]
pub async fn close_terminal(
    state: State<'_, AppState>,
    session_id: SessionId,
    terminal_id: TerminalId,
) -> CommandResult<()> {
    let session = app_logic::session::require_session(&state.sessions, session_id)?;
    session.conn.terminals.close(terminal_id).await;
    Ok(())
}

/// Ends every shell of the session: a freshly loaded frontend knows none of
/// them (issue #2241).
#[tauri::command]
pub async fn close_all_terminals(
    state: State<'_, AppState>,
    session_id: SessionId,
) -> CommandResult<()> {
    let session = app_logic::session::require_session(&state.sessions, session_id)?;
    session.conn.terminals.close_all().await;
    Ok(())
}
