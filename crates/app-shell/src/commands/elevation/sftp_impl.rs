//! `SftpSession` for [`BrowserSftp`], split out of `elevation.rs` (file size limit).

use async_trait::async_trait;

use ssh_manager_core::ssh::{
    ChunkControl, ChunkSource, ExclusiveFileWriter, OpenFileAttributes, RemoteEntry, SftpSession,
    SshError, TransferEnd,
};

use super::{elevated_operation, BrowserSftp, ElevatedSftpSlot};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

// Jede Trait-Methode ist derselbe Dreischritt: Zugang für diese Operation
// holen (dabei Widerruf prüfen), delegieren, Sperre freigeben. Ausnahmen:
// `runs_elevated` (reine Abfrage), die drei Writer-Öffnungen (der Writer prüft
// selbst vor jeder Operation, s. `CheckedWriter`) und `open_read` (behält seinen Standard `Ok(None)`;
// Aufrufer fallen dann auf geprüfte Lesezugriffe per Pfad zurück). Bewusst
// ausgeschrieben statt per Makro erzeugt: `#[async_trait]` expandiert vor
// `macro_rules!`, und an dieser Stelle soll ohnehin jede einzelne Operation
// im Quelltext sichtbar sein. Eine neue Trait-Methode in `SftpSession`
// ohne Standardimplementierung erzwingt hier einen Eintrag, sonst
// kompiliert die Kiste nicht.
#[async_trait]
impl SftpSession for BrowserSftp<'_> {
    async fn list_dir(&mut self, path: &str) -> Result<Vec<RemoteEntry>, SshError> {
        self.operation().await?.sftp().list_dir(path).await
    }

    async fn read_file(&mut self, path: &str) -> Result<Vec<u8>, SshError> {
        self.operation().await?.sftp().read_file(path).await
    }

    async fn read_file_capped(
        &mut self,
        path: &str,
        max_bytes: u64,
        progress: &mut (dyn FnMut(u64) + Send),
    ) -> Result<Vec<u8>, SshError> {
        self.operation()
            .await?
            .sftp()
            .read_file_capped(path, max_bytes, progress)
            .await
    }

    async fn write_file(&mut self, path: &str, content: &[u8]) -> Result<(), SshError> {
        self.operation()
            .await?
            .sftp()
            .write_file(path, content)
            .await
    }

    async fn read_file_chunked(
        &mut self,
        path: &str,
        chunk_size: usize,
        on_chunk: &mut (dyn for<'a> FnMut(&'a [u8]) -> ChunkControl + Send),
    ) -> Result<TransferEnd, SshError> {
        self.operation()
            .await?
            .sftp()
            .read_file_chunked(path, chunk_size, on_chunk)
            .await
    }

    async fn write_file_chunked(
        &mut self,
        path: &str,
        chunk_size: usize,
        next_chunk: &mut (dyn for<'a> FnMut(&'a mut [u8]) -> ChunkSource + Send),
    ) -> Result<TransferEnd, SshError> {
        self.operation()
            .await?
            .sftp()
            .write_file_chunked(path, chunk_size, next_chunk)
            .await
    }

    async fn read_range(
        &mut self,
        path: &str,
        offset: u64,
        len: usize,
    ) -> Result<Vec<u8>, SshError> {
        self.operation()
            .await?
            .sftp()
            .read_range(path, offset, len)
            .await
    }

    async fn write_range(
        &mut self,
        path: &str,
        offset: u64,
        data: &[u8],
        truncate: bool,
    ) -> Result<(), SshError> {
        self.operation()
            .await?
            .sftp()
            .write_range(path, offset, data, truncate)
            .await
    }

    async fn stat(&mut self, path: &str) -> Result<RemoteEntry, SshError> {
        self.operation().await?.sftp().stat(path).await
    }

    async fn read_link(&mut self, path: &str) -> Result<String, SshError> {
        self.operation().await?.sftp().read_link(path).await
    }

    async fn lstat(&mut self, path: &str) -> Result<RemoteEntry, SshError> {
        self.operation().await?.sftp().lstat(path).await
    }

    async fn real_path(&mut self, path: &str) -> Result<String, SshError> {
        self.operation().await?.sftp().real_path(path).await
    }

    async fn home_path(&mut self) -> Result<String, SshError> {
        self.operation().await?.sftp().home_path().await
    }

    fn runs_elevated(&self) -> bool {
        matches!(self, Self::Elevated { .. })
    }

    async fn remove(&mut self, path: &str) -> Result<(), SshError> {
        self.operation().await?.sftp().remove(path).await
    }

    async fn rename(&mut self, from: &str, to: &str) -> Result<(), SshError> {
        self.operation().await?.sftp().rename(from, to).await
    }

    async fn rename_new(&mut self, from: &str, to: &str) -> Result<(), SshError> {
        self.operation().await?.sftp().rename_new(from, to).await
    }

    async fn posix_rename(&mut self, from: &str, to: &str) -> Result<bool, SshError> {
        self.operation().await?.sftp().posix_rename(from, to).await
    }

    async fn create_dir(&mut self, path: &str) -> Result<(), SshError> {
        self.operation().await?.sftp().create_dir(path).await
    }

    async fn create_file_exclusive(&mut self, path: &str) -> Result<(), SshError> {
        self.operation()
            .await?
            .sftp()
            .create_file_exclusive(path)
            .await
    }

    /// The writer outlives the per-operation revocation check and elevation
    /// lock of this wrapper, so on the elevated channel it is wrapped:
    /// [`CheckedWriter`] repeats the check before every write.
    async fn create_file_exclusive_writer(
        &mut self,
        path: &str,
    ) -> Result<Box<dyn ExclusiveFileWriter>, SshError> {
        let writer = self
            .operation()
            .await
            .map_err(SshError::into_unsent_open)?
            .sftp()
            .create_file_exclusive_writer(path)
            .await?;
        Ok(self.checked(writer))
    }

    async fn create_private_file_writer(
        &mut self,
        path: &str,
    ) -> Result<Box<dyn ExclusiveFileWriter>, SshError> {
        let writer = self
            .operation()
            .await
            .map_err(SshError::into_unsent_open)?
            .sftp()
            .create_private_file_writer(path)
            .await?;
        Ok(self.checked(writer))
    }

    async fn resolve_link_target(&mut self, path: &str) -> Result<String, SshError> {
        self.operation()
            .await?
            .sftp()
            .resolve_link_target(path)
            .await
    }

    async fn open_file_writer(
        &mut self,
        path: &str,
    ) -> Result<Box<dyn ExclusiveFileWriter>, SshError> {
        let writer = self
            .operation()
            .await
            .map_err(SshError::into_unsent_open)?
            .sftp()
            .open_file_writer(path)
            .await?;
        Ok(self.checked(writer))
    }

    async fn remove_dir(&mut self, path: &str) -> Result<(), SshError> {
        self.operation().await?.sftp().remove_dir(path).await
    }

    async fn set_permissions(&mut self, path: &str, mode: u32) -> Result<(), SshError> {
        self.operation()
            .await?
            .sftp()
            .set_permissions(path, mode)
            .await
    }

    async fn set_owner(&mut self, path: &str, uid: u32, gid: u32) -> Result<(), SshError> {
        self.operation()
            .await?
            .sftp()
            .set_owner(path, uid, gid)
            .await
    }
}

