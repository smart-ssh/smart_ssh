//! Issue #2036 (Spec 0109, I5): host keys inside the import and change-set
//! transactions; what happens when the running store cannot be reloaded.

use persistence_sqlite::{GroupRow, ImportPlan, SqliteProfileStore};

use super::tests::{
    build, code_secret, ctx, empty_fixture, export_to, host_keys_of, pending, seed, state, Fixture,
};
use super::*;
use crate::host_key_store::DatabaseHostKeyStore;
use ssh_manager_core::ssh::{HostKeyDecision, HostKeyStore};

fn blob(algorithm: &str, fill: u8) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&u32::try_from(algorithm.len()).unwrap().to_be_bytes());
    b.extend_from_slice(algorithm.as_bytes());
    b.extend_from_slice(&[fill; 8]);
    b
}

fn row(host: &str, raw: &[u8]) -> HostKeyRow {
    HostKeyRow {
        host: host.into(),
        port: 22,
        raw_key: base64::Engine::encode(&base64::engine::general_purpose::STANDARD, raw),
    }
}

/// A host-key store over the fixture's database file whose connection is
/// closed after it trusted `old`: its reload fails.
async fn store_that_cannot_reload(f: &Fixture, host: &str, old: &[u8]) -> DatabaseHostKeyStore {
    let second = SqliteProfileStore::connect_plaintext(&f.dir.path().join("t.db"))
        .await
        .unwrap();
    let security = second.security_store(tokio::runtime::Handle::current());
    let store = DatabaseHostKeyStore::load(security.clone()).await.unwrap();
    store.trust(host, 22, old).unwrap();
    security.close().await;
    store
}

/// A reload that fails after the commit is not an error: the data is
/// restored, the summary says the host keys are pending, the safety backup is
/// reported, and nothing the import removed is trusted any more.
#[tokio::test(flavor = "multi_thread")]
async fn import_reload_failure_is_a_summary_and_fails_closed() {
    let a = empty_fixture().await;
    seed(&a, &build("A", 2, 2, 2)).await;
    let code = BackupKey::create_with_code(&a.backup).await.unwrap();
    let file = export_to(&a, "a.sshbackup").await;

    let b = empty_fixture().await;
    let old = blob("ssh-ed25519", 7);
    let dead = store_that_cannot_reload(&b, "old.example.invalid", &old).await;
    let safety = b.dir.path().join("safety");
    let mut c = ctx(&b, &safety);
    c.host_keys = &dead;

    let start = start_import(&c, &file, code_secret(&code)).await.unwrap();
    let ImportStart::Imported(summary) = start else {
        panic!("empty local data imports without asking");
    };

    assert!(summary.host_keys_reload_failed);
    assert_eq!(summary.counts, state(&a).await.counts());
    // The data and the file's keys are in the database ...
    assert_eq!(
        host_keys_of(&b.db).await.entries(),
        a.host_keys.entries(),
        "the committed host keys are the file's"
    );
    // ... and the key the import removed is not trusted in memory.
    assert!(dead.entries().is_empty());
    // ... and no host is answered as unknown while the database holds keys the
    // map cannot show: every check is refused and no key can be trusted.
    for host in ["old.example.invalid", "other.example.invalid"] {
        assert!(matches!(
            dead.check(host, 22, &old),
            HostKeyDecision::Mismatch { .. }
        ));
    }
    assert!(dead.trust("other.example.invalid", 22, &old).is_err());
    assert!(dead.stored_keys("old.example.invalid", 22).is_empty());
}

/// A store over the fixture's own database whose host key reads fail until
/// `restore_host_key_reads_for_tests` is called on the security store and the
/// store reloads (the keys stay in the file).
async fn degraded_store(f: &Fixture, old: &[u8]) -> DatabaseHostKeyStore {
    let security = f.db.security_store(tokio::runtime::Handle::current());
    let store = DatabaseHostKeyStore::load(security.clone()).await.unwrap();
    store.trust("a.example.invalid", 22, old).unwrap();
    security.break_host_key_reads_for_tests().await;
    assert!(store.reload().await.is_err());
    store
}

/// The refusal holds while the database is readable again but the store has not
/// reloaded yet (`trust` would otherwise write), and a later reload that works
/// ends it.
#[tokio::test(flavor = "multi_thread")]
async fn successful_reload_ends_the_refusal() {
    let f = empty_fixture().await;
    let old = blob("ssh-ed25519", 3);
    let store = degraded_store(&f, &old).await;
    assert!(store.restart_required());
    assert!(matches!(
        store.check("a.example.invalid", 22, &old),
        HostKeyDecision::Mismatch { .. }
    ));

    f.db.security_store(tokio::runtime::Handle::current())
        .restore_host_key_reads_for_tests()
        .await;
    // The database works, the store has not reloaded: still refused.
    assert!(store.trust("b.example.invalid", 22, &old).is_err());

    store.reload().await.unwrap();
    assert!(!store.restart_required());
    assert!(matches!(
        store.check("a.example.invalid", 22, &old),
        HostKeyDecision::Trusted
    ));
    store.trust("b.example.invalid", 22, &old).unwrap();
}

