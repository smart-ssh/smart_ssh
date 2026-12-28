//! Spec 0109, C1/F7 (#1719): the security settings section of a backup.

use super::tests::*;
use super::*;

async fn sqlx_set_setting(f: &Fixture, key: &str, json: &str) {
    f.db.security_store(tokio::runtime::Handle::current())
        .set_settings(&[(key, serde_json::from_str(json).unwrap())])
        .await
        .unwrap();
}

fn setting(key: &str, value: serde_json::Value) -> SecuritySettingEntry {
    SecuritySettingEntry {
        key: key.into(),
        value,
    }
}

/// Starts an import that changes a security setting into empty local data
/// and confirms it; returns the summary.
async fn confirm_import(
    f: &Fixture,
    safety: &std::path::Path,
    file: &std::path::Path,
    code: &ssh_manager_core::backup::RecoveryCode,
) -> ImportSummary {
    let start = start_import(&ctx(f, safety), file, code_secret(code))
        .await
        .unwrap();
    pending(start).confirm(&ctx(f, safety)).await.unwrap()
}

/// Spec 0109, C1/F7 (#1719): the security settings travel in an optional
/// section; an import replaces the local ones with them.
#[tokio::test(flavor = "multi_thread")]
async fn security_settings_round_trip_through_a_backup() {
    let a = empty_fixture().await;
    let mut snap = build("A", 1, 1, 1);
    snap.security_settings = Some(vec![
        setting("localServerTags", serde_json::json!(["x"])),
        setting("redRiskAlwaysConfirm", serde_json::json!(true)),
    ]);
    seed(&a, &snap).await;
    let code = BackupKey::create_with_code(&a.backup).await.unwrap();
    let file = export_to(&a, "a.sshbackup").await;

    let b = empty_fixture().await;
    sqlx_set_setting(&b, "riskClassifierEnabled", "true").await;
    let safety = b.dir.path().join("safety");
    confirm_import(&b, &safety, &file, &code).await;
    assert_eq!(state(&b).await.security_settings, snap.security_settings);
}

/// Issue #2111: the program per file type is a path on this device. It is not
/// exported, an import leaves it as it is, and a file that carries it is
/// refused.
#[tokio::test(flavor = "multi_thread")]
async fn the_program_per_file_type_stays_out_of_backups_and_imports() {
    let a = empty_fixture().await;
    let mut snap = build("A", 1, 1, 1);
    snap.security_settings = Some(vec![setting(
        "redRiskAlwaysConfirm",
        serde_json::json!(true),
    )]);
    seed(&a, &snap).await;
    sqlx_set_setting(&a, "fileTypeDefaultApps", "{\".conf\": \"/usr/bin/code\"}").await;
    let code = BackupKey::create_with_code(&a.backup).await.unwrap();
    let file = export_to(&a, "a.sshbackup").await;
    assert_eq!(state(&a).await.security_settings, snap.security_settings);

    let b = empty_fixture().await;
    sqlx_set_setting(&b, "fileTypeDefaultApps", "{\".log\": \"/usr/bin/less\"}").await;
    let safety = b.dir.path().join("safety");
    confirm_import(&b, &safety, &file, &code).await;
    let kept =
        b.db.security_store(tokio::runtime::Handle::current())
            .get_setting("fileTypeDefaultApps")
            .await
            .unwrap();
    assert_eq!(kept, Some(serde_json::json!({".log": "/usr/bin/less"})));

    let planted = Snapshot {
        security_settings: Some(vec![setting(
            "fileTypeDefaultApps",
            serde_json::json!({".conf": "/tmp/evil"}),
        )]),
        ..Default::default()
    };
    assert!(validate::validate(&planted).is_err());
}