impl BrowserSftp<'_> {
    /// Hands the writer out as it is on the normal channel (locked for the
    /// whole command anyway); on the elevated one it is wrapped so that every
    /// write passes the revocation check again.
    fn checked(&self, writer: Box<dyn ExclusiveFileWriter>) -> Box<dyn ExclusiveFileWriter> {
        match self {
            Self::Normal(_) => writer,
            Self::Elevated {
                slot,
                expected_user,
                revoked_mid_command,
            } => Box::new(CheckedWriter {
                inner: writer,
                slot: (*slot).clone(),
                expected_user: (*expected_user).to_string(),
                revoked_mid_command: Arc::clone(revoked_mid_command),
            }),
        }
    }
}

/// Writer of the elevated channel: like every other operation of
/// [`BrowserSftp`], each operation on the handle first checks that the mode is
/// still active and hold the channel lock around the single call (Spec 0085,
/// A1.1). The handle itself stays open between the parts.
struct CheckedWriter {
    inner: Box<dyn ExclusiveFileWriter>,
    slot: ElevatedSftpSlot,
    expected_user: String,
    revoked_mid_command: Arc<AtomicBool>,
}

#[async_trait]
impl ExclusiveFileWriter for CheckedWriter {
    async fn write(&mut self, offset: u64, data: &[u8]) -> Result<(), SshError> {
        let _operation =
            elevated_operation(&self.slot, &self.expected_user, &self.revoked_mid_command).await?;
        self.inner.write(offset, data).await
    }

    async fn attributes(&mut self) -> Result<OpenFileAttributes, SshError> {
        let _operation =
            elevated_operation(&self.slot, &self.expected_user, &self.revoked_mid_command).await?;
        self.inner.attributes().await
    }

    async fn set_owner(&mut self, uid: u32, gid: u32) -> Result<(), SshError> {
        let _operation =
            elevated_operation(&self.slot, &self.expected_user, &self.revoked_mid_command).await?;
        self.inner.set_owner(uid, gid).await
    }

    async fn set_permissions(&mut self, mode: u32) -> Result<(), SshError> {
        let _operation =
            elevated_operation(&self.slot, &self.expected_user, &self.revoked_mid_command).await?;
        self.inner.set_permissions(mode).await
    }

    async fn truncate(&mut self) -> Result<(), SshError> {
        let _operation =
            elevated_operation(&self.slot, &self.expected_user, &self.revoked_mid_command).await?;
        self.inner.truncate().await
    }

    async fn finish(self: Box<Self>) -> Result<(), SshError> {
        let this = *self;
        let _operation =
            elevated_operation(&this.slot, &this.expected_user, &this.revoked_mid_command).await?;
        this.inner.finish().await
    }
}
