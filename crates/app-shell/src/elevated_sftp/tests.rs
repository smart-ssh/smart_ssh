use std::sync::Arc;

use super::*;
use crate::test_support::elevation::{
    access, fixture, fixture_with_sudo_password, output, transport, working_probes, PATH,
};
// Issue #149: Die Verschränkungstests T8/T8b warten auf Ereignisse, nicht
// auf ein festes Zeitbudget. `HANG_GUARD` greift nur, wenn das Ereignis
// nie kommt, und die Meldung nennt dann, worauf der Test wartete.
use crate::test_support::waiting::{expect_within, HANG_GUARD};

#[tokio::test]
async fn test_enable_probes_path_checks_sudo_and_opens_exec_channel() {
    let (probe, check) = working_probes();
    let (t, log) = transport(probe, check);
    let f = fixture(Box::new(t));

    let result = enable(&f.ctx(), "deploy", None, None, false, None, &access())
        .await
        .expect("Sitzung steht, das Aktivieren darf nicht mit Err enden");

    assert!(result.active, "{result:?}");
    assert_eq!(result.target_user, "root");
    assert_eq!(result.sftp_server_path.as_deref(), Some(PATH));
    let log = log.lock().unwrap().clone();
    assert_eq!(
        log.last().unwrap(),
        &format!("sftp-exec:sudo -n {PATH} -l INFO -f AUTHPRIV")
    );
    assert!(result.server_logging);
    assert_eq!(result.sudo_auth, Some("nopasswd"));
    assert!(log
        .iter()
        .any(|c| c == &format!("exec:env LC_ALL=C sudo -n -l {PATH} -l INFO -f AUTHPRIV")));
    assert!(f.is_active().await);
}

#[tokio::test]
async fn test_password_required_yields_tailored_sudoers_line_and_no_channel() {
    let (t, log) = transport(
        output(0, "/usr/lib/openssh/sftp-server\n", ""),
        output(1, "", "sudo: a password is required\n"),
    );
    let f = fixture(Box::new(t));

    let result = enable(&f.ctx(), "deploy", None, None, false, None, &access())
        .await
        .expect("ein gescheiterter Versuch ist ein Ergebnis, kein Err");

    assert!(!result.active);
    let failure = result.failure.unwrap();
    assert_eq!(failure.kind, ElevationFailureKind::PasswordRequired);
    assert_eq!(
        failure.sudoers_line.as_deref(),
        Some("deploy ALL=(root) NOPASSWD: /usr/lib/openssh/sftp-server -l INFO -f AUTHPRIV")
    );
    assert!(!log
        .lock()
        .unwrap()
        .iter()
        .any(|c| c.starts_with("sftp-exec:")));
    assert!(!f.is_active().await);
}

/// Safety-check answers that withhold the binary, with the kind of result
/// each is reported as: a found unsafe entry, or a check that failed / could
/// not be read.
fn unsafe_outputs() -> Vec<(ssh_manager_core::ssh::CommandOutput, &'static str)> {
    vec![
        (output(0, &format!("UNSAFE {PATH}\n"), ""), "unsafeEntry"),
        (output(0, "garbage", ""), "checkFailed"),
        (output(4, "", "find: no such file"), "checkFailed"),
    ]
}

#[tokio::test]
async fn test_unsafe_binary_with_password_required_withholds_sudoers_line() {
    for (safety, _) in unsafe_outputs() {
        let (mut t, log) = transport(
            output(0, "/usr/lib/openssh/sftp-server\n", ""),
            output(1, "", "sudo: a password is required\n"),
        );
        t.safety = safety;
        let f = fixture(Box::new(t));

        let result = enable(&f.ctx(), "deploy", None, None, false, None, &access())
            .await
            .expect("ein gescheiterter Versuch ist ein Ergebnis, kein Err");

        assert!(!result.active);
        let failure = result.failure.unwrap();
        assert_eq!(failure.kind, ElevationFailureKind::SftpServerUnsafe);
        assert_eq!(failure.sudoers_line, None);
        assert_eq!(failure.detail.as_deref(), Some(PATH));
        assert!(!log
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.starts_with("sftp-exec:")));
        assert!(!f.is_active().await);
    }
}

fn consent<'a>(sudo_auth: &'a str, kind: &'a str) -> UnsafeConsent<'a> {
    UnsafeConsent {
        path: PATH,
        sudo_auth,
        kind,
    }
}

#[tokio::test]
async fn test_unsafe_binary_with_sudo_not_allowed_withholds_sudoers_line() {
    let (mut t, _log) = transport(
        output(0, "/usr/lib/openssh/sftp-server\n", ""),
        output(1, "", "Sorry, user deploy is not allowed to execute it.\n"),
    );
    t.safety = output(0, "UNSAFE /usr/lib/openssh\n", "");
    let f = fixture(Box::new(t));
    let result = enable(&f.ctx(), "deploy", None, None, false, None, &access())
        .await
        .unwrap();
    let failure = result.failure.unwrap();
    assert_eq!(failure.kind, ElevationFailureKind::SftpServerUnsafe);
    assert_eq!(failure.sudoers_line, None);
    assert_eq!(failure.detail.as_deref(), Some("/usr/lib/openssh"));
}

#[tokio::test]
async fn test_unsafe_binary_with_sudo_allowed_asks_before_starting() {
    for (safety, kind) in unsafe_outputs() {
        let (probe, check) = working_probes();
        let (mut t, log) = transport(probe, check);
        t.safety = safety;
        let f = fixture(Box::new(t));

        let result = enable(&f.ctx(), "deploy", None, None, false, None, &access())
            .await
            .unwrap();

        assert!(!result.active, "{result:?}");
        assert!(result.failure.is_none() && result.warning.is_none());
        assert_eq!(result.unsafe_sftp_server_auth, Some("nopasswd"));
        assert_eq!(result.unsafe_sftp_server_kind, Some(kind));
        assert_eq!(
            result.unsafe_sftp_server_confirmation.as_deref(),
            Some(PATH)
        );
        assert!(!log
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.starts_with("sftp-exec:")));
        assert!(!f.is_active().await);
    }
}

#[tokio::test]
async fn test_confirmed_unsafe_binary_starts_channel_with_warning() {
    for (safety, kind) in unsafe_outputs() {
        let (probe, check) = working_probes();
        let (mut t, log) = transport(probe, check);
        t.safety = safety;
        let f = fixture(Box::new(t));

        let result = enable(
            &f.ctx(),
            "deploy",
            None,
            None,
            false,
            Some(consent("nopasswd", kind)),
            &access(),
        )
        .await
        .unwrap();

        assert!(result.active, "{result:?}");
        assert!(result.unsafe_sftp_server_confirmation.is_none());
        let warning = result.warning.expect("Warnung bei unsicherem Binary");
        assert_eq!(warning.kind, ElevationWarningKind::SftpServerUnsafe);
        assert_eq!(warning.path, PATH);
        assert!(log
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.starts_with("sftp-exec:")));
        assert!(f.is_active().await);
    }
}

#[tokio::test]
async fn test_consent_for_another_unsafe_path_asks_again() {
    let (probe, check) = working_probes();
    let (mut t, log) = transport(probe, check);
    t.safety = output(0, "UNSAFE /usr/lib/other\n", "");
    let f = fixture(Box::new(t));
    let result = enable(
        &f.ctx(),
        "deploy",
        None,
        None,
        false,
        Some(consent("nopasswd", "unsafeEntry")),
        &access(),
    )
    .await
    .unwrap();
    assert!(!result.active, "{result:?}");
    assert_eq!(
        result.unsafe_sftp_server_confirmation.as_deref(),
        Some("/usr/lib/other")
    );
    assert!(!log
        .lock()
        .unwrap()
        .iter()
        .any(|c| c.starts_with("sftp-exec:")));
}

