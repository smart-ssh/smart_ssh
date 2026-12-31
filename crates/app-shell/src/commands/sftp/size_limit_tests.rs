//! Spec 0086, A1 (T1–T7): Die Größengrenzen von „Dateiinhalt kopieren" und
//! „Lokal öffnen" halten auch, wenn die Datei zwischen `stat` und `read_file`
//! wächst — oder `stat` gar nichts liefert.
//!
//! Angriffsbild: Beide Befehle prüften die Größe nur per `stat` und lasen
//! danach mit `read_file`. Die Kanal-Sperre wird seit Spec 0085 (A1.3) je
//! Operation genommen (ADR 0078 §1), zwischen den beiden Aufrufen kann also
//! ein anderer Befehl laufen. Wuchs die Datei in dieser Lücke — oder
//! scheiterte `stat`, was das Lesen bewusst nicht blockiert —, wurde sie
//! vollständig gelesen und ausgeliefert. „Lokal öffnen" hatte überhaupt keine
//! Grenze und schrieb jede Größe ins Editier-Temp-Verzeichnis.
//!
//! Alle Tests fahren den **echten** Befehlsrumpf (`read_text_impl`,
//! `open_for_editing_impl`) durch den **echten** gemeinsamen Rahmen
//! (`with_browser_channel`), wie `revocation_tests` — nur das Auflösen von
//! Sitzung und Kanal aus dem `AppState` fehlt, weil ein Tauri-`State` im
//! Unit-Test nicht baubar ist.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use async_trait::async_trait;

use ssh_manager_core::ssh::{
    CommandOutput, InteractiveShell, PtySize, RemoteEntry, SftpSession, SshError, SshTransport,
};

use app_logic::session::{Session, SessionManager};
use app_logic::state::SessionId;

use super::*;
use crate::commands::elevation::{with_browser_channel, BrowserChannel};
use crate::elevated_sftp::{ElevatedSftp, ElevatedSftpRegistry};

// --- Test-Double: `stat` und `read_file` dürfen sich widersprechen -----------

/// Was `stat` über die Datei behauptet.
#[derive(Clone)]
enum StatResult {
    /// `stat` gelingt und meldet diese Größe.
    Size(u64),
    /// `stat` scheitert — laut Doc-Kommentar von `sftp_read_text` blockiert
    /// das das Lesen bewusst nicht.
    Fails,
}

/// Ein SFTP-Kanal, dessen `stat`-Größe und `read_file`-Inhalt sich frei
/// widersprechen dürfen — genau die Lücke, die A1 schließt. Zählt die
/// `read_file`-Aufrufe, damit T4 belegen kann, dass gar nicht gelesen wurde.
#[derive(Clone)]
struct MismatchSftp(Arc<Mismatch>);

struct Mismatch {
    stat: StatResult,
    content: Vec<u8>,
    read_calls: AtomicUsize,
    /// Issue #357: so viele Bytes hat `read_file_capped` insgesamt geliefert.
    bytes_served: AtomicUsize,
    /// Issue #357: `read_file_capped` bleibt nach dem ersten Fortschritt
    /// hängen (für den Abbruch-Test).
    hang_after_progress: std::sync::atomic::AtomicBool,
    ops: StdMutex<Vec<String>>,
}

impl MismatchSftp {
    fn new(stat: StatResult, content: Vec<u8>) -> Self {
        Self(Arc::new(Mismatch {
            stat,
            content,
            read_calls: AtomicUsize::new(0),
            bytes_served: AtomicUsize::new(0),
            hang_after_progress: std::sync::atomic::AtomicBool::new(false),
            ops: StdMutex::new(Vec::new()),
        }))
    }

    /// `stat` meldet `claimed_size`, `read_file` liefert `actual_len` Bytes
    /// gültiges UTF-8 (`b'x'`).
    fn claiming(claimed_size: u64, actual_len: usize) -> Self {
        Self::new(StatResult::Size(claimed_size), vec![b'x'; actual_len])
    }

    fn read_calls(&self) -> usize {
        self.0.read_calls.load(Ordering::SeqCst)
    }

    fn hanging(self) -> Self {
        self.0.hang_after_progress.store(true, Ordering::SeqCst);
        self
    }

