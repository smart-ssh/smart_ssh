use super::*;
use app_logic::error::ResultCodeExt;

// --- Spec 0054, Teil 4: "Lokal öffnen -> bearbeiten -> Upload anbieten" ----
//
// Download in ein **kontrolliertes** Temp-Verzeichnis (Spec-Wortlaut: "nicht
// irgendwo — ein definiertes Temp-Verzeichnis der App"), das eigentliche
// "mit lokalem Programm öffnen" läuft über das Backend-Kommando
// `open_edit_copy` (unten): es leitet den Typ selbst ab und liest das für
// den Typ gesetzte Programm aus den Einstellungen; die Webview hat kein
// `opener:allow-open-path`. Die lokale Änderungserkennung
// (Datei-Watcher) läuft als Polling auf `local_file_mtime` im Frontend
// statt über einen nativen Dateisystem-Watcher (z. B. `notify`-Crate): für
// eine einzelne, während einer aktiven Bearbeitung beobachtete Datei ist
// ein Poll-Intervall im Sekundenbereich unauffällig genug, um dafür keine
// neue, plattformübergreifend nicht triviale native Abhängigkeit
// einzuführen — s. ADR zu dieser Spec.

/// Basisordner für alle Editier-Temp-Dateien EINER Session — eigener
/// Unterordner pro `session_id`, damit `disconnect()` (`commands/chat.rs`, räumt über `sessions.rs` auf) beim
/// Trennen der Verbindung gezielt genau diese und keine fremden
/// Editier-Sessions aufräumen kann ("Temp aufräumen bei Session-Ende
/// spätestens", Spec 0054 Teil 4, Punkt 6).
///
/// Issue #93: liegt im Editier-Kopien-Ordner **dieser Instanz** (je
/// Datenverzeichnis, s. [`crate::edit_copies`]), den der Start von
/// Überbleibseln eines abgestürzten Prozesses befreit.
pub(crate) fn edit_session_dir(session_id: SessionId) -> CommandResult<std::path::PathBuf> {
    edit_session_dir_in(crate::edit_copies::instance_root().as_deref(), session_id)
}

/// [`edit_session_dir`] below an explicitly given edit-copy root (`None` =
/// the OS reports no cache directory, which stays an error here).
///
/// Issue #134: the root is a **parameter** of every `*_impl` function that
/// derives an edit-session directory (`authorize_local_path`,
/// `open_for_editing_impl`, `close_edit_session_impl`, …), and each Tauri
/// command passes [`crate::edit_copies::instance_root`]. Tests pass a `tempfile::tempdir()` of their
/// own instead, so they never touch the real user cache, and the guard
/// removes it even when a test panics. Chosen over a settable test
/// override: a parameter has no process-global (or thread-local) state one
/// test could change under another running in parallel, and nothing
/// test-specific is compiled into the production build — the commands
/// simply have no other value to pass.
pub(super) fn edit_session_dir_in(
    edit_root: Option<&std::path::Path>,
    session_id: SessionId,
) -> CommandResult<std::path::PathBuf> {
    let root = edit_root
        .ok_or("Kein Cache-Verzeichnis gefunden")
        .or_code("NO_CACHE_DIR")?;
    Ok(root.join(session_id.to_string()))
}

/// Spec 0086, A1.2: Obergrenze für „Lokal öffnen". Bewusst eine **eigene**
/// Konstante ohne gemeinsamen Code mit [`MAX_TEXT_PREVIEW_BYTES`] oder dem
/// KI-Lesepfad (A1.4) — die Begründung am Doc-Kommentar von
/// `MAX_TEXT_PREVIEW_BYTES` gilt hier genauso, und inhaltlich sind es zwei
/// verschiedene Fragen: was sinnvoll in die Zwischenablage passt, und was
/// sinnvoll in einen lokalen Editor geladen wird.
pub(super) const MAX_EDIT_OPEN_BYTES: u64 = 50 * 1024 * 1024;

