//! Issue #1952: deleting a server removes its server-scoped filter rules and
//! note revisions in the same transaction; migration 0035 removes orphans.

use sqlx::Connection;
use uuid::Uuid;

use crate::test_support::{migrate_up_to, open_raw};
use crate::SqliteProfileStore;
use ssh_manager_core::profiles::{ProfileError, ProfileStore};
use ssh_manager_core::shared::ServerId;

const A: &str = "11111111-1111-4111-8111-111111111111";
const B: &str = "22222222-2222-4222-8222-222222222222";
const C: &str = "33333333-3333-4333-8333-333333333333";
/// Hex letters, so the spellings below really differ.
const H: &str = "abcdef12-3456-4abc-8def-0123456789ab";
const GONE: &str = "99999999-9999-4999-8999-999999999999";
const GROUP: &str = "44444444-4444-4444-8444-444444444444";

fn server_sql(id: &str) -> String {
    format!("INSERT INTO servers (id,name,host,port,username,auth_method,notes,created_at,updated_at) VALUES ('{id}','s','h',22,'u','{{\"type\":\"agent\"}}','','t','t')")
}
fn rule_sql(scope: &str, value: Option<&str>) -> String {
    let v = value.map_or("NULL".to_string(), |v| format!("'{v}'"));
    format!("INSERT INTO filter_rules (id,pattern_type,pattern_value,action,scope_type,scope_value,priority,created_at,updated_at) VALUES ('{}','glob','rm *','deny','{scope}',{v},1,'t','t')", Uuid::new_v4())
}
fn note_sql(kind: &str, target: &str) -> String {
    format!("INSERT INTO note_revisions (id,target_type,target_id,content,editor_type,created_at) VALUES ('{}','{kind}','{target}','n','user','t')", Uuid::new_v4())
}

/// Rows that backup validation would call dangling (server rules/notes whose
/// server does not exist), plus the totals kept.
async fn counts(pool: &sqlx::SqlitePool) -> (i64, i64, i64, i64) {
    let q = |sql: &'static str| async move {
        sqlx::query_scalar::<_, i64>(sql)
            .fetch_one(pool)
            .await
            .unwrap()
    };
    (
        q("SELECT COUNT(*) FROM filter_rules WHERE scope_type='server' AND scope_value NOT IN (SELECT id FROM servers)").await,
        q("SELECT COUNT(*) FROM note_revisions WHERE target_type='server' AND target_id NOT IN (SELECT id FROM servers)").await,
        q("SELECT COUNT(*) FROM filter_rules").await,
        q("SELECT COUNT(*) FROM note_revisions").await,
    )
}

async fn seeded(dir: &std::path::Path) -> SqliteProfileStore {
    let store = SqliteProfileStore::connect_plaintext(&dir.join("t.db"))
        .await
        .unwrap();
    for sql in [
        server_sql(A),
        server_sql(B),
        server_sql(C),
        format!("INSERT INTO groups (id,name,notes,created_at,updated_at) VALUES ('{GROUP}','g','','t','t')"),
        // A: rule + note. B: rule only. C: note only.
        rule_sql("server", Some(A)),
        note_sql("server", A),
        rule_sql("server", Some(B)),
        note_sql("server", C),
        // Must never be touched.
        rule_sql("global", None),
        rule_sql("tag", Some(A)), // a tag that happens to look like the id
        note_sql("group", GROUP),
        note_sql("group", A), // group note with the same id text
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(&store.pool)
            .await
            .unwrap();
    }
    store
}

fn sid(s: &str) -> ServerId {
    ServerId(Uuid::parse_str(s).unwrap())
}

#[tokio::test]
async fn test_delete_server_removes_its_rules_and_note_revisions() {
    let dir = tempfile::tempdir().unwrap();
    let store = seeded(dir.path()).await;
    store.delete_server(&sid(A)).await.unwrap();
    // 2 server rules (A,B) + global + tag => 3 left; A's rule gone.
    assert_eq!(counts(&store.pool).await, (0, 0, 3, 3));
    let left: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM filter_rules WHERE scope_type='server' AND scope_value=?",
    )
    .bind(A)
    .fetch_one(&store.pool)
    .await
    .unwrap();
    assert_eq!(left, 0);
}

#[tokio::test]
async fn test_delete_server_with_only_a_rule_or_only_a_note() {
    let dir = tempfile::tempdir().unwrap();
    let store = seeded(dir.path()).await;
    store.delete_server(&sid(B)).await.unwrap(); // rule only
    assert_eq!(counts(&store.pool).await, (0, 0, 3, 4));
    store.delete_server(&sid(C)).await.unwrap(); // note only
    assert_eq!(counts(&store.pool).await, (0, 0, 3, 3));
}

#[tokio::test]
async fn test_delete_server_without_rules_or_notes_and_unknown_server() {
    let dir = tempfile::tempdir().unwrap();
    let store = seeded(dir.path()).await;
    let plain = "55555555-5555-4555-8555-555555555555";
    sqlx::query(sqlx::AssertSqlSafe(server_sql(plain)))
        .execute(&store.pool)
        .await
        .unwrap();
    let before = counts(&store.pool).await;
    store.delete_server(&sid(plain)).await.unwrap();
    assert_eq!(counts(&store.pool).await, before);
    assert!(matches!(
        store.delete_server(&sid(GONE)).await,
        Err(ProfileError::ServerNotFound(_))
    ));
    assert_eq!(counts(&store.pool).await, before);
}