#[tokio::test]
async fn test_confirmation_flag_with_a_now_safe_binary_starts_without_warning() {
    let (probe, check) = working_probes();
    let (t, _log) = transport(probe, check);
    let f = fixture(Box::new(t));
    let result = enable(
        &f.ctx(),
        "deploy",
        None,
        None,
        false,
        Some(consent("nopasswd", "unsafeEntry")),
        &access(),
    )
    .await
    .unwrap();
    assert!(result.active, "{result:?}");
    assert!(result.warning.is_none());
    assert!(result.unsafe_sftp_server_confirmation.is_none());
}

#[tokio::test]
async fn test_safe_binary_has_no_warning_and_probe_runs_before_sudo_check() {
    let (probe, check) = working_probes();
    let (t, log) = transport(probe, check);
    let f = fixture(Box::new(t));
    let result = enable(&f.ctx(), "deploy", None, None, false, None, &access())
        .await
        .unwrap();
    assert!(result.active && result.warning.is_none(), "{result:?}");
    let log = log.lock().unwrap().clone();
    let pos = |needle: &str| log.iter().position(|c| c.contains(needle)).unwrap();
    assert!(pos("-prune") < pos("sudo -n -l"));
    // Der Safety-Probe läuft nie mit sudo.
    assert!(!log[pos("-prune")].contains("sudo"));
}

#[tokio::test]
async fn test_each_prerequisite_failure_is_named() {
    for (probe, check, expected) in [
        (
            output(3, "", ""),
            output(0, "", ""),
            ElevationFailureKind::SftpServerNotFound,
        ),
        (
            output(0, "/usr/lib/openssh/sftp-server\n", ""),
            output(1, "", "sudo: sorry, you must have a tty to run sudo\n"),
            ElevationFailureKind::RequireTty,
        ),
        (
            output(0, "/usr/lib/openssh/sftp-server\n", ""),
            output(127, "", "sh: 1: sudo: not found\n"),
            ElevationFailureKind::SudoMissing,
        ),
    ] {
        let (t, _log) = transport(probe, check);
        let f = fixture(Box::new(t));
        let result = enable(&f.ctx(), "deploy", None, None, false, None, &access())
            .await
            .expect("ein gescheiterter Versuch ist ein Ergebnis, kein Err");
        assert_eq!(result.failure.map(|f| f.kind), Some(expected));
    }
}

#[tokio::test]
async fn test_override_path_skips_probe_and_invalid_override_runs_nothing() {
    let (t, log) = transport(output(3, "", ""), output(0, "", ""));
    let f = fixture(Box::new(t));
    let result = enable(
        &f.ctx(),
        "deploy",
        Some("/opt/ssh/sftp-server"),
        Some("www-data"),
        false,
        None,
        &access(),
    )
    .await
    .expect("Sitzung steht, das Aktivieren darf nicht mit Err enden");
    assert!(result.active, "{result:?}");
    let log = log.lock().unwrap().clone();
    assert!(
        !log.iter().any(|c| c.contains("sshd_config")),
        "keine Probe bei Override"
    );
    assert_eq!(
        log.last().unwrap(),
        "sftp-exec:sudo -n -u www-data /opt/ssh/sftp-server -l INFO -f AUTHPRIV"
    );

    let (t, log) = transport(output(0, "", ""), output(0, "", ""));
    let f = fixture(Box::new(t));
    let result = enable(
        &f.ctx(),
        "deploy",
        Some("/opt/x; reboot"),
        None,
        false,
        None,
        &access(),
    )
    .await
    .expect("ein gescheiterter Versuch ist ein Ergebnis, kein Err");
    assert_eq!(
        result.failure.map(|f| f.kind),
        Some(ElevationFailureKind::InvalidPath)
    );
    assert!(
        log.lock().unwrap().is_empty(),
        "nichts darf ausgeführt werden"
    );
}

#[tokio::test]
async fn test_start_failure_is_reported_and_leaves_no_channel() {
    let (probe, check) = working_probes();
    let (mut t, _log) = transport(probe, check);
    t.start_fails = true;
    let f = fixture(Box::new(t));

    let result = enable(&f.ctx(), "deploy", None, None, false, None, &access())
        .await
        .expect("ein gescheiterter Versuch ist ein Ergebnis, kein Err");

    assert_eq!(
        result.failure.map(|f| f.kind),
        Some(ElevationFailureKind::StartFailed)
    );
    assert!(!f.is_active().await);
}

// --- Spec 0084, A2: kein erhöhter Kanal überlebt seine Sitzung ---------

/// Spec 0084, T6: Ist ein Kanal aktiv und wird die Sitzung über die eine
/// Funktion aus A2.1 entfernt, bleibt kein Eintrag in der Zuordnung
/// zurück. Scheitert, wenn diese Funktion den Eintrag nicht löscht.
#[tokio::test]
async fn test_t6_removing_a_session_also_removes_its_elevated_channel() {
    let (probe, check) = working_probes();
    let (t, _log) = transport(probe, check);
    let f = fixture(Box::new(t));
    enable(&f.ctx(), "deploy", None, None, false, None, &access())
        .await
        .expect("Vorbedingung: Aktivieren gelingt");
    assert!(f.is_active().await, "Vorbedingung: Kanal ist aktiv");

    let removed = f.registry.remove_session(&f.sessions, f.session_id);

    assert!(removed.is_some(), "die Sitzung selbst muss entfernt sein");
    assert!(
        f.registry.slot(f.session_id, &access()).is_none(),
        "A2.1: der erhöhte Kanal darf seine Sitzung nicht überleben"
    );
}

/// Issue #657: Several sessions to one server are independent — an active
/// elevated channel belongs to its session only, and revoking another
/// session leaves it alone.
#[tokio::test]
async fn test_elevated_channel_of_one_session_is_invisible_to_another() {
    let (probe, check) = working_probes();
    let (t, _log) = transport(probe, check);
    let f = fixture(Box::new(t));
    enable(&f.ctx(), "deploy", None, None, false, None, &access())
        .await
        .expect("precondition: enabling succeeds");
    let other = SessionId::new_v4();

    assert!(f.registry.slot(other, &access()).is_none());
    f.registry.revoke_session(other);
    assert!(
        f.registry.slot(f.session_id, &access()).is_some(),
        "revoking another session must not touch this session's channel"
    );
}

/// Spec 0084, T8: Das Aktivieren steht nach den Proben, unmittelbar vor
/// dem Eintrag, still; in diesem Moment wird die Sitzung über A2.1
/// entfernt. Danach läuft das Aktivieren weiter und muss mit dem
/// bestehenden Fehler enden, ohne einen Eintrag zu hinterlassen.
/// Scheitert, wenn die Prüfung aus A2.2 fehlt.
#[tokio::test]
async fn test_t8_activation_finishing_after_the_session_was_removed_is_rejected() {
    let reached = Arc::new(tokio::sync::Notify::new());
    let gate = Arc::new(tokio::sync::Notify::new());
    let (probe, check) = working_probes();
    let (mut t, _log) = transport(probe, check);
    t.open_reached = Some(reached.clone());
    t.open_gate = Some(gate.clone());
    let f = Arc::new(fixture(Box::new(t)));

    let f_for_enable = f.clone();
    let activation = tokio::spawn(async move {
        enable(
            &f_for_enable.ctx(),
            "deploy",
            None,
            None,
            false,
            None,
            &access(),
        )
        .await
    });

    // Warten, bis das Aktivieren wirklich vor dem Eintrag steht — sonst
    // prüfte der Test eine andere Verschränkung als gemeint.
    expect_within(
        "das Aktivieren erreicht den Öffnen-Schritt",
        || format!("Aktivierungs-Task beendet: {}", activation.is_finished()),
        reached.notified(),
    )
    .await;

    f.registry.remove_session(&f.sessions, f.session_id);
    gate.notify_one();

    let result = expect_within(
        "das Aktivieren endet nach dem Entfernen der Sitzung",
        || "Aktivierung hängt nach der Freigabe am Öffnen-Schritt".to_string(),
        activation,
    )
    .await
    .expect("der Aktivierungs-Task darf nicht panisch enden");

    let err = result.expect_err("A2.2: ohne Sitzung darf nicht aktiviert werden");
    assert_eq!(err.message, "session not found");
    assert_eq!(err.code, Some(app_logic::error::SESSION_NOT_FOUND));
    assert!(
        f.registry.slot(f.session_id, &access()).is_none(),
        "A2.2: kein Eintrag für eine bereits entfernte Sitzung"
    );
}

