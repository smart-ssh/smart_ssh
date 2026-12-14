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
    start_import(&ctx(&b, &safety), &file, code_secret(&code))
        .await
        .unwrap();
    assert_eq!(state(&b).await.security_settings, snap.security_settings);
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
    start_import(&ctx(&b, &safety), &file, code_secret(&code))
        .await
        .unwrap();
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