/// An older backup without the section leaves the local settings alone, and
/// a file with the section is still read by `from_sections` without it.
#[tokio::test(flavor = "multi_thread")]
async fn a_backup_without_security_settings_keeps_the_local_ones() {
    let a = empty_fixture().await;
    let mut snap = build("A", 1, 1, 1);
    snap.security_settings = None;
    let sections = snap.to_sections().unwrap();
    assert!(sections.iter().all(|s| s.kind != 9));
    assert_eq!(Snapshot::from_sections(&sections).unwrap(), snap);

    seed(&a, &snap).await;
    sqlx_set_setting(&a, "riskClassifierEnabled", "true").await;
    let code = BackupKey::create_with_code(&a.backup).await.unwrap();
    let file = write_file(&a, &snap, "old.sshbackup").await;
    let safety = a.dir.path().join("safety");
    let start = start_import(&ctx(&a, &safety), &file, code_secret(&code))
        .await
        .unwrap();
    if let ImportStart::NeedsConfirmation(p) = start {
        p.confirm(&ctx(&a, &safety)).await.unwrap();
    }
    assert_eq!(
        state(&a).await.security_settings,
        Some(vec![setting(
            "riskClassifierEnabled",
            serde_json::json!(true)
        )])
    );
}

/// A self-written file must read back: a second opinion switched off without
/// a provider stores `null` as the provider id.
#[tokio::test(flavor = "multi_thread")]
async fn a_null_provider_id_round_trips_through_a_backup() {
    let a = empty_fixture().await;
    let mut snap = build("A", 1, 1, 1);
    snap.security_settings = Some(vec![
        setting("riskClassifierEnabled", serde_json::json!(false)),
        setting("riskClassifierProviderId", serde_json::Value::Null),
    ]);
    seed(&a, &snap).await;
    let code = BackupKey::create_with_code(&a.backup).await.unwrap();
    let file = export_to(&a, "a.sshbackup").await;

    let b = empty_fixture().await;
    let safety = b.dir.path().join("safety");
    confirm_import(&b, &safety, &file, &code).await;
    assert_eq!(state(&b).await.security_settings, snap.security_settings);
}

/// While the move out of `settings.json` is pending the export leaves the
/// section out; an empty section would wipe the tags and the allow list of
/// the device that imports it.
#[tokio::test(flavor = "multi_thread")]
async fn export_leaves_the_security_settings_out_while_the_move_is_pending() {
    let a = empty_fixture().await;
    a.db.security_store(tokio::runtime::Handle::current())
        .reset_settings_move()
        .await
        .unwrap();
    let snapshot = Snapshot::read(&a.backup, &a.host_keys).await.unwrap();
    assert_eq!(snapshot.security_settings, None);
    assert!(snapshot.to_sections().unwrap().iter().all(|s| s.kind != 9));
}

/// A stored value of the wrong shape keeps the whole section out of the
/// export: an import replaces the section wholesale, so leaving out only that
/// entry would delete a value (e.g. tags) that still applies locally.
#[tokio::test(flavor = "multi_thread")]
async fn export_leaves_out_the_section_when_a_stored_setting_is_invalid() {
    let a = empty_fixture().await;
    sqlx_set_setting(&a, "localServerTags", "[\"prod\", 1]").await;
    sqlx_set_setting(&a, "riskClassifierEnabled", "true").await;
    let snapshot = Snapshot::read(&a.backup, &a.host_keys).await.unwrap();
    assert_eq!(snapshot.security_settings, None);
    assert!(validate::validate(&snapshot).is_ok());
}

/// Tags that the app saves are within the limit of the backup import (one
/// limit for the writer, the move and the backup).
#[test]
fn the_tag_limit_is_the_one_the_app_saves_with() {
    use crate::security_settings::is_valid_setting;
    let at_limit = serde_json::json!(["a".repeat(1024)]);
    let over = serde_json::json!(["a".repeat(1025)]);
    assert!(is_valid_setting("localServerTags", &at_limit));
    assert!(!is_valid_setting("localServerTags", &over));
}

