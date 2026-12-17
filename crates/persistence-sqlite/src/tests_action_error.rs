//! Issue #2247: a failed action is stored as its own message content kind;
//! chats stored before it, with the failure as `Text`, load unchanged.

use sqlx::sqlite::SqliteConnectOptions;
use ssh_manager_core::ai::{ChatMessage, MessageContent, Role};
use ssh_manager_core::profiles::ProfileStore;
use ssh_manager_core::testing::ServerBuilder;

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
}
