//! The switch "Suggest note changes when a tab is closed" (issue #2120,
//! Spec 0010 §4). A plain UI preference: the webview writes it through
//! `set_ui_preference`, the backend reads it at every close, so a change
//! applies from the next close on without a restart.

use tauri::{AppHandle, Runtime};
use tauri_plugin_store::StoreExt;

/// Key in `settings.json` (registered in `UiPreferenceRegistry::builtin`).
pub(crate) const NOTE_SUGGESTION_ON_DISCONNECT_KEY: &str = "noteSuggestionOnDisconnect";

/// Only a stored `false` turns the suggestion off: a missing, unreadable or
/// non-boolean value counts as on (the default).
pub(crate) fn enabled_from_stored(stored: Option<&serde_json::Value>) -> bool {
    stored.and_then(serde_json::Value::as_bool) != Some(false)
}

pub(crate) fn note_suggestion_on_disconnect_enabled<R: Runtime>(app: &AppHandle<R>) -> bool {
    match app.store(crate::settings_store::settings_store_file()) {
        Ok(store) => enabled_from_stored(store.get(NOTE_SUGGESTION_ON_DISCONNECT_KEY).as_ref()),
        Err(_) => enabled_from_stored(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_stored_false_turns_the_suggestion_off() {
        assert!(enabled_from_stored(None));
        assert!(enabled_from_stored(Some(&json!(true))));
        assert!(enabled_from_stored(Some(&json!("false"))));
        assert!(enabled_from_stored(Some(&json!(0))));
        assert!(!enabled_from_stored(Some(&json!(false))));
    }

    #[test]
    fn the_key_is_a_registered_ui_preference() {
        assert!(crate::ui_preferences::UiPreferenceRegistry::builtin()
            .validate(
                NOTE_SUGGESTION_ON_DISCONNECT_KEY,
                &serde_json::Value::Bool(false)
            )
            .is_ok());
    }
}
