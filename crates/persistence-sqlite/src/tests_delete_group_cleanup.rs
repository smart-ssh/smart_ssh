//! Issue #2080: deleting a group removes the note revisions of the group and
//! of its child groups in the same transaction; migration 0036 removes orphans.

use uuid::Uuid;

use crate::test_support::{migrate_up_to, open_raw, seed_database_at_version};
use crate::SqliteProfileStore;
use ssh_manager_core::profiles::{GroupId, ProfileError, ProfileStore};

const PARENT: &str = "aaaaaaaa-1111-4111-8111-111111111111";
const CHILD: &str = "bbbbbbbb-2222-4222-8222-222222222222";
const GRAND: &str = "cccccccc-3333-4333-8333-333333333333";
const OTHER: &str = "dddddddd-4444-4444-8444-444444444444";
const SERVER: &str = "55555555-5555-4555-8555-555555555555";
const GONE: &str = "99999999-9999-4999-8999-999999999999";

fn group_sql(id: &str, parent: Option<&str>) -> String {
    let p = parent.map_or("NULL".to_string(), |p| format!("'{p}'"));
    format!("INSERT INTO groups (id,name,parent_id,notes,created_at,updated_at) VALUES ('{id}','g',{p},'','t','t')")
}
fn server_sql(id: &str) -> String {
    format!("INSERT INTO servers (id,name,host,port,username,auth_method,notes,created_at,updated_at) VALUES ('{id}','s','h',22,'u','{{\"type\":\"agent\"}}','','t','t')")
}
fn note_sql(kind: &str, target: &str) -> String {
    format!("INSERT INTO note_revisions (id,target_type,target_id,content,editor_type,created_at) VALUES ('{}','{kind}','{target}','n','user','t')", Uuid::new_v4())
}
fn gid(s: &str) -> GroupId {
    GroupId(Uuid::parse_str(s).unwrap())
}

async fn note_targets(pool: &sqlx::SqlitePool) -> Vec<(String, String)> {
    sqlx::query_as("SELECT target_type, target_id FROM note_revisions ORDER BY 1, 2")
        .fetch_all(pool)
        .await
        .unwrap()
}

async fn seeded(dir: &std::path::Path) -> SqliteProfileStore {
    let store = SqliteProfileStore::connect_plaintext(&dir.join("t.db"))
        .await
        .unwrap();
    for sql in [
        group_sql(PARENT, None),
        group_sql(CHILD, Some(PARENT)),
        group_sql(GRAND, Some(CHILD)),
        group_sql(OTHER, None),
        server_sql(SERVER),
        note_sql("group", PARENT),
        note_sql("group", CHILD),
        note_sql("group", GRAND),
        note_sql("group", OTHER),
        note_sql("server", SERVER),
        // A server note whose id text equals a group id is not a group note.
        note_sql("server", PARENT),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(&store.pool)
            .await
            .unwrap();
    }
    store
}

#[tokio::test]
async fn test_delete_group_removes_notes_of_group_and_descendants_only() {
    let dir = tempfile::tempdir().unwrap();
    let store = seeded(dir.path()).await;
    store.delete_group(&gid(PARENT)).await.unwrap();
    assert_eq!(
        note_targets(&store.pool).await,
        vec![
            ("group".to_string(), OTHER.to_string()),
            ("server".to_string(), SERVER.to_string()),
            ("server".to_string(), PARENT.to_string()),
        ]
    );
    let groups: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM groups")
        .fetch_one(&store.pool)
        .await
        .unwrap();
    assert_eq!(groups, 1);
}

#[tokio::test]
async fn test_delete_child_group_keeps_parent_notes_and_unknown_group_errors() {
    let dir = tempfile::tempdir().unwrap();
    let store = seeded(dir.path()).await;
    store.delete_group(&gid(CHILD)).await.unwrap();
    let targets = note_targets(&store.pool).await;
    assert!(targets.contains(&("group".to_string(), PARENT.to_string())));
    assert!(!targets.iter().any(|(_, t)| t == CHILD || t == GRAND));
    assert!(matches!(
        store.delete_group(&gid(GONE)).await,
        Err(ProfileError::GroupNotFound(_))
    ));
    assert_eq!(note_targets(&store.pool).await.len(), targets.len());
}

#[tokio::test]
async fn test_delete_group_matches_the_parsed_id_not_the_text() {
    let dir = tempfile::tempdir().unwrap();
    let store = seeded(dir.path()).await;
    for v in [PARENT.to_uppercase(), PARENT.replace('-', "")] {
        sqlx::query(sqlx::AssertSqlSafe(note_sql("group", &v)))
            .execute(&store.pool)
            .await
            .unwrap();
    }
    store.delete_group(&gid(PARENT)).await.unwrap();
    assert_eq!(note_targets(&store.pool).await.len(), 3);
}

#[tokio::test]
async fn test_delete_group_is_all_or_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let store = seeded(dir.path()).await;
    sqlx::query(
        "CREATE TRIGGER fail_group BEFORE DELETE ON groups BEGIN SELECT RAISE(ABORT, 'boom'); END",
    )
    .execute(&store.pool)
    .await
    .unwrap();
    // The note rows are deleted first; the failing group delete must bring them back.
    assert!(store.delete_group(&gid(PARENT)).await.is_err());
    let groups: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM groups")
        .fetch_one(&store.pool)
        .await
        .unwrap();
    assert_eq!(groups, 4, "the group rows must be rolled back");
    assert_eq!(note_targets(&store.pool).await.len(), 6);
}

#[tokio::test(flavor = "multi_thread")]
async fn test_migration_0036_removes_group_orphans_and_keeps_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("smart-ssh.db");
    let upper = OTHER.to_uppercase();
    seed_database_at_version(
        &path,
        35,
        &[
            group_sql(OTHER, None),
            server_sql(SERVER),
            note_sql("group", OTHER),
            note_sql("group", &upper),
            note_sql("group", GONE),
            note_sql("group", "not-an-id"),
            note_sql("server", SERVER),
            note_sql("server", GONE),
        ],
    )
    .await;
    migrate_up_to(&path, None, 36).await;
    let mut conn = open_raw(&path, None).await;
    let notes: Vec<(String, String)> =
        sqlx::query_as("SELECT target_type, target_id FROM note_revisions ORDER BY 1, 2")
            .fetch_all(&mut conn)
            .await
            .unwrap();
    assert_eq!(
        notes,
        vec![
            ("group".to_string(), upper),
            ("group".to_string(), OTHER.to_string()),
            ("group".to_string(), "not-an-id".to_string()),
            ("server".to_string(), SERVER.to_string()),
            ("server".to_string(), GONE.to_string()),
        ]
    );
}
