//! Issue #1952: after a server is deleted (or after the cleanup migration)
//! the data set passes the validation of an import again, so a backup made
//! from it can be imported and change sets can be applied.

use super::validate::validate;
use persistence_sqlite::test_support::seed_database_at_version;
use persistence_sqlite::ServerRow;
use uuid::Uuid;

use super::tests::*;
use super::*;
use crate::host_key_store::DatabaseHostKeyStore;

const ORPHAN: &str = "99999999-9999-4999-8999-999999999999";

fn server_id(row: &ServerRow) -> ssh_manager_core::shared::ServerId {
    ssh_manager_core::shared::ServerId(row.id)
}

/// `app_logic::servers::delete_server` removes a server's secrets before the
/// store deletes the row; these tests call the store directly, so the fixture
/// holds no server secrets.
fn without_server_secrets(mut snap: Snapshot) -> Snapshot {
    snap.secrets.retain(|s| !s.owner_ref.starts_with("server:"));
    snap
}

/// Deleting the server that has a Deny rule and a note leaves a snapshot that
/// passes validation. Fails on the code before #1952 ("a rule refers to a
/// missing server").
#[tokio::test(flavor = "multi_thread")]
async fn snapshot_validates_after_deleting_a_server_with_rule_and_note() {
    let f = empty_fixture().await;
    let snap = without_server_secrets(build("D", 3, 3, 3));
    seed(&f, &snap).await;
    // Server 0 has the server-scoped rule and the first note.
    let gone = snap.servers[0].clone();
    use ssh_manager_core::profiles::ProfileStore;
    f.db.delete_server(&server_id(&gone)).await.unwrap();

    let read = read_snapshot(&f.backup, &f.host_keys).await.unwrap();
    validate(&read).expect("the snapshot after the delete validates");
    assert!(read.servers.iter().all(|s| s.id != gone.id));
    assert!(read
        .rules
        .iter()
        .all(|r| r.scope_value.as_deref() != Some(&gone.id.to_string())));
    assert_eq!(read.rules.len(), 2, "global rules stay");
    assert!(read.notes.iter().all(|n| n.target_id != gone.id));
}

/// A change set writes a server scope in the canonical spelling, so deleting
/// the server afterwards finds the rule.
#[tokio::test(flavor = "multi_thread")]
async fn change_set_stores_the_server_scope_canonically() {
    let f = empty_fixture().await;
    let snap = without_server_secrets(build("E", 2, 1, 1));
    seed(&f, &snap).await;
    let server = snap.servers[1].clone();
    let mut rule = snap.rules[0].clone();
    rule.id = Uuid::new_v4();
    rule.scope_type = "server".into();
    rule.scope_value = Some(server.id.simple().to_string().to_uppercase());
    let cs = ChangeSet {
        rules: vec![Change::Upsert(rule.clone())],
        ..Default::default()
    };
    apply_changes(&f.backup, &f.host_keys, &cs).await.unwrap();

    let read = read_snapshot(&f.backup, &f.host_keys).await.unwrap();
    let stored = read.rules.iter().find(|r| r.id == rule.id).unwrap();
    assert_eq!(stored.scope_value, Some(server.id.to_string()));

    use ssh_manager_core::profiles::ProfileStore;
    f.db.delete_server(&server_id(&server)).await.unwrap();
    let read = read_snapshot(&f.backup, &f.host_keys).await.unwrap();
    validate(&read).expect("no rule of the deleted server is left");
    assert!(read.rules.iter().all(|r| r.id != rule.id));
}

/// Migration 0035 on a database that holds orphans: afterwards the snapshot
/// validates and the rows of the existing server (also spelled differently)
/// are kept.
#[tokio::test(flavor = "multi_thread")]
async fn snapshot_validates_after_the_orphan_migration() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.db");
    let keep = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
    let keep_upper = keep.to_uppercase();
    let rule = |scope: &str| {
        format!("INSERT INTO filter_rules (id,pattern_type,pattern_value,action,scope_type,scope_value,priority,created_at,updated_at) VALUES ('{}','glob','rm *','deny','server','{scope}',1,'2026-01-01T00:00:00+00:00','2026-01-01T00:00:00+00:00')", Uuid::new_v4())
    };
    let note = |target: &str| {
        format!("INSERT INTO note_revisions (id,target_type,target_id,content,editor_type,created_at) VALUES ('{}','server','{target}','n','user','2026-01-01T00:00:00+00:00')", Uuid::new_v4())
    };
    let agent = serde_json::to_string(&ssh_manager_core::profiles::AuthMethod::Agent).unwrap();
    let statements = [
        format!("INSERT INTO servers (id,name,host,port,username,auth_method,notes,created_at,updated_at) VALUES ('{keep}','s','h',22,'u','{agent}','','2026-01-01T00:00:00+00:00','2026-01-01T00:00:00+00:00')"),
        rule(keep),
        rule(&keep_upper),
        rule(ORPHAN),
        note(keep),
        note(ORPHAN),
    ];
    seed_database_at_version(&path, 34, &statements).await;

    let db = persistence_sqlite::SqliteProfileStore::connect_plaintext(&path)
        .await
        .unwrap();
    let host_keys: DatabaseHostKeyStore = crate::test_support::database_host_keys(dir.path()).await;
    let backup = db.backup_store();
    let read = read_snapshot(&backup, &host_keys).await.unwrap();
    validate(&read).expect("no dangling row is left after the migration");
    assert_eq!(
        read.rules.len(),
        2,
        "both spellings of the live server stay"
    );
    assert_eq!(read.notes.len(), 1);
}