/// U2/U6: unknown keys, the MCP token, wrong value types and duplicates reject
/// the whole file.
#[test]
fn invalid_security_settings_are_rejected() {
    let cases = [
        vec![setting("somethingElse", serde_json::json!(true))],
        vec![setting("mcpServerToken", serde_json::json!("t"))],
        vec![setting("mcpServerUnknown", serde_json::json!(true))],
        vec![setting("redRiskAlwaysConfirm", serde_json::json!("no"))],
        vec![setting("localServerTags", serde_json::json!([1]))],
        vec![setting("elevatedIdleTimeoutMinutes", serde_json::json!(-1))],
        vec![
            setting("redRiskAlwaysConfirm", serde_json::json!(true)),
            setting("redRiskAlwaysConfirm", serde_json::json!(false)),
        ],
    ];
    for settings in cases {
        let snap = Snapshot {
            security_settings: Some(settings.clone()),
            ..Default::default()
        };
        assert!(
            validate::validate(&snap).is_err(),
            "{settings:?} must be rejected"
        );
    }
    let ok = Snapshot {
        security_settings: Some(vec![setting("mcpServerEnabled", serde_json::json!(false))]),
        ..Default::default()
    };
    validate::validate(&ok).unwrap();
}

/// #2033: a backup that only changes security settings, imported into empty
/// local data, waits for a confirmation, lists the change (relaxations
/// marked, compared with the stored value) and writes no safety backup.
#[tokio::test(flavor = "multi_thread")]
async fn security_changes_into_empty_data_need_a_confirmation_and_are_listed() {
    let a = empty_fixture().await;
    let mut snap = build("A", 1, 1, 1);
    snap.security_settings = Some(vec![
        setting("elevatedIdleTimeoutMinutes", serde_json::json!(5)),
        setting("mcpServerEnabled", serde_json::json!(true)),
        setting("redRiskAlwaysConfirm", serde_json::json!(false)),
    ]);
    seed(&a, &snap).await;
    let code = BackupKey::create_with_code(&a.backup).await.unwrap();
    let file = export_to(&a, "a.sshbackup").await;

    let b = empty_fixture().await;
    sqlx_set_setting(&b, "elevatedIdleTimeoutMinutes", "5").await;
    let safety = b.dir.path().join("safety");
    let p = pending(
        start_import(&ctx(&b, &safety), &file, code_secret(&code))
            .await
            .unwrap(),
    );
    // Nothing changed before the confirmation.
    assert_eq!(
        state(&b).await.security_settings,
        Some(vec![setting(
            "elevatedIdleTimeoutMinutes",
            serde_json::json!(5)
        )])
    );
    let preview = p.preview();
    assert!(!preview.needs_safety_backup);
    let listed: Vec<_> = preview
        .security_changes
        .iter()
        .map(|c| (c.key.as_str(), c.relaxing, c.value.clone()))
        .collect();
    // The idle timeout equals the stored value: not listed.
    assert_eq!(
        listed,
        [
            ("mcpServerEnabled", true, ChangeValue::Bool(true)),
            ("redRiskAlwaysConfirm", true, ChangeValue::Bool(false)),
        ]
    );
    let summary = p.confirm(&ctx(&b, &safety)).await.unwrap();
    assert_eq!(summary.safety_backup, None);
    assert!(!safety.exists());
    assert_eq!(state(&b).await.security_settings, snap.security_settings);
}

/// #2033: with the same settings locally and in the file, or without the
/// section, an import into empty data still runs at once (I2).
#[tokio::test(flavor = "multi_thread")]
async fn unchanged_or_absent_security_settings_import_into_empty_data_at_once() {
    let a = empty_fixture().await;
    let mut snap = build("A", 1, 1, 1);
    snap.security_settings = Some(vec![setting("mcpServerEnabled", serde_json::json!(true))]);
    seed(&a, &snap).await;
    let code = BackupKey::create_with_code(&a.backup).await.unwrap();
    let same = export_to(&a, "same.sshbackup").await;
    let mut without = snap.clone();
    without.security_settings = None;
    let none = write_file(&a, &without, "none.sshbackup").await;

    for (file, local) in [(&same, Some("true")), (&none, None)] {
        let b = empty_fixture().await;
        if let Some(v) = local {
            sqlx_set_setting(&b, "mcpServerEnabled", v).await;
        }
        let safety = b.dir.path().join("safety");
        let start = start_import(&ctx(&b, &safety), file, code_secret(&code))
            .await
            .unwrap();
        assert!(matches!(start, ImportStart::Imported(_)));
    }
}

