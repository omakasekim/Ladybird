//! Local TCP port forwarding over a single shared Ladybird connection (`tcp.forward` + `KIND_TCP`).
//!
//! For each accepted local TCP socket, a unique `u32` channel id is allocated, registered before
//! sending `tcp.forward` (so early data from the server is buffered rather than dropped), and
//! pumped bidirectionally using binary kind-4 frames (`u8 4, u32 LE channel, bytes`). A zero-length
//! kind-4 payload (just the 5-byte header) is EOF for that direction (half-close); the channel ends
//! when the server's EOF arrives or the local socket errors.
//!
//! Backpressure note: each channel has a bounded incoming queue ([`CHANNEL_QUEUE`]). Because the
//! shared connection reader awaits `send` on that queue, a slow local reader that fills its queue
//! backs up the whole connection reader rather than growing memory unboundedly or dropping bytes.

use crate::client::{self, Client, Endpoint, Frame, FrameRx};
use anyhow::Result;
use lb_proto::frame::{KIND_TCP, decode_data, encode_data};
use serde_json::json;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

/// Buffer size for reads from local TCP sockets (64 KiB).
pub const READ_BUF: usize = 64 * 1024;
/// Bounded per-channel queue depth for server → local chunks.
pub const CHANNEL_QUEUE: usize = 64;

const BACKOFF_INITIAL: Duration = Duration::from_millis(100);
const BACKOFF_MAX: Duration = Duration::from_secs(5);

type LogFn = Arc<dyn Fn(ForwardEvent) + Send + Sync + 'static>;

/// Lifecycle events reported by [`run`].
#[derive(Clone, Debug)]
pub enum ForwardEvent {
    Opened {
        channel: u32,
        peer: SocketAddr,
    },
    Closed {
        channel: u32,
        bytes_up: u64,
        bytes_down: u64,
    },
    Error(String),
}

struct ActiveConn {
    client: Client,
    channels: Mutex<HashMap<u32, mpsc::Sender<Vec<u8>>>>,
    next_ch: AtomicU32,
    closed: AtomicBool,
}

impl ActiveConn {
    fn new(tx: client::FrameTx) -> Self {
        ActiveConn {
            client: Client::new(tx),
            channels: Mutex::new(HashMap::new()),
            next_ch: AtomicU32::new(1),
            closed: AtomicBool::new(false),
        }
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire) || self.client.tx().is_closed()
    }

    fn alloc_channel(&self) -> u32 {
        loop {
            let ch = self.next_ch.fetch_add(1, Ordering::Relaxed);
            if ch != 0 {
                return ch;
            }
        }
    }

    fn register_channel(&self, ch: u32, tx: mpsc::Sender<Vec<u8>>) {
        self.channels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(ch, tx);
    }

    fn remove_channel(&self, ch: u32) {
        self.channels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&ch);
    }

    fn remove_channel_if_same(&self, ch: u32, tx: &mpsc::Sender<Vec<u8>>) {
        let mut map = self.channels.lock().unwrap_or_else(|e| e.into_inner());
        if map.get(&ch).is_some_and(|cur| cur.same_channel(tx)) {
            map.remove(&ch);
        }
    }

    fn get_channel(&self, ch: u32) -> Option<mpsc::Sender<Vec<u8>>> {
        self.channels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&ch)
            .cloned()
    }

    fn close_all(&self) {
        self.closed.store(true, Ordering::Release);
        self.client.fail_all("server connection closed");
        // Dropping every sender wakes each channel's writer so it drains and shuts down cleanly.
        self.channels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
}

struct ConnManager {
    ep: Endpoint,
    log: LogFn,
    current: tokio::sync::Mutex<Option<Arc<ActiveConn>>>,
}

impl ConnManager {
    fn new(ep: Endpoint, log: LogFn) -> Self {
        ConnManager {
            ep,
            log,
            current: tokio::sync::Mutex::new(None),
        }
    }

