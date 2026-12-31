//! Issue #1719 (Spec 0101, A12.1): access to the security settings in the
//! encrypted database.
//!
//! The keys that count as stored security settings
//! (`app_logic::security_settings::is_stored_security_setting`)
//! live in the database, not in `settings.json`: without the database key
//! they cannot be changed on disk. Every reader and writer goes through this
//! module. A failing read is an error for the caller, never "no setting"; the
//! caller picks the safe direction (e.g. `redRiskAlwaysConfirm` → on).
//!
//! The MCP token is not part of this: it has its own move (A12).

use serde_json::Value;
use tauri::{AppHandle, Manager, Runtime};

use app_logic::error::{CommandError, CommandResult, ResultCodeExt};
use app_logic::security_settings::{LegacySettingsFile, SETTINGS_FAILED};
use app_logic::state::AppState;
use persistence_sqlite::SqliteSecurityStore;

use app_logic::security_settings::is_stored_security_setting as is_moved_key;

/// Tauri state holding the database store, managed next to `AppState` (and by
/// the tests on their own, without a full `AppState`).
pub(crate) struct SecurityStoreHandle(pub(crate) SqliteSecurityStore);

/// The database store. Only exists once the database is open (after the
/// unlock in master-password mode); before that there is no setting to read.
pub(crate) fn store<R: Runtime>(app: &AppHandle<R>) -> CommandResult<SqliteSecurityStore> {
    app.try_state::<SecurityStoreHandle>()
        .map(|handle| handle.0.clone())
        .ok_or_else(|| {
            CommandError::with_code(
                "the security settings are not available yet",
                SETTINGS_FAILED,
            )
        })
}

/// The store, once the move out of `settings.json` is marked done. Before
/// that the database does not hold the user's values yet, so reading would
/// mean "no setting" and writing would be overwritten by the retry.
fn moved_store<R: Runtime>(app: &AppHandle<R>) -> CommandResult<SqliteSecurityStore> {
    let db = store(app)?;
    if !db
        .migration_state_blocking()
        .or_code(SETTINGS_FAILED)?
        .settings_done
    {
        return Err(CommandError::with_code(
            "the security settings are not moved into the database yet",
            SETTINGS_FAILED,
        ));
    }
    Ok(db)
}

/// Reads one security setting. `Ok(None)` means "never set"; an unreadable
/// database or a move that has not finished is an error.
pub(crate) fn get<R: Runtime>(app: &AppHandle<R>, key: &str) -> CommandResult<Option<Value>> {
    debug_assert!(is_moved_key(key), "{key} is not a security setting");
    moved_store(app)?
        .get_setting_blocking(key)
        .or_code(SETTINGS_FAILED)
}

/// Writes security settings in one transaction: all or none.
pub(crate) async fn set_all<R: Runtime>(
    app: &AppHandle<R>,
    settings: &[(&str, Value)],
) -> CommandResult<()> {
    debug_assert!(settings.iter().all(|(key, _)| is_moved_key(key)));
    // The same limits the backup import enforces: a stored value outside them
    // would drop the whole security section from every backup of this database.
    if let Some((key, _)) = settings
        .iter()
        .find(|(key, value)| !app_logic::security_settings::is_valid_setting(key, value))
    {
        return Err(CommandError::with_code(
            format!("the value of the security setting {key} is not valid"),
            SETTINGS_FAILED,
        ));
    }
    moved_store(app)?
        .set_settings(settings)
        .await
        .or_code(SETTINGS_FAILED)
}

/// `settings.json` as the old home of the security settings: read from disk
/// only. The move never writes it; [`remove_from_file`] does, later.
struct LegacySettingsJson<'a, R: Runtime> {
    app: &'a AppHandle<R>,
}

impl<R: Runtime> LegacySettingsFile for LegacySettingsJson<'_, R> {
    fn read_security_entries(&self) -> CommandResult<Vec<(String, Value)>> {
        // Read from the file, not from the store plugin's cache: the plugin
        // may not be registered yet, and its cache can hold a value the
        // webview set in this process that was never the user's. A truncated
        // or unparsable file is an error, not "nothing to move": the move
        // would be marked done and the values lost for good.
        let path = crate::settings_store::settings_store_path(self.app)
            .or_code("SETTINGS_STORE_UNAVAILABLE")?;
        Ok(crate::settings_store::read_file_entries(&path)?
            .map(|map| {
                map.into_iter()
                    .filter(|(key, _)| is_moved_key(key))
                    .collect()
            })
            .unwrap_or_default())
    }
}