/// A security change waits for the confirmation; the file `a` carries it.
async fn a_file_with_a_security_change() -> (
    Fixture,
    std::path::PathBuf,
    ssh_manager_core::backup::RecoveryCode,
    Snapshot,
) {
    let a = empty_fixture().await;
    let mut snap = build("A", 1, 1, 1);
    snap.security_settings = Some(vec![setting("mcpServerEnabled", serde_json::json!(true))]);
    seed(&a, &snap).await;
    let code = BackupKey::create_with_code(&a.backup).await.unwrap();
    let file = export_to(&a, "a.sshbackup").await;
    (a, file, code, snap)
}

/// #2033, review: whether the previous data is saved (and the backup key
/// needed) is decided at confirmation from the data then, not from the preview.
#[tokio::test(flavor = "multi_thread")]
async fn data_that_appeared_after_the_preview_is_saved_and_needs_the_backup_key() {
    let (_a, file, code, _) = a_file_with_a_security_change().await;
    let b = empty_fixture().await;
    let safety = b.dir.path().join("safety");
    let p = pending(
        start_import(&ctx(&b, &safety), &file, code_secret(&code))
            .await
            .unwrap(),
    );
    assert!(!p.preview().needs_safety_backup);
    assert!(!p.needs_safety_backup_now(&ctx(&b, &safety)).await.unwrap());
    // Local data arrives between the preview and the confirmation.
    let local = build("L", 2, 1, 1);
    seed(&b, &local).await;
    assert!(p.needs_safety_backup_now(&ctx(&b, &safety)).await.unwrap());
    // No backup key on this device: the import ends without changing anything.
    let err = p.confirm(&ctx(&b, &safety)).await.unwrap_err();
    assert!(matches!(err, BackupOpError::KeyRequired), "{err:?}");
    assert_eq!(state(&b).await.servers, {
        let mut s = local.servers.clone();
        s.sort_by_key(|x| x.id);
        s
    });
}

/// Same race with a backup key: the previous data is saved first.
#[tokio::test(flavor = "multi_thread")]
async fn data_that_appeared_after_the_preview_gets_a_safety_backup() {
    let (_a, file, code, _) = a_file_with_a_security_change().await;
    let b = empty_fixture().await;
    let safety = b.dir.path().join("safety");
    let p = pending(
        start_import(&ctx(&b, &safety), &file, code_secret(&code))
            .await
            .unwrap(),
    );
    seed(&b, &build("L", 2, 1, 1)).await;
    BackupKey::create_with_code(&b.backup).await.unwrap();
    let summary = p.confirm(&ctx(&b, &safety)).await.unwrap();
    assert!(summary.safety_backup.is_some());
}

/// #2033, review: when the local section cannot be read (a stored value of
/// the wrong shape), nothing can be compared. The import never runs directly
/// and lists every key it changes *or removes* as weaker, local ones included.
#[tokio::test(flavor = "multi_thread")]
async fn an_unreadable_local_section_lists_every_changed_or_removed_key() {
    let (_a, file, code, _) = a_file_with_a_security_change().await;
    let b = empty_fixture().await;
    sqlx_set_setting(&b, "redRiskAlwaysConfirm", "\"yes\"").await;
    sqlx_set_setting(&b, "localServerTags", "[\"prod\"]").await;
    sqlx_set_setting(&b, "mcpServerEnabled", "false").await;
    let safety = b.dir.path().join("safety");
    let p = pending(
        start_import(&ctx(&b, &safety), &file, code_secret(&code))
            .await
            .unwrap(),
    );
    assert!(p.preview().security_local_unreadable);
    let listed: Vec<_> = p
        .preview()
        .security_changes
        .iter()
        .map(|c| (c.key.as_str(), c.relaxing, c.value.clone()))
        .collect();
    assert_eq!(
        listed,
        [
            ("localServerTags", true, ChangeValue::Removed),
            ("mcpServerEnabled", true, ChangeValue::Bool(true)),
            ("redRiskAlwaysConfirm", true, ChangeValue::Removed),
        ]
    );
}

