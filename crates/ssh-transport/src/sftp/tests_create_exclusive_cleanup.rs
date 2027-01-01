//! Issue #1786: `create_file_exclusive` against a scripted SFTP server.
use std::sync::Weak;

use ssh_manager_core::ssh::{SftpSession, SshError};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

use super::{RusshSftpClient, RusshSftpSession, SessionProbe};

const FXP_INIT: u8 = 1;
const FXP_OPEN: u8 = 3;
const FXP_CLOSE: u8 = 4;
const FXP_WRITE: u8 = 6;
const FXP_LSTAT: u8 = 7;
const FXP_REMOVE: u8 = 13;
const FXP_STATUS: u8 = 101;
const FXP_HANDLE: u8 = 102;

async fn send(server: &mut DuplexStream, body: Vec<u8>) {
    server
        .write_all(&(body.len() as u32).to_be_bytes())
        .await
        .unwrap();
    server.write_all(&body).await.unwrap();
}

fn status(id: u32, code: u32) -> Vec<u8> {
    let mut b = vec![FXP_STATUS];
    b.extend_from_slice(&id.to_be_bytes());
    b.extend_from_slice(&code.to_be_bytes());
    b.extend_from_slice(&0u32.to_be_bytes()); // message
    b.extend_from_slice(&0u32.to_be_bytes()); // language
    b
}

/// Answers INIT/OPEN/WRITE/CLOSE/REMOVE; `open_ok` and `close_ok` script the
/// outcome. Returns the paths of the REMOVE requests once the stream ends.
fn spawn_server(
    mut server: DuplexStream,
    open_ok: bool,
    close_ok: bool,
) -> tokio::task::JoinHandle<Vec<String>> {
    tokio::spawn(async move {
        let mut removes = Vec::new();
        while let Ok(len) = server.read_u32().await {
            let mut body = vec![0u8; len as usize];
            server.read_exact(&mut body).await.unwrap();
            let id = u32::from_be_bytes(body[1..5].try_into().unwrap());
            match body[0] {
                FXP_INIT => send(&mut server, vec![2, 0, 0, 0, 3]).await,
                FXP_OPEN if open_ok => {
                    let mut b = vec![FXP_HANDLE];
                    b.extend_from_slice(&id.to_be_bytes());
                    b.extend_from_slice(&1u32.to_be_bytes());
                    b.push(b'h');
                    send(&mut server, b).await;
                }
                // Generic failure (SSH_FX_FAILURE = 4).
                FXP_OPEN => send(&mut server, status(id, 4)).await,
                FXP_WRITE => send(&mut server, status(id, 0)).await,
                FXP_CLOSE => send(&mut server, status(id, if close_ok { 0 } else { 4 })).await,
                FXP_REMOVE => {
                    let n = u32::from_be_bytes(body[5..9].try_into().unwrap()) as usize;
                    removes.push(String::from_utf8(body[9..9 + n].to_vec()).unwrap());
                    send(&mut server, status(id, 0)).await;
                }
                // Existence probe after a failed open: no such file.
                FXP_LSTAT => send(&mut server, status(id, 2)).await,
                other => panic!("unexpected SFTP request type {other}"),
            }
        }
        removes
    })
}

async fn run(open_ok: bool, close_ok: bool) -> (Result<(), SshError>, Vec<String>) {
    let (client, server) = tokio::io::duplex(4096);
    let server = spawn_server(server, open_ok, close_ok);
    let (stream, tap) = crate::sftp_tap::tap(client, None);
    let inner = RusshSftpClient::new(stream).await.unwrap();
    let mut session = RusshSftpSession::new(inner, SessionProbe(Weak::new()), tap);
    let result = session.create_file_exclusive("/tmp/backup").await;
    drop(session);
    (
        result,
        tokio::time::timeout(std::time::Duration::from_secs(10), server)
            .await
            .unwrap()
            .unwrap(),
    )
}

#[tokio::test]
async fn failed_close_removes_the_created_file_and_returns_the_close_error() {
    let (result, removes) = run(true, false).await;
    assert!(result.is_err(), "{result:?}");
    assert_eq!(removes, vec!["/tmp/backup".to_string()]);
}

#[tokio::test]
async fn successful_close_keeps_the_file() {
    let (result, removes) = run(true, true).await;
    assert!(result.is_ok(), "{result:?}");
    assert!(removes.is_empty());
}

/// Issue #1902: creates the file through `create_file_exclusive_writer`,
/// writes one chunk and returns the result of `finish()`.
async fn run_writer(close_ok: bool) -> Result<(), SshError> {
    let (client, server) = tokio::io::duplex(4096);
    let server = spawn_server(server, true, close_ok);
    let (stream, tap) = crate::sftp_tap::tap(client, None);
    let inner = RusshSftpClient::new(stream).await.unwrap();
    let mut session = RusshSftpSession::new(inner, SessionProbe(Weak::new()), tap);
    let mut writer = session
        .create_file_exclusive_writer("/tmp/backup")
        .await
        .unwrap();
    writer.write(0, b"chunk").await.unwrap();
    let result = writer.finish().await;
    drop(session);
    tokio::time::timeout(std::time::Duration::from_secs(10), server)
        .await
        .unwrap()
        .unwrap();
    result
}

#[tokio::test]
async fn writer_finish_reports_a_failed_close() {
    let result = run_writer(false).await;
    // The session probe is dangling, so a gone channel would be
    // `SessionClosed`; a STATUS failure must stay a `ChannelError`
    // naming the path.
    match result {
        Err(SshError::ChannelError(msg)) => {
            assert!(msg.contains("/tmp/backup"), "{msg}");
        }
        other => panic!("expected ChannelError, got {other:?}"),
    }
}