/// Spec 0086, A1.2: der Wortlaut der Ablehnung, wörtlich aus der Spec.
/// Fester Text statt aus [`MAX_EDIT_OPEN_BYTES`] formatiert, weil der Wert
/// in Tests als Parameter kleiner gesetzt wird (s.
/// [`open_for_editing_impl`]) — ein formatierter Text würde dort eine
/// Grenze nennen, die es im Produktivbetrieb nicht gibt.
pub(super) const TOO_LARGE_FOR_EDITING: &str =
    "Datei ist größer als 50 MB — zu groß zum lokalen Öffnen. Bitte stattdessen herunterladen.";

/// Spec 0054, Teil 4, Punkt 1: Download in das kontrollierte
/// Editier-Temp-Verzeichnis dieser Session. Ein erneutes Öffnen derselben
/// Remote-Datei überschreibt die lokale Kopie einfach mit dem aktuellen
/// Remote-Inhalt (keine zweite, veraltete Kopie unter neuem Namen) — wer
/// eine bereits laufende Bearbeitung fortsetzen will, nutzt die
/// weiterhin geöffnete Anwendung, nicht einen erneuten "Lokal öffnen"-Klick.
///
/// Spec 0086, A1.2: Dateien über [`MAX_EDIT_OPEN_BYTES`] werden abgelehnt —
/// vor dem Lesen, wenn `stat` die Größe schon zeigt, sonst nach dem Lesen.
#[tauri::command]
pub async fn sftp_open_for_editing(
    state: State<'_, AppState>,
    elevated: State<'_, ElevatedSftpRegistry>,
    session_id: SessionId,
    remote_path: String,
    elevated_user: Option<String>,
) -> CommandResult<EditSessionDto> {
    let edit_root = crate::edit_copies::instance_root();
    run_browser_command(
        &state,
        elevated.inner(),
        session_id,
        elevated_user,
        |session, channel| async move {
            open_for_editing_impl(
                &session,
                &channel,
                edit_root.as_deref(),
                session_id,
                &remote_path,
                MAX_EDIT_OPEN_BYTES,
            )
            .await
        },
    )
    .await
}