#[tokio::test]
async fn test_delete_server_is_all_or_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let store = seeded(dir.path()).await;
    // Make the note cleanup fail after the server row was deleted.
    sqlx::query("CREATE TRIGGER fail_note BEFORE DELETE ON note_revisions BEGIN SELECT RAISE(ABORT, 'boom'); END")
        .execute(&store.pool)
        .await
        .unwrap();
    assert!(store.delete_server(&sid(A)).await.is_err());
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM servers WHERE id = ?")
        .bind(A)
        .fetch_one(&store.pool)
        .await
        .unwrap();
    assert_eq!(n, 1, "the server row must be rolled back");
    assert_eq!(counts(&store.pool).await, (0, 0, 4, 4));
}

#[tokio::test(flavor = "multi_thread")]
async fn test_migration_0035_removes_orphans_and_keeps_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("smart-ssh.db");
    sqlx::sqlite::SqliteConnection::connect_with(
        &sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true),
    )
    .await
    .unwrap()
    .close()
    .await
    .unwrap();
    migrate_up_to(&path, None, 34).await;
    let nil = Uuid::nil().to_string();
    let mut conn = open_raw(&path, None).await;
    for sql in [
        server_sql(A),
        rule_sql("server", Some(A)),
        note_sql("server", A),
        rule_sql("server", Some(GONE)),
        note_sql("server", GONE),
        rule_sql("server", Some(&nil)),
        note_sql("server", &nil),
        rule_sql("global", None),
        rule_sql("tag", Some(GONE)),
        note_sql("group", GONE),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(&mut conn)
            .await
            .unwrap();
    }
    conn.close().await.unwrap();
    migrate_up_to(&path, None, 35).await;
    let mut conn = open_raw(&path, None).await;
    let rules: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT scope_type, scope_value FROM filter_rules ORDER BY scope_type, scope_value",
    )
    .fetch_all(&mut conn)
    .await
    .unwrap();
    assert_eq!(
        rules,
        vec![
            ("global".into(), None),
            ("server".into(), Some(nil.clone())),
            ("server".into(), Some(A.into())),
            ("tag".into(), Some(GONE.into())),
        ]
    );
    let notes: Vec<(String, String)> = sqlx::query_as(
        "SELECT target_type, target_id FROM note_revisions ORDER BY target_type, target_id",
    )
    .fetch_all(&mut conn)
    .await
    .unwrap();
    assert_eq!(
        notes,
        vec![
            ("group".into(), GONE.into()),
            ("server".into(), nil),
            ("server".into(), A.into()),
        ]
    );
}

/// The match is on the parsed id: a row spelling the id in upper case, without
/// hyphens or in braces goes with the server; another server's rows stay.
#[tokio::test]
async fn test_delete_server_matches_the_parsed_id_not_the_text() {
    let dir = tempfile::tempdir().unwrap();
    let store = seeded(dir.path()).await;
    sqlx::query(sqlx::AssertSqlSafe(server_sql(H)))
        .execute(&store.pool)
        .await
        .unwrap();
    let spellings = [
        H.to_uppercase(),
        H.replace('-', ""),
        format!("{{{H}}}"),
        format!("urn:uuid:{H}"),
    ];
    for v in &spellings {
        for sql in [rule_sql("server", Some(v)), note_sql("server", v)] {
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .execute(&store.pool)
                .await
                .unwrap();
        }
    }
    store.delete_server(&sid(H)).await.unwrap();
    // Dangling means: no server row with this parsed id.
    let rules: Vec<String> = sqlx::query_scalar(
        "SELECT scope_value FROM filter_rules WHERE scope_type='server' ORDER BY 1",
    )
    .fetch_all(&store.pool)
    .await
    .unwrap();
    assert_eq!(rules, vec![A.to_string(), B.to_string()]);
    let notes: Vec<String> = sqlx::query_scalar(
        "SELECT target_id FROM note_revisions WHERE target_type='server' ORDER BY 1",
    )
    .fetch_all(&store.pool)
    .await
    .unwrap();
    assert_eq!(notes, vec![A.to_string(), C.to_string()]);
}

/// Migration 0035 compares ids like a parsed UUID: another spelling of an
/// existing server is kept, another spelling of a missing one is removed.
#[tokio::test(flavor = "multi_thread")]
async fn test_migration_0035_compares_ids_like_parsed_uuids() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("smart-ssh.db");
    let upper = H.to_uppercase();
    let gone_simple = GONE.replace('-', "");
    crate::test_support::seed_database_at_version(
        &path,
        34,
        &[
            server_sql(H),
            rule_sql("server", Some(&upper)),
            note_sql("server", &upper),
            rule_sql("server", Some(&gone_simple)),
            note_sql("server", &gone_simple),
            rule_sql("server", Some("not-an-id")),
        ],
    )
    .await;
    crate::test_support::migrate_up_to(&path, None, 35).await;
    let mut conn = open_raw(&path, None).await;
    let rules: Vec<String> = sqlx::query_scalar("SELECT scope_value FROM filter_rules ORDER BY 1")
        .fetch_all(&mut conn)
        .await
        .unwrap();
    // Not a 32-digit id: not a candidate, left for validation to report.
    assert_eq!(rules, vec![upper.clone(), "not-an-id".to_string()]);
    let notes: Vec<String> = sqlx::query_scalar("SELECT target_id FROM note_revisions")
        .fetch_all(&mut conn)
        .await
        .unwrap();
    assert_eq!(notes, vec![upper]);
}
