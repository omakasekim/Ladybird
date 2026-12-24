//! Async client connection for `ladybirdd`: Unix socket (J/B framing) or WebSocket (ws/wss).
//!
//! Uses bounded `mpsc` channels between the caller and dedicated reader/writer tasks so a slow
//! consumer applies backpressure to the socket instead of buffering unboundedly.

use crate::{pin, url};
use anyhow::{Context, Result, anyhow, bail};
use futures_util::{SinkExt, StreamExt};
use lb_proto::frame::{FRAME_BINARY, FRAME_JSON, MAX_FRAME, decode_frame, encode_frame};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
#[cfg(unix)]
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::handshake::client::Request;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

/// Bounded queue depth for both incoming and outgoing frames.
pub const CHANNEL_CAP: usize = 64;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const READ_CHUNK: usize = 64 * 1024;
const WS_MAX_SIZE: usize = MAX_FRAME + 1024;

/// Where to connect.
#[derive(Clone, Debug)]
pub enum Endpoint {
    /// Local Unix socket (or SSH-forwarded Unix socket).
    Unix(PathBuf),
    /// Direct WebSocket (`ws://` or `wss://`).
    Ws {
        url: url::WsUrl,
        token: Option<String>,
        /// Local `$LADYBIRD_HOME`, used for `known_servers.json` pinning on `wss://`.
        home: PathBuf,
        /// Optional explicit TLS certificate fingerprint override.
        fingerprint: Option<String>,
    },
}

/// One protocol frame on the wire.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Frame {
    Json(String),
    Binary(Vec<u8>),
}

/// Sending half of a client connection (cheaply cloneable).
#[derive(Clone)]
pub struct FrameTx {
    tx: mpsc::Sender<Frame>,
}

impl FrameTx {
    /// Enqueue a frame for sending. Errors once the connection writer has stopped.
    pub async fn send(&self, frame: Frame) -> Result<()> {
        self.tx
            .send(frame)
            .await
            .map_err(|_| anyhow!("connection closed"))
    }

    pub fn is_closed(&self) -> bool {
        self.tx.is_closed()
    }
}

/// Receiving half of a client connection.
pub struct FrameRx {
    rx: mpsc::Receiver<Frame>,
}

impl FrameRx {
    /// Receive the next frame, or `None` when the connection has closed.
    pub async fn recv(&mut self) -> Option<Frame> {
        self.rx.recv().await
    }
}

/// Error returned by the server in response to an RPC request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RpcError {
    pub code: String,
    pub message: String,
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for RpcError {}

/// Open an async connection to `ep`.
pub async fn connect(ep: &Endpoint) -> Result<(FrameTx, FrameRx)> {
    match ep {
        #[cfg(unix)]
        Endpoint::Unix(path) => {
            let stream = UnixStream::connect(path)
                .await
                .with_context(|| format!("connecting to {}", path.display()))?;
            Ok(spawn_unix_tasks(stream))
        }
        // Windows: the local transport is a named pipe (lb_proto::local_pipe_name).
        #[cfg(windows)]
        Endpoint::Unix(path) => {
            let pipe = tokio::net::windows::named_pipe::ClientOptions::new()
                .open(path)
                .with_context(|| format!("connecting to {}", path.display()))?;
            let (rd, wr) = tokio::io::split(pipe);
            Ok(spawn_frame_tasks(rd, wr))
        }
        Endpoint::Ws {
            url,
            token,
            home,
            fingerprint,
        } => {
            url.check_token_policy(token.is_some())?;
            let hp = url.host_port();
            let tcp = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(&hp))
                .await
                .map_err(|_| anyhow!("timed out connecting to {hp}"))?
                .with_context(|| format!("connecting to {hp}"))?;
            let _ = tcp.set_nodelay(true);

            let mut full = url.full().into_client_request()?;
            if let Some(t) = &token {
                let v = url::bearer(t)?;
                full.headers_mut().insert("authorization", v.parse()?);
            }
            let mut cfg = WebSocketConfig::default();
            cfg.max_message_size = Some(WS_MAX_SIZE);
            cfg.max_frame_size = Some(WS_MAX_SIZE);

            if url.tls {
                let plan = pin::plan(home, &url.host, &hp, fingerprint.as_deref())?;
                let tls = tokio::time::timeout(CONNECT_TIMEOUT, pin::connect_tokio(&plan, tcp))
                    .await
                    .map_err(|_| anyhow!("TLS handshake with {hp} timed out"))??;
                let ws = ws_handshake(full, tls, cfg, &hp).await?;
                Ok(spawn_ws_tasks(ws))
            } else {
                let ws = ws_handshake(full, tcp, cfg, &hp).await?;
                Ok(spawn_ws_tasks(ws))
            }
        }
    }
}

