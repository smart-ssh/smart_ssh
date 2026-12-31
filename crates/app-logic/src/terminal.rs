//! Issue #2241: the terminal commands (`open_terminal`, `terminal_input`,
//! `terminal_resize`, `close_terminal`, `close_all_terminals`), Tauri-free.

use std::sync::Arc;

use ssh_manager_core::ssh::PtySize;

use crate::error::{CommandError, CommandResult, ResultCodeExt};
use crate::events::EventEmitter;
use crate::mcp_sessions::McpSessionRegistry;
use crate::session::{
    close_shell, require_session, spawn_terminal_actor, SessionManager, TerminalCommand,
    TerminalId, Terminals,
};
use crate::start_directory::{open_shell_in_start_directory, TerminalStartDto};
use crate::state::SessionId;

/// `open_terminal`: opens a further shell of the session under `terminal_id`
/// and starts its actor. MCP sessions have no terminal (Spec 0104, §4).
// every argument is a distinct collaborator
#[allow(clippy::too_many_arguments)]
pub async fn open_terminal(
    mcp: &McpSessionRegistry,
    sessions: &SessionManager,
    session_id: SessionId,
    terminal_id: TerminalId,
    emitter: Arc<dyn EventEmitter>,
    tasks: impl FnOnce() -> crate::tasks::TaskScope,
) -> CommandResult<TerminalStartDto> {
    mcp.ensure_user_session(session_id)?;
    let session = require_session(sessions, session_id)?;
    let reservation = Terminals::reserve(&session, terminal_id)?;

    // Default size until the frontend reports the real one.
    // Issue #2219: the connection is captured under the lock the shell open
    // holds, so a reconnect landing during the open cannot adopt the old shell.
    let (mut shell, start, opened_on) =
        open_shell_in_start_directory(&session, PtySize { cols: 80, rows: 24 }).await?;

    // Closed, retired or reconnected while opening: no shell is left running.
    let seat = if opened_on.replaced(&session) {
        None
    } else {
        reservation.activate()
    };
    let Some(seat) = seat else {
        close_shell(shell.as_mut()).await;
        return Err(CommandError::with_code(
            "The terminal was closed while it was opening",
            "TERMINAL_CLOSED_DURING_OPEN",
        ));
    };
    spawn_terminal_actor(
        session_id,
        Arc::clone(&session),
        opened_on,
        shell,
        seat,
        emitter,
        &tasks(),
    );
    Ok(start)
}

/// `terminal_input` / `terminal_resize`: sends `command` to one terminal.
pub async fn send_terminal_command(
    sessions: &SessionManager,
    session_id: SessionId,
    terminal_id: TerminalId,
    command: TerminalCommand,
) -> CommandResult<()> {
    require_session(sessions, session_id)?
        .conn
        .terminals
        .sender(terminal_id)?
        .send(command)
        .await
        .map_err(|_| "Terminal-Kanal bereits geschlossen")
        .or_code("TERMINAL_CHANNEL_CLOSED")?;
    Ok(())
}

/// `close_terminal`: ends one shell. Unknown and already closed ids are
/// harmless.
pub async fn close_terminal(
    sessions: &SessionManager,
    session_id: SessionId,
    terminal_id: TerminalId,
) -> CommandResult<()> {
    require_session(sessions, session_id)?
        .conn
        .terminals
        .close(terminal_id)
        .await;
    Ok(())
}

/// `close_all_terminals`: ends every shell of the session.
pub async fn close_all_terminals(
    sessions: &SessionManager,
    session_id: SessionId,
) -> CommandResult<()> {
    require_session(sessions, session_id)?
        .conn
        .terminals
        .close_all()
        .await;
    Ok(())
}

#[cfg(test)]
mod tests;