#[tokio::test]
async fn writer_finish_succeeds_after_a_successful_close() {
    let result = run_writer(true).await;
    assert!(result.is_ok(), "{result:?}");
}

#[tokio::test]
async fn failed_open_sends_no_remove() {
    let (result, removes) = run(false, true).await;
    assert!(result.is_err());
    assert!(removes.is_empty(), "{removes:?}");
}

/// Issue #2270: an open of either writer that the server answers with a
/// failure is a refusal, not a request without an answer.
#[tokio::test]
async fn test_2270_an_answered_failure_of_a_writer_open_is_a_refusal() {
    let (client, server) = tokio::io::duplex(4096);
    let server = spawn_server(server, false, true);
    let (stream, tap) = crate::sftp_tap::tap(client, None);
    let inner = RusshSftpClient::new(stream).await.unwrap();
    let mut session = RusshSftpSession::new(inner, SessionProbe(Weak::new()), tap);
    let rewrite = session.open_file_writer("/tmp/backup").await.map(drop);
    let create = session
        .create_file_exclusive_writer("/tmp/backup")
        .await
        .map(drop);
    for result in [rewrite, create] {
        let err = result.unwrap_err();
        assert!(err.is_refused_open(), "{err:?}");
    }
    drop(session);
    tokio::time::timeout(std::time::Duration::from_secs(10), server)
        .await
        .unwrap()
        .unwrap();
}

/// Issue #2275: the open request of a private file asks for mode 0600, so the
/// file is private from its creation on.
#[tokio::test]
async fn private_writer_asks_for_mode_0600_when_opening() {
    let (client, mut server) = tokio::io::duplex(4096);
    let server = tokio::spawn(async move {
        loop {
            let len = server.read_u32().await.unwrap();
            let mut body = vec![0u8; len as usize];
            server.read_exact(&mut body).await.unwrap();
            if body[0] == FXP_INIT {
                send(&mut server, vec![2, 0, 0, 0, 3]).await;
                continue;
            }
            assert_eq!(body[0], FXP_OPEN);
            // type, id, path, pflags, then the attributes.
            let id = u32::from_be_bytes(body[1..5].try_into().unwrap());
            let path_len = u32::from_be_bytes(body[5..9].try_into().unwrap()) as usize;
            let attributes = body[9 + path_len + 4..].to_vec();
            // Generic failure: the request is all this test looks at.
            send(&mut server, status(id, 4)).await;
            return attributes;
        }
    });
    let (stream, tap) = crate::sftp_tap::tap(client, None);
    let inner = RusshSftpClient::new(stream).await.unwrap();
    let mut session = RusshSftpSession::new(inner, SessionProbe(Weak::new()), tap);

    let opened =
        tokio::spawn(async move { session.create_private_file_writer("/tmp/t").await.is_ok() });

    let attributes = tokio::time::timeout(std::time::Duration::from_secs(10), server)
        .await
        .unwrap()
        .unwrap();
    // Only the permissions flag (0x4), then the mode.
    assert_eq!(attributes, [0, 0, 0, 4, 0, 0, 1, 0o200]);
    opened.abort();
}

/// Issue #2275: writing in place opens the existing file for writing only (no
/// create, no truncate) and empties it through the handle afterwards.
#[tokio::test]
async fn in_place_writer_opens_without_truncating_and_truncates_the_handle() {
    const FXP_FSETSTAT: u8 = 10;
    let (client, mut server) = tokio::io::duplex(4096);
    let server = tokio::spawn(async move {
        let mut requests = Vec::new();
        while let Ok(len) = server.read_u32().await {
            let mut body = vec![0u8; len as usize];
            server.read_exact(&mut body).await.unwrap();
            if body[0] == FXP_INIT {
                send(&mut server, vec![2, 0, 0, 0, 3]).await;
                continue;
            }
            let id = u32::from_be_bytes(body[1..5].try_into().unwrap());
            // Path or handle, then what follows it.
            let len = u32::from_be_bytes(body[5..9].try_into().unwrap()) as usize;
            requests.push((body[0], body[9 + len..].to_vec()));
            if body[0] == FXP_OPEN {
                let mut b = vec![FXP_HANDLE];
                b.extend_from_slice(&id.to_be_bytes());
                b.extend_from_slice(&1u32.to_be_bytes());
                b.push(b'h');
                send(&mut server, b).await;
            } else {
                send(&mut server, status(id, 0)).await;
            }
        }
        requests
    });
    let (stream, tap) = crate::sftp_tap::tap(client, None);
    let inner = RusshSftpClient::new(stream).await.unwrap();
    let mut session = RusshSftpSession::new(inner, SessionProbe(Weak::new()), tap);
    let mut writer = session.open_file_writer("/tmp/t").await.unwrap();
    writer.truncate().await.unwrap();
    writer.finish().await.unwrap();
    drop(session);
    let requests = tokio::time::timeout(std::time::Duration::from_secs(10), server)
        .await
        .unwrap()
        .unwrap();

    // pflags: SSH_FXF_WRITE only.
    assert_eq!(requests[0].0, FXP_OPEN);
    assert_eq!(requests[0].1[..4], [0, 0, 0, 2]);
    // Only the size flag (0x1), then size 0.
    assert_eq!(
        requests[1],
        (FXP_FSETSTAT, vec![0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0])
    );
}
