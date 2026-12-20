//! Issue #625: `posix-rename@openssh.com` neben `russh-sftp`.
//!
//! `russh-sftp` 2.4 wrappt die Erweiterung nicht und gibt weder die vom Server
//! gemeldeten Erweiterungen noch die rohe Sitzung heraus. Deshalb läuft der
//! Stream des SFTP-Kanals durch einen kleinen Vermittler, der paketweise
//! (u32-Länge + Rumpf) in beide Richtungen weiterreicht und dabei
//!
//! - in der `VERSION`-Antwort mitliest, ob der Server die Erweiterung anbietet,
//! - bei Bedarf selbst ein `EXTENDED`-Paket einschiebt (immer zwischen zwei
//!   ganzen Paketen) und dessen `STATUS`-Antwort abfängt, statt sie an
//!   `russh-sftp` weiterzugeben. Die Anfrage-IDs liegen ab
//!   [`TAP_ID_BASE`], `russh-sftp` zählt von 0 hoch — keine Überschneidung.

use ssh_manager_core::sync::lock_tolerating_poison;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use tokio::io::{duplex, split, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream};
use tokio::sync::{oneshot, watch, Mutex, Notify};

const EXTENSION: &str = "posix-rename@openssh.com";
const TAP_ID_BASE: u32 = 0x8000_0000;
const FXP_VERSION: u8 = 2;
const FXP_STATUS: u8 = 101;
const FXP_EXTENDED: u8 = 200;
/// Obergrenze für ein Paket, das der Vermittler puffert (wie `russh-sftp`s
/// Voreinstellung großzügig überschritten; größere Pakete sind kaputt).
const MAX_PACKET: u32 = 16 * 1024 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Antwort auf eine eingeschobene Anfrage: Statuscode und Meldung.
pub(crate) type TapStatus = (u32, String);

type Writer = Arc<Mutex<Box<dyn AsyncWrite + Unpin + Send>>>;

pub(crate) struct SftpTap {
    posix_rename: AtomicBool,
    writer: Writer,
    pending: StdMutex<HashMap<u32, oneshot::Sender<TapStatus>>>,
    next_id: AtomicU32,
    /// Turns `true` when the server side ended before it sent its `VERSION`
    /// packet (the channel closed during the handshake).
    ended_before_version: watch::Receiver<bool>,
}

/// Fehler beim Einschieben der Anfrage (nicht: Fehler-Status des Servers).
#[derive(Debug)]
pub(crate) enum TapError {
    Closed,
    Timeout,
}

impl SftpTap {
    pub(crate) fn supports_posix_rename(&self) -> bool {
        self.posix_rename.load(Ordering::Acquire)
    }

    /// Resolves when the channel ended before the server's `VERSION` reply.
    /// Never resolves if that does not happen. `russh-sftp` reports such an
    /// end only as a timeout, so the opener races this against the handshake
    /// (issue #1846).
    pub(crate) async fn ended_before_version(&self) {
        let mut rx = self.ended_before_version.clone();
        if rx.wait_for(|ended| *ended).await.is_err() {
            // The pump was cancelled without seeing the end: no signal.
            std::future::pending::<()>().await;
        }
    }

    /// Sendet `posix-rename@openssh.com` und wartet auf den Status.
    pub(crate) async fn posix_rename(&self, from: &str, to: &str) -> Result<TapStatus, TapError> {
        let id = TAP_ID_BASE + (self.next_id.fetch_add(1, Ordering::Relaxed) & 0x3fff_ffff);
        let mut body = vec![FXP_EXTENDED];
        body.extend_from_slice(&id.to_be_bytes());
        for s in [EXTENSION, from, to] {
            body.extend_from_slice(&(s.len() as u32).to_be_bytes());
            body.extend_from_slice(s.as_bytes());
        }
        let (tx, rx) = oneshot::channel();
        lock_tolerating_poison(&self.pending).insert(id, tx);
        let written = {
            let mut w = self.writer.lock().await;
            let mut packet = (body.len() as u32).to_be_bytes().to_vec();
            packet.extend_from_slice(&body);
            match w.write_all(&packet).await {
                Ok(()) => w.flush().await,
                Err(e) => Err(e),
            }
        };
        if written.is_err() {
            lock_tolerating_poison(&self.pending).remove(&id);
            return Err(TapError::Closed);
        }
        match tokio::time::timeout(REQUEST_TIMEOUT, rx).await {
            Ok(Ok(status)) => Ok(status),
            Ok(Err(_)) => Err(TapError::Closed),
            Err(_) => {
                lock_tolerating_poison(&self.pending).remove(&id);
                Err(TapError::Timeout)
            }
        }
    }
}

