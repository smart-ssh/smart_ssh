//! Lokaler Pseudo-Server "Localhost" (Spec 0032) — existiert nicht als
//! Zeile in der `servers`-Tabelle, sondern wird zur Laufzeit synthetisiert
//! (Abschnitt 3). Notizen/Tags sind trotzdem editierbar, aber bewusst
//! **nicht** über `note_revisions`/`server_tags` gespeichert: beide Tabellen
//! erzwingen eine existierende `servers`-Zeile (`server_tags.server_id` hat
//! einen `FOREIGN KEY`, `record_note_revision` schreibt in derselben
//! Transaktion ein `UPDATE servers SET notes = ... WHERE id = ?` und schlägt
//! mit `ServerNotFound` fehl, wenn das null Zeilen trifft — beides für eine
//! nicht existierende `servers`-Zeile unvermeidbar). Deshalb hier über
//! den `tauri-plugin-store` wie andere reine App-Einstellungen (Spec
//! 0024-Muster) für die Notizen; die Tags liegen als Sicherheitseinstellung
//! in der verschlüsselten Datenbank (Issue #1719) — bewusster
//! Funktionsverzicht gegenüber einem echten Server: keine Notiz-**Historie**
//! für den lokalen Pseudo-Server, nur der aktuelle Stand (Spec 0032 selbst
//! verlangt nur "editierbar", keine Historie).

use tauri::{AppHandle, Runtime};
use tauri_plugin_store::StoreExt;

use ssh_manager_core::profiles::AuthMethod;
use ssh_manager_core::profiles::PostIngestPolicy;
use ssh_manager_core::profiles::Server;

// Spec 0084, §4: `LOCAL_SERVER_ID`/`is_local` liegen in `app_logic::dto`
// (Tauri-frei); dieses Modul bleibt wegen `AppHandle`/`tauri-plugin-store`
// in `app-shell`.
use app_logic::dto::LOCAL_SERVER_ID;
use app_logic::error::CommandResult;

/// Whether the local pseudo-server is offered on this platform. Not on
/// Android (Spec 0114: no local shell in the technical test). Decided here
/// at the list boundary; the security logic never branches on it.
pub(crate) const fn offered() -> bool {
    !cfg!(target_os = "android")
}

use crate::settings_store;

pub(crate) const LOCAL_SERVER_NAME: &str = "Localhost";
const NOTES_KEY: &str = "localServerNotes";
const TAGS_KEY: &str = app_logic::security_settings::LOCAL_SERVER_TAGS_KEY;

/// The stored notes of the local pseudo-server; empty if none are stored or
/// the settings store is unreadable (see [`try_load_notes`]).
pub(crate) fn load_notes<R: Runtime>(app: &AppHandle<R>) -> String {
    try_load_notes(app).unwrap_or_default()
}

/// Like [`load_notes`], but `None` instead of an empty note whenever the real
/// note cannot be told: the store cannot be opened, `settings.json` is
/// corrupt or unreadable (the plugin then caches an empty store), the file has
/// entries while the cached store is empty, or the stored value is not a
/// string (issue #2120: an empty note must not stand in for the real one in a
/// request that may overwrite it).
pub(crate) fn try_load_notes<R: Runtime>(app: &AppHandle<R>) -> Option<String> {
    let path = settings_store::settings_store_path(app).ok()?;
    let file_has_entries = settings_store::check_file_loadable(&path).ok()?;
    let store = app.store(settings_store::settings_store_file()).ok()?;
    if file_has_entries && store.is_empty() {
        return None;
    }
    match store.get(NOTES_KEY) {
        None => Some(String::new()),
        Some(v) => v.as_str().map(str::to_string),
    }
}

