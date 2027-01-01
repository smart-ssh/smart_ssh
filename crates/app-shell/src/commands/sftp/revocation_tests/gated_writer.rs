//! The write handle of [`GatedSftp`].

use super::*;

/// Writer of [`GatedSftp`]: the first write is recorded like the former
/// creating `write_range`, later ones as `write_range`, so the op lists and
/// pause points of the upload tests keep their shape.
pub(super) struct GatedWriter {
    pub(super) sftp: GatedSftp,
    pub(super) path: String,
    pub(super) first: bool,
}

#[async_trait::async_trait]
impl ssh_manager_core::ssh::ExclusiveFileWriter for GatedWriter {
    async fn write(&mut self, offset: u64, data: &[u8]) -> Result<(), SshError> {
        let op = if std::mem::take(&mut self.first) {
            "write_file_chunked"
        } else {
            "write_range"
        };
        self.sftp.record(format!("{op} {}", self.path)).await;
        self.sftp.write_at(&self.path, offset, data, false).await
    }

    async fn attributes(&mut self) -> Result<ssh_manager_core::ssh::OpenFileAttributes, SshError> {
        // Nothing reported: nothing to compare before writing in place.
        Ok(Default::default())
    }

    async fn set_owner(&mut self, _: u32, _: u32) -> Result<(), SshError> {
        unreachable!()
    }

    async fn set_permissions(&mut self, _: u32) -> Result<(), SshError> {
        unreachable!()
    }

    async fn truncate(&mut self) -> Result<(), SshError> {
        Ok(())
    }
    async fn finish(self: Box<Self>) -> Result<(), SshError> {
        Ok(())
    }
}
