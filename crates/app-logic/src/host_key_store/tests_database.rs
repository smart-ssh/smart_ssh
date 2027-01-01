use super::*;
use persistence_sqlite::SqliteProfileStore;
use ssh_manager_core::ssh::TrustOutcome;

fn fake_key(algorithm: &str, suffix: &str) -> Vec<u8> {
    let mut key = (algorithm.len() as u32).to_be_bytes().to_vec();
    key.extend_from_slice(algorithm.as_bytes());
    key.extend_from_slice(suffix.as_bytes());
    key
}

async fn security_store(dir: &Path) -> SqliteSecurityStore {
    SqliteProfileStore::connect_plaintext(&dir.join("db.sqlite"))
        .await
        .unwrap()
        .security_store(tokio::runtime::Handle::current())
}

fn write_legacy(path: &Path, entries: &[(&str, u16, &[u8])]) {
    let json: Vec<serde_json::Value> = entries
        .iter()
        .map(|(h, p, k)| {
            let hex: String = k.iter().map(|b| format!("{b:02x}")).collect();
            serde_json::json!({"host": h, "port": p, "raw_key": hex})
        })
        .collect();
    std::fs::write(path, serde_json::to_string(&json).unwrap()).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn test_trust_persists_across_store_reload() {
    let dir = tempfile::tempdir().unwrap();
    let db = security_store(dir.path()).await;
    let store = DatabaseHostKeyStore::load(db.clone()).await.unwrap();
    store
        .trust("example.invalid", 22, b"raw-key-bytes")
        .unwrap();
    drop(store);

    let reloaded = DatabaseHostKeyStore::load(db).await.unwrap();

    assert_eq!(
        reloaded.check("example.invalid", 22, b"raw-key-bytes"),
        HostKeyDecision::Trusted
    );
}

/// A12.1: the file is moved into the database, same fingerprints, the file
/// is gone and the marker is set; a later file does not make a host trusted.
#[tokio::test(flavor = "multi_thread")]
async fn test_1719_host_keys_file_moves_into_database_and_later_file_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("host_keys.json");
    let ed = fake_key("ssh-ed25519", "aaa");
    let rsa = fake_key("ssh-rsa", "bbb");
    write_legacy(&path, &[("a.invalid", 22, &ed), ("b.invalid", 2222, &rsa)]);
    let db = security_store(dir.path()).await;

    migrate_legacy_host_keys(&db, &path).await.unwrap();

    assert!(!path.exists());
    assert!(db.migration_state().await.unwrap().host_keys_done);
    let store = DatabaseHostKeyStore::load(db.clone()).await.unwrap();
    assert_eq!(store.check("a.invalid", 22, &ed), HostKeyDecision::Trusted);
    assert_eq!(
        store.stored_keys("b.invalid", 2222)[0].fingerprint,
        fingerprint(&rsa)
    );

    // A file written afterwards (e.g. by someone without the database key).
    let extra = fake_key("ssh-ed25519", "evil");
    write_legacy(&path, &[("evil.invalid", 22, &extra)]);
    migrate_legacy_host_keys(&db, &path).await.unwrap();
    assert!(!path.exists(), "the stale file is removed");
    let store = DatabaseHostKeyStore::load(db).await.unwrap();
    assert!(matches!(
        store.check("evil.invalid", 22, &extra),
        HostKeyDecision::Unknown { .. }
    ));
}

/// A12.1: a failing database write leaves the file unchanged and sets no marker.
#[tokio::test(flavor = "multi_thread")]
async fn test_1719_failed_host_key_migration_leaves_file_and_marker_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("host_keys.json");
    write_legacy(&path, &[("a.invalid", 22, &fake_key("ssh-ed25519", "a"))]);
    let before = std::fs::read(&path).unwrap();
    let db = security_store(dir.path()).await;
    // Fails at the write, after the state read succeeded.
    db.fail_inserts_into("known_host_keys").await.unwrap();

    assert!(migrate_legacy_host_keys(&db, &path).await.is_err());

    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert!(!db.migration_state().await.unwrap().host_keys_done);
    assert!(db.host_keys().await.unwrap().is_empty());
}