/// `max_bytes` ist ein Parameter statt direkt [`MAX_EDIT_OPEN_BYTES`]
/// (Spec 0086, T5): die Prüfung **nach** dem Lesen ließe sich sonst nur mit
/// einem echten 50-MB-Puffer je Testfall abdecken. Der Produktivpfad
/// (`sftp_open_for_editing` oben) gibt immer die echte Konstante mit und ist
/// der einzige **produktive** Aufrufer; die übrigen Aufrufstellen liegen in
/// `revocation_tests.rs` (ebenfalls mit der echten Konstante) und
/// `size_limit_tests.rs` (mit kleinen Werten) — s. ADR 0080.
///
/// `edit_root`: s. [`edit_session_dir_in`] (Issue #134).
pub(super) async fn open_for_editing_impl(
    session: &Session,
    channel: &BrowserChannel,
    edit_root: Option<&std::path::Path>,
    session_id: SessionId,
    remote_path: &str,
    max_bytes: u64,
) -> CommandResult<EditSessionDto> {
    let file_name = file_name_of(remote_path);
    // Zip-Slip-Schutz (s. `safe_local_segment`-Doc-Kommentar) — auch hier
    // landet ein transitiv server-kontrollierter Name als lokales
    // Pfadsegment.
    safe_local_segment(&file_name)?;

    let (bytes, remote_modified) = {
        let mut guard = lock_browser_sftp(session, channel).await;
        let mut sftp = guard.sftp().await?;
        // Zwei Operationen: ein Widerruf dazwischen lässt die Datei
        // ungelesen (Spec 0085, A1.1/T6b).
        let entry = sftp.stat(remote_path).await?;
        // Spec 0086, A1.2: vor dem Lesen, wenn `stat` die Größe schon zeigt —
        // dann wird eine zu große Datei nicht erst komplett übertragen.
        if entry.size > max_bytes {
            return Err(CommandError::with_code(
                TOO_LARGE_FOR_EDITING,
                "SFTP_TOO_LARGE_FOR_EDITING",
            ));
        }
        // Bounded read: one byte over the limit is enough to detect "too large".
        let bytes = sftp
            .read_file_capped(remote_path, max_bytes.saturating_add(1), &mut |_| {})
            .await?;
        (bytes, entry.modified.map(|dt| dt.to_rfc3339()))
    };

    // Spec 0086, A1.2/A1.3: und nach dem Lesen, denn die `stat`-Größe oben
    // ist keine Zusage — die Kanal-Sperre wird je Operation genommen (Spec
    // 0085, A1.3; ADR 0078 §1), die Datei kann zwischen `stat` und dem
    // Lesen gewachsen sein. Die Prüfung steht **vor** jedem
    // Schreibzugriff ins Temp-Verzeichnis: bei einer Ablehnung entsteht dort
    // weder Datei noch Verzeichnis, und eine aus einem früheren „Lokal
    // öffnen" schon liegende Kopie bleibt unverändert (A1.3).
    if bytes.len() as u64 > max_bytes {
        return Err(CommandError::with_code(
            TOO_LARGE_FOR_EDITING,
            "SFTP_TOO_LARGE_FOR_EDITING",
        ));
    }

    let dir = edit_session_dir_in(edit_root, session_id)?;
    let local_path = dir.join(&file_name);
    let local_path_for_write = local_path.clone();
    // Spec 0067, A5: `0700`/`0600` auf Unix, s. `write_edit_copy`.
    tokio::task::spawn_blocking(move || {
        crate::edit_copies::write_edit_copy(&dir, &local_path_for_write, &bytes)
    })
    .await
    .map_err(|e| {
        app_logic::error::CommandError::with_code(
            format!("Hintergrund-Task für lokalen Download fehlgeschlagen: {e}"),
            "BACKGROUND_TASK_FAILED",
        )
    })??;

    Ok(EditSessionDto {
        local_path: local_path.to_string_lossy().into_owned(),
        remote_modified,
        program_type: app_logic::local_open::program_type(&file_name),
    })
}

/// Spec 0054, Teil 4, Punkt 3/4: Polling-Grundlage für die lokale
/// Änderungserkennung (s. Moduldoc-Kommentar oben zur Polling- statt
/// Watcher-Entscheidung). `Ok(None)` sowohl bei einer nicht (mehr)
/// existierenden Datei als auch bei einem sonstigen Lesefehler — für den
/// Aufrufer (reines "hat sich etwas geändert?"-Polling) ist "kein
/// verlässlicher Zeitstempel verfügbar" in beiden Fällen dieselbe
/// Situation, ein technischer Fehlerdialog dafür wäre für einen
/// Hintergrund-Poll unangemessen aufdringlich.
///
/// Issue #89: same rule as [`sftp_upload`]. A path outside every grant of
/// this session also yields `None` — for a background poll a refusal is the
/// same "no reliable timestamp", and answering `None` for both a missing
/// and a refused path keeps the command from telling the webview which
/// arbitrary paths exist. The refusal itself is logged by the grant check.
#[tauri::command]
pub async fn local_file_mtime(
    state: State<'_, AppState>,
    grants: State<'_, LocalPathGrants>,
    session_id: SessionId,
    local_path: String,
) -> CommandResult<Option<String>> {
    // Always `Ok` — `CommandResult` only because Tauri requires it for an
    // async command with borrowed `State` arguments.
    Ok(local_file_mtime_impl(
        &state.sessions,
        grants.inner(),
        crate::edit_copies::instance_root().as_deref(),
        session_id,
        &local_path,
    )
    .await)
}

