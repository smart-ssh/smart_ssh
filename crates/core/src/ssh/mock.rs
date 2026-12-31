//! Test-Double für [`SftpSession`] (Spec 0020, Abschnitt 6) — rein
//! In-Memory, kein echtes Dateisystem. Gated hinter `#[cfg(any(test,
//! feature = "test-support"))]` statt nur `#[cfg(test)]`: reine
//! `#[cfg(test)]`-Module sind ausschließlich innerhalb dieser Crate
//! sichtbar, aber die Kontroll-Logik für `ReadRemoteFile`/`WriteRemoteFile`
//! (Spec 0020, Abschnitt 4) lebt in `crates/app-logic` und `crates/app-shell` — das
//! `test-support`-Feature dieser Crate macht `MockSftpSession` für deren
//! `[dev-dependencies]` nutzbar (dasselbe Muster wie andere Crates es für
//! geteilte Test-Doubles verwenden).
//!
//! Zustand liegt hinter `Arc<StdMutex<..>>` statt als einfaches Feld:
//! `MockSftpSession` wird typischerweise als `Box<dyn SftpSession>` in eine
//! `Session` verschoben (s. `app_logic::session::Session::lock_sftp` und `NormalSftpGuard::sftp`), ein
//! Test kann danach also nicht mehr direkt auf das ursprüngliche Objekt
//! zugreifen. Ein vor dem Verschieben gezogener `.clone()` (billig — teilt
//! sich denselben `Arc`) bleibt als Prüf-Handle nutzbar, um z. B. zu
//! verifizieren, *ob* (und mit welchem Inhalt) eine Methode aufgerufen
//! wurde, nachdem der eigentliche Aufruf längst gelaufen ist.

use crate::sync::lock_tolerating_poison;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex as StdMutex};

use async_trait::async_trait;
use chrono::{DateTime, Utc};

use super::error::SshError;
pub use super::mock_key_file::{MockKeyFile, MockKeyFileReader};
use super::transport::{
    ChunkControl, ChunkSource, ExclusiveFileWriter, OpenFileAttributes, SftpReadHandle,
    SftpSession, TransferEnd,
};
use super::types::RemoteEntry;

/// A file held by [`MockSftpSession`].
#[derive(Debug, Clone)]
pub struct MockFile {
    pub content: Vec<u8>,
    pub permissions: u32,
    pub modified: Option<DateTime<Utc>>,
}

/// See [`MockSftpSession::with_on_write`].
type WriteHook = Arc<dyn Fn(&str, u64) + Send + Sync>;

#[derive(Default)]
struct Inner {
    files: HashMap<String, MockFile>,
    /// Jeder Aufruf in Reihenfolge (`"write_file /etc/foo"` etc.) — für
    /// Tests, die prüfen wollen, *ob* (und in welcher Reihenfolge) eine
    /// Methode überhaupt erreicht wurde, z. B. "wurde vor der Bestätigung
    /// nichts geschrieben" (Spec 0020, Abschnitt 4.2, Punkt 2).
    calls: Vec<String>,
    /// `max_bytes` of every `read_file_capped` call, in order.
    capped_limits: Vec<u64>,
    /// Pfade, bei denen `write_file` mit
    /// [`SshError::SftpPermissionDenied`] scheitern soll — simuliert Spec
    /// 0020, Abschnitt 4.3, ohne einen echten privilegierten Zielpfad zu
    /// brauchen.
    permission_denied_paths: HashSet<String>,
    /// Issue #625: bietet der simulierte Server `posix-rename@openssh.com` an?
    posix_rename: bool,
    /// Issue #1714: paths whose chunked/ranged reads fail.
    read_fails_for: HashSet<String>,
    /// Path -> the server's status text a capped read fails with.
    read_errors: HashMap<String, String>,
    /// Issue #1714: `stat` size override per path (a file that is larger than
    /// reported, like a grown log or an endless special file).
    reported_sizes: HashMap<String, u64>,
    /// Issue #1791: `stat` size reported once, by the next `stat` of the path
    /// only (the file changing between two `stat` calls).
    first_stat_sizes: HashMap<String, u64>,
    /// Issue #1714: path -> number of `read_range` calls that still succeed.
    read_range_budget: HashMap<String, usize>,
    /// Like `read_range_budget`, but the failure is no permission error.
    read_range_error_budget: HashMap<String, usize>,
    write_fails_containing: Option<String>,
    /// Issue #2275: path -> owner and group, where a test sets them.
    owners: HashMap<String, (u32, u32)>,
    /// Issue #2275: owner and group of a new private file.
    login: Option<(u32, u32)>,
    chown_refused: bool,
    /// Issue #2275: folders in which nothing can be created.
    unwritable_dirs: HashSet<String>,
    remove_fails_containing: Option<String>,
    /// Issue #2275: runs after every write through a writer.
    on_write: Option<WriteHook>,
    rename_fails_containing: Option<String>,
    finish_fails_containing: Option<String>,
    /// Issue #2270: what the two writer opens fail with.
    writer_open_error: Option<fn() -> SshError>,
    /// Path -> (number of `read_range` calls served first, new content, kind
    /// of change): simulates the file being replaced or rewritten during a
    /// chunked read. Handle reads count like by-path reads.
    replace_after_reads: HashMap<String, (usize, Vec<u8>, Change)>,
    /// Issue #1790: `open_read` hands out handles (off: the default "no handle
    /// support").
    handle_reads: bool,
    /// Issue #1790: path -> how often a replacement put a new file (a new
    /// inode) at the path. An open read handle keeps serving the file it was
    /// opened on once this count has moved on.
    replacements: HashMap<String, u32>,
    /// Path -> how many `stat` calls still succeed, and how the next one fails.
    stat_budget: HashMap<String, StatBudget>,
    /// Issue #625: Quellpfade, bei denen `rename` scheitern soll.
    rename_fails_for: HashSet<String>,
    /// Issue #625: Pfade, die `stat` als Ordner meldet.
    dirs: HashSet<String>,
    /// Issue #1291: symbolic link path -> target string for `read_link`.
    links: std::collections::HashMap<String, String>,
    /// Spec 0054, part 3: answers of `real_path`.
    real_paths: std::collections::HashMap<String, String>,
    /// Rules asked first by `lstat`; the first one that answers wins over
    /// stored files (for names the test cannot predict, e.g. a link made by a
    /// privileged `ln`).
    lstat_rules: Vec<LstatRule>,
    /// Runs at the start of every `stat` (something else changing between the
    /// size check and the read of a file).
    on_stat: Option<Arc<dyn Fn() + Send + Sync>>,
}

