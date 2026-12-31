//! Tests of the file-browser SFTP logic (issue #849). The rename-overwrite
//! tests moved here from `app-shell`.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ssh_manager_core::ssh::mock::MockSftpSession;
use ssh_manager_core::ssh::{ChunkControl, ChunkSource, TransferEnd};

use super::*;

/// Progress double; can stop after a number of `is_user_stopped` checks.
#[derive(Default)]
struct Progress {
    stopped: AtomicBool,
    stop_after_checks: Mutex<Option<u64>>,
    checks: AtomicU64,
    begun: AtomicBool,
    done: AtomicU64,
    total: Mutex<Option<u64>>,
    /// Runs once when the operation reports its total, i.e. between reading
    /// the tree and changing it.
    on_total: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl OpProgress for Progress {
    fn is_user_stopped(&self) -> bool {
        let n = self.checks.fetch_add(1, Ordering::SeqCst);
        if let Some(limit) = *self.stop_after_checks.lock().unwrap() {
            if n >= limit {
                return true;
            }
        }
        self.stopped.load(Ordering::SeqCst)
    }
    fn begin_entries(&self) {
        self.begun.store(true, Ordering::SeqCst);
    }
    fn set_files(&self, done: u64, total: Option<u64>) {
        self.done.store(done, Ordering::SeqCst);
        *self.total.lock().unwrap() = total;
        if let Some(hook) = self.on_total.lock().unwrap().take() {
            hook();
        }
    }
    fn add_files_done(&self) {
        self.done.fetch_add(1, Ordering::SeqCst);
    }
}

#[derive(Clone)]
struct Node {
    is_dir: bool,
    is_symlink: bool,
    permissions: u32,
    uid: u32,
    gid: u32,
    /// Content of a file (used for `/etc/passwd`, `/etc/group`).
    content: Vec<u8>,
}

/// A request kind (`real_path`, `lstat`) and what happens right after it.
type AfterCall = (&'static str, Box<dyn FnOnce() + Send>);

/// In-memory tree. A symlink to a directory is `is_dir: false,
/// is_symlink: true` under `lstat`/`list_dir` (like a real server's lstat
/// view) and has the children of its target listed under the link path, so a
/// walk that wrongly entered it would find them. Log: every mutating call.
#[derive(Clone, Default)]
struct TreeSftp {
    nodes: Arc<Mutex<BTreeMap<String, Node>>>,
    log: Arc<Mutex<Vec<String>>>,
    /// Issue #1291: `readlink` targets (absolute node path) by link path;
    /// only links registered here are followed by `stat`.
    link_targets: Arc<Mutex<BTreeMap<String, String>>>,
    /// Issue #1291: every `stat`/`read_link` call, for call-count tests.
    resolve_calls: Arc<Mutex<Vec<String>>>,
    /// Answers `real_path` (off: "unsupported", like a fake without it).
    real_path: Arc<AtomicBool>,
    /// Reports the elevated channel (`SftpSession::runs_elevated`).
    elevated: Arc<AtomicBool>,
    /// `real_path` answers with a doubled leading and a trailing slash.
    odd_spelling: Arc<AtomicBool>,
    /// One-shot actions run after the next `real_path` / `lstat` answered:
    /// someone changing the tree between two requests.
    after_call: Arc<Mutex<Vec<AfterCall>>>,
    /// The session's working folder: a path without a leading `/` is meant
    /// below it (empty: such a path is read from `/`).
    home: Arc<Mutex<String>>,
}

impl TreeSftp {
    fn add(self, path: &str, is_dir: bool, permissions: u32) -> Self {
        self.nodes.lock().unwrap().insert(
            path.to_string(),
            Node {
                is_dir,
                is_symlink: false,
                permissions,
                uid: 1000,
                gid: 1000,
                content: Vec::new(),
            },
        );
        self
    }
    fn dir(self, path: &str) -> Self {
        self.add(path, true, 0o755)
    }
    fn file(self, path: &str) -> Self {
        self.add(path, false, 0o644)
    }
    fn file_with(self, path: &str, content: &str) -> Self {
        let s = self.file(path);
        s.nodes.lock().unwrap().get_mut(path).unwrap().content = content.as_bytes().to_vec();
        s
    }
    /// A symlink pointing at a directory elsewhere in the tree.
    fn symlink_to_dir(self, path: &str) -> Self {
        let s = self.file(path);
        s.nodes.lock().unwrap().get_mut(path).unwrap().is_symlink = true;
        s
    }
    /// A symlink whose target path `target` is (or is not) in the tree.
    fn link(self, path: &str, target: &str) -> Self {
        let s = self.symlink_to_dir(path);
        s.link_targets
            .lock()
            .unwrap()
            .insert(path.to_string(), target.to_string());
        s
    }
    fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }
    /// What a server does with `path`: every component that is a link with
    /// a registered target is replaced by that target; the last one only
    /// with `follow_last`.
    fn resolve(&self, path: &str, follow_last: bool) -> String {
        let targets = self.link_targets.lock().unwrap();
        let home = self.home.lock().unwrap().clone();
        let path = if path.starts_with('/') || home.is_empty() {
            path.to_string()
        } else {
            format!("{home}/{path}")
        };
        let names: Vec<&str> = path
            .split('/')
            .filter(|n| !n.is_empty() && *n != ".")
            .collect();
        let mut current = String::new();
        for (i, name) in names.iter().enumerate() {
            current = format!("{current}/{name}");
            if i + 1 < names.len() || follow_last {
                if let Some(target) = targets.get(&current) {
                    current = target.clone();
                }
            }
        }
        if current.is_empty() {
            "/".to_string()
        } else {
            current
        }
    }
    /// Someone with write access inside the tree moves the folder `dir`
    /// away and puts a link to `target` in its place.
    fn swap_for_link(&self, dir: &str, target: &str) {
        let mut nodes = self.nodes.lock().unwrap();
        let moved: Vec<(String, Node)> = nodes
            .iter()
            .filter(|(p, _)| *p == dir || p.starts_with(&format!("{dir}/")))
            .map(|(p, n)| (p.clone(), n.clone()))
            .collect();
        for (p, n) in moved {
            nodes.remove(&p);
            nodes.insert(format!("{dir}.old{}", &p[dir.len()..]), n);
        }
        let mut link = nodes.get(&format!("{dir}.old")).unwrap().clone();
        link.is_dir = false;
        link.is_symlink = true;
        nodes.insert(dir.to_string(), link);
        drop(nodes);
        self.link_targets
            .lock()
            .unwrap()
            .insert(dir.to_string(), target.to_string());
    }
    fn fire_after(&self, call: &str) {
        let hook = {
            let mut hooks = self.after_call.lock().unwrap();
            hooks
                .iter()
                .position(|(c, _)| *c == call)
                .map(|i| hooks.remove(i).1)
        };
        if let Some(hook) = hook {
            hook();
        }
    }
    fn entry(path: &str, n: &Node) -> RemoteEntry {
        RemoteEntry {
            name: path.rsplit('/').next().unwrap().to_string(),
            path: path.to_string(),
            is_dir: n.is_dir,
            size: n.content.len() as u64,
            permissions: n.permissions,
            modified: None,
            uid: Some(n.uid),
            gid: Some(n.gid),
            owner: None,
            group: None,
            is_symlink: n.is_symlink,
            is_regular_file: Some(!n.is_dir && !n.is_symlink),
            size_reported: true,
        }
    }
    fn missing(path: &str) -> SshError {
        SshError::ChannelError(format!("not found: {path}"))
    }
}

#[async_trait]
impl SftpSession for TreeSftp {
    async fn list_dir(&mut self, path: &str) -> Result<Vec<RemoteEntry>, SshError> {
        let resolved = self.resolve(path, true);
        let prefix = format!("{}/", resolved.trim_end_matches('/'));
        let shown = path.trim_end_matches('/');
        Ok(self
            .nodes
            .lock()
            .unwrap()
            .iter()
            .filter(|(p, _)| {
                p.strip_prefix(&prefix)
                    .is_some_and(|rest| !rest.is_empty() && !rest.contains('/'))
            })
            .map(|(p, n)| Self::entry(&format!("{shown}/{}", &p[prefix.len()..]), n))
            .collect())
    }
    async fn read_file(&mut self, path: &str) -> Result<Vec<u8>, SshError> {
        self.nodes
            .lock()
            .unwrap()
            .get(path)
            .map(|n| n.content.clone())
            .ok_or_else(|| Self::missing(path))
    }
    async fn read_file_capped(
        &mut self,
        path: &str,
        _max: u64,
        _progress: &mut (dyn FnMut(u64) + Send),
    ) -> Result<Vec<u8>, SshError> {
        self.read_file(path).await
    }
    async fn write_file(&mut self, _: &str, _: &[u8]) -> Result<(), SshError> {
        unreachable!()
    }
    async fn read_file_chunked(
        &mut self,
        _: &str,
        _: usize,
        _: &mut (dyn for<'a> FnMut(&'a [u8]) -> ChunkControl + Send),
    ) -> Result<TransferEnd, SshError> {
        unreachable!()
    }
    async fn write_file_chunked(
        &mut self,
        _: &str,
        _: usize,
        _: &mut (dyn for<'a> FnMut(&'a mut [u8]) -> ChunkSource + Send),
    ) -> Result<TransferEnd, SshError> {
        unreachable!()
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
        self.resolve_calls
            .lock()
            .unwrap()
            .push(format!("stat {path}"));
        let target = self.link_targets.lock().unwrap().get(path).cloned();
        match target {
            Some(t) => {
                let nodes = self.nodes.lock().unwrap();
                let n = nodes.get(&t).ok_or_else(|| Self::missing(&t))?;
                Ok(Self::entry(path, n))
            }
            None => self.lstat(path).await,
        }
    }
    async fn read_link(&mut self, path: &str) -> Result<String, SshError> {
        self.resolve_calls
            .lock()
            .unwrap()
            .push(format!("read_link {path}"));
        self.link_targets
            .lock()
            .unwrap()
            .get(path)
            .cloned()
            .ok_or_else(|| Self::missing(path))
    }
    async fn lstat(&mut self, path: &str) -> Result<RemoteEntry, SshError> {
        let resolved = self.resolve(path, false);
        let answer = self
            .nodes
            .lock()
            .unwrap()
            .get(&resolved)
            .map(|n| Self::entry(path, n))
            .ok_or_else(|| Self::missing(path));
        self.fire_after("lstat");
        answer
    }
    fn runs_elevated(&self) -> bool {
        self.elevated.load(Ordering::SeqCst)
    }
    /// Plain `REALPATH` of `.`: answers without the link-resolving form, as
    /// long as the test gave the fake a home folder.
    async fn home_path(&mut self) -> Result<String, SshError> {
        if self.real_path.load(Ordering::SeqCst) {
            return self.real_path(".").await;
        }
        let home = self.home.lock().unwrap().clone();
        if home.is_empty() {
            return Err(SshError::ChannelError("no home folder".into()));
        }
        Ok(home)
    }
    async fn real_path(&mut self, path: &str) -> Result<String, SshError> {
        if !self.real_path.load(Ordering::SeqCst) {
            return Err(SshError::ChannelError("real_path is not supported".into()));
        }
        let resolved = self.resolve(path, true);
        let known = self.nodes.lock().unwrap().contains_key(&resolved);
        let answer = if !known {
            Err(Self::missing(path))
        } else if self.odd_spelling.load(Ordering::SeqCst) {
            Ok(format!("/{resolved}/"))
        } else {
            Ok(resolved)
        };
        self.fire_after("real_path");
        answer
    }
    async fn remove(&mut self, path: &str) -> Result<(), SshError> {
        let path = &self.resolve(path, false);
        self.log.lock().unwrap().push(format!("remove {path}"));
        self.nodes
            .lock()
            .unwrap()
            .remove(path)
            .map(|_| ())
            .ok_or_else(|| Self::missing(path))
    }
    async fn rename(&mut self, _: &str, _: &str) -> Result<(), SshError> {
        unreachable!()
    }
    async fn posix_rename(&mut self, _: &str, _: &str) -> Result<bool, SshError> {
        unreachable!()
    }
    async fn create_dir(&mut self, _: &str) -> Result<(), SshError> {
        unreachable!()
    }
    async fn create_file_exclusive(&mut self, _: &str) -> Result<(), SshError> {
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
    async fn remove_dir(&mut self, path: &str) -> Result<(), SshError> {
        let path = &self.resolve(path, false);
        self.log.lock().unwrap().push(format!("remove_dir {path}"));
        self.nodes
            .lock()
            .unwrap()
            .remove(path)
            .map(|_| ())
            .ok_or_else(|| Self::missing(path))
    }
    async fn set_owner(&mut self, path: &str, uid: u32, gid: u32) -> Result<(), SshError> {
        let path = self.resolve(path, true);
        self.log
            .lock()
            .unwrap()
            .push(format!("set_owner {path} {uid} {gid}"));
        Ok(())
    }
    async fn set_permissions(&mut self, path: &str, mode: u32) -> Result<(), SshError> {
        let path = self.resolve(path, true);
        self.log
            .lock()
            .unwrap()
            .push(format!("set_permissions {path} {mode:o}"));
        Ok(())
    }
}