pub(super) async fn local_file_mtime_impl(
    sessions: &SessionManager,
    grants: &LocalPathGrants,
    edit_root: Option<&std::path::Path>,
    session_id: SessionId,
    local_path: &str,
) -> Option<String> {
    let local_path =
        authorize_local_path(sessions, grants, edit_root, session_id, local_path).ok()?;
    tokio::task::spawn_blocking(move || {
        std::fs::metadata(local_path.as_path())
            .and_then(|m| m.modified())
            .ok()
    })
    .await
    .ok()
    .flatten()
    .map(chrono::DateTime::<chrono::Utc>::from)
    .map(|dt| dt.to_rfc3339())
}

/// Issue #679: upper bound for the in-app editor of an edit copy (Android has
/// no external editor to hand the copy to). Larger files are refused.
pub(super) const MAX_IN_APP_EDIT_BYTES: u64 = 2 * 1024 * 1024;

/// Resolves `local_path` to a file inside this session's own edit-copy
/// directory (nothing else — not any other granted path), canonicalised.
pub(super) fn in_app_edit_copy(
    sessions: &SessionManager,
    edit_root: Option<&std::path::Path>,
    session_id: SessionId,
    local_path: &str,
) -> CommandResult<std::path::PathBuf> {
    if sessions.get(session_id).is_none() {
        return Err(app_logic::local_path_grants::local_path_not_granted());
    }
    let dir = edit_session_dir_in(edit_root, session_id)?
        .canonicalize()
        .map_err(|_| app_logic::local_path_grants::local_path_not_granted())?;
    let canonical = std::path::Path::new(local_path)
        .canonicalize()
        .map_err(|_| app_logic::local_path_grants::local_path_not_granted())?;
    if canonical.starts_with(&dir) && canonical.is_file() {
        Ok(canonical)
    } else {
        Err(app_logic::local_path_grants::local_path_not_granted())
    }
}

pub(super) fn read_edit_copy_text_impl(
    sessions: &SessionManager,
    edit_root: Option<&std::path::Path>,
    session_id: SessionId,
    local_path: &str,
    max: u64,
) -> CommandResult<String> {
    use std::io::Read;
    let path = in_app_edit_copy(sessions, edit_root, session_id, local_path)?;
    let mut text = String::new();
    std::fs::File::open(path)?
        .take(max + 1)
        .read_to_string(&mut text)
        .map_err(|_| {
            CommandError::with_code("The file is not valid UTF-8 text", "EDIT_COPY_NOT_TEXT")
        })?;
    if text.len() as u64 > max {
        return Err(CommandError::with_code(
            "The file is too large to edit here",
            "SFTP_TOO_LARGE_FOR_EDITING",
        ));
    }
    Ok(text)
}

pub(super) fn write_edit_copy_text_impl(
    sessions: &SessionManager,
    edit_root: Option<&std::path::Path>,
    session_id: SessionId,
    local_path: &str,
    content: &str,
    max: u64,
) -> CommandResult<()> {
    if content.len() as u64 > max {
        return Err(CommandError::with_code(
            "The text is too large to save here",
            "EDIT_COPY_TEXT_TOO_LARGE",
        ));
    }
    let path = in_app_edit_copy(sessions, edit_root, session_id, local_path)?;
    std::fs::write(path, content)?;
    Ok(())
}

/// Issue #679: text of an edit copy for the in-app editor (Android). Only a
/// file inside this session's edit-copy directory is accepted.
#[tauri::command]
pub async fn read_edit_copy_text(
    state: State<'_, AppState>,
    session_id: SessionId,
    local_path: String,
) -> CommandResult<String> {
    read_edit_copy_text_impl(
        &state.sessions,
        crate::edit_copies::instance_root().as_deref(),
        session_id,
        &local_path,
        MAX_IN_APP_EDIT_BYTES,
    )
}