/// Answer of an `lstat` rule for a path, or `None` if the rule does not apply.
pub type LstatRule = Arc<dyn Fn(&str) -> Option<Result<RemoteEntry, SshError>> + Send + Sync>;

/// A mock entry for `lstat` with the given kind: a directory, a symlink or,
/// with both `false`, a regular file whose type is reported.
pub fn lstat_entry(path: &str, is_dir: bool, is_symlink: bool) -> RemoteEntry {
    RemoteEntry {
        name: path.rsplit('/').next().unwrap_or(path).to_string(),
        path: path.to_string(),
        is_dir,
        size: 0,
        permissions: 0o644,
        modified: chrono::DateTime::from_timestamp(1_700_000_000, 0),
        uid: Some(0),
        gid: Some(0),
        owner: None,
        group: None,
        is_symlink,
        is_regular_file: Some(!is_dir && !is_symlink),
        size_reported: true,
    }
}

/// How many `stat` calls of a path still succeed and what the one after them
/// fails with.
struct StatBudget {
    remaining: usize,
    /// The failure is a permission error instead of a channel error.
    permission_denied: bool,
}

impl Inner {
    /// Counts one `read_range` of `path` towards `replace_after_reads` and
    /// applies the configured change once the count is used up.
    fn count_read_for_replacement(&mut self, path: &str) {
        let Some((remaining, _, _)) = self.replace_after_reads.get_mut(path) else {
            return;
        };
        if *remaining > 0 {
            *remaining -= 1;
            return;
        }
        let (_, content, change) = self.replace_after_reads.remove(path).expect("present");
        let Some(old) = self.files.get(path).cloned() else {
            return;
        };
        match change {
            // A different file at the path: the old inode keeps its content
            // for whoever has it open. Permissions stay as they were; the
            // owner is never reported by this mock. The size matches only if
            // the new content has the old length, and the mtime only if
            // `keep_mtime` is true.
            Change::NewFile { keep_mtime } => {
                let modified = if keep_mtime {
                    old.modified
                } else {
                    Some(Utc::now() + chrono::Duration::seconds(5))
                };
                self.files.insert(
                    path.to_string(),
                    MockFile {
                        content,
                        permissions: old.permissions,
                        modified,
                    },
                );
                *self.replacements.entry(path.to_string()).or_insert(0) += 1;
            }
            // The same file rewritten in place: mtime (as a rewrite within
            // the same second), mode and owner stay, the size follows the
            // content; open handles see it.
            Change::InPlace => {
                self.files
                    .insert(path.to_string(), MockFile { content, ..old });
            }
        }
    }
}

/// What a configured change does to a file (see
/// [`MockSftpSession::with_replacement_after_reads`]).
#[derive(Clone, Copy)]
enum Change {
    NewFile { keep_mtime: bool },
    InPlace,
}

/// In-memory [`SftpSession`] for tests; clones share the same state.
#[derive(Default, Clone)]
pub struct MockSftpSession {
    inner: Arc<StdMutex<Inner>>,
}

impl Inner {
    fn owner_of(&self, path: &str) -> (Option<u32>, Option<u32>) {
        match self.owners.get(path) {
            Some((uid, gid)) => (Some(*uid), Some(*gid)),
            None => (Some(0), None),
        }
    }

    fn take_entry(&mut self, path: &str) -> Option<MockFile> {
        self.owners.remove(path);
        self.files.remove(path)
    }
}

impl MockSftpSession {
    /// An empty file system.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a file with mode 0644 and the current time as modification time.
    pub fn with_file(self, path: impl Into<String>, content: impl Into<Vec<u8>>) -> Self {
        lock_tolerating_poison(&self.inner).files.insert(
            path.into(),
            MockFile {
                content: content.into(),
                permissions: 0o644,
                modified: Some(Utc::now()),
            },
        );
        self
    }

    /// Issue #1790: the server reports no modification time for `path`
    /// (`modified: None`), also after a same-mtime replacement.
    pub fn without_modified_time(self, path: &str) -> Self {
        if let Some(f) = lock_tolerating_poison(&self.inner).files.get_mut(path) {
            f.modified = None;
        }
        self
    }

    /// Issue #2275: owner and group `lstat`, `stat` and `FSTAT` report for
    /// `path`.
    pub fn with_owner(self, path: impl Into<String>, uid: u32, gid: u32) -> Self {
        lock_tolerating_poison(&self.inner)
            .owners
            .insert(path.into(), (uid, gid));
        self
    }

    /// Issue #2275: owner and group of a file created by
    /// `create_private_file_writer`.
    pub fn with_login(self, uid: u32, gid: u32) -> Self {
        lock_tolerating_poison(&self.inner).login = Some((uid, gid));
        self
    }

    /// Issue #2275: the writer's `set_owner` is refused.
    pub fn with_chown_refused(self) -> Self {
        lock_tolerating_poison(&self.inner).chown_refused = true;
        self
    }

    /// Issue #2275: an exclusive create directly in `dir` fails with
    /// `SshError::SftpPermissionDenied`.
    pub fn with_unwritable_dir(self, dir: impl Into<String>) -> Self {
        lock_tolerating_poison(&self.inner)
            .unwritable_dirs
            .insert(dir.into());
        self
    }

    /// Issue #2275: `hook(path, offset)` runs after every write through a
    /// writer (something happening in the middle of an upload).
    pub fn with_on_write(self, hook: impl Fn(&str, u64) + Send + Sync + 'static) -> Self {
        lock_tolerating_poison(&self.inner).on_write = Some(Arc::new(hook));
        self
    }