/// Managed once the store plugin is registered. `app.store()` panics without
/// the plugin, and Tauri offers no way to ask for it, so the removal step
/// asks for this marker.
struct StorePluginRegistered;

/// Records that the store plugin is registered. Called where the plugin
/// registration succeeded: at the start in keychain mode, after the unlock in
/// master-password mode.
pub(crate) fn mark_store_plugin_registered<R: Runtime>(app: &impl Manager<R>) {
    app.manage(StorePluginRegistered);
}

/// The one-time move (see `app_logic::security_settings`): reads the file
/// from disk and writes the database; never touches `settings.json` or the
/// store plugin, so it runs once the database is open and, in master-password
/// mode, before the store plugin exists. Returns the keys the file still
/// holds (to be removed by [`remove_from_file`]), or `None` if the move is not
/// complete.
///
/// A failure is logged and the marker stays unset. Until a later start
/// completes the move, [`get`] and [`set_all`] fail, so every reader takes
/// its fail-safe direction (red commands ask for confirmation, no second
/// opinion, tags and MCP settings report an error) instead of running on
/// defaults, and no write is overwritten by the retry. The old file is never
/// used as a source before the marker is set.
///
/// `None` is also returned when a later start cannot clean the MCP allow list:
/// the marker is already set then, so [`get`] and [`set_all`] keep working.
pub(crate) async fn move_into_database<R: Runtime>(app: &AppHandle<R>) -> Option<Vec<String>> {
    let Ok(db) = store(app) else {
        return None;
    };
    match app_logic::security_settings::migrate_security_settings(&db, &LegacySettingsJson { app })
        .await
    {
        Ok(keys) => Some(keys),
        Err(err) => {
            tracing::error!(error = %err, "moving the security settings or cleaning the MCP allow list failed; retried at the next start");
            None
        }
    }
}

/// Removes `keys` from `settings.json`. Does nothing while the store plugin
/// is not registered (see [`StorePluginRegistered`]): the keys are in the
/// database already, and the next start removes them. A failed removal is
/// logged and retried at the next start.
pub(crate) fn remove_from_file<R: Runtime>(app: &AppHandle<R>, keys: &[String]) {
    if keys.is_empty() || app.try_state::<StorePluginRegistered>().is_none() {
        return;
    }
    let result = crate::settings_store::update(app, |changes| {
        for key in keys {
            changes.delete(key);
        }
    });
    if let Err(err) = result {
        tracing::warn!(
            code = err.code.unwrap_or("none"),
            "removing the stale security settings from settings.json failed; retried at the next start"
        );
    }
}

/// Setup in keychain mode: the database is open and the store plugin exists.
/// Before any reader (idle timer, MCP autostart, connect). Locked (master
/// password): nothing to do here, [`move_after_unlock`] does it.
pub(crate) fn migrate_in_setup(app: &AppHandle) {
    if app.try_state::<SecurityStoreHandle>().is_some() {
        // Keychain mode: the plugin was registered when the app was built.
        mark_store_plugin_registered(app);
        if let Some(keys) = tauri::async_runtime::block_on(move_into_database(app)) {
            remove_from_file(app, &keys);
        }
    }
}

/// Master-password mode, after the unlock managed the state and **before**
/// the store plugin is registered (and before the gate opens): makes the
/// security store available to the readers and moves the settings. Before
/// the plugin, so the webview cannot write `settings.json` ahead of the
/// move. Returns the keys still to be removed from the file, `None` if the
/// move is not complete.
pub(crate) async fn move_after_unlock(app: &AppHandle) -> Option<Vec<String>> {
    app.manage(SecurityStoreHandle(
        app.state::<AppState>().security_store.clone(),
    ));
    move_into_database(app).await
}