/// Spec 0084, T8b: dieselbe Verschränkung, aber das Aktivieren läuft
/// vollständig durch, während A2.1 zwischen `SessionManager::remove` und
/// dem Löschen des Zuordnungs-Eintrags steht (Haltepunkt
/// `interleave_hook`). Scheitert bei falscher Reihenfolge in A2.1:
/// löschte A2.1 erst den Eintrag und entfernte danach die Sitzung, sähe
/// das Aktivieren die Sitzung noch, trüge den Kanal ein — und der
/// Eintrag überlebte die Sitzung.
#[tokio::test]
async fn test_t8b_activation_between_the_two_removal_steps_leaves_no_entry() {
    let reached = Arc::new(tokio::sync::Notify::new());
    let gate = Arc::new(tokio::sync::Notify::new());
    let (probe, check) = working_probes();
    let (mut t, _log) = transport(probe, check);
    t.open_reached = Some(reached.clone());
    t.open_gate = Some(gate.clone());
    let f = Arc::new(fixture(Box::new(t)));

    let f_for_enable = f.clone();
    let activation = tokio::spawn(async move {
        enable(
            &f_for_enable.ctx(),
            "deploy",
            None,
            None,
            false,
            None,
            &access(),
        )
        .await
    });
    expect_within(
        "das Aktivieren erreicht den Öffnen-Schritt",
        || format!("Aktivierungs-Task beendet: {}", activation.is_finished()),
        reached.notified(),
    )
    .await;

    // Der Haltepunkt läuft mitten in A2.1: er gibt das Aktivieren frei
    // und wartet, bis es ganz durch ist, bevor A2.1 seinen zweiten
    // Schritt macht.
    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
    let gate_for_hook = gate.clone();
    f.registry.set_interleave_hook(Box::new(move || {
        gate_for_hook.notify_one();
        // Synchroner Haltepunkt: `expect_within` ist hier nicht nutzbar,
        // daher dieselbe Obergrenze direkt.
        if let Err(err) = done_rx.recv_timeout(HANG_GUARD) {
            panic!(
                "Haltepunkt in A2.1: Warten auf erwartetes Ereignis \
                 „das Aktivieren endet innerhalb des Haltepunkts“ \
                 erfolglos nach {} s ({err})",
                HANG_GUARD.as_secs()
            );
        }
    }));

    // `spawn_blocking`: Der Haltepunkt blockiert seinen Thread, bis das
    // Aktivieren durch ist — auf einem Scheduler-Thread käme das
    // Aktivieren dann nie zum Zug.
    let f_for_removal = f.clone();
    let removal = tokio::task::spawn_blocking(move || {
        f_for_removal
            .registry
            .remove_session(&f_for_removal.sessions, f_for_removal.session_id)
    });

    let result = expect_within(
        "das Aktivieren endet, während A2.1 im Haltepunkt steht",
        || format!("Entfernen-Task beendet: {}", removal.is_finished()),
        activation,
    )
    .await
    .expect("der Aktivierungs-Task darf nicht panisch enden");
    let _ = done_tx.send(());
    expect_within(
        "das Entfernen der Sitzung (A2.1) endet",
        || "A2.1 hat den Haltepunkt nicht verlassen".to_string(),
        removal,
    )
    .await
    .expect("der Entfernen-Task darf nicht panisch enden");

    assert!(
        result.is_err(),
        "A2.1 entfernt die Sitzung zuerst — danach darf nicht mehr aktiviert werden"
    );
    assert!(
        f.registry.slot(f.session_id, &access()).is_none(),
        "A2.1/A2.2: kein Eintrag darf die Sitzung überleben"
    );
}

// --- Spec 0085, A2.2: Ausschalten verwirft den Kanal wirklich ----------

/// Meldet sein eigenes Verworfenwerden. Alle Trait-Methoden sind
/// `unreachable!` — T15 benutzt den Kanal nie, ein versehentlicher
/// Zugriff soll sofort auffallen statt still zu gelingen.
struct DropReportingSftp(Arc<std::sync::atomic::AtomicBool>);

impl Drop for DropReportingSftp {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

#[async_trait::async_trait]
impl SftpSession for DropReportingSftp {
    async fn list_dir(
        &mut self,
        _path: &str,
    ) -> Result<Vec<ssh_manager_core::ssh::RemoteEntry>, ssh_manager_core::ssh::SshError> {
        unreachable!("T15 benutzt den Kanal nie")
    }
    async fn read_file(&mut self, _path: &str) -> Result<Vec<u8>, ssh_manager_core::ssh::SshError> {
        unreachable!()
    }
    async fn read_file_capped(
        &mut self,
        _path: &str,
        _max_bytes: u64,
        _progress: &mut (dyn FnMut(u64) + Send),
    ) -> Result<Vec<u8>, ssh_manager_core::ssh::SshError> {
        unreachable!()
    }
    async fn write_file(
        &mut self,
        _path: &str,
        _content: &[u8],
    ) -> Result<(), ssh_manager_core::ssh::SshError> {
        unreachable!()
    }
    async fn read_file_chunked(
        &mut self,
        _path: &str,
        _chunk_size: usize,
        _on_chunk: &mut (dyn for<'a> FnMut(&'a [u8]) -> ssh_manager_core::ssh::ChunkControl + Send),
    ) -> Result<ssh_manager_core::ssh::TransferEnd, ssh_manager_core::ssh::SshError> {
        unreachable!("dieser Test lädt nichts herunter")
    }

    async fn write_file_chunked(
        &mut self,
        _path: &str,
        _chunk_size: usize,
        _next_chunk: &mut (dyn for<'a> FnMut(&'a mut [u8]) -> ssh_manager_core::ssh::ChunkSource
                  + Send),
    ) -> Result<ssh_manager_core::ssh::TransferEnd, ssh_manager_core::ssh::SshError> {
        unreachable!("dieser Test lädt nichts hoch")
    }

    async fn read_range(
        &mut self,
        _path: &str,
        _offset: u64,
        _len: usize,
    ) -> Result<Vec<u8>, ssh_manager_core::ssh::SshError> {
        unreachable!("this test does not transfer files")
    }

    async fn write_range(
        &mut self,
        _path: &str,
        _offset: u64,
        _data: &[u8],
        _truncate: bool,
    ) -> Result<(), ssh_manager_core::ssh::SshError> {
        unreachable!("this test does not transfer files")
    }

    async fn stat(
        &mut self,
        _path: &str,
    ) -> Result<ssh_manager_core::ssh::RemoteEntry, ssh_manager_core::ssh::SshError> {
        unreachable!()
    }
    async fn lstat(
        &mut self,
        _path: &str,
    ) -> Result<ssh_manager_core::ssh::RemoteEntry, ssh_manager_core::ssh::SshError> {
        unreachable!()
    }
    async fn remove(&mut self, _path: &str) -> Result<(), ssh_manager_core::ssh::SshError> {
        unreachable!()
    }
    async fn rename(
        &mut self,
        _from: &str,
        _to: &str,
    ) -> Result<(), ssh_manager_core::ssh::SshError> {
        unreachable!()
    }
    async fn posix_rename(
        &mut self,
        _from: &str,
        _to: &str,
    ) -> Result<bool, ssh_manager_core::ssh::SshError> {
        unreachable!()
    }
    async fn create_dir(&mut self, _path: &str) -> Result<(), ssh_manager_core::ssh::SshError> {
        unreachable!()
    }
    async fn create_file_exclusive(
        &mut self,
        _path: &str,
    ) -> Result<(), ssh_manager_core::ssh::SshError> {
        unreachable!()
    }
    async fn create_file_exclusive_writer(
        &mut self,
        _: &str,
    ) -> Result<Box<dyn ssh_manager_core::ssh::ExclusiveFileWriter>, ssh_manager_core::ssh::SshError>
    {
        unreachable!()
    }
    async fn create_file_writer(
        &mut self,
        _: &str,
    ) -> Result<Box<dyn ssh_manager_core::ssh::ExclusiveFileWriter>, ssh_manager_core::ssh::SshError>
    {
        unreachable!()
    }
    async fn remove_dir(&mut self, _path: &str) -> Result<(), ssh_manager_core::ssh::SshError> {
        unreachable!()
    }
    async fn set_permissions(
        &mut self,
        _path: &str,
        _mode: u32,
    ) -> Result<(), ssh_manager_core::ssh::SshError> {
        unreachable!()
    }
    async fn set_owner(
        &mut self,
        _path: &str,
        _uid: u32,
        _gid: u32,
    ) -> Result<(), ssh_manager_core::ssh::SshError> {
        unreachable!()
    }
}