    /// Issue #2275: `remove` of a path containing `needle` fails.
    pub fn with_remove_failure_containing(self, needle: impl Into<String>) -> Self {
        lock_tolerating_poison(&self.inner).remove_fails_containing = Some(needle.into());
        self
    }

    /// Issue #2275: `rename` from a path containing `needle` fails.
    pub fn with_rename_failure_containing(self, needle: impl Into<String>) -> Self {
        lock_tolerating_poison(&self.inner).rename_fails_containing = Some(needle.into());
        self
    }

    /// Permission bits of the stored file at `path`.
    pub fn file_permissions(&self, path: &str) -> Option<u32> {
        lock_tolerating_poison(&self.inner)
            .files
            .get(path)
            .map(|f| f.permissions)
    }

    /// Owner and group of `path` as `lstat` reports them.
    pub fn file_owner(&self, path: &str) -> (Option<u32>, Option<u32>) {
        lock_tolerating_poison(&self.inner).owner_of(path)
    }

    /// Makes writes to `path` (`write_file`, `write_file_chunked`, `write_range`,
    /// `create_file_exclusive`, `create_file_writer`) fail with
    /// `SshError::SftpPermissionDenied`.
    pub fn with_permission_denied(self, path: impl Into<String>) -> Self {
        lock_tolerating_poison(&self.inner)
            .permission_denied_paths
            .insert(path.into());
        self
    }

    /// `read_file_capped` of `path` fails with `message` as the server's
    /// status text (a text the server chooses).
    pub fn with_read_error(self, path: impl Into<String>, message: impl Into<String>) -> Self {
        lock_tolerating_poison(&self.inner)
            .read_errors
            .insert(path.into(), message.into());
        self
    }

    /// Issue #1714: `read_file_chunked` and `read_range` of `path` fail
    /// with a permission error (`stat` and the file itself stay intact).
    pub fn with_read_failure(self, path: impl Into<String>) -> Self {
        lock_tolerating_poison(&self.inner)
            .read_fails_for
            .insert(path.into());
        self
    }

    /// Issue #1714: `stat` reports `size` for `path` regardless of its content.
    pub fn with_reported_size(self, path: impl Into<String>, size: u64) -> Self {
        lock_tolerating_poison(&self.inner)
            .reported_sizes
            .insert(path.into(), size);
        self
    }

    /// Issue #1791: only the next `stat` of `path` reports `size`; later ones
    /// report the `with_reported_size` override, or else the real size.
    pub fn with_first_stat_size(self, path: impl Into<String>, size: u64) -> Self {
        lock_tolerating_poison(&self.inner)
            .first_stat_sizes
            .insert(path.into(), size);
        self
    }

    /// Issue #1714: a `write_range` to a path containing `needle` creates or
    /// truncates the file (as a real server does) and then fails (e.g. ENOSPC).
    /// A write through the writer of `create_file_exclusive_writer` to such a
    /// path fails the same way.
    pub fn with_write_failure_containing(self, needle: impl Into<String>) -> Self {
        lock_tolerating_poison(&self.inner).write_fails_containing = Some(needle.into());
        self
    }

    /// Issue #1785: `finish` of the writer of `create_file_exclusive_writer`
    /// fails for a path containing `needle` (a pipelined write rejected by the
    /// server only surfaces when the handle is closed).
    pub fn with_finish_failure_containing(self, needle: impl Into<String>) -> Self {
        lock_tolerating_poison(&self.inner).finish_fails_containing = Some(needle.into());
        self
    }

    /// Issue #2270: `create_file_writer` and `create_file_exclusive_writer`
    /// log their call and fail with `error`, changing nothing.
    pub fn with_writer_open_error(self, error: fn() -> SshError) -> Self {
        lock_tolerating_poison(&self.inner).writer_open_error = Some(error);
        self
    }

    /// The configured failure of a writer open, logged as `call`.
    fn writer_open_failure(&self, call: String) -> Result<(), SshError> {
        let mut inner = lock_tolerating_poison(&self.inner);
        match inner.writer_open_error {
            Some(error) => {
                inner.calls.push(call);
                Err(error())
            }
            None => Ok(()),
        }
    }

    /// Issue #1714: after `n` successful `read_range` calls on `path`, the
    /// next ones fail with a permission error.
    pub fn with_read_failure_after(self, path: impl Into<String>, n: usize) -> Self {
        lock_tolerating_poison(&self.inner)
            .read_range_budget
            .insert(path.into(), n);
        self
    }

    /// Issue #1790: after `n` successful `read_range` calls on `path`, the
    /// next ones fail with an error that is not a permission error.
    pub fn with_read_error_after(self, path: impl Into<String>, n: usize) -> Self {
        lock_tolerating_poison(&self.inner)
            .read_range_error_budget
            .insert(path.into(), n);
        self
    }

    /// Issue #1790: `open_read` returns a handle that reads from the file as
    /// it was when opened, whatever happens to the path afterwards.
    pub fn with_read_handles(self) -> Self {
        lock_tolerating_poison(&self.inner).handle_reads = true;
        self
    }

    /// After `n` `read_range` calls on `path`, a different file with
    /// `content` and a new modification time is put at the path, as an atomic
    /// rename over it would.
    pub fn with_replacement_after_reads(
        self,
        path: impl Into<String>,
        n: usize,
        content: impl Into<Vec<u8>>,
    ) -> Self {
        lock_tolerating_poison(&self.inner)
            .replace_after_reads
            .insert(
                path.into(),
                (n, content.into(), Change::NewFile { keep_mtime: false }),
            );
        self
    }

    /// Like [`Self::with_replacement_after_reads`], but the modification time
    /// stays as it was (also when the server reports none); mode and owner
    /// are the old ones too. With content of the old length, only the content
    /// can reveal the change.
    pub fn with_same_mtime_replacement_after_reads(
        self,
        path: impl Into<String>,
        n: usize,
        content: impl Into<Vec<u8>>,
    ) -> Self {
        lock_tolerating_poison(&self.inner)
            .replace_after_reads
            .insert(
                path.into(),
                (n, content.into(), Change::NewFile { keep_mtime: true }),
            );
        self
    }

