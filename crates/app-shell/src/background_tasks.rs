//! Issue #879: wiring of the process-wide `TaskSupervisor` into Tauri.

use std::sync::Arc;
use std::time::Duration;

use app_logic::tasks::{TaskScope, TaskSupervisor};

/// One supervisor per process. Spawns onto the Tauri runtime, because setup
/// code runs outside a Tokio context.
pub(crate) fn new_supervisor() -> Arc<TaskSupervisor> {
    Arc::new(TaskSupervisor::with_handle(tauri::async_runtime::block_on(
        async { tokio::runtime::Handle::current() },
    )))
}

/// The app scope: tasks spawned here end at app exit. Exported from the crate
/// root so extension crates can spawn supervised tasks (Spec 0038).
pub fn app_scope<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> TaskScope {
    use tauri::Manager;
    app.state::<Arc<TaskSupervisor>>().app_scope()
}

/// Issue #881: the scope of one session. Tasks spawned here end when the
/// session is closed (`CloseContext::close`).
pub(crate) fn session_scope<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    session_id: app_logic::state::SessionId,
) -> TaskScope {
    use tauri::Manager;
    app.state::<Arc<TaskSupervisor>>().session_scope(session_id)
}

/// Hands the session scope to a transport (SFTP tap pumps), see
/// `SshTransport::set_task_spawner`.
pub(crate) fn session_spawner<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    session_id: app_logic::state::SessionId,
) -> ssh_manager_core::ssh::TaskSpawner {
    let scope = session_scope(app, session_id);
    ssh_manager_core::ssh::TaskSpawner::new(move |name, fut| scope.spawn(name, fut))
}

/// Exit steps (issues #669, #1532, #1539), each bounded so a hanging one
/// cannot block exit: (1) stop background services, (2) cancel and await the
/// session scopes, (3) emit `SessionEnded { AppExit }` for the started
/// sessions, (4) shut down the app scope, which holds the activity worker and
/// gets its own budget to drain the queue, (5) close the database pool so the
/// WAL is checkpointed.
pub(crate) fn shutdown_at_exit(app: &tauri::AppHandle) {
    use tauri::Manager;
    if let Some(host) = app.try_state::<crate::ServiceHost>() {
        tauri::async_runtime::block_on(host.stop_all());
    }
    if let (Some(tasks), Some(state)) = (
        app.try_state::<Arc<TaskSupervisor>>(),
        app.try_state::<app_logic::state::AppState>(),
    ) {
        tauri::async_runtime::block_on(
            state
                .sessions
                .shutdown_for_exit(&tasks, app_logic::tasks::ExitBudget::default()),
        );
    } else if let Some(tasks) = app.try_state::<Arc<TaskSupervisor>>() {
        tauri::async_runtime::block_on(tasks.shutdown(Duration::from_secs(3)));
    }
    // Last: closing the shared pool checkpoints the WAL, so no change (a move
    // marker, a trusted host key) is left only in the `-wal` (Spec 0101, A12.1).
    if let Some(handle) = app.try_state::<crate::security_settings::SecurityStoreHandle>() {
        let closed = tauri::async_runtime::block_on(tokio::time::timeout(
            Duration::from_secs(3),
            handle.0.close(),
        ));
        if closed.is_err() {
            tracing::warn!("closing the database pool at exit timed out");
        }
    }
}

/// Activates the custom window decoration of the main window (desktop only).
pub(crate) fn activate_window_decoration<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    #[cfg(not(target_os = "android"))]
    {
        use tauri::Manager;
        use tauri_plugin_decoration::WebviewWindowExt;
        if let Some(window) = app.get_webview_window("main") {
            app_scope(app).spawn("window-decoration", async move {
                let _ = window.activate_decoration().await;
                #[cfg(target_os = "macos")]
                {
                    // Spec 0014 Abschnitt 3 & 6: macOS Ampel-Inset (Startwert 12.0, 16.0)
                    let _ = window.set_traffic_lights_inset(12.0, 16.0).await;
                }
            });
        }
    }
    #[cfg(target_os = "android")]
    let _ = app;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tauri::test::{mock_builder, mock_context, noop_assets};

    /// Issue #1164: an extension reaches the app scope from an `AppHandle`
    /// and its task is cancelled by `TaskSupervisor::shutdown`.
    #[test]
    fn test_app_scope_task_is_cancelled_by_supervisor_shutdown() {
        let app = mock_builder()
            .build(mock_context(noop_assets()))
            .expect("mock app");
        let supervisor = new_supervisor();
        tauri::Manager::manage(&app, supervisor.clone());

        let (started_tx, started_rx) = tokio::sync::oneshot::channel::<()>();
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = cancelled.clone();
        tauri::async_runtime::block_on(async {
            assert!(app_scope(app.handle()).spawn("ext-probe-1164", async move {
                struct Guard(Arc<AtomicBool>);
                impl Drop for Guard {
                    fn drop(&mut self) {
                        self.0.store(true, Ordering::SeqCst);
                    }
                }
                let _g = Guard(flag);
                let _ = started_tx.send(());
                std::future::pending::<()>().await;
            }));
            started_rx.await.expect("task started");
            let reports = supervisor.shutdown(Duration::from_secs(5)).await;
            assert!(reports.iter().all(|r| !r.timed_out));
        });
        assert!(cancelled.load(Ordering::SeqCst));
    }
}