/// Spec 0085, T15 (A2.2): Nach dem Ausschalten hält **kein** Zustand den
/// Kanalwert mehr — auch dann nicht, wenn noch eine Kopie des Slots lebt,
/// wie sie ein wartender Browser-Befehl mitführt
/// (`BrowserChannel::from_request` klont den Slot).
///
/// Der Merker allein genügt dafür nicht: Solange der Kanalwert irgendwo
/// weiterlebt, bleibt auf dem Server `sudo -n <sftp-server>` am Leben
/// (T14 zeigt, dass erst das Verwerfen ihn beendet). „Ausgeschaltet" wäre
/// dann nur eine Behauptung der App.
///
/// Gegenbeweis (belegt): Verwirft `revoke` den Kanalwert nicht, sondern
/// setzt nur den Merker, scheitert dieser Test.
#[tokio::test]
async fn test_t15_disabling_drops_the_channel_even_while_a_command_holds_the_slot() {
    let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (probe, check) = working_probes();
    let (t, _log) = transport(probe, check);
    let f = fixture(Box::new(t));
    f.registry.insert_for_tests(
        f.session_id,
        ElevatedSftp {
            target_user: "root".to_string(),
            sudo_auth: Default::default(),
            server_logging: false,
            sftp: Box::new(DropReportingSftp(dropped.clone())),
        },
    );

    // Die Kopie, die ein laufender oder wartender Befehl festhält.
    let held = f
        .registry
        .slot(f.session_id, &access())
        .expect("Vorbedingung: Kanal aktiv");

    disable(&f.sessions, &f.registry, f.session_id, false, &access())
        .await
        .expect("Ausschalten gelingt");

    assert!(
        dropped.load(std::sync::atomic::Ordering::SeqCst),
        "A2.2: der Kanalwert muss beim Ausschalten verworfen werden, nicht nur als \
         widerrufen markiert — sonst lebt der sudo-Prozess auf dem Server weiter"
    );
    assert!(
        held.is_revoked(),
        "und die festgehaltene Kopie ist widerrufen"
    );
    assert!(
        held.lock_owned(&access()).await.is_none(),
        "der Slot ist leer, obwohl diese Kopie noch lebt"
    );
}

/// Spec 0084, T9 (mit der Klarstellung vom 2026-09-28): Ausschalten ohne
/// aktiven Kanal ist ein harmloses `Ok`; für eine **unbekannte**
/// Sitzungskennung bleibt es wie bisher bei `Err("Session nicht
/// gefunden")`. In keinem Fall ein Absturz.
#[tokio::test]
async fn test_t9_disabling_an_inactive_or_unknown_session_channel_is_harmless() {
    let (probe, check) = working_probes();
    let (t, _log) = transport(probe, check);
    let f = fixture(Box::new(t));

    disable(&f.sessions, &f.registry, f.session_id, false, &access())
        .await
        .expect("bekannte Sitzung ohne Kanal: „nicht aktiv“ ist kein Fehler");
    assert!(!f.is_active().await);

    let err = disable(
        &f.sessions,
        &f.registry,
        SessionId::new_v4(),
        false,
        &access(),
    )
    .await
    .expect_err("unbekannte Sitzungskennung meldet wie bisher einen Fehler");
    assert_eq!(err.message, "session not found");
    assert_eq!(err.code, Some(app_logic::error::SESSION_NOT_FOUND));
    assert!(!f.is_active().await);
}

// ---- Issue #1191: the sudo password path ----

const STORED: &str = "hunter2-very-secret";

fn password_required_transport() -> (
    crate::test_support::elevation::ProbeTransport,
    Arc<std::sync::Mutex<Vec<String>>>,
) {
    transport(
        output(0, "/usr/lib/openssh/sftp-server\n", ""),
        output(1, "", "sudo: a password is required\n"),
    )
}

#[tokio::test]
async fn test_password_path_is_used_and_password_never_leaks() {
    let (logs, _capture) = crate::test_support::log_capture::capture_logs();
    let (t, log) = password_required_transport();
    let received = t.received_passwords.clone();
    let f = fixture_with_sudo_password(Box::new(t), Some(STORED));

    let result = enable(
        &f.ctx(),
        "deploy",
        None,
        Some("auditprobe"),
        false,
        None,
        &access(),
    )
    .await
    .unwrap();

    assert!(result.active, "{result:?}");
    assert_eq!(received.lock().unwrap().as_slice(), [STORED.to_string()]);
    let log = log.lock().unwrap().clone();
    let cmd = log.last().unwrap();
    assert!(
        cmd.starts_with("sftp-exec-pw:sudo -S -k -p 'smart-ssh-sudo-"),
        "{cmd}"
    );
    assert!(
        cmd.ends_with(&format!(" {PATH} -l INFO -f AUTHPRIV")),
        "{cmd}"
    );
    assert!(result.server_logging);
    assert_eq!(result.sudo_auth, Some("password"));
    assert!(!log.iter().any(|c| c.contains(STORED)), "{log:?}");
    let audit: Vec<String> = logs
        .0
        .lock()
        .unwrap()
        .iter()
        .filter(|f| f.get("target_user").map(String::as_str) == Some("auditprobe"))
        .map(|f| format!("{f:?}"))
        .collect();
    assert_eq!(audit.len(), 1, "{audit:?}");
    let audit = audit.concat();
    assert!(audit.contains("\"password\""), "{audit}");
    assert!(!audit.contains(STORED));
    assert!(!format!("{result:?}").contains(STORED));
    assert!(f.is_active().await);
}

#[tokio::test]
async fn test_nopasswd_path_is_unchanged_even_with_a_stored_password() {
    let (probe, check) = working_probes();
    let (t, log) = transport(probe, check);
    let received = t.received_passwords.clone();
    let f = fixture_with_sudo_password(Box::new(t), Some(STORED));

    let result = enable(&f.ctx(), "deploy", None, None, false, None, &access())
        .await
        .unwrap();

    assert!(result.active);
    assert_eq!(
        log.lock().unwrap().last().unwrap(),
        &format!("sftp-exec:sudo -n {PATH} -l INFO -f AUTHPRIV")
    );
    assert!(received.lock().unwrap().is_empty());
}

async fn password_failure(
    make: fn() -> ssh_manager_core::ssh::SudoPromptError,
) -> (ElevationResultDto, bool) {
    let (mut t, _log) = password_required_transport();
    t.password_failure = Some(make);
    let f = fixture_with_sudo_password(Box::new(t), Some(STORED));
    let result = enable(&f.ctx(), "deploy", None, None, false, None, &access())
        .await
        .unwrap();
    let active = f.is_active().await;
    (result, active)
}