fn entry(is_dir: bool, permissions: u32) -> RemoteEntry {
    TreeSftp::entry(
        "/x",
        &Node {
            is_dir,
            is_symlink: false,
            permissions,
            uid: 1,
            gid: 1,
            content: Vec::new(),
        },
    )
}

#[tokio::test]
async fn test_delete_recursive_never_descends_into_a_symlinked_directory() {
    // `/t/link` is a symlink to a directory with a file; the tree below the
    // link path must stay untouched, only the link itself is removed.
    let mut sftp = TreeSftp::default()
        .dir("/t")
        .file("/t/a")
        .symlink_to_dir("/t/link")
        .file("/t/link/secret");
    let op = Progress::default();
    assert_eq!(
        delete_recursive(&mut sftp, "/t", &op).await.unwrap(),
        Some(())
    );
    let log = sftp.log();
    assert!(log.contains(&"remove /t/link".to_string()), "{log:?}");
    assert!(!log.iter().any(|c| c.contains("/t/link/")), "{log:?}");
    assert!(sftp.nodes.lock().unwrap().contains_key("/t/link/secret"));
}

#[tokio::test]
async fn test_delete_recursive_on_a_root_symlink_only_removes_the_link() {
    let mut sftp = TreeSftp::default()
        .symlink_to_dir("/link")
        .file("/link/secret");
    let op = Progress::default();
    delete_recursive(&mut sftp, "/link", &op).await.unwrap();
    assert_eq!(sftp.log(), vec!["remove /link".to_string()]);
}

#[tokio::test]
async fn test_delete_recursive_removes_files_then_dirs_deepest_first() {
    let mut sftp = TreeSftp::default()
        .dir("/t")
        .dir("/t/d")
        .file("/t/d/f")
        .file("/t/a");
    let op = Progress::default();
    delete_recursive(&mut sftp, "/t", &op).await.unwrap();
    let log = sftp.log();
    let dir_d = log.iter().position(|c| c == "remove_dir /t/d").unwrap();
    let dir_t = log.iter().position(|c| c == "remove_dir /t").unwrap();
    let file_f = log.iter().position(|c| c == "remove /t/d/f").unwrap();
    assert!(file_f < dir_d && dir_d < dir_t, "{log:?}");
    assert!(op.begun.load(Ordering::SeqCst));
    assert_eq!(*op.total.lock().unwrap(), Some(4));
    assert_eq!(op.done.load(Ordering::SeqCst), 4);
}

#[tokio::test]
async fn test_delete_recursive_stops_between_entries_when_stopped() {
    let mut sftp = TreeSftp::default()
        .dir("/t")
        .file("/t/a")
        .file("/t/b")
        .file("/t/c");
    let op = Progress::default();
    // checks: start, per-dir (1), then before/after each file
    *op.stop_after_checks.lock().unwrap() = Some(4);
    assert_eq!(delete_recursive(&mut sftp, "/t", &op).await.unwrap(), None);
    let log = sftp.log();
    assert!(!log.is_empty() && log.len() < 4, "{log:?}");
    assert!(!log.iter().any(|c| c.starts_with("remove_dir")), "{log:?}");
}

