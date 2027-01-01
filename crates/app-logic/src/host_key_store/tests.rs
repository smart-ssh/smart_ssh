use super::*;

/// Baut einen SSH-Wire-Format-artigen Key (RFC 4253, Abschnitt 6.6:
/// längenpräfigierter Algorithmus-Name, gefolgt vom Rest des Keys) —
/// die vorherigen Tests nutzten frei erfundene Byte-Strings ohne dieses
/// Präfix, was `key_algorithm` zuverlässig scheitern ließ und dadurch
/// jeden Test-Key in denselben `UNPARSEABLE_ALGORITHM_SENTINEL`-Eimer
/// fallen ließ — für Tests, die gezielt UNTERSCHIEDLICHE Algorithmen
/// desselben Hosts prüfen wollen, reicht das nicht mehr.
fn fake_key(algorithm: &str, distinguishing_suffix: &str) -> Vec<u8> {
    let algo_bytes = algorithm.as_bytes();
    let mut key = (algo_bytes.len() as u32).to_be_bytes().to_vec();
    key.extend_from_slice(algo_bytes);
    key.extend_from_slice(distinguishing_suffix.as_bytes());
    key
}

#[tokio::test(flavor = "multi_thread")]
async fn test_offered_key_type_reports_algorithm_or_none() {
    assert_eq!(
        offered_key_type(&fake_key("ssh-ed25519", "x")).as_deref(),
        Some("ssh-ed25519")
    );
    assert_eq!(
        offered_key_type(&fake_key("ecdsa-sha2-nistp256", "x")).as_deref(),
        Some("ecdsa-sha2-nistp256")
    );
    assert_eq!(offered_key_type(b"raw-key-bytes"), None);
    assert_eq!(offered_key_type(&[]), None);
    assert_eq!(offered_key_type(&fake_key("", "x")), None);
    assert_eq!(offered_key_type(&fake_key("bad\nname", "x")), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn test_unknown_host_yields_unknown_decision() {
    let dir = tempfile::tempdir().unwrap();
    let store = crate::test_support::database_host_keys(dir.path()).await;

    let decision = store.check("example.invalid", 22, b"raw-key-bytes");

    assert!(matches!(decision, HostKeyDecision::Unknown { .. }));
}

#[tokio::test(flavor = "multi_thread")]
async fn test_trusted_host_yields_trusted_decision_for_same_key() {
    let dir = tempfile::tempdir().unwrap();
    let store = crate::test_support::database_host_keys(dir.path()).await;

    store
        .trust("example.invalid", 22, b"raw-key-bytes")
        .unwrap();
    let decision = store.check("example.invalid", 22, b"raw-key-bytes");

    assert_eq!(decision, HostKeyDecision::Trusted);
}

#[tokio::test(flavor = "multi_thread")]
async fn test_multiple_algorithms_per_host_coexist() {
    let dir = tempfile::tempdir().unwrap();
    let store = crate::test_support::database_host_keys(dir.path()).await;
    let ed25519_key = fake_key("ssh-ed25519", "aaa");
    let rsa_key = fake_key("ssh-rsa", "bbb");

    store.trust("example.invalid", 22, &ed25519_key).unwrap();
    store.trust("example.invalid", 22, &rsa_key).unwrap();

    assert_eq!(
        store.check("example.invalid", 22, &ed25519_key),
        HostKeyDecision::Trusted
    );
    assert_eq!(
        store.check("example.invalid", 22, &rsa_key),
        HostKeyDecision::Trusted
    );
}

/// A known host offering a key of an algorithm that is not stored for it
/// is a changed key, not a first contact (Spec 0005, 6.1); the expected
/// side names every stored key.
#[tokio::test(flavor = "multi_thread")]
async fn test_new_algorithm_for_known_host_is_mismatch_not_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let store = crate::test_support::database_host_keys(dir.path()).await;
    let rsa_key = fake_key("ssh-rsa", "bbb");
    let ecdsa_key = fake_key("ecdsa-sha2-nistp256", "ccc");
    store.trust("example.invalid", 22, &rsa_key).unwrap();
    store.trust("example.invalid", 22, &ecdsa_key).unwrap();

    let ed25519_key = fake_key("ssh-ed25519", "aaa");
    let decision = store.check("example.invalid", 22, &ed25519_key);

    assert_eq!(
        decision,
        HostKeyDecision::Mismatch {
            expected_fingerprint: format!("{}, {}", fingerprint(&ecdsa_key), fingerprint(&rsa_key)),
            actual_fingerprint: fingerprint(&ed25519_key),
        }
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn test_trusted_keys_of_other_types_only_when_no_key_of_the_offered_type() {
    let dir = tempfile::tempdir().unwrap();
    let store = crate::test_support::database_host_keys(dir.path()).await;
    let rsa_key = fake_key("ssh-rsa", "bbb");
    store.trust("example.invalid", 22, &rsa_key).unwrap();

    let other = trusted_keys_of_other_types(
        &store,
        "example.invalid",
        22,
        &fake_key("ssh-ed25519", "aaa"),
    );
    assert_eq!(
        other,
        vec![StoredHostKeyInfo {
            algorithm: "ssh-rsa".to_string(),
            fingerprint: fingerprint(&rsa_key),
        }]
    );
    assert!(trusted_keys_of_other_types(
        &store,
        "example.invalid",
        22,
        &fake_key("ssh-rsa", "zzz")
    )
    .is_empty());
    assert!(trusted_keys_of_other_types(
        &store,
        "unseen.invalid",
        22,
        &fake_key("ssh-ed25519", "aaa")
    )
    .is_empty());
}

/// Keys of another host or another port do not make a host known.
#[tokio::test(flavor = "multi_thread")]
async fn test_key_of_other_host_or_port_keeps_first_contact_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let store = crate::test_support::database_host_keys(dir.path()).await;
    store
        .trust("example.invalid", 22, &fake_key("ssh-rsa", "bbb"))
        .unwrap();
    let ed25519_key = fake_key("ssh-ed25519", "aaa");

    assert!(matches!(
        store.check("example.invalid", 2222, &ed25519_key),
        HostKeyDecision::Unknown { .. }
    ));
    assert!(matches!(
        store.check("other.invalid", 22, &ed25519_key),
        HostKeyDecision::Unknown { .. }
    ));
}

/// Trusting the key of the new algorithm (the explicit path from the
/// changed-key prompt) adds it next to the existing one.
#[tokio::test(flavor = "multi_thread")]
async fn test_trusting_key_of_new_algorithm_keeps_the_known_one() {
    let dir = tempfile::tempdir().unwrap();
    let store = crate::test_support::database_host_keys(dir.path()).await;
    let rsa_key = fake_key("ssh-rsa", "bbb");
    let ed25519_key = fake_key("ssh-ed25519", "aaa");
    store.trust("example.invalid", 22, &rsa_key).unwrap();

    store.trust("example.invalid", 22, &ed25519_key).unwrap();

    assert_eq!(
        store.check("example.invalid", 22, &ed25519_key),
        HostKeyDecision::Trusted
    );
    assert_eq!(
        store.check("example.invalid", 22, &rsa_key),
        HostKeyDecision::Trusted
    );
}

/// **Der eigentliche Fix des unabhängigen Review-Passes** (Spec 0005):
/// bestätigt der Nutzer einen `Mismatch` ("trotzdem vertrauen"), muss
/// der ALTE Key danach nicht mehr vertraut sein. Vorher blieb er als
/// zusätzlicher Eintrag neben dem neuen bestehen — ein Angreifer mit
/// dem alten (z. B. geleakten, gerade deshalb rotierten) Key konnte
/// dadurch nach der Rotation weiterhin unbemerkt MITMen, ganz ohne
/// erneuten Dialog.
#[tokio::test(flavor = "multi_thread")]
async fn test_trusting_a_mismatched_key_replaces_the_old_one_not_appends() {
    let dir = tempfile::tempdir().unwrap();
    let store = crate::test_support::database_host_keys(dir.path()).await;
    let old_key = fake_key("ssh-ed25519", "old");
    let new_key = fake_key("ssh-ed25519", "new");

    store.trust("example.invalid", 22, &old_key).unwrap();
    assert!(matches!(
        store.check("example.invalid", 22, &new_key),
        HostKeyDecision::Mismatch { .. }
    ));

    // Nutzer bestätigt trotz Mismatch-Warnung ("Trust anyway").
    store.trust("example.invalid", 22, &new_key).unwrap();

    assert_eq!(
        store.check("example.invalid", 22, &new_key),
        HostKeyDecision::Trusted
    );
    // Der ALTE Key darf danach nicht mehr vertraut sein.
    assert!(
        matches!(
            store.check("example.invalid", 22, &old_key),
            HostKeyDecision::Mismatch { .. }
        ),
        "der alte Key darf nach dem Vertrauen des neuen nicht mehr als Trusted gelten"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn test_changed_key_yields_mismatch_decision() {
    let dir = tempfile::tempdir().unwrap();
    let store = crate::test_support::database_host_keys(dir.path()).await;

    store.trust("example.invalid", 22, b"old-key").unwrap();
    let decision = store.check("example.invalid", 22, b"new-key");

    assert!(matches!(decision, HostKeyDecision::Mismatch { .. }));
}

#[tokio::test(flavor = "multi_thread")]
async fn test_stored_keys_lists_one_entry_per_algorithm_matching_check_fingerprint() {
    let dir = tempfile::tempdir().unwrap();
    let store = crate::test_support::database_host_keys(dir.path()).await;
    let ed = fake_key("ssh-ed25519", "aaa");
    let rsa = fake_key("ssh-rsa", "bbb");
    store.trust("example.invalid", 22, &ed).unwrap();
    store.trust("example.invalid", 22, &rsa).unwrap();
    store
        .trust("other.invalid", 22, &fake_key("ssh-rsa", "ccc"))
        .unwrap();

    let listed = store.stored_keys("example.invalid", 22);

    assert_eq!(listed.len(), 2);
    for (algo, key) in [("ssh-ed25519", &ed), ("ssh-rsa", &rsa)] {
        let entry = listed.iter().find(|e| e.algorithm == algo).unwrap();
        // `check` of a differing key of the same algorithm reports the
        // stored key's fingerprint as expected.
        let other = fake_key(algo, "zzz");
        match store.check("example.invalid", 22, &other) {
            HostKeyDecision::Mismatch {
                expected_fingerprint,
                ..
            } => assert_eq!(entry.fingerprint, expected_fingerprint),
            d => panic!("unexpected {d:?}"),
        }
        assert_eq!(entry.fingerprint, fingerprint(key));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn test_stored_keys_unknown_host_or_port_is_empty() {
    let dir = tempfile::tempdir().unwrap();
    let store = crate::test_support::database_host_keys(dir.path()).await;
    store
        .trust("example.invalid", 22, &fake_key("ssh-ed25519", "a"))
        .unwrap();

    assert!(store.stored_keys("nope.invalid", 22).is_empty());
    assert!(store.stored_keys("example.invalid", 2222).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn test_stored_keys_unparseable_algorithm_gets_neutral_label() {
    let dir = tempfile::tempdir().unwrap();
    let store = crate::test_support::database_host_keys(dir.path()).await;
    store
        .trust("example.invalid", 22, b"raw-key-bytes")
        .unwrap();

    let listed = store.stored_keys("example.invalid", 22);

    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].algorithm, "unknown");
    assert!(!listed[0].algorithm.contains("__"));
}

#[tokio::test(flavor = "multi_thread")]
async fn test_stored_keys_does_not_change_trust_state() {
    let dir = tempfile::tempdir().unwrap();
    let store = crate::test_support::database_host_keys(dir.path()).await;
    let key = fake_key("ssh-ed25519", "a");
    store.trust("example.invalid", 22, &key).unwrap();
    let before = store.entries();

    let _ = store.stored_keys("example.invalid", 22);
    let _ = store.stored_keys("unseen.invalid", 22);

    assert_eq!(store.entries(), before);
    assert_eq!(
        store.check("example.invalid", 22, &key),
        HostKeyDecision::Trusted
    );
    assert!(matches!(
        store.check("unseen.invalid", 22, &key),
        HostKeyDecision::Unknown { .. }
    ));
}
