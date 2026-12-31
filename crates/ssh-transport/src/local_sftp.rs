//! `LocalFileSession`: lokale Implementierung von `SftpSession` (Spec
//! 0020, Abschnitt 3) für den lokalen Pseudo-Server (Spec 0032) — direkter
//! Zugriff über `tokio::fs` statt über das SFTP-Protokoll. Dieselbe
//! Trait-Grenze wie `RusshSftpSession`, deshalb ohne jede Änderung an der
//! KI-Zugriffskontrolle (Spec 0020, Abschnitt 4: `sftp-read`/`sftp-write`
//! laufen für beide Implementierungen identisch durch die Filter-Engine).

use std::path::{Component, Path, PathBuf};

use async_trait::async_trait;
use chrono::{DateTime, Utc};

use ssh_manager_core::ssh::{
    ChunkControl, ChunkSource, ExclusiveFileWriter, OpenFileAttributes, RemoteEntry, SftpSession,
    SshError, TransferEnd,
};

fn io_err(path: &str, err: std::io::Error) -> SshError {
    if err.kind() == std::io::ErrorKind::PermissionDenied {
        // Spec 0020, Abschnitt 4.3: dieselbe Variante wie bei einem SFTP-
        // Rechtefehler — löst in der App-Ebene denselben (für den lokalen
        // Pseudo-Server mangels hinterlegtem Sudo-Passwort typischerweise
        // "kein Fallback möglich"-Pfad aus, s. `write_via_sudo_fallback`),
        // kein separates Verhalten nötig.
        SshError::SftpPermissionDenied(format!("{path}: {err}"))
    } else if err.kind() == std::io::ErrorKind::NotFound {
        // Issue #1953: the same typed "nothing there" as the SFTP status.
        SshError::SftpNoSuchFile(format!("{path}: {err}"))
    } else {
        SshError::ChannelError(format!("{path}: {err}"))
    }
}

/// [`io_err`] for an open for writing: the local file system always answers,
/// so its other errors are refusals (issue #2270).
fn open_err(path: &str, err: std::io::Error) -> SshError {
    match io_err(path, err) {
        SshError::ChannelError(message) => SshError::SftpRefused(message),
        other => other,
    }
}

fn modified_time(metadata: &std::fs::Metadata) -> Option<DateTime<Utc>> {
    metadata.modified().ok().map(DateTime::<Utc>::from)
}

/// Unix: echte `uid`/`gid` des lokalen Dateisystem-Eintrags. Windows kennt
/// dieses Konzept nicht — dort bleiben beide `None`, genau wie die
/// `owner`/`group`-Namen (deren Auflösung bräuchte einen weiteren, hier
/// nicht vorhandenen Abhängigkeits-Aufwand für eine rein informative
/// Anzeige im lokalen Pseudo-Server, s. `crate::sftp`s Pendant für echtes
/// SFTP, das vom Server gelieferte Namen — falls vorhanden — unverändert
/// durchreicht).
fn owner_ids(metadata: &std::fs::Metadata) -> (Option<u32>, Option<u32>) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (Some(metadata.uid()), Some(metadata.gid()))
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        (None, None)
    }
}

/// Unix: tatsächliche `rwx`-Bits. Windows kennt dieses Konzept nicht (nur
/// ein Nur-Lesen-Flag) — dort ein plausibler fester Platzhalter, passend
/// zum tatsächlichen Nur-Lesen-Status, aber ohne den Anspruch, echte
/// ACL-Rechte abzubilden (die SFTP-`permissions`-Anzeige ist ohnehin nur
/// informativ, s. `crate::sftp`s Gegenstück für echtes SFTP, das dieselben
/// vom Server gelieferten Bits unverändert durchreicht).
fn permission_bits(metadata: &std::fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o7777
    }
    #[cfg(not(unix))]
    {
        if metadata.permissions().readonly() {
            0o444
        } else {
            0o644
        }
    }
}

/// Home directory of the user running the app, as the start directory of
/// the local pseudo-server (issue #10) — the counterpart of the login home
/// a real SFTP server resolves `"."` to. `None` if it cannot be determined;
/// callers then use the process cwd.
pub(crate) fn user_home_dir() -> Option<PathBuf> {
    std::env::home_dir().filter(|home| home.is_absolute())
}

/// Resolves `path` the way an SFTP server resolves a path against the login
/// home (issue #10): a relative path (including `"."` and `./…`) is joined
/// onto `home`; an absolute path — anything starting with a root or, on
/// Windows, a drive/UNC prefix — is returned unchanged. Without a known
/// `home` (and for the empty string) the path stays as it is, i.e. relative
/// to the process cwd.
pub(crate) fn resolve_against_home(home: Option<&Path>, path: &str) -> PathBuf {
    let raw = Path::new(path);
    let anchored = matches!(
        raw.components().next(),
        Some(Component::Prefix(_) | Component::RootDir)
    );
    match home {
        Some(home) if !anchored && !path.is_empty() => home.join(raw),
        _ => raw.to_path_buf(),
    }
}

pub struct LocalFileSession {
    /// Base for relative paths (issue #10), see [`resolve_against_home`].
    home: Option<PathBuf>,
}

impl LocalFileSession {
    pub fn new() -> Self {
        Self::with_home(user_home_dir())
    }

    /// Explicit home directory — lets tests inject a temporary directory
    /// instead of mutating the process environment, and lets
    /// `LocalTransport` hand over the home it already determined.
    pub(crate) fn with_home(home: Option<PathBuf>) -> Self {
        Self { home }
    }

    fn resolve(&self, path: &str) -> PathBuf {
        resolve_against_home(self.home.as_deref(), path)
    }