    /// Issue #1790: after `n` `read_range` calls on `path` its content
    /// changes in place to `content`; modification time, mode and owner stay,
    /// and so does the size if `content` has the old length (a same-size
    /// rewrite within the same second). Open read
    /// handles see the change.
    pub fn with_in_place_change_after_reads(
        self,
        path: impl Into<String>,
        n: usize,
        content: impl Into<Vec<u8>>,
    ) -> Self {
        lock_tolerating_poison(&self.inner)
            .replace_after_reads
            .insert(path.into(), (n, content.into(), Change::InPlace));
        self
    }

    /// Runs `hook` at the start of every `stat` call, outside the mock's own
    /// lock.
    pub fn with_on_stat(self, hook: impl Fn() + Send + Sync + 'static) -> Self {
        lock_tolerating_poison(&self.inner).on_stat = Some(Arc::new(hook));
        self
    }

    /// After `n` successful `stat` calls on `path`, further ones fail.
    pub fn with_stat_failure_after(self, path: impl Into<String>, n: usize) -> Self {
        lock_tolerating_poison(&self.inner).stat_budget.insert(
            path.into(),
            StatBudget {
                remaining: n,
                permission_denied: false,
            },
        );
        self
    }

    /// Like [`Self::with_stat_failure_after`], but the failure is a
    /// permission error ([`SshError::SftpPermissionDenied`]).
    pub fn with_stat_permission_denied_after(self, path: impl Into<String>, n: usize) -> Self {
        lock_tolerating_poison(&self.inner).stat_budget.insert(
            path.into(),
            StatBudget {
                remaining: n,
                permission_denied: true,
            },
        );
        self
    }

    /// All paths currently holding a file.
    pub fn paths(&self) -> Vec<String> {
        lock_tolerating_poison(&self.inner)
            .files
            .keys()
            .cloned()
            .collect()
    }

    /// Issue #625: der simulierte Server bietet `posix-rename@openssh.com` an.
    pub fn with_posix_rename(self) -> Self {
        lock_tolerating_poison(&self.inner).posix_rename = true;
        self
    }

    /// Issue #625: `rename` mit diesem Quellpfad scheitert.
    pub fn with_rename_failure(self, from: impl Into<String>) -> Self {
        lock_tolerating_poison(&self.inner)
            .rename_fails_for
            .insert(from.into());
        self
    }

    /// Issue #625: `stat` meldet diesen Pfad als Ordner.
    pub fn with_dir(self, path: impl Into<String>) -> Self {
        lock_tolerating_poison(&self.inner).dirs.insert(path.into());
        self
    }

    /// Issue #1291: `read_link` returns `target` for the link at `path`.
    pub fn with_link(self, path: impl Into<String>, target: impl Into<String>) -> Self {
        lock_tolerating_poison(&self.inner)
            .links
            .insert(path.into(), target.into());
        self
    }

    /// Spec 0054, part 3: `real_path` returns `canonical` for `path`
    /// (otherwise it reports "unsupported" like the trait default).
    pub fn with_real_path(self, path: impl Into<String>, canonical: impl Into<String>) -> Self {
        lock_tolerating_poison(&self.inner)
            .real_paths
            .insert(path.into(), canonical.into());
        self
    }

    /// `lstat` of a path starting with `prefix` reports a directory, a symlink
    /// or, with both `false`, a regular file (taking precedence over a stored
    /// file of that name) — but only from the second such `lstat` on; the
    /// first one fails as "not found", the state before a privileged `ln`
    /// creates the name.
    pub fn with_lstat_prefix(
        self,
        prefix: impl Into<String>,
        is_dir: bool,
        is_symlink: bool,
    ) -> Self {
        let prefix = prefix.into();
        let seen = std::sync::atomic::AtomicBool::new(false);
        self.with_lstat_rule(move |path| {
            if !path.starts_with(prefix.as_str()) {
                return None;
            }
            if !seen.swap(true, std::sync::atomic::Ordering::SeqCst) {
                return Some(Err(MockSftpSession::not_found(path)));
            }
            Some(Ok(lstat_entry(path, is_dir, is_symlink)))
        })
    }

    /// Adds an `lstat` rule (see [`LstatRule`]); rules are asked in the order
    /// they were added.
    pub fn with_lstat_rule(
        self,
        rule: impl Fn(&str) -> Option<Result<RemoteEntry, SshError>> + Send + Sync + 'static,
    ) -> Self {
        lock_tolerating_poison(&self.inner)
            .lstat_rules
            .push(Arc::new(rule));
        self
    }

    /// Aufrufe in Reihenfolge, seit Erzeugung dieses (ggf. geklonten)
    /// Handles — s. Modul-Doc-Kommentar zum `Arc`-Zustand.
    pub fn calls(&self) -> Vec<String> {
        lock_tolerating_poison(&self.inner).calls.clone()
    }

    /// The `max_bytes` passed to each `read_file_capped` call, in order.
    pub fn capped_read_limits(&self) -> Vec<u64> {
        lock_tolerating_poison(&self.inner).capped_limits.clone()
    }

    /// Aktueller Inhalt eines Pfads, falls (noch) vorhanden — für Tests, die
    /// nach einem `write_file`/`remove`/`rename` den resultierenden Zustand
    /// direkt prüfen wollen, ohne selbst wieder über den Trait zu lesen.
    pub fn file_content(&self, path: &str) -> Option<Vec<u8>> {
        lock_tolerating_poison(&self.inner)
            .files
            .get(path)
            .map(|f| f.content.clone())
    }

    fn not_found(path: &str) -> SshError {
        SshError::SftpNoSuchFile(format!("Datei nicht gefunden: {path}"))
    }
}

/// Writer returned by [`MockSftpSession::create_file_exclusive_writer`] and
/// [`MockSftpSession::create_file_writer`].
struct MockExclusiveWriter {
    inner: Arc<StdMutex<Inner>>,
    path: String,
}

