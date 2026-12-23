//! Android side of the pending-request notifications (issue #1712, Spec 0119).
//!
//! The shared [`super::PendingRequestNotifications`] decides *whether* to
//! notify (app in the background, setting on). This module supplies what it
//! needs on Android: a [`super::NotificationBackend`] that posts and cancels
//! through the Kotlin `PendingRequestsPlugin` (behind the small [`Bridge`]
//! trait, so the logic is tested with a fake), and the events the plugin
//! reports back (activity resumed or paused, a tap on a notification).
//! Nothing here is specific to a request's content; the text comes from
//! `text`.

use app_logic::pending_request_notifier::PendingRequestId;

use super::text::channel_name;
use super::{MainWindow, NoticeSettings, NoticeSettingsSource, NotificationBackend};

/// What the Kotlin plugin is asked to post.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Posting {
    pub notification_id: i32,
    /// The request id; a tap reports it back.
    pub request_id: String,
    pub title: String,
    pub body: String,
    pub channel_name: String,
}

/// The calls to the Kotlin plugin. They return at once and never panic.
pub(super) trait Bridge: Send + Sync {
    fn post(&self, posting: Posting);
    fn cancel(&self, notification_id: i32);
    fn cancel_all(&self);
}

/// Android notification ids are `Int`s that share one id space with the
/// foreground-service notification of the `sessions` channel (id 1). The id
/// of a request is derived from its (random) uuid, with a high bit set so
/// that it can never be 1 and is never negative.
pub(super) fn notification_id(id: PendingRequestId) -> i32 {
    let bytes = id.as_bytes();
    let low = u32::from_be_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
    ((low & 0x3FFF_FFFF) | 0x4000_0000) as i32
}

pub(super) struct AndroidBackend {
    bridge: Box<dyn Bridge>,
    settings: Box<dyn NoticeSettingsSource>,
}

impl AndroidBackend {
    pub(super) fn new(bridge: Box<dyn Bridge>, settings: Box<dyn NoticeSettingsSource>) -> Self {
        Self { bridge, settings }
    }
}

impl NotificationBackend for AndroidBackend {
    fn show(&self, id: PendingRequestId, title: &str, body: &str) {
        self.bridge.post(Posting {
            notification_id: notification_id(id),
            request_id: id.to_string(),
            title: title.to_string(),
            body: body.to_string(),
            channel_name: channel_name(self.settings.current().language).to_string(),
        });
    }

    fn remove(&self, id: PendingRequestId) {
        self.bridge.cancel(notification_id(id));
    }

    fn remove_all(&self) {
        self.bridge.cancel_all();
    }
}

/// Android has no window attention to request, and a tap already brought the
/// app to the front.
pub(super) struct NoWindow;

impl MainWindow for NoWindow {
    fn request_attention(&self, _on: bool) {}
    fn focus(&self) {}
}

/// The attention setting stays hidden on Android, so it is never on.
pub(super) struct NotifyOnly<S>(pub(super) S);

impl<S: NoticeSettingsSource> NoticeSettingsSource for NotifyOnly<S> {
    fn current(&self) -> NoticeSettings {
        NoticeSettings {
            attention: false,
            ..self.0.current()
        }
    }
}

/// What the Kotlin plugin reports through its channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PluginEvent {
    /// The main activity is (`true`) or is not (`false`) resumed.
    Foreground(bool),
    /// A notification was tapped.
    Tapped(PendingRequestId),
}

/// Reads one channel message; `None` for anything that is not a known event.
pub(super) fn parse_event(json: &str) -> Option<PluginEvent> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    match value.get("event")?.as_str()? {
        "foreground" => Some(PluginEvent::Foreground(value.get("value")?.as_bool()?)),
        "activate" => {
            let id = value.get("requestId")?.as_str()?;
            Some(PluginEvent::Tapped(id.parse().ok()?))
        }
        _ => None,
    }
}

#[cfg(target_os = "android")]
pub(super) use plugin::install;

#[cfg(target_os = "android")]
mod plugin {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{mpsc, Arc};

    use app_logic::state::AppState;
    use serde_json::{json, Value};
    use tauri::ipc::{Channel, InvokeResponseBody};
    use tauri::plugin::PluginHandle;
    use tauri::{AppHandle, Manager, Wry};

    use super::super::settings::StoreSettings;
    use super::super::{InstalledNotifier, PendingRequestNotifications};
    use super::*;

