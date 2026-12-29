//! Issue #2247: a failed action is stored as its own message content kind;
//! chats stored before it, with the failure as `Text`, load unchanged.

use sqlx::sqlite::SqliteConnectOptions;
use ssh_manager_core::ai::{ChatMessage, MessageContent, Role};
use ssh_manager_core::profiles::ProfileStore;
use ssh_manager_core::testing::ServerBuilder;

use crate::test_support::{migrate_up_to, open_raw, seed_database_at_version};
use crate::SqliteProfileStore;

fn failure(content: MessageContent) -> ChatMessage {
    ChatMessage {
        role: Role::ActionResult,
        content,
    }
}

#[tokio::test]
async fn action_error_roundtrips_and_an_old_text_failure_loads_unchanged() {
    let profiles =
        SqliteProfileStore::connect_with(SqliteConnectOptions::new().filename(":memory:"))
            .await
            .unwrap();
    let server = ServerBuilder::new()
        .name("s")
        .host("example.invalid")
        .username("u")
        .tags(Vec::new())
        .build();
    profiles.create_server(&server).await.unwrap();
    let chats = profiles.chat_session_store();
    let session = chats.create_session(&server.id, None).await.unwrap();

    let old = failure(MessageContent::Text("Reading /a failed".into()));
    let new = failure(MessageContent::ActionError("Reading /b failed".into()));
    chats.append_message(session, &old).await.unwrap();
    chats.append_message(session, &new).await.unwrap();

    let loaded = chats.load_session(session).await.unwrap();
    assert_eq!(loaded, vec![old, new]);

    let kinds: Vec<String> = sqlx::query_scalar(
        "SELECT content_type FROM chat_messages WHERE session_id = ? ORDER BY sequence",
    )
    .bind(session.to_string())
    .fetch_all(&profiles.pool)
    .await
    .unwrap();
    assert_eq!(kinds, ["text", "action_error"]);
}

const SERVER: &str = "55555555-5555-4555-8555-555555555555";
const SESSION: &str = "66666666-6666-4666-8666-666666666666";

#[tokio::test(flavor = "multi_thread")]
async fn test_migration_0037_keeps_rows_and_accepts_action_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("smart-ssh.db");
    let message = |id: &str, kind: &str, seq: i32| {
        format!("INSERT INTO chat_messages (id,session_id,role,content_type,content,sequence,created_at) VALUES ('{id}','{SESSION}','action_result','{kind}','{{\"Text\":\"x\"}}',{seq},'t')")
    };
    seed_database_at_version(
        &path,
        36,
        &[
            format!("INSERT INTO servers (id,name,host,port,username,auth_method,notes,created_at,updated_at) VALUES ('{SERVER}','s','h',22,'u','{{\"type\":\"agent\"}}','','t','t')"),
            format!("INSERT INTO chat_sessions (id,server_id,started_at) VALUES ('{SESSION}','{SERVER}','t')"),
            message("m1", "text", 1),
        ],
    )
    .await;
    migrate_up_to(&path, None, 37).await;
    let mut conn = open_raw(&path, None).await;
    sqlx::query(sqlx::AssertSqlSafe(message("m2", "action_error", 2)))
        .execute(&mut conn)
        .await
        .expect("the new content type is accepted");
    let kinds: Vec<String> =
        sqlx::query_scalar("SELECT content_type FROM chat_messages ORDER BY sequence")
            .fetch_all(&mut conn)
            .await
            .unwrap();
    assert_eq!(kinds, ["text", "action_error"]);
}