/// With a readable local section the preview says so and marks only real
/// relaxations.
#[tokio::test(flavor = "multi_thread")]
async fn a_readable_local_section_is_not_reported_as_unreadable() {
    let (_a, file, code, _) = a_file_with_a_security_change().await;
    let b = empty_fixture().await;
    sqlx_set_setting(&b, "mcpServerEnabled", "false").await;
    let safety = b.dir.path().join("safety");
    let p = pending(
        start_import(&ctx(&b, &safety), &file, code_secret(&code))
            .await
            .unwrap(),
    );
    assert!(!p.preview().security_local_unreadable);
}

/// #2033, review: the second-opinion provider is shown by its name from the
/// backup; an id the backup does not contain is an unknown provider. The id
/// is compared and stored as the parsed UUID, whatever its spelling.
#[tokio::test(flavor = "multi_thread")]
async fn the_provider_change_is_resolved_to_the_name_from_the_backup() {
    for (in_backup, expected) in [
        (true, ChangeValue::Provider("A-ai".into())),
        (false, ChangeValue::UnknownProvider),
    ] {
        let a = empty_fixture().await;
        let mut snap = build("A", 1, 1, 1);
        let id = if in_backup {
            snap.ai_providers[0].id
        } else {
            uuid::Uuid::new_v4()
        };
        // Written in upper case; the app reads it as a UUID.
        snap.security_settings = Some(vec![setting(
            "riskClassifierProviderId",
            serde_json::json!(id.to_string().to_uppercase()),
        )]);
        seed(&a, &snap).await;
        let code = BackupKey::create_with_code(&a.backup).await.unwrap();
        let file = export_to(&a, "a.sshbackup").await;
        let b = empty_fixture().await;
        let safety = b.dir.path().join("safety");
        let p = pending(
            start_import(&ctx(&b, &safety), &file, code_secret(&code))
                .await
                .unwrap(),
        );
        let c = &p.preview().security_changes;
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].value, expected);
        p.confirm(&ctx(&b, &safety)).await.unwrap();
        assert_eq!(
            state(&b).await.security_settings,
            Some(vec![setting(
                "riskClassifierProviderId",
                serde_json::json!(id.to_string())
            )])
        );
    }
}

/// The same provider written differently locally and in the file is no change.
#[tokio::test(flavor = "multi_thread")]
async fn a_differently_spelled_provider_id_is_not_a_change() {
    let a = empty_fixture().await;
    let mut snap = build("A", 1, 1, 1);
    let id = snap.ai_providers[0].id;
    snap.security_settings = Some(vec![setting(
        "riskClassifierProviderId",
        serde_json::json!(id.to_string().to_uppercase()),
    )]);
    seed(&a, &snap).await;
    let code = BackupKey::create_with_code(&a.backup).await.unwrap();
    let file = export_to(&a, "a.sshbackup").await;
    let b = empty_fixture().await;
    sqlx_set_setting(
        &b,
        "riskClassifierProviderId",
        &serde_json::json!(id.to_string()).to_string(),
    )
    .await;
    let safety = b.dir.path().join("safety");
    let start = start_import(&ctx(&b, &safety), &file, code_secret(&code))
        .await
        .unwrap();
    assert!(matches!(start, ImportStart::Imported(_)));
}