#[tokio::test]
async fn test_delete_recursive_already_stopped_touches_nothing() {
    let mut sftp = TreeSftp::default().dir("/t").file("/t/a");
    let op = Progress::default();
    op.stopped.store(true, Ordering::SeqCst);
    assert_eq!(delete_recursive(&mut sftp, "/t", &op).await.unwrap(), None);
    assert!(sftp.log().is_empty());
}

#[test]
fn test_recursive_entry_mode_for_files_ignores_special_bits_and_adds_no_execute() {
    let f = entry(false, 0o4644);
    assert_eq!(recursive_entry_mode(&f, 0o644, false), 0o644);
    assert_eq!(recursive_entry_mode(&f, 0o2755, true), 0o755);
    assert_eq!(recursive_entry_mode(&f, 0o600, false), 0o600);
}

#[test]
fn test_recursive_entry_mode_for_folders_adds_execute_where_readable() {
    let d = entry(true, 0o755);
    assert_eq!(recursive_entry_mode(&d, 0o644, false), 0o755);
    assert_eq!(recursive_entry_mode(&d, 0o600, false), 0o700);
    assert_eq!(recursive_entry_mode(&d, 0o000, false), 0o000);
}

#[test]
fn test_recursive_entry_mode_keeps_folder_special_bits_unless_applied() {
    let d = entry(true, 0o2755);
    assert_eq!(recursive_entry_mode(&d, 0o644, false), 0o2755);
    assert_eq!(recursive_entry_mode(&d, 0o1644, true), 0o1755);
    assert_eq!(recursive_entry_mode(&d, 0o644, true), 0o755);
}

#[tokio::test]
async fn test_chown_ids_resolve_names_numbers_and_reject_empty_input() {
    let mut sftp = TreeSftp::default()
        .dir("/etc")
        .file_with("/etc/passwd", "alice:x:1001:1001::/home/alice:/bin/sh\n")
        .file_with("/etc/group", "staff:x:50:\n");
    // names
    assert_eq!(
        resolve_chown_ids(&mut sftp, Some("alice"), Some("staff"))
            .await
            .unwrap(),
        (Some(1001), Some(50))
    );
    // numbers (no lookup needed) and trimming
    assert_eq!(
        resolve_chown_ids(&mut sftp, Some(" 7 "), None)
            .await
            .unwrap(),
        (Some(7), None)
    );
    // empty / blank input
    for (o, g) in [(None, None), (Some(""), Some("  "))] {
        let err = resolve_chown_ids(&mut sftp, o, g).await.unwrap_err();
        assert_eq!(err.code, Some(CHOWN_NOTHING_TO_CHANGE));
    }
    // unknown names
    let err = resolve_chown_ids(&mut sftp, Some("mallory"), None)
        .await
        .unwrap_err();
    assert_eq!(err.code, Some(CHOWN_UNKNOWN_USER));
    let err = resolve_chown_ids(&mut sftp, None, Some("nogroup"))
        .await
        .unwrap_err();
    assert_eq!(err.code, Some(CHOWN_UNKNOWN_GROUP));
}

#[tokio::test]
async fn test_chown_recursive_skips_symlinks_below_the_root() {
    let mut sftp = TreeSftp::default()
        .dir("/t")
        .file("/t/a")
        .symlink_to_dir("/t/link");
    let op = Progress::default();
    let n = chown_recursive(&mut sftp, "/t", Some(5), Some(6), true, &op)
        .await
        .unwrap();
    assert_eq!(n, Some(2));
    let log = sftp.log();
    assert!(!log.iter().any(|c| c.contains("/t/link")), "{log:?}");
    assert_eq!(log.last().unwrap(), "set_owner /t 5 6");
}

#[tokio::test]
async fn test_chmod_recursive_applies_entry_modes_deepest_first() {
    let mut sftp = TreeSftp::default().dir("/t").dir("/t/d").file("/t/d/f");
    let op = Progress::default();
    let n = chmod_recursive(&mut sftp, "/t", 0o600, true, false, &op)
        .await
        .unwrap();
    assert_eq!(n, Some(3));
    let log = sftp.log();
    assert_eq!(log.first().unwrap(), "set_permissions /t/d/f 600");
    assert_eq!(log.last().unwrap(), "set_permissions /t 700");
}

#[tokio::test]
async fn test_chmod_recursive_skips_symlinks_below_the_root() {
    // SETSTAT follows links: a link in the tree would hand the chosen mode to
    // its target outside the tree.
    let mut sftp = TreeSftp::default()
        .dir("/t")
        .file("/t/a")
        .symlink_to_dir("/t/link");
    let op = Progress::default();
    let n = chmod_recursive(&mut sftp, "/t", 0o600, true, false, &op)
        .await
        .unwrap();
    let log = sftp.log();
    assert!(!log.iter().any(|c| c.contains("/t/link")), "{log:?}");
    assert_eq!(n, Some(2));
    assert_eq!(
        log,
        vec!["set_permissions /t/a 600", "set_permissions /t 700"]
    );
}

struct TreeLister(TreeSftp);

#[async_trait]
impl DirLister for TreeLister {
    async fn list_dir(&mut self, path: &str) -> CommandResult<Vec<RemoteEntry>> {
        Ok(self.0.list_dir(path).await?)
    }
}

#[derive(Default)]
struct Collect {
    seen: Vec<(String, String)>,
    fail_on: Option<String>,
}

#[async_trait]
impl TreeVisitor for Collect {
    async fn visit(&mut self, dir: &str, entry: RemoteEntry) -> CommandResult<()> {
        if self.fail_on.as_deref() == Some(entry.path.as_str()) {
            return Err(CommandError::with_code("visitor failed", "TEST_ERROR"));
        }
        self.seen.push((dir.to_string(), entry.path));
        Ok(())
    }
}

#[tokio::test]
async fn test_walk_tree_lists_parent_before_children_and_honours_stop() {
    let sftp = TreeSftp::default().dir("/t").dir("/t/d").file("/t/d/f");
    let mut lister = TreeLister(sftp);
    let mut v = Collect::default();
    walk_tree(&mut lister, "/t", &Progress::default(), &mut v)
        .await
        .unwrap()
        .unwrap();
    let pos = |p: &str| v.seen.iter().position(|(_, e)| e == p).unwrap();
    assert!(pos("/t/d") < pos("/t/d/f"));
    assert_eq!(v.seen[pos("/t/d/f")].0, "/t/d");

    let op = Progress::default();
    op.stopped.store(true, Ordering::SeqCst);
    let mut v = Collect::default();
    assert!(walk_tree(&mut lister, "/t", &op, &mut v)
        .await
        .unwrap()
        .is_none());
}

/// Issue #1291: the folder-download walk (which only uses the lstat-like
/// `is_dir` of the listing) reports a link to a folder as a non-folder and
/// never lists the folder it points to.
#[tokio::test]
async fn test_walk_tree_does_not_descend_into_a_symlinked_directory() {
    let sftp = TreeSftp::default()
        .dir("/t")
        .link("/t/link", "/other")
        .dir("/other")
        .file("/other/secret");
    let mut lister = TreeLister(sftp.clone());
    let mut v = Collect::default();
    walk_tree(&mut lister, "/t", &Progress::default(), &mut v)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(v.seen, vec![("/t".to_string(), "/t/link".to_string())]);
    assert!(!sftp.log().iter().any(|l| l.contains("/other")));
}

/// The visitor runs right after each listing: an entry it rejects stops the
/// walk before any later directory is listed.
#[tokio::test]
async fn test_walk_tree_visits_before_listing_next_directory() {
    struct Counting(TreeLister, std::sync::Arc<std::sync::Mutex<Vec<String>>>);
    #[async_trait]
    impl DirLister for Counting {
        async fn list_dir(&mut self, path: &str) -> CommandResult<Vec<RemoteEntry>> {
            self.1.lock().unwrap().push(path.to_string());
            self.0.list_dir(path).await
        }
    }
    let sftp = TreeSftp::default()
        .dir("/t")
        .dir("/t/a")
        .dir("/t/b")
        .file("/t/a/f");
    let listed = Default::default();
    let mut lister = Counting(TreeLister(sftp), std::sync::Arc::clone(&listed));
    let mut v = Collect {
        fail_on: Some("/t/a".into()),
        ..Default::default()
    };
    assert!(walk_tree(&mut lister, "/t", &Progress::default(), &mut v)
        .await
        .is_err());
    assert_eq!(*listed.lock().unwrap(), vec!["/t".to_string()]);
}