#[async_trait]
impl ExclusiveFileWriter for MockExclusiveWriter {
    async fn write(&mut self, offset: u64, data: &[u8]) -> Result<(), SshError> {
        let mut inner = lock_tolerating_poison(&self.inner);
        inner
            .calls
            .push(format!("exclusive_write {} {offset}", self.path));
        if inner
            .write_fails_containing
            .as_deref()
            .is_some_and(|n| self.path.contains(n))
        {
            return Err(SshError::ChannelError(format!(
                "no space left on device: {}",
                self.path
            )));
        }
        let file = inner
            .files
            .get_mut(&self.path)
            .ok_or_else(|| MockSftpSession::not_found(&self.path))?;
        let start = usize::try_from(offset).unwrap_or(usize::MAX);
        let end = start + data.len();
        if file.content.len() < end {
            file.content.resize(end, 0);
        }
        file.content[start..end].copy_from_slice(data);
        file.modified = Some(Utc::now());
        let hook = inner.on_write.clone();
        drop(inner);
        if let Some(hook) = hook {
            hook(&self.path, offset);
        }
        Ok(())
    }

    async fn attributes(&mut self) -> Result<OpenFileAttributes, SshError> {
        let inner = lock_tolerating_poison(&self.inner);
        let file = inner
            .files
            .get(&self.path)
            .ok_or_else(|| MockSftpSession::not_found(&self.path))?;
        let (uid, gid) = inner.owner_of(&self.path);
        Ok(OpenFileAttributes {
            uid,
            gid,
            permissions: Some(file.permissions),
        })
    }

    async fn set_owner(&mut self, uid: u32, gid: u32) -> Result<(), SshError> {
        let mut inner = lock_tolerating_poison(&self.inner);
        inner
            .calls
            .push(format!("fchown {} {uid} {gid}", self.path));
        if inner.chown_refused {
            return Err(SshError::SftpPermissionDenied(self.path.clone()));
        }
        inner.owners.insert(self.path.clone(), (uid, gid));
        Ok(())
    }

    async fn set_permissions(&mut self, mode: u32) -> Result<(), SshError> {
        let mut inner = lock_tolerating_poison(&self.inner);
        inner.calls.push(format!("fchmod {} {mode:o}", self.path));
        if let Some(file) = inner.files.get_mut(&self.path) {
            file.permissions = mode;
        }
        Ok(())
    }

    async fn finish(self: Box<Self>) -> Result<(), SshError> {
        let mut inner = lock_tolerating_poison(&self.inner);
        inner.calls.push(format!("exclusive_finish {}", self.path));
        if inner
            .finish_fails_containing
            .as_deref()
            .is_some_and(|n| self.path.contains(n))
        {
            return Err(SshError::ChannelError(format!(
                "close failed: {}",
                self.path
            )));
        }
        Ok(())
    }
}

#[async_trait]
impl SftpSession for MockSftpSession {
    async fn list_dir(&mut self, path: &str) -> Result<Vec<RemoteEntry>, SshError> {
        let mut inner = lock_tolerating_poison(&self.inner);
        inner.calls.push(format!("list_dir {path}"));
        let prefix = if path.ends_with('/') {
            path.to_string()
        } else {
            format!("{path}/")
        };
        Ok(inner
            .files
            .iter()
            .filter_map(|(p, f)| {
                let rest = p.strip_prefix(prefix.as_str())?;
                if rest.is_empty() || rest.contains('/') {
                    return None;
                }
                Some(RemoteEntry {
                    name: rest.to_string(),
                    path: p.clone(),
                    is_dir: false,
                    size: f.content.len() as u64,
                    permissions: f.permissions,
                    modified: f.modified,
                    uid: None,
                    gid: None,
                    owner: None,
                    group: None,
                    is_symlink: false,
                    is_regular_file: Some(true),
                    size_reported: true,
                })
            })
            .collect())
    }

    async fn read_file(&mut self, path: &str) -> Result<Vec<u8>, SshError> {
        let mut inner = lock_tolerating_poison(&self.inner);
        inner.calls.push(format!("read_file {path}"));
        inner
            .files
            .get(path)
            .map(|f| f.content.clone())
            .ok_or_else(|| Self::not_found(path))
    }

    async fn read_file_capped(
        &mut self,
        path: &str,
        max_bytes: u64,
        progress: &mut (dyn FnMut(u64) + Send),
    ) -> Result<Vec<u8>, SshError> {
        let mut inner = lock_tolerating_poison(&self.inner);
        inner.calls.push(format!("read_file_capped {path}"));
        inner.capped_limits.push(max_bytes);
        if let Some(message) = inner.read_errors.get(path) {
            return Err(SshError::SftpPermissionDenied(message.clone()));
        }
        let content = inner
            .files
            .get(path)
            .map(|f| f.content.clone())
            .ok_or_else(|| Self::not_found(path))?;
        let len = content
            .len()
            .min(usize::try_from(max_bytes).unwrap_or(usize::MAX));
        progress(len as u64);
        Ok(content[..len].to_vec())
    }

    async fn write_file(&mut self, path: &str, content: &[u8]) -> Result<(), SshError> {
        let mut inner = lock_tolerating_poison(&self.inner);
        inner.calls.push(format!("write_file {path}"));
        if inner.permission_denied_paths.contains(path) {
            return Err(SshError::SftpPermissionDenied(format!(
                "keine Schreibrechte für {path}"
            )));
        }
        inner.files.insert(
            path.to_string(),
            MockFile {
                content: content.to_vec(),
                permissions: 0o644,
                modified: Some(Utc::now()),
            },
        );
        Ok(())
    }

