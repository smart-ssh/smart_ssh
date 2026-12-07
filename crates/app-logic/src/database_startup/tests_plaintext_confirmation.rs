//! Issue #1718 (Spec 0101, E5/D5/A12): Eine Klartext-Datenbank wird erst
//! nach der Rückfrage umgewandelt.

use persistence_sqlite::{detect_database_file_state, DatabaseFileState};

use super::tests::{
    available, file_names, lock_for, plaintext_database, CountingCredentialStore, GetBehaviour,
    PasswordModePrompt, ScriptedPrompt,
};
use super::*;

/// Wie [`NoDialogExpected`], nur dass die Rückfrage zur Klartext-Datenbank
/// (Issue #1718) mit „Umwandeln und fortfahren“ beantwortet wird — jeder
/// andere Dialog ist unerwartet.
pub(super) struct ConfirmsConversion;

impl StartupPrompt for ConfirmsConversion {
    fn ask(&self, dialog: StartupDialog) -> StartupChoice {
        match dialog {
            StartupDialog::PlaintextFound { .. } => StartupChoice::ConvertAndContinue,
            other => panic!("unerwarteter Dialog: {other:?}"),
        }
    }
    fn confirm_start_over(&self, _renamed_to: Option<&str>) -> bool {
        panic!("in diesem Feld darf keine Bestätigung erscheinen");
    }
    fn confirm_generate_new_key(&self) -> bool {
        panic!("in diesem Feld darf keine Bestätigung erscheinen");
    }
    fn notify_started_over(&self, _renamed_to: &str) {
        panic!("in diesem Feld darf nichts umbenannt werden");
    }
    fn notify_unreadable_history_removed(&self, removed: u64) {
        panic!("no history removal notice expected, got {removed}");
    }
    fn ask_for_new_master_password(&self) -> Option<NewMasterPassword> {
        panic!("in diesem Feld darf kein Master-Passwort erfragt werden");
    }
    fn can_ask_for_a_password(&self) -> bool {
        false
    }
}

/// Issue #1718: „Beenden“ in der Rückfrage zur Klartext-Datenbank lässt
/// Datei, `-wal`, `-shm` und Schlüsselmaterial byte-gleich — mit und ohne
/// vorhandenen K (im zweiten Fall darf auch keiner entstehen).
#[tokio::test(flavor = "multi_thread")]
async fn test_1718_quit_leaves_the_plaintext_file_wal_shm_and_key_untouched() {
    for behaviour in [GetBehaviour::Present, GetBehaviour::Missing] {
        let dir = tempfile::tempdir().unwrap();
        let db_path = plaintext_database(dir.path()).await;
        let wal = std::path::PathBuf::from(format!("{}-wal", db_path.display()));
        let shm = std::path::PathBuf::from(format!("{}-shm", db_path.display()));
        std::fs::write(&wal, b"wal-bytes").unwrap();
        std::fs::write(&shm, b"shm-bytes").unwrap();
        let files_before = file_names(dir.path());
        let before = (
            std::fs::read(&db_path).unwrap(),
            std::fs::read(&wal).unwrap(),
            std::fs::read(&shm).unwrap(),
        );

        let credentials = CountingCredentialStore::new(behaviour);
        let prompt = ScriptedPrompt::new(vec![StartupChoice::Quit]);
        let result = open_or_prepare_database(
            &db_path,
            RootKeyAccess::Keychain(&credentials),
            available(),
            &prompt,
            &lock_for(&db_path),
        )
        .await;

        assert!(matches!(result, Err(StartupAbort::UserQuit)));
        let generates_key = matches!(behaviour, GetBehaviour::Missing);
        assert_eq!(
            prompt.asked(),
            vec![StartupDialog::PlaintextFound { generates_key }]
        );
        assert_eq!(
            credentials.sets(),
            0,
            "Beenden darf keinen Schlüssel anlegen"
        );
        assert_eq!(file_names(dir.path()), files_before);
        assert_eq!(
            before,
            (
                std::fs::read(&db_path).unwrap(),
                std::fs::read(&wal).unwrap(),
                std::fs::read(&shm).unwrap(),
            )
        );
    }
}

/// Issue #1718: Bestätigt der Nutzer, läuft die Umwandlung wie bisher
/// (A6) — mit vorhandenem K ohne `set`, ohne K mit genau einem —, und der
/// Start meldet die Bestätigung für die Token-Übernahme (A12) weiter. Der
/// Weg über D4 gilt dafür **nicht** als Bestätigung der Umwandlung.
#[tokio::test(flavor = "multi_thread")]
async fn test_1718_confirming_converts_as_before_and_reports_the_confirmation() {
    for (behaviour, generates_key, sets) in [
        (GetBehaviour::Present, false, 0),
        (GetBehaviour::Missing, true, 1),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let db_path = plaintext_database(dir.path()).await;
        let credentials = CountingCredentialStore::new(behaviour);
        let prompt = ScriptedPrompt::new(vec![StartupChoice::ConvertAndContinue]);

        let opened = open_or_prepare_database(
            &db_path,
            RootKeyAccess::Keychain(&credentials),
            available(),
            &prompt,
            &lock_for(&db_path),
        )
        .await
        .expect("bestätigt: umwandeln muss gelingen");

        assert_eq!(
            prompt.asked(),
            vec![StartupDialog::PlaintextFound { generates_key }]
        );
        assert_eq!(credentials.sets(), sets);
        assert!(opened.plaintext_conversion_confirmed);
        assert_eq!(
            detect_database_file_state(&db_path).unwrap(),
            DatabaseFileState::Other
        );
        opened.store.close().await;
    }

    let dir = tempfile::tempdir().unwrap();
    let db_path = plaintext_database(dir.path()).await;
    let credentials = CountingCredentialStore::new(GetBehaviour::Corrupt);
    let prompt = ScriptedPrompt::new(vec![StartupChoice::GenerateNewKey]);
    let opened = open_or_prepare_database(
        &db_path,
        RootKeyAccess::Keychain(&credentials),
        available(),
        &prompt,
        &lock_for(&db_path),
    )
    .await
    .expect("D4 bestätigt");
    assert!(!opened.plaintext_conversion_confirmed);
    opened.store.close().await;
}