/// Issue #679: saves the in-app editor's text into the edit copy. The
/// existing change detection then offers the upload as for any edit.
#[tauri::command]
pub async fn write_edit_copy_text(
    state: State<'_, AppState>,
    session_id: SessionId,
    local_path: String,
    content: String,
) -> CommandResult<()> {
    write_edit_copy_text_impl(
        &state.sessions,
        crate::edit_copies::instance_root().as_deref(),
        session_id,
        &local_path,
        &content,
        MAX_IN_APP_EDIT_BYTES,
    )
}

/// Spec 0054, part 4: opens this session's edit copy at `local_path` with
/// the program the user set for its type in the settings (read here from
/// the settings store) or, without one, the system's default application
/// and, if that fails, a plain text editor (`open_or_fall_back`).
/// The webview names only the copy as an argument of this command; the
/// program comes from the stored `fileTypeDefaultApps` setting. The webview
/// can still change that setting (`set_ui_preference`), so the program is
/// checked here too (`accepted_program`): a shell, interpreter, terminal,
/// scheduler, launcher, a script run by one of these, a program that cannot
/// be found or one in the app's own folders or the download folder is
/// refused. Any other program is started by its resolved path. The type is
/// derived again from the name on disk: a type the desktop would run,
/// install or follow never goes to the default application. The webview
/// itself has no permission to open paths.
#[tauri::command]
pub async fn open_edit_copy(
    app: AppHandle,
    state: State<'_, AppState>,
    session_id: SessionId,
    local_path: String,
) -> CommandResult<()> {
    use tauri_plugin_opener::OpenerExt;
    use tauri_plugin_store::StoreExt;
    let apps = app
        .store(crate::settings_store::settings_store_file())
        .ok()
        .and_then(|store| store.get(FILE_TYPE_APPS_KEY))
        .unwrap_or_default();
    let os = app_logic::local_open::DesktopOs::current();
    open_edit_copy_with(
        &state.sessions,
        crate::edit_copies::instance_root().as_deref(),
        session_id,
        &local_path,
        &apps,
        &crate::edit_copies::refused_program_dirs(),
        |path, open_with| {
            open_with_program_or_default(
                os,
                on_path,
                path,
                open_with,
                // Blocks for the report window (2 s) at most; the command
                // is user-initiated and rare, so a runtime worker waiting
                // that long is acceptable.
                |program, args, path| run_launcher(program, args, path, LAUNCHER_REPORT_WINDOW),
                |path, open_with| {
                    app.opener()
                        .open_path(path.to_string_lossy().into_owned(), open_with)
                        .map_err(|e| e.to_string())
                },
            )
        },
        text_editor_fallback(os),
        |editor, path| editor.run(path),
    )
}

/// The sequence behind [`open_edit_copy`]: resolve the copy and its program
/// (`edit_copy_to_open`), open it with `opener(path, program)` and, without a
/// set program, fall back to the text editor (`open_or_fall_back`). A type
/// the desktop would run without a set program is refused before `opener`
/// or `run` is called.
#[allow(clippy::too_many_arguments)]
pub(super) fn open_edit_copy_with<E>(
    sessions: &SessionManager,
    edit_root: Option<&std::path::Path>,
    session_id: SessionId,
    local_path: &str,
    apps: &serde_json::Value,
    refused_dirs: &[std::path::PathBuf],
    opener: impl FnOnce(&std::path::Path, Option<String>) -> Result<(), String>,
    fallback: Option<E>,
    run: impl FnOnce(&E, &std::path::Path) -> std::io::Result<()>,
) -> CommandResult<()> {
    let (path, open_with) = edit_copy_to_open(
        sessions,
        edit_root,
        session_id,
        local_path,
        apps,
        refused_dirs,
    )?;
    let program_set = open_with.is_some();
    let opened = opener(&path, open_with);
    open_or_fall_back(program_set, opened, fallback, |editor| run(editor, &path))
}