/// An export and the safety backup of a second import read the running store;
/// while it cannot show what is stored they fail instead of leaving the
/// trusted host keys out.
#[tokio::test(flavor = "multi_thread")]
async fn export_and_snapshot_fail_while_the_store_needs_a_restart() {
    let f = empty_fixture().await;
    seed(&f, &build("S", 1, 1, 1)).await;
    BackupKey::create_with_code(&f.backup).await.unwrap();
    let old = blob("ssh-ed25519", 5);
    let store = degraded_store(&f, &old).await;
    f.db.security_store(tokio::runtime::Handle::current())
        .restore_host_key_reads_for_tests()
        .await;

    let path = f.dir.path().join("degraded.sshbackup");
    let err = export_backup(&f.backup, &store, &path, "0.0.0-test")
        .await
        .expect_err("an export without the host keys is refused");
    assert!(matches!(err, BackupOpError::HostKeysRestart));
    assert!(!path.exists());
    assert!(matches!(
        Snapshot::read(&f.backup, &store).await,
        Err(BackupOpError::HostKeysRestart)
    ));

    store.reload().await.unwrap();
    export_backup(&f.backup, &store, &path, "0.0.0-test")
        .await
        .unwrap();
}

/// The same for a change set: `Ok` with the flag, never an error after the
/// commit; a reload that works leaves the flag off.
#[tokio::test(flavor = "multi_thread")]
async fn change_set_reload_failure_is_a_summary_and_fails_closed() {
    let f = empty_fixture().await;
    seed(&f, &build("C", 1, 1, 1)).await;
    let old = blob("ssh-ed25519", 1);
    let dead = store_that_cannot_reload(&f, "old.example.invalid", &old).await;
    let cs = ChangeSet {
        host_keys: vec![Change::Upsert(row("new.example.invalid", &old))],
        ..Default::default()
    };

    let summary = apply_changes(&f.backup, &dead, &cs).await.unwrap();
    assert!(summary.host_keys_reload_failed);
    assert!(dead.entries().is_empty());

    let ok = apply_changes(&f.backup, &f.host_keys, &cs).await.unwrap();
    assert!(!ok.host_keys_reload_failed);
}

/// The base of a change set is what the transaction reads, not the running
/// store: a store that is behind the database must not write its stale keys
/// back over the ones another writer committed.
#[tokio::test(flavor = "multi_thread")]
async fn change_set_builds_on_the_keys_of_its_transaction() {
    let f = empty_fixture().await;
    seed(&f, &build("O", 1, 1, 1)).await;
    // Another writer (an import) replaces the keys; the running store is not
    // reloaded.
    let newer = build("N", 1, 1, 1);
    f.backup
        .apply_import(&ImportPlan {
            data: newer.to_database(),
            archive_folder: None,
            now: chrono::Utc::now().to_rfc3339(),
            host_keys: super::import::host_key_records(&newer.host_keys).unwrap(),
        })
        .await
        .unwrap();
    assert_eq!(f.host_keys.entries()[0].0, "O.example.invalid");

    let extra = row("extra.example.invalid", &blob("ssh-ed25519", 5));
    let cs = ChangeSet {
        host_keys: vec![Change::Upsert(extra)],
        ..Default::default()
    };
    apply_changes(&f.backup, &f.host_keys, &cs).await.unwrap();

    let stored: Vec<String> = host_keys_of(&f.db)
        .await
        .entries()
        .into_iter()
        .map(|e| e.0)
        .collect();
    assert_eq!(stored, ["N.example.invalid", "extra.example.invalid"]);
    assert_eq!(f.host_keys.entries().len(), 2, "the store follows");
}

