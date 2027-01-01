//! The write handle of [`super::LocalFileSession`].

use async_trait::async_trait;
use ssh_manager_core::ssh::{ExclusiveFileWriter, OpenFileAttributes, SshError};

use super::{io_err, owner_ids, permission_bits};

/// Writer over the handle of an exclusively created file (issue #1785) or of
/// an existing file opened for writing in place
/// (issue #2275).
pub(super) struct LocalExclusiveWriter {
    pub(super) file: tokio::fs::File,
    pub(super) path: String,
    /// Test seam (issue #2336): a real file system cannot be made to fail
    /// on sync in a unit test, so a test injects the error kind here.
    #[cfg(test)]
    pub(super) sync_error: Option<std::io::ErrorKind>,
    /// Test seam (issue #2336): the descriptor is closed for real, then this
    /// error kind is reported instead of the close result.
    #[cfg(test)]
    pub(super) close_error: Option<std::io::ErrorKind>,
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

    async fn truncate(&mut self) -> Result<(), SshError> {
        use tokio::io::AsyncWriteExt;
        self.file.flush().await.map_err(|e| io_err(&self.path, e))?;
        self.file
            .set_len(0)
            .await
            .map_err(|e| io_err(&self.path, e))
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