    async fn read_file_chunked(
        &mut self,
        path: &str,
        chunk_size: usize,
        on_chunk: &mut (dyn for<'a> FnMut(&'a [u8]) -> ChunkControl + Send),
    ) -> Result<TransferEnd, SshError> {
        let content = {
            let mut inner = lock_tolerating_poison(&self.inner);
            inner.calls.push(format!("read_file_chunked {path}"));
            if inner.read_fails_for.contains(path) {
                return Err(SshError::SftpPermissionDenied(format!(
                    "read denied: {path}"
                )));
            }
            inner
                .files
                .get(path)
                .map(|f| f.content.clone())
                .ok_or_else(|| Self::not_found(path))?
        };
        for chunk in content.chunks(chunk_size.max(1)) {
            if on_chunk(chunk) == ChunkControl::Stop {
                return Ok(TransferEnd::Stopped);
            }
        }
        Ok(TransferEnd::Completed)
    }

    async fn write_file_chunked(
        &mut self,
        path: &str,
        chunk_size: usize,
        next_chunk: &mut (dyn for<'a> FnMut(&'a mut [u8]) -> ChunkSource + Send),
    ) -> Result<TransferEnd, SshError> {
        {
            let mut inner = lock_tolerating_poison(&self.inner);
            inner.calls.push(format!("write_file_chunked {path}"));
            if inner.permission_denied_paths.contains(path) {
                return Err(SshError::SftpPermissionDenied(format!(
                    "keine Schreibrechte für {path}"
                )));
            }
        }
        let mut content = Vec::new();
        let mut buf = vec![0u8; chunk_size.max(1)];
        let end = loop {
            match next_chunk(&mut buf) {
                ChunkSource::Data(n) => content.extend_from_slice(&buf[..n]),
                ChunkSource::Eof => break TransferEnd::Completed,
                ChunkSource::Stop => break TransferEnd::Stopped,
            }
        };
        lock_tolerating_poison(&self.inner).files.insert(
            path.to_string(),
            MockFile {
                content,
                permissions: 0o644,
                modified: Some(Utc::now()),
            },
        );
        Ok(end)
    }

    async fn read_range(
        &mut self,
        path: &str,
        offset: u64,
        len: usize,
    ) -> Result<Vec<u8>, SshError> {
        let mut inner = lock_tolerating_poison(&self.inner);
        inner.calls.push(format!("read_range {path}"));
        inner.count_read_for_replacement(path);
        if let Some(budget) = inner.read_range_error_budget.get_mut(path) {
            if *budget == 0 {
                return Err(SshError::ChannelError(format!("read failed: {path}")));
            }
            *budget -= 1;
        }
        if let Some(budget) = inner.read_range_budget.get_mut(path) {
            if *budget == 0 {
                return Err(SshError::SftpPermissionDenied(format!(
                    "read denied: {path}"
                )));
            }
            *budget -= 1;
        }
        if inner.read_fails_for.contains(path) {
            return Err(SshError::SftpPermissionDenied(format!(
                "read denied: {path}"
            )));
        }
        let content = &inner
            .files
            .get(path)
            .ok_or_else(|| Self::not_found(path))?
            .content;
        let start = usize::try_from(offset)
            .unwrap_or(usize::MAX)
            .min(content.len());
        let end = start.saturating_add(len).min(content.len());
        Ok(content[start..end].to_vec())
    }

    async fn open_read(&mut self, path: &str) -> Result<Option<Box<dyn SftpReadHandle>>, SshError> {
        let mut inner = lock_tolerating_poison(&self.inner);
        if !inner.handle_reads {
            return Ok(None);
        }
        inner.calls.push(format!("open_read {path}"));
        if inner.read_fails_for.contains(path) {
            return Err(SshError::SftpPermissionDenied(format!(
                "read denied: {path}"
            )));
        }
        let file = inner
            .files
            .get(path)
            .ok_or_else(|| Self::not_found(path))?
            .clone();
        let size = inner.reported_sizes.get(path).copied();
        Ok(Some(Box::new(MockReadHandle {
            inner: Arc::clone(&self.inner),
            path: path.to_string(),
            file,
            size,
            opened_at: inner.replacements.get(path).copied().unwrap_or(0),
        })))
    }

    async fn write_range(
        &mut self,
        path: &str,
        offset: u64,
        data: &[u8],
        truncate: bool,
    ) -> Result<(), SshError> {
        let mut inner = lock_tolerating_poison(&self.inner);
        inner.calls.push(format!("write_range {path}"));
        if inner.permission_denied_paths.contains(path) {
            return Err(SshError::SftpPermissionDenied(format!(
                "keine Schreibrechte für {path}"
            )));
        }
        if truncate {
            inner.files.insert(
                path.to_string(),
                MockFile {
                    content: Vec::new(),
                    permissions: 0o644,
                    modified: Some(Utc::now()),
                },
            );
        }
        if inner
            .write_fails_containing
            .as_deref()
            .is_some_and(|n| path.contains(n))
        {
            return Err(SshError::ChannelError(format!(
                "no space left on device: {path}"
            )));
        }
        let file = inner
            .files
            .get_mut(path)
            .ok_or_else(|| Self::not_found(path))?;
        let start = usize::try_from(offset).unwrap_or(usize::MAX);
        if file.content.len() < start {
            file.content.resize(start, 0);
        }
        let end = start + data.len();
        if file.content.len() < end {
            file.content.resize(end, 0);
        }
        file.content[start..end].copy_from_slice(data);
        file.modified = Some(Utc::now());
        Ok(())
    }

    async fn read_link(&mut self, path: &str) -> Result<String, SshError> {
        let mut inner = lock_tolerating_poison(&self.inner);
        inner.calls.push(format!("read_link {path}"));
        inner
            .links
            .get(path)
            .cloned()
            .ok_or_else(|| SshError::ChannelError(format!("not a link: {path}")))
    }

    async fn real_path(&mut self, path: &str) -> Result<String, SshError> {
        let mut inner = lock_tolerating_poison(&self.inner);
        inner.calls.push(format!("real_path {path}"));
        inner
            .real_paths
            .get(path)
            .cloned()
            .ok_or_else(|| SshError::ChannelError("real_path is not supported".into()))
    }

    async fn stat(&mut self, path: &str) -> Result<RemoteEntry, SshError> {
        let on_stat = lock_tolerating_poison(&self.inner).on_stat.clone();
        if let Some(hook) = on_stat {
            hook();
        }
        let mut inner = lock_tolerating_poison(&self.inner);
        inner.calls.push(format!("stat {path}"));
        if let Some(budget) = inner.stat_budget.get_mut(path) {
            if budget.remaining == 0 {
                return Err(if budget.permission_denied {
                    SshError::SftpPermissionDenied(format!("stat denied: {path}"))
                } else {
                    SshError::ChannelError(format!("stat failed: {path}"))
                });
            }
            budget.remaining -= 1;
        }
        if inner.dirs.contains(path) {
            return Ok(RemoteEntry {
                name: path.rsplit('/').next().unwrap_or(path).to_string(),
                path: path.to_string(),
                is_dir: true,
                size: 0,
                permissions: 0o755,
                modified: None,
                uid: None,
                gid: None,
                owner: None,
                group: None,
                is_symlink: false,
                is_regular_file: Some(false),
                size_reported: true,
            });
        }
        let reported = inner
            .first_stat_sizes
            .remove(path)
            .or_else(|| inner.reported_sizes.get(path).copied());
        inner
            .files
            .get(path)
            .map(|f| RemoteEntry {
                name: path.rsplit('/').next().unwrap_or(path).to_string(),
                path: path.to_string(),
                is_dir: false,
                size: reported.unwrap_or(f.content.len() as u64),
                permissions: f.permissions,
                modified: f.modified,
                uid: inner.owners.get(path).map(|o| o.0),
                gid: inner.owners.get(path).map(|o| o.1),
                owner: None,
                group: None,
                is_symlink: false,
                is_regular_file: Some(true),
                size_reported: true,
            })
            .ok_or_else(|| Self::not_found(path))
    }

    /// Dieser Mock kennt keine Symlinks (nur flache Dateien, s. Moduldoc-
    /// Kommentar) — identisch zu `stat`, nur mit eigener Aufruf-Verfolgung,
    /// damit ein Test verifizieren kann, DASS `lstat` (statt `stat`)
    /// aufgerufen wurde, falls das für Spec 0054, Teil 3 relevant wird.
    async fn lstat(&mut self, path: &str) -> Result<RemoteEntry, SshError> {
        let mut inner = lock_tolerating_poison(&self.inner);
        inner.calls.push(format!("lstat {path}"));
        if let Some(answer) = inner.lstat_rules.iter().find_map(|rule| rule(path)) {
            return answer;
        }
        // A folder that holds a stored entry exists, as on a real server.
        let prefix = format!("{}/", path.trim_end_matches('/'));
        let holds_entries = inner
            .files
            .keys()
            .chain(inner.dirs.iter())
            .chain(inner.links.keys())
            .any(|k| k.starts_with(&prefix));
        inner
            .files
            .get(path)
            .map(|f| RemoteEntry {
                name: path.rsplit('/').next().unwrap_or(path).to_string(),
                path: path.to_string(),
                is_dir: false,
                size: f.content.len() as u64,
                permissions: f.permissions,
                modified: f.modified,
                uid: inner.owner_of(path).0,
                gid: inner.owner_of(path).1,
                owner: None,
                group: None,
                is_symlink: false,
                is_regular_file: Some(true),
                size_reported: true,
            })
            .or_else(|| {
                holds_entries.then(|| RemoteEntry {
                    name: path.rsplit('/').next().unwrap_or(path).to_string(),
                    path: path.to_string(),
                    is_dir: true,
                    size: 0,
                    permissions: 0o755,
                    modified: None,
                    uid: Some(0),
                    gid: None,
                    owner: None,
                    group: None,
                    is_symlink: false,
                    is_regular_file: Some(false),
                    size_reported: true,
                })
            })
            .ok_or_else(|| Self::not_found(path))
    }

    async fn remove(&mut self, path: &str) -> Result<(), SshError> {
        let mut inner = lock_tolerating_poison(&self.inner);
        inner.calls.push(format!("remove {path}"));
        if inner.permission_denied_paths.contains(path) {
            return Err(SshError::SftpPermissionDenied(format!(
                "keine Schreibrechte für {path}"
            )));
        }
        if inner
            .remove_fails_containing
            .as_deref()
            .is_some_and(|needle| path.contains(needle))
        {
            return Err(SshError::ChannelError(format!("remove {path} failed")));
        }
        inner
            .take_entry(path)
            .map(|_| ())
            .ok_or_else(|| Self::not_found(path))
    }

    async fn rename(&mut self, from: &str, to: &str) -> Result<(), SshError> {
        let mut inner = lock_tolerating_poison(&self.inner);
        inner.calls.push(format!("rename {from} -> {to}"));
        if inner.rename_fails_for.contains(from)
            || inner
                .rename_fails_containing
                .as_deref()
                .is_some_and(|needle| from.contains(needle))
        {
            return Err(SshError::ChannelError(format!("rename {from} failed")));
        }
        let owner = inner.owners.get(from).copied();
        let file = inner
            .take_entry(from)
            .ok_or_else(|| Self::not_found(from))?;
        inner.owners.remove(to);
        if let Some(owner) = owner {
            inner.owners.insert(to.to_string(), owner);
        }
        inner.files.insert(to.to_string(), file);
        Ok(())
    }

    async fn posix_rename(&mut self, from: &str, to: &str) -> Result<bool, SshError> {
        let mut inner = lock_tolerating_poison(&self.inner);
        if !inner.posix_rename {
            return Ok(false);
        }
        inner.calls.push(format!("posix_rename {from} -> {to}"));
        let owner = inner.owners.get(from).copied();
        let file = inner
            .take_entry(from)
            .ok_or_else(|| Self::not_found(from))?;
        inner.owners.remove(to);
        if let Some(owner) = owner {
            inner.owners.insert(to.to_string(), owner);
        }
        inner.files.insert(to.to_string(), file);
        Ok(true)
    }

    async fn create_dir(&mut self, path: &str) -> Result<(), SshError> {
        lock_tolerating_poison(&self.inner)
            .calls
            .push(format!("create_dir {path}"));
        Ok(())
    }

    /// Wie `create_dir`: reine Aufruf-Verfolgung, kein echtes
    /// Verzeichnis-Modell (dieser Mock kennt nur flache Dateien, s.
    /// Moduldoc-Kommentar) — für die orchestration-seitigen
    /// `ReadRemoteFile`/`WriteRemoteFile`-Tests, die diesen Mock nutzen,
    /// reicht das; die tatsächliche Rekursions-/Verzeichnis-Logik von Spec
    /// 0054, Teil 3 wird gegen den echten lokalen Pseudo-Server getestet
    /// (`ssh-transport`s Integrationstests).
    async fn create_file_exclusive(&mut self, path: &str) -> Result<(), SshError> {
        let mut inner = lock_tolerating_poison(&self.inner);
        inner.calls.push(format!("create_file_exclusive {path}"));
        let parent = path.rsplit_once('/').map_or("", |(parent, _)| parent);
        if inner.permission_denied_paths.contains(path) || inner.unwritable_dirs.contains(parent) {
            return Err(SshError::SftpPermissionDenied(format!(
                "keine Schreibrechte für {path}"
            )));
        }
        if inner.files.contains_key(path) {
            return Err(SshError::SftpAlreadyExists(path.to_string()));
        }
        inner.files.insert(
            path.to_string(),
            MockFile {
                content: Vec::new(),
                permissions: 0o644,
                modified: Some(Utc::now()),
            },
        );
        Ok(())
    }

    /// Like `create_file_exclusive`; the writer logs `exclusive_write <path>
    /// <offset>` per write (never `write_range`, which reopens by name).
    async fn create_file_exclusive_writer(
        &mut self,
        path: &str,
    ) -> Result<Box<dyn ExclusiveFileWriter>, SshError> {
        self.writer_open_failure(format!("create_file_exclusive {path}"))?;
        self.create_file_exclusive(path).await?;
        Ok(Box::new(MockExclusiveWriter {
            inner: Arc::clone(&self.inner),
            path: path.to_string(),
        }))
    }

    /// Like `create_file_exclusive_writer` with mode 0600, owned by the
    /// login user ([`MockSftpSession::with_login`]).
    async fn create_private_file_writer(
        &mut self,
        path: &str,
    ) -> Result<Box<dyn ExclusiveFileWriter>, SshError> {
        let writer = self.create_file_exclusive_writer(path).await?;
        let mut inner = lock_tolerating_poison(&self.inner);
        if let Some(file) = inner.files.get_mut(path) {
            file.permissions = 0o600;
        }
        if let Some(login) = inner.login {
            inner.owners.insert(path.to_string(), login);
        }
        Ok(writer)
    }

    /// Like `write_file`'s create-or-empty; the writer logs `exclusive_write
    /// <path> <offset>` per write, like the exclusive one.
    async fn create_file_writer(
        &mut self,
        path: &str,
    ) -> Result<Box<dyn ExclusiveFileWriter>, SshError> {
        self.writer_open_failure(format!("create_file_writer {path}"))?;
        let mut inner = lock_tolerating_poison(&self.inner);
        inner.calls.push(format!("create_file_writer {path}"));
        if inner.permission_denied_paths.contains(path) {
            return Err(SshError::SftpPermissionDenied(format!(
                "keine Schreibrechte für {path}"
            )));
        }
        inner.files.insert(
            path.to_string(),
            MockFile {
                content: Vec::new(),
                permissions: 0o644,
                modified: Some(Utc::now()),
            },
        );
        Ok(Box::new(MockExclusiveWriter {
            inner: Arc::clone(&self.inner),
            path: path.to_string(),
        }))
    }

    async fn remove_dir(&mut self, path: &str) -> Result<(), SshError> {
        lock_tolerating_poison(&self.inner)
            .calls
            .push(format!("remove_dir {path}"));
        Ok(())
    }

    async fn set_owner(&mut self, path: &str, uid: u32, gid: u32) -> Result<(), SshError> {
        let mut inner = lock_tolerating_poison(&self.inner);
        inner.calls.push(format!("set_owner {path} {uid} {gid}"));
        Ok(())
    }

    async fn set_permissions(&mut self, path: &str, mode: u32) -> Result<(), SshError> {
        let mut inner = lock_tolerating_poison(&self.inner);
        inner.calls.push(format!("set_permissions {path} {mode:o}"));
        if let Some(file) = inner.files.get_mut(path) {
            file.permissions = mode;
        }
        Ok(())
    }
}