/// Issue #1718: Klartext-Datei mit K (da) bzw. ohne (NotFound) führt nie
/// direkt zur Umwandlung, sondern zur Rückfrage; die übrigen Felder der
/// Zeile „Klartext“ bleiben, wie sie waren.
#[test]
fn test_1718_a_plaintext_file_always_leads_to_the_confirmation_dialog() {
    use DatabaseFileState::Plaintext;
    assert_eq!(
        decide_startup(Plaintext, &KeyState::Present),
        StartupPlan::Dialog(StartupDialog::PlaintextFound {
            generates_key: false
        })
    );
    assert_eq!(
        decide_startup(Plaintext, &KeyState::NotFound),
        StartupPlan::Dialog(StartupDialog::PlaintextFound {
            generates_key: true
        })
    );
    assert_eq!(
        decide_startup(Plaintext, &KeyState::Invalid),
        StartupPlan::Dialog(StartupDialog::D4)
    );
    assert_eq!(
        decide_startup(Plaintext, &KeyState::Unreachable(None)),
        StartupPlan::Dialog(StartupDialog::D1 {
            offers_password_setup: false
        })
    );
}

/// Issue #1718 (D1-Einrichten → D5): Nach „Master-Passwort einrichten“ fragt
/// der Start vor dem Umwandeln noch einmal (D5). „Beenden“ dort lässt die
/// Klartext-Datei samt `-wal`/`-shm` byte-gleich und die bereits geschriebene
/// Verpackungsdatei unverändert (Spec 0101, D5).
#[tokio::test(flavor = "multi_thread")]
async fn test_1718_d1_setup_then_quit_in_d5_leaves_the_plaintext_file_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = plaintext_database(dir.path()).await;
    let wal = std::path::PathBuf::from(format!("{}-wal", db_path.display()));
    let shm = std::path::PathBuf::from(format!("{}-shm", db_path.display()));
    std::fs::write(&wal, b"wal-bytes").unwrap();
    std::fs::write(&shm, b"shm-bytes").unwrap();
    let before = (
        std::fs::read(&db_path).unwrap(),
        std::fs::read(&wal).unwrap(),
        std::fs::read(&shm).unwrap(),
    );

    let credentials = CountingCredentialStore::new(GetBehaviour::Present);
    let prompt = PasswordModePrompt::new(vec![
        StartupChoice::SetUpMasterPassword,
        StartupChoice::Quit,
    ]);
    let result = open_or_prepare_database(
        &db_path,
        RootKeyAccess::Keychain(&credentials),
        no_keychain(),
        &prompt,
        &lock_for(&db_path),
    )
    .await;

    assert!(matches!(result, Err(StartupAbort::UserQuit)));
    let asked = prompt.asked();
    assert_eq!(
        asked.first(),
        Some(&StartupDialog::D1 {
            offers_password_setup: true
        })
    );
    assert!(
        matches!(asked.last(), Some(StartupDialog::PlaintextFound { .. })),
        "{asked:?}"
    );
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert_eq!(
        before,
        (
            std::fs::read(&db_path).unwrap(),
            std::fs::read(&wal).unwrap(),
            std::fs::read(&shm).unwrap(),
        )
    );
    assert_eq!(
        detect_database_file_state(&db_path).unwrap(),
        DatabaseFileState::Plaintext
    );
    assert!(crate::master_password::wrapping_file_path(&db_path).exists());
}

/// Issue #1718 (D1-Einrichten → D5): „Umwandeln und fortfahren“ in D5 wandelt
/// die Datei um, sie öffnet sich, die Bestätigung wird weitergemeldet (A12),
/// und D5 lässt die Verpackungsdatei der Einrichtung unverändert.
#[tokio::test(flavor = "multi_thread")]
async fn test_1718_d1_setup_then_convert_in_d5_converts_and_reports_confirmation() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = plaintext_database(dir.path()).await;

    let credentials = CountingCredentialStore::new(GetBehaviour::Present);
    let prompt = PasswordModePrompt::new(vec![
        StartupChoice::SetUpMasterPassword,
        StartupChoice::ConvertAndContinue,
    ]);
    let opened = open_or_prepare_database(
        &db_path,
        RootKeyAccess::Keychain(&credentials),
        no_keychain(),
        &prompt,
        &lock_for(&db_path),
    )
    .await
    .expect("D5 bestätigt: umwandeln muss gelingen");

    let asked = prompt.asked();
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert!(matches!(
        asked.last(),
        Some(StartupDialog::PlaintextFound { .. })
    ));
    assert!(opened.plaintext_conversion_confirmed);
    assert_eq!(
        detect_database_file_state(&db_path).unwrap(),
        DatabaseFileState::Other
    );
    assert!(crate::master_password::wrapping_file_path(&db_path).exists());
    opened.store.close().await;
}

fn no_keychain() -> crate::database_startup::KeychainAvailability {
    crate::database_startup::KeychainAvailability::Unavailable(
        credentials_keyring::KeychainUnavailableReason::NoSessionBus,
    )
}
