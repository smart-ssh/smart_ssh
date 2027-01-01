//! The write and read handles of [`MockSftpSession`].

use std::sync::{Arc, Mutex as StdMutex};

use async_trait::async_trait;
use chrono::Utc;

use super::{Inner, MockFile, MockSftpSession};
use crate::ssh::error::SshError;
use crate::ssh::transport::{ExclusiveFileWriter, OpenFileAttributes, SftpReadHandle};
use crate::ssh::types::RemoteEntry;
use crate::sync::lock_tolerating_poison;

/// Writer returned by [`MockSftpSession::create_file_exclusive_writer`],
/// [`MockSftpSession::create_private_file_writer`] and
/// [`MockSftpSession::open_file_writer`].
pub(super) struct MockExclusiveWriter {
    pub(super) inner: Arc<StdMutex<Inner>>,
    pub(super) path: String,
}

impl MockExclusiveWriter {
    /// A writer on the existing file at `path`, left as it is.
    pub(super) fn open_existing(
        inner: &Arc<StdMutex<Inner>>,
        path: &str,
    ) -> Result<Box<dyn ExclusiveFileWriter>, SshError> {
        let mut state = lock_tolerating_poison(inner);
        state.calls.push(format!("open_file_writer {path}"));
        if state.permission_denied_paths.contains(path) {
            return Err(SshError::SftpPermissionDenied(format!(
                "keine Schreibrechte für {path}"
            )));
        }
        if !state.files.contains_key(path) {
            return Err(MockSftpSession::not_found(path));
        }
        Ok(Box::new(Self {
            inner: Arc::clone(inner),
            path: path.to_string(),
        }))
    }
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

    async fn truncate(&mut self) -> Result<(), SshError> {
        let mut inner = lock_tolerating_poison(&self.inner);
        inner.calls.push(format!("ftruncate {}", self.path));
        let file = inner
            .files
            .get_mut(&self.path)
            .ok_or_else(|| MockSftpSession::not_found(&self.path))?;
        file.content.clear();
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

/// Handle of [`MockSftpSession::open_read`]: stands for the file it was opened
/// on. A replacement puts a new file at the path and leaves this one as it was
/// (like an unlinked inode); an in-place change is visible through it. Reads
/// still count towards a configured change of the path.
pub(super) struct MockReadHandle {
    pub(super) inner: Arc<StdMutex<Inner>>,
    pub(super) path: String,
    /// The file as it was when opened.
    pub(super) file: MockFile,
    pub(super) size: Option<u64>,
    /// `replacements` of the path at open time.
    pub(super) opened_at: u32,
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
