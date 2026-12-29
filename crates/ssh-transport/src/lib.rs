//! `russh`-gestützte Implementierung von `ssh_manager_core::ssh` (Spec
//! 0005). Konkrete, austauschbare SSH-Bibliotheks-Anbindung — `core` selbst
//! kennt nur die Traits (`SshTransport`, `HostKeyStore`, ...).

mod algorithms;
mod auth;
mod auth_pause;
mod channel_guard;
mod connect;
mod error;
mod exec;
mod handler;
mod host_key;
mod local;
mod local_sftp;
mod request_reply;
mod sftp;
mod sftp_tap;
mod shell;
mod sudo_prompt;
#[cfg(feature = "test-support")]
pub mod test_keys;
mod transport;

#[cfg(test)]
mod tests;

pub use auth::{classify_openssh_key, KeyClassification};
pub use auth_pause::timeout_unless_paused;
pub use connect::{
    connect, connect_with_keepalive, connect_with_limits, connect_with_log, connect_with_timeout,
    ConnectLimits, ConnectOutcome,
};
pub use exec::{MAX_STREAM_OUTPUT_BYTES, TRUNCATION_NOTICE};
pub use local::LocalTransport;
pub use local_sftp::LocalFileSession;
pub use transport::RusshTransport;