/// Handle of [`MockSftpSession::open_read`]: stands for the file it was opened
/// on. A replacement puts a new file at the path and leaves this one as it was
/// (like an unlinked inode); an in-place change is visible through it. Reads
/// still count towards a configured change of the path.
struct MockReadHandle {
    inner: Arc<StdMutex<Inner>>,
    path: String,
    /// The file as it was when opened.
    file: MockFile,
    size: Option<u64>,
    /// `replacements` of the path at open time.
    opened_at: u32,
}

impl MockReadHandle {
    /// The file this handle stands for right now.
    fn current(&self, inner: &Inner) -> MockFile {
        let replaced = inner.replacements.get(&self.path).copied().unwrap_or(0) != self.opened_at;
        match inner.files.get(&self.path) {
            Some(live) if !replaced => live.clone(),
            _ => self.file.clone(),
        }
    }
}

#[async_trait]
impl SftpReadHandle for MockReadHandle {
    async fn read_range(&mut self, offset: u64, len: usize) -> Result<Vec<u8>, SshError> {
        let mut inner = lock_tolerating_poison(&self.inner);
        inner.calls.push(format!("handle_read_range {}", self.path));
        inner.count_read_for_replacement(&self.path);
        let file = self.current(&inner);
        let content = &file.content;
        let start = usize::try_from(offset)
            .unwrap_or(usize::MAX)
            .min(content.len());
        let end = start.saturating_add(len).min(content.len());
        Ok(content[start..end].to_vec())
    }

    async fn fstat(&mut self) -> Result<RemoteEntry, SshError> {
        let mut inner = lock_tolerating_poison(&self.inner);
        inner.calls.push(format!("fstat {}", self.path));
        let file = self.current(&inner);
        Ok(RemoteEntry {
            name: self
                .path
                .rsplit('/')
                .next()
                .unwrap_or(&self.path)
                .to_string(),
            path: self.path.clone(),
            is_dir: false,
            size: self.size.unwrap_or(file.content.len() as u64),
            permissions: file.permissions,
            modified: file.modified,
            uid: None,
            gid: None,
            owner: None,
            group: None,
            is_symlink: false,
            is_regular_file: Some(true),
            size_reported: true,
        })
    }
}