#[tokio::test]
async fn test_password_path_wrong_password_and_no_prompt_and_not_allowed() {
    use ssh_manager_core::ssh::SudoPromptError as E;
    let (r, active) = password_failure(|| E::WrongPassword).await;
    assert!(!r.active && !active);
    assert_eq!(
        r.failure.unwrap().kind,
        ElevationFailureKind::WrongSudoPassword
    );

    let (r, active) = password_failure(|| E::NoPrompt).await;
    assert!(!r.active && !active);
    assert_eq!(r.failure.unwrap().kind, ElevationFailureKind::StartFailed);

    let (r, active) = password_failure(|| E::NotAllowed("sudo: not allowed".into())).await;
    assert!(!r.active && !active);
    assert_eq!(r.failure.unwrap().kind, ElevationFailureKind::NotAllowed);
}

#[tokio::test]
async fn test_password_required_without_stored_password_keeps_todays_failure() {
    let (t, log) = password_required_transport();
    let f = fixture(Box::new(t));
    let result = enable(&f.ctx(), "deploy", None, None, false, None, &access())
        .await
        .unwrap();
    let failure = result.failure.unwrap();
    assert_eq!(failure.kind, ElevationFailureKind::PasswordRequired);
    assert!(failure.sudoers_line.is_some());
    assert!(!log
        .lock()
        .unwrap()
        .iter()
        .any(|c| c.starts_with("sftp-exec")));
}

#[tokio::test]
async fn test_unsafe_binary_in_the_password_path_asks_before_sending_the_password() {
    let (mut t, log) = password_required_transport();
    t.safety = output(0, &format!("UNSAFE {PATH}\n"), "");
    let received = t.received_passwords.clone();
    let f = fixture_with_sudo_password(Box::new(t), Some(STORED));
    let result = enable(&f.ctx(), "deploy", None, None, false, None, &access())
        .await
        .unwrap();
    assert!(!result.active, "{result:?}");
    assert_eq!(
        result.unsafe_sftp_server_confirmation.as_deref(),
        Some(PATH)
    );
    assert_eq!(result.unsafe_sftp_server_auth, Some("password"));
    assert!(received.lock().unwrap().is_empty());
    assert!(!log
        .lock()
        .unwrap()
        .iter()
        .any(|c| c.starts_with("sftp-exec")));
    assert!(!f.is_active().await);
}

/// Spec 0067, A3: a consent given for the passwordless start does not cover
/// the password start the probes report now (the sudo rule changed between
/// the two calls); the stored password is not sent.
#[tokio::test]
async fn test_consent_for_another_auth_mode_asks_again_without_sending_the_password() {
    let (mut t, log) = password_required_transport();
    t.safety = output(0, &format!("UNSAFE {PATH}\n"), "");
    let received = t.received_passwords.clone();
    let f = fixture_with_sudo_password(Box::new(t), Some(STORED));
    let result = enable(
        &f.ctx(),
        "deploy",
        None,
        None,
        false,
        Some(consent("nopasswd", "unsafeEntry")),
        &access(),
    )
    .await
    .unwrap();
    assert!(!result.active, "{result:?}");
    assert_eq!(
        result.unsafe_sftp_server_confirmation.as_deref(),
        Some(PATH)
    );
    assert_eq!(result.unsafe_sftp_server_auth, Some("password"));
    assert!(received.lock().unwrap().is_empty());
    assert!(!log
        .lock()
        .unwrap()
        .iter()
        .any(|c| c.starts_with("sftp-exec")));
}

/// The opposite direction: a consent for the password start does not cover a
/// passwordless start.
#[tokio::test]
async fn test_password_consent_does_not_cover_a_passwordless_start() {
    let (probe, check) = working_probes();
    let (mut t, log) = transport(probe, check);
    t.safety = output(0, &format!("UNSAFE {PATH}\n"), "");
    let f = fixture(Box::new(t));
    let result = enable(
        &f.ctx(),
        "deploy",
        None,
        None,
        false,
        Some(consent("password", "unsafeEntry")),
        &access(),
    )
    .await
    .unwrap();
    assert!(!result.active, "{result:?}");
    assert_eq!(result.unsafe_sftp_server_auth, Some("nopasswd"));
    assert!(!log
        .lock()
        .unwrap()
        .iter()
        .any(|c| c.starts_with("sftp-exec:")));
}

#[tokio::test]
async fn test_confirmed_unsafe_binary_in_the_password_path_starts_with_warning() {
    let (mut t, _log) = password_required_transport();
    t.safety = output(0, &format!("UNSAFE {PATH}\n"), "");
    let f = fixture_with_sudo_password(Box::new(t), Some(STORED));
    let result = enable(
        &f.ctx(),
        "deploy",
        None,
        None,
        false,
        Some(consent("password", "unsafeEntry")),
        &access(),
    )
    .await
    .unwrap();
    assert!(result.active, "{result:?}");
    assert_eq!(
        result.warning.unwrap().kind,
        ElevationWarningKind::SftpServerUnsafe
    );
}

/// Issue #1192: an existing rule that allows only the plain command keeps
/// working: the channel opens without arguments, `server_logging` is false.
#[tokio::test]
async fn test_existing_plain_rule_opens_without_logging() {
    let (probe, check) = working_probes();
    let (mut t, log) = transport(probe, check);
    t.logging_check = Some(output(
        1,
        "",
        "Sorry, user deploy is not allowed to execute\n",
    ));
    let f = fixture(Box::new(t));

    let result = enable(&f.ctx(), "deploy", None, None, false, None, &access())
        .await
        .unwrap();

    assert!(result.active, "{result:?}");
    assert!(!result.server_logging);
    let log = log.lock().unwrap().clone();
    assert_eq!(log.last().unwrap(), &format!("sftp-exec:sudo -n {PATH}"));
    assert!(log
        .iter()
        .any(|c| c == &format!("exec:env LC_ALL=C sudo -n -l {PATH}")));
}

/// Issue #1192: password path retries once without arguments when sudo does
/// not allow the logging variant.
#[tokio::test]
async fn test_password_path_retries_without_logging_when_not_allowed() {
    use ssh_manager_core::ssh::SudoPromptError as E;
    let (mut t, log) = password_required_transport();
    t.password_failure = Some(|| E::NotAllowed("not allowed to run".into()));
    t.password_failure_only_logging = true;
    let f = fixture_with_sudo_password(Box::new(t), Some(STORED));

    let result = enable(&f.ctx(), "deploy", None, None, false, None, &access())
        .await
        .unwrap();

    assert!(result.active, "{result:?}");
    assert!(!result.server_logging);
    let log = log.lock().unwrap().clone();
    let pw: Vec<&String> = log
        .iter()
        .filter(|c| c.starts_with("sftp-exec-pw:"))
        .collect();
    assert_eq!(pw.len(), 2, "{pw:?}");
    assert!(pw[0].ends_with(" -l INFO -f AUTHPRIV"));
    assert!(pw[1].ends_with(&format!(" {PATH}")));
    // fresh marker for the retry
    let marker = |c: &str| c.split('\'').nth(1).unwrap().to_string();
    assert_ne!(marker(pw[0]), marker(pw[1]));
}

/// Issue #1194: a server profile that does not allow elevated rights is
/// refused before any probe or sudo check reaches the transport.
#[tokio::test]
async fn test_disabled_for_server_refuses_without_any_probe() {
    let (probe, check) = working_probes();
    let (t, log) = transport(probe, check);
    let f = fixture(Box::new(t));
    let server = ssh_manager_core::testing::ServerBuilder::new()
        .elevation_allowed(false)
        .build();

    let result = enable_for_server(&f.ctx(), &server, None, false, None, &access())
        .await
        .expect("a refusal is a result, not an Err");

    assert!(!result.active, "{result:?}");
    assert_eq!(
        result.failure.map(|f| f.kind),
        Some(ElevationFailureKind::DisabledForServer)
    );
    assert!(
        log.lock().unwrap().is_empty(),
        "nothing may reach the transport"
    );
    assert!(!f.is_active().await);
}