#[test]
fn test_2035_hex_decoder_rejects_malformed_input_without_panicking() {
    assert_eq!(hex_bytes::decode_hex("00ff1A").unwrap(), vec![0, 255, 26]);
    assert!(hex_bytes::decode_hex("abc").is_err());
    assert!(hex_bytes::decode_hex("zz").is_err());
    assert!(hex_bytes::decode_hex("é").is_err());
    assert!(hex_bytes::decode_hex("aé").is_err());
    assert!(hex_bytes::decode_hex("+1").is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn test_2035_bad_raw_key_leaves_move_pending() {
    for bad in ["abc", "aé", "zz"] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("host_keys.json");
        let json = serde_json::json!([{"host": "a.invalid", "port": 22, "raw_key": bad}]);
        std::fs::write(&path, json.to_string()).unwrap();
        let db = security_store(dir.path()).await;

        assert!(migrate_legacy_host_keys(&db, &path).await.is_err());

        assert!(path.exists());
        assert!(!db.migration_state().await.unwrap().host_keys_done);
    }
}

/// Issue #2157: a legacy path whose existence cannot be determined is not
/// "absent": the move stays pending and the next run imports normally.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn test_2157_inaccessible_legacy_file_leaves_move_pending() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let sub = dir.path().join("legacy");
    std::fs::create_dir(&sub).unwrap();
    let path = sub.join("host_keys.json");
    let key = fake_key("ssh-ed25519", "a");
    write_legacy(&path, &[("a.invalid", 22, &key)]);
    let db = security_store(dir.path()).await;
    std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::exists(&path).is_ok() {
        // Running as root: the permission bits do not apply.
        std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o755)).unwrap();
        return;
    }

    let result = migrate_legacy_host_keys(&db, &path).await;

    std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(matches!(result, Err(HostKeyMoveError::LegacyFile(_))));
    assert!(!db.migration_state().await.unwrap().host_keys_done);
    assert!(db.host_keys().await.unwrap().is_empty());

    migrate_legacy_host_keys(&db, &path).await.unwrap();
    assert!(db.migration_state().await.unwrap().host_keys_done);
    let store = DatabaseHostKeyStore::load(db).await.unwrap();
    assert_eq!(store.check("a.invalid", 22, &key), HostKeyDecision::Trusted);
}

/// Issue #2157, also as root: a parent that is a file makes the metadata
/// lookup fail with a non-"not found" error. Unix only: Windows may report
/// "path not found" there.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn test_2157_unresolvable_legacy_path_leaves_move_pending() {
    let dir = tempfile::tempdir().unwrap();
    let blocker = dir.path().join("blocker");
    std::fs::write(&blocker, b"x").unwrap();
    let path = blocker.join("host_keys.json");
    let db = security_store(dir.path()).await;

    let result = migrate_legacy_host_keys(&db, &path).await;

    assert!(matches!(result, Err(HostKeyMoveError::LegacyFile(_))));
    assert!(!db.migration_state().await.unwrap().host_keys_done);

    // Marker set: an inaccessible path is neither read nor an error.
    db.mark_host_keys_done().await.unwrap();
    migrate_legacy_host_keys(&db, &path).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn test_1719_missing_file_just_sets_the_marker() {
    let dir = tempfile::tempdir().unwrap();
    let db = security_store(dir.path()).await;

    migrate_legacy_host_keys(&db, &dir.path().join("host_keys.json"))
        .await
        .unwrap();

    assert!(db.migration_state().await.unwrap().host_keys_done);
}