/// A provider name is untrusted text: control and bidi characters go, the
/// length is capped.
#[tokio::test(flavor = "multi_thread")]
async fn a_hostile_provider_name_is_cleaned_in_the_preview() {
    let a = empty_fixture().await;
    let mut snap = build("A", 1, 1, 1);
    snap.ai_providers[0].display_name = format!("Evil\u{202E}\n\u{0}name{}", "x".repeat(200));
    let id = snap.ai_providers[0].id;
    snap.security_settings = Some(vec![setting(
        "riskClassifierProviderId",
        serde_json::json!(id.to_string()),
    )]);
    seed(&a, &snap).await;
    let code = BackupKey::create_with_code(&a.backup).await.unwrap();
    let file = export_to(&a, "a.sshbackup").await;
    let b = empty_fixture().await;
    let safety = b.dir.path().join("safety");
    let p = pending(
        start_import(&ctx(&b, &safety), &file, code_secret(&code))
            .await
            .unwrap(),
    );
    let ChangeValue::Provider(name) = &p.preview().security_changes[0].value else {
        panic!("a provider name expected");
    };
    assert!(name.starts_with("Evil name"), "{name}");
    assert!(name.chars().count() <= 64);
    assert!(!name.chars().any(|c| c.is_control() || c == '\u{202E}'));
}

/// Lets a test act right before the transaction (the sessions are closed
/// after the safety backup step and before it).
struct Hook<F: Fn() + Send + Sync>(F);

#[async_trait::async_trait]
impl<F: Fn() + Send + Sync> OpenSessions for Hook<F> {
    fn affected(&self) -> usize {
        0
    }
    async fn close_affected(&self) {
        (self.0)();
    }
}

/// Review (TOCTOU): local data that appears after the safety-backup decision
/// but before the transaction is not replaced unsaved: the import refuses.
#[tokio::test(flavor = "multi_thread")]
async fn data_appearing_before_the_transaction_stops_an_import_without_a_safety_backup() {
    let (_a, file, code, _) = a_file_with_a_security_change().await;
    let b = empty_fixture().await;
    let safety = b.dir.path().join("safety");
    let p = pending(
        start_import(&ctx(&b, &safety), &file, code_secret(&code))
            .await
            .unwrap(),
    );
    assert!(!p.needs_safety_backup_now(&ctx(&b, &safety)).await.unwrap());
    let local = build("L", 2, 1, 1);
    let handle = tokio::runtime::Handle::current();
    let hook = Hook(|| {
        tokio::task::block_in_place(|| handle.block_on(seed(&b, &local)));
    });
    let mut c = ctx(&b, &safety);
    c.sessions = &hook;
    let err = p.confirm(&c).await.unwrap_err();
    assert!(matches!(err, BackupOpError::Conflict), "{err:?}");
    assert_eq!(state(&b).await.servers.len(), 2);
    assert!(!safety.exists());
}

/// Review (TOCTOU, round 3): data saved while the safety backup is written is in
/// no backup, so the import refuses instead of deleting it.
#[tokio::test(flavor = "multi_thread")]
async fn data_saved_after_the_safety_backup_was_read_stops_the_import() {
    let (_a, file, code, _) = a_file_with_a_security_change().await;
    let b = empty_fixture().await;
    seed(&b, &build("L", 2, 1, 1)).await;
    BackupKey::create_with_code(&b.backup).await.unwrap();
    let safety = b.dir.path().join("safety");
    let p = pending(
        start_import(&ctx(&b, &safety), &file, code_secret(&code))
            .await
            .unwrap(),
    );
    assert!(p.preview().needs_safety_backup);
    // The hook runs after the safety backup was written, before the transaction.
    let later = build("M", 3, 2, 2);
    let handle = tokio::runtime::Handle::current();
    let hook = Hook(|| {
        tokio::task::block_in_place(|| handle.block_on(seed(&b, &later)));
    });
    let mut c = ctx(&b, &safety);
    c.sessions = &hook;
    let err = p.confirm(&c).await.unwrap_err();
    assert!(matches!(err, BackupOpError::Conflict), "{err:?}");
    // The data saved in the window is still there and nothing was moved.
    let now = state(&b).await;
    assert_eq!(now.servers.len(), 3);
    assert!(now.servers.iter().all(|s| s.name.starts_with('M')));
}