/// Issue #1194: the default (allowed) path still elevates.
#[tokio::test]
async fn test_allowed_for_server_still_elevates() {
    let (probe, check) = working_probes();
    let (t, _log) = transport(probe, check);
    let f = fixture(Box::new(t));
    let server = ssh_manager_core::testing::ServerBuilder::new().build();
    assert!(server.elevation_allowed);

    let result = enable_for_server(&f.ctx(), &server, None, false, None, &access())
        .await
        .expect("session exists");
    assert!(result.active, "{result:?}");
}

/// Issue #1194: turning the setting off revokes the active channel; a
/// command that still holds the slot cannot use it any more.
#[tokio::test]
async fn test_revoke_for_server_revokes_active_channel_and_blocks_further_use() {
    let (probe, check) = working_probes();
    let (t, _log) = transport(probe, check);
    let f = fixture(Box::new(t));
    let enabled = enable(&f.ctx(), "deploy", None, None, false, None, &access())
        .await
        .expect("session exists");
    assert!(enabled.active);
    let held = f
        .registry
        .slot(f.session_id, &access())
        .expect("precondition: channel active");

    // A different server leaves the channel alone.
    let other = ssh_manager_core::shared::ServerId::new();
    assert!(revoke_for_server(&f.sessions, &f.registry, other).is_empty());
    assert!(f.is_active().await);

    let revoked = revoke_for_server(&f.sessions, &f.registry, f.session.server_id);
    assert_eq!(revoked, vec![f.session_id]);
    assert!(!f.is_active().await);
    assert!(
        held.is_revoked(),
        "a further elevated command on the held slot is refused"
    );
}

/// Issue #2337: a profile with "File transfer only" on is refused before any
/// probe reaches the transport.
#[tokio::test]
async fn test_file_transfer_only_for_server_refuses_without_any_probe() {
    let (probe, check) = working_probes();
    let (t, log) = transport(probe, check);
    let f = fixture(Box::new(t));
    let server = ssh_manager_core::testing::ServerBuilder::new()
        .file_transfer_only(true)
        .build();
    assert!(server.elevation_allowed);

    let result = enable_for_server(&f.ctx(), &server, None, false, None, &access())
        .await
        .expect("a refusal is a result, not an Err");

    assert!(!result.active, "{result:?}");
    assert_eq!(
        result.failure.map(|f| f.kind),
        Some(ElevationFailureKind::DisabledForServer)
    );
    assert!(
        log.lock().unwrap().is_empty(),
        "no exec request may reach the transport"
    );
    assert!(!f.is_active().await);
}

/// Issue #2337: saving the profile with "File transfer only" on revokes the
/// active elevated channel and turns command execution and the terminal of
/// the open session off; a session of another server is left alone.
#[tokio::test]
async fn test_apply_file_transfer_only_revokes_channel_and_turns_exec_off() {
    let (probe, check) = working_probes();
    let (t, _log) = transport(probe, check);
    let f = fixture(Box::new(t));
    let enabled = enable(&f.ctx(), "deploy", None, None, false, None, &access())
        .await
        .expect("session exists");
    assert!(enabled.active);
    let (tx, _rx) = tokio::sync::mpsc::channel(1);
    *ssh_manager_core::sync::lock_tolerating_poison(&f.session.conn.terminal) = Some(tx);
    assert!(f.session.capabilities().exec);

    let other = ssh_manager_core::shared::ServerId::new();
    assert!(apply_file_transfer_only_for_server(&f.sessions, &f.registry, other).is_empty());
    assert!(f.is_active().await);
    assert!(f.session.capabilities().exec);

    // Saving with neither setting restricting leaves everything alone.
    assert!(
        apply_saved_profile(&f.sessions, &f.registry, f.session.server_id, true, false).is_empty()
    );
    assert!(f.is_active().await && f.session.capabilities().exec);

    let revoked = apply_saved_profile(&f.sessions, &f.registry, f.session.server_id, true, true);
    assert_eq!(revoked, vec![f.session_id]);
    assert!(!f.is_active().await);
    let caps = f.session.capabilities();
    assert!(!caps.exec);
    assert!(caps.file_transfer_only);
    assert_eq!(caps.shell, app_logic::session::ShellCapability::Unavailable);
    assert!(
        ssh_manager_core::sync::lock_tolerating_poison(&f.session.conn.terminal).is_none(),
        "the open terminal is dropped"
    );
}

/// Issue #2337, AC1: the save announces the revoke to the open session
/// (`elevation-revoked-by-profile`), for "File transfer only" as for "Allow
/// elevated rights" off; a save that restricts nothing announces nothing.
#[tokio::test]
async fn test_saved_profile_announces_the_revoke_to_the_session() {
    let (probe, check) = working_probes();
    let (t, _log) = transport(probe, check);
    let f = fixture(Box::new(t));
    enable(&f.ctx(), "deploy", None, None, false, None, &access())
        .await
        .expect("session exists");
    let emitter = app_logic::events::TestEmitter::default();
    let names = |e: &app_logic::events::TestEmitter| -> Vec<String> {
        e.events
            .lock()
            .unwrap()
            .iter()
            .map(|(n, _)| n.clone())
            .collect()
    };

    apply_saved_profile_and_announce(
        &f.sessions,
        &f.registry,
        f.session.server_id,
        true,
        false,
        &emitter,
    );
    assert!(names(&emitter).is_empty());

    apply_saved_profile_and_announce(
        &f.sessions,
        &f.registry,
        f.session.server_id,
        true,
        true,
        &emitter,
    );
    assert_eq!(names(&emitter), vec!["elevation-revoked-by-profile"]);
}

/// Issue #2337, AC5: saving with the setting off (or elevation still allowed)
/// leaves an open file-transfer-only session exactly as it is.
#[tokio::test]
async fn test_saving_with_file_transfer_only_off_leaves_the_capabilities_alone() {
    let (probe, check) = working_probes();
    let (t, _log) = transport(probe, check);
    let f = fixture(Box::new(t));
    f.session.apply_file_transfer_only();
    let before = f.session.capabilities();
    let emitter = app_logic::events::TestEmitter::default();
    apply_saved_profile_and_announce(
        &f.sessions,
        &f.registry,
        f.session.server_id,
        true,
        false,
        &emitter,
    );
    assert_eq!(f.session.capabilities(), before);
    assert!(emitter.events.lock().unwrap().is_empty());
}

/// Issue #2337: an elevation started after "File transfer only" was applied
/// sends no exec request (the latch refuses the probe).
#[tokio::test]
async fn test_enable_after_file_transfer_only_applied_sends_no_exec_request() {
    let (probe, check) = working_probes();
    let (t, log) = transport(probe, check);
    let f = fixture(Box::new(t));
    f.session.apply_file_transfer_only();

    let result = enable(&f.ctx(), "deploy", None, None, false, None, &access())
        .await
        .expect("a refusal is a result");
    assert!(!result.active, "{result:?}");
    assert!(log.lock().unwrap().is_empty(), "no exec request");
    assert!(!f.is_active().await);
}