    /// `create_new` open (CREATE|EXCL): an existing name of any kind
    /// (file, directory, symlink) fails with `SftpAlreadyExists`. With
    /// `private`, the new file is for its owner only (Unix).
    async fn open_exclusive(&self, path: &str, private: bool) -> Result<tokio::fs::File, SshError> {
        let mut options = tokio::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        if private {
            options.mode(0o600);
        }
        #[cfg(not(unix))]
        let _ = private;
        match options.open(self.resolve(path)).await {
            Ok(file) => Ok(file),
            // Windows meldet „Zugriff verweigert" statt `AlreadyExists`, wenn
            // der Name ein Ordner ist — daher zählt auch, dass er existiert.
            Err(e)
                if e.kind() == std::io::ErrorKind::AlreadyExists
                    || tokio::fs::symlink_metadata(self.resolve(path))
                        .await
                        .is_ok() =>
            {
                Err(SshError::SftpAlreadyExists(path.to_string()))
            }
            Err(e) => Err(open_err(path, e)),
        }
    }
}

/// Writer over the handle of an exclusively created file (issue #1785) or of
/// a file opened for a full rewrite (issue #2270).
struct LocalExclusiveWriter {
    file: tokio::fs::File,
    path: String,
    /// Test seam (issue #2336): a real file system cannot be made to fail
    /// on sync in a unit test, so a test injects the error kind here.
    #[cfg(test)]
    sync_error: Option<std::io::ErrorKind>,
    /// Test seam (issue #2336): the descriptor is closed for real, then this
    /// error kind is reported instead of the close result.
    #[cfg(test)]
    close_error: Option<std::io::ErrorKind>,
}

/// Closes `file` and returns the close result. `Drop` would swallow an error
/// reported by close (quota or I/O errors on network and FUSE file systems),
/// and that must fail the backup. The descriptor is released even on error,
/// so there is no retry (a second close could hit a reused descriptor).
#[cfg(unix)]
#[expect(unsafe_code, reason = "libc::close to observe its result")]
fn close_reporting_errors(file: std::fs::File) -> std::io::Result<()> {
    use std::os::fd::IntoRawFd;
    let fd = file.into_raw_fd();
    // SAFETY: `fd` was just taken out of the owning `File`, so nothing else
    // closes it; it is closed exactly once here.
    if unsafe { libc::close(fd) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(windows)]
#[expect(unsafe_code, reason = "CloseHandle to observe its result")]
fn close_reporting_errors(file: std::fs::File) -> std::io::Result<()> {
    use std::os::windows::io::IntoRawHandle;
    let handle = file.into_raw_handle();
    // SAFETY: `handle` was just taken out of the owning `File`, so nothing
    // else closes it; it is closed exactly once here.
    if unsafe { windows_sys::Win32::Foundation::CloseHandle(handle.cast()) } != 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[async_trait]
impl ExclusiveFileWriter for LocalExclusiveWriter {
    async fn write(&mut self, offset: u64, data: &[u8]) -> Result<(), SshError> {
        use tokio::io::{AsyncSeekExt, AsyncWriteExt};
        self.file
            .seek(std::io::SeekFrom::Start(offset))
            .await
            .map_err(|e| io_err(&self.path, e))?;
        self.file
            .write_all(data)
            .await
            .map_err(|e| io_err(&self.path, e))
    }

    async fn attributes(&mut self) -> Result<OpenFileAttributes, SshError> {
        use tokio::io::AsyncWriteExt;
        self.file.flush().await.map_err(|e| io_err(&self.path, e))?;
        let metadata = self
            .file
            .metadata()
            .await
            .map_err(|e| io_err(&self.path, e))?;
        let (uid, gid) = owner_ids(&metadata);
        // Windows has no permission bits to keep.
        let permissions = cfg!(unix).then(|| permission_bits(&metadata));
        Ok(OpenFileAttributes {
            uid,
            gid,
            permissions,
        })
    }

    async fn set_owner(&mut self, uid: u32, gid: u32) -> Result<(), SshError> {
        #[cfg(unix)]
        {
            std::os::unix::fs::fchown(&self.file, Some(uid), Some(gid))
                .map_err(|e| io_err(&self.path, e))
        }
        #[cfg(not(unix))]
        {
            let _ = (uid, gid);
            Err(io_err(
                &self.path,
                std::io::Error::from(std::io::ErrorKind::Unsupported),
            ))
        }
    }

    async fn set_permissions(&mut self, mode: u32) -> Result<(), SshError> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            use tokio::io::AsyncWriteExt;
            // A later write would clear set-uid/set-gid again.
            self.file.flush().await.map_err(|e| io_err(&self.path, e))?;
            self.file
                .set_permissions(std::fs::Permissions::from_mode(mode))
                .await
                .map_err(|e| io_err(&self.path, e))
        }
        #[cfg(not(unix))]
        {
            let _ = mode;
            Err(io_err(
                &self.path,
                std::io::Error::from(std::io::ErrorKind::Unsupported),
            ))
        }
    }

    async fn finish(mut self: Box<Self>) -> Result<(), SshError> {
        use tokio::io::AsyncWriteExt;
        // Network and FUSE file systems often report quota or I/O errors only
        // on sync or close, so both steps must fail the backup (issue #2336).
        self.file.flush().await.map_err(|e| io_err(&self.path, e))?;
        let synced = self.file.sync_all().await;
        #[cfg(test)]
        let synced = match self.sync_error {
            Some(kind) => Err(std::io::Error::from(kind)),
            None => synced,
        };
        synced.map_err(|e| io_err(&self.path, e))?;
        let file = self.file.into_std().await;
        let closed = close_reporting_errors(file);
        #[cfg(test)]
        let closed = match self.close_error {
            Some(kind) => closed.and(Err(std::io::Error::from(kind))),
            None => closed,
        };
        closed.map_err(|e| io_err(&self.path, e))
    }
}