/// Starts `path`: a set program always goes to `plugin` with that program
/// and never to a launcher; only without a set program the default
/// application is started as `default_open_route` says (`launcher` for a
/// Linux launcher, otherwise `plugin` with no program).
pub(super) fn open_with_program_or_default(
    os: app_logic::local_open::DesktopOs,
    available: impl Fn(&str) -> bool,
    path: &std::path::Path,
    open_with: Option<String>,
    launcher: impl FnOnce(&'static str, &'static [&'static str], &std::path::Path) -> Result<(), String>,
    plugin: impl FnOnce(&std::path::Path, Option<String>) -> Result<(), String>,
) -> Result<(), String> {
    if open_with.is_none() {
        if let DefaultOpen::Launcher(program, args) = default_open_route(os, available) {
            return launcher(program, args, path);
        }
    }
    plugin(path, open_with)
}

/// How the default application is started (no program set for the type).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DefaultOpen {
    /// Through the opener plugin (macOS, Windows, WSL – the plugin tries the
    /// Windows shell first, so a type with a registered Windows program
    /// opens – and Linux without any known launcher).
    Plugin,
    /// Through this launcher, whose exit status is read.
    Launcher(&'static str, &'static [&'static str]),
}

/// Launchers tried in order on Linux.
const LINUX_LAUNCHERS: &[(&str, &[&str])] = &[
    ("xdg-open", &[]),
    ("gio", &["open"]),
    ("gnome-open", &[]),
    ("kde-open", &[]),
];

/// How to start the default application on `os`; `available(program)` tells
/// whether a launcher is installed. The plugin starts `xdg-open` detached
/// and reports success whether or not a handler exists, so on Linux the
/// launcher is started here; without any launcher the plugin is used as
/// before ("no launcher" is not "no handler"). WSL always uses the plugin,
/// which tries the Windows shell before any Linux launcher.
pub(super) fn default_open_route(
    os: app_logic::local_open::DesktopOs,
    available: impl Fn(&str) -> bool,
) -> DefaultOpen {
    use app_logic::local_open::DesktopOs;
    if !matches!(os, DesktopOs::Linux) {
        return DefaultOpen::Plugin;
    }
    LINUX_LAUNCHERS
        .iter()
        .find(|(program, _)| available(program))
        .map_or(DefaultOpen::Plugin, |&(program, args)| {
            DefaultOpen::Launcher(program, args)
        })
}

/// Whether `program` is a file in a `PATH` directory.
fn on_path(program: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| dir.join(program).is_file())
}

/// How long a launcher may take to report "no handler". A launcher that is
/// still running then has started an application (some desktops keep it
/// until the application exits), so that counts as opened.
const LAUNCHER_REPORT_WINDOW: std::time::Duration = std::time::Duration::from_secs(2);

/// Starts `program args… path` with no stdio and waits at most `window` for
/// it: an early non-zero exit means no application handles the type, an
/// early success or a still-running launcher means it was opened. The child
/// is reaped on its own thread.
pub(super) fn run_launcher(
    program: &str,
    args: &[&str],
    path: &std::path::Path,
    window: std::time::Duration,
) -> Result<(), String> {
    use std::process::Stdio;
    let mut child = std::process::Command::new(program)
        .args(args)
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait());
    });
    match rx.recv_timeout(window) {
        Ok(Ok(status)) => launcher_result(status.success(), &status.to_string()),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Ok(()),
    }
}

/// Maps the early exit of a launcher to the opener result.
pub(super) fn launcher_result(success: bool, status: &str) -> Result<(), String> {
    if success {
        Ok(())
    } else {
        Err(format!("launcher exited with {status}"))
    }
}

/// A fixed, system-provided plain text editor for content no program
/// claims (Spec 0054, part 4). Never a shell, an interpreter or a program
/// the file or the server names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TextEditorFallback {
    pub(super) program: std::path::PathBuf,
    pub(super) args: &'static [&'static str],
    /// Wait for the process to end (the macOS launcher returns at once; a
    /// text editor window stays open until the user closes it).
    wait: bool,
}

