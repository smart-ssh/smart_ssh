use serde::{Deserialize, Serialize};

use crate::profiles::AuthMethod;

/// Ergebnis eines ausgeführten Kommandos im Exec-Modus (Spec 0005,
/// Abschnitt 4).
///
/// `Serialize`/`Deserialize`: Teil von `MessageContent::CommandResult`
/// (Spec 0034, Abschnitt 2 — `persistence-sqlite` serialisiert die gesamte
/// `MessageContent` als JSON in `chat_messages.content`); s. den Kommentar an
/// `ChatMessage`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit_code: Option<i32>,
    /// `true`, wenn `stdout` und/oder `stderr` beim Streaming am
    /// konfigurierten Output-Cap (Spec 0043, Fund A) abgeschnitten wurden —
    /// UI und KI-Kontext können das damit kenntlich machen, statt eine
    /// unvollständige Ausgabe stillschweigend als vollständig auszugeben.
    /// `#[serde(default)]`, damit bereits persistierte `chat_messages`-Zeilen
    /// (Spec 0034) ohne dieses Feld weiterhin deserialisierbar bleiben.
    #[serde(default)]
    pub truncated: bool,
}

/// Result of the cancellable `SshTransport` exec methods
/// (`execute_cancellable`, `execute_with_stdin_cancellable`,
/// `execute_streaming`) and of `RunningExec::run` (Spec 0027): the
/// [`CommandOutput`] plus whether a cancel took effect before the command
/// ended on its own, plus whether the stored sudo password was written
/// (`sudo_password_written`). Deliberately not a field on `CommandOutput`:
/// that type is used unchanged for regularly finished commands in many places
/// (terminal, tests), where such a field would always be `false` or `None`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecOutcome {
    pub output: CommandOutput,
    pub cancelled: bool,
    /// Issue #2023: whether the transport wrote the stored sudo password
    /// (only for a command started with a password feed). `None`: the
    /// transport does not report it (no feed, mocks); callers then fall back
    /// to reading the output. Never the password itself.
    pub sudo_password_written: Option<bool>,
}

/// Which output stream of a running command a live chunk belongs to
/// (issue #325).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputStream {
    Stdout,
    Stderr,
}

/// One live event of a running command (issue #325), sent by
/// [`SshTransport::execute_streaming`](super::SshTransport::execute_streaming)
/// while the command runs. Display only: the final [`ExecOutcome`] stays the
/// single source for the chat history and the AI context.
///
/// `Data` carries exactly the bytes the transport also kept for the final
/// result (after the output cap, never the truncation notice itself).
/// `Truncated` is sent once, either when the output cap is reached or when
/// the consumer lags behind the bounded channel (issue #922); no further
/// `Data` follows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecOutputChunk {
    Data {
        stream: OutputStream,
        bytes: Vec<u8>,
    },
    Truncated,
}

/// Receiving end is owned by the caller; a dropped receiver only ends the
/// live display, never the command (sending errors are ignored).
///
/// The channel is bounded ([`EXEC_OUTPUT_SINK_CAPACITY`]). Producers never
/// block on it: they `try_send`, keep the last slot for one final
/// [`ExecOutputChunk::Truncated`], and stop forwarding once the consumer lags
/// that far behind (issue #922).
pub type ExecOutputSink = tokio::sync::mpsc::Sender<ExecOutputChunk>;

/// Number of chunks the live-output channel holds (issue #922). Beyond it the
/// live view is cut off and marked truncated; the captured result is not
/// affected.
pub const EXEC_OUTPUT_SINK_CAPACITY: usize = 256;

/// Creates the live-output channel with [`EXEC_OUTPUT_SINK_CAPACITY`].
pub fn exec_output_channel() -> (ExecOutputSink, tokio::sync::mpsc::Receiver<ExecOutputChunk>) {
    tokio::sync::mpsc::channel(EXEC_OUTPUT_SINK_CAPACITY)
}

/// Terminalgröße für eine PTY-Shell (Spec 0005, Abschnitt 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PtySize {
    pub cols: u16,
    pub rows: u16,
}

/// Ein einzelner Hop in einer (ggf. über Jump-Hosts verketteten)
/// SSH-Verbindung (Spec 0005, Abschnitt 5).
#[derive(Debug, Clone, PartialEq)]
pub struct Hop {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub auth: AuthMethod,
}

/// Vollständig aufgelöste Verbindungskette (Spec 0005, Abschnitt 5): erster
/// Eintrag = erster Sprung (äußerster Jump-Host), letzter Eintrag =
/// eigentliches Ziel.
#[derive(Debug, Clone, PartialEq)]
pub struct ConnectionTarget {
    pub hops: Vec<Hop>,
}

/// Ein Eintrag in einem Remote-Verzeichnis (Spec 0020, Abschnitt 3).
/// `permissions` sind die reinen Unix-Rechte-Bits (`0o755`-Stil, ohne die
/// Dateityp-Bits aus `st_mode`) — für die Dateibrowser-Anzeige (Spec 0020,
/// Abschnitt 5.1: "Rechte"-Spalte) reicht das, `is_dir` trägt die
/// Typinformation bereits separat.
/// `uid`/`gid`/`owner`/`group` (Spec 0054, Teil 2 — Eigenschaften-Dialog):
/// SFTP (v3, was praktisch jeder Server spricht) liefert nur numerische
/// `uid`/`gid` verbindlich; die Namen (`owner`/`group`) sind eine v4+-
/// Erweiterung, die längst nicht jeder Server füllt — deshalb beides als
/// eigene optionale Felder statt eines einzelnen "Besitzer"-Strings, das
/// Frontend zeigt den Namen wenn vorhanden, sonst die reine Zahl.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub permissions: u32,
    pub modified: Option<chrono::DateTime<chrono::Utc>>,
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    pub owner: Option<String>,
    pub group: Option<String>,
    /// Issue #654: the entry is itself a symbolic link (lstat view). A
    /// recursive owner change skips these so it never reaches outside the tree.
    pub is_symlink: bool,
    /// The entry is a regular file (lstat view: a symlink or directory is not).
    /// `None` when the server reported no file type, which callers that need a
    /// regular file must treat as a failure.
    pub is_regular_file: Option<bool>,
    /// The server reported a size. When it did not, `size` is 0; callers that
    /// compare sizes as an identity check must treat `false` as a failure.
    pub size_reported: bool,
}

/// Ergebnis einer Host-Key-Prüfung, Trust-on-First-Use (Spec 0005,
/// Abschnitt 6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostKeyDecision {
    Trusted,
    Unknown {
        fingerprint: String,
    },
    Mismatch {
        /// Fingerprint of the stored key of the same algorithm; when only
        /// keys of other algorithms are stored, their fingerprints joined
        /// with `, ` (display only).
        expected_fingerprint: String,
        actual_fingerprint: String,
    },
}
