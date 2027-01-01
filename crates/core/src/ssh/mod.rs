//! SSH-Verbindungsmanagement — Traits (Spec 0005, Abschnitt 4-7) und reine
//! Logik (Jump-Host-Auflösung, Auth-Resolution).
//!
//! Die konkrete `russh`-basierte Implementierung lebt bewusst in einer
//! eigenen Crate `crates/ssh-transport` (Spec 0005, Abschnitt 2) — dasselbe
//! Prinzip wie die Trennung `core::profiles`/`persistence-sqlite` aus Spec
//! 0004: `core` bleibt frei von I/O-Abhängigkeiten und schnell über
//! Mock-Implementierungen testbar.

mod auth;
mod auth_prompt;
mod command_shell;
pub mod connect_log;
pub mod elevated;
mod error;
mod host_key;
pub mod input_prompt;
mod jump_host;
#[cfg(any(test, feature = "test-support"))]
pub mod mock;
#[cfg(any(test, feature = "test-support"))]
mod mock_key_file;
mod task_spawner;
mod transport;
mod types;

#[cfg(test)]
mod tests;

pub use auth::{
    resolve_auth, KeyFileContent, KeyFileError, KeyFileFacts, KeyFileReader, ResolvedAuth,
    MAX_KEY_FILE_BYTES,
};
pub use auth_prompt::{
    sanitize_server_text, AuthPromptItem, AuthPromptKind, AuthPromptRequest, AuthPrompter,
    NoPrompter, PromptCancelled, AUTH_PROMPT_TIMEOUT, MAX_PROMPTS_PER_REQUEST,
    MAX_PROMPT_TEXT_BYTES,
};
pub use command_shell::{CommandShell, FISH_PROBE, SHELL_PROBE};
pub use connect_log::{
    AuthMethodKind, ConnectLog, ConnectStep, ConnectStepRecord, ConnectStepSnapshot,
    ConnectWarning, HostKeyCheckResult, ProgressSink, PromptPause, StepDetail, StepId, StepStatus,
    HOST_KEY_CHANGED, HOST_KEY_UNKNOWN, OUTDATED_ALGORITHMS_CODE, STRICT_KEX_MISSING,
};
pub use error::{AlgorithmKind, HopLabel, SecretKind, SshError};
pub use host_key::{HostKeyStore, StoredHostKeyInfo};
pub use jump_host::resolve_connection_target;
pub use task_spawner::{BoxedTask, TaskSpawner};
pub use transport::{
    ChunkControl, ChunkSource, ConnectionLoss, ConnectionLossWatch, ExclusiveFileWriter,
    InteractiveShell, OpenFileAttributes, RunningExec, SftpReadHandle, SftpSession, SshTransport,
    SudoPromptError, TransferEnd,
};
pub use types::{
    exec_output_channel, CommandOutput, ConnectionTarget, ExecOutcome, ExecOutputChunk,
    ExecOutputSink, Hop, HostKeyDecision, OutputStream, PtySize, RemoteEntry,
    EXEC_OUTPUT_SINK_CAPACITY,
};