/// Master-password mode, after the plugins are registered: removes what the
/// move left in `settings.json` (a failed removal is retried at the next
/// start), then applies the stored idle timeout (issue #1193), which the
/// setup could not read yet. `moved` is the result of [`move_after_unlock`];
/// after a failed move nothing is removed, the next start retries the move
/// before the plugin exists.
pub(crate) async fn finish_after_unlock(app: &AppHandle, moved: Option<Vec<String>>) {
    if let Some(keys) = moved {
        remove_from_file(app, &keys);
    }
    crate::elevated_sftp::idle::reload_stored(app);
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;

    /// Turns the risk second opinion on with the given provider.
    pub(crate) async fn enable_second_opinion<R: Runtime>(
        app: &AppHandle<R>,
        provider: uuid::Uuid,
    ) {
        let settings = [
            ("riskClassifierEnabled", serde_json::json!(true)),
            (
                "riskClassifierProviderId",
                serde_json::json!(provider.to_string()),
            ),
        ];
        set_all(app, &settings).await.expect("seed settings");
    }

    /// Manages an empty security store on `app` (replaces nothing if one is
    /// already managed). Not inside a runtime: blocks on the Tauri runtime.
    pub(crate) fn manage<R: Runtime>(app: &impl Manager<R>) -> SqliteSecurityStore {
        let dir = tempfile::tempdir().expect("tempdir").keep();
        // On a helper thread: `test_app()` is also called from async tests,
        // where blocking the current thread on a runtime panics.
        let store = std::thread::spawn(move || {
            tauri::async_runtime::block_on(async move {
                let store = persistence_sqlite::SqliteProfileStore::connect_plaintext(
                    &dir.join("security.db"),
                )
                .await
                .expect("test database")
                .security_store(tauri::async_runtime::handle().inner().clone());
                // The tests read and write settings: the move counts as done.
                store.mark_settings_done().await.expect("mark moved");
                store
            })
        })
        .join()
        .expect("test database thread");
        app.manage(SecurityStoreHandle(store.clone()));
        store
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::first_run_notice::test_support::{lock, test_app};
    use serde_json::json;
    use tauri_plugin_store::StoreExt;

    fn file_value(app: &AppHandle<tauri::test::MockRuntime>, key: &str) -> Option<Value> {
        app.store(crate::settings_store::settings_store_file())
            .unwrap()
            .get(key)
    }

    /// The move and the removal as keychain mode runs them (plugin registered).
    async fn move_and_clean(app: &AppHandle<tauri::test::MockRuntime>) -> bool {
        mark_store_plugin_registered(app);
        let moved = move_into_database(app).await;
        if let Some(keys) = &moved {
            remove_from_file(app, keys);
        }
        moved.is_some()
    }

    fn clean_file(app: &AppHandle<tauri::test::MockRuntime>) {
        let store = app
            .store(crate::settings_store::settings_store_file())
            .unwrap();
        for key in ["redRiskAlwaysConfirm", "mcpServerEnabled", "mcpServerToken"] {
            store.delete(key);
        }
        let _ = store.save();
    }

    /// Review of #1719: `set_all` enforces the limits of the backup validator,
    /// all or none. A confirm timeout above `u32::MAX` or an allow list entry
    /// beyond 1024 bytes would otherwise drop the whole security section from
    /// every backup.
    #[test]
    fn test_1719_set_all_refuses_values_outside_the_backup_limits() {
        let _guard = lock();
        let app = test_app();
        let handle = app.handle().clone();
        test_support::manage(&handle);
        let too_long = "x".repeat(1025);
        for bad in [
            (
                "mcpServerConfirmTimeoutSecs",
                json!(u64::from(u32::MAX) + 1),
            ),
            ("mcpServerAllowedServerIds", json!([too_long])),
            ("mcpServerAllowedServerIds", json!("not-an-array")),
            ("redRiskAlwaysConfirm", json!("yes")),
        ] {
            let result = tauri::async_runtime::block_on(set_all(
                &handle,
                &[("mcpServerEnabled", json!(true)), bad.clone()],
            ));
            assert!(result.is_err(), "{bad:?} must be refused");
            assert_eq!(
                get(&handle, "mcpServerEnabled").unwrap(),
                None,
                "nothing of a refused write is stored"
            );
        }
        tauri::async_runtime::block_on(set_all(
            &handle,
            &[("mcpServerConfirmTimeoutSecs", json!(u32::MAX))],
        ))
        .unwrap();
    }

    /// Review of #1719: the entry count limit of a list setting is enforced by
    /// the save path, and the stored value stays as it was.
    #[test]
    fn test_1719_set_all_refuses_a_list_with_too_many_entries() {
        let _guard = lock();
        let app = test_app();
        let handle = app.handle().clone();
        test_support::manage(&handle);
        let at_limit: Vec<String> = (0..10_000).map(|i| format!("id-{i}")).collect();
        tauri::async_runtime::block_on(set_all(
            &handle,
            &[("mcpServerAllowedServerIds", json!(at_limit))],
        ))
        .expect("10 000 entries are stored");
        let over: Vec<String> = (0..10_001).map(|i| format!("id-{i}")).collect();
        for key in ["mcpServerAllowedServerIds", "localServerTags"] {
            let result = tauri::async_runtime::block_on(set_all(&handle, &[(key, json!(over))]));
            assert!(result.is_err(), "{key}: 10 001 entries must be refused");
        }
        assert_eq!(
            get(&handle, "mcpServerAllowedServerIds").unwrap(),
            Some(json!(at_limit)),
            "the stored value is unchanged"
        );
    }

    /// Issue #1719, AC 1 and 2 at the shell level: the keys move out of
    /// `settings.json` (the token stays for A12), and after the marker a value
    /// put back into the file has no effect on the effective setting.
    #[test]
    fn test_1719_security_keys_move_and_the_file_is_no_source_afterwards() {
        let _guard = lock();
        let app = test_app();
        let handle = app.handle().clone();
        clean_file(&handle);
        let file = handle
            .store(crate::settings_store::settings_store_file())
            .unwrap();
        file.set("redRiskAlwaysConfirm", json!(false));
        file.set("mcpServerEnabled", json!(true));
        file.set("mcpServerToken", json!("legacy-token"));
        file.set("chatSessionRetentionDays", json!(30));
        // The move reads the file, not the cache: put it on disk first.
        file.save().unwrap();
        let db = store(&handle).unwrap();
        tauri::async_runtime::block_on(db.reset_settings_move()).unwrap();
        // Before the move the database holds no values: nothing is readable.
        assert!(get(&handle, "redRiskAlwaysConfirm").is_err());

        tauri::async_runtime::block_on(move_and_clean(&handle));

        assert_eq!(
            get(&handle, "redRiskAlwaysConfirm").unwrap(),
            Some(json!(false))
        );
        assert_eq!(get(&handle, "mcpServerEnabled").unwrap(), Some(json!(true)));
        assert_eq!(file_value(&handle, "redRiskAlwaysConfirm"), None);
        assert_eq!(file_value(&handle, "mcpServerEnabled"), None);
        // Not ours: the token has its own move, other preferences stay.
        assert_eq!(
            file_value(&handle, "mcpServerToken"),
            Some(json!("legacy-token"))
        );
        assert_eq!(
            file_value(&handle, "chatSessionRetentionDays"),
            Some(json!(30))
        );
        assert!(
            tauri::async_runtime::block_on(store(&handle).unwrap().migration_state())
                .unwrap()
                .settings_done
        );

        // After the marker: an edited file changes nothing (checked before the
        // cleanup runs) and is cleaned.
        store(&handle)
            .unwrap()
            .set_settings_blocking(&[("redRiskAlwaysConfirm", json!(true))])
            .unwrap();
        let edited = handle
            .store(crate::settings_store::settings_store_file())
            .unwrap();
        edited.set("redRiskAlwaysConfirm", json!(false));
        edited.save().unwrap(); // the cleanup looks at the file on disk
        assert!(crate::risk_second_opinion::red_risk_always_confirm(&handle));
        tauri::async_runtime::block_on(move_and_clean(&handle));
        assert!(crate::risk_second_opinion::red_risk_always_confirm(&handle));
        assert_eq!(file_value(&handle, "redRiskAlwaysConfirm"), None);

        clean_file(&handle);
        let _ = file_value(&handle, "chatSessionRetentionDays");
        handle
            .store(crate::settings_store::settings_store_file())
            .unwrap()
            .delete("chatSessionRetentionDays");
    }

    /// Issue #2111: the move reads `settings.json` from disk, not the store
    /// plugin's cache. The cache is loaded first and stays empty; only the
    /// file holds the entry, as before the plugin is registered at an unlock.
    #[test]
    fn test_2111_the_move_reads_the_file_on_disk_not_the_plugin_cache() {
        let _guard = lock();
        let app = test_app();
        let handle = app.handle().clone();
        clean_file(&handle);
        let cache = handle
            .store(crate::settings_store::settings_store_file())
            .unwrap();
        assert_eq!(cache.get("redRiskAlwaysConfirm"), None);
        let path = crate::settings_store::settings_store_path(&handle).unwrap();
        let before = std::fs::read(&path).ok();
        std::fs::write(&path, br#"{"redRiskAlwaysConfirm": false}"#).unwrap();
        let db = store(&handle).unwrap();
        tauri::async_runtime::block_on(db.reset_settings_move()).unwrap();

        let moved = tauri::async_runtime::block_on(move_and_clean(&handle));

        match before {
            Some(bytes) => std::fs::write(&path, bytes).unwrap(),
            None => {
                let _ = std::fs::remove_file(&path);
            }
        }
        assert!(moved);
        assert_eq!(
            get(&handle, "redRiskAlwaysConfirm").unwrap(),
            Some(json!(false)),
            "the value that only the file holds is moved"
        );
        clean_file(&handle);
    }

    /// Review of #2111: in master-password mode the first pass runs before the
    /// store plugin is registered; `app.store()` panics there. A moved key
    /// left in the file (the normal upgrade case) must not reach it.
    #[test]
    fn test_2111_the_first_pass_without_the_store_plugin_does_not_touch_it() {
        use tauri::test::{mock_builder, mock_context, noop_assets};
        let _guard = lock();
        let app = mock_builder()
            .build(mock_context(noop_assets()))
            .expect("mock app without the store plugin");
        let handle = app.handle().clone();
        test_support::manage(&handle);
        let path = crate::settings_store::settings_store_path(&handle).unwrap();
        let before = std::fs::read(&path).ok();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, br#"{"redRiskAlwaysConfirm": false}"#).unwrap();

        let moved = tauri::async_runtime::block_on(move_into_database(&handle));
        // The cleanup pass before the plugin exists must not reach for it.
        remove_from_file(&handle, moved.as_deref().unwrap_or_default());

        let after = std::fs::read(&path).unwrap();
        match before {
            Some(bytes) => std::fs::write(&path, bytes).unwrap(),
            None => {
                let _ = std::fs::remove_file(&path);
            }
        }
        assert_eq!(moved, Some(vec!["redRiskAlwaysConfirm".to_string()]));
        assert_eq!(
            after, br#"{"redRiskAlwaysConfirm": false}"#,
            "the file is left for the pass after the plugin registration"
        );
    }

    /// A failed write leaves the file untouched and sets no marker; until the
    /// move succeeds nothing is readable or writable, so every reader takes
    /// its fail-safe direction and the retry cannot overwrite a newer value.
    #[test]
    fn test_1719_failed_move_leaves_the_file_and_sets_no_marker() {
        let _guard = lock();
        let app = test_app();
        let handle = app.handle().clone();
        clean_file(&handle);
        let file = handle
            .store(crate::settings_store::settings_store_file())
            .unwrap();
        file.set("redRiskAlwaysConfirm", json!(false));
        let db = store(&handle).unwrap();
        tauri::async_runtime::block_on(db.reset_settings_move()).unwrap();
        tauri::async_runtime::block_on(db.fail_inserts_into("security_settings")).unwrap();

        tauri::async_runtime::block_on(move_and_clean(&handle));

        assert_eq!(
            file_value(&handle, "redRiskAlwaysConfirm"),
            Some(json!(false))
        );
        assert!(
            !tauri::async_runtime::block_on(db.migration_state())
                .unwrap()
                .settings_done
        );
        assert!(crate::risk_second_opinion::red_risk_always_confirm(&handle));
        assert!(get(&handle, "mcpServerEnabled").is_err());
        assert!(tauri::async_runtime::block_on(set_all(
            &handle,
            &[("mcpServerEnabled", json!(true))]
        ))
        .is_err());
        clean_file(&handle);
    }

    /// A damaged `settings.json` is not "nothing to move": no marker, file
    /// untouched, so a repaired file is moved at the next start.
    #[test]
    fn test_1719_damaged_settings_file_sets_no_marker() {
        let _guard = lock();
        let app = test_app();
        let handle = app.handle().clone();
        let path = crate::settings_store::settings_store_path(&handle).unwrap();
        let db = store(&handle).unwrap();
        tauri::async_runtime::block_on(db.reset_settings_move()).unwrap();
        let damaged = br#"{"localServerTags":["prod"],"riskClassifierEnabled":true,"redRi"#;
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, damaged).unwrap();

        tauri::async_runtime::block_on(move_and_clean(&handle));

        assert_eq!(std::fs::read(&path).unwrap(), damaged);
        assert!(
            !tauri::async_runtime::block_on(db.migration_state())
                .unwrap()
                .settings_done
        );
        std::fs::remove_file(&path).unwrap();
    }
}
