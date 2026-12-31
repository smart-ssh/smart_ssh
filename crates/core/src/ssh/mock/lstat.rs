//! The builders of [`MockSftpSession`] that steer what `lstat`, `read_link`
//! and `real_path` answer.

use std::sync::Arc;

use chrono::{DateTime, Utc};

use super::{lstat_entry, MockFile, MockSftpSession};
use crate::ssh::error::SshError;
use crate::ssh::types::RemoteEntry;
use crate::sync::lock_tolerating_poison;

impl MockSftpSession {
    /// Issue #1291: `read_link` returns `target` for the link at `path`, and
    /// `lstat` reports `path` as a link.
    pub fn with_link(self, path: impl Into<String>, target: impl Into<String>) -> Self {
        lock_tolerating_poison(&self.inner)
            .links
            .insert(path.into(), target.into());
        self
    }

    /// Issue #2110: the entry at `path` turns into a link to `target`, as when
    /// somebody swaps it. `lstat` then reports a link; `stat` and reads of
    /// paths through it keep answering from the stored files (the mock does
    /// not follow links).
    pub fn replace_with_link(&self, path: &str, target: &str) {
        lock_tolerating_poison(&self.inner)
            .links
            .insert(path.to_string(), target.to_string());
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

    /// Issue #2110: the first `lstat` of a path starting with `prefix` creates
    /// that path with `content` and `modified` (a privileged `cp -p` that has
    /// just run, whose result the mock transport cannot produce); the `lstat`
    /// itself still answers from the rules and stored files.
    pub fn with_file_created_at_first_lstat(
        self,
        prefix: impl Into<String>,
        content: impl Into<Vec<u8>>,
        modified: Option<DateTime<Utc>>,
    ) -> Self {
        lock_tolerating_poison(&self.inner).late_files.push((
            prefix.into(),
            MockFile {
                content: content.into(),
                permissions: 0o644,
                modified,
            },
        ));
        self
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
}