/// Spec 0088 A5: a poisoned lock is recovered, not a panic.
#[tokio::test(flavor = "multi_thread")]
async fn test_poisoned_lock_is_recovered_by_entries_and_reload() {
    let dir = tempfile::tempdir().unwrap();
    let db = security_store(dir.path()).await;
    let store = std::sync::Arc::new(DatabaseHostKeyStore::load(db.clone()).await.unwrap());
    store.trust("a.invalid", 22, b"key-a").unwrap();
    let s = store.clone();
    let joined = std::thread::spawn(move || {
        let _guard = s.known.lock().unwrap();
        panic!("poison the host-key lock");
    })
    .join();
    assert!(joined.is_err());
    assert!(store.known.is_poisoned());

    assert_eq!(
        store.entries(),
        vec![("a.invalid".to_string(), 22, b"key-a".to_vec())]
    );
    db.replace_host_keys(&[(
        "b.invalid".to_string(),
        2222,
        "x".to_string(),
        b"key-b".to_vec(),
    )])
    .await
    .unwrap();
    store.reload().await.unwrap();
    assert_eq!(
        store.entries(),
        vec![("b.invalid".to_string(), 2222, b"key-b".to_vec())]
    );
}

/// Issue #2036: a failed reload trusts nothing (fail closed), also after
/// poison recovery; a key the database no longer holds is not trusted.
#[tokio::test(flavor = "multi_thread")]
async fn test_failed_reload_after_poison_recovery_trusts_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let db = security_store(dir.path()).await;
    let store = std::sync::Arc::new(DatabaseHostKeyStore::load(db.clone()).await.unwrap());
    store.trust("a.invalid", 22, b"key-a").unwrap();
    let s = store.clone();
    let _ = std::thread::spawn(move || {
        let _guard = s.known.lock().unwrap();
        panic!("poison the host-key lock");
    })
    .join();
    assert!(store.known.is_poisoned());
    db.close().await;

    assert!(store.reload().await.is_err());

    assert!(store.entries().is_empty());
    assert!(matches!(
        store.check("a.invalid", 22, b"key-a"),
        HostKeyDecision::Mismatch { .. }
    ));
    // Not "unknown": a trust decision would replace the stored key.
    assert!(store.trust("a.invalid", 22, b"key-x").is_err());
}

/// A failed write must not leave the key trusted in memory.
#[tokio::test(flavor = "multi_thread")]
async fn test_1719_failed_trust_write_is_an_error_and_trusts_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let db = security_store(dir.path()).await;
    let store = DatabaseHostKeyStore::load(db.clone()).await.unwrap();
    db.close().await;

    assert!(store.trust("example.invalid", 22, b"k").is_err());

    assert!(matches!(
        store.check("example.invalid", 22, b"k"),
        HostKeyDecision::Unknown { .. }
    ));
}

/// Issue #2557: the shown finding still holds, so the key is stored; a key
/// that is trusted by now counts as stored too.
#[tokio::test(flavor = "multi_thread")]
async fn test_trust_if_unchanged_stores_while_the_shown_finding_holds() {
    let dir = tempfile::tempdir().unwrap();
    let db = security_store(dir.path()).await;
    let store = DatabaseHostKeyStore::load(db.clone()).await.unwrap();
    let (old, new) = (
        fake_key("ssh-ed25519", "old"),
        fake_key("ssh-ed25519", "new"),
    );
    store.trust("h.invalid", 22, &old).unwrap();
    let shown = store.check("h.invalid", 22, &new);

    let outcome = store.trust_if_unchanged("h.invalid", 22, &new, &shown);
    assert_eq!(outcome.unwrap(), TrustOutcome::Stored);
    assert_eq!(db.host_keys().await.unwrap()[0].3, new);
    assert_eq!(store.check("h.invalid", 22, &new), HostKeyDecision::Trusted);

    let again = store.trust_if_unchanged("h.invalid", 22, &new, &shown);
    assert_eq!(again.unwrap(), TrustOutcome::Stored);
}

