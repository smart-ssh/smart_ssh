//! Issue #1953: stored backups of a chat.

use sqlx::sqlite::SqliteConnectOptions;
use ssh_manager_core::profiles::ProfileStore;
use ssh_manager_core::testing::ServerBuilder;

use super::*;
use crate::SqliteProfileStore;

async fn setup() -> (SqliteProfileStore, SqliteChatSessionStore, ServerId, Uuid) {
    let options = SqliteConnectOptions::new().filename(":memory:");
    let profiles = SqliteProfileStore::connect_with(options).await.unwrap();
    let chats = profiles.chat_session_store();
    let server = ServerBuilder::new().name("S").build();
    let server_id = server.id;
    profiles.create_server(&server).await.unwrap();
    let chat = chats.create_session(&server_id, None).await.unwrap();
    (profiles, chats, server_id, chat)
}

#[tokio::test]
async fn entries_list_newest_first_and_unknown_chat_is_empty() {
    let (_p, chats, _s, chat) = setup().await;
    for n in 0..3 {
        let e = chats
            .add_file_backup(
                chat,
                "/etc/a",
                &format!("/etc/a.smartssh-backup-{n}"),
                n == 1,
            )
            .await
            .unwrap();
        assert!(e.is_some());
    }
    let list = chats.list_file_backups(chat).await.unwrap();
    let paths: Vec<&str> = list.iter().map(|e| e.backup_path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "/etc/a.smartssh-backup-2",
            "/etc/a.smartssh-backup-1",
            "/etc/a.smartssh-backup-0"
        ]
    );
    assert!(list[1].via_sudo && !list[0].via_sudo);
    assert_eq!(list[0].original_path, "/etc/a");
    assert_eq!(chats.count_file_backups(chat).await.unwrap(), 3);
    assert!(chats
        .list_file_backups(Uuid::new_v4())
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn duplicate_backup_path_and_unknown_chat_store_nothing() {
    let (_p, chats, _s, chat) = setup().await;
    assert!(chats
        .add_file_backup(chat, "/a", "/a.b", false)
        .await
        .unwrap()
        .is_some());
    assert!(chats
        .add_file_backup(chat, "/a", "/a.b", true)
        .await
        .unwrap()
        .is_none());
    assert!(chats
        .add_file_backup(Uuid::new_v4(), "/a", "/a.c", false)
        .await
        .unwrap()
        .is_none());
    assert_eq!(chats.count_file_backups(chat).await.unwrap(), 1);
}

#[tokio::test]
async fn get_and_drop_are_bound_to_the_chat() {
    let (_p, chats, server_id, chat) = setup().await;
    let other = chats.create_session(&server_id, None).await.unwrap();
    let entry = chats
        .add_file_backup(chat, "/a", "/a.b", false)
        .await
        .unwrap()
        .unwrap();
    assert!(chats
        .get_file_backup(other, entry.id)
        .await
        .unwrap()
        .is_none());
    assert!(!chats.drop_file_backup(other, entry.id).await.unwrap());
    assert_eq!(chats.count_file_backups(chat).await.unwrap(), 1);
    assert_eq!(
        chats.get_file_backup(chat, entry.id).await.unwrap(),
        Some(entry.clone())
    );
    assert!(chats.drop_file_backup(chat, entry.id).await.unwrap());
    assert!(!chats.drop_file_backup(chat, entry.id).await.unwrap());
}

#[tokio::test]
async fn entries_go_with_the_chat_and_with_the_server() {
    let (profiles, chats, server_id, chat) = setup().await;
    let second = chats.create_session(&server_id, None).await.unwrap();
    chats
        .add_file_backup(chat, "/a", "/a.b", false)
        .await
        .unwrap();
    chats
        .add_file_backup(second, "/a", "/a.b", false)
        .await
        .unwrap();
    chats.delete_session(chat).await.unwrap();
    assert_eq!(chats.count_file_backups(chat).await.unwrap(), 0);
    assert_eq!(chats.count_file_backups(second).await.unwrap(), 1);
    profiles.delete_server(&server_id).await.unwrap();
    assert_eq!(chats.count_file_backups(second).await.unwrap(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn migration_0038_adds_the_table_to_an_existing_database() {
    use crate::test_support::{migrate_up_to, open_raw, seed_database_at_version};
    const SERVER: &str = "55555555-5555-4555-8555-555555555555";
    const SESSION: &str = "66666666-6666-4666-8666-666666666666";
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("smart-ssh.db");
    seed_database_at_version(
        &path,
        37,
        &[
            format!("INSERT INTO servers (id,name,host,port,username,auth_method,notes,created_at,updated_at) VALUES ('{SERVER}','s','h',22,'u','{{\"type\":\"agent\"}}','','t','t')"),
            format!("INSERT INTO chat_sessions (id,server_id,started_at) VALUES ('{SESSION}','{SERVER}','t')"),
        ],
    )
    .await;
    migrate_up_to(&path, None, 38).await;
    let mut conn = open_raw(&path, None).await;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO chat_file_backups (id,chat_session_id,original_path,backup_path,created_at,via_sudo) VALUES ('e','{SESSION}','/a','/a.b','t',0)"
    )))
    .execute(&mut conn)
    .await
    .expect("the table exists and refers to the chat");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DELETE FROM chat_sessions WHERE id = '{SESSION}'"
    )))
    .execute(&mut conn)
    .await
    .unwrap();
    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM chat_file_backups")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(left, 0, "cascade");
}