    async fn get(&self) -> Arc<ActiveConn> {
        let mut guard = self.current.lock().await;
        if let Some(c) = guard.as_ref()
            && !c.is_closed()
        {
            return Arc::clone(c);
        }
        let mut backoff = BACKOFF_INITIAL;
        loop {
            match client::connect(&self.ep).await {
                Ok((tx, rx)) => {
                    let conn = Arc::new(ActiveConn::new(tx));
                    tokio::spawn(run_pump(Arc::clone(&conn), rx));
                    *guard = Some(Arc::clone(&conn));
                    return conn;
                }
                Err(e) => {
                    (self.log)(ForwardEvent::Error(format!(
                        "server connect failed (retrying in {backoff:?}): {e:#}"
                    )));
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(BACKOFF_MAX);
                }
            }
        }
    }
}

async fn run_pump(conn: Arc<ActiveConn>, mut rx: FrameRx) {
    while let Some(frame) = rx.recv().await {
        match frame {
            Frame::Json(text) => conn.client.handle_json(&text),
            Frame::Binary(payload) => {
                let Some((kind, ch, data)) = decode_data(&payload) else {
                    continue;
                };
                if kind != KIND_TCP {
                    continue;
                }
                if data.is_empty() {
                    conn.remove_channel(ch);
                    continue;
                }
                let Some(ch_tx) = conn.get_channel(ch) else {
                    continue; // unknown or already-closed channel
                };
                // Backpressure: intentionally awaited on the connection reader (see module docs).
                if ch_tx.send(data.to_vec()).await.is_err() {
                    conn.remove_channel_if_same(ch, &ch_tx);
                }
            }
        }
    }
    conn.close_all();
}

async fn send_tcp(conn: &ActiveConn, channel: u32, data: &[u8]) -> Result<()> {
    let mut payload = Vec::with_capacity(5 + data.len());
    encode_data(KIND_TCP, channel, data, &mut payload);
    conn.client.tx().send(Frame::Binary(payload)).await
}

/// Accept local TCP connections on `listener` and forward each to `remote_host:remote_port` on `ep`.
///
/// The server connection is opened lazily on the first accepted socket and reopened with
/// exponential backoff (100 ms..5 s) if it drops. All open channels on a dropped connection are
/// closed.
pub async fn run(
    ep: Endpoint,
    listener: TcpListener,
    remote_host: String,
    remote_port: u16,
    log: impl Fn(ForwardEvent) + Send + Sync + 'static,
) -> Result<()> {
    if let Endpoint::Ws { url, token, .. } = &ep {
        url.check_token_policy(token.is_some())?;
    }
    let log: LogFn = Arc::new(log);
    let manager = Arc::new(ConnManager::new(ep, Arc::clone(&log)));
    let remote_host = Arc::new(remote_host);
    let mut tasks = JoinSet::new();

    loop {
        while tasks.try_join_next().is_some() {}
        let (stream, peer) = match listener.accept().await {
            Ok(pair) => pair,
            Err(e) => {
                log(ForwardEvent::Error(format!("accept failed: {e}")));
                tokio::time::sleep(BACKOFF_INITIAL).await;
                continue;
            }
        };
        let _ = stream.set_nodelay(true);
        let mgr = Arc::clone(&manager);
        let host = Arc::clone(&remote_host);
        let log = Arc::clone(&log);
        tasks.spawn(async move {
            handle_socket(mgr, stream, peer, host, remote_port, log).await;
        });
    }
}