/// Issue #2557: reading, comparing and writing share one write transaction, so
/// a writer on another connection cannot commit in between (its key would be
/// overwritten unseen). It runs while the compare is in progress and gives up
/// after the database's busy timeout.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_upsert_host_key_if_blocks_other_writers_until_written() {
    let dir = tempfile::tempdir().unwrap();
    let db = security_store(dir.path()).await;
    let other = security_store(dir.path()).await;
    let (ours, theirs) = (
        fake_key("ssh-ed25519", "ours"),
        fake_key("ssh-ed25519", "theirs"),
    );

    let mut between = None;
    let (written, _) = db
        .upsert_host_key_if("h.invalid", 22, "ssh-ed25519", &ours, |_| {
            between = Some(std::thread::scope(|scope| {
                scope
                    .spawn(|| {
                        other.upsert_host_key_blocking("h.invalid", 22, "ssh-ed25519", &theirs)
                    })
                    .join()
                    .unwrap()
            }));
            true
        })
        .await
        .unwrap();

    assert!(written);
    assert!(
        between.expect("the compare ran").is_err(),
        "the other writer committed between compare and write"
    );
    assert_eq!(db.host_keys().await.unwrap()[0].3, ours);
}

/// Issue #2557: every change of the keys the finding rests on refuses the
/// write and leaves the database as it is, also while the map is stale.
#[tokio::test(flavor = "multi_thread")]
async fn test_trust_if_unchanged_refuses_a_changed_finding() {
    let ed = |suffix| fake_key("ssh-ed25519", suffix);
    let rsa = fake_key("ssh-rsa", "rsa");
    let row = |algorithm: &str, key: &[u8]| {
        (
            "h.invalid".to_string(),
            22,
            algorithm.to_string(),
            key.to_vec(),
        )
    };
    // (keys when shown, keys when answered)
    let cases = [
        // first contact, then the host got a key
        (vec![], vec![row("ssh-ed25519", &ed("imported"))]),
        // changed key, replaced by a third one
        (
            vec![row("ssh-ed25519", &ed("old"))],
            vec![row("ssh-ed25519", &ed("imported"))],
        ),
        // changed key, removed: now a first contact
        (vec![row("ssh-ed25519", &ed("old"))], vec![]),
        // only another type stored, then one more of that kind of finding
        (
            vec![row("ssh-rsa", &rsa)],
            vec![row("ssh-ed25519", &ed("imported")), row("ssh-rsa", &rsa)],
        ),
    ];
    for (i, (before, after)) in cases.into_iter().enumerate() {
        let dir = tempfile::tempdir().unwrap();
        let db = security_store(dir.path()).await;
        db.replace_host_keys(&before).await.unwrap();
        let store = DatabaseHostKeyStore::load(db.clone()).await.unwrap();
        let offered = ed("offered");
        let shown = store.check("h.invalid", 22, &offered);
        db.replace_host_keys(&after).await.unwrap();

        let outcome = store
            .trust_if_unchanged("h.invalid", 22, &offered, &shown)
            .unwrap();

        let TrustOutcome::Changed(current) = outcome else {
            panic!("case {i}: stored although the keys changed");
        };
        assert_ne!(current, shown, "case {i}");
        assert_eq!(db.host_keys().await.unwrap(), after, "case {i}");
        // The map took over what the database holds.
        assert_eq!(store.check("h.invalid", 22, &offered), current, "case {i}");
    }
}

/// Issue #2557: what the dialog displayed rebuilds exactly the finding the
/// check had made.
#[tokio::test(flavor = "multi_thread")]
async fn test_shown_decision_matches_the_check() {
    let dir = tempfile::tempdir().unwrap();
    let store = DatabaseHostKeyStore::load(security_store(dir.path()).await)
        .await
        .unwrap();
    let offered = fake_key("ssh-ed25519", "offered");
    let assert_rebuilt = || {
        let decision = store.check("h.invalid", 22, &offered);
        let expected = match &decision {
            HostKeyDecision::Mismatch {
                expected_fingerprint,
                ..
            } => Some(expected_fingerprint.clone()),
            _ => None,
        };
        assert_eq!(shown_decision(&offered, expected), decision);
    };
    assert_rebuilt();
    store
        .trust("h.invalid", 22, &fake_key("ssh-rsa", "rsa"))
        .unwrap();
    assert_rebuilt();
    store
        .trust("h.invalid", 22, &fake_key("ssh-ed25519", "old"))
        .unwrap();
    assert_rebuilt();
}