    /// Calls for the Kotlin plugin, executed in order on one thread so that
    /// the (blocking) plugin call never stalls an async task.
    enum Call {
        Post(Posting),
        Cancel(i32),
        CancelAll,
    }

    struct PluginBridge {
        tx: mpsc::Sender<Call>,
    }

    impl PluginBridge {
        fn send(&self, call: Call) {
            if self.tx.send(call).is_err() {
                tracing::warn!("pending request notification worker is gone");
            }
        }
    }

    impl Bridge for PluginBridge {
        fn post(&self, posting: Posting) {
            self.send(Call::Post(posting));
        }
        fn cancel(&self, notification_id: i32) {
            self.send(Call::Cancel(notification_id));
        }
        fn cancel_all(&self) {
            self.send(Call::CancelAll);
        }
    }

    fn handle_event(app: &AppHandle, notifier: &PendingRequestNotifications, json: &str) {
        match parse_event(json) {
            Some(PluginEvent::Foreground(foreground)) => notifier.set_foreground(foreground),
            Some(PluginEvent::Tapped(id)) => super::super::activate_pending_request(app, id),
            None => tracing::debug!("unknown event of the pending request plugin"),
        }
    }

    fn run_calls(
        handle: PluginHandle<Wry>,
        rx: mpsc::Receiver<Call>,
        app: AppHandle,
        notifier: Arc<PendingRequestNotifications>,
    ) {
        let channel = {
            let (app, notifier) = (app.clone(), notifier.clone());
            Channel::<Value>::new(move |body| {
                if let InvokeResponseBody::Json(json) = body {
                    handle_event(&app, &notifier, &json);
                }
                Ok(())
            })
        };
        match handle.run_mobile_plugin::<Value>("register", json!({ "onEvent": channel })) {
            Ok(state) => {
                if let Some(foreground) = state.get("foreground").and_then(Value::as_bool) {
                    notifier.set_foreground(foreground);
                }
            }
            Err(error) => tracing::warn!(%error, "pending request plugin could not register"),
        }
        // The permission is asked for once; its refusal is logged once.
        let denied_logged = AtomicBool::new(false);
        while let Ok(call) = rx.recv() {
            let (name, payload) = match call {
                Call::Post(p) => (
                    "post",
                    json!({
                        "notificationId": p.notification_id,
                        "requestId": p.request_id,
                        "title": p.title,
                        "body": p.body,
                        "channelName": p.channel_name,
                    }),
                ),
                Call::Cancel(id) => ("cancel", json!({ "notificationId": id })),
                Call::CancelAll => ("cancelAll", json!({})),
            };
            match handle.run_mobile_plugin::<Value>(name, payload) {
                Ok(result) => {
                    let denied = result.get("denied").and_then(Value::as_bool) == Some(true);
                    if denied && !denied_logged.swap(true, Ordering::Relaxed) {
                        tracing::warn!(
                            "notification permission denied; pending requests are not announced"
                        );
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, command = name, "pending request plugin call failed");
                }
            }
        }
    }

    /// Registers the plugin and installs the notifier into the app state's
    /// hub, once the state is managed. Idempotent.
    pub(in super::super) fn install(app: &AppHandle) {
        let Some(state) = app.try_state::<AppState>() else {
            return;
        };
        if app.try_state::<InstalledNotifier>().is_some() {
            return;
        }
        if let Err(error) = app.plugin(tauri_plugin_android_host::pending_requests::<Wry>()) {
            tracing::error!(%error, "pending request plugin could not be registered");
            return;
        }
        let Some(handle) = app
            .try_state::<tauri_plugin_android_host::PendingRequestsHandle<Wry>>()
            .map(|state| state.0.clone())
        else {
            tracing::error!("pending request plugin handle missing");
            return;
        };
        let (tx, rx) = mpsc::channel();
        // The app is starting, so it counts as in the foreground until the
        // plugin reports its state.
        let notifier = Arc::new(PendingRequestNotifications::new(
            Box::new(AndroidBackend::new(
                Box::new(PluginBridge { tx }),
                Box::new(NotifyOnly(StoreSettings(app.clone()))),
            )),
            Box::new(NoWindow),
            Box::new(NotifyOnly(StoreSettings(app.clone()))),
            true,
        ));
        app.manage(InstalledNotifier(notifier.clone()));
        state.pending_request_hub.install(notifier.clone());
        let thread_app = app.clone();
        std::thread::spawn(move || run_calls(handle, rx, thread_app, notifier));
    }
}