impl TextEditorFallback {
    fn run(&self, path: &std::path::Path) -> std::io::Result<()> {
        let mut command = std::process::Command::new(&self.program);
        command.args(self.args).arg(path);
        if !self.wait {
            return command.spawn().map(drop);
        }
        let status = command.status()?;
        status.success().then_some(()).ok_or_else(|| {
            std::io::Error::other(format!("text editor launcher exited with {status}"))
        })
    }
}

/// The text editor to try when the default application fails on `os`:
/// macOS the user's default text editor (`open -t`), Windows Notepad from
/// the system directory (not found through `PATH`). Linux has none: there
/// is no portable default text editor.
pub(super) fn text_editor_fallback(
    os: app_logic::local_open::DesktopOs,
) -> Option<TextEditorFallback> {
    use app_logic::local_open::DesktopOs;
    match os {
        DesktopOs::MacOs => Some(TextEditorFallback {
            program: "/usr/bin/open".into(),
            args: &["-t", "--"],
            wait: true,
        }),
        DesktopOs::Windows => {
            let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
            Some(TextEditorFallback {
                program: std::path::Path::new(&root)
                    .join("System32")
                    .join("notepad.exe"),
                args: &[],
                wait: false,
            })
        }
        DesktopOs::Linux | DesktopOs::Wsl => None,
    }
}

/// Result of opening the copy with the default application (`opened`; with
/// `program_set` the user's program was used) and, only without a set
/// program, of the text editor `fallback` tried when that failed. A failed
/// set program stays `OPEN_PATH_FAILED`; a default application and a
/// fallback that both fail (or no fallback) give `EDIT_COPY_NO_PROGRAM`,
/// the launcher text goes to the log only.
pub(super) fn open_or_fall_back<E>(
    program_set: bool,
    opened: Result<(), String>,
    fallback: Option<E>,
    run: impl FnOnce(&E) -> std::io::Result<()>,
) -> CommandResult<()> {
    let Err(reason) = opened else {
        return Ok(());
    };
    if program_set {
        return Err(CommandError::with_code(reason, "OPEN_PATH_FAILED"));
    }
    tracing::warn!(%reason, "default application could not open the edit copy");
    if let Some(editor) = fallback {
        match run(&editor) {
            Ok(()) => return Ok(()),
            Err(e) => tracing::warn!(error = %e, "text editor fallback failed"),
        }
    }
    Err(CommandError::with_code(
        "no program on this computer opens this file type",
        "EDIT_COPY_NO_PROGRAM",
    ))
}

/// Settings key of the programs per file type (Spec 0054, part 5).
const FILE_TYPE_APPS_KEY: &str = "fileTypeDefaultApps";

