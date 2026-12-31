//! Fake SFTP channel that reports its own drop and every call (see the
//! `CountingSftp` users in `revocation_tests.rs`).

use std::sync::{Arc, Mutex as StdMutex};

use async_trait::async_trait;

use ssh_manager_core::ssh::{RemoteEntry, SftpSession, SshError};

/// Meldet sein eigenes Verworfenwerden — für T15 (Spec 0085, A2.2) und, hier,
/// als *neuer* Kanal in T4: er darf nie berührt werden.
#[derive(Clone)]
pub(super) struct CountingSftp(pub(super) Arc<StdMutex<Vec<String>>>);

#[async_trait]
impl SftpSession for CountingSftp {
    async fn list_dir(&mut self, path: &str) -> Result<Vec<RemoteEntry>, SshError> {
        self.0.lock().unwrap().push(format!("list_dir {path}"));
        Ok(Vec::new())
    }
    async fn read_file(&mut self, path: &str) -> Result<Vec<u8>, SshError> {
        self.0.lock().unwrap().push(format!("read_file {path}"));
        Ok(Vec::new())
    }
    async fn read_file_capped(
        &mut self,
        path: &str,
        _max_bytes: u64,
        _progress: &mut (dyn FnMut(u64) + Send),
    ) -> Result<Vec<u8>, SshError> {
        self.0
            .lock()
            .unwrap()
            .push(format!("read_file_capped {path}"));
        Ok(Vec::new())
    }
    async fn write_file(&mut self, path: &str, _content: &[u8]) -> Result<(), SshError> {
        self.0.lock().unwrap().push(format!("write_file {path}"));
        Ok(())
    }
    async fn read_file_chunked(
        &mut self,
        _path: &str,
        _chunk_size: usize,
        _on_chunk: &mut (dyn for<'a> FnMut(&'a [u8]) -> ssh_manager_core::ssh::ChunkControl + Send),
    ) -> Result<ssh_manager_core::ssh::TransferEnd, SshError> {
        self.0
            .lock()
            .unwrap()
            .push(format!("read_file_chunked {_path}"));
        Ok(ssh_manager_core::ssh::TransferEnd::Completed)
    }

    async fn write_file_chunked(
        &mut self,
        _path: &str,
        _chunk_size: usize,
        _next_chunk: &mut (dyn for<'a> FnMut(&'a mut [u8]) -> ssh_manager_core::ssh::ChunkSource
                  + Send),
    ) -> Result<ssh_manager_core::ssh::TransferEnd, SshError> {
        self.0
            .lock()
            .unwrap()
            .push(format!("write_file_chunked {_path}"));
        Ok(ssh_manager_core::ssh::TransferEnd::Completed)
    }

    async fn read_range(
        &mut self,
        path: &str,
        _offset: u64,
        _len: usize,
    ) -> Result<Vec<u8>, SshError> {
        self.0.lock().unwrap().push(format!("read_range {path}"));
        Ok(Vec::new())
    }

    async fn write_range(
        &mut self,
        path: &str,
        _offset: u64,
        _data: &[u8],
        _truncate: bool,
    ) -> Result<(), SshError> {
        self.0.lock().unwrap().push(format!("write_range {path}"));
        Ok(())
    }

    async fn stat(&mut self, path: &str) -> Result<RemoteEntry, SshError> {
        self.0.lock().unwrap().push(format!("stat {path}"));
        Err(SshError::ChannelError("kein Eintrag".to_string()))
    }
    async fn lstat(&mut self, path: &str) -> Result<RemoteEntry, SshError> {
        self.0.lock().unwrap().push(format!("lstat {path}"));
        Err(SshError::ChannelError("kein Eintrag".to_string()))
    }
    async fn remove(&mut self, path: &str) -> Result<(), SshError> {
        self.0.lock().unwrap().push(format!("remove {path}"));
        Ok(())
    }
    async fn rename(&mut self, from: &str, to: &str) -> Result<(), SshError> {
        self.0.lock().unwrap().push(format!("rename {from} {to}"));
        Ok(())
    }
    async fn posix_rename(&mut self, from: &str, to: &str) -> Result<bool, SshError> {
        self.rename(from, to).await?;
        Ok(true)
    }
    async fn create_dir(&mut self, path: &str) -> Result<(), SshError> {
        self.0.lock().unwrap().push(format!("create_dir {path}"));
        Ok(())
    }
    async fn create_file_exclusive(&mut self, path: &str) -> Result<(), SshError> {
        self.0
            .lock()
            .unwrap()
            .push(format!("create_file_exclusive {path}"));
        Ok(())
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
        self.0.lock().unwrap().push(format!("remove_dir {path}"));
        Ok(())
    }
    async fn set_owner(&mut self, path: &str, uid: u32, gid: u32) -> Result<(), SshError> {
        self.0
            .lock()
            .unwrap()
            .push(format!("set_owner {path} {uid} {gid}"));
        Ok(())
    }
    async fn set_permissions(&mut self, path: &str, mode: u32) -> Result<(), SshError> {
        self.0
            .lock()
            .unwrap()
            .push(format!("set_permissions {path} {mode:o}"));
        Ok(())
    }
}
