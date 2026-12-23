//! Issue #2111: the program used to open a file type locally is set only
//! through a native picker that the backend opens itself. The webview
//! names a file extension and a dialog title, never a program path.
//! The programs live in a file only the backend reads and writes
//! (`FILE_TYPE_APPS_FILE`), not in the settings store: the store plugin lets
//! the webview replace the in-memory store (`load` with `createNew` and
//! defaults), which would put a program there without the picker.
//! `open_edit_copy` still checks the stored program on every use
//! (`accepted_program`). Until the file exists, the value an earlier version
//! kept in `settings.json` is read from disk (never from the plugin's
//! in-memory store), so it keeps working until re-chosen or removed.

use super::*;
use app_logic::error::ResultCodeExt;
use serde_json::{Map, Value};

/// Key of the programs per file type in the `settings.json` of earlier
/// versions (Spec 0054, part 5); only read, as a fallback.
const LEGACY_FILE_TYPE_APPS_KEY: &str = "fileTypeDefaultApps";

/// File next to `settings.json` that holds the programs per file type. It is
/// not a store plugin file, so the webview has no way to load or change it.
const FILE_TYPE_APPS_FILE: &str = "file_type_programs.json";

fn apps_file(app: &AppHandle) -> CommandResult<std::path::PathBuf> {
    let settings =
        crate::settings_store::settings_store_path(app).or_code("SETTINGS_STORE_FAILED")?;
    Ok(settings.with_file_name(FILE_TYPE_APPS_FILE))
}

/// The stored programs: the backend file when it exists, otherwise the
/// legacy key of `settings.json` read from disk. A missing file means "none
/// set"; one that cannot be read or parsed is an error.
fn read_apps_from(file: &std::path::Path, legacy: &std::path::Path) -> CommandResult<Value> {
    match std::fs::read(file) {
        Ok(bytes) => return serde_json::from_slice(&bytes).or_code("SETTINGS_STORE_FAILED"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).or_code("SETTINGS_STORE_FAILED"),
    }
    match std::fs::read(legacy) {
        Ok(bytes) => {
            let settings: Value =
                serde_json::from_slice(&bytes).or_code("SETTINGS_STORE_FAILED")?;
            Ok(settings
                .get(LEGACY_FILE_TYPE_APPS_KEY)
                .cloned()
                .unwrap_or_default())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Value::default()),
        Err(e) => Err(e).or_code("SETTINGS_STORE_FAILED"),
    }
}

fn write_apps_to(file: &std::path::Path, apps: &Value) -> CommandResult<()> {
    let bytes = serde_json::to_vec_pretty(apps).or_code("SETTINGS_STORE_FAILED")?;
    let tmp = file.with_extension("json.tmp");
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .or_code("SETTINGS_STORE_FAILED")?;
        f.write_all(&bytes).or_code("SETTINGS_STORE_FAILED")?;
    }
    #[cfg(not(unix))]
    std::fs::write(&tmp, bytes).or_code("SETTINGS_STORE_FAILED")?;
    std::fs::rename(&tmp, file).or_code("SETTINGS_STORE_FAILED")
}

/// The programs per file type as `open_edit_copy` and the settings list read
/// them.
pub(crate) fn read_file_type_apps(app: &AppHandle) -> CommandResult<Value> {
    let file = apps_file(app)?;
    let settings =
        crate::settings_store::settings_store_path(app).or_code("SETTINGS_STORE_FAILED")?;
    read_apps_from(&file, &settings)
}

/// The stored programs for the settings list.
#[tauri::command]
pub async fn list_file_type_programs(app: AppHandle) -> CommandResult<Value> {
    read_file_type_apps(&app)
}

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

/// A stored key the way `configured_app_on` reads it: trimmed, lower case,
/// with a leading dot.
fn canonical_key(key: &str) -> String {
    let key = key.trim().to_lowercase();
    if key.starts_with('.') {
        key
    } else {
        format!(".{key}")
    }
}

