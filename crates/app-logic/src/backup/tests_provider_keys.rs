//! Issue #2272: an `ai-provider:` entry that is not exactly the key of a
//! provider in the same data is left out (Spec 0109, C5), never an error.

use persistence_sqlite::SecretRow;
use uuid::Uuid;

use super::tests::*;
use super::*;

/// A stray entry: no provider with that id, or an entry that only starts with
/// the id of an existing provider.
fn stray_owners(ai: Uuid) -> Vec<String> {
    vec![
        format!("ai-provider:{}", Uuid::new_v4()),
        format!("ai-provider:{ai}:extra"),
        format!("ai-provider:{ai} "),
    ]
}

fn stray(owner: &str) -> SecretRow {
    SecretRow {
        owner_ref: owner.to_string(),
        value: "stray-value".into(),
    }
}

/// A fixture whose database holds `owner` as an extra entry; the returned
/// snapshot is the content without it.
async fn seeded_with_stray(kind: usize) -> (Fixture, Snapshot, String) {
    let f = empty_fixture().await;
    let mut snap = build("P", 2, 1, 1);
    let owner = stray_owners(snap.ai_providers[0].id)[kind].clone();
    snap.secrets.push(stray(&owner));
    seed(&f, &snap).await;
    snap.secrets.pop();
    (f, snap, owner)
}

async fn stored_refs(f: &Fixture) -> Vec<String> {
    let db = f.backup.read_snapshot().await.unwrap();
    db.secrets
        .into_iter()
        .map(|s| s.owner_ref.clone())
        .collect()
}

fn rename_group(base: &Snapshot) -> ChangeSet {
    let mut g = base.groups[1].clone();
    g.name = "renamed".into();
    ChangeSet {
        groups: vec![Change::Upsert(g)],
        ..Default::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn export_and_import_work_with_a_stray_entry_in_the_data() {
    for kind in 0..3 {
        let (f, snap, owner) = seeded_with_stray(kind).await;
        assert!(stored_refs(&f).await.contains(&owner));
        let code = BackupKey::create_with_code(&f.backup).await.unwrap();
        let file = export_to(&f, "a.sshbackup").await;
        let b = empty_fixture().await;
        let safety = b.dir.path().join("safety");
        let start = start_import(&ctx(&b, &safety), &file, code_secret(&code))
            .await
            .unwrap();
        assert!(matches!(start, ImportStart::Imported(_)), "{owner}");
        assert_eq!(state(&b).await.secrets.len(), snap.secrets.len());
        assert!(!stored_refs(&b).await.contains(&owner), "{owner}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_set_removes_the_stray_entry_and_expecting_still_matches() {
    for kind in 0..3 {
        let (f, snap, owner) = seeded_with_stray(kind).await;
        let read = state(&f).await;
        assert_eq!(read.secrets.len(), snap.secrets.len(), "{owner}");
        // Reading, then applying with the expected state, succeeds.
        apply_changes_expecting(&f.backup, &f.host_keys, &rename_group(&read), &read.token())
            .await
            .unwrap();
        assert!(!stored_refs(&f).await.contains(&owner), "{owner}");
        assert!(state(&f).await.groups.iter().any(|g| g.name == "renamed"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_set_that_brings_a_stray_entry_is_applied_without_it() {
    for kind in 0..3 {
        let f = empty_fixture().await;
        let snap = build("P", 2, 1, 1);
        seed(&f, &snap).await;
        let owner = stray_owners(snap.ai_providers[0].id)[kind].clone();
        let mut cs = rename_group(&snap);
        cs.secrets.push(Change::Upsert(stray(&owner)));
        apply_changes(&f.backup, &f.host_keys, &cs).await.unwrap();
        assert!(!stored_refs(&f).await.contains(&owner), "{owner}");
        assert_eq!(state(&f).await.secrets.len(), snap.secrets.len());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_with_a_stray_entry_is_imported_without_it() {
    for kind in 0..3 {
        let a = empty_fixture().await;
        let code = BackupKey::create_with_code(&a.backup).await.unwrap();
        let mut snap = build("P", 2, 1, 1);
        let owner = stray_owners(snap.ai_providers[0].id)[kind].clone();
        snap.secrets.push(stray(&owner));
        let file = write_file(&a, &snap, "s.sshbackup").await;
        let b = empty_fixture().await;
        let safety = b.dir.path().join("safety");
        let start = start_import(&ctx(&b, &safety), &file, code_secret(&code))
            .await
            .unwrap();
        assert!(matches!(start, ImportStart::Imported(_)), "{owner}");
        assert!(!stored_refs(&b).await.contains(&owner), "{owner}");
        assert_eq!(state(&b).await.secrets.len(), snap.secrets.len() - 1);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_snapshot_with_a_stray_entry_is_imported_without_it() {
    let b = empty_fixture().await;
    let mut snap = build("P", 2, 1, 1);
    let owner = stray_owners(snap.ai_providers[0].id)[1].clone();
    snap.secrets.push(stray(&owner));
    let safety = b.dir.path().join("safety");
    let start = start_import_snapshot(&ctx(&b, &safety), snap)
        .await
        .unwrap();
    assert!(matches!(start, ImportStart::Imported(_)));
    assert!(!stored_refs(&b).await.contains(&owner));
}

/// The key of every provider stays, also when the provider is renamed or
/// becomes active.
#[tokio::test(flavor = "multi_thread")]
async fn a_provider_key_stays_when_the_provider_changes() {
    let f = empty_fixture().await;
    let snap = build("P", 2, 1, 1);
    seed(&f, &snap).await;
    let mut ai = snap.ai_providers[0].clone();
    let key = format!("ai-provider:{}", ai.id);
    ai.display_name = "other name".into();
    ai.is_active = !ai.is_active;
    let cs = ChangeSet {
        ai_providers: vec![Change::Upsert(ai)],
        ..Default::default()
    };
    apply_changes(&f.backup, &f.host_keys, &cs).await.unwrap();
    assert!(stored_refs(&f).await.contains(&key));
    assert_eq!(state(&f).await.secrets.len(), snap.secrets.len());
}

/// Entries of servers are handled as before: an unknown owner is refused.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_credential_without_a_server_is_still_refused() {
    let f = empty_fixture().await;
    let snap = build("P", 2, 1, 1);
    seed(&f, &snap).await;
    let cs = ChangeSet {
        secrets: vec![Change::Upsert(stray(&format!(
            "server:{}:password",
            Uuid::new_v4()
        )))],
        ..Default::default()
    };
    assert!(apply_changes(&f.backup, &f.host_keys, &cs).await.is_err());
    let mut bad = snap;
    bad.secrets
        .push(stray(&format!("server:{}:password", Uuid::new_v4())));
    assert!(super::validate::validate(&bad).is_err());
}

/// The validation is exact for provider keys.
#[test]
fn validation_refuses_an_entry_that_only_starts_with_a_provider_id() {
    let mut snap = build_plain();
    let ai = snap.ai_providers[0].id;
    assert!(super::validate::validate(&snap).is_ok());
    snap.secrets.push(stray(&format!("ai-provider:{ai}:extra")));
    assert!(super::validate::validate(&snap).is_err());
}

fn build_plain() -> Snapshot {
    build("P", 2, 1, 1)
}