async fn ws_handshake<S>(
    request: Request,
    stream: S,
    cfg: WebSocketConfig,
    host_port: &str,
) -> Result<WebSocketStream<S>>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let res = tokio::time::timeout(
        CONNECT_TIMEOUT,
        tokio_tungstenite::client_async_with_config(request, stream, Some(cfg)),
    )
    .await
    .map_err(|_| anyhow!("WebSocket handshake with {host_port} timed out"))?;
    match res {
        Ok((ws, _resp)) => Ok(ws),
        Err(tokio_tungstenite::tungstenite::Error::Http(resp)) if resp.status().as_u16() == 401 => {
            bail!("unauthorized: wrong or missing token")
        }
        Err(e) => Err(anyhow!("WebSocket handshake with {host_port} failed: {e}")),
    }
}

#[cfg(unix)]
fn spawn_unix_tasks(stream: UnixStream) -> (FrameTx, FrameRx) {
    let (reader, writer) = stream.into_split();
    spawn_frame_tasks(reader, writer)
}

/// J/B frame tasks over any byte stream (Unix socket halves, or a Windows named pipe).
fn spawn_frame_tasks<R, W>(mut reader: R, mut writer: W) -> (FrameTx, FrameRx)
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
    W: tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (out_tx, mut out_rx) = mpsc::channel::<Frame>(CHANNEL_CAP);
    let (in_tx, in_rx) = mpsc::channel::<Frame>(CHANNEL_CAP);

    tokio::spawn(async move {
        let mut buf = Vec::with_capacity(READ_CHUNK);
        let mut start = 0usize;
        loop {
            loop {
                match decode_frame(&buf[start..]) {
                    Ok(Some((kind, payload, used))) => {
                        let frame = if kind == FRAME_JSON {
                            match std::str::from_utf8(payload) {
                                Ok(s) => Frame::Json(s.to_owned()),
                                Err(_) => return,
                            }
                        } else {
                            Frame::Binary(payload.to_vec())
                        };
                        start += used;
                        if start == buf.len() {
                            buf.clear();
                            start = 0;
                        }
                        if in_tx.send(frame).await.is_err() {
                            return;
                        }
                    }
                    Ok(None) => break,
                    Err(_) => return,
                }
            }
            if start > 0 {
                buf.drain(..start);
                start = 0;
            }
            if buf.capacity() - buf.len() < READ_CHUNK {
                buf.reserve(READ_CHUNK);
            }
            match reader.read_buf(&mut buf).await {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
        }
    });

    tokio::spawn(async move {
        let mut wire = Vec::with_capacity(READ_CHUNK);
        while let Some(frame) = out_rx.recv().await {
            wire.clear();
            let (kind, payload) = match &frame {
                Frame::Json(s) => (FRAME_JSON, s.as_bytes()),
                Frame::Binary(b) => (FRAME_BINARY, b.as_slice()),
            };
            if payload.len() > MAX_FRAME {
                return;
            }
            encode_frame(kind, payload, &mut wire);
            if writer.write_all(&wire).await.is_err() {
                return;
            }
        }
        let _ = writer.shutdown().await;
    });

    (FrameTx { tx: out_tx }, FrameRx { rx: in_rx })
}

