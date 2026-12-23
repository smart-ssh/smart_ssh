//! Issue #2111: the program used to open a file type locally is set only
//! through a native picker that the backend opens itself. The webview
//! names a file extension and a dialog title, never a program path, and
//! `fileTypeDefaultApps` is not a UI preference the webview can write
//! (`set_ui_preference` refuses it). `open_edit_copy` still checks the
//! stored program on every use (`accepted_program`), so a value written
//! before this change keeps working until it is re-chosen and is refused at
//! use if it no longer passes the check.

use super::*;
use app_logic::error::ResultCodeExt;
use serde_json::{Map, Value};

/// Settings key of the programs per file type (Spec 0054, part 5).
pub(super) const FILE_TYPE_APPS_KEY: &str = "fileTypeDefaultApps";

/// `extension` in the stored form (lower case, leading dot), or `None` when
/// it is empty or cannot be the extension of a file name.
fn normalized_extension(extension: &str) -> Option<String> {
    let trimmed = extension.trim().to_lowercase();
    let name = trimmed.strip_prefix('.').unwrap_or(&trimmed);
    let valid = !name.is_empty()
        && !name
            .chars()
            .any(|c| c == '.' || c == '/' || c == '\\' || c.is_whitespace() || c.is_control());
    valid.then(|| format!(".{name}"))
}

fn invalid_extension() -> CommandError {
    CommandError::with_code(
        "not a valid file extension",
        app_logic::error::UI_PREFERENCE_REJECTED,
    )
}

/// `apps` without any entry for `extension` (stored keys are compared in
/// their normalized form), and with `program` for it when given.
fn with_program(apps: &Value, extension: &str, program: Option<&str>) -> Value {
    let mut map: Map<String, Value> = apps
        .as_object()
        .map(|o| {
            o.iter()
                .filter(|(key, _)| normalized_extension(key).as_deref() != Some(extension))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        })
        .unwrap_or_default();
    if let Some(program) = program {
        map.insert(extension.to_string(), Value::String(program.to_string()));
    }
    Value::Object(map)
}

/// The program the user picked, or why it cannot be used: the same check
/// `open_edit_copy` makes (`accepted_program`), so a refused program is
/// never stored.
fn checked_program(
    picked: &std::path::Path,
    refused_dirs: &[std::path::PathBuf],
) -> CommandResult<String> {
    let refused: Vec<&std::path::Path> = refused_dirs.iter().map(|d| d.as_path()).collect();
    app_logic::local_open::accepted_program(&picked.to_string_lossy(), &refused).ok_or_else(|| {
        CommandError::with_code(
            "this program cannot be the program for a file type",
            "EDIT_COPY_PROGRAM_REFUSED",
        )
    })
}

fn stored_apps(app: &AppHandle) -> Value {
    use tauri_plugin_store::StoreExt;
    app.store(crate::settings_store::settings_store_file())
        .ok()
        .and_then(|store| store.get(FILE_TYPE_APPS_KEY))
        .unwrap_or_default()
}

/// Program picker (desktop only: Android has no program picker, there the
/// stored setting stays as it is). `None` = the user cancelled.
#[cfg(not(target_os = "android"))]
async fn pick_program_dialog(
    app: &AppHandle,
    title: &str,
) -> CommandResult<Option<std::path::PathBuf>> {
    use tauri_plugin_dialog::DialogExt;
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog().file().set_title(title).pick_file(move |path| {
        let _ = tx.send(path);
    });
    match rx.await.ok().flatten() {
        Some(picked) => Ok(Some(
            picked.into_path().or_code("FILE_PICKER_PATH_INVALID")?,
        )),
        None => Ok(None),
    }
}

#[cfg(target_os = "android")]
async fn pick_program_dialog(
    _app: &AppHandle,
    _title: &str,
) -> CommandResult<Option<std::path::PathBuf>> {
    Err(CommandError::with_code(
        "Program selection is not available on Android",
        "FILE_PICKER_UNAVAILABLE",
    ))
}

/// Opens the native picker for the program of `extension`, checks the choice
/// like `open_edit_copy` does and stores it. Returns the stored (resolved)
/// path, or `None` when the picker was cancelled (the setting stays as it
/// was). A refused program is an error and is not stored.
#[tauri::command]
pub async fn pick_file_type_program(
    app: AppHandle,
    extension: String,
    title: String,
) -> CommandResult<Option<String>> {
    let extension = normalized_extension(&extension).ok_or_else(invalid_extension)?;
    let Some(picked) = pick_program_dialog(&app, &title).await? else {
        return Ok(None);
    };
    let program = checked_program(&picked, &crate::edit_copies::refused_program_dirs())?;
    let next = with_program(&stored_apps(&app), &extension, Some(&program));
    crate::settings_store::update(&app, |changes| changes.set(FILE_TYPE_APPS_KEY, next))?;
    Ok(Some(program))
}

/// Removes the program set for `extension` (no picker involved).
#[tauri::command]
pub async fn remove_file_type_program(app: AppHandle, extension: String) -> CommandResult<()> {
    let extension = normalized_extension(&extension).ok_or_else(invalid_extension)?;
    let next = with_program(&stored_apps(&app), &extension, None);
    crate::settings_store::update(&app, |changes| changes.set(FILE_TYPE_APPS_KEY, next))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_extension_is_normalized_and_validated() {
        assert_eq!(normalized_extension(" CONF "), Some(".conf".into()));
        assert_eq!(normalized_extension(".Log"), Some(".log".into()));
        for bad in [
            "", " ", ".", "..", "a.b", "a/b", "a\\b", "a b", "a\nb", "a\u{7}",
        ] {
            assert_eq!(normalized_extension(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn test_with_program_replaces_every_spelling_of_the_key() {
        let apps = json!({"CONF": "/old", ".log": "/less", "txt": "/t"});
        let next = with_program(&apps, ".conf", Some("/new"));
        assert_eq!(next, json!({".log": "/less", "txt": "/t", ".conf": "/new"}));
        assert_eq!(
            with_program(&apps, ".log", None),
            json!({"CONF": "/old", "txt": "/t"})
        );
        // A stored value of the wrong shape is replaced, not kept.
        assert_eq!(
            with_program(&json!(["x"]), ".a", Some("/p")),
            json!({".a": "/p"})
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_checked_program_refuses_shells_and_planted_programs() {
        for shell in ["/bin/sh", "/bin/bash"] {
            if std::path::Path::new(shell).exists() {
                let err = checked_program(std::path::Path::new(shell), &[]).unwrap_err();
                assert_eq!(err.code, Some("EDIT_COPY_PROGRAM_REFUSED"), "{shell}");
            }
        }
        let err = checked_program(std::path::Path::new("/nonexistent/prog"), &[]).unwrap_err();
        assert_eq!(err.code, Some("EDIT_COPY_PROGRAM_REFUSED"));
        // A plain program is accepted, but not inside a refused folder.
        let plain = std::path::Path::new("/usr/bin/env");
        if plain.exists() {
            let dir = std::path::PathBuf::from("/usr/bin");
            let err = checked_program(plain, &[dir]).unwrap_err();
            assert_eq!(err.code, Some("EDIT_COPY_PROGRAM_REFUSED"));
        }
    }
}