impl Default for LocalFileSession {
    fn default() -> Self {
        Self::new()
    }
}

fn local_entry(name: String, path: String, metadata: &std::fs::Metadata) -> RemoteEntry {
    let (uid, gid) = owner_ids(metadata);
    RemoteEntry {
        name,
        path,
        is_dir: metadata.is_dir(),
        size: metadata.len(),
        permissions: permission_bits(metadata),
        modified: modified_time(metadata),
        uid,
        gid,
        owner: None,
        group: None,
        is_symlink: metadata.file_type().is_symlink(),
        is_regular_file: Some(metadata.is_file()),
        size_reported: true,
    }
}

/// Entry for `path` itself: named by its last component, or the whole path.
fn path_entry(path: &str, metadata: &std::fs::Metadata) -> RemoteEntry {
    let name = Path::new(path)
        .file_name()
        .map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned());
    local_entry(name, path.to_string(), metadata)
}

#[async_trait]
impl SftpSession for LocalFileSession {
    async fn list_dir(&mut self, path: &str) -> Result<Vec<RemoteEntry>, SshError> {
        let mut read_dir = tokio::fs::read_dir(self.resolve(path))
            .await
            .map_err(|e| io_err(path, e))?;
        let mut entries = Vec::new();
        while let Some(entry) = read_dir.next_entry().await.map_err(|e| io_err(path, e))? {
            let metadata = entry.metadata().await.map_err(|e| io_err(path, e))?;
            entries.push(local_entry(
                entry.file_name().to_string_lossy().into_owned(),
                // From the caller's `path`, not `entry.path()` (resolved home
                // prefix): relative input stays relative (`"."` → `./name`).
                Path::new(path)
                    .join(entry.file_name())
                    .to_string_lossy()
                    .into_owned(),
                &metadata,
            ));
        }
        Ok(entries)
    }

    async fn read_file(&mut self, path: &str) -> Result<Vec<u8>, SshError> {
        tokio::fs::read(self.resolve(path))
            .await
            .map_err(|e| io_err(path, e))
    }

    async fn read_file_capped(
        &mut self,
        path: &str,
        max_bytes: u64,
        progress: &mut (dyn FnMut(u64) + Send),
    ) -> Result<Vec<u8>, SshError> {
        use tokio::io::AsyncReadExt;
        let file = tokio::fs::File::open(self.resolve(path))
            .await
            .map_err(|e| io_err(path, e))?;
        let mut reader = file.take(max_bytes);
        let mut out = Vec::new();
        let mut chunk = vec![0u8; 64 * 1024];
        loop {
            let n = reader.read(&mut chunk).await.map_err(|e| io_err(path, e))?;
            if n == 0 {
                break;
            }
            out.extend_from_slice(&chunk[..n]);
            progress(out.len() as u64);
        }
        Ok(out)
    }

    async fn write_file(&mut self, path: &str, content: &[u8]) -> Result<(), SshError> {
        tokio::fs::write(self.resolve(path), content)
            .await
            .map_err(|e| io_err(path, e))
    }