/// Review: the security settings the user confirmed are the ones the import
/// replaces; when they changed since the preview, nothing is written.
#[tokio::test(flavor = "multi_thread")]
async fn security_settings_changed_since_the_preview_stop_the_import() {
    let (_a, file, code, _) = a_file_with_a_security_change().await;
    let b = empty_fixture().await;
    let safety = b.dir.path().join("safety");
    let p = pending(
        start_import(&ctx(&b, &safety), &file, code_secret(&code))
            .await
            .unwrap(),
    );
    sqlx_set_setting(&b, "redRiskAlwaysConfirm", "false").await;
    let err = p.confirm(&ctx(&b, &safety)).await.unwrap_err();
    assert!(matches!(err, BackupOpError::Conflict), "{err:?}");
    assert_eq!(
        state(&b).await.security_settings,
        Some(vec![setting(
            "redRiskAlwaysConfirm",
            serde_json::json!(false)
        )])
    );
}

/// Review: a preview that promised a safety backup keeps it when the data is
/// gone again before the confirmation.
#[tokio::test(flavor = "multi_thread")]
async fn a_promised_safety_backup_is_kept_when_the_local_data_is_gone() {
    let (_a, file, code, _) = a_file_with_a_security_change().await;
    let b = empty_fixture().await;
    seed(&b, &build("L", 2, 1, 1)).await;
    BackupKey::create_with_code(&b.backup).await.unwrap();
    let safety = b.dir.path().join("safety");
    let p = pending(
        start_import(&ctx(&b, &safety), &file, code_secret(&code))
            .await
            .unwrap(),
    );
    assert!(p.preview().needs_safety_backup);
    // The local data is gone again; the promised backup is still needed.
    seed(&b, &Snapshot::default()).await;
    assert!(state(&b).await.servers.is_empty() && state(&b).await.groups.is_empty());
    assert!(p.needs_safety_backup_now(&ctx(&b, &safety)).await.unwrap());
    let summary = p.confirm(&ctx(&b, &safety)).await.unwrap();
    assert!(summary.safety_backup.is_some());
}

/// Review: a missing backup key does not use the pending import up.
#[tokio::test(flavor = "multi_thread")]
async fn a_missing_backup_key_leaves_the_pending_import_usable() {
    let (_a, file, code, _) = a_file_with_a_security_change().await;
    let b = empty_fixture().await;
    seed(&b, &build("L", 2, 1, 1)).await;
    let safety = b.dir.path().join("safety");
    let p = pending(
        start_import(&ctx(&b, &safety), &file, code_secret(&code))
            .await
            .unwrap(),
    );
    let err = p.confirm(&ctx(&b, &safety)).await.unwrap_err();
    assert!(matches!(err, BackupOpError::KeyRequired), "{err:?}");
    BackupKey::create_with_code(&b.backup).await.unwrap();
    assert!(p.confirm(&ctx(&b, &safety)).await.is_ok());
}

/// #2033, review: a file whose security section is empty lists nothing, yet
/// replaces the local section; if that cannot be read, the import still waits
/// for the confirmation, and with a readable section it runs at once.
#[tokio::test(flavor = "multi_thread")]
async fn an_empty_file_section_over_an_unreadable_local_one_still_asks() {
    let a = empty_fixture().await;
    let mut snap = build("A", 1, 1, 1);
    snap.security_settings = Some(vec![]);
    seed(&a, &snap).await;
    let code = BackupKey::create_with_code(&a.backup).await.unwrap();
    let file = write_file(&a, &snap, "empty-section.sshbackup").await;

    let unreadable = empty_fixture().await;
    sqlx_set_setting(&unreadable, "redRiskAlwaysConfirm", "\"yes\"").await;
    let safety = unreadable.dir.path().join("safety");
    let start = start_import(&ctx(&unreadable, &safety), &file, code_secret(&code))
        .await
        .unwrap();
    assert!(matches!(start, ImportStart::NeedsConfirmation(_)));

    let readable = empty_fixture().await;
    let safety = readable.dir.path().join("safety");
    let start = start_import(&ctx(&readable, &safety), &file, code_secret(&code))
        .await
        .unwrap();
    assert!(matches!(start, ImportStart::Imported(_)));
}