/// The tags decide which tag-scoped rules apply to the local pseudo-server,
/// so they live in the database with the other security settings (issue
/// #1719) and an unreadable value is an error, not "no tags".
fn load_tags<R: Runtime>(app: &AppHandle<R>) -> CommandResult<Vec<String>> {
    Ok(crate::security_settings::get(app, TAGS_KEY)?
        .and_then(|v| v.as_array().cloned())
        .map(|arr| {
            arr.into_iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default())
}

/// Stores the notes (current state only, no history).
pub fn save_notes<R: Runtime>(app: &AppHandle<R>, notes: &str) -> Result<(), String> {
    settings_store::update(app, |changes| {
        changes.set(NOTES_KEY, serde_json::json!(notes))
    })
    .map_err(|e| e.message)
}

/// Stores the tags in the encrypted database after the same validation as
/// every other path that writes them.
pub async fn save_tags<R: Runtime>(app: &AppHandle<R>, tags: &[String]) -> Result<(), String> {
    let value = serde_json::json!(tags);
    // The same limits as the move out of `settings.json` and the backup
    // import, so a value the app accepts is never dropped later.
    if !app_logic::security_settings::is_valid_setting(TAGS_KEY, &value) {
        return Err("the tags are too many or too long".to_string());
    }
    crate::security_settings::set_all(app, &[(TAGS_KEY, value)])
        .await
        .map_err(|e| e.message)
}

/// Baut den synthetischen `Server` für die Kernschleife (Filter-Engine-
/// `EvalContext`, `effective_notes()`, Session-Aufbau) — `host`/`port`/
/// `username`/`auth` sind bedeutungslose Platzhalter (Spec 0032, Abschnitt
/// 3: im Formular ohnehin ausgeblendet), `group_id`/`jump_host` bewusst
/// `None` (Spec 0032/0033: nie in einer Gruppe, nie als Jump-Host
/// referenzierbar).
pub fn synthetic_server<R: Runtime>(app: &AppHandle<R>) -> CommandResult<Server> {
    Ok(build_server(app, load_tags(app)?))
}

/// [`synthetic_server`] for the server list: unreadable tags (settings move
/// pending, damaged settings file) leave the entry without tags instead of
/// failing the whole list. Never use it where the tags decide a rule.
pub fn synthetic_server_for_listing<R: Runtime>(app: &AppHandle<R>) -> Server {
    let tags = load_tags(app).unwrap_or_else(|_| {
        tracing::warn!("local server tags unreadable — listing the entry without tags");
        Vec::new()
    });
    build_server(app, tags)
}

fn build_server<R: Runtime>(app: &AppHandle<R>, tags: Vec<String>) -> Server {
    let now = chrono::Utc::now();
    Server {
        id: LOCAL_SERVER_ID,
        name: LOCAL_SERVER_NAME.to_string(),
        host: "localhost".to_string(),
        port: 0,
        username: whoami_fallback(),
        group_id: None,
        tags,
        auth: AuthMethod::Agent,
        notes: load_notes(app),
        jump_host: None,
        // Der lokale Pseudo-Server hat kein Einstellungs-UI für diese Stufe
        // (keine `servers`-Zeile, s. Moduldoc) — der Standardwert.
        post_ingest_policy: PostIngestPolicy::default(),
        ai_injection_check_enabled: false,
        sftp_server_path: None,
        elevation_allowed: true,
        file_transfer_only: false,
        start_directory: None,
        created_at: now,
        updated_at: now,
    }
}

/// Spec 0058, Teil 2: `orchestration::NoteShrinkTarget`-Implementierung für
/// den lokalen Pseudo-Server — liest/schreibt über `load_notes`/`save_notes`
/// (`tauri-plugin-store`) statt `ProfileStore` (keine `servers`-Zeile, s.
/// Moduldoc oben). Die Tags braucht der Vorschlag nicht: ein unlesbarer
/// Tag-Wert nimmt ihm die Notizen nicht. Generisch über `R: Runtime` (wie
/// `synthetic_server` selbst), damit der Typ gegen `tauri::test::MockRuntime`
/// testbar ist. `R: 'static` (statt nur `R: Runtime`), weil eine
/// Instanz den `tokio::spawn`-Hintergrund-Task in `commands::request_note_
/// shrink` überleben muss.
pub struct LocalNoteShrinkTarget<R: Runtime> {
    pub app: AppHandle<R>,
}

#[async_trait::async_trait]
impl<R: Runtime + 'static> app_logic::orchestration::NoteShrinkTarget for LocalNoteShrinkTarget<R> {
    async fn read(&self) -> Option<(String, String)> {
        Some((LOCAL_SERVER_NAME.to_string(), load_notes(&self.app)))
    }

    async fn write(&self, new_content: String) -> Result<(), String> {
        save_notes(&self.app, &new_content)
    }
}

/// The login name of the current OS user, `local` if the environment has none.
fn whoami_fallback() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_else(|_| "local".to_string())
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;
    use uuid::Uuid;

    use ssh_manager_core::filter::{
        EffectiveScope, EvalContext, FilterEngine, Pattern, PolicyStore, Rule, RuleAction, RuleId,
        RuleOrigin, Scope,
    };
    use ssh_manager_core::shared::ServerId;

    use crate::first_run_notice::test_support::{lock, lock_async, test_app};

    use super::*;
    use ssh_manager_core::filter::PolicyRules;

    fn reset_local_store<R: Runtime>(app: &AppHandle<R>) {
        if let Ok(store) = app.store(settings_store::settings_store_file()) {
            store.delete(NOTES_KEY);
            let _ = store.save();
        }
    }

    #[test]
    fn test_local_server_id_is_the_nil_uuid_and_never_equals_a_fresh_server_id() {
        assert_eq!(LOCAL_SERVER_ID.0, Uuid::nil());
        assert_ne!(LOCAL_SERVER_ID, ServerId::new());
    }

    #[test]
    fn test_synthetic_server_carries_persisted_notes_and_tags() {
        let _guard = lock();
        let app = test_app();
        let handle = app.handle().clone();
        reset_local_store(&handle);

        save_notes(&handle, "Notiz zum lokalen Rechner").expect("save_notes");
        tauri::async_runtime::block_on(save_tags(
            &handle,
            &["dev".to_string(), "local".to_string()],
        ))
        .expect("save_tags");

        let server = synthetic_server(&handle).unwrap();

        assert_eq!(server.id, LOCAL_SERVER_ID);
        assert_eq!(server.notes, "Notiz zum lokalen Rechner");
        assert_eq!(server.tags, vec!["dev".to_string(), "local".to_string()]);
        assert_eq!(server.group_id, None);
        assert_eq!(server.jump_host, None);

        reset_local_store(&handle);
    }

    /// The writer uses the limit of the move and the backup import: tags it
    /// accepts always survive both, tags beyond it are refused, not stored.
    #[test]
    fn test_save_tags_refuses_tags_the_move_and_backup_would_drop() {
        let _guard = lock();
        let app = test_app();
        let handle = app.handle().clone();
        reset_local_store(&handle);

        let too_long = vec!["a".repeat(1025)];
        assert!(tauri::async_runtime::block_on(save_tags(&handle, &too_long)).is_err());
        assert!(synthetic_server(&handle).unwrap().tags.is_empty());

        let at_limit = vec!["a".repeat(1024)];
        tauri::async_runtime::block_on(save_tags(&handle, &at_limit)).expect("at the limit");
        assert_eq!(synthetic_server(&handle).unwrap().tags, at_limit);

        reset_local_store(&handle);
    }

    #[test]
    fn test_synthetic_server_defaults_to_empty_notes_and_tags_when_never_saved() {
        let _guard = lock();
        let app = test_app();
        let handle = app.handle().clone();
        reset_local_store(&handle);

        let server = synthetic_server(&handle).unwrap();

        assert_eq!(server.notes, "");
        assert!(server.tags.is_empty());
    }

    /// Spec 0102 / Issue-Entscheidung 2: der lokale Pseudo-Server bietet kein
    /// Startverzeichnis an — sein Profil trägt nie eines, die Sitzung startet
    /// also unverändert.
    #[test]
    fn test_synthetic_server_never_has_a_start_directory() {
        let _guard = lock();
        let app = test_app();
        let handle = app.handle().clone();
        reset_local_store(&handle);

        assert_eq!(synthetic_server(&handle).unwrap().start_directory, None);
    }

    /// Spec 0058, Teil 2 (Etappe-4-Review-Fund): der lokale Pseudo-Server
    /// kann sehr wohl eine Notiz haben (s. Tests oben) — nicht nur der
    /// Sitzungsende-Vorschlag selbst (`orchestration::suggest_note_shrink_
    /// on_disconnect`, dort getestet), sondern auch der eigentliche
    /// "Ja, zusammenfassen"-Ablauf (`execute_note_shrink_request`) muss für
    /// ihn tatsächlich lesen/schreiben können — genau das prüft dieser Test
    /// direkt gegen `LocalNoteShrinkTarget`, ohne die restliche (KI-Aufruf,
    /// Bestätigungsdialog) Maschinerie aufzubauen.
    #[tokio::test]
    async fn test_local_note_shrink_target_reads_and_writes_through_the_settings_store() {
        use app_logic::orchestration::NoteShrinkTarget;

        let _guard = lock_async().await;
        let app = test_app();
        let handle = app.handle().clone();
        reset_local_store(&handle);
        save_notes(&handle, "Die ursprüngliche lokale Notiz.").unwrap();

        let target = LocalNoteShrinkTarget {
            app: handle.clone(),
        };

        let (name, notes) = target
            .read()
            .await
            .expect("lokaler Server muss auflösbar sein");
        assert_eq!(name, "Localhost");
        assert_eq!(notes, "Die ursprüngliche lokale Notiz.");

        target
            .write("Gekürzte lokale Notiz.".to_string())
            .await
            .expect("Schreiben darf nicht fehlschlagen");

        assert_eq!(load_notes(&handle), "Gekürzte lokale Notiz.");
        // `read()` muss den frisch geschriebenen Stand widerspiegeln, nicht
        // einen zwischengespeicherten alten Wert.
        let (_, notes_after_write) = target.read().await.unwrap();
        assert_eq!(notes_after_write, "Gekürzte lokale Notiz.");

        reset_local_store(&handle);
    }

    #[test]
    fn test_try_load_notes_is_none_for_a_corrupt_settings_file() {
        let _guard = lock();
        let app = test_app();
        let handle = app.handle().clone();
        reset_local_store(&handle);
        save_notes(&handle, "Real note.").unwrap();
        assert_eq!(try_load_notes(&handle).as_deref(), Some("Real note."));

        let path = settings_store::settings_store_path(&handle).unwrap();
        let good = std::fs::read(&path).unwrap();
        std::fs::write(&path, b"{ not json").unwrap();
        let loaded = try_load_notes(&handle);
        std::fs::write(&path, good).unwrap();

        assert_eq!(loaded, None);
        reset_local_store(&handle);
    }

    #[test]
    fn test_try_load_notes_is_none_when_file_has_entries_but_cached_store_is_empty() {
        let _guard = lock();
        let app = test_app();
        let handle = app.handle().clone();
        reset_local_store(&handle);
        save_notes(&handle, "Real note.").unwrap();
        // The store was cached empty while the file was unreadable; the file
        // is valid again and holds the note.
        let store = handle.store(settings_store::settings_store_file()).unwrap();
        store.clear();
        let loaded = try_load_notes(&handle);
        store.reload().unwrap();

        assert_eq!(loaded, None);
        assert_eq!(try_load_notes(&handle).as_deref(), Some("Real note."));
        reset_local_store(&handle);
    }

    #[test]
    fn test_try_load_notes_missing_key_is_empty_and_non_string_is_none() {
        let _guard = lock();
        let app = test_app();
        let handle = app.handle().clone();
        reset_local_store(&handle);
        assert_eq!(try_load_notes(&handle).as_deref(), Some(""));

        let store = handle.store(settings_store::settings_store_file()).unwrap();
        store.set(NOTES_KEY, serde_json::json!(5));
        assert_eq!(try_load_notes(&handle), None);
        reset_local_store(&handle);
    }

    struct SingleRulePolicyStore(Rule);

    #[async_trait]
    impl PolicyStore for SingleRulePolicyStore {
        // Spiegelt exakt, was `SqlitePolicyStore` (und jede andere echte
        // Implementierung) hier auch tut: die Scope-Filterung passiert IN
        // `rules_for`, nicht erst in `FilterEngine::evaluate` — s.
        // `ssh_manager_core::filter::scope_applies`-Doc-Kommentar
        // ("öffentlich, damit PolicyStore-Implementierungen dieselbe Logik
        // verwenden").
        async fn rules_for(&self, scope: &EffectiveScope) -> PolicyRules {
            PolicyRules::complete(
                if ssh_manager_core::filter::scope_applies(&self.0.scope, scope) {
                    vec![self.0.clone()]
                } else {
                    Vec::new()
                },
            )
        }
    }

    /// Spec 0032, Abschnitt 4: die Filter-Engine kennt `LOCAL_SERVER_ID`
    /// nicht als Sonderfall — eine `Scope::Server`-Regel muss für den
    /// lokalen Pseudo-Server exakt so greifen wie für jeden anderen Server
    /// (kein Bypass). Verglichen wird direkt gegen einen zweiten, "echten"
    /// `ServerId`, für den dieselbe Regel (falscher Scope) nicht matcht.
    #[tokio::test]
    async fn test_filter_engine_evaluates_local_pseudo_server_like_any_real_server() {
        let deny_rule = Rule {
            id: RuleId("deny-rm".to_string()),
            pattern: Pattern::Glob("rm -rf *".to_string()),
            action: RuleAction::Deny,
            scope: Scope::Server(LOCAL_SERVER_ID),
            priority: 0,
            origin: RuleOrigin::User,
        };
        let engine = FilterEngine::new(SingleRulePolicyStore(deny_rule));

        let local_ctx = EvalContext {
            server_id: LOCAL_SERVER_ID,
            tags: Vec::new(),
        };
        let local_decision = engine.evaluate("rm -rf /tmp/x", &local_ctx).await;
        assert!(
            matches!(local_decision, ssh_manager_core::filter::Decision::Deny { .. }),
            "Deny-Regel mit Scope::Server(LOCAL_SERVER_ID) muss für den lokalen Pseudo-Server greifen"
        );

        // Dieselbe Regel (Scope::Server(LOCAL_SERVER_ID)) darf für einen
        // ANDEREN Server nicht greifen — bestätigt, dass die Engine
        // tatsächlich nach ID unterscheidet statt den lokalen Server
        // pauschal zu bevorzugen/übergehen.
        let other_ctx = EvalContext {
            server_id: ServerId::new(),
            tags: Vec::new(),
        };
        let other_decision = engine.evaluate("rm -rf /tmp/x", &other_ctx).await;
        assert!(
            matches!(
                other_decision,
                ssh_manager_core::filter::Decision::Confirm { .. }
            ),
            "dieselbe Server-Scope-Regel darf für einen fremden Server nicht greifen"
        );
    }

    /// Spiegelbild von oben: eine ganz normale `Scope::Server(<echte ID>)`-
    /// Regel darf umgekehrt auch nicht versehentlich den lokalen
    /// Pseudo-Server treffen.
    #[tokio::test]
    async fn test_filter_engine_rule_for_real_server_does_not_leak_to_local_pseudo_server() {
        let real_id = ServerId::new();
        let deny_rule = Rule {
            id: RuleId("deny-rm-real".to_string()),
            pattern: Pattern::Glob("rm -rf *".to_string()),
            action: RuleAction::Deny,
            scope: Scope::Server(real_id),
            priority: 0,
            origin: RuleOrigin::User,
        };
        let engine = FilterEngine::new(SingleRulePolicyStore(deny_rule));

        let local_ctx = EvalContext {
            server_id: LOCAL_SERVER_ID,
            tags: Vec::new(),
        };
        let decision = engine.evaluate("rm -rf /tmp/x", &local_ctx).await;
        assert!(matches!(
            decision,
            ssh_manager_core::filter::Decision::Confirm { .. }
        ));
    }
}