    async fn read_file_chunked(
        &mut self,
        path: &str,
        chunk_size: usize,
        on_chunk: &mut (dyn for<'a> FnMut(&'a [u8]) -> ChunkControl + Send),
    ) -> Result<TransferEnd, SshError> {
        use tokio::io::AsyncReadExt;
        let mut file = tokio::fs::File::open(self.resolve(path))
            .await
            .map_err(|e| io_err(path, e))?;
        let mut buf = vec![0u8; chunk_size.max(1)];
        loop {
            let n = file.read(&mut buf).await.map_err(|e| io_err(path, e))?;
            if n == 0 {
                return Ok(TransferEnd::Completed);
            }
            if on_chunk(&buf[..n]) == ChunkControl::Stop {
                return Ok(TransferEnd::Stopped);
            }
        }
    }

    async fn write_file_chunked(
        &mut self,
        path: &str,
        chunk_size: usize,
        next_chunk: &mut (dyn for<'a> FnMut(&'a mut [u8]) -> ChunkSource + Send),
    ) -> Result<TransferEnd, SshError> {
        use tokio::io::AsyncWriteExt;
        let mut file = tokio::fs::File::create(self.resolve(path))
            .await
            .map_err(|e| io_err(path, e))?;
        let mut buf = vec![0u8; chunk_size.max(1)];
        loop {
            match next_chunk(&mut buf) {
                ChunkSource::Data(n) => file
                    .write_all(&buf[..n])
                    .await
                    .map_err(|e| io_err(path, e))?,
                ChunkSource::Eof => {
                    file.flush().await.map_err(|e| io_err(path, e))?;
                    return Ok(TransferEnd::Completed);
                }
                ChunkSource::Stop => {
                    file.flush().await.map_err(|e| io_err(path, e))?;
                    return Ok(TransferEnd::Stopped);
                }
            }
        }
    }

    async fn read_range(
        &mut self,
        path: &str,
        offset: u64,
        len: usize,
    ) -> Result<Vec<u8>, SshError> {
        use tokio::io::{AsyncReadExt, AsyncSeekExt};
        let mut file = tokio::fs::File::open(self.resolve(path))
            .await
            .map_err(|e| io_err(path, e))?;
        file.seek(std::io::SeekFrom::Start(offset))
            .await
            .map_err(|e| io_err(path, e))?;
        let mut buf = Vec::new();
        file.take(len as u64)
            .read_to_end(&mut buf)
            .await
            .map_err(|e| io_err(path, e))?;
        Ok(buf)
    }

    async fn write_range(
        &mut self,
        path: &str,
        offset: u64,
        data: &[u8],
        truncate: bool,
    ) -> Result<(), SshError> {
        use tokio::io::{AsyncSeekExt, AsyncWriteExt};
        let resolved = self.resolve(path);
        let mut file = if truncate {
            tokio::fs::File::create(resolved).await
        } else {
            tokio::fs::OpenOptions::new()
                .write(true)
                .open(resolved)
                .await
        }
        .map_err(|e| io_err(path, e))?;
        if !truncate {
            file.seek(std::io::SeekFrom::Start(offset))
                .await
                .map_err(|e| io_err(path, e))?;
        }
        file.write_all(data).await.map_err(|e| io_err(path, e))?;
        file.flush().await.map_err(|e| io_err(path, e))?;
        Ok(())
    }

    async fn stat(&mut self, path: &str) -> Result<RemoteEntry, SshError> {
        let metadata = tokio::fs::metadata(self.resolve(path))
            .await
            .map_err(|e| io_err(path, e))?;
        Ok(path_entry(path, &metadata))
    }

    async fn read_link(&mut self, path: &str) -> Result<String, SshError> {
        let target = tokio::fs::read_link(self.resolve(path))
            .await
            .map_err(|e| io_err(path, e))?;
        Ok(target.to_string_lossy().into_owned())
    }

    async fn lstat(&mut self, path: &str) -> Result<RemoteEntry, SshError> {
        let metadata = tokio::fs::symlink_metadata(self.resolve(path))
            .await
            .map_err(|e| io_err(path, e))?;
        Ok(path_entry(path, &metadata))
    }

    /// `symlink_metadata` (lstat) statt `metadata` (stat) — SFTP `REMOVE`
    /// (was dieser Trait-Methode entspricht, s. Doc-Kommentar dort) wirkt
    /// nie auf ein Symlink-Ziel, sondern immer auf den Pfad selbst. Mit
    /// `metadata` (folgt Symlinks) würde ein Symlink auf ein Verzeichnis
    /// hier fälschlich als "ist ein Ordner" erkannt und `remove_dir`
    /// aufgerufen — das schlägt für einen Symlink-Pfad mit `ENOTDIR` fehl
    /// (Unix' `rmdir()` verlangt, dass der Pfad selbst ein Verzeichnis
    /// ist, kein Symlink darauf), statt ihn wie erwartet zu entfernen
    /// (relevant für den Symlink-Schutz von
    /// `app_logic::sftp_ops::delete_recursive`, Spec 0054).
    async fn remove(&mut self, path: &str) -> Result<(), SshError> {
        let metadata = tokio::fs::symlink_metadata(self.resolve(path))
            .await
            .map_err(|e| io_err(path, e))?;
        let resolved = self.resolve(path);
        if metadata.is_dir() {
            tokio::fs::remove_dir(resolved).await
        } else {
            tokio::fs::remove_file(resolved).await
        }
        .map_err(|e| io_err(path, e))
    }

    async fn rename(&mut self, from: &str, to: &str) -> Result<(), SshError> {
        tokio::fs::rename(self.resolve(from), self.resolve(to))
            .await
            .map_err(|e| io_err(from, e))
    }

    async fn posix_rename(&mut self, from: &str, to: &str) -> Result<bool, SshError> {
        // `fs::rename` ersetzt ein vorhandenes Ziel atomar (POSIX `rename(2)`).
        self.rename(from, to).await?;
        Ok(true)
    }

    async fn create_dir(&mut self, path: &str) -> Result<(), SshError> {
        tokio::fs::create_dir(self.resolve(path))
            .await
            .map_err(|e| io_err(path, e))
    }

    async fn create_file_exclusive(&mut self, path: &str) -> Result<(), SshError> {
        self.open_exclusive(path, false).await.map(drop)
    }

    async fn create_file_exclusive_writer(
        &mut self,
        path: &str,
    ) -> Result<Box<dyn ExclusiveFileWriter>, SshError> {
        let file = self.open_exclusive(path, false).await?;
        Ok(Box::new(LocalExclusiveWriter {
            file,
            path: path.to_string(),
            #[cfg(test)]
            sync_error: None,
            #[cfg(test)]
            close_error: None,
        }))
    }

    async fn create_private_file_writer(
        &mut self,
        path: &str,
    ) -> Result<Box<dyn ExclusiveFileWriter>, SshError> {
        let file = self.open_exclusive(path, true).await?;
        Ok(Box::new(LocalExclusiveWriter {
            file,
            path: path.to_string(),
            #[cfg(test)]
            sync_error: None,
            #[cfg(test)]
            close_error: None,
        }))
    }

    /// The local file system resolves links itself (`real_path` stays
    /// unsupported here: folder checks compare against it).
    async fn resolve_link_target(&mut self, path: &str) -> Result<String, SshError> {
        let target = tokio::fs::canonicalize(self.resolve(path))
            .await
            .map_err(|e| io_err(path, e))?;
        let target = target.to_string_lossy().into_owned();
        // Windows returns the verbatim form `\\?\C:\…`; show the usual one.
        #[cfg(windows)]
        let target = match target.strip_prefix(r"\\?\") {
            Some(rest) if !rest.starts_with("UNC\\") => rest.to_string(),
            _ => target,
        };
        Ok(target)
    }

    async fn create_file_writer(
        &mut self,
        path: &str,
    ) -> Result<Box<dyn ExclusiveFileWriter>, SshError> {
        let file = tokio::fs::File::create(self.resolve(path))
            .await
            .map_err(|e| open_err(path, e))?;
        Ok(Box::new(LocalExclusiveWriter {
            file,
            path: path.to_string(),
            #[cfg(test)]
            sync_error: None,
            #[cfg(test)]
            close_error: None,
        }))
    }

    async fn remove_dir(&mut self, path: &str) -> Result<(), SshError> {
        tokio::fs::remove_dir(self.resolve(path))
            .await
            .map_err(|e| io_err(path, e))
    }

    async fn set_owner(&mut self, path: &str, uid: u32, gid: u32) -> Result<(), SshError> {
        #[cfg(unix)]
        {
            std::os::unix::fs::lchown(self.resolve(path), Some(uid), Some(gid))
                .map_err(|e| io_err(path, e))
        }
        #[cfg(not(unix))]
        {
            let _ = (uid, gid);
            Err(io_err(
                path,
                std::io::Error::new(
                    std::io::ErrorKind::Unsupported,
                    "Owner change is not supported on this operating system",
                ),
            ))
        }
    }

    async fn set_permissions(&mut self, path: &str, mode: u32) -> Result<(), SshError> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let perms = std::fs::Permissions::from_mode(mode);
            tokio::fs::set_permissions(self.resolve(path), perms)
                .await
                .map_err(|e| io_err(path, e))
        }
        #[cfg(not(unix))]
        {
            // Windows kennt keine Unix-Rechte-Bits — es gäbe nichts, was
            // chmod dort sinnvoll setzen könnte; ein klarer Fehler statt
            // eines stillschweigenden No-ops.
            let _ = mode;
            Err(io_err(
                path,
                std::io::Error::new(
                    std::io::ErrorKind::Unsupported,
                    "Rechte-Änderung wird auf diesem Betriebssystem nicht unterstützt",
                ),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue #1291: the local session lists a link as itself (lstat view),
    /// `read_link` returns its target, and `stat` follows it.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_links_are_listed_as_links_and_read_link_returns_the_target() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir(root.join("folder")).unwrap();
        std::fs::write(root.join("file"), b"x").unwrap();
        std::os::unix::fs::symlink(root.join("folder"), root.join("link-dir")).unwrap();
        std::os::unix::fs::symlink("nowhere", root.join("dangling")).unwrap();
        let mut session = LocalFileSession::new();
        let base = root.to_str().unwrap();

        let entries = session.list_dir(base).await.unwrap();
        let link = entries.iter().find(|e| e.name == "link-dir").unwrap();
        assert!(link.is_symlink && !link.is_dir);
        let plain = entries.iter().find(|e| e.name == "file").unwrap();
        assert!(!plain.is_symlink);

        let link_path = format!("{base}/link-dir");
        assert_eq!(
            session.read_link(&link_path).await.unwrap(),
            root.join("folder").to_str().unwrap()
        );
        assert!(session.stat(&link_path).await.unwrap().is_dir);
        let dangling = format!("{base}/dangling");
        assert_eq!(session.read_link(&dangling).await.unwrap(), "nowhere");
        assert!(session.stat(&dangling).await.is_err());
    }

    /// Issue #1953: a missing path is the typed "no such file", like the SFTP
    /// status; the code stays the one of a channel error.
    #[tokio::test]
    async fn test_lstat_of_a_missing_path_is_no_such_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing");
        let mut session = LocalFileSession::new();

        let err = session.lstat(path.to_str().unwrap()).await.unwrap_err();

        assert!(matches!(err, SshError::SftpNoSuchFile(_)), "{err:?}");
        assert_eq!(err.code(), "SSH_CHANNEL_ERROR");
    }

    #[tokio::test]
    async fn test_write_then_read_file_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("note.txt");
        let path = path.to_str().unwrap();
        let mut session = LocalFileSession::new();

        session.write_file(path, b"hallo welt").await.unwrap();
        let content = session.read_file(path).await.unwrap();

        assert_eq!(content, b"hallo welt");
    }

    /// Issue #357: `read_file_capped` hört nach `max_bytes` auf und meldet
    /// den Fortschritt.
    #[tokio::test]
    async fn test_read_file_capped_stops_at_the_cap() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.txt");
        let path = path.to_str().unwrap();
        let mut session = LocalFileSession::new();
        session
            .write_file(path, &vec![b'x'; 200_000])
            .await
            .unwrap();

        let mut last = 0;
        let content = session
            .read_file_capped(path, 100_001, &mut |n| last = n)
            .await
            .unwrap();

        assert_eq!(content.len(), 100_001);
        assert_eq!(last, 100_001);
        let all = session
            .read_file_capped(path, 1_000_000, &mut |_| {})
            .await
            .unwrap();
        assert_eq!(all.len(), 200_000);
    }

    #[tokio::test]
    async fn test_list_dir_finds_written_file() {
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("a.txt");
        tokio::fs::write(&file_path, b"x").await.unwrap();
        let mut session = LocalFileSession::new();

        let entries = session
            .list_dir(dir.path().to_str().unwrap())
            .await
            .unwrap();

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "a.txt");
        assert!(!entries[0].is_dir);
    }

    #[tokio::test]
    async fn test_stat_reports_directory() {
        let dir = tempfile::tempdir().unwrap();
        let mut session = LocalFileSession::new();

        let entry = session.stat(dir.path().to_str().unwrap()).await.unwrap();

        assert!(entry.is_dir);
    }

    #[tokio::test]
    async fn test_remove_deletes_file() {
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("gone.txt");
        tokio::fs::write(&file_path, b"x").await.unwrap();
        let mut session = LocalFileSession::new();

        session.remove(file_path.to_str().unwrap()).await.unwrap();

        assert!(!file_path.exists());
    }

    /// Issue #10: the process cwd of `cargo test` is the crate directory,
    /// never a fresh temp directory — so a test that finds the temp
    /// directory's entries under `"."` proves resolution against the
    /// injected home, not against the cwd.
    fn assert_cwd_is_not(home: &Path) {
        let cwd = std::env::current_dir().unwrap().canonicalize().unwrap();
        assert_ne!(cwd, home.canonicalize().unwrap());
    }

    /// Issue #10: `"."` lists the home directory, not the process cwd, and
    /// the returned paths stay relative (`./name`).
    #[tokio::test]
    async fn test_list_dot_lists_home_not_process_cwd() {
        let home = tempfile::tempdir().unwrap();
        assert_cwd_is_not(home.path());
        tokio::fs::write(home.path().join("in-home.txt"), b"x")
            .await
            .unwrap();
        let mut session = LocalFileSession::with_home(Some(home.path().to_path_buf()));

        let entries = session.list_dir(".").await.unwrap();

        assert_eq!(
            entries.len(),
            1,
            "expected only the home entry: {entries:?}"
        );
        assert_eq!(entries[0].name, "in-home.txt");
        assert_eq!(
            entries[0].path,
            Path::new(".").join("in-home.txt").to_string_lossy()
        );
    }

    /// Issue #10: into a subfolder (via the returned relative path), "up"
    /// (`parentPath` in `remotePath.ts` maps `./sub` back to `"."`) and back
    /// to start all stay under home.
    #[tokio::test]
    async fn test_navigation_into_subfolder_and_back_stays_under_home() {
        let home = tempfile::tempdir().unwrap();
        assert_cwd_is_not(home.path());
        tokio::fs::create_dir(home.path().join("sub"))
            .await
            .unwrap();
        tokio::fs::write(home.path().join("sub").join("inner.txt"), b"x")
            .await
            .unwrap();
        let mut session = LocalFileSession::with_home(Some(home.path().to_path_buf()));

        let start = session.list_dir(".").await.unwrap();
        let sub = start.iter().find(|e| e.name == "sub").unwrap();
        assert!(sub.is_dir);
        let sub_path = sub.path.clone();

        let inside = session.list_dir(&sub_path).await.unwrap();
        assert_eq!(inside.len(), 1);
        assert_eq!(inside[0].name, "inner.txt");
        assert_eq!(
            inside[0].path,
            Path::new(&sub_path).join("inner.txt").to_string_lossy()
        );
        // The frontend joins children with "/" — must work on every OS.
        let joined = format!("{sub_path}/inner.txt");
        assert_eq!(session.read_file(&joined).await.unwrap(), b"x");
        assert!(session.stat(&sub_path).await.unwrap().is_dir);

        let back = session.list_dir(".").await.unwrap();
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].name, "sub");
    }

    /// Issue #570: exclusive create makes an empty file and never touches an
    /// existing file or folder.
    #[tokio::test]
    async fn test_create_file_exclusive_never_overwrites() {
        let home = tempfile::tempdir().unwrap();
        let mut session = LocalFileSession::with_home(Some(home.path().to_path_buf()));

        session.create_file_exclusive("new.txt").await.unwrap();
        assert_eq!(std::fs::read(home.path().join("new.txt")).unwrap(), b"");

        session.write_file("keep.txt", b"payload").await.unwrap();
        session.create_dir("dir").await.unwrap();
        for name in ["keep.txt", "dir"] {
            let err = session.create_file_exclusive(name).await.unwrap_err();
            assert_eq!(err.code(), "SSH_SFTP_ALREADY_EXISTS", "{name}");
        }
        assert_eq!(
            std::fs::read(home.path().join("keep.txt")).unwrap(),
            b"payload"
        );
        assert!(home.path().join("dir").is_dir());
    }

    /// Issue #1735: exclusive create does not follow a symlink at the name:
    /// it fails and leaves the link and its target untouched.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_create_file_exclusive_does_not_follow_a_symlink() {
        let home = tempfile::tempdir().unwrap();
        let mut session = LocalFileSession::with_home(Some(home.path().to_path_buf()));
        session.write_file("target.txt", b"payload").await.unwrap();
        std::os::unix::fs::symlink(home.path().join("target.txt"), home.path().join("link"))
            .unwrap();
        std::os::unix::fs::symlink(home.path().join("missing"), home.path().join("dangling"))
            .unwrap();
        for name in ["link", "dangling"] {
            let err = session.create_file_exclusive(name).await.unwrap_err();
            assert_eq!(err.code(), "SSH_SFTP_ALREADY_EXISTS", "{name}");
            assert!(home.path().join(name).is_symlink(), "{name}");
        }
        assert_eq!(
            std::fs::read(home.path().join("target.txt")).unwrap(),
            b"payload"
        );
        assert!(!home.path().join("missing").exists());
    }

    /// Issue #2270: a failed open of either writer is a refusal.
    #[tokio::test]
    async fn test_2270_a_failed_local_writer_open_is_a_refusal() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir(home.path().join("dir")).unwrap();
        let mut session = LocalFileSession::with_home(Some(home.path().to_path_buf()));
        let rewrite = session.create_file_writer("dir").await.map(drop);
        assert!(rewrite.unwrap_err().is_refused_open());
        // A parent that is a file: not the "name taken" refusal.
        std::fs::write(home.path().join("file"), b"x").unwrap();
        let create = session
            .create_file_exclusive_writer("file/child")
            .await
            .map(drop);
        assert!(create.unwrap_err().is_refused_open());
    }

    /// Issue #2270: `create_file_writer` empties an existing file and keeps
    /// one handle; a name that is moved away or replaced while parts are
    /// written has no effect on where the parts go.
    #[tokio::test]
    async fn test_file_writer_rewrites_through_one_handle_whatever_the_name_does() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("f.bin"), b"old content that is longer").unwrap();
        let mut session = LocalFileSession::with_home(Some(home.path().to_path_buf()));
        let mut writer = session.create_file_writer("f.bin").await.unwrap();
        writer.write(0, b"abc").await.unwrap();
        // The name now belongs to something else; later parts must not follow it.
        std::fs::rename(home.path().join("f.bin"), home.path().join("moved.bin")).unwrap();
        std::fs::write(home.path().join("f.bin"), b"someone else").unwrap();
        writer.write(3, b"def").await.unwrap();
        writer.finish().await.unwrap();
        assert_eq!(
            std::fs::read(home.path().join("moved.bin")).unwrap(),
            b"abcdef"
        );
        assert_eq!(
            std::fs::read(home.path().join("f.bin")).unwrap(),
            b"someone else"
        );
    }

    /// Issue #1785: the writer writes at the given offsets through its own
    /// handle, and a name that exists (file, symlink) yields no writer.
    #[tokio::test]
    async fn test_exclusive_writer_writes_at_offsets_and_never_overwrites() {
        let home = tempfile::tempdir().unwrap();
        let mut session = LocalFileSession::with_home(Some(home.path().to_path_buf()));
        let mut writer = session
            .create_file_exclusive_writer("new.bin")
            .await
            .unwrap();
        writer.write(0, b"abc").await.unwrap();
        writer.write(5, b"xyz").await.unwrap();
        writer.write(3, b"de").await.unwrap();
        writer.finish().await.unwrap();
        assert_eq!(
            std::fs::read(home.path().join("new.bin")).unwrap(),
            b"abcdexyz"
        );

        let err = session
            .create_file_exclusive_writer("new.bin")
            .await
            .err()
            .unwrap();
        assert_eq!(err.code(), "SSH_SFTP_ALREADY_EXISTS");
        assert_eq!(
            std::fs::read(home.path().join("new.bin")).unwrap(),
            b"abcdexyz"
        );
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(home.path().join("new.bin"), home.path().join("link"))
                .unwrap();
            let err = session
                .create_file_exclusive_writer("link")
                .await
                .err()
                .unwrap();
            assert_eq!(err.code(), "SSH_SFTP_ALREADY_EXISTS");
            assert_eq!(
                std::fs::read(home.path().join("new.bin")).unwrap(),
                b"abcdexyz"
            );
        }
    }

    /// Issue #2336: an error reported by the sync step fails `finish()` and
    /// names the path.
    #[tokio::test]
    async fn test_exclusive_writer_finish_reports_sync_error_naming_the_path() {
        let home = tempfile::tempdir().unwrap();
        let file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(home.path().join("backup.bin"))
            .await
            .unwrap();
        let mut writer = Box::new(LocalExclusiveWriter {
            file,
            path: "backup.bin".to_string(),
            sync_error: Some(std::io::ErrorKind::StorageFull),
            close_error: None,
        });
        writer.write(0, b"abc").await.unwrap();
        let err = writer.finish().await.unwrap_err();
        assert_eq!(err.code(), "SSH_CHANNEL_ERROR");
        assert!(err.to_string().contains("backup.bin"), "{err}");
    }

    /// Issue #2336: an error reported when the descriptor is closed fails
    /// `finish()` and names the path.
    #[tokio::test]
    async fn test_exclusive_writer_finish_reports_close_error_naming_the_path() {
        let home = tempfile::tempdir().unwrap();
        let file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(home.path().join("backup.bin"))
            .await
            .unwrap();
        let mut writer = Box::new(LocalExclusiveWriter {
            file,
            path: "backup.bin".to_string(),
            sync_error: None,
            close_error: Some(std::io::ErrorKind::StorageFull),
        });
        writer.write(0, b"abc").await.unwrap();
        let err = writer.finish().await.unwrap_err();
        assert_eq!(err.code(), "SSH_CHANNEL_ERROR");
        assert!(err.to_string().contains("backup.bin"), "{err}");
    }

    /// Issue #10: write, read, stat, rename, create/remove dir and delete
    /// via relative paths act on files under home.
    #[tokio::test]
    async fn test_relative_file_operations_act_under_home() {
        let home = tempfile::tempdir().unwrap();
        assert_cwd_is_not(home.path());
        let cwd = std::env::current_dir().unwrap();
        let name = "smart-ssh-issue-10-relative-op.txt";
        let mut session = LocalFileSession::with_home(Some(home.path().to_path_buf()));

        session.write_file(name, b"payload").await.unwrap();
        assert!(home.path().join(name).exists());
        assert!(!cwd.join(name).exists(), "must not write into the cwd");
        assert_eq!(session.read_file(name).await.unwrap(), b"payload");
        let dotted = format!("./{name}");
        assert_eq!(session.read_file(&dotted).await.unwrap(), b"payload");
        let entry = session.stat(name).await.unwrap();
        assert_eq!(entry.path, name);
        assert_eq!(entry.size, 7);
        assert!(!session.lstat(name).await.unwrap().is_dir);

        session.rename(name, "renamed.txt").await.unwrap();
        assert!(!home.path().join(name).exists());
        assert!(home.path().join("renamed.txt").exists());

        session.remove("renamed.txt").await.unwrap();
        assert!(!home.path().join("renamed.txt").exists());

        session.create_dir("made-dir").await.unwrap();
        assert!(home.path().join("made-dir").is_dir());
        session.remove_dir("made-dir").await.unwrap();
        assert!(!home.path().join("made-dir").exists());

        session.create_dir("made-dir-2").await.unwrap();
        session.remove("./made-dir-2").await.unwrap();
        assert!(!home.path().join("made-dir-2").exists());
    }

    /// Issue #654: `set_owner` acts under the home directory and changes a
    /// symlink itself, not its target. An unprivileged test can only set its
    /// own ids, which still proves the call reaches the file.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_set_owner_acts_on_the_link_not_the_target() {
        use std::os::unix::fs::MetadataExt;
        let home = tempfile::tempdir().unwrap();
        tokio::fs::write(home.path().join("o.txt"), b"x")
            .await
            .unwrap();
        std::os::unix::fs::symlink("o.txt", home.path().join("link")).unwrap();
        let meta = std::fs::metadata(home.path().join("o.txt")).unwrap();
        let mut session = LocalFileSession::with_home(Some(home.path().to_path_buf()));
        session
            .set_owner("o.txt", meta.uid(), meta.gid())
            .await
            .unwrap();
        session
            .set_owner("link", meta.uid(), meta.gid())
            .await
            .unwrap();
        assert!(session.lstat("link").await.unwrap().is_symlink);
        assert!(!session.lstat("o.txt").await.unwrap().is_symlink);
        assert!(session.set_owner("missing", 0, 0).await.is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_relative_set_permissions_acts_under_home() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        tokio::fs::write(home.path().join("perm.txt"), b"x")
            .await
            .unwrap();
        let mut session = LocalFileSession::with_home(Some(home.path().to_path_buf()));

        session.set_permissions("perm.txt", 0o600).await.unwrap();

        let mode = std::fs::metadata(home.path().join("perm.txt"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    /// Issue #10: absolute paths ignore the home directory entirely and
    /// come back unchanged.
    #[tokio::test]
    async fn test_absolute_paths_are_unaffected_by_home() {
        let home = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let file = other.path().join("abs.txt");
        let file_str = file.to_str().unwrap();
        let mut session = LocalFileSession::with_home(Some(home.path().to_path_buf()));

        session.write_file(file_str, b"abs").await.unwrap();
        assert!(file.exists());
        assert_eq!(std::fs::read_dir(home.path()).unwrap().count(), 0);
        assert_eq!(session.read_file(file_str).await.unwrap(), b"abs");
        assert_eq!(session.stat(file_str).await.unwrap().path, file_str);

        let entries = session
            .list_dir(other.path().to_str().unwrap())
            .await
            .unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, file.to_string_lossy());

        let renamed = other.path().join("abs2.txt");
        session
            .rename(file_str, renamed.to_str().unwrap())
            .await
            .unwrap();
        assert!(renamed.exists());
        session.remove(renamed.to_str().unwrap()).await.unwrap();
        assert!(!renamed.exists());
    }

    /// Issue #10: without a determinable home, relative paths resolve
    /// against the process cwd (the crate directory under
    /// `cargo test`, which contains `Cargo.toml`) instead of failing.
    #[tokio::test]
    async fn test_without_home_relative_paths_fall_back_to_cwd() {
        let mut session = LocalFileSession::with_home(None);

        let entry = session.stat("Cargo.toml").await.unwrap();
        assert!(!entry.is_dir);
        let entries = session.list_dir(".").await.unwrap();
        assert!(entries.iter().any(|e| e.name == "Cargo.toml"));
    }

    #[test]
    fn test_resolve_against_home_rules() {
        let home = std::env::temp_dir().join("smart-ssh-home");
        assert_eq!(resolve_against_home(Some(&home), "."), home.join("."));
        assert_eq!(
            resolve_against_home(Some(&home), "a/b"),
            home.join("a").join("b")
        );
        assert_eq!(resolve_against_home(Some(&home), "./a"), home.join("a"));
        let abs = std::env::temp_dir().join("elsewhere");
        assert_eq!(
            resolve_against_home(Some(&home), abs.to_str().unwrap()),
            abs
        );
        assert_eq!(resolve_against_home(None, "."), PathBuf::from("."));
        assert_eq!(resolve_against_home(Some(&home), ""), PathBuf::from(""));
    }

    /// Issue #10, Windows: both separators count as relative, and
    /// root-relative (`\x`) or drive-prefixed paths are never re-based.
    #[cfg(windows)]
    #[test]
    fn test_resolve_against_home_windows_separators_and_prefixes() {
        let home = PathBuf::from(r"C:\Users\someone");
        assert_eq!(
            resolve_against_home(Some(&home), r".\sub\f.txt"),
            home.join("sub").join("f.txt")
        );
        assert_eq!(
            resolve_against_home(Some(&home), "./sub/f.txt"),
            home.join("sub").join("f.txt")
        );
        assert_eq!(
            resolve_against_home(Some(&home), r"\top"),
            PathBuf::from(r"\top")
        );
        assert_eq!(
            resolve_against_home(Some(&home), r"D:\data"),
            PathBuf::from(r"D:\data")
        );
        assert_eq!(
            resolve_against_home(Some(&home), "D:rel"),
            PathBuf::from("D:rel")
        );
    }

    #[tokio::test]
    async fn test_read_file_missing_yields_channel_error_not_panic() {
        let mut session = LocalFileSession::new();
        let result = session
            .read_file("/this/path/does/not/exist-smart-ssh-test")
            .await;
        assert!(result.is_err());
    }
}
