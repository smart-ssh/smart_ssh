//! Spec 0084, §4 (Schnitt „`EventEmitter`-Impl für `AppHandle`"): Newtype um
//! `tauri::AppHandle`, damit diese Impl in `app-shell` bleiben kann, auch
//! wenn der `EventEmitter`-Trait selbst nach `app-logic` zieht.
//!
//! `impl EventEmitter for tauri::AppHandle` wäre dort verboten (Orphan-Rule:
//! weder der Trait noch `AppHandle` sind in `app-shell` definiert) — dieser
//! Newtype IST in `app-shell` definiert, das genügt der Regel.

use app_logic::events::EventEmitter;

/// [`EventEmitter`] that forwards events to the frontend through the app handle.
pub struct TauriEventEmitter<R: tauri::Runtime = tauri::Wry>(pub tauri::AppHandle<R>);

impl<R: tauri::Runtime> EventEmitter for TauriEventEmitter<R> {
    fn emit_event(&self, event: &str, payload: serde_json::Value) {
        // A failed emit (e.g. while the app shuts down) is logged, not
        // propagated: the emitter trait has no error channel.
        if let Err(err) = tauri::Emitter::emit(&self.0, event, payload) {
            eprintln!("Event '{event}' konnte nicht gesendet werden: {err}");
        }
    }
}