/// Issue #2080: deleting a group removes the notes of the group and of its
/// child group, and the snapshot read afterwards validates. Fails on the code
/// before #2080 ("a note refers to a missing group").
#[tokio::test(flavor = "multi_thread")]
async fn snapshot_validates_after_deleting_a_group_with_notes() {
    let f = empty_fixture().await;
    let mut snap = without_server_secrets(build("G", 2, 1, 2));
    let (parent, child) = (snap.groups[0].id, snap.groups[1].id);
    let kept = snap.notes.len();
    for target in [parent, child] {
        let mut note = snap.notes[0].clone();
        note.id = Uuid::new_v4();
        note.target_type = "group".into();
        note.target_id = target;
        snap.notes.push(note);
    }
    seed(&f, &snap).await;
    use ssh_manager_core::profiles::ProfileStore;
    f.db.delete_group(&ssh_manager_core::profiles::GroupId(parent))
        .await
        .unwrap();

    let read = read_snapshot(&f.backup, &f.host_keys).await.unwrap();
    validate(&read).expect("the snapshot after the delete validates");
    assert!(read.groups.is_empty());
    assert_eq!(read.notes.len(), kept, "server notes stay");
}

async fn set_allow_list(f: &Fixture, ids: &[String]) {
    f.db.security_store(tokio::runtime::Handle::current())
        .set_settings(&[("mcpServerAllowedServerIds", serde_json::json!(ids))])
        .await
        .unwrap();
}

async fn allow_list(f: &Fixture) -> serde_json::Value {
    f.db.security_store(tokio::runtime::Handle::current())
        .get_setting("mcpServerAllowedServerIds")
        .await
        .unwrap()
        .unwrap()
}

/// Deleting a server through a change set also removes its id (in any
/// spelling) from the MCP allow list, in the same transaction; the other
/// entries stay. Fails when the cleanup is left out of `apply_changes_with`.
#[tokio::test(flavor = "multi_thread")]
async fn change_set_delete_removes_the_server_from_the_mcp_allow_list() {
    let f = empty_fixture().await;
    let snap = without_server_secrets(build("M", 2, 0, 0));
    seed(&f, &snap).await;
    let (gone, kept) = (snap.servers[1].id, snap.servers[0].id);
    set_allow_list(
        &f,
        &[
            gone.to_string().to_uppercase(),
            kept.to_string(),
            "not-a-uuid".into(),
        ],
    )
    .await;
    let cs = ChangeSet {
        servers: vec![Change::Delete(gone)],
        ..Default::default()
    };
    apply_changes(&f.backup, &f.host_keys, &cs).await.unwrap();
    assert_eq!(
        allow_list(&f).await,
        serde_json::json!([kept.to_string(), "not-a-uuid"])
    );
}

/// An import without a security-settings section replaces the servers, so
/// their ids leave the allow list too. Fails when the import path skips it.
#[tokio::test(flavor = "multi_thread")]
async fn import_without_security_settings_removes_the_replaced_servers_from_the_allow_list() {
    let f = empty_fixture().await;
    let snap = without_server_secrets(build("N", 2, 0, 0));
    seed(&f, &snap).await;
    set_allow_list(
        &f,
        &[snap.servers[0].id.to_string(), "not-a-uuid".to_string()],
    )
    .await;
    let mut incoming = without_server_secrets(build("O", 1, 0, 0));
    incoming.security_settings = None;
    let plan = persistence_sqlite::ImportPlan {
        data: incoming.to_database(),
        archive_folder: None,
        now: chrono::Utc::now().to_rfc3339(),
        host_keys: super::import::host_key_records(&incoming.host_keys).unwrap(),
    };
    f.backup.apply_import(&plan).await.unwrap();
    assert_eq!(allow_list(&f).await, serde_json::json!(["not-a-uuid"]));
}