async fn read_packet<R: AsyncRead + Unpin>(r: &mut R) -> std::io::Result<Vec<u8>> {
    let len = r.read_u32().await?;
    if len > MAX_PACKET {
        return Err(std::io::Error::other("SFTP-Paket zu groß"));
    }
    let mut body = vec![0u8; len as usize];
    r.read_exact(&mut body).await?;
    Ok(body)
}

fn be_u32(b: &[u8], at: usize) -> Option<u32> {
    b.get(at..at + 4)
        .map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_string(b: &[u8], at: usize) -> Option<(String, usize)> {
    let len = be_u32(b, at)? as usize;
    let s = b.get(at + 4..at + 4 + len)?;
    Some((String::from_utf8_lossy(s).into_owned(), at + 4 + len))
}

/// `VERSION`: type, u32 version, dann (Name, Daten)-Paare.
fn advertises_posix_rename(body: &[u8]) -> bool {
    let mut at = 5;
    while let Some((name, next)) = read_string(body, at) {
        let Some((data, next)) = read_string(body, next) else {
            return false;
        };
        if name == EXTENSION && data == "1" {
            return true;
        }
        at = next;
    }
    false
}

/// `STATUS`: type, u32 id, u32 code, string message.
fn parse_status(body: &[u8]) -> Option<(u32, TapStatus)> {
    let id = be_u32(body, 1)?;
    let code = be_u32(body, 5)?;
    let message = read_string(body, 9).map(|(m, _)| m).unwrap_or_default();
    Some((id, (code, message)))
}

pub(crate) fn spawn_pump(
    spawner: Option<&ssh_manager_core::ssh::TaskSpawner>,
    name: &'static str,
    fut: impl std::future::Future<Output = ()> + Send + 'static,
) {
    match spawner {
        // A refused spawn (scope closed) drops the future, which drops the
        // stream halves: the SFTP channel ends instead of leaking.
        Some(spawner) => {
            spawner.spawn(name, fut);
        }
        None => {
            tokio::spawn(fut);
        }
    }
}

/// Issue #1846: ends the tap's pumps when dropped while armed, so an open
/// that is cancelled or fails during the SFTP handshake does not leave the
/// server's channel behind. The pumps can sit in a write the server never
/// drains, where dropping the `russh-sftp` side alone does not reach them.
/// [`HandshakeGuard::disarm`] hands the pumps over to the usual end rules
/// (EOF, error, session scope) once the handshake succeeded.
pub(crate) struct HandshakeGuard(Option<watch::Sender<bool>>);

impl HandshakeGuard {
    pub(crate) fn disarm(mut self) {
        // Dropping the sender without a signal: the pumps stop watching.
        self.0.take();
    }
}

impl Drop for HandshakeGuard {
    fn drop(&mut self) {
        if let Some(tx) = self.0.take() {
            let _ = tx.send(true);
        }
    }
}

/// Runs `fut` until the guard fires; a disarmed guard never cancels.
async fn until_cancelled(
    mut cancel: Option<watch::Receiver<bool>>,
    fut: impl std::future::Future<Output = ()>,
) {
    let cancelled = async {
        if let Some(rx) = cancel.as_mut() {
            if rx.wait_for(|c| *c).await.is_ok() {
                return;
            }
        }
        std::future::pending::<()>().await
    };
    tokio::select! {
        biased;
        () = cancelled => {}
        () = fut => {}
    }
}

/// Like [`tap`], with a guard for the SFTP handshake (issue #1846): dropping
/// the guard before [`HandshakeGuard::disarm`] stops both pumps at once.
pub(crate) fn tap_for_open<S>(
    stream: S,
    spawner: Option<&ssh_manager_core::ssh::TaskSpawner>,
) -> (DuplexStream, Arc<SftpTap>, HandshakeGuard)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (tx, rx) = watch::channel(false);
    let (stream, tap) = tap_inner(stream, spawner, Some(rx));
    (stream, tap, HandshakeGuard(Some(tx)))
}

