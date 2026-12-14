//! Issue #1639: provider activity entries are stored as their own message
//! content kind and updated in place by activity id.

use sqlx::sqlite::SqliteConnectOptions;
use ssh_manager_core::ai::{
    ChatMessage, MessageContent, ProviderActivity, ProviderActivityKind, ProviderActivityStatus,
    Role,
};
use ssh_manager_core::testing::ServerBuilder;

use crate::SqliteProfileStore;
use ssh_manager_core::profiles::ProfileStore;

fn activity(id: &str, title: &str, status: ProviderActivityStatus) -> ChatMessage {
    ChatMessage {
        role: Role::Assistant,
        content: MessageContent::ProviderActivity(ProviderActivity {
            id: id.into(),
            kind: ProviderActivityKind::Tool,
            title: title.into(),
            detail: None,
            status,
        }),
    }
}

fn text(t: &str) -> ChatMessage {
    ChatMessage {
        role: Role::User,
        content: MessageContent::Text(t.into()),
    }
}

#[tokio::test]
async fn provider_activity_roundtrips_and_updates_in_place() {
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

    chats.append_message(session, &text("a")).await.unwrap();
    let first = activity("t1", "reading", ProviderActivityStatus::Running);
    chats.append_message(session, &first).await.unwrap();
    chats
        .append_message(
            session,
            &activity("t2", "other", ProviderActivityStatus::Running),
        )
        .await
        .unwrap();
    chats.append_message(session, &text("b")).await.unwrap();

    assert_eq!(chats.load_session(session).await.unwrap()[1], first);

    let done = activity("t1", "reading", ProviderActivityStatus::Completed);
    assert!(chats
        .update_provider_activity(session, &done)
        .await
        .unwrap());
    let loaded = chats.load_session(session).await.unwrap();
    assert_eq!(loaded.len(), 4);
    assert_eq!(loaded[1], done);
    assert_eq!(
        loaded[2],
        activity("t2", "other", ProviderActivityStatus::Running)
    );

    let unknown = activity("nope", "x", ProviderActivityStatus::Failed);
    assert!(!chats
        .update_provider_activity(session, &unknown)
        .await
        .unwrap());
    assert!(!chats
        .update_provider_activity(session, &text("a"))
        .await
        .unwrap());
}