fn spawn_ws_tasks<S>(ws: WebSocketStream<S>) -> (FrameTx, FrameRx)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut ws_tx, mut ws_rx) = ws.split();
    let (out_tx, mut out_rx) = mpsc::channel::<Frame>(CHANNEL_CAP);
    let (in_tx, in_rx) = mpsc::channel::<Frame>(CHANNEL_CAP);

    tokio::spawn(async move {
        while let Some(msg) = ws_rx.next().await {
            let frame = match msg {
                Ok(Message::Text(t)) => {
                    if t.len() > MAX_FRAME {
                        return;
                    }
                    Frame::Json(t.as_str().to_owned())
                }
                Ok(Message::Binary(b)) => {
                    if b.len() > MAX_FRAME {
                        return;
                    }
                    Frame::Binary(b.to_vec())
                }
                Ok(Message::Close(_)) | Err(_) => return,
                Ok(_) => continue,
            };
            if in_tx.send(frame).await.is_err() {
                return;
            }
        }
    });

    tokio::spawn(async move {
        while let Some(frame) = out_rx.recv().await {
            let msg = match frame {
                Frame::Json(s) => {
                    if s.len() > MAX_FRAME {
                        return;
                    }
                    Message::text(s)
                }
                Frame::Binary(b) => {
                    if b.len() > MAX_FRAME {
                        return;
                    }
                    Message::binary(b)
                }
            };
            if ws_tx.send(msg).await.is_err() {
                return;
            }
        }
        let _ = ws_tx.close().await;
    });

    (FrameTx { tx: out_tx }, FrameRx { rx: in_rx })
}

/// Request/response helper layered on top of [`FrameTx`].
///
/// Use [`Client::connect`] for JSON-only callers, or [`Client::new`] when a custom read loop
/// multiplexes binary frames alongside JSON responses (calling [`Client::handle_json`] for each
/// text frame and [`Client::fail_all`] when the connection closes).
pub struct Client {
    tx: FrameTx,
    next_id: AtomicU64,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value>>>>>,
}

struct PendingGuard<'a> {
    pending: &'a Mutex<HashMap<u64, oneshot::Sender<Result<Value>>>>,
    id: u64,
    active: bool,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        if self.active {
            self.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&self.id);
        }
    }
}