#[tokio::test]
async fn test_overwrite_uses_posix_rename_when_offered() {
    let mut sftp = MockSftpSession::new()
        .with_file("/a", "new")
        .with_file("/b", "old")
        .with_posix_rename();
    rename_replacing(&mut sftp, "/a", "/b").await.unwrap();
    assert_eq!(sftp.file_content("/b").unwrap(), b"new");
    assert!(sftp.file_content("/a").is_none());
    let calls = sftp.calls();
    assert!(calls.contains(&"posix_rename /a -> /b".to_string()));
    assert!(!calls.iter().any(|c| c.starts_with("remove ")));
}

#[tokio::test]
async fn test_overwrite_without_posix_rename_removes_then_renames() {
    let mut sftp = MockSftpSession::new()
        .with_file("/a", "new")
        .with_file("/b", "old");
    rename_replacing(&mut sftp, "/a", "/b").await.unwrap();
    assert_eq!(sftp.file_content("/b").unwrap(), b"new");
    let calls = sftp.calls();
    let rm = calls.iter().position(|c| c == "remove /b").unwrap();
    let mv = calls.iter().position(|c| c == "rename /a -> /b").unwrap();
    assert!(rm < mv);
}

#[tokio::test]
async fn test_plain_rename_onto_existing_file_does_not_overwrite() {
    // Ohne `overwrite` ruft der Befehl nur `rename`; der Mock überschreibt
    // zwar (er kennt keinen Konflikt), entscheidend ist hier: kein
    // `remove`, kein `posix_rename` auf diesem Pfad.
    let mut sftp = MockSftpSession::new()
        .with_file("/a", "new")
        .with_posix_rename();
    sftp.rename("/a", "/b").await.unwrap();
    let calls = sftp.calls();
    assert_eq!(calls, vec!["rename /a -> /b".to_string()]);
}

#[tokio::test]
async fn test_overwrite_with_failing_rename_names_the_situation() {
    let mut sftp = MockSftpSession::new()
        .with_file("/a", "new")
        .with_file("/b", "old")
        .with_rename_failure("/a");
    let err = rename_replacing(&mut sftp, "/a", "/b").await.unwrap_err();
    let SshError::ChannelError(text) = err else {
        panic!("unexpected error");
    };
    assert!(text.contains("bereits entfernt"), "{text}");
    assert!(text.contains("Quelle ist unverändert"), "{text}");
    assert!(sftp.file_content("/b").is_none());
    assert_eq!(sftp.file_content("/a").unwrap(), b"new");
}

#[tokio::test]
async fn test_overwrite_onto_folder_is_refused_untouched() {
    let mut sftp = MockSftpSession::new()
        .with_file("/a", "new")
        .with_dir("/d")
        .with_posix_rename();
    let err = rename_replacing(&mut sftp, "/a", "/d").await.unwrap_err();
    assert!(matches!(err, SshError::ChannelError(t) if t.contains("Ordner")));
    assert!(!sftp
        .calls()
        .iter()
        .any(|c| c.starts_with("remove") || c.contains("rename")));
}

#[tokio::test]
async fn test_resolve_symlinks_classifies_links_with_one_stat_and_readlink_each() {
    // Issue #1291: link-dir -> folder, link-file -> file, dangling link.
    let mut sftp = TreeSftp::default()
        .dir("/t")
        .dir("/srv")
        .file("/srv/f")
        .file("/t/plain")
        .dir("/t/sub")
        .link("/t/link-dir", "/srv")
        .link("/t/link-file", "/srv/f")
        .link("/t/dangling", "/nowhere");
    let entries = sftp.list_dir("/t").await.unwrap();
    let dtos = crate::file_browser::resolve_symlinks(&mut sftp, &entries).await;
    let by = |n: &str| dtos.iter().find(|d| d.name == n).unwrap();
    use crate::file_browser::LinkKind;
    assert!(by("link-dir").is_dir && by("link-dir").is_symlink);
    assert_eq!(by("link-dir").link_kind, Some(LinkKind::Dir));
    assert_eq!(by("link-dir").link_target.as_deref(), Some("/srv"));
    assert!(!by("link-file").is_dir);
    assert_eq!(by("link-file").link_kind, Some(LinkKind::File));
    assert_eq!(by("dangling").link_kind, Some(LinkKind::Broken));
    assert!(by("dangling").is_symlink && !by("dangling").is_dir);
    assert_eq!(by("plain").link_kind, None);
    assert!(!by("sub").is_symlink);
    // Core entries stay lstat-like; only link entries cost extra calls.
    assert!(entries.iter().all(|e| !e.is_dir || e.name == "sub"));
    let mut calls = sftp.resolve_calls.lock().unwrap().clone();
    calls.sort();
    assert_eq!(calls.len(), 6, "{calls:?}");
    assert!(calls
        .iter()
        .all(|c| c.contains("link") || c.contains("dangling")));
}

/// Tree `/t` with `/t/a`, folder `/t/sub` with `/t/sub/f`, and an outside
/// folder `/outside` with `/outside/f`; `real_path` answered or not.
fn swap_tree(real_path: bool) -> TreeSftp {
    let sftp = TreeSftp::default()
        .dir("/t")
        .file("/t/a")
        .dir("/t/sub")
        .file("/t/sub/f")
        .dir("/outside")
        .file("/outside/f");
    sftp.real_path.store(real_path, Ordering::SeqCst);
    sftp
}

/// Progress that replaces `dir` by a link to `/outside` once the tree is
/// read and the changes are about to start.
fn swap_after_reading(sftp: &TreeSftp, dir: &'static str) -> Progress {
    let op = Progress::default();
    let tree = sftp.clone();
    *op.on_total.lock().unwrap() = Some(Box::new(move || tree.swap_for_link(dir, "/outside")));
    op
}

fn touches_outside(log: &[String]) -> bool {
    log.iter().any(|c| c.contains("/outside"))
}

#[tokio::test]
async fn test_delete_recursive_stops_when_a_folder_becomes_a_link_meanwhile() {
    for real_path in [false, true] {
        let mut sftp = swap_tree(real_path);
        let op = swap_after_reading(&sftp, "/t/sub");
        // The link itself is listed in `/t` and removed like a file, so the
        // stop comes when its folder is visited (it is gone by then).
        let err = delete_recursive(&mut sftp, "/t", &op).await.unwrap_err();
        assert!(err.to_string().contains("/t/sub"), "{err}");
        let log = sftp.log();
        assert!(!touches_outside(&log), "real_path {real_path}: {log:?}");
        assert!(sftp.nodes.lock().unwrap().contains_key("/outside/f"));
    }
}

#[tokio::test]
async fn test_chmod_recursive_stops_when_a_folder_becomes_a_link_meanwhile() {
    for real_path in [false, true] {
        let mut sftp = swap_tree(real_path);
        let op = swap_after_reading(&sftp, "/t/sub");
        chmod_recursive(&mut sftp, "/t", 0o777, true, false, &op)
            .await
            .unwrap_err();
        let log = sftp.log();
        assert!(!touches_outside(&log), "real_path {real_path}: {log:?}");
        assert!(log.is_empty(), "stops at the first entry below: {log:?}");
    }
}

#[tokio::test]
async fn test_chown_recursive_stops_when_a_folder_becomes_a_link_meanwhile() {
    for real_path in [false, true] {
        let mut sftp = swap_tree(real_path);
        let op = swap_after_reading(&sftp, "/t/sub");
        chown_recursive(&mut sftp, "/t", Some(0), Some(0), true, &op)
            .await
            .unwrap_err();
        let log = sftp.log();
        assert!(!touches_outside(&log), "real_path {real_path}: {log:?}");
    }
}

