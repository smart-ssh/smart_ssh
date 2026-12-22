//! Linux: freedesktop notifications over D-Bus (`notify-rust`). Keeps the
//! handle of every delivered notification so it can be closed when its
//! request ends, and turns a click (the default action) into
//! `activate_pending_request`. When the notification service cannot be
//! reached, the plugin backend shows the notification instead.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use app_logic::pending_request_notifier::PendingRequestId;
use notify_rust::{Notification, NotificationHandle, NotificationResponse};
use tauri::AppHandle;

use super::desktop::{activate_pending_request, PluginBackend};
use super::handles::Handles;
use super::{text, NotificationBackend};
use crate::background_tasks::app_scope;

pub(super) struct LinuxBackend {
    app: AppHandle,
    plugin: PluginBackend,
    handles: Arc<Handles<NotificationHandle>>,
    /// The fallback was logged already.
    warned: AtomicBool,
}

impl LinuxBackend {
    pub(super) fn new(app: AppHandle, plugin: PluginBackend) -> Self {
        Self {
            app,
            plugin,
            handles: Arc::default(),
            warned: AtomicBool::new(false),
        }
    }

    fn try_show(
        &self,
        id: PendingRequestId,
        title: &str,
        body: &str,
    ) -> notify_rust::error::Result<()> {
        let handle = Arc::new(
            Notification::new()
                .summary(title)
                .body(&text::body_for_platform(body))
                // The default action is the click on the notification itself.
                .action("default", "default")
                .show()?,
        );
        if let Some(old) = self.handles.insert(id, handle.clone()) {
            close(&self.app, old);
        }
        let (app, handles) = (self.app.clone(), self.handles.clone());
        let scope = app_scope(&self.app);
        let started = scope.spawn("pending-request-notification", async move {
            handle
                .wait_for_action_async(|response: &NotificationResponse| {
                    if matches!(response, NotificationResponse::Default) {
                        activate_pending_request(&app, id);
                    }
                })
                .await;
            handles.forget(id, &handle);
        });
        if !started {
            tracing::warn!(request = %id, "pending request notification clicks are not handled");
        }
        Ok(())
    }
}

/// Closes in a supervised task: the D-Bus call must not stall the request
/// flow when the notification service hangs.
fn close(app: &AppHandle, handle: Arc<NotificationHandle>) {
    let started = app_scope(app).spawn("pending-request-notification-close", async move {
        handle.close_async().await;
    });
    if !started {
        tracing::warn!("a pending request notification could not be closed");
    }
}

impl NotificationBackend for LinuxBackend {
    fn show(&self, id: PendingRequestId, title: &str, body: &str) {
        if let Err(err) = self.try_show(id, title, body) {
            // Once per run; the body is never logged (Spec 0094).
            if !self.warned.swap(true, Ordering::Relaxed) {
                tracing::warn!(error = %err, "notification service unavailable, using the plugin backend");
            }
            self.plugin.show(id, title, body);
        }
    }

    fn remove(&self, id: PendingRequestId) {
        if let Some(handle) = self.handles.take(id) {
            close(&self.app, handle);
        }
    }

    fn remove_all(&self) {
        for handle in self.handles.take_all() {
            close(&self.app, handle);
        }
    }
}