impl Client {
    /// Wrap a [`FrameTx`] whose reader loop will invoke [`Client::handle_json`] and
    /// [`Client::fail_all`].
    pub fn new(tx: FrameTx) -> Self {
        Client {
            tx,
            next_id: AtomicU64::new(1),
            pending: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Connect to `ep` and spawn a background task that dispatches RPC responses and ignores
    /// events and binary frames.
    pub async fn connect(ep: &Endpoint) -> Result<Self> {
        let (tx, mut rx) = connect(ep).await?;
        let client = Client::new(tx);
        let pending = client.pending.clone();
        tokio::spawn(async move {
            while let Some(frame) = rx.recv().await {
                if let Frame::Json(text) = frame {
                    dispatch_json(&pending, &text);
                }
            }
            fail_pending(&pending, "connection closed");
        });
        Ok(client)
    }

    /// Borrow the underlying [`FrameTx`] (e.g. to send binary frames on the same connection).
    pub fn tx(&self) -> &FrameTx {
        &self.tx
    }

    /// Feed a received JSON frame into pending RPC waiters. Events and unknown ids are ignored.
    pub fn handle_json(&self, text: &str) {
        dispatch_json(&self.pending, text);
    }

    /// Fail every in-flight [`Client::call`] with `reason` (call when the reader exits).
    pub fn fail_all(&self, reason: &str) {
        fail_pending(&self.pending, reason);
    }

    /// Send an RPC request and wait for its matching response.
    pub async fn call(&self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (resp_tx, resp_rx) = oneshot::channel();
        {
            let mut map = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            map.insert(id, resp_tx);
        }
        let mut guard = PendingGuard {
            pending: &self.pending,
            id,
            active: true,
        };
        let req = serde_json::to_string(&json!({
            "id": id,
            "method": method,
            "params": params,
        }))?;
        self.tx.send(Frame::Json(req)).await?;
        let res = resp_rx
            .await
            .map_err(|_| anyhow!("connection closed before answering {method}"))?;
        guard.active = false;
        res
    }
}

fn dispatch_json(pending: &Mutex<HashMap<u64, oneshot::Sender<Result<Value>>>>, text: &str) {
    let Ok(v) = serde_json::from_str::<Value>(text) else {
        return;
    };
    let Some(id) = v.get("id").and_then(Value::as_u64) else {
        return; // event or malformed message
    };
    let waiter = pending
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&id);
    let Some(waiter) = waiter else {
        return;
    };
    let outcome = if let Some(err) = v.get("error").filter(|e| !e.is_null()) {
        let code = err
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("internal")
            .to_string();
        let message = err
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        Err(RpcError { code, message }.into())
    } else {
        Ok(v.get("result").cloned().unwrap_or(Value::Null))
    };
    let _ = waiter.send(outcome);
}

fn fail_pending(pending: &Mutex<HashMap<u64, oneshot::Sender<Result<Value>>>>, reason: &str) {
    let waiters: Vec<_> = pending
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .drain()
        .map(|(_, tx)| tx)
        .collect();
    for w in waiters {
        let _ = w.send(Err(anyhow!("{reason}")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::{TcpListener, UnixListener};

    #[tokio::test]
    async fn unix_roundtrip_and_rejects_oversize() {
        let dir = tempfile::Builder::new()
            .prefix("lbr-c-")
            .tempdir_in(lb_common::testdir::short_root())
            .unwrap();
        let sock = dir.path().join("s.sock");
        let listener = UnixListener::bind(&sock).unwrap();

        let srv = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let n = s.read(&mut buf).await.unwrap();
            let (kind, payload, _) = decode_frame(&buf[..n]).unwrap().unwrap();
            assert_eq!(kind, FRAME_JSON);
            let req: Value = serde_json::from_slice(payload).unwrap();
            let id = req["id"].as_u64().unwrap();
            // Send an event before the response (must be ignored by Client::call).
            let mut out = Vec::new();
            encode_frame(FRAME_JSON, br#"{"event":"ping","data":{}}"#, &mut out);
            let resp = format!(r#"{{"id":{id},"result":{{"ok":true}}}}"#);
            encode_frame(FRAME_JSON, resp.as_bytes(), &mut out);
            s.write_all(&out).await.unwrap();

            // Next request gets an RPC error.
            let n = s.read(&mut buf).await.unwrap();
            let (_, payload, _) = decode_frame(&buf[..n]).unwrap().unwrap();
            let req: Value = serde_json::from_slice(payload).unwrap();
            let id = req["id"].as_u64().unwrap();
            let mut out = Vec::new();
            let resp =
                format!(r#"{{"id":{id},"error":{{"code":"bad_request","message":"nope"}}}}"#);
            encode_frame(FRAME_JSON, resp.as_bytes(), &mut out);
            s.write_all(&out).await.unwrap();
        });

        let client = Client::connect(&Endpoint::Unix(sock)).await.unwrap();
        let res = client.call("server.info", json!({})).await.unwrap();
        assert_eq!(res, json!({"ok": true}));

        let err = client.call("bad", json!({})).await.unwrap_err();
        let rpc = err.downcast_ref::<RpcError>().unwrap();
        assert_eq!(rpc.code, "bad_request");
        assert_eq!(rpc.message, "nope");
        srv.await.unwrap();

        // Oversized frame header closes the reader cleanly.
        let sock2 = dir.path().join("s2.sock");
        let listener2 = UnixListener::bind(&sock2).unwrap();
        tokio::spawn(async move {
            let (mut s, _) = listener2.accept().await.unwrap();
            let mut header = [0u8; 5];
            header[0] = FRAME_BINARY;
            header[1..5].copy_from_slice(&((MAX_FRAME as u32) + 1).to_le_bytes());
            let _ = s.write_all(&header).await;
        });
        let (_tx, mut rx) = connect(&Endpoint::Unix(sock2)).await.unwrap();
        assert!(rx.recv().await.is_none());
    }

    #[tokio::test]
    async fn ws_401_and_token_policy() {
        let dir = tempfile::Builder::new()
            .prefix("lbr-w-")
            .tempdir_in(lb_common::testdir::short_root())
            .unwrap();
        let bad = Endpoint::Ws {
            url: url::WsUrl::parse("ws://10.0.0.2:7711", 7711).unwrap(),
            token: Some("secret".into()),
            home: dir.path().to_path_buf(),
            fingerprint: None,
        };
        assert!(connect(&bad).await.is_err());

        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf).await;
            let _ = s
                .write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n")
                .await;
        });

        let ep = Endpoint::Ws {
            url: url::WsUrl::parse(&format!("ws://127.0.0.1:{port}"), 7711).unwrap(),
            token: Some("wrong".into()),
            home: dir.path().to_path_buf(),
            fingerprint: None,
        };
        let err = match connect(&ep).await {
            Ok(_) => panic!("expected 401 error"),
            Err(e) => e,
        };
        assert!(err.to_string().contains("unauthorized"), "{err}");
    }
}