/// A file that is replaced by a link after the tree was read: `SETSTAT`
/// would follow it, so the change stops instead.
#[tokio::test]
async fn test_chmod_and_chown_stop_when_a_file_becomes_a_link_meanwhile() {
    for real_path in [false, true] {
        let mut sftp = swap_tree(real_path);
        let tree = sftp.clone();
        let op = Progress::default();
        *op.on_total.lock().unwrap() = Some(Box::new(move || {
            tree.swap_for_link("/t/sub/f", "/outside/f")
        }));
        chmod_recursive(&mut sftp, "/t", 0o777, true, false, &op)
            .await
            .unwrap_err();
        assert!(!touches_outside(&sftp.log()), "{:?}", sftp.log());

        let mut sftp = swap_tree(real_path);
        let tree = sftp.clone();
        let op = Progress::default();
        *op.on_total.lock().unwrap() = Some(Box::new(move || {
            tree.swap_for_link("/t/sub/f", "/outside/f")
        }));
        chown_recursive(&mut sftp, "/t", Some(0), None, true, &op)
            .await
            .unwrap_err();
        assert!(!touches_outside(&sftp.log()), "{:?}", sftp.log());
    }
}

/// Without any change during the run, both ways of checking let the
/// operations through unchanged.
#[tokio::test]
async fn test_recursive_operations_unchanged_without_a_swap() {
    for real_path in [false, true] {
        let mut sftp = swap_tree(real_path);
        assert_eq!(
            chmod_recursive(&mut sftp, "/t", 0o700, true, false, &Progress::default())
                .await
                .unwrap(),
            Some(4)
        );
        assert_eq!(
            chown_recursive(
                &mut sftp,
                "/t",
                Some(0),
                Some(0),
                true,
                &Progress::default()
            )
            .await
            .unwrap(),
            Some(4)
        );
        delete_recursive(&mut sftp, "/t", &Progress::default())
            .await
            .unwrap();
        let paths: Vec<String> = sftp.nodes.lock().unwrap().keys().cloned().collect();
        assert_eq!(
            paths,
            vec!["/outside".to_string(), "/outside/f".to_string()]
        );
        assert!(!touches_outside(&sftp.log()), "{:?}", sftp.log());
    }
}

/// Links that are part of the tree from the start (to a folder outside, to a
/// file outside, to a folder inside) do not stop the operations: delete
/// removes only the links, chmod/chown skip them, nothing outside changes.
/// Also when the server spells canonical paths differently.
#[tokio::test]
async fn test_ordinary_links_inside_the_tree_do_not_stop_the_operations() {
    for (real_path, odd_spelling) in [(false, false), (true, false), (true, true)] {
        let mut sftp = swap_tree(real_path)
            .link("/t/ldir", "/outside")
            .link("/t/lfile", "/outside/f")
            .link("/t/sub/inner", "/t/sub");
        sftp.odd_spelling.store(odd_spelling, Ordering::SeqCst);
        let mode = format!("real_path {real_path}, odd {odd_spelling}");
        assert_eq!(
            chmod_recursive(&mut sftp, "/t", 0o700, true, false, &Progress::default())
                .await
                .unwrap(),
            Some(4),
            "{mode}"
        );
        assert_eq!(
            chown_recursive(
                &mut sftp,
                "/t",
                Some(0),
                Some(0),
                true,
                &Progress::default()
            )
            .await
            .unwrap(),
            Some(4),
            "{mode}"
        );
        delete_recursive(&mut sftp, "/t", &Progress::default())
            .await
            .unwrap();
        let paths: Vec<String> = sftp.nodes.lock().unwrap().keys().cloned().collect();
        assert_eq!(
            paths,
            vec!["/outside".to_string(), "/outside/f".to_string()],
            "{mode}"
        );
        assert!(!touches_outside(&sftp.log()), "{mode}: {:?}", sftp.log());
    }
}

/// A folder two levels above the changed entry that becomes a link stops
/// chmod/chown too, even where the outside tree has the same names below.
#[tokio::test]
async fn test_a_folder_replaced_further_up_stops_the_changes() {
    for real_path in [false, true] {
        let tree = || {
            let sftp = TreeSftp::default()
                .dir("/t")
                .dir("/t/sub")
                .dir("/t/sub/x")
                .file("/t/sub/x/f")
                .dir("/outside")
                .dir("/outside/x")
                .file("/outside/x/f");
            sftp.real_path.store(real_path, Ordering::SeqCst);
            sftp
        };
        let mut sftp = tree();
        let op = swap_after_reading(&sftp, "/t/sub");
        chmod_recursive(&mut sftp, "/t", 0o777, true, false, &op)
            .await
            .unwrap_err();
        assert!(
            sftp.log().is_empty(),
            "real_path {real_path}: {:?}",
            sftp.log()
        );

        let mut sftp = tree();
        let op = swap_after_reading(&sftp, "/t/sub");
        chown_recursive(&mut sftp, "/t", Some(0), None, true, &op)
            .await
            .unwrap_err();
        assert!(
            sftp.log().is_empty(),
            "real_path {real_path}: {:?}",
            sftp.log()
        );
    }
}

/// A folder replaced by a link to another folder of the same tree stops the
/// changes as well: through the link they would reach the other folder a
/// second time, with the mode or owner meant for this one.
#[tokio::test]
async fn test_a_folder_swapped_for_a_link_inside_the_tree_stops_the_changes() {
    for real_path in [false, true] {
        let tree = || {
            let sftp = TreeSftp::default()
                .dir("/t")
                .dir("/t/sub")
                .file("/t/sub/f")
                .dir("/t/keep")
                .file("/t/keep/f");
            sftp.real_path.store(real_path, Ordering::SeqCst);
            sftp
        };
        let swap = |sftp: &TreeSftp| {
            let op = Progress::default();
            let tree = sftp.clone();
            *op.on_total.lock().unwrap() =
                Some(Box::new(move || tree.swap_for_link("/t/sub", "/t/keep")));
            op
        };
        let through_link = |log: &[String]| {
            log.iter()
                .filter(|c| c.starts_with("set_") && c.contains("/t/keep/f"))
                .count()
                > 1
        };

        let mut sftp = tree();
        let op = swap(&sftp);
        let err = chmod_recursive(&mut sftp, "/t", 0o700, true, false, &op)
            .await
            .unwrap_err();
        assert_eq!(err.code(), "SSH_SFTP_TREE_CHANGED", "{err}");
        assert!(
            !through_link(&sftp.log()),
            "real_path {real_path}: {:?}",
            sftp.log()
        );

        let mut sftp = tree();
        let op = swap(&sftp);
        let err = chown_recursive(&mut sftp, "/t", Some(0), None, true, &op)
            .await
            .unwrap_err();
        assert_eq!(err.code(), "SSH_SFTP_TREE_CHANGED", "{err}");
        assert!(
            !through_link(&sftp.log()),
            "real_path {real_path}: {:?}",
            sftp.log()
        );
    }
}

/// The selected root itself was replaced by a link before the operation
/// reads it (also: after the server command found that out and exited): a
/// recursive chmod/chown stops instead of `SETSTAT` through the link.
#[tokio::test]
async fn test_a_root_that_became_a_link_stops_recursive_chmod_and_chown() {
    for real_path in [false, true] {
        let tree = || {
            let sftp = TreeSftp::default()
                .dir("/t")
                .file("/t/f")
                .dir("/keep")
                .file("/keep/f");
            sftp.real_path.store(real_path, Ordering::SeqCst);
            sftp.swap_for_link("/t", "/keep");
            sftp
        };
        let sets = |sftp: &TreeSftp| {
            sftp.log()
                .into_iter()
                .filter(|c| c.starts_with("set_"))
                .collect::<Vec<_>>()
        };
        let mut sftp = tree();
        let err = chmod_recursive(&mut sftp, "/t", 0o700, true, false, &Progress::default())
            .await
            .unwrap_err();
        assert_eq!(err.code(), "SSH_SFTP_TREE_CHANGED", "{err}");
        assert!(sets(&sftp).is_empty(), "{:?}", sftp.log());

        let mut sftp = tree();
        let err = chown_recursive(&mut sftp, "/t", Some(0), None, true, &Progress::default())
            .await
            .unwrap_err();
        assert_eq!(err.code(), "SSH_SFTP_TREE_CHANGED", "{err}");
        assert!(sets(&sftp).is_empty(), "{:?}", sftp.log());
    }
}

/// Counts what changed the tree (`set_*`, `remove*`) in the log.
fn changes(sftp: &TreeSftp) -> Vec<String> {
    sftp.log()
        .into_iter()
        .filter(|c| c.starts_with("set_") || c.starts_with("remove"))
        .collect()
}

