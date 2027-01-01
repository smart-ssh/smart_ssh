//! Unix: reading and writing the PTY master without a blocked thread, on an
//! own handle. A pending read holds nothing, so dropping the handle closes it.
//! `portable-pty`'s writer is not used: dropping it types a newline and the
//! end-of-file character into the terminal.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, BorrowedFd};
use std::time::Duration;

use portable_pty::MasterPty;
use ssh_manager_core::ssh::SshError;
use tokio::io::unix::AsyncFd;

/// The pause before a retry on a terminal that reports "closed" and still
/// would block. Tokio never clears "closed", so the next wait for readiness
/// returns at once; without the pause the loop would spin and never yield.
/// This can happen when the slave side was closed and then opened again, or
/// is closed while its input buffer is full.
const CLOSED_RETRY: Duration = Duration::from_millis(50);

pub(super) struct PtyIo {
    fd: AsyncFd<File>,
}

impl PtyIo {
    pub(super) fn new(master: &dyn MasterPty) -> Result<Self, SshError> {
        Self::open(master).map_err(|e| super::io_err("PTY-Handle nicht verfügbar", e))
    }

    #[expect(unsafe_code, reason = "duplicate and configure the PTY master")]
    fn open(master: &dyn MasterPty) -> io::Result<Self> {
        let raw = master
            .as_raw_fd()
            .ok_or_else(|| io::Error::other("the PTY master has no file descriptor"))?;
        // SAFETY: `master` owns `raw` and outlives this borrow.
        let own = unsafe { BorrowedFd::borrow_raw(raw) }.try_clone_to_owned()?;
        // SAFETY: `fcntl` with these commands has no memory preconditions.
        let flags = unsafe { libc::fcntl(own.as_raw_fd(), libc::F_GETFL) };
        if flags == -1
            // SAFETY: as above.
            || unsafe { libc::fcntl(own.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) }
                == -1
        {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the `File` owns its descriptor and keeps it until the
        // `AsyncFd` is dropped.
        let fd = unsafe { AsyncFd::register(File::from(own)) }?;
        Ok(Self { fd })
    }

    /// An empty result is the end of the terminal.
    pub(super) async fn read(&self) -> io::Result<Vec<u8>> {
        let mut buf = [0u8; 8192];
        loop {
            let mut ready = self.fd.readable().await?;
            let closed = ready.ready().is_read_closed();
            match ready.try_io(|fd| fd.get_ref().read(&mut buf)) {
                Ok(Ok(n)) => return Ok(buf[..n].to_vec()),
                // Linux: the slave side is closed.
                Ok(Err(e)) if e.raw_os_error() == Some(libc::EIO) => return Ok(Vec::new()),
                Ok(Err(e)) if e.kind() != io::ErrorKind::Interrupted => return Err(e),
                Err(_would_block) if closed => tokio::time::sleep(CLOSED_RETRY).await,
                Ok(Err(_)) | Err(_) => {}
            }
        }
    }

    pub(super) async fn write(&self, mut data: &[u8]) -> io::Result<()> {
        while !data.is_empty() {
            let mut ready = self.fd.writable().await?;
            let closed = ready.ready().is_write_closed();
            match ready.try_io(|fd| fd.get_ref().write(data)) {
                Ok(Ok(0)) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(Ok(n)) => data = &data[n..],
                Ok(Err(e)) if e.kind() != io::ErrorKind::Interrupted => return Err(e),
                Err(_would_block) if closed => tokio::time::sleep(CLOSED_RETRY).await,
                Ok(Err(_)) | Err(_) => {}
            }
        }
        Ok(())
    }
}
