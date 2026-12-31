//! Other platforms: `portable-pty`'s blocking handles, used through
//! `spawn_blocking` so that no syscall blocks the executor. The handles sit
//! behind `Arc<Mutex<_>>` to move into those `'static` closures.

use std::io::{self, Read, Write};
use std::sync::{Arc, Mutex as StdMutex};

use portable_pty::MasterPty;
use ssh_manager_core::ssh::SshError;

pub(super) struct PtyIo {
    writer: Arc<StdMutex<Box<dyn Write + Send>>>,
    reader: Arc<StdMutex<Box<dyn Read + Send>>>,
}

impl PtyIo {
    pub(super) fn new(master: &dyn MasterPty) -> Result<Self, SshError> {
        let writer = master
            .take_writer()
            .map_err(|e| SshError::ChannelError(format!("PTY-Writer nicht verfügbar: {e}")))?;
        let reader = master
            .try_clone_reader()
            .map_err(|e| SshError::ChannelError(format!("PTY-Reader nicht verfügbar: {e}")))?;
        Ok(Self {
            writer: Arc::new(StdMutex::new(writer)),
            reader: Arc::new(StdMutex::new(reader)),
        })
    }

    /// An empty result is the end of the terminal.
    pub(super) async fn read(&self) -> io::Result<Vec<u8>> {
        let reader = self.reader.clone();
        tokio::task::spawn_blocking(move || {
            let mut buf = [0u8; 8192];
            let mut guard = ssh_manager_core::sync::lock_tolerating_poison(&reader);
            guard.read(&mut buf).map(|n| buf[..n].to_vec())
        })
        .await
        .map_err(io::Error::other)?
    }

    pub(super) async fn write(&self, data: &[u8]) -> io::Result<()> {
        let writer = self.writer.clone();
        let data = data.to_vec();
        tokio::task::spawn_blocking(move || {
            let mut guard = ssh_manager_core::sync::lock_tolerating_poison(&writer);
            guard.write_all(&data).and_then(|()| guard.flush())
        })
        .await
        .map_err(io::Error::other)?
    }
}