/// `/p` (swapped for a link to `/keep` when `swapped`) with a folder `t` and
/// a file `f` in it; the same names exist in `/keep`.
fn parent_tree(swapped: bool, real_path: bool, elevated: bool) -> TreeSftp {
    let sftp = TreeSftp::default()
        .dir("/")
        .dir("/p")
        .dir("/p/t")
        .file("/p/t/f")
        .file("/p/g")
        .dir("/keep")
        .dir("/keep/t")
        .file("/keep/t/f")
        .file("/keep/g");
    sftp.real_path.store(real_path, Ordering::SeqCst);
    sftp.elevated.store(elevated, Ordering::SeqCst);
    if swapped {
        sftp.swap_for_link("/p", "/keep");
    }
    sftp
}

/// Elevated: a folder above the selected entry replaced by a link before the
/// operation starts stops delete, chmod and chown with the tree-changed
/// error before anything is changed, for a folder walk and for a single
/// entry, with and without the canonical-path request. The same tree
/// untouched runs.
#[tokio::test]
async fn test_a_parent_replaced_by_a_link_stops_every_elevated_operation() {
    let p = Progress::default();
    for real_path in [false, true] {
        let mut sftp = parent_tree(true, real_path, true);
        let results = [
            (
                "delete folder",
                delete_recursive(&mut sftp, "/p/t", &p).await.err(),
            ),
            (
                "delete file",
                delete_recursive(&mut sftp, "/p/g", &p).await.err(),
            ),
            (
                "chmod folder",
                chmod_recursive(&mut sftp, "/p/t", 0o700, true, false, &p)
                    .await
                    .err(),
            ),
            (
                "chmod file",
                chmod_recursive(&mut sftp, "/p/g", 0o600, false, false, &p)
                    .await
                    .err(),
            ),
            (
                "chown folder",
                chown_recursive(&mut sftp, "/p/t", Some(0), None, true, &p)
                    .await
                    .err(),
            ),
            (
                "chown file",
                chown_recursive(&mut sftp, "/p/g", Some(0), None, false, &p)
                    .await
                    .err(),
            ),
        ];
        for (what, err) in results {
            let err = err.unwrap_or_else(|| panic!("{what} (real_path {real_path}) ran"));
            assert_eq!(err.code(), "SSH_SFTP_TREE_CHANGED", "{what}: {err}");
        }
        assert!(changes(&sftp).is_empty(), "{:?}", sftp.log());
        // Untouched: the operations run.
        let mut sftp = parent_tree(false, real_path, true);
        assert!(delete_recursive(&mut sftp, "/p/t", &p).await.is_ok());
        assert!(delete_recursive(&mut sftp, "/p/g", &p).await.is_ok());
        assert!(!changes(&sftp).is_empty());
        let mut sftp = parent_tree(false, real_path, true);
        assert!(chmod_recursive(&mut sftp, "/p/t", 0o700, true, false, &p)
            .await
            .is_ok());
        assert!(chown_recursive(&mut sftp, "/p/g", Some(0), None, false, &p)
            .await
            .is_ok());
    }
}

/// The normal channel keeps its behaviour: it does not pin the folders above
/// the root and does not refuse a single entry that is a link.
#[tokio::test]
async fn test_the_normal_channel_does_not_pin_parents() {
    let p = Progress::default();
    let mut sftp = parent_tree(true, true, false);
    assert!(chmod_recursive(&mut sftp, "/p/t", 0o700, true, false, &p)
        .await
        .is_ok());
    assert!(chmod_recursive(&mut sftp, "/p/g", 0o600, false, false, &p)
        .await
        .is_ok());
    assert!(chown_recursive(&mut sftp, "/p/g", Some(0), None, false, &p)
        .await
        .is_ok());
    let mut sftp = parent_tree(true, true, false);
    assert!(delete_recursive(&mut sftp, "/p/g", &p).await.is_ok());
    // A non-recursive chmod/chown of an entry that is a link still changes it.
    let mut sftp = TreeSftp::default().dir("/t").file("/t/f").file("/keep");
    sftp.swap_for_link("/t/f", "/keep");
    assert!(chmod_recursive(&mut sftp, "/t/f", 0o600, false, false, &p)
        .await
        .is_ok());
    assert!(chown_recursive(&mut sftp, "/t/f", Some(0), None, false, &p)
        .await
        .is_ok());
    // The root whose canonical path differs gets no shortcut and no error.
    let mut sftp = TreeSftp::default().dir("/t").dir("/keep");
    sftp.real_path.store(true, Ordering::SeqCst);
    sftp.swap_for_link("/t", "/keep");
    let inside = InsideRoot::new(&mut sftp, "/t").await.unwrap();
    assert_eq!(inside.canonical_root, None);
}

/// Elevated: a non-recursive chmod/chown on an entry that became a link stops
/// (`SETSTAT` would change the link's target); a plain entry is changed.
#[tokio::test]
async fn test_an_entry_that_became_a_link_stops_non_recursive_chmod_and_chown() {
    let tree = |swapped: bool| {
        let sftp = TreeSftp::default()
            .dir("/")
            .dir("/t")
            .file("/t/f")
            .file("/keep");
        sftp.elevated.store(true, Ordering::SeqCst);
        if swapped {
            sftp.swap_for_link("/t/f", "/keep");
        }
        sftp
    };
    let sets = |sftp: &TreeSftp| sftp.log().into_iter().any(|c| c.starts_with("set_"));
    let p = Progress::default();
    let mut sftp = tree(true);
    let err = chmod_recursive(&mut sftp, "/t/f", 0o600, false, false, &p)
        .await
        .unwrap_err();
    assert_eq!(err.code(), "SSH_SFTP_TREE_CHANGED", "{err}");
    assert!(!sets(&sftp), "{:?}", sftp.log());
    let mut sftp = tree(true);
    let err = chown_recursive(&mut sftp, "/t/f", Some(0), None, false, &p)
        .await
        .unwrap_err();
    assert_eq!(err.code(), "SSH_SFTP_TREE_CHANGED", "{err}");
    assert!(!sets(&sftp), "{:?}", sftp.log());
    let mut sftp = tree(false);
    chmod_recursive(&mut sftp, "/t/f", 0o600, false, false, &p)
        .await
        .unwrap();
    assert!(sets(&sftp));
}

/// Elevated: a root swapped for a link before the start (or a link above
/// it): the canonical path differs from the selected one, so the operation is
/// refused before anything runs (`SSH_SFTP_TREE_CHANGED`), instead of taking
/// the link's target as the reference; without the canonical-path request
/// the `lstat` chain from `/` finds the link.
#[tokio::test]
async fn test_a_root_whose_canonical_path_differs_is_refused() {
    for real_path in [true, false] {
        let mut sftp = TreeSftp::default()
            .dir("/")
            .dir("/t")
            .dir("/t/sub")
            .dir("/keep")
            .dir("/keep/sub");
        sftp.real_path.store(real_path, Ordering::SeqCst);
        sftp.elevated.store(true, Ordering::SeqCst);
        sftp.swap_for_link("/t", "/keep");
        let err = InsideRoot::new(&mut sftp, "/t").await.err().unwrap();
        assert_eq!(err.code(), "SSH_SFTP_TREE_CHANGED", "{real_path}: {err}");
        // A folder above the root replaced by a link: same refusal.
        let mut sftp = TreeSftp::default()
            .dir("/")
            .dir("/keep")
            .dir("/keep/t")
            .dir("/p")
            .dir("/p/t");
        sftp.real_path.store(real_path, Ordering::SeqCst);
        sftp.elevated.store(true, Ordering::SeqCst);
        sftp.swap_for_link("/p", "/keep");
        let err = InsideRoot::new(&mut sftp, "/p/t").await.err().unwrap();
        assert_eq!(err.code(), "SSH_SFTP_TREE_CHANGED", "{real_path}: {err}");
        // An untouched tree is accepted.
        let mut sftp = TreeSftp::default().dir("/").dir("/p").dir("/p/t");
        sftp.real_path.store(real_path, Ordering::SeqCst);
        sftp.elevated.store(true, Ordering::SeqCst);
        assert!(InsideRoot::new(&mut sftp, "/p/t").await.is_ok());
    }
}