/// An import whose file carries an allow list drops every id without a server
/// in the imported result (also one that was never a local server and any
/// spelling), keeps the ids of imported servers and other entries. Fails when
/// the list is written as the file has it.
#[tokio::test(flavor = "multi_thread")]
async fn import_with_security_settings_drops_ids_without_an_imported_server() {
    let f = empty_fixture().await;
    let snap = without_server_secrets(build("Q", 1, 0, 0));
    seed(&f, &snap).await;
    let mut incoming = without_server_secrets(build("R", 1, 0, 0));
    let (kept, unknown) = (incoming.servers[0].id, uuid::Uuid::new_v4());
    incoming.security_settings = Some(vec![SecuritySettingEntry {
        key: "mcpServerAllowedServerIds".into(),
        value: serde_json::json!([
            snap.servers[0].id.to_string().to_uppercase(),
            unknown.to_string(),
            kept.to_string(),
            uuid::Uuid::nil().to_string(),
            "not-a-uuid"
        ]),
    }]);
    let plan = persistence_sqlite::ImportPlan {
        data: incoming.to_database(),
        archive_folder: None,
        now: chrono::Utc::now().to_rfc3339(),
        host_keys: super::import::host_key_records(&incoming.host_keys).unwrap(),
    };
    f.backup.apply_import(&plan).await.unwrap();
    assert_eq!(
        allow_list(&f).await,
        serde_json::json!([
            kept.to_string(),
            uuid::Uuid::nil().to_string(),
            "not-a-uuid"
        ])
    );
}

/// While the move of the security settings is pending the allow list cannot
/// be edited: a change set that removes a server fails and nothing is written.
#[tokio::test(flavor = "multi_thread")]
async fn change_set_delete_fails_while_the_settings_move_is_pending() {
    let f = empty_fixture().await;
    let snap = without_server_secrets(build("P", 2, 0, 0));
    seed(&f, &snap).await;
    f.db.security_store(tokio::runtime::Handle::current())
        .reset_settings_move()
        .await
        .unwrap();
    let cs = ChangeSet {
        servers: vec![Change::Delete(snap.servers[1].id)],
        ..Default::default()
    };
    assert!(apply_changes(&f.backup, &f.host_keys, &cs).await.is_err());
    let read = read_snapshot(&f.backup, &f.host_keys).await.unwrap();
    assert_eq!(read.servers.len(), 2);
}

/// An allow list is set and the settings move is pending.
async fn pending_move_with_allow_list(f: &Fixture, ids: &[String]) {
    f.db.security_store(tokio::runtime::Handle::current())
        .reset_settings_move()
        .await
        .unwrap();
    set_allow_list(f, ids).await;
}

/// A plan that imports `incoming` without a security-settings section.
fn plan_without_section(mut incoming: Snapshot) -> persistence_sqlite::ImportPlan {
    incoming.security_settings = None;
    persistence_sqlite::ImportPlan {
        data: incoming.to_database(),
        archive_folder: None,
        now: chrono::Utc::now().to_rfc3339(),
        host_keys: super::import::host_key_records(&incoming.host_keys).unwrap(),
    }
}

/// While the settings move is pending, an import without a settings section
/// fails and changes nothing, both when it replaces servers and when it only
/// adds them. Fails when `apply_import_with` skips the check.
#[tokio::test(flavor = "multi_thread")]
async fn import_without_section_fails_while_the_settings_move_is_pending() {
    for existing in [2, 0] {
        let f = empty_fixture().await;
        let snap = without_server_secrets(build("Q", existing, 0, 0));
        seed(&f, &snap).await;
        let listed = Uuid::new_v4().to_string();
        pending_move_with_allow_list(&f, std::slice::from_ref(&listed)).await;
        let plan = plan_without_section(without_server_secrets(build("R", 1, 0, 0)));

        assert!(f.backup.apply_import(&plan).await.is_err());

        let read = read_snapshot(&f.backup, &f.host_keys).await.unwrap();
        assert_eq!(read.servers.len(), existing);
        assert_eq!(allow_list(&f).await, serde_json::json!([listed]));
    }
}

