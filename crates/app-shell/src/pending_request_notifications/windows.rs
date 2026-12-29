//! Windows: WinRT toasts with a tag per request id and one fixed group, so a
//! toast can be removed from the Action Center when its request ends and a
//! click can call `activate_pending_request`. Without an AppUserModelID
//! (dev builds) or when a toast cannot be shown, the plugin backend shows the
//! notification instead.

use std::sync::atomic::{AtomicBool, Ordering};

use app_logic::pending_request_notifier::PendingRequestId;
use tauri::AppHandle;
use windows::core::HSTRING;
use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};

use super::activate_pending_request;
use super::desktop::PluginBackend;
use super::toast_tag::{toast_tag, xml_text, TOAST_GROUP};
use super::NotificationBackend;

pub(super) struct WindowsBackend {
    app: AppHandle,
    plugin: PluginBackend,
    /// The app's AppUserModelID; `None` in dev builds (the plugin shows the
    /// notification under the PowerShell identity there).
    app_id: Option<String>,
    /// The fallback was logged already.
    warned: AtomicBool,
}

impl WindowsBackend {
    pub(super) fn new(app: AppHandle, plugin: PluginBackend) -> Self {
        let app_id = (!tauri::is_dev()).then(|| app.config().identifier.clone());
        Self {
            app,
            plugin,
            app_id,
            warned: AtomicBool::new(false),
        }
    }

    fn warn_once(&self, what: &str, err: Option<&windows::core::Error>) {
        if !self.warned.swap(true, Ordering::Relaxed) {
            match err {
                Some(err) => tracing::warn!(error = %err, "{what}, using the plugin backend"),
                None => tracing::warn!("{what}, using the plugin backend"),
            }
        }
    }

    fn try_show(
        &self,
        app_id: &str,
        id: PendingRequestId,
        title: &str,
        body: &str,
    ) -> windows::core::Result<()> {
        let xml = format!(
            "<toast><visual><binding template=\"ToastText02\"><text id=\"1\">{}</text>\
             <text id=\"2\">{}</text></binding></visual></toast>",
            xml_text(title),
            xml_text(body),
        );
        let doc = XmlDocument::new()?;
        doc.LoadXml(&HSTRING::from(xml))?;
        let toast = ToastNotification::CreateToastNotification(&doc)?;
        toast.SetTag(&HSTRING::from(toast_tag(id)))?;
        toast.SetGroup(&HSTRING::from(TOAST_GROUP))?;
        let app = self.app.clone();
        toast.Activated(&TypedEventHandler::new(move |_, _| {
            activate_pending_request(&app, id);
            Ok(())
        }))?;
        ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(app_id))?.Show(&toast)
    }
}

impl NotificationBackend for WindowsBackend {
    fn show(&self, id: PendingRequestId, title: &str, body: &str) {
        let Some(app_id) = &self.app_id else {
            self.warn_once("no AppUserModelID", None);
            self.plugin.show(id, title, body);
            return;
        };
        if let Err(err) = self.try_show(app_id, id, title, body) {
            self.warn_once("toast could not be shown", Some(&err));
            self.plugin.show(id, title, body);
        }
    }

    fn remove(&self, id: PendingRequestId) {
        let Some(app_id) = &self.app_id else { return };
        let result = ToastNotificationManager::History().and_then(|history| {
            history.RemoveGroupedTagWithId(
                &HSTRING::from(toast_tag(id)),
                &HSTRING::from(TOAST_GROUP),
                &HSTRING::from(app_id.as_str()),
            )
        });
        if let Err(err) = result {
            tracing::debug!(error = %err, request = %id, "could not remove the toast");
        }
    }

    fn remove_all(&self) {
        let Some(app_id) = &self.app_id else { return };
        let result = ToastNotificationManager::History().and_then(|history| {
            history.RemoveGroupWithId(&HSTRING::from(TOAST_GROUP), &HSTRING::from(app_id.as_str()))
        });
        if let Err(err) = result {
            tracing::debug!(error = %err, "could not remove the toasts");
        }
    }
}