/// The root alternates between a link and a plain folder around the two
/// requests of `InsideRoot::new`: the canonical path read while it was a
/// link refuses the operation.
#[tokio::test]
async fn test_a_root_that_alternates_is_refused() {
    let mut sftp = TreeSftp::default()
        .dir("/keep")
        .dir("/keep/sub")
        .link("/t", "/keep");
    sftp.real_path.store(true, Ordering::SeqCst);
    sftp.elevated.store(true, Ordering::SeqCst);
    let as_folder = {
        let tree = sftp.clone();
        move || {
            tree.link_targets.lock().unwrap().remove("/t");
            let mut nodes = tree.nodes.lock().unwrap();
            for path in ["/t", "/t/sub"] {
                let mut node = nodes["/keep"].clone();
                node.is_dir = true;
                nodes.insert(path.to_string(), node);
            }
        }
    };
    sftp.after_call
        .lock()
        .unwrap()
        .push(("real_path", Box::new(as_folder)));
    let err = InsideRoot::new(&mut sftp, "/t").await.err().unwrap();
    assert_eq!(err.code(), "SSH_SFTP_TREE_CHANGED", "{err}");
}

/// The root is swapped for a link after the start, with the canonical-path
/// request on: the shortcut must not accept what is behind the link
/// (`/t/sub` now resolves into `/keep/sub`), on either channel.
#[tokio::test]
async fn test_the_canonical_shortcut_never_accepts_a_root_swapped_after_the_start() {
    for elevated in [true, false] {
        let mut sftp = TreeSftp::default()
            .dir("/t")
            .dir("/t/sub")
            .dir("/keep")
            .dir("/keep/sub");
        sftp.real_path.store(true, Ordering::SeqCst);
        sftp.elevated.store(elevated, Ordering::SeqCst);
        let inside = InsideRoot::new(&mut sftp, "/t").await.unwrap();
        assert!(inside.canonical_root.is_some());
        sftp.swap_for_link("/t", "/keep");
        let err = inside
            .check(&mut sftp, "/t/sub", "sub", true)
            .await
            .unwrap_err();
        assert_eq!(err.code(), "SSH_SFTP_TREE_CHANGED", "{elevated}: {err}");
    }
}

/// A folder above the root is swapped for a link after the start: the `lstat`
/// chain below the root would accept it (`/p/t` resolves to a plain folder),
/// so on the elevated channel the changed canonical path itself is the
/// refusal, not a reason to ask `lstat`.
#[tokio::test]
async fn test_a_parent_swapped_after_the_start_is_a_change_not_a_fallback() {
    for elevated in [true, false] {
        let mut sftp = parent_tree(false, true, elevated);
        let inside = InsideRoot::new(&mut sftp, "/p/t").await.unwrap();
        sftp.swap_for_link("/p", "/keep");
        let result = inside.check(&mut sftp, "/p/t", "", true).await;
        match (elevated, result) {
            (true, Err(err)) => assert_eq!(err.code(), "SSH_SFTP_TREE_CHANGED", "{err}"),
            (false, Ok(())) => {}
            (elevated, other) => panic!("elevated {elevated}: {other:?}"),
        }
    }
}

#[test]
fn test_normalized_drops_repeated_and_trailing_slashes() {
    assert_eq!(normalized("//t//sub/"), "/t/sub");
    assert_eq!(normalized("/"), "/");
    assert_eq!(normalized("/t/sub"), "/t/sub");
}

/// Elevated: the selected path is relative (the home folder is `.`, entries
/// are `./name` or `name`). It is placed once by the canonical path of `.`,
/// so the pin of the folders above holds on the absolute path: the plain tree
/// runs, a home folder replaced by a link (or a parent of it) stops with the
/// tree-changed error before anything is changed.
#[tokio::test]
async fn test_a_relative_selected_path_is_pinned_on_its_absolute_form() {
    let tree = |real_path: bool| {
        let sftp = TreeSftp::default()
            .dir("/")
            .dir("/h")
            .dir("/h/u")
            .dir("/h/u/d")
            .file("/h/u/d/f")
            .file("/h/u/g")
            .dir("/keep")
            .dir("/keep/u")
            .dir("/keep/u/d")
            .file("/keep/u/d/f")
            .file("/keep/u/g");
        *sftp.home.lock().unwrap() = "/h/u".to_string();
        sftp.real_path.store(real_path, Ordering::SeqCst);
        sftp.elevated.store(true, Ordering::SeqCst);
        sftp
    };
    let p = Progress::default();
    for path in ["./g", "g", "./d", "d"] {
        let mut sftp = tree(true);
        assert!(
            delete_recursive(&mut sftp, path, &p).await.is_ok(),
            "{path}"
        );
        let mut sftp = tree(true);
        assert!(
            chmod_recursive(&mut sftp, path, 0o700, true, false, &p)
                .await
                .is_ok(),
            "{path}"
        );
        let mut sftp = tree(true);
        assert!(
            chown_recursive(&mut sftp, path, Some(0), None, true, &p)
                .await
                .is_ok(),
            "{path}"
        );
        // A home folder replaced by a link right after its canonical path was
        // read (the pin then sees a different one).
        {
            let swap = |sftp: &TreeSftp| {
                let tree = sftp.clone();
                sftp.after_call.lock().unwrap().push((
                    "real_path",
                    Box::new(move || tree.swap_for_link("/h", "/keep")),
                ));
            };
            let real_path = true;
            let mut sftp = tree(real_path);
            swap(&sftp);
            let err = delete_recursive(&mut sftp, path, &p).await.unwrap_err();
            assert_eq!(err.code(), "SSH_SFTP_TREE_CHANGED", "{path}: {err}");
            let mut sftp = tree(real_path);
            swap(&sftp);
            let err = chmod_recursive(&mut sftp, path, 0o700, true, false, &p)
                .await
                .unwrap_err();
            assert_eq!(err.code(), "SSH_SFTP_TREE_CHANGED", "{path}: {err}");
            let mut sftp = tree(real_path);
            swap(&sftp);
            let err = chown_recursive(&mut sftp, path, Some(0), None, false, &p)
                .await
                .unwrap_err();
            assert_eq!(err.code(), "SSH_SFTP_TREE_CHANGED", "{path}: {err}");
            let mutates = |sftp: &TreeSftp| {
                sftp.log()
                    .iter()
                    .any(|c| c.starts_with("remove") || c.starts_with("set_"))
            };
            assert!(!mutates(&sftp), "{:?}", sftp.log());
        }
    }
}

/// Elevated, a server without the link-resolving canonical path (OpenSSH
/// before 8.7): a relative selection is placed by plain `REALPATH` of `.` and
/// the folders above it are verified by the `lstat` chain from `/`, so the
/// operation runs; a home folder swapped for a link after that, or no answer
/// for `.` at all, ends as tree-changed before anything is changed.
#[tokio::test]
async fn test_a_relative_selected_path_without_the_canonical_extension() {
    let tree = |home: &str| {
        let sftp = TreeSftp::default()
            .dir("/")
            .dir("/h")
            .dir("/h/u")
            .file("/h/u/g")
            .dir("/keep")
            .dir("/keep/u")
            .file("/keep/u/g");
        *sftp.home.lock().unwrap() = home.to_string();
        sftp.elevated.store(true, Ordering::SeqCst);
        sftp
    };
    let p = Progress::default();
    for path in ["./g", "g"] {
        let mut sftp = tree("/h/u");
        assert!(
            delete_recursive(&mut sftp, path, &p).await.is_ok(),
            "{path}"
        );
        let mut sftp = tree("/h/u");
        assert!(
            chmod_recursive(&mut sftp, path, 0o700, true, false, &p)
                .await
                .is_ok(),
            "{path}"
        );
        let mut sftp = tree("/h/u");
        assert!(
            chown_recursive(&mut sftp, path, Some(0), None, true, &p)
                .await
                .is_ok(),
            "{path}"
        );
        let mut sftp = tree("");
        let err = delete_recursive(&mut sftp, path, &p).await.unwrap_err();
        assert_eq!(err.code(), "SSH_SFTP_TREE_CHANGED", "{path}: {err}");
        assert!(!sftp.log().iter().any(|c| c.starts_with("remove")));
    }
}