/// Host-key changes merge per algorithm: an upsert replaces the key of its
/// algorithm only, a note-only change set leaves every row alone.
#[tokio::test(flavor = "multi_thread")]
async fn change_set_merges_host_keys_per_algorithm() {
    let f = empty_fixture().await;
    let mut snap = build("C", 1, 1, 1);
    let ed = blob("ssh-ed25519", 1);
    let rsa = blob("ssh-rsa", 2);
    snap.host_keys = vec![
        row("h.example.invalid", &ed),
        row("h.example.invalid", &rsa),
    ];
    seed(&f, &snap).await;
    assert_eq!(f.host_keys.entries().len(), 2);

    // An unrelated change set keeps both rows.
    let note_only = ChangeSet {
        groups: vec![Change::Upsert(snap_group(&state(&f).await))],
        ..Default::default()
    };
    apply_changes(&f.backup, &f.host_keys, &note_only)
        .await
        .unwrap();
    assert_eq!(host_keys_of(&f.db).await.entries().len(), 2);

    // A new ed25519 key replaces the old ed25519 key and keeps the RSA key.
    let ed2 = blob("ssh-ed25519", 3);
    let cs = ChangeSet {
        host_keys: vec![Change::Upsert(row("h.example.invalid", &ed2))],
        ..Default::default()
    };
    apply_changes(&f.backup, &f.host_keys, &cs).await.unwrap();
    let entries = host_keys_of(&f.db).await.entries();
    assert_eq!(entries.len(), 2);
    assert!(entries.iter().any(|e| e.2 == ed2));
    assert!(entries.iter().any(|e| e.2 == rsa));
    assert!(!entries.iter().any(|e| e.2 == ed));

    // A delete removes every algorithm of the host.
    let del = ChangeSet {
        host_keys: vec![Change::Delete(("h.example.invalid".into(), 22))],
        ..Default::default()
    };
    apply_changes(&f.backup, &f.host_keys, &del).await.unwrap();
    assert!(host_keys_of(&f.db).await.entries().is_empty());
}

fn snap_group(s: &Snapshot) -> GroupRow {
    let mut g = s.groups[0].clone();
    g.name = "renamed".into();
    g
}

/// Starting an import reads the local data, host keys included: while the
/// store cannot show them, the start is refused (a preview, and an import into
/// empty local data), not run on a map that lacks them.
#[tokio::test(flavor = "multi_thread")]
async fn start_import_is_refused_while_the_store_needs_a_restart() {
    let a = empty_fixture().await;
    seed(&a, &build("A", 1, 1, 1)).await;
    let code = BackupKey::create_with_code(&a.backup).await.unwrap();
    let file = export_to(&a, "a.sshbackup").await;

    let b = empty_fixture().await;
    let old = blob("ssh-ed25519", 4);
    let degraded = degraded_store(&b, &old).await;
    let safety = b.dir.path().join("safety");
    let mut c = ctx(&b, &safety);
    c.host_keys = &degraded;

    let err = start_import(&c, &file, code_secret(&code))
        .await
        .expect_err("empty local data is not imported blindly");
    assert!(matches!(err, BackupOpError::HostKeysRestart));
    assert_eq!(
        state(&b).await.counts(),
        state(&empty_fixture().await).await.counts()
    );
}

/// Closes the sessions by making the host-key store lose its keys, as a
/// failed reload would while the import runs.
struct DegradeOnClose<'a>(&'a DatabaseHostKeyStore, &'a Fixture);

#[async_trait::async_trait]
impl OpenSessions for DegradeOnClose<'_> {
    fn affected(&self) -> usize {
        0
    }
    async fn close_affected(&self) {
        self.1
            .db
            .security_store(tokio::runtime::Handle::current())
            .break_host_key_reads_for_tests()
            .await;
        assert!(self.0.reload().await.is_err());
    }
}

/// The transaction compares the local data with the safety backup, host keys
/// included: when the store needs a restart by then it cannot show them, which
/// counts as changed and nothing is replaced.
#[tokio::test(flavor = "multi_thread")]
async fn confirmed_import_is_refused_when_the_store_needs_a_restart_meanwhile() {
    let a = empty_fixture().await;
    seed(&a, &build("A", 2, 2, 2)).await;
    let code = BackupKey::create_with_code(&a.backup).await.unwrap();
    let file = export_to(&a, "a.sshbackup").await;

    // No host keys locally: an empty map equals the safety backup's, so only
    // the restart refusal can fail the comparison.
    let b = empty_fixture().await;
    let mut local = build("B", 1, 1, 1);
    local.host_keys.clear();
    seed(&b, &local).await;
    BackupKey::create_with_code(&b.backup).await.unwrap();
    let before = state(&b).await.counts();
    let safety = b.dir.path().join("safety");
    let sessions = DegradeOnClose(&b.host_keys, &b);
    let mut c = ctx(&b, &safety);
    c.sessions = &sessions;

    let p = pending(start_import(&c, &file, code_secret(&code)).await.unwrap());
    let err = p
        .confirm(&c)
        .await
        .expect_err("the precondition cannot compare the host keys");
    assert!(matches!(err, BackupOpError::Conflict), "{err:?}");
    b.db.security_store(tokio::runtime::Handle::current())
        .restore_host_key_reads_for_tests()
        .await;
    b.host_keys.reload().await.unwrap();
    assert_eq!(state(&b).await.counts(), before, "local data unchanged");
}
