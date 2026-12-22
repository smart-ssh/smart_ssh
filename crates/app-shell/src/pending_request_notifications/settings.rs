//! The two user settings of the pending-request hints, read from the UI
//! preference store at the moment a request starts.

use tauri::AppHandle;
use tauri_plugin_store::StoreExt;

use super::{NoticeSettings, NoticeSettingsSource};

/// UI preference keys (default: on); the frontend writes them
/// (`settings/pendingRequestSettings.ts`).
pub(crate) const NOTIFY_KEY: &str = "notifyPendingRequests";
pub(crate) const ATTENTION_KEY: &str = "attentionOnPendingRequests";

pub(super) struct StoreSettings(pub(super) AppHandle);

impl NoticeSettingsSource for StoreSettings {
    fn current(&self) -> NoticeSettings {
        let flag = |key: &str| match self.0.store(crate::settings_store::settings_store_file()) {
            // A missing or unreadable value means the default: on.
            Ok(store) => store.get(key).and_then(|v| v.as_bool()).unwrap_or(true),
            Err(_) => true,
        };
        NoticeSettings {
            notify: flag(NOTIFY_KEY),
            attention: flag(ATTENTION_KEY),
            language: crate::ui_language::session_prompt_language(&self.0),
        }
    }
}
