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

use super::activate_pending_request;
use super::desktop::PluginBackend;
use super::handles::{send_in_task, Handles};
use super::{text, NotificationBackend};
use crate::background_tasks::app_scope;

pub(super) struct LinuxBackend {
    app: AppHandle,
    plugin: Arc<PluginBackend>,
    handles: Arc<Handles<NotificationHandle>>,
    /// The fallback was logged already.
    warned: Arc<AtomicBool>,
}

impl LinuxBackend {
    pub(super) fn new(app: AppHandle, plugin: PluginBackend) -> Self {
        Self {
            app,
            plugin: Arc::new(plugin),
            handles: Arc::default(),
            warned: Arc::default(),
        }
    }

    /// Sends in a supervised task: `Notification::show` blocks on a new
    /// D-Bus connection without a timeout, which must never stall the
    /// request flow.
    fn send(&self, id: PendingRequestId, title: &str, body: &str) {
        let (summary, body) = (title.to_owned(), text::body_for_platform(body).to_string());
        let scope = app_scope(&self.app);
        let (app, handles, plugin) = (self.app.clone(), self.handles.clone(), self.plugin.clone());
        let warned = self.warned.clone();
        let (title, plain) = (summary.clone(), body.clone());
        let started = send_in_task(
            &scope,
            &self.handles,
            id,
            move || async move {
                Notification::new()
                    .summary(&summary)
                    .body(&body)
                    // The default action is the click on the notification itself.
                    .action("default", "default")
                    .show_async()
                    .await
            },
            {
                let (app, handles) = (app.clone(), handles.clone());
                move |handle, old| {
                    if let Some(old) = old {
                        close(&app, old);
                    }
                    wait_for_click(&app, &handles, id, handle);
                }
            },
            move |err| {
                // Once per run; the body is never logged (Spec 0094).
                if !warned.swap(true, Ordering::Relaxed) {
                    tracing::warn!(error = %err, "notification service unavailable, using the plugin backend");
                }
                plugin.show(id, &title, &plain);
            },
            {
                let app = app.clone();
                move |handle| close(&app, handle)
            },
        );
        if !started {
            tracing::warn!("a pending request notification could not be shown");
        }
    }
}

/// Turns a click on the notification into `activate_pending_request`.
fn wait_for_click(
    app: &AppHandle,
    handles: &Arc<Handles<NotificationHandle>>,
    id: PendingRequestId,
    handle: Arc<NotificationHandle>,
) {
    let (app_for_click, handles) = (app.clone(), handles.clone());
    let started = app_scope(app).spawn("pending-request-notification", async move {
        handle
            .wait_for_action_async(|response: &NotificationResponse| {
                if matches!(response, NotificationResponse::Default) {
                    activate_pending_request(&app_for_click, id);
                }
            })
            .await;
        handles.forget(id, &handle);
    });
    if !started {
        tracing::warn!(request = %id, "pending request notification clicks are not handled");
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
        self.send(id, title, body);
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