/// Issue #2337: the setting is saved while a request of the elevation is at
/// the server. The request is abandoned, nothing follows it (no retry) and the
/// answer says the server has it switched off, in every branch.
#[tokio::test]
async fn test_file_transfer_only_saved_during_elevation_stops_at_that_request() {
    for (stall_on, sudo_needs_password) in [
        ("exec:", false),
        ("sftp-exec:", false),
        ("sftp-exec-pw:", true),
    ] {
        let (mut t, log) = if sudo_needs_password {
            password_required_transport()
        } else {
            let (probe, check) = working_probes();
            transport(probe, check)
        };
        let reached = Arc::new(tokio::sync::Notify::new());
        t.stall_on = Some((stall_on, reached.clone()));
        let f = fixture_with_sudo_password(Box::new(t), Some(STORED));
        let server_id = f.session.server_id;

        let ctx = f.ctx();
        let access = access();
        let activation = enable(&ctx, "deploy", None, None, false, None, &access);
        let save = async {
            reached.notified().await;
            apply_file_transfer_only_for_server(&f.sessions, &f.registry, server_id);
        };
        let (result, ()) = expect_within(
            "the elevation ends after the save",
            || format!("still waiting on the request {stall_on}"),
            async { tokio::join!(activation, save) },
        )
        .await;

        let result = result.expect("a refusal is a result");
        assert!(!result.active, "{stall_on}: {result:?}");
        assert_eq!(
            result.failure.map(|failure| failure.kind),
            Some(ElevationFailureKind::DisabledForServer),
            "{stall_on}"
        );
        let log = log.lock().unwrap().clone();
        assert!(
            log.last().unwrap().starts_with(stall_on),
            "{stall_on}: {log:?}"
        );
        assert_eq!(
            log.iter().filter(|c| c.starts_with(stall_on)).count(),
            1,
            "{stall_on}: {log:?}"
        );
        assert!(!f.is_active().await);
    }
}

/// Issue #2337: the save lands after the elevated channel was opened and
/// before it is registered: the channel is refused and not kept. The held
/// lock of the registry keeps the registration waiting until the setting is
/// applied.
#[test]
fn test_channel_registered_after_file_transfer_only_applied_is_revoked() {
    let reached = Arc::new(tokio::sync::Notify::new());
    let mut transport = crate::test_support::elevation::working_transport();
    transport.open_reached = Some(reached.clone());
    let f = fixture(Box::new(transport));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    let registration = ssh_manager_core::sync::lock_tolerating_poison(&f.registry.slots);
    let result = std::thread::scope(|scope| {
        let activation = scope.spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(enable(
                    &f.ctx(),
                    "deploy",
                    None,
                    None,
                    false,
                    None,
                    &access(),
                ))
        });
        runtime.block_on(expect_within(
            "the channel is opened",
            || "not reached".to_string(),
            reached.notified(),
        ));
        f.session.apply_file_transfer_only();
        drop(registration);
        activation.join().expect("no panic")
    })
    .expect("a refusal is a result");

    assert!(!result.active, "{result:?}");
    assert_eq!(
        result.failure.map(|failure| failure.kind),
        Some(ElevationFailureKind::DisabledForServer)
    );
    assert!(!runtime.block_on(f.is_active()));
}

/// Issue #2337: the save also closes the latch a session that is still
/// connecting has taken; a later connect gets an open one.
#[test]
fn test_saving_file_transfer_only_closes_the_latch_of_a_running_connect() {
    let f = fixture(Box::new(crate::test_support::elevation::working_transport()));
    let server_id = f.session.server_id;
    let connecting = f.sessions.exec_latch(server_id);

    apply_saved_profile(&f.sessions, &f.registry, server_id, true, true);

    assert!(connecting.is_closed());
    assert!(!f.sessions.exec_latch(server_id).is_closed());
}

fn idle_channel() -> ElevatedSftp {
    ElevatedSftp {
        target_user: "root".to_string(),
        sudo_auth: Default::default(),
        server_logging: false,
        sftp: Box::new(DropReportingSftp(Arc::new(
            std::sync::atomic::AtomicBool::new(false),
        ))),
    }
}

/// Replacing a slot (switch of the target user) revokes the old one at once
/// and stops its running elevated operations, not only the new slot's.
/// Counter-proof: without `revoke_now` in `insert_if_session_alive` both
/// assertions fail.
#[tokio::test]
async fn test_replacing_the_slot_revokes_the_old_one_and_stops_its_operations() {
    let (probe, check) = working_probes();
    let (t, _log) = transport(probe, check);
    let f = fixture(Box::new(t));
    f.registry.insert_for_tests(f.session_id, idle_channel());
    let old = f.registry.slot(f.session_id, &access()).unwrap();
    let guard = f.registry.ops().register(
        f.session_id,
        uuid::Uuid::new_v4(),
        crate::file_ops::OpKind::Delete,
        "/x",
        true,
    );

    let previous = f
        .registry
        .insert_if_session_alive(&f.sessions, f.session_id, idle_channel(), &access())
        .expect("session is alive");

    assert!(previous.is_some(), "the old slot is handed back");
    assert!(old.is_revoked(), "the old slot is revoked on replace");
    assert!(
        guard.handle().is_stopped(),
        "elevated operations of the old slot are stopped"
    );
    assert!(!f
        .registry
        .slot(f.session_id, &access())
        .unwrap()
        .is_revoked());
}

/// Disabling revokes the slot and stops its elevated operations at once.
/// Counter-proof: without `revoke_now` in `take` both assertions fail.
#[tokio::test]
async fn test_disabling_revokes_the_slot_and_stops_its_operations() {
    let (probe, check) = working_probes();
    let (t, _log) = transport(probe, check);
    let f = fixture(Box::new(t));
    f.registry.insert_for_tests(f.session_id, idle_channel());
    let held = f.registry.slot(f.session_id, &access()).unwrap();
    let guard = f.registry.ops().register(
        f.session_id,
        uuid::Uuid::new_v4(),
        crate::file_ops::OpKind::Delete,
        "/x",
        true,
    );

    let taken = f.registry.take(f.session_id, &access());

    assert!(taken.is_some());
    assert!(held.is_revoked(), "the slot is revoked on take");
    assert!(
        guard.handle().is_stopped(),
        "elevated operations are stopped on take"
    );
}

/// The target user is trimmed; none, empty and blank mean `root`.
#[test]
fn test_resolve_target_user_trims_and_defaults_to_root() {
    assert_eq!(resolve_target_user(None), "root");
    assert_eq!(resolve_target_user(Some("")), "root");
    assert_eq!(resolve_target_user(Some("  ")), "root");
    assert_eq!(resolve_target_user(Some(" alice ")), "alice");
}

// --- Spec 0067, A3: what the consent is bound to (issue #2058) -------------

fn nothing_started(log: &Arc<std::sync::Mutex<Vec<String>>>) -> bool {
    !log.lock()
        .unwrap()
        .iter()
        .any(|c| c.starts_with("sftp-exec"))
}

/// A check that failed and an unsafe entry report the same path; a consent for
/// one must not start the other, in either direction and in both start modes.
#[tokio::test]
async fn test_consent_for_one_kind_does_not_cover_the_other_kind() {
    let failed = output(4, "", "find: no such file");
    let entry = output(0, &format!("UNSAFE {PATH}\n"), "");
    for (safety, now, consented, with_password) in [
        (entry.clone(), "unsafeEntry", "checkFailed", false),
        (failed.clone(), "checkFailed", "unsafeEntry", false),
        (entry, "unsafeEntry", "checkFailed", true),
        (failed, "checkFailed", "unsafeEntry", true),
    ] {
        let (mut t, log) = if with_password {
            password_required_transport()
        } else {
            let (probe, check) = working_probes();
            transport(probe, check)
        };
        t.safety = safety;
        let received = t.received_passwords.clone();
        let auth = if with_password {
            "password"
        } else {
            "nopasswd"
        };
        let f = fixture_with_sudo_password(Box::new(t), with_password.then_some(STORED));
        let result = enable(
            &f.ctx(),
            "deploy",
            None,
            None,
            false,
            Some(consent(auth, consented)),
            &access(),
        )
        .await
        .unwrap();
        assert!(!result.active, "{result:?}");
        assert_eq!(result.unsafe_sftp_server_kind, Some(now));
        assert_eq!(
            result.unsafe_sftp_server_confirmation.as_deref(),
            Some(PATH)
        );
        assert!(nothing_started(&log), "{now} / {consented} / {auth}");
        assert!(received.lock().unwrap().is_empty());
        assert!(!f.is_active().await);
    }
}

