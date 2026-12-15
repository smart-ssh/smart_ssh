//! Issue #2104: `get_server` reads the row and its tags as one snapshot.

use std::sync::Mutex;

use chrono::Utc;
use sqlx::sqlite::SqliteConnectOptions;
use uuid::Uuid;

use ssh_manager_core::profiles::{AuthMethod, PostIngestPolicy, ProfileStore, Server};
use ssh_manager_core::shared::ServerId;

use crate::SqliteProfileStore;

/// Test hook: runs after `get_server` read the row and before it reads the
/// tags — the window a concurrent delete used to land in. Keyed by server id
/// so parallel tests do not see each other's hook.
static HOOK: Mutex<Option<(ServerId, sqlx::SqlitePool)>> = Mutex::new(None);

/// Called from `get_server` (test builds only). Starts a concurrent delete of
/// the server through the same store and lets it run for a few turns.
pub(crate) async fn after_row_read(id: &ServerId) {
    let store = {
        let guard = HOOK.lock().unwrap();
        match guard.as_ref() {
            Some((hooked, pool)) if hooked == id => pool.clone(),
            _ => return,
        }
    };
    let id_str = id.0.to_string();
    let deleter = tokio::spawn(async move {
        sqlx::query("DELETE FROM servers WHERE id = ?")
            .bind(id_str)
            .execute(&store)
            .await
            .unwrap();
    });
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    // Detach: with a snapshot the delete is still waiting for the connection.
    drop(deleter);
}

fn server() -> Server {
    let now = Utc::now();
    Server {
        id: ServerId(Uuid::new_v4()),
        name: "s".into(),
        host: "h.example.com".into(),
        port: 22,
        username: "u".into(),
        group_id: None,
        tags: vec!["prod".into(), "db".into()],
        auth: AuthMethod::Agent,
        notes: String::new(),
        jump_host: None,
        post_ingest_policy: PostIngestPolicy::default(),
        ai_injection_check_enabled: false,
        sftp_server_path: None,
        elevation_allowed: false,
        file_transfer_only: false,
        start_directory: None,
        created_at: now,
        updated_at: now,
    }
}

#[tokio::test]
async fn a_delete_between_row_and_tags_never_yields_the_row_with_empty_tags() {
    let store = SqliteProfileStore::connect_with(SqliteConnectOptions::new().filename(":memory:"))
        .await
        .unwrap();
    let s = server();
    store.create_server(&s).await.unwrap();
    *HOOK.lock().unwrap() = Some((s.id, store.pool.clone()));

    let got = tokio::time::timeout(std::time::Duration::from_secs(10), store.get_server(&s.id))
        .await
        .expect("get_server must finish");
    *HOOK.lock().unwrap() = None;

    // One snapshot: either the whole server with its tags, or an error —
    // never the row with an empty tag list.
    if let Ok(server) = got {
        assert_eq!(server.tags, vec!["db".to_string(), "prod".to_string()]);
    }
}