/// The canonical edit copy [`open_edit_copy`] may open and the program set
/// for its type in `apps` (`None`: the default application; otherwise the
/// resolved path of the program, see `accepted_program`), or why not. Without
/// a set program the default application only gets a copy that is no program
/// type by its name, and on Linux and WSL, unless the name ends in an
/// ordinary extension, by its first bytes (`program_type_of_copy`); a copy
/// that cannot be read is refused. A name without an extension or leading dot
/// has no type to set a program for, so a copy of that kind never opens (a
/// dotfile such as `.bashrc` is its own type and can get a program).
/// `refused_dirs` are folders a program may not lie in.
pub(super) fn edit_copy_to_open(
    sessions: &SessionManager,
    edit_root: Option<&std::path::Path>,
    session_id: SessionId,
    local_path: &str,
    apps: &serde_json::Value,
    refused_dirs: &[std::path::PathBuf],
) -> CommandResult<(std::path::PathBuf, Option<String>)> {
    let path = in_app_edit_copy(sessions, edit_root, session_id, local_path)?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let refused_dirs: Vec<&std::path::Path> = refused_dirs.iter().map(|d| d.as_path()).collect();
    // The resolved path goes to the opener, not the setting: the opener
    // would resolve the raw text by its own rules on Windows and macOS.
    let open_with = match app_logic::local_open::configured_app(apps, &name) {
        Some(program) => Some(
            app_logic::local_open::accepted_program(&program, &refused_dirs).ok_or_else(|| {
                CommandError::with_code(
                    "this program cannot be the program for a file type: it is a shell, \
                     interpreter, terminal, scheduler or launcher, not a plain program, is in \
                     the app's own folders or the download folder, or was not found",
                    "EDIT_COPY_PROGRAM_REFUSED",
                )
            })?,
        ),
        None => None,
    };
    if open_with.is_none() {
        // A refused type, by name or by the content of the copy; a copy
        // that cannot be read is refused too.
        let program_type = app_logic::local_open::program_type_of_copy(&name, &path)
            .map_err(CommandError::from)?;
        if let Some(program_type) = program_type {
            return Err(CommandError::with_code(
                format!("{program_type} files only open with a program set for that type"),
                "EDIT_COPY_PROGRAM_TYPE",
            ));
        }
    }
    Ok((path, open_with))
}

/// Spec 0054, Teil 4, Punkt 6: "Watcher stoppt, wenn der Nutzer den Flow
/// beendet; Temp-Datei aufräumen." Best-effort — eine bereits vom Nutzer
/// oder dem externen Programm gelöschte Datei ist kein Fehlerfall.
#[tauri::command]
pub async fn close_edit_session(session_id: SessionId, local_path: String) -> CommandResult<()> {
    close_edit_session_impl(
        crate::edit_copies::instance_root().as_deref(),
        session_id,
        &local_path,
    )
    .await
}

/// `edit_root`: s. [`edit_session_dir_in`] (Issue #134).
pub(super) async fn close_edit_session_impl(
    edit_root: Option<&std::path::Path>,
    session_id: SessionId,
    local_path: &str,
) -> CommandResult<()> {
    // Defense in depth (Spec 0054): the webview also renders AI-generated
    // chat content, so the command only deletes inside this session's own
    // edit folder, never an arbitrary path the frontend hands over.
    let dir = edit_session_dir_in(edit_root, session_id)?;
    let path = std::path::Path::new(local_path);
    // `Path::starts_with` compares components lexically: `<dir>/../x`
    // "starts with" `<dir>` but names a file outside of it. A `..`
    // component is never part of a path this app hands out, so it is
    // refused outright.
    if !path.starts_with(&dir)
        || path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(path_outside_edit_session_dir());
    }
    // A symlinked directory inside the session dir could still lead out of
    // it, so the parent is compared canonically. The file name itself is
    // not resolved: `remove_file` removes a symlink, never its target.
    let (Some(parent), Some(file_name)) = (path.parent(), path.file_name()) else {
        return Err(path_outside_edit_session_dir());
    };
    let (parent, dir) = match (
        tokio::fs::canonicalize(parent).await,
        tokio::fs::canonicalize(&dir).await,
    ) {
        (Ok(parent), Ok(dir)) => (parent, dir),
        // Nothing left to clean up: the folder (and so the file) is gone.
        (Err(e), _) | (_, Err(e)) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        (Err(e), _) | (_, Err(e)) => return Err(CommandError::from(e)),
    };
    if !parent.starts_with(&dir) {
        return Err(path_outside_edit_session_dir());
    }
    match tokio::fs::remove_file(parent.join(file_name)).await {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(CommandError::from(e)),
    }
}

fn path_outside_edit_session_dir() -> CommandError {
    CommandError::with_code(
        "Pfad liegt außerhalb des Editier-Temp-Ordners dieser Session",
        "EDIT_SESSION_PATH_OUTSIDE",
    )
}