/// An import with a settings section is refused too while the move is pending:
/// the move could otherwise adopt the file's old allow list afterwards. Run
/// again after the refused import, the move drops the old entry. Fails when
/// only the import without a section is checked.
#[tokio::test(flavor = "multi_thread")]
async fn import_with_section_fails_while_the_settings_move_is_pending() {
    let f = empty_fixture().await;
    let db = f.db.security_store(tokio::runtime::Handle::current());
    db.reset_settings_move().await.unwrap();
    let mut incoming = without_server_secrets(build("V", 1, 0, 0));
    let restored = incoming.servers[0].id;
    incoming.security_settings = Some(vec![]);
    let plan = persistence_sqlite::ImportPlan {
        data: incoming.to_database(),
        archive_folder: None,
        now: chrono::Utc::now().to_rfc3339(),
        host_keys: super::import::host_key_records(&incoming.host_keys).unwrap(),
    };

    assert!(f.backup.apply_import(&plan).await.is_err());

    struct OldFile(uuid::Uuid);
    impl crate::security_settings::LegacySettingsFile for OldFile {
        fn read_security_entries(
            &self,
        ) -> crate::error::CommandResult<Vec<(String, serde_json::Value)>> {
            Ok(vec![(
                "mcpServerAllowedServerIds".into(),
                serde_json::json!([self.0.to_string()]),
            )])
        }
    }
    crate::security_settings::migrate_security_settings(&db, &OldFile(restored))
        .await
        .unwrap();
    assert_eq!(allow_list(&f).await, serde_json::json!([]));
    let read = read_snapshot(&f.backup, &f.host_keys).await.unwrap();
    assert!(read.servers.is_empty());
}

/// The preview counts only local entries that have a server: a file that lists
/// a restored server's old entry shows a weaker change and needs the
/// confirmation, with empty and with non-empty local data.
#[tokio::test(flavor = "multi_thread")]
async fn preview_lists_the_share_of_a_server_that_is_only_on_the_local_list() {
    for existing in [0, 1] {
        let f = empty_fixture().await;
        seed(&f, &without_server_secrets(build("W", existing, 0, 0))).await;
        let mut incoming = without_server_secrets(build("X", 1, 0, 0));
        let restored = serde_json::json!([incoming.servers[0].id.to_string()]);
        set_allow_list(&f, &[incoming.servers[0].id.to_string()]).await;
        incoming.security_settings = Some(vec![SecuritySettingEntry {
            key: "mcpServerAllowedServerIds".into(),
            value: restored,
        }]);
        let safety = tempfile::tempdir().unwrap();
        let ctx = ctx(&f, safety.path());

        let start = start_import_snapshot(&ctx, incoming).await.unwrap();

        let ImportStart::NeedsConfirmation(pending) = start else {
            panic!("imported without confirmation, local servers: {existing}");
        };
        let changes = &pending.preview().security_changes;
        assert!(
            changes
                .iter()
                .any(|c| c.key == "mcpServerAllowedServerIds" && c.relaxing),
            "local servers: {existing}"
        );
    }
}

/// An entry without a server (the start-up sweep did not reach it) does not
/// come back to life when an import or a change set stores that id again.
/// Fails without the sweep before the write.
#[tokio::test(flavor = "multi_thread")]
async fn restoring_a_listed_but_missing_server_does_not_share_it() {
    let incoming = without_server_secrets(build("S", 1, 0, 0));
    let restored = incoming.servers[0].id;

    let f = empty_fixture().await;
    set_allow_list(&f, &[restored.to_string()]).await;
    f.backup
        .apply_import(&plan_without_section(incoming.clone()))
        .await
        .unwrap();
    assert_eq!(allow_list(&f).await, serde_json::json!([]), "import");

    let f = empty_fixture().await;
    set_allow_list(&f, &[restored.to_string()]).await;
    let mut row = incoming.servers[0].clone();
    row.group_id = None;
    let cs = ChangeSet {
        servers: vec![Change::Upsert(row)],
        ..Default::default()
    };
    apply_changes(&f.backup, &f.host_keys, &cs).await.unwrap();
    assert_eq!(allow_list(&f).await, serde_json::json!([]), "change set");
}

/// The counterpart for a change set that adds a server while the move is
/// pending: it fails and writes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn change_set_add_fails_while_the_settings_move_is_pending() {
    let f = empty_fixture().await;
    let incoming = without_server_secrets(build("T", 1, 0, 0));
    pending_move_with_allow_list(&f, &[]).await;
    let mut row = incoming.servers[0].clone();
    row.group_id = None;
    let cs = ChangeSet {
        servers: vec![Change::Upsert(row)],
        ..Default::default()
    };

    assert!(apply_changes(&f.backup, &f.host_keys, &cs).await.is_err());

    let read = read_snapshot(&f.backup, &f.host_keys).await.unwrap();
    assert!(read.servers.is_empty());
}