    fn bytes_served(&self) -> usize {
        self.0.bytes_served.load(Ordering::SeqCst)
    }

    fn ops(&self) -> Vec<String> {
        self.0.ops.lock().unwrap().clone()
    }
}

#[async_trait]
impl SftpSession for MismatchSftp {
    async fn list_dir(&mut self, _path: &str) -> Result<Vec<RemoteEntry>, SshError> {
        unreachable!("diese Tests listen kein Verzeichnis")
    }

    async fn read_file(&mut self, path: &str) -> Result<Vec<u8>, SshError> {
        self.0.read_calls.fetch_add(1, Ordering::SeqCst);
        self.0.ops.lock().unwrap().push(format!("read_file {path}"));
        Ok(self.0.content.clone())
    }

    async fn read_file_capped(
        &mut self,
        path: &str,
        max_bytes: u64,
        progress: &mut (dyn FnMut(u64) + Send),
    ) -> Result<Vec<u8>, SshError> {
        self.0.read_calls.fetch_add(1, Ordering::SeqCst);
        self.0
            .ops
            .lock()
            .unwrap()
            .push(format!("read_file_capped {path} limit={max_bytes}"));
        let len = self.0.content.len().min(max_bytes as usize);
        self.0.bytes_served.fetch_add(len, Ordering::SeqCst);
        progress(len as u64);
        if self.0.hang_after_progress.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        Ok(self.0.content[..len].to_vec())
    }

    async fn write_file(&mut self, _path: &str, _content: &[u8]) -> Result<(), SshError> {
        unreachable!("diese Tests schreiben nichts auf den Server")
    }

