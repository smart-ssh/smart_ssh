//! Tauri bindings of [`super::PendingRequestNotifications`]: the main window,
//! the notification plugin and the two settings.

use std::sync::Arc;

use app_logic::pending_request_notifier::PendingRequestId;
use app_logic::state::AppState;
use tauri::{AppHandle, Manager, UserAttentionType, WindowEvent};
use tauri_plugin_notification::NotificationExt;

use super::settings::StoreSettings;
use super::{InstalledNotifier, MainWindow, NotificationBackend, PendingRequestNotifications};

const MAIN_WINDOW: &str = "main";

/// The notification plugin: shows a notification, cannot remove or
/// observe one on desktop. The fallback of the native backends.
pub(super) struct PluginBackend(pub(super) AppHandle);

impl NotificationBackend for PluginBackend {
    fn show(&self, id: PendingRequestId, title: &str, body: &str) {
        // The body is never logged (Spec 0094).
        if let Err(err) = self
            .0
            .notification()
            .builder()
            .title(title)
            .body(super::text::body_for_platform(body))
            .show()
        {
            tracing::warn!(error = %err, request = %id, "pending request notification could not be shown");
        }
    }

    fn remove(&self, id: PendingRequestId) {
        // The plugin cannot remove a delivered notification on desktop.
        tracing::debug!(request = %id, "removing a delivered notification is not supported here");
    }

    fn remove_all(&self) {}
}

struct TauriWindow(AppHandle);

impl MainWindow for TauriWindow {
    fn request_attention(&self, on: bool) {
        let Some(window) = self.0.get_webview_window(MAIN_WINDOW) else {
            return;
        };
        let kind = on.then_some(UserAttentionType::Critical);
        if let Err(err) = window.request_user_attention(kind) {
            tracing::warn!(error = %err, "could not change the attention request of the window");
        }
    }

    fn focus(&self) {
        crate::single_instance::focus_main_window(&self.0);
    }
}

/// `true` while the main window is focused, visible and not minimized.
fn window_in_foreground(app: &AppHandle) -> bool {
    let Some(window) = app.get_webview_window(MAIN_WINDOW) else {
        return false;
    };
    window.is_focused().unwrap_or(false)
        && window.is_visible().unwrap_or(false)
        && !window.is_minimized().unwrap_or(false)
}

/// The notification backend of this OS (Linux, macOS and Windows: native,
/// with the plugin as fallback; elsewhere the plugin).
fn notification_backend(app: &AppHandle) -> Box<dyn NotificationBackend> {
    let plugin = PluginBackend(app.clone());
    #[cfg(target_os = "linux")]
    return Box::new(super::linux::LinuxBackend::new(app.clone(), plugin));
    #[cfg(windows)]
    return Box::new(super::windows::WindowsBackend::new(app.clone(), plugin));
    #[cfg(target_os = "macos")]
    return super::macos::backend(app, plugin);
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    Box::new(plugin)
}

/// Installs the desktop notifier into the app state's hub, once the state is
/// managed (keychain mode: at setup; password mode: right after the unlock).
pub(crate) fn install(app: &AppHandle) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    if app.try_state::<InstalledNotifier>().is_some() {
        return;
    }
    let notifier = Arc::new(PendingRequestNotifications::new(
        notification_backend(app),
        Box::new(TauriWindow(app.clone())),
        Box::new(StoreSettings(app.clone())),
        window_in_foreground(app),
    ));
    app.manage(InstalledNotifier(notifier.clone()));
    state.pending_request_hub.install(notifier);
}

/// Window events of the main window: focus, minimize and visibility decide
/// whether a request counts as "in the background".
pub(crate) fn on_window_event(window: &tauri::Window, event: &WindowEvent) {
    if window.label() != MAIN_WINDOW {
        return;
    }
    let relevant = matches!(event, WindowEvent::Focused(_) | WindowEvent::Resized(_));
    if !relevant {
        return;
    }
    let Some(notifier) = window.try_state::<InstalledNotifier>() else {
        return;
    };
    // Minimizing arrives as a resize; hiding as a focus loss.
    let foreground = match event {
        WindowEvent::Focused(focused) => *focused && !window.is_minimized().unwrap_or(false),
        _ => window.is_focused().unwrap_or(false) && !window.is_minimized().unwrap_or(false),
    };
    notifier.0.set_foreground(foreground);
}
