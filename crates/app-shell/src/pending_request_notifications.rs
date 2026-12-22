//! Issue #1709, Spec 0119: native notification for requests that wait for the
//! user while the app window is not in the foreground.
//!
//! The backend reports every pending request through
//! `app_logic::pending_request_notifier::PendingRequestNotifier`. This module
//! is the desktop side: it follows the window focus, shows a notification
//! (through a small [`NotificationBackend`], one implementation per OS) and
//! asks the OS for attention. It only informs; a notification never approves
//! or denies anything. Activation can only bring the window to the front and
//! show the request's tab ([`PendingRequestNotifications::activate`]). The
//! Linux and Windows backends (`linux.rs`, `windows.rs`) remove a delivered
//! notification when its request ends or the window comes to the front and
//! call `activate` on a click; the plugin backend, which they fall back to,
//! can do neither on desktop.
//!
//! Everything here is independent of Tauri (window, notification and
//! settings sit behind traits) so that it is tested without a window.
//! `desktop.rs` holds the Tauri bindings.

use std::collections::HashMap;
use std::sync::Mutex;

use app_logic::events::EventEmitter;
use app_logic::pending_request_notifier::{
    PendingRequest, PendingRequestId, PendingRequestNotifier,
};
use app_logic::state::SessionId;
use app_logic::system_prompt::PromptLanguage;
use ssh_manager_core::sync::lock_tolerating_poison;

mod text;

#[cfg(not(target_os = "android"))]
pub(crate) mod desktop;

/// Id → handle bookkeeping of the native backends.
#[cfg(any(target_os = "linux", test))]
mod handles;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(any(windows, test))]
#[cfg_attr(
    not(windows),
    allow(
        dead_code,
        reason = "the Windows backend uses it; the tests cover it everywhere"
    )
)]
mod toast_tag;
#[cfg(windows)]
mod windows;

/// Installs the platform's notifier once the app state is managed; Android
/// has none (the call does nothing there).
pub(crate) fn install(app: &tauri::AppHandle) {
    #[cfg(not(target_os = "android"))]
    desktop::install(app);
    #[cfg(target_os = "android")]
    let _ = app;
}

/// The title of every notification.
pub(crate) const NOTIFICATION_TITLE: &str = "Smart SSH";

/// The OS notification itself. Calls never panic and never block for long.
pub(crate) trait NotificationBackend: Send + Sync {
    fn show(&self, id: PendingRequestId, title: &str, body: &str);
    /// Removes a delivered notification where the platform can (the native
    /// Linux and Windows backends); the plugin backend logs a no-op.
    fn remove(&self, id: PendingRequestId);
    /// Removes every delivered pending-request notification (the window came
    /// to the front, so the user sees the requests themselves).
    fn remove_all(&self);
}

/// What the main window offers.
pub(crate) trait MainWindow: Send + Sync {
    /// `true`: ask for attention (critical: Dock bounce, taskbar flash,
    /// urgency hint); `false`: clear it.
    fn request_attention(&self, on: bool);
    /// Shows and focuses the window.
    fn focus(&self);
}

/// The user's choices, read at the moment a request starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NoticeSettings {
    pub notify: bool,
    pub attention: bool,
    pub language: PromptLanguage,
}

pub(crate) trait NoticeSettingsSource: Send + Sync {
    fn current(&self) -> NoticeSettings;
}

#[derive(Default)]
struct State {
    /// `true` while the window is focused, visible and not minimized.
    foreground: bool,
    /// Pending request id → its tab (`None`: app-wide).
    pending: HashMap<PendingRequestId, Option<SessionId>>,
    /// Attention was requested and not cleared yet.
    attention_on: bool,
}

pub(crate) struct PendingRequestNotifications {
    backend: Box<dyn NotificationBackend>,
    window: Box<dyn MainWindow>,
    settings: Box<dyn NoticeSettingsSource>,
    state: Mutex<State>,
}

impl PendingRequestNotifications {
    pub(crate) fn new(
        backend: Box<dyn NotificationBackend>,
        window: Box<dyn MainWindow>,
        settings: Box<dyn NoticeSettingsSource>,
        foreground: bool,
    ) -> Self {
        Self {
            backend,
            window,
            settings,
            state: Mutex::new(State {
                foreground,
                ..State::default()
            }),
        }
    }

    /// The window moved to or from the foreground. Coming to the front
    /// clears the attention request and removes the delivered notifications.
    pub(crate) fn set_foreground(&self, foreground: bool) {
        let (to_front, clear) = {
            let mut state = lock_tolerating_poison(&self.state);
            let to_front = foreground && !state.foreground;
            state.foreground = foreground;
            (
                to_front,
                foreground && std::mem::take(&mut state.attention_on),
            )
        };
        if to_front {
            self.backend.remove_all();
        }
        if clear {
            self.window.request_attention(false);
        }
    }

    /// A notification was activated: brings the window to the front and
    /// tells the frontend which tab to show. An app-wide request, or one that
    /// is already over, only focuses.
    pub(crate) fn activate(&self, id: PendingRequestId, emitter: &dyn EventEmitter) {
        let tab = lock_tolerating_poison(&self.state)
            .pending
            .get(&id)
            .copied()
            .flatten();
        self.window.focus();
        if let Some(tab) = tab {
            emitter.emit_event(
                app_logic::event_names::PENDING_REQUEST_ACTIVATED,
                serde_json::json!({ "sessionId": tab.to_string() }),
            );
        }
    }
}

impl PendingRequestNotifier for PendingRequestNotifications {
    fn request_pending(&self, request: PendingRequest) {
        let background = {
            let mut state = lock_tolerating_poison(&self.state);
            state.pending.insert(request.id, request.tab);
            !state.foreground
        };
        if !background {
            return;
        }
        let settings = self.settings.current();
        if settings.notify {
            let body = text::notification_body(settings.language, &request);
            self.backend.show(request.id, NOTIFICATION_TITLE, &body);
        }
        if settings.attention {
            lock_tolerating_poison(&self.state).attention_on = true;
            self.window.request_attention(true);
        }
    }

    fn request_ended(&self, id: PendingRequestId) {
        let clear = {
            let mut state = lock_tolerating_poison(&self.state);
            state.pending.remove(&id);
            state.pending.is_empty() && std::mem::take(&mut state.attention_on)
        };
        self.backend.remove(id);
        if clear {
            self.window.request_attention(false);
        }
    }
}

#[cfg(test)]
mod tests;