/// An unsafe report whose path fails validation is still an unsafe entry: a
/// consent for a different report must not cover it, and two such reports
/// are told apart by their (escaped) text. Both start modes; nothing starts
/// and no password is sent.
#[tokio::test]
async fn test_consent_does_not_cover_an_unsafe_report_with_an_invalid_path() {
    for (report, consented_path, consented_kind, expected) in [
        // Consent for the real path, report with a relative path.
        ("UNSAFE relative/one\n", PATH, "unsafeEntry", "relative/one"),
        // Consent for one invalid report, a different invalid report.
        (
            "UNSAFE relative/two\n",
            "relative/one",
            "unsafeEntry",
            "relative/two",
        ),
        // Same, with a path that needs escaping.
        ("UNSAFE /a\tb\n", "relative/one", "unsafeEntry", "/a\\tb"),
        // A consent for a failed check of the checked path (the result a
        // parser that drops invalid reports would give).
        ("UNSAFE relative/one\n", PATH, "checkFailed", "relative/one"),
        ("UNSAFE /a\tb\n", PATH, "checkFailed", "/a\\tb"),
    ] {
        for with_password in [false, true] {
            let (mut t, log) = if with_password {
                password_required_transport()
            } else {
                let (probe, check) = working_probes();
                transport(probe, check)
            };
            t.safety = output(0, report, "");
            let received = t.received_passwords.clone();
            let auth = if with_password {
                "password"
            } else {
                "nopasswd"
            };
            let f = fixture_with_sudo_password(Box::new(t), with_password.then_some(STORED));
            let result = enable(
                &f.ctx(),
                "deploy",
                None,
                None,
                false,
                Some(UnsafeConsent {
                    path: consented_path,
                    sudo_auth: auth,
                    kind: consented_kind,
                }),
                &access(),
            )
            .await
            .unwrap();
            assert!(!result.active, "{result:?}");
            assert_eq!(result.unsafe_sftp_server_kind, Some("unsafeEntry"));
            assert_eq!(
                result.unsafe_sftp_server_confirmation.as_deref(),
                Some(expected)
            );
            assert!(nothing_started(&log), "{report:?} / {auth}");
            assert!(received.lock().unwrap().is_empty());
            assert!(!f.is_active().await);
        }
    }
}

/// Each of the three parts of the consent is needed: a consent that differs in
/// only one asks again and starts nothing.
#[tokio::test]
async fn test_consent_differing_in_one_part_asks_again() {
    let wrong = [
        UnsafeConsent {
            path: "/usr/lib/other",
            ..consent("nopasswd", "unsafeEntry")
        },
        consent("password", "unsafeEntry"),
        consent("nopasswd", "checkFailed"),
        consent("nopasswd", ""),
        consent("nopasswd", "something-else"),
    ];
    for c in wrong {
        let (probe, check) = working_probes();
        let (mut t, log) = transport(probe, check);
        t.safety = output(0, &format!("UNSAFE {PATH}\n"), "");
        let f = fixture(Box::new(t));
        let result = enable(&f.ctx(), "deploy", None, None, false, Some(c), &access())
            .await
            .unwrap();
        assert!(!result.active, "{c:?}: {result:?}");
        assert_eq!(result.unsafe_sftp_server_kind, Some("unsafeEntry"));
        assert!(nothing_started(&log), "{c:?}");
    }
}

/// The wire form: a consent with a missing part is none at all.
#[test]
fn test_consent_from_dto_needs_all_three_parts() {
    let full = app_logic::dto::UnsafeSftpServerConsentDto {
        path: Some(PATH.to_string()),
        sudo_auth: Some("nopasswd".to_string()),
        kind: Some("unsafeEntry".to_string()),
    };
    assert_eq!(
        UnsafeConsent::from_dto(&full),
        Some(consent("nopasswd", "unsafeEntry"))
    );
    for partial in [
        app_logic::dto::UnsafeSftpServerConsentDto {
            path: None,
            ..full.clone()
        },
        app_logic::dto::UnsafeSftpServerConsentDto {
            sudo_auth: None,
            ..full.clone()
        },
        app_logic::dto::UnsafeSftpServerConsentDto {
            kind: None,
            ..full.clone()
        },
    ] {
        assert_eq!(UnsafeConsent::from_dto(&partial), None);
    }
}

/// A consent does not turn the refusal into a start: without a sudo rule, or
/// with a password required and none stored, the existing `SftpServerUnsafe`
/// refusal stays, for both kinds, and nothing is opened.
#[tokio::test]
async fn test_consent_with_unsafe_path_and_no_way_to_start_is_refused() {
    let refusing = [
        ("Sorry, user deploy is not allowed to execute it.", 1, false),
        ("sudo: a password is required", 1, true),
    ];
    for (stderr, code, password_required) in refusing {
        for (safety, kind) in unsafe_outputs() {
            let (mut t, log) = transport(
                output(0, "/usr/lib/openssh/sftp-server\n", ""),
                output(code, "", stderr),
            );
            t.safety = safety;
            let received = t.received_passwords.clone();
            // `password_required`: no password is stored, so no start is possible.
            let f = fixture(Box::new(t));
            let auth = if password_required {
                "password"
            } else {
                "nopasswd"
            };
            for c in [consent("nopasswd", kind), consent(auth, kind)] {
                let result = enable(&f.ctx(), "deploy", None, None, false, Some(c), &access())
                    .await
                    .unwrap();
                assert!(!result.active, "{result:?}");
                let failure = result.failure.expect("refusal, not a confirmation");
                assert_eq!(failure.kind, ElevationFailureKind::SftpServerUnsafe);
                assert_eq!(failure.sudoers_line, None);
                assert!(result.unsafe_sftp_server_confirmation.is_none());
                assert!(nothing_started(&log));
                assert!(received.lock().unwrap().is_empty());
                assert!(!f.is_active().await);
            }
        }
    }
}

/// The password path with a safety check that failed (exit 4), could not be
/// read (garbage) or never answered (transport error): fail closed with kind
/// `checkFailed`; the stored password is sent only after the matching consent.
#[tokio::test]
async fn test_password_path_with_an_unusable_safety_check_asks_first() {
    #[derive(Clone, Copy)]
    enum Variant {
        Failed,
        Unreadable,
        TransportError,
    }
    for variant in [
        Variant::Failed,
        Variant::Unreadable,
        Variant::TransportError,
    ] {
        let build = || {
            let (mut t, log) = password_required_transport();
            match variant {
                Variant::Failed => t.safety = output(4, "", "find: no such file"),
                Variant::Unreadable => t.safety = output(0, "no idea\n", ""),
                Variant::TransportError => t.safety_transport_error = true,
            }
            let received = t.received_passwords.clone();
            (
                fixture_with_sudo_password(Box::new(t), Some(STORED)),
                log,
                received,
            )
        };

        let (f, log, received) = build();
        let result = enable(&f.ctx(), "deploy", None, None, false, None, &access())
            .await
            .unwrap();
        assert!(!result.active, "{result:?}");
        assert_eq!(result.unsafe_sftp_server_auth, Some("password"));
        assert_eq!(result.unsafe_sftp_server_kind, Some("checkFailed"));
        assert_eq!(
            result.unsafe_sftp_server_confirmation.as_deref(),
            Some(PATH)
        );
        assert!(received.lock().unwrap().is_empty());
        assert!(nothing_started(&log));

        let (f, _log, received) = build();
        let result = enable(
            &f.ctx(),
            "deploy",
            None,
            None,
            false,
            Some(consent("password", "checkFailed")),
            &access(),
        )
        .await
        .unwrap();
        assert!(result.active, "{result:?}");
        assert_eq!(received.lock().unwrap().as_slice(), [STORED]);
    }
}