async fn handle_socket(
    manager: Arc<ConnManager>,
    mut stream: TcpStream,
    peer: SocketAddr,
    remote_host: Arc<String>,
    remote_port: u16,
    log: LogFn,
) {
    let conn = manager.get().await;
    let ch = conn.alloc_channel();
    let (ch_tx, mut ch_rx) = mpsc::channel::<Vec<u8>>(CHANNEL_QUEUE);
    // Register before calling tcp.forward so data arriving before the response is queued.
    conn.register_channel(ch, ch_tx);

    let res = conn
        .client
        .call(
            "tcp.forward",
            json!({
                "channel": ch,
                "port": remote_port,
                "host": remote_host.as_str(),
            }),
        )
        .await;
    if let Err(e) = res {
        conn.remove_channel(ch);
        let _ = stream.shutdown().await;
        log(ForwardEvent::Error(format!(
            "forward #{ch} ({peer} -> {remote_host}:{remote_port}) failed: {e:#}"
        )));
        return;
    }

    log(ForwardEvent::Opened { channel: ch, peer });

    let (mut local_r, mut local_w) = stream.into_split();
    let bytes_up = AtomicU64::new(0);
    let bytes_down = AtomicU64::new(0);

    let up_fut = async {
        let mut buf = vec![0u8; READ_BUF];
        loop {
            match local_r.read(&mut buf).await {
                Ok(0) => {
                    let _ = send_tcp(&conn, ch, &[]).await;
                    break;
                }
                Ok(n) => {
                    if send_tcp(&conn, ch, &buf[..n]).await.is_err() {
                        break;
                    }
                    bytes_up.fetch_add(n as u64, Ordering::Relaxed);
                }
                Err(_) => {
                    let _ = send_tcp(&conn, ch, &[]).await;
                    break;
                }
            }
        }
    };

    let down_fut = async {
        while let Some(chunk) = ch_rx.recv().await {
            if local_w.write_all(&chunk).await.is_err() {
                let _ = send_tcp(&conn, ch, &[]).await;
                conn.remove_channel(ch);
                return;
            }
            bytes_down.fetch_add(chunk.len() as u64, Ordering::Relaxed);
        }
        let _ = local_w.shutdown().await;
    };

    {
        let mut up = std::pin::pin!(up_fut);
        let mut down = std::pin::pin!(down_fut);
        tokio::select! {
            () = &mut up => {
                // Local EOF was sent as a zero-length frame: a half-close. The server half-closes the
                // target and keeps sending its reply until the target is done, then sends its own
                // zero-length frame (which unregisters the channel and ends `down`).
                down.await;
            }
            () = &mut down => {
                conn.remove_channel(ch);
            }
        }
    }

    log(ForwardEvent::Closed {
        channel: ch,
        bytes_up: bytes_up.load(Ordering::Relaxed),
        bytes_down: bytes_down.load(Ordering::Relaxed),
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use lb_proto::frame::{FRAME_BINARY, FRAME_JSON, decode_frame, encode_frame};
    use serde_json::Value;
    use tokio::net::UnixListener;
    use tokio::sync::Notify;

    /// Spawn a local TCP echo server. Returns its bound address.
    async fn spawn_echo() -> SocketAddr {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((s, _)) = l.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let (mut r, mut w) = s.into_split();
                    let _ = tokio::io::copy(&mut r, &mut w).await;
                });
            }
        });
        addr
    }

    /// Mock ladybirdd over a Unix socket implementing `tcp.forward` and `KIND_TCP` frames.
    async fn spawn_mock_server(
        sock: std::path::PathBuf,
        seen_client_close: Arc<Notify>,
        drop_after_first: bool,
    ) {
        let l = UnixListener::bind(&sock).unwrap();
        let mut conn_idx = 0usize;
        while let Ok((stream, _)) = l.accept().await {
            let should_drop = drop_after_first && conn_idx == 0;
            conn_idx += 1;
            let seen_close = Arc::clone(&seen_client_close);
            tokio::spawn(async move {
                let (mut r, mut w) = stream.into_split();
                let (out_tx, mut out_rx) = mpsc::channel::<Vec<u8>>(128);
                let writer = tokio::spawn(async move {
                    while let Some(frame) = out_rx.recv().await {
                        if w.write_all(&frame).await.is_err() {
                            break;
                        }
                    }
                });
                let channels: Arc<Mutex<HashMap<u32, mpsc::Sender<Vec<u8>>>>> =
                    Arc::new(Mutex::new(HashMap::new()));
                let mut buf = Vec::with_capacity(64 * 1024);
                let mut start = 0usize;
                'read: loop {
                    while let Ok(Some((kind, payload, used))) = decode_frame(&buf[start..]) {
                        let payload = payload.to_vec();
                        start += used;
                        if start == buf.len() {
                            buf.clear();
                            start = 0;
                        }
                        if kind == FRAME_JSON {
                            let req: Value = serde_json::from_slice(&payload).unwrap();
                            let id = req["id"].as_u64().unwrap();
                            let method = req["method"].as_str().unwrap();
                            if method == "tcp.forward" {
                                let ch = req["params"]["channel"].as_u64().unwrap() as u32;
                                let host = req["params"]["host"].as_str().unwrap_or("127.0.0.1");
                                let port = req["params"]["port"].as_u64().unwrap() as u16;
                                match TcpStream::connect(format!("{host}:{port}")).await {
                                    Ok(target) => {
                                        let (mut tr, mut tw) = target.into_split();
                                        let (to_target_tx, mut to_target_rx) =
                                            mpsc::channel::<Vec<u8>>(128);
                                        channels.lock().unwrap().insert(ch, to_target_tx);
                                        let out_tx_r = out_tx.clone();
                                        let channels_r = Arc::clone(&channels);
                                        tokio::spawn(async move {
                                            let mut tbuf = vec![0u8; 64 * 1024];
                                            loop {
                                                match tr.read(&mut tbuf).await {
                                                    Ok(0) | Err(_) => {
                                                        channels_r.lock().unwrap().remove(&ch);
                                                        let mut p = Vec::with_capacity(5);
                                                        encode_data(KIND_TCP, ch, &[], &mut p);
                                                        let mut f = Vec::with_capacity(10);
                                                        encode_frame(FRAME_BINARY, &p, &mut f);
                                                        let _ = out_tx_r.send(f).await;
                                                        break;
                                                    }
                                                    Ok(n) => {
                                                        let mut p = Vec::with_capacity(5 + n);
                                                        encode_data(
                                                            KIND_TCP,
                                                            ch,
                                                            &tbuf[..n],
                                                            &mut p,
                                                        );
                                                        let mut f = Vec::with_capacity(5 + p.len());
                                                        encode_frame(FRAME_BINARY, &p, &mut f);
                                                        if out_tx_r.send(f).await.is_err() {
                                                            break;
                                                        }
                                                    }
                                                }
                                            }
                                        });
                                        tokio::spawn(async move {
                                            while let Some(data) = to_target_rx.recv().await {
                                                if tw.write_all(&data).await.is_err() {
                                                    break;
                                                }
                                            }
                                            let _ = tw.shutdown().await;
                                        });
                                        let resp =
                                            format!(r#"{{"id":{id},"result":{{"channel":{ch}}}}}"#);
                                        let mut f = Vec::new();
                                        encode_frame(FRAME_JSON, resp.as_bytes(), &mut f);
                                        let _ = out_tx.send(f).await;
                                    }
                                    Err(e) => {
                                        let resp = serde_json::json!({
                                            "id": id,
                                            "error": { "code": "internal", "message": e.to_string() }
                                        });
                                        let mut f = Vec::new();
                                        encode_frame(
                                            FRAME_JSON,
                                            resp.to_string().as_bytes(),
                                            &mut f,
                                        );
                                        let _ = out_tx.send(f).await;
                                    }
                                }
                            }
                        } else if kind == FRAME_BINARY {
                            let (dk, ch, data) = decode_data(&payload).unwrap();
                            assert_eq!(dk, KIND_TCP);
                            if data.is_empty() {
                                channels.lock().unwrap().remove(&ch);
                                seen_close.notify_waiters();
                            } else {
                                if should_drop {
                                    break 'read;
                                }
                                let tx = channels.lock().unwrap().get(&ch).cloned();
                                if let Some(tx) = tx {
                                    let _ = tx.send(data.to_vec()).await;
                                }
                            }
                        }
                    }
                    if start > 0 {
                        buf.drain(..start);
                        start = 0;
                    }
                    if buf.capacity() - buf.len() < 64 * 1024 {
                        buf.reserve(64 * 1024);
                    }
                    match r.read_buf(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {}
                    }
                }
                drop(out_tx);
                writer.abort();
            });
        }
    }

    #[tokio::test]
    async fn concurrent_echo_and_bidirectional_close() {
        let dir = tempfile::Builder::new()
            .prefix("lbr-f-")
            .tempdir_in(lb_common::testdir::short_root())
            .unwrap();
        let sock = dir.path().join("m.sock");
        let echo_addr = spawn_echo().await;
        let seen_close = Arc::new(Notify::new());
        let seen_close_s = Arc::clone(&seen_close);
        let sock_s = sock.clone();
        let srv = tokio::spawn(async move {
            spawn_mock_server(sock_s, seen_close_s, false).await;
        });
        tokio::time::sleep(Duration::from_millis(20)).await;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let fwd_addr = listener.local_addr().unwrap();
        let events: Arc<Mutex<Vec<ForwardEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let events_cb = Arc::clone(&events);
        let fwd = tokio::spawn(async move {
            let _ = run(
                Endpoint::Unix(sock),
                listener,
                "127.0.0.1".into(),
                echo_addr.port(),
                move |ev| events_cb.lock().unwrap().push(ev),
            )
            .await;
        });

        // 3 concurrent clients, each sending and reading back 1 MiB.
        const SIZE: usize = 1024 * 1024;
        let mut handles = Vec::new();
        for idx in 0u8..3 {
            handles.push(tokio::spawn(async move {
                let stream = TcpStream::connect(fwd_addr).await.unwrap();
                let payload: Vec<u8> = (0..SIZE).map(|i| idx.wrapping_add(i as u8)).collect();
                let (mut r, mut w) = stream.into_split();
                let send_buf = payload.clone();
                let writer = tokio::spawn(async move {
                    w.write_all(&send_buf).await.unwrap();
                    w
                });
                let mut got = vec![0u8; SIZE];
                r.read_exact(&mut got).await.unwrap();
                assert_eq!(got, payload, "client {idx} echo mismatch");
                let _w = writer.await.unwrap();
                // Client closes its socket -> mock server must see a zero-length KIND_TCP frame.
                drop(r);
                drop(_w);
            }));
        }
        let notified = seen_close.notified();
        for h in handles {
            h.await.unwrap();
        }
        tokio::time::timeout(Duration::from_secs(2), notified)
            .await
            .expect("mock server should observe zero-length KIND_TCP close frame");

        fwd.abort();
        srv.abort();
        let evs = events.lock().unwrap();
        let opened = evs
            .iter()
            .filter(|e| matches!(e, ForwardEvent::Opened { .. }))
            .count();
        assert_eq!(opened, 3, "expected 3 Opened events, got {evs:?}");
    }

    #[tokio::test]
    async fn target_close_sends_eof_and_early_data_preserved() {
        let dir = tempfile::Builder::new()
            .prefix("lbr-e-")
            .tempdir_in(lb_common::testdir::short_root())
            .unwrap();
        let sock = dir.path().join("m.sock");
        let sock_s = sock.clone();
        // Mock server sends data BEFORE the tcp.forward response, then sends zero-length close.
        let srv = tokio::spawn(async move {
            let l = UnixListener::bind(&sock_s).unwrap();
            let (mut s, _) = l.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let n = s.read(&mut buf).await.unwrap();
            let (_, payload, _) = decode_frame(&buf[..n]).unwrap().unwrap();
            let req: Value = serde_json::from_slice(payload).unwrap();
            let id = req["id"].as_u64().unwrap();
            let ch = req["params"]["channel"].as_u64().unwrap() as u32;

            let mut out = Vec::new();
            let mut p = Vec::new();
            encode_data(KIND_TCP, ch, b"early-hello!", &mut p);
            encode_frame(FRAME_BINARY, &p, &mut out);
            let resp = format!(r#"{{"id":{id},"result":{{"channel":{ch}}}}}"#);
            encode_frame(FRAME_JSON, resp.as_bytes(), &mut out);
            let mut p2 = Vec::new();
            encode_data(KIND_TCP, ch, &[], &mut p2);
            encode_frame(FRAME_BINARY, &p2, &mut out);
            s.write_all(&out).await.unwrap();
            tokio::time::sleep(Duration::from_millis(200)).await;
        });
        tokio::time::sleep(Duration::from_millis(20)).await;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let fwd_addr = listener.local_addr().unwrap();
        let fwd = tokio::spawn(async move {
            let _ = run(
                Endpoint::Unix(sock),
                listener,
                "127.0.0.1".into(),
                9,
                |_| {},
            )
            .await;
        });

        let mut c = TcpStream::connect(fwd_addr).await.unwrap();
        let mut got = Vec::new();
        tokio::time::timeout(Duration::from_secs(2), c.read_to_end(&mut got))
            .await
            .expect("client should see EOF when server closes channel")
            .unwrap();
        assert_eq!(got, b"early-hello!");

        fwd.abort();
        srv.abort();
    }

    #[tokio::test]
    async fn error_response_closes_local_socket() {
        let dir = tempfile::Builder::new()
            .prefix("lbr-r-")
            .tempdir_in(lb_common::testdir::short_root())
            .unwrap();
        let sock = dir.path().join("m.sock");
        // Bind and drop a listener to get a port that is likely refused.
        let closed_port = {
            let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
            l.local_addr().unwrap().port()
        };
        let seen_close = Arc::new(Notify::new());
        let sock_s = sock.clone();
        let srv = tokio::spawn(async move {
            spawn_mock_server(sock_s, seen_close, false).await;
        });
        tokio::time::sleep(Duration::from_millis(20)).await;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let fwd_addr = listener.local_addr().unwrap();
        let saw_err = Arc::new(AtomicBool::new(false));
        let saw_err_cb = Arc::clone(&saw_err);
        let fwd = tokio::spawn(async move {
            let _ = run(
                Endpoint::Unix(sock),
                listener,
                "127.0.0.1".into(),
                closed_port,
                move |ev| {
                    if matches!(ev, ForwardEvent::Error(_)) {
                        saw_err_cb.store(true, Ordering::Release);
                    }
                },
            )
            .await;
        });

        let mut c = TcpStream::connect(fwd_addr).await.unwrap();
        let mut got = Vec::new();
        tokio::time::timeout(Duration::from_secs(2), c.read_to_end(&mut got))
            .await
            .unwrap()
            .unwrap();
        assert!(got.is_empty());
        assert!(saw_err.load(Ordering::Acquire));

        fwd.abort();
        srv.abort();
    }

    #[tokio::test]
    async fn dropped_connection_closes_channel_and_reconnects() {
        let dir = tempfile::Builder::new()
            .prefix("lbr-d-")
            .tempdir_in(lb_common::testdir::short_root())
            .unwrap();
        let sock = dir.path().join("m.sock");
        let echo_addr = spawn_echo().await;
        let seen_close = Arc::new(Notify::new());
        let sock_s = sock.clone();
        let srv = tokio::spawn(async move {
            spawn_mock_server(sock_s, seen_close, true).await;
        });
        tokio::time::sleep(Duration::from_millis(20)).await;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let fwd_addr = listener.local_addr().unwrap();
        let fwd = tokio::spawn(async move {
            let _ = run(
                Endpoint::Unix(sock),
                listener,
                "127.0.0.1".into(),
                echo_addr.port(),
                |_| {},
            )
            .await;
        });

        // First client triggers a drop on the shared server connection and must see EOF.
        let mut c1 = TcpStream::connect(fwd_addr).await.unwrap();
        c1.write_all(b"boom").await.unwrap();
        let mut got1 = Vec::new();
        tokio::time::timeout(Duration::from_secs(2), c1.read_to_end(&mut got1))
            .await
            .expect("channel must close when server connection drops")
            .unwrap();

        // Next client lazily opens a fresh connection and echoes cleanly.
        let mut c2 = TcpStream::connect(fwd_addr).await.unwrap();
        c2.write_all(b"after-reconnect").await.unwrap();
        let mut got2 = [0u8; 15];
        tokio::time::timeout(Duration::from_secs(2), c2.read_exact(&mut got2))
            .await
            .expect("second client should succeed after reconnect")
            .unwrap();
        assert_eq!(&got2, b"after-reconnect");

        fwd.abort();
        srv.abort();
    }
}