/// Schaltet den Vermittler vor `stream`. Der Rückgabe-Stream gehört
/// `russh-sftp`, das Handle dem Aufrufer.
///
/// Issue #881: the two pump tasks go to `spawner` (the session scope of the
/// application), so closing the session ends them. Without a spawner (a
/// transport used standalone, e.g. in tests) they run detached and end on
/// EOF or error.
pub(crate) fn tap<S>(
    stream: S,
    spawner: Option<&ssh_manager_core::ssh::TaskSpawner>,
) -> (DuplexStream, Arc<SftpTap>)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    tap_inner(stream, spawner, None)
}

fn tap_inner<S>(
    stream: S,
    spawner: Option<&ssh_manager_core::ssh::TaskSpawner>,
    cancel: Option<watch::Receiver<bool>>,
) -> (DuplexStream, Arc<SftpTap>)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (client_side, pump_side) = duplex(256 * 1024);
    let (mut remote_rd, remote_wr) = split(stream);
    let (mut client_rd, mut client_wr) = split(pump_side);
    let writer: Writer = Arc::new(Mutex::new(Box::new(remote_wr)));
    let (ended_tx, ended_rx) = watch::channel(false);
    // Fired when the `russh-sftp` side is gone, so the down pump lets go of
    // the channel (dropping it closes it) instead of waiting for the server.
    let client_gone = Arc::new(Notify::new());
    let shared = Arc::new(SftpTap {
        ended_before_version: ended_rx,
        posix_rename: AtomicBool::new(false),
        writer: writer.clone(),
        pending: StdMutex::new(HashMap::new()),
        next_id: AtomicU32::new(0),
    });

    // russh-sftp -> Server
    let up_writer = writer.clone();
    let up_gone = client_gone.clone();
    let up_cancel = cancel.clone();
    spawn_pump(
        spawner,
        "sftp-tap-up",
        until_cancelled(up_cancel, async move {
            while let Ok(body) = read_packet(&mut client_rd).await {
                let mut w = up_writer.lock().await;
                let mut packet = (body.len() as u32).to_be_bytes().to_vec();
                packet.extend_from_slice(&body);
                if w.write_all(&packet).await.is_err() || w.flush().await.is_err() {
                    up_gone.notify_one();
                    return;
                }
            }
            let _ = up_writer.lock().await.shutdown().await;
            up_gone.notify_one();
        }),
    );

    // Server -> russh-sftp
    let down = shared.clone();
    spawn_pump(
        spawner,
        "sftp-tap-down",
        until_cancelled(cancel, async move {
            let mut version_seen = false;
            loop {
                let body = tokio::select! {
                    read = read_packet(&mut remote_rd) => match read {
                        Ok(body) => body,
                        Err(_) => break,
                    },
                    () = client_gone.notified() => break,
                };
                match body.first().copied() {
                    Some(FXP_VERSION) => {
                        version_seen = true;
                        if advertises_posix_rename(&body) {
                            down.posix_rename.store(true, Ordering::Release);
                        }
                    }
                    Some(FXP_STATUS) => {
                        if let Some((id, status)) = parse_status(&body) {
                            if id >= TAP_ID_BASE {
                                if let Some(tx) = lock_tolerating_poison(&down.pending).remove(&id)
                                {
                                    let _ = tx.send(status);
                                }
                                continue;
                            }
                        }
                    }
                    _ => {}
                }
                let mut packet = (body.len() as u32).to_be_bytes().to_vec();
                packet.extend_from_slice(&body);
                if client_wr.write_all(&packet).await.is_err() {
                    break;
                }
            }
            if !version_seen {
                let _ = ended_tx.send(true);
            }
            // Wartende Anfragen scheitern (Sender fallen weg), russh-sftp sieht EOF.
            lock_tolerating_poison(&down.pending).clear();
            let _ = client_wr.shutdown().await;
        }),
    );

    (client_side, shared)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put_str(out: &mut Vec<u8>, s: &str) {
        out.extend_from_slice(&(s.len() as u32).to_be_bytes());
        out.extend_from_slice(s.as_bytes());
    }

    async fn send(w: &mut (impl AsyncWrite + Unpin), body: &[u8]) {
        w.write_u32(body.len() as u32).await.unwrap();
        w.write_all(body).await.unwrap();
    }

    fn version_packet(with_ext: bool) -> Vec<u8> {
        let mut v = vec![FXP_VERSION];
        v.extend_from_slice(&3u32.to_be_bytes());
        if with_ext {
            put_str(&mut v, EXTENSION);
            put_str(&mut v, "1");
        }
        v
    }

    #[tokio::test]
    async fn test_tap_detects_extension_and_round_trips_the_request() {
        let (client, mut server) = duplex(4096);
        let (mut app, tap) = tap(client, None);
        send(&mut server, &version_packet(true)).await;
        // Das VERSION-Paket kommt unverändert bei der Anwendung an.
        let body = read_packet(&mut app).await.unwrap();
        assert_eq!(body, version_packet(true));
        assert!(tap.supports_posix_rename());

        let t = tap.clone();
        let req = tokio::spawn(async move { t.posix_rename("/a", "/b").await });
        let got = read_packet(&mut server).await.unwrap();
        assert_eq!(got[0], FXP_EXTENDED);
        let id = be_u32(&got, 1).unwrap();
        let (name, next) = read_string(&got, 5).unwrap();
        assert_eq!(name, EXTENSION);
        let (from, next) = read_string(&got, next).unwrap();
        let (to, _) = read_string(&got, next).unwrap();
        assert_eq!((from.as_str(), to.as_str()), ("/a", "/b"));

        let mut status = vec![FXP_STATUS];
        status.extend_from_slice(&id.to_be_bytes());
        status.extend_from_slice(&3u32.to_be_bytes());
        put_str(&mut status, "Permission denied");
        put_str(&mut status, "");
        send(&mut server, &status).await;
        let (code, msg) = req.await.unwrap().unwrap();
        assert_eq!((code, msg.as_str()), (3, "Permission denied"));

        // Die eigene Antwort wird nicht an die Anwendung weitergegeben,
        // fremde STATUS-Pakete schon.
        let mut other = vec![FXP_STATUS];
        other.extend_from_slice(&1u32.to_be_bytes());
        other.extend_from_slice(&0u32.to_be_bytes());
        send(&mut server, &other).await;
        assert_eq!(read_packet(&mut app).await.unwrap(), other);
    }

    #[tokio::test]
    async fn test_tap_reports_no_support_without_extension() {
        let (client, mut server) = duplex(4096);
        let (mut app, tap) = tap(client, None);
        send(&mut server, &version_packet(false)).await;
        read_packet(&mut app).await.unwrap();
        assert!(!tap.supports_posix_rename());
    }

    #[tokio::test]
    async fn test_tap_request_fails_when_stream_ends() {
        let (client, server) = duplex(4096);
        let (_app, tap) = tap(client, None);
        let t = tap.clone();
        let req = tokio::spawn(async move { t.posix_rename("/a", "/b").await });
        tokio::task::yield_now().await;
        drop(server);
        let res = tokio::time::timeout(Duration::from_secs(5), req)
            .await
            .unwrap()
            .unwrap();
        assert!(res.is_err());
    }

    /// Issue #1846: the real `russh-sftp` handshake over the tap, with a
    /// server that reads INIT and ends the channel. The library alone only
    /// reports a timeout; the tap names the end.
    #[tokio::test]
    async fn test_tap_reports_end_during_the_handshake() {
        let (client, mut server) = duplex(4096);
        let (app, tap) = tap(client, None);
        let config = russh_sftp::client::Config {
            request_timeout_secs: 30,
            ..Default::default()
        };
        let init = russh_sftp::client::SftpSession::new_with_config(app, config);
        let server_side = async {
            read_packet(&mut server).await.unwrap();
            drop(server);
        };
        let outcome = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::select! {
                _ = init => "init returned",
                () = tap.ended_before_version() => "ended",
            }
        });
        let (outcome, ()) = tokio::join!(outcome, server_side);
        assert_eq!(outcome.unwrap(), "ended");
    }

    #[tokio::test]
    async fn test_tap_end_after_version_is_not_an_early_end() {
        let (client, mut server) = duplex(4096);
        let (mut app, tap) = tap(client, None);
        send(&mut server, &version_packet(false)).await;
        read_packet(&mut app).await.unwrap();
        drop(server);
        let early = tokio::time::timeout(Duration::from_millis(200), tap.ended_before_version());
        assert!(early.await.is_err());
    }

    /// Issue #1846: dropping the `russh-sftp` side lets go of the channel
    /// stream, so a failed or cancelled open does not leave the server's
    /// channel open.
    #[tokio::test]
    async fn test_tap_releases_the_channel_when_the_client_side_is_dropped() {
        let (client, mut server) = duplex(4096);
        let (app, tap) = tap(client, None);
        drop(app);
        // The tap handle owns the write half; a failed open drops it too.
        drop(tap);
        let mut buf = [0u8; 1];
        let n = tokio::time::timeout(Duration::from_secs(5), server.read(&mut buf))
            .await
            .expect("the write side was not shut down")
            .unwrap();
        assert_eq!(n, 0);
        // A write to the server end fails only once the pumps dropped their
        // halves. The declared packet length keeps a still-reading pump
        // absorbing the filler (it never answers), so only a released stream
        // makes a write fail within the bound.
        let _ = server.write_u32(8 * 1024 * 1024).await;
        let released = tokio::time::timeout(Duration::from_secs(5), async {
            for _ in 0..1000 {
                if server.write_all(&[0u8; 1024]).await.is_err() {
                    return true;
                }
                tokio::task::yield_now().await;
            }
            false
        })
        .await
        .unwrap_or(false);
        assert!(released, "the tap still holds the remote stream");
    }

    /// Issue #1846: a server that never drains its channel leaves the up pump
    /// stuck in a write; dropping the open's guard must still release the
    /// remote stream.
    #[tokio::test]
    async fn test_tap_guard_releases_the_channel_when_the_pump_is_blocked() {
        // Tiny remote buffer that the test never reads: the pump's write blocks.
        let (client, mut server) = duplex(64);
        let (mut app, tap, guard) = tap_for_open(client, None);
        app.write_u32(4096).await.unwrap();
        app.write_all(&[0u8; 4096]).await.unwrap();
        tokio::task::yield_now().await;
        drop(app);
        // A cancelled open drops its tap handle and guard together.
        drop(tap);
        drop(guard);
        // The server never reads. A write to it fails only once the pumps
        // dropped both halves of the remote stream.
        let released = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if server.write_all(&[0u8; 16]).await.is_err() {
                    return;
                }
                tokio::task::yield_now().await;
            }
        })
        .await;
        assert!(released.is_ok(), "the pumps still hold the remote stream");
    }

    #[tokio::test]
    async fn test_tap_disarmed_guard_keeps_the_pumps_running() {
        let (client, mut server) = duplex(4096);
        let (mut app, _tap, guard) = tap_for_open(client, None);
        guard.disarm();
        // Give a (wrongly) cancelled pump the chance to end first.
        for _ in 0..5 {
            tokio::task::yield_now().await;
        }
        send(&mut server, &version_packet(false)).await;
        let echoed = tokio::time::timeout(Duration::from_secs(5), read_packet(&mut app))
            .await
            .expect("the pumps must keep running after disarm");
        assert_eq!(echoed.unwrap(), version_packet(false));
    }
}