/// Issue #2013: a link in the home path (`/h` points to `/keep`). A lookup
/// that resolves it places the selection in the target; an answer that still
/// names the link ends as tree-changed before anything is changed.
#[tokio::test]
async fn test_a_link_in_the_home_path_follows_the_lookup_answer() {
    let tree = |resolves: bool| {
        let sftp = TreeSftp::default()
            .dir("/")
            .dir("/h")
            .dir("/h/u")
            .dir("/keep")
            .dir("/keep/u")
            .dir("/keep/u/d")
            .file("/keep/u/d/f");
        sftp.swap_for_link("/h", "/keep");
        *sftp.home.lock().unwrap() = "/h/u".to_string();
        sftp.real_path.store(resolves, Ordering::SeqCst);
        sftp.elevated.store(true, Ordering::SeqCst);
        sftp
    };
    let p = Progress::default();
    for path in ["./d", "d"] {
        let mut sftp = tree(true);
        delete_recursive(&mut sftp, path, &p).await.unwrap();
        // The log records where a change lands: below the link's target.
        assert_eq!(
            changes(&sftp),
            ["remove /keep/u/d/f", "remove_dir /keep/u/d"]
        );
        let mut sftp = tree(false);
        let err = delete_recursive(&mut sftp, path, &p).await.unwrap_err();
        assert_eq!(err.code(), "SSH_SFTP_TREE_CHANGED", "{path}: {err}");
        assert!(changes(&sftp).is_empty(), "{:?}", sftp.log());
    }
}

/// Elevated, no canonical-path extension: a relative selection whose parent
/// folder is replaced by a link right after the entry was looked at still
/// ends as tree-changed, and nothing is removed or changed.
#[tokio::test]
async fn test_a_relative_selection_without_the_extension_stops_when_a_parent_was_replaced() {
    let tree = || {
        let sftp = TreeSftp::default()
            .dir("/")
            .dir("/h")
            .dir("/h/u")
            .dir("/h/u/d")
            .file("/h/u/d/f")
            .file("/h/u/g")
            .dir("/keep")
            .dir("/keep/u")
            .file("/keep/u/g");
        *sftp.home.lock().unwrap() = "/h/u".to_string();
        sftp.real_path.store(false, Ordering::SeqCst);
        sftp.elevated.store(true, Ordering::SeqCst);
        let swapped = sftp.clone();
        sftp.after_call.lock().unwrap().push((
            "lstat",
            Box::new(move || swapped.swap_for_link("/h", "/keep")),
        ));
        sftp
    };
    let p = Progress::default();
    for path in ["./g", "g", "./d", "d"] {
        let mut sftp = tree();
        let err = delete_recursive(&mut sftp, path, &p).await.unwrap_err();
        assert_eq!(err.code(), "SSH_SFTP_TREE_CHANGED", "{path}: {err}");
        let mut sftp2 = tree();
        let err = chmod_recursive(&mut sftp2, path, 0o700, true, false, &p)
            .await
            .unwrap_err();
        assert_eq!(err.code(), "SSH_SFTP_TREE_CHANGED", "{path}: {err}");
        let mut sftp3 = tree();
        let err = chown_recursive(&mut sftp3, path, Some(0), None, true, &p)
            .await
            .unwrap_err();
        assert_eq!(err.code(), "SSH_SFTP_TREE_CHANGED", "{path}: {err}");
        for s in [&sftp, &sftp2, &sftp3] {
            assert!(
                !s.log()
                    .iter()
                    .any(|c| c.starts_with("remove") || c.starts_with("set_")),
                "{:?}",
                s.log()
            );
        }
    }
}

/// Elevated: a `..` part (relative or absolute, with or without the
/// extension), a `.` part in an absolute path, an empty path and a relative
/// path of `.` parts only (the home folder) end as tree-changed before any server call that changes something.
#[tokio::test]
async fn test_dot_dot_and_empty_selected_paths_are_refused_on_the_elevated_channel() {
    let p = Progress::default();
    for real_path in [true, false] {
        for path in [
            "..",
            "../g",
            "d/../g",
            "./d/..",
            "/h/u/../u/g",
            "/h/u/d/..",
            "/h/u/./g",
            "",
            ".",
            "./",
            "./.",
            ".//.",
        ] {
            let make = || {
                let sftp = TreeSftp::default()
                    .dir("/")
                    .dir("/h")
                    .dir("/h/u")
                    .dir("/h/u/d")
                    .file("/h/u/g");
                *sftp.home.lock().unwrap() = "/h/u".to_string();
                sftp.real_path.store(real_path, Ordering::SeqCst);
                sftp.elevated.store(true, Ordering::SeqCst);
                sftp
            };
            let mut sftp = make();
            let err = delete_recursive(&mut sftp, path, &p).await.unwrap_err();
            assert_eq!(err.code(), "SSH_SFTP_TREE_CHANGED", "{path:?}: {err}");
            let mut sftp = make();
            let err = chmod_recursive(&mut sftp, path, 0o700, true, false, &p)
                .await
                .unwrap_err();
            assert_eq!(err.code(), "SSH_SFTP_TREE_CHANGED", "{path:?}: {err}");
            let mut sftp = make();
            let err = chown_recursive(&mut sftp, path, Some(0), None, true, &p)
                .await
                .unwrap_err();
            assert_eq!(err.code(), "SSH_SFTP_TREE_CHANGED", "{path:?}: {err}");
            assert!(
                !sftp.log().iter().any(|c| c.starts_with("remove")),
                "{:?}",
                sftp.log()
            );
        }
    }
}

/// Elevated, canonical root known at the start: a canonical-path request
/// that fails later in the run cannot be told from a replacement, so it is
/// the tree-changed error, not a reason to ask `lstat` below the root only
/// (which would accept a folder above the root swapped for a link). The
/// normal channel keeps the `lstat` fallback.
#[tokio::test]
async fn test_a_failing_canonical_path_request_mid_run_is_a_change_when_elevated() {
    for elevated in [true, false] {
        let mut sftp = parent_tree(false, true, elevated);
        let inside = InsideRoot::new(&mut sftp, "/p/t").await.unwrap();
        assert!(inside.canonical_root.is_some());
        sftp.swap_for_link("/p", "/keep");
        sftp.real_path.store(false, Ordering::SeqCst);
        let result = inside.check(&mut sftp, "/p/t/f", "f", true).await;
        match (elevated, result) {
            (true, Err(err)) => assert_eq!(err.code(), "SSH_SFTP_TREE_CHANGED", "{err}"),
            (false, Ok(())) => {}
            (elevated, other) => panic!("elevated {elevated}: {other:?}"),
        }
    }
}

/// Elevated, no canonical root (the server does not answer the request): the
/// folders above the root were pinned by the `lstat` chain from `/`, so every
/// check walks it again from there and finds a parent swapped for a link.
#[tokio::test]
async fn test_without_a_canonical_root_every_check_walks_the_chain_from_the_top() {
    let mut sftp = parent_tree(false, false, true);
    let inside = InsideRoot::new(&mut sftp, "/p/t").await.unwrap();
    assert_eq!(inside.canonical_root, None);
    inside.check(&mut sftp, "/p/t/f", "f", true).await.unwrap();
    sftp.swap_for_link("/p", "/keep");
    let err = inside
        .check(&mut sftp, "/p/t/f", "f", true)
        .await
        .unwrap_err();
    assert_eq!(err.code(), "SSH_SFTP_TREE_CHANGED", "{err}");
}

/// Issue #2270: the elevated channel never removes a partial upload, also not
/// a file that would pass every other check.
#[tokio::test]
async fn test_2270_remove_created_file_refuses_the_elevated_channel() {
    for elevated in [true, false] {
        let mut sftp = TreeSftp::default()
            .dir("/")
            .dir("/t")
            .add("/t/part", false, 0o644);
        sftp.elevated.store(elevated, Ordering::SeqCst);
        let removed = remove_created_file(&mut sftp, "/t/part", 1000).await;
        assert_eq!(removed.is_err(), elevated, "{removed:?}");
        assert_eq!(sftp.nodes.lock().unwrap().contains_key("/t/part"), elevated);
    }
}
