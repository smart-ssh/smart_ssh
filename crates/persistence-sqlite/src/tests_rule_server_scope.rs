//! Issue #2081: a filter rule scoped to a server is only written when that
//! server row exists, checked in the write's own transaction.

use chrono::Utc;
use ssh_manager_core::filter::{Pattern, RuleAction, RuleId, Scope};
use ssh_manager_core::profiles::ProfileStore;
use ssh_manager_core::shared::ServerId;
use uuid::Uuid;

use crate::{PolicyStoreError, SqliteProfileStore, StoredRule};

const A: &str = "11111111-1111-4111-8111-111111111111";
const GONE: &str = "99999999-9999-4999-8999-999999999999";

fn rule(scope: Scope) -> StoredRule {
    let now = Utc::now();
    StoredRule {
        id: RuleId(Uuid::new_v4().to_string()),
        pattern: Pattern::Glob("rm *".into()),
        action: RuleAction::Deny,
        scope,
        priority: 1,
        created_at: now,
        updated_at: now,
    }
}

fn sid(raw: &str) -> ServerId {
    ServerId(Uuid::parse_str(raw).unwrap())
}

async fn store(dir: &std::path::Path) -> SqliteProfileStore {
    let store = SqliteProfileStore::connect_plaintext(&dir.join("t.db"))
        .await
        .unwrap();
    sqlx::query("INSERT INTO servers (id,name,host,port,username,auth_method,notes,created_at,updated_at) VALUES (?,'s','h',22,'u','{\"type\":\"agent\"}','','t','t')")
        .bind(A)
        .execute(&store.pool)
        .await
        .unwrap();
    store
}

async fn count(store: &SqliteProfileStore) -> usize {
    store.policy_store().list_all().await.unwrap().len()
}

#[tokio::test]
async fn test_issue_2081_create_rejects_a_missing_server_and_stores_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path()).await;
    let policy = store.policy_store();
    let err = policy
        .create(&rule(Scope::Server(sid(GONE))))
        .await
        .unwrap_err();
    assert_eq!(err, PolicyStoreError::ServerNotFound(sid(GONE)));
    assert_eq!(count(&store).await, 0);
}

#[tokio::test]
async fn test_issue_2081_create_many_is_all_or_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path()).await;
    let policy = store.policy_store();
    let err = policy
        .create_many(&[
            rule(Scope::Global),
            rule(Scope::Server(sid(A))),
            rule(Scope::Server(sid(GONE))),
        ])
        .await
        .unwrap_err();
    assert!(matches!(err, PolicyStoreError::ServerNotFound(_)));
    assert_eq!(count(&store).await, 0);
}

#[tokio::test]
async fn test_issue_2081_existing_nil_global_and_tag_scopes_are_saved() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path()).await;
    let policy = store.policy_store();
    policy
        .create_many(&[
            rule(Scope::Server(sid(A))),
            rule(Scope::Server(ServerId(Uuid::nil()))),
            rule(Scope::Global),
            rule(Scope::Tag("prod".into())),
        ])
        .await
        .unwrap();
    policy.create(&rule(Scope::Server(sid(A)))).await.unwrap();
    assert_eq!(count(&store).await, 5);
}

#[tokio::test]
async fn test_issue_2081_update_rejects_moving_a_rule_to_a_missing_server() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path()).await;
    let policy = store.policy_store();
    let mut r = rule(Scope::Global);
    policy.create(&r).await.unwrap();
    r.scope = Scope::Server(sid(GONE));
    let err = policy.update(&r).await.unwrap_err();
    assert!(matches!(err, PolicyStoreError::ServerNotFound(_)));
    let stored = policy.get(&r.id).await.unwrap();
    assert_eq!(stored.scope, Scope::Global);
    r.scope = Scope::Server(sid(A));
    policy.update(&r).await.unwrap();
}

/// The server is deleted after the app-logic layer looked (a save from a
/// session whose server was just deleted): the write still fails.
#[tokio::test]
async fn test_issue_2081_delete_racing_with_save_leaves_no_orphan() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path()).await;
    let policy = store.policy_store();
    let ok = rule(Scope::Server(sid(A)));
    policy.create(&ok).await.unwrap();
    store.delete_server(&sid(A)).await.unwrap();
    let err = policy
        .create(&rule(Scope::Server(sid(A))))
        .await
        .unwrap_err();
    assert_eq!(err, PolicyStoreError::ServerNotFound(sid(A)));
    assert_eq!(count(&store).await, 0);
}

/// The check must read through the write's own transaction: the server is
/// deleted inside an open (uncommitted) transaction, then the rule is written
/// on that transaction. A check on another connection would still see the
/// row (and, with the pool of one connection, block until the timeout).
#[tokio::test]
async fn test_issue_2081_check_runs_on_the_writes_own_transaction() {
    use std::time::Duration;
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path()).await;
    let timeout = Duration::from_secs(10);

    let mut tx = store.pool.begin().await.unwrap();
    sqlx::query("DELETE FROM servers WHERE id = ?")
        .bind(A)
        .execute(&mut *tx)
        .await
        .unwrap();
    let scope = Scope::Server(sid(A));
    let err = tokio::time::timeout(
        timeout,
        crate::policy_store::write_rule(&mut tx, &rule(scope.clone())),
    )
    .await
    .expect("the check must use the transaction's connection")
    .unwrap_err();
    assert_eq!(err, PolicyStoreError::ServerNotFound(sid(A)));
    let err = tokio::time::timeout(
        timeout,
        crate::policy_store::ensure_scope_target_exists(&mut tx, &scope),
    )
    .await
    .expect("the check must use the transaction's connection")
    .unwrap_err();
    assert_eq!(err, PolicyStoreError::ServerNotFound(sid(A)));
    tx.rollback().await.unwrap();
    assert_eq!(count(&store).await, 0);
}

/// Same as the insert test, for update: the server check must read through
/// the update's own transaction (a check before `begin()` would not).
#[tokio::test]
async fn test_issue_2081_update_check_runs_on_the_writes_own_transaction() {
    use std::time::Duration;
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path()).await;

    let mut tx = store.pool.begin().await.unwrap();
    sqlx::query("DELETE FROM servers WHERE id = ?")
        .bind(A)
        .execute(&mut *tx)
        .await
        .unwrap();
    let err = tokio::time::timeout(
        Duration::from_secs(10),
        crate::policy_store::update_rule(&mut tx, &rule(Scope::Server(sid(A)))),
    )
    .await
    .expect("the check must use the transaction's connection")
    .unwrap_err();
    assert_eq!(err, PolicyStoreError::ServerNotFound(sid(A)));
    tx.rollback().await.unwrap();
}