    async fn read_file_chunked(
        &mut self,
        _path: &str,
        _chunk_size: usize,
        _on_chunk: &mut (dyn for<'a> FnMut(&'a [u8]) -> ssh_manager_core::ssh::ChunkControl + Send),
    ) -> Result<ssh_manager_core::ssh::TransferEnd, SshError> {
        unreachable!("dieser Test lädt nichts herunter")
    }

    async fn write_file_chunked(
        &mut self,
        _path: &str,
        _chunk_size: usize,
        _next_chunk: &mut (dyn for<'a> FnMut(&'a mut [u8]) -> ssh_manager_core::ssh::ChunkSource
                  + Send),
    ) -> Result<ssh_manager_core::ssh::TransferEnd, SshError> {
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

    async fn stat(&mut self, path: &str) -> Result<RemoteEntry, SshError> {
        self.0.ops.lock().unwrap().push(format!("stat {path}"));
        match self.0.stat {
            StatResult::Size(size) => Ok(RemoteEntry {
                name: path.rsplit('/').next().unwrap_or(path).to_string(),
                path: path.to_string(),
                is_dir: false,
                size,
                permissions: 0o644,
                modified: None,
                uid: None,
                gid: None,
                owner: None,
                group: None,
                is_symlink: false,
                is_regular_file: Some(true),
                size_reported: true,
            }),
            StatResult::Fails => Err(SshError::ChannelError("stat nicht möglich".to_string())),
        }
    }

    async fn lstat(&mut self, path: &str) -> Result<RemoteEntry, SshError> {
        self.stat(path).await
    }

    async fn remove(&mut self, _path: &str) -> Result<(), SshError> {
        unreachable!("diese Tests löschen nichts")
    }

    async fn rename(&mut self, _from: &str, _to: &str) -> Result<(), SshError> {
        unreachable!("diese Tests benennen nichts um")
    }

    async fn posix_rename(&mut self, _from: &str, _to: &str) -> Result<bool, SshError> {
        unreachable!()
    }
    async fn create_dir(&mut self, _path: &str) -> Result<(), SshError> {
        unreachable!("diese Tests legen kein Verzeichnis an")
    }

    async fn create_file_exclusive(&mut self, _path: &str) -> Result<(), SshError> {
        unreachable!()
    }

    async fn create_file_exclusive_writer(
        &mut self,
        _: &str,
    ) -> Result<Box<dyn ssh_manager_core::ssh::ExclusiveFileWriter>, ssh_manager_core::ssh::SshError>
    {
        unreachable!()
    }
    async fn create_private_file_writer(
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
    async fn remove_dir(&mut self, _path: &str) -> Result<(), SshError> {
        unreachable!("diese Tests löschen kein Verzeichnis")
    }

    async fn set_owner(&mut self, _path: &str, _uid: u32, _gid: u32) -> Result<(), SshError> {
        unreachable!()
    }
    async fn set_permissions(&mut self, _path: &str, _mode: u32) -> Result<(), SshError> {
        unreachable!("diese Tests ändern keine Rechte")
    }
}

struct NoTransport;
#[async_trait]
impl SshTransport for NoTransport {
    async fn execute(&mut self, _command: &str) -> Result<CommandOutput, SshError> {
        unreachable!("diese Tests führen kein Kommando aus")
    }
    async fn open_shell(&mut self, _size: PtySize) -> Result<Box<dyn InteractiveShell>, SshError> {
        unreachable!()
    }
    async fn disconnect(&mut self) -> Result<(), SshError> {
        Ok(())
    }
}

// --- Aufbau ------------------------------------------------------------------

/// Sitzung und beide Kanäle. Der **erhöhte** Kanal ist immer eingetragen,
/// damit dieselbe Sitzung beide Wege aus A1.4 abdeckt; welcher benutzt wird,
/// entscheidet der Kanal, den der Test mitgibt.
struct Setup {
    registry: Arc<ElevatedSftpRegistry>,
    session_id: SessionId,
    session: Arc<Session>,
    /// Issue #134: this test's edit-copy root, never the real user cache.
    /// The guard removes it even when the test panics.
    edit_root: tempfile::TempDir,
}

async fn setup(normal: MismatchSftp, elevated: MismatchSftp) -> Setup {
    let session = Arc::new(app_logic::test_support::session_with_transport(Box::new(
        NoTransport,
    )));
    session.set_sftp_for_tests(Box::new(normal)).await;

    let sessions = Arc::new(SessionManager::new());
    let session_id = SessionId::new_v4();
    sessions.insert(session_id, session.clone());

    let registry = Arc::new(ElevatedSftpRegistry::default());
    registry.insert_for_tests(
        session_id,
        ElevatedSftp {
            target_user: "root".to_string(),
            sudo_auth: Default::default(),
            server_logging: false,
            sftp: Box::new(elevated),
        },
    );

    Setup {
        registry,
        session_id,
        session,
        edit_root: tempfile::tempdir().unwrap(),
    }
}

impl Setup {
    /// The edit-session directory of this session below the test's root.
    fn edit_dir(&self) -> std::path::PathBuf {
        edit_session_dir_in(Some(self.edit_root.path()), self.session_id).unwrap()
    }

    fn normal_channel(&self) -> BrowserChannel {
        BrowserChannel::for_tests(&self.registry, self.session_id, None)
    }

    fn elevated_channel(&self) -> BrowserChannel {
        BrowserChannel::for_tests(&self.registry, self.session_id, Some("root".to_string()))
    }
}

/// Ein Kanal, der nie angefasst werden darf — belegt in jedem Test, dass die
/// Grenze auf dem benutzten Kanal greift und nicht versehentlich auf dem
/// anderen.
fn untouched() -> MismatchSftp {
    MismatchSftp::claiming(0, 0)
}

/// Spec 0086, A1.1: die Ablehnung ist **wörtlich** dieselbe, egal ob sie aus
/// der `stat`-Vorabprüfung oder aus der Prüfung nach dem Lesen kommt.
const TOO_LARGE_FOR_CLIPBOARD: &str =
    "Datei ist größer als 256 KB — zu groß zum Kopieren in die Zwischenablage";

fn assert_too_large_for_clipboard(result: CommandResult<String>) {
    let err = result.expect_err("eine zu große Datei darf nicht ausgeliefert werden");
    assert_eq!(
        err.message, TOO_LARGE_FOR_CLIPBOARD,
        "die Meldung muss wörtlich die der `stat`-Ablehnung sein (A1.1)"
    );
    // Issue #655: the frontend names the reason from the code.
    assert_eq!(err.code, Some("SFTP_PREVIEW_TOO_LARGE"));
}

/// Spec 0086, A1.2: `TOO_LARGE_FOR_EDITING` nennt
/// „50 MB" als festen Text, unabhängig von [`MAX_EDIT_OPEN_BYTES`] (die
/// Grenze ist in Tests ein Parameter, s. dortiger Doc-Kommentar). Ohne diesen
/// Test könnte eine künftige Änderung der Konstante still eine falsche Zahl
/// anzeigen lassen.
#[test]
fn test_the_rejection_message_names_the_actual_limit() {
    assert_eq!(MAX_EDIT_OPEN_BYTES, 50 * 1024 * 1024);
    assert!(
        TOO_LARGE_FOR_EDITING.contains("50 MB"),
        "Meldung und Konstante müssen dieselbe Grenze nennen, war: {TOO_LARGE_FOR_EDITING}"
    );
}

fn assert_too_large_for_editing(result: CommandResult<EditSessionDto>) {
    let err = result.expect_err("eine zu große Datei darf nicht lokal geöffnet werden");
    assert_eq!(
        err.message,
        "Datei ist größer als 50 MB — zu groß zum lokalen Öffnen. Bitte stattdessen herunterladen.",
        "die Meldung muss wörtlich die aus A1.2 sein"
    );
}

// --- T1–T3: „Dateiinhalt kopieren" (A1.1) -----------------------------------

/// Spec 0086, T1: `stat` meldet 100 Bytes, `read_file` liefert 256 KB + 1.
/// Vor dem Fix kam der ganze Inhalt zurück.
#[tokio::test]
async fn test_t1_a_file_that_grew_between_stat_and_read_is_rejected_after_reading() {
    let normal = MismatchSftp::claiming(100, (MAX_TEXT_PREVIEW_BYTES + 1) as usize);
    let s = setup(normal.clone(), untouched()).await;

    let result = with_browser_channel(
        s.session.clone(),
        s.normal_channel(),
        |session, channel| async move { read_text_impl(&session, &channel, "/t/grown.txt").await },
    )
    .await;

    assert_too_large_for_clipboard(result);
    assert_eq!(
        normal.ops(),
        vec![
            "stat /t/grown.txt".to_string(),
            format!(
                "read_file_capped /t/grown.txt limit={}",
                MAX_TEXT_PREVIEW_BYTES + 1
            )
        ],
        "die Vorabprüfung per `stat` bleibt, sie bestand hier nur"
    );
}

/// Spec 0086, T2: `stat` scheitert (blockiert das Lesen bewusst nicht),
/// `read_file` liefert 256 KB + 1 — dieselbe Ablehnung, derselbe Text.
#[tokio::test]
async fn test_t2_a_failing_stat_no_longer_lets_an_oversized_file_through() {
    let normal = MismatchSftp::new(
        StatResult::Fails,
        vec![b'x'; (MAX_TEXT_PREVIEW_BYTES + 1) as usize],
    );
    let s = setup(normal.clone(), untouched()).await;

    let result =
        with_browser_channel(
            s.session.clone(),
            s.normal_channel(),
            |session, channel| async move {
                read_text_impl(&session, &channel, "/t/unstattable.txt").await
            },
        )
        .await;

    assert_too_large_for_clipboard(result);
    assert_eq!(
        normal.read_calls(),
        1,
        "ein gescheitertes `stat` blockiert das Lesen weiter nicht — nur das \
         Ergebnis wird jetzt geprüft"
    );
    // Issue #1714: only a capped read with limit + 1, never the unbounded one.
    assert_eq!(
        normal.ops(),
        vec![
            "stat /t/unstattable.txt".to_string(),
            format!(
                "read_file_capped /t/unstattable.txt limit={}",
                MAX_TEXT_PREVIEW_BYTES + 1
            ),
        ]
    );
    assert_eq!(normal.bytes_served(), (MAX_TEXT_PREVIEW_BYTES + 1) as usize);
}

/// Spec 0086, T3: Absicherung gegen ein `>=` statt `>` — genau 256 KB
/// gültiges UTF-8 kommt weiter durch.
#[tokio::test]
async fn test_t3_exactly_the_limit_is_still_returned() {
    let content = vec![b'x'; MAX_TEXT_PREVIEW_BYTES as usize];
    let normal = MismatchSftp::new(StatResult::Size(MAX_TEXT_PREVIEW_BYTES), content.clone());
    let s = setup(normal, untouched()).await;

    let text = with_browser_channel(
        s.session.clone(),
        s.normal_channel(),
        |session, channel| async move { read_text_impl(&session, &channel, "/t/exact.txt").await },
    )
    .await
    .expect("genau 256 KB liegen noch innerhalb der Grenze");

    assert_eq!(text.len(), MAX_TEXT_PREVIEW_BYTES as usize);
}

// --- T4–T6: „Lokal öffnen" (A1.2/A1.3) --------------------------------------

/// Öffnet lokal im Editier-Kopien-Ordner des Tests (Issue #134: ein
/// temporäres Verzeichnis, das mit `Setup` verschwindet). Gibt zusätzlich
/// das Verzeichnis zurück, damit der Test prüfen kann, ob dort etwas
/// entstanden ist.
async fn open_for_editing(
    s: &Setup,
    channel: BrowserChannel,
    remote_path: &'static str,
    max_bytes: u64,
) -> (CommandResult<EditSessionDto>, std::path::PathBuf) {
    let session_id = s.session_id;
    let edit_root = s.edit_root.path().to_path_buf();
    let result = with_browser_channel(
        s.session.clone(),
        channel,
        move |session, channel| async move {
            open_for_editing_impl(
                &session,
                &channel,
                Some(&edit_root),
                session_id,
                remote_path,
                max_bytes,
            )
            .await
        },
    )
    .await;
    (result, s.edit_dir())
}

/// Spec 0086, T4: `stat` meldet 50 MB + 1 — abgelehnt **vor** dem Lesen, und
/// im Editier-Temp-Verzeichnis entsteht nichts.
#[tokio::test]
async fn test_t4_a_file_stat_already_reports_as_too_large_is_never_read() {
    let normal = MismatchSftp::claiming(MAX_EDIT_OPEN_BYTES + 1, 0);
    let s = setup(normal.clone(), untouched()).await;

    let (result, dir) =
        open_for_editing(&s, s.normal_channel(), "/t/huge.bin", MAX_EDIT_OPEN_BYTES).await;

    assert_too_large_for_editing(result);
    assert_eq!(
        normal.read_calls(),
        0,
        "eine per `stat` erkennbar zu große Datei darf nicht erst übertragen werden"
    );
    assert!(
        !dir.exists(),
        "bei einer Ablehnung entsteht kein Editier-Verzeichnis: {dir:?}"
    );
}

/// Spec 0086, T5/A1.3: `stat` meldet 10 Bytes, gelesen wird mehr als erlaubt
/// — abgelehnt **nach** dem Lesen, ohne lokale Datei. Eine dort schon
/// liegende Kopie aus einem früheren „Lokal öffnen" bleibt byte-gleich.
///
/// Die Grenze kommt als Parameter (T5 erlaubt das ausdrücklich, s. ADR 0080):
/// ein echter 50-MB-Puffer je Fall wäre reine Laufzeit ohne zusätzliche
/// Aussage — geprüft wird der Vergleich, nicht die Zahl.
#[tokio::test]
async fn test_t5_a_file_that_grew_between_stat_and_read_leaves_no_local_copy() {
    const LIMIT: u64 = 64;
    let normal = MismatchSftp::claiming(10, LIMIT as usize + 1);
    let s = setup(normal.clone(), untouched()).await;

    // Eine Kopie aus einem früheren „Lokal öffnen" derselben Datei.
    let dir = s.edit_dir();
    tokio::fs::create_dir_all(&dir).await.unwrap();
    let existing = dir.join("grown.conf");
    tokio::fs::write(&existing, b"FRUEHERE-KOPIE")
        .await
        .unwrap();

    let (result, _) = open_for_editing(&s, s.normal_channel(), "/t/grown.conf", LIMIT).await;

    assert_too_large_for_editing(result);
    assert_eq!(
        normal.read_calls(),
        1,
        "gelesen wurde — abgelehnt wird danach, am tatsächlichen Inhalt"
    );
    // Issue #1714: the read is bounded to limit + 1, never the whole file.
    assert_eq!(
        normal.ops(),
        vec![
            "stat /t/grown.conf".to_string(),
            format!("read_file_capped /t/grown.conf limit={}", LIMIT + 1),
        ]
    );
    assert_eq!(
        tokio::fs::read(&existing).await.unwrap(),
        b"FRUEHERE-KOPIE".to_vec(),
        "die frühere Kopie darf nicht überschrieben werden (A1.3)"
    );
}

/// Spec 0086, T5/A1.3, Issue #1714: a grown file without an earlier copy
/// leaves no edit directory at all.
#[tokio::test]
async fn test_t5_a_grown_file_creates_no_edit_directory() {
    const LIMIT: u64 = 64;
    let normal = MismatchSftp::claiming(10, LIMIT as usize + 1);
    let s = setup(normal, untouched()).await;

    let (result, dir) = open_for_editing(&s, s.normal_channel(), "/t/grown.conf", LIMIT).await;

    assert_too_large_for_editing(result);
    assert!(!dir.exists(), "no edit directory may be created: {dir:?}");
}

/// Spec 0086, T6: Absicherung gegen ein `>=` statt `>` — genau die Grenze
/// wird geöffnet. Beide Prüfungen einzeln: die per `stat` mit der **echten**
/// Konstante (`stat` meldet genau 50 MB, gelesen wird wenig), die nach dem
/// Lesen mit der parametrisierten Grenze.
#[tokio::test]
async fn test_t6_exactly_the_limit_is_still_opened_at_both_checks() {
    // (a) `stat` meldet genau 50 MB — die Vorabprüfung darf nicht greifen.
    let at_limit_by_stat = MismatchSftp::claiming(MAX_EDIT_OPEN_BYTES, 11);
    let s = setup(at_limit_by_stat, untouched()).await;
    let (result, _) = open_for_editing(
        &s,
        s.normal_channel(),
        "/t/at-limit.conf",
        MAX_EDIT_OPEN_BYTES,
    )
    .await;
    result.expect("genau 50 MB laut `stat` liegen noch innerhalb der Grenze");

    // (b) gelesen werden genau `LIMIT` Bytes — die Prüfung danach darf nicht
    // greifen.
    const LIMIT: u64 = 64;
    let at_limit_by_content = MismatchSftp::claiming(10, LIMIT as usize);
    let s = setup(at_limit_by_content, untouched()).await;
    let (result, _) =
        open_for_editing(&s, s.normal_channel(), "/t/at-limit-read.conf", LIMIT).await;
    let dto = result.expect("genau die Grenze an gelesenen Bytes liegt noch darin");
    assert_eq!(
        tokio::fs::read(&dto.local_path).await.unwrap().len(),
        LIMIT as usize
    );
}

// --- T7: A1.4, beide Grenzen gelten auch erhöht -----------------------------

/// Spec 0086, T7/A1.4: T1 über den **erhöhten** Kanal. Die Grenze sitzt im
/// gemeinsamen Befehlsrumpf, nicht am Kanal — der normale Kanal derselben
/// Sitzung wird dabei nie angefasst.
#[tokio::test]
async fn test_t7_the_clipboard_limit_also_holds_on_the_elevated_channel() {
    let normal = untouched();
    let elevated = MismatchSftp::claiming(100, (MAX_TEXT_PREVIEW_BYTES + 1) as usize);
    let s = setup(normal.clone(), elevated.clone()).await;

    let result =
        with_browser_channel(
            s.session.clone(),
            s.elevated_channel(),
            |session, channel| async move {
                read_text_impl(&session, &channel, "/root/grown.txt").await
            },
        )
        .await;

    assert_too_large_for_clipboard(result);
    assert_eq!(elevated.read_calls(), 1);
    assert!(
        normal.ops().is_empty(),
        "der normale Kanal darf dabei nie berührt werden, war: {:?}",
        normal.ops()
    );
}

/// Spec 0086, T7/A1.4: T4 über den **erhöhten** Kanal.
#[tokio::test]
async fn test_t7_the_editing_limit_also_holds_on_the_elevated_channel() {
    let normal = untouched();
    let elevated = MismatchSftp::claiming(MAX_EDIT_OPEN_BYTES + 1, 0);
    let s = setup(normal.clone(), elevated.clone()).await;

    let (result, dir) = open_for_editing(
        &s,
        s.elevated_channel(),
        "/root/huge.bin",
        MAX_EDIT_OPEN_BYTES,
    )
    .await;

    assert_too_large_for_editing(result);
    assert_eq!(
        elevated.read_calls(),
        0,
        "auch erhöht wird eine per `stat` erkennbar zu große Datei nicht übertragen"
    );
    assert!(!dir.exists(), "auch erhöht entsteht nichts lokal: {dir:?}");
    assert!(
        normal.ops().is_empty(),
        "der normale Kanal darf dabei nie berührt werden, war: {:?}",
        normal.ops()
    );
}

// --- Issue #357: „Dateiinhalt kopieren" bis 50 MB (A1.1, A1.5) ---------------

const MB: usize = 1024 * 1024;
const COPY_LIMIT: usize = 50 * MB;

type Progress = std::sync::Arc<StdMutex<Vec<CopyContentProgress>>>;

async fn copy(
    s: &Setup,
    channel: BrowserChannel,
    path: &'static str,
    cancel: std::sync::Arc<tokio::sync::Notify>,
    on_report: impl Fn(&CopyContentProgress) + Send + Sync + 'static,
) -> (CommandResult<String>, Progress) {
    let seen: Progress = Default::default();
    let seen_in = seen.clone();
    let result = with_browser_channel(s.session.clone(), channel, |session, channel| async move {
        let mut report = |p: CopyContentProgress| {
            on_report(&p);
            seen_in.lock().unwrap().push(p);
        };
        copy_content_impl(
            &session,
            &channel,
            path,
            MAX_COPY_CONTENT_BYTES,
            &cancel,
            &mut report,
        )
        .await
    })
    .await;
    (result, seen)
}

async fn copy_plain(s: &Setup, channel: BrowserChannel) -> CommandResult<String> {
    copy(s, channel, "/t/big.txt", Default::default(), |_| {})
        .await
        .0
}

#[test]
fn test_copy_limit_is_50_mib() {
    assert_eq!(MAX_COPY_CONTENT_BYTES, 50 * 1024 * 1024);
    // Die Vorschau-Grenze bleibt unverändert.
    assert_eq!(MAX_TEXT_PREVIEW_BYTES, 256 * 1024);
}

#[tokio::test]
async fn test_copy_10_mb_file_is_returned_completely() {
    let normal = MismatchSftp::claiming(10 * MB as u64, 10 * MB);
    let s = setup(normal, untouched()).await;
    let text = copy_plain(&s, s.normal_channel()).await.unwrap();
    assert_eq!(text.len(), 10 * MB);
}

#[tokio::test]
async fn test_copy_exactly_50_mb_is_allowed_and_one_more_byte_is_rejected_on_both_channels() {
    for elevated in [false, true] {
        let ok = MismatchSftp::claiming(COPY_LIMIT as u64, COPY_LIMIT);
        let too_big = MismatchSftp::claiming(COPY_LIMIT as u64 + 1, COPY_LIMIT + 1);
        for (sftp, expect_ok) in [(ok, true), (too_big, false)] {
            let s = if elevated {
                setup(untouched(), sftp).await
            } else {
                setup(sftp, untouched()).await
            };
            let channel = if elevated {
                s.elevated_channel()
            } else {
                s.normal_channel()
            };
            let result = copy_plain(&s, channel).await;
            if expect_ok {
                assert_eq!(result.unwrap().len(), COPY_LIMIT, "elevated={elevated}");
            } else {
                let err = result.expect_err("50 MB + 1 muss abgelehnt werden");
                assert_eq!(
                    err.code,
                    Some("SFTP_CONTENT_TOO_LARGE"),
                    "elevated={elevated}"
                );
            }
        }
    }
}

/// Wächst die Datei nach `stat` (oder meldet `stat` sie kleiner), greift die
/// Prüfung am gelesenen Inhalt.
#[tokio::test]
async fn test_copy_rejects_a_file_that_grew_after_stat() {
    let normal = MismatchSftp::claiming(100, COPY_LIMIT + 1);
    let s = setup(normal, untouched()).await;
    let err = copy_plain(&s, s.normal_channel()).await.unwrap_err();
    assert_eq!(err.code, Some("SFTP_CONTENT_TOO_LARGE"));
}

/// `stat` scheitert, die Datei hat 60 MB: abgelehnt, nach höchstens
/// Grenze + 1 gelesenen Bytes.
#[tokio::test]
async fn test_copy_with_failing_stat_reads_at_most_limit_plus_one_byte() {
    let normal = MismatchSftp::new(StatResult::Fails, vec![b'x'; 60 * MB]);
    let s = setup(normal.clone(), untouched()).await;
    let err = copy_plain(&s, s.normal_channel()).await.unwrap_err();
    assert_eq!(err.code, Some("SFTP_CONTENT_TOO_LARGE"));
    assert_eq!(normal.bytes_served(), COPY_LIMIT + 1);
}

/// `stat` meldet schon zu viel: gar nicht erst lesen.
#[tokio::test]
async fn test_copy_rejects_by_stat_without_reading() {
    let normal = MismatchSftp::claiming(COPY_LIMIT as u64 + 1, 10);
    let s = setup(normal.clone(), untouched()).await;
    let err = copy_plain(&s, s.normal_channel()).await.unwrap_err();
    assert_eq!(err.code, Some("SFTP_CONTENT_TOO_LARGE"));
    assert_eq!(normal.read_calls(), 0);
}

#[tokio::test]
async fn test_copy_keeps_the_not_a_text_file_message() {
    let normal = MismatchSftp::new(StatResult::Size(2), vec![0xff, 0xfe]);
    let s = setup(normal, untouched()).await;
    let err = copy_plain(&s, s.normal_channel()).await.unwrap_err();
    assert_eq!(
        err.message,
        "Datei ist keine Textdatei (kein gültiges UTF-8)"
    );
}

#[tokio::test]
async fn test_copy_reports_progress_with_the_stat_size_as_total() {
    let normal = MismatchSftp::claiming(6 * MB as u64, 6 * MB);
    let s = setup(normal, untouched()).await;
    let (result, seen) = copy(
        &s,
        s.normal_channel(),
        "/t/big.txt",
        Default::default(),
        |_| {},
    )
    .await;
    assert_eq!(result.unwrap().len(), 6 * MB);
    let seen = seen.lock().unwrap();
    assert_eq!(
        seen.last().map(|p| (p.done, p.total)),
        Some((6 * MB as u64, Some(6 * MB as u64)))
    );
}

/// Abbruch mitten im Lesen: nichts wird geliefert, der Fehler trägt den
/// Abbruch-Code.
#[tokio::test]
async fn test_copy_cancel_stops_the_read_and_returns_no_content() {
    let normal = MismatchSftp::claiming(6 * MB as u64, 6 * MB).hanging();
    let s = setup(normal, untouched()).await;
    let cancel = std::sync::Arc::new(tokio::sync::Notify::new());
    let trigger = cancel.clone();
    let (result, seen) = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        copy(&s, s.normal_channel(), "/t/big.txt", cancel, move |_| {
            trigger.notify_one()
        }),
    )
    .await
    .expect("der Abbruch muss den hängenden Lesevorgang beenden");
    let err = result.expect_err("ein abgebrochenes Kopieren liefert keinen Inhalt");
    assert_eq!(err.code, Some("SFTP_COPY_CANCELLED"));
    assert!(!seen.lock().unwrap().is_empty());
}

/// Spec 0054, part 4: the edit copy of a type the system would run is
/// reported as such (the frontend then refuses the default application);
/// ordinary content is not. The copy carries the download mark (macOS
/// quarantine, Windows `Zone.Identifier`).
#[tokio::test]
async fn test_open_locally_reports_program_types_and_marks_the_copy() {
    let s = setup(MismatchSftp::claiming(10, 10), untouched()).await;
    let (result, _) = open_for_editing(&s, s.normal_channel(), "/t/tool.JAR", 64).await;
    let dto = result.expect("opened");
    assert_eq!(dto.program_type.as_deref(), Some(".jar"));
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("/usr/bin/xattr")
            .args(["-p", "com.apple.quarantine", &dto.local_path])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    }
    #[cfg(windows)]
    {
        let zone = std::fs::read_to_string(format!("{}:Zone.Identifier", dto.local_path))
            .expect("Zone.Identifier stream");
        assert!(zone.contains("ZoneId=3"), "{zone}");
    }

    let s = setup(MismatchSftp::claiming(10, 10), untouched()).await;
    let (result, _) = open_for_editing(&s, s.normal_channel(), "/t/app.conf", 64).await;
    assert_eq!(result.expect("opened").program_type, None);
}