/// The key to change for `extension`: the one an existing entry has (also a
/// legacy one such as `.tar.gz`, which could not be entered today), otherwise
/// the extension in the stored form if it can be one.
fn extension_key(apps: &Value, extension: &str) -> CommandResult<String> {
    let canonical = canonical_key(extension);
    let exists = apps
        .as_object()
        .is_some_and(|o| o.keys().any(|k| canonical_key(k) == canonical));
    if exists && canonical.len() > 1 {
        return Ok(canonical);
    }
    normalized_extension(extension).ok_or_else(invalid_extension)
}

/// `apps` without any entry for `extension` (stored keys are compared the
/// way `configured_app_on` reads them), and with `program` for it when given.
fn with_program(apps: &Value, extension: &str, program: Option<&str>) -> Value {
    let mut map: Map<String, Value> = apps
        .as_object()
        .map(|o| {
            o.iter()
                .filter(|(key, _)| canonical_key(key) != extension)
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
    let apps = read_file_type_apps(&app)?;
    let extension = extension_key(&apps, &extension)?;
    let Some(picked) = pick_program_dialog(&app, &title).await? else {
        return Ok(None);
    };
    let program = checked_program(&picked, &crate::edit_copies::refused_program_dirs())?;
    // Read again: the dialog stays open for as long as the user takes.
    let next = with_program(&read_file_type_apps(&app)?, &extension, Some(&program));
    write_apps_to(&apps_file(&app)?, &next)?;
    Ok(Some(program))
}

/// Removes the program set for `extension` (no picker involved).
#[tauri::command]
pub async fn remove_file_type_program(app: AppHandle, extension: String) -> CommandResult<()> {
    let apps = read_file_type_apps(&app)?;
    let extension = extension_key(&apps, &extension)?;
    write_apps_to(&apps_file(&app)?, &with_program(&apps, &extension, None))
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

    #[test]
    fn test_legacy_keys_can_be_removed_and_replaced() {
        let apps = json!({".tar.gz": "/a", ".con f": "/b", "LOG": "/c"});
        for (ext, rest) in [
            (".tar.gz", json!({".con f": "/b", "LOG": "/c"})),
            (".con f", json!({".tar.gz": "/a", "LOG": "/c"})),
            ("log", json!({".tar.gz": "/a", ".con f": "/b"})),
        ] {
            let key = extension_key(&apps, ext).unwrap();
            assert_eq!(with_program(&apps, &key, None), rest, "{ext}");
        }
        let key = extension_key(&apps, ".con f").unwrap();
        assert_eq!(
            with_program(&apps, &key, Some("/n")),
            json!({".tar.gz": "/a", "LOG": "/c", ".con f": "/n"})
        );
        // A new entry still has to be a valid extension.
        assert!(extension_key(&apps, ".a b").is_err());
        assert!(extension_key(&json!({}), ".tar.gz").is_err());
    }

    #[test]
    fn test_programs_file_wins_over_the_legacy_settings_key() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE_TYPE_APPS_FILE);
        let legacy = dir.path().join("settings.json");
        // Nothing stored: no programs.
        assert_eq!(read_apps_from(&file, &legacy).unwrap(), Value::Null);
        std::fs::write(
            &legacy,
            r#"{"fileTypeDefaultApps": {".conf": "/old"}, "x": 1}"#,
        )
        .unwrap();
        assert_eq!(
            read_apps_from(&file, &legacy).unwrap(),
            json!({".conf": "/old"})
        );
        write_apps_to(&file, &json!({".log": "/less"})).unwrap();
        assert_eq!(
            read_apps_from(&file, &legacy).unwrap(),
            json!({".log": "/less"})
        );
        // An unreadable file is an error, never an empty value that is then overwritten.
        std::fs::write(&file, "{").unwrap();
        assert!(read_apps_from(&file, &legacy).is_err());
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
