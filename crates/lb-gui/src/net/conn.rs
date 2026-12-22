//! One connection task: connect, run the session (reader + batching writer), reconnect with backoff.

use std::sync::Arc;
use std::time::Duration;

use futures_util::{FutureExt, SinkExt, StreamExt};
use lb_proto::frame::{self, FRAME_BINARY, FRAME_JSON, KIND_OUTPUT};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::{self, Message, protocol::WebSocketConfig};

use super::{Endpoint, NetEvent, Outgoing, Shared};

/// Kind 3: "reset this pane's terminal, then feed these bytes".
pub(crate) const KIND_SNAPSHOT: u8 = 3;
const READ_CHUNK: usize = 256 * 1024;
/// Flush decoded events to the GUI at least this often (bytes) within one read burst.
const BATCH_BYTES: usize = 1024 * 1024;
const WRITE_BATCH: usize = 4 * 1024 * 1024;
const BACKOFF_START_MS: u64 = 100;
const BACKOFF_MAX_MS: u64 = 5000;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

type WsStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

enum Transport {
    #[cfg(unix)]
    Unix(tokio::net::UnixStream),
    Ws(Box<WsStream>),
}

/// Unregisters the live connection when the session ends or the task is aborted.
struct Guard {
    shared: Arc<Shared>,
    server: String,
    gen_id: u64,
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.shared.unregister(&self.server, self.gen_id);
    }
}

pub(crate) async fn run(shared: Arc<Shared>, server: String, gen_id: u64, ep: Endpoint) {
    let mut backoff = BACKOFF_START_MS;
    loop {
        if shared.is_closing() || !shared.is_current(&server, gen_id) {
            return;
        }
        let attempt = match &ep {
            Endpoint::Local { home, spawn } => connect_local(&shared, home, *spawn).await,
            Endpoint::Remote { url, token } => connect_ws(url, token).await,
        };
        let reason = match attempt {
            Err(e) => e,
            Ok(transport) => {
                backoff = BACKOFF_START_MS;
                let (tx, rx) = mpsc::unbounded_channel();
                if !shared.register(&server, gen_id, tx) {
                    return;
                }
                let guard = Guard {
                    shared: shared.clone(),
                    server: server.clone(),
                    gen_id,
                };
                shared.push(NetEvent::Connected {
                    server: server.clone(),
                });
                let mut ctx = Ctx {
                    shared: &shared,
                    server: &server,
                    gen_id,
                    warned: false,
                    batch: Vec::new(),
                    batch_bytes: 0,
                };
                let reason = match transport {
                    #[cfg(unix)]
                    Transport::Unix(s) => {
                        let (rd, wr) = s.into_split();
                        session_framed(rd, wr, rx, &mut ctx).await
                    }
                    Transport::Ws(ws) => session_ws(*ws, rx, &mut ctx).await,
                };
                ctx.flush();
                drop(guard); // fail pending calls before announcing the drop
                reason
            }
        };
        if shared.is_closing() || !shared.is_current(&server, gen_id) {
            return;
        }
        shared.push(NetEvent::Disconnected {
            server: server.clone(),
            reason,
            retry_in_ms: backoff,
        });
        tokio::time::sleep(Duration::from_millis(backoff)).await;
        backoff = (backoff * 2).min(BACKOFF_MAX_MS);
    }
}

// ---------------------------------------------------------------- decoding

struct Ctx<'a> {
    shared: &'a Shared,
    server: &'a str,
    gen_id: u64,
    warned: bool,
    batch: Vec<NetEvent>,
    batch_bytes: usize,
}

impl Ctx<'_> {
    fn flush(&mut self) {
        self.batch_bytes = 0;
        self.shared.push_batch(&mut self.batch);
    }

    fn json(&mut self, text: &[u8]) {
        match serde_json::from_slice::<lb_proto::ServerMessage>(text) {
            Ok(lb_proto::ServerMessage::Response { id, result, error }) => {
                if !self.shared.take_pending(self.server, self.gen_id, id) {
                    return;
                }
                let result = match error {
                    Some(e) => Err(e),
                    None => Ok(result.unwrap_or(serde_json::Value::Null)),
                };
                self.batch.push(NetEvent::Response {
                    server: self.server.to_string(),
                    id,
                    result,
                });
            }
            Ok(lb_proto::ServerMessage::Event { event, data }) => {
                self.batch.push(NetEvent::Event {
                    server: self.server.to_string(),
                    event,
                    data,
                });
            }
            Err(e) => {
                if !self.warned {
                    self.warned = true;
                    eprintln!(
                        "ladybird: {}: skipping unparseable message: {e}",
                        self.server
                    );
                }
            }
        }
    }

    fn binary(&mut self, payload: &[u8]) -> Result<(), String> {
        let Some((kind, pane, data)) = frame::decode_data(payload) else {
            return Err("protocol error: short binary payload".into());
        };
        match kind {
            KIND_OUTPUT => {
                self.batch_bytes += data.len();
                if let Some(NetEvent::Output {
                    pane: p, data: d, ..
                }) = self.batch.last_mut()
                    && *p == pane
                {
                    d.extend_from_slice(data);
                    return Ok(());
                }
                self.batch.push(NetEvent::Output {
                    server: self.server.to_string(),
                    pane,
                    data: data.to_vec(),
                });
            }
            KIND_SNAPSHOT => {
                self.batch_bytes += data.len();
                self.batch.push(NetEvent::Snapshot {
                    server: self.server.to_string(),
                    pane,
                    data: data.to_vec(),
                });
            }
            _ => {} // unknown kinds are ignored (forward compatibility)
        }
        Ok(())
    }
}

// ---------------------------------------------------------------- local (framed byte stream)

#[cfg(unix)]
async fn try_local(home: &std::path::Path) -> Result<tokio::net::UnixStream, String> {
    let path = home.join("server.json");
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let sf: lb_proto::ServerFile =
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let sock = std::path::Path::new(&sf.socket);
    let sock = if sock.is_absolute() {
        sock.to_path_buf()
    } else {
        home.join(sock)
    };
    tokio::net::UnixStream::connect(&sock)
        .await
        .map_err(|e| format!("{}: {e}", sock.display()))
}

#[cfg(unix)]
async fn connect_local(
    shared: &Shared,
    home: &std::path::Path,
    spawn: bool,
) -> Result<Transport, String> {
    let first = match try_local(home).await {
        Ok(s) => return Ok(Transport::Unix(s)),
        Err(e) => e,
    };
    if !spawn || !shared.may_spawn(home) {
        return Err(first);
    }
    spawn_daemon(home).map_err(|e| format!("{first}; cannot start ladybirdd: {e}"))?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        tokio::time::sleep(Duration::from_millis(50)).await;
        if let Ok(s) = try_local(home).await {
            return Ok(Transport::Unix(s));
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(format!(
                "{first}; started ladybirdd but it did not come up within 3 s"
            ));
        }
    }
}

#[cfg(not(unix))]
async fn connect_local(
    _shared: &Shared,
    _home: &std::path::Path,
    _spawn: bool,
) -> Result<Transport, String> {
    Err("local servers need Unix sockets; use a ws:// endpoint".into())
}

#[cfg(unix)]
fn spawn_daemon(home: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::process::CommandExt;
    // Unit tests never start a real server (they use the mock), whatever home they name.
    if cfg!(test) {
        return Err(std::io::Error::other(
            "not spawning ladybirdd under cargo test",
        ));
    }
    use std::process::{Command, Stdio};
    let beside = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("ladybirdd")))
        .filter(|p| p.is_file());
    let mut cmd = match beside {
        Some(p) => Command::new(p),
        None => Command::new("ladybirdd"),
    };
    cmd.env("LADYBIRD_HOME", home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    let mut child = cmd.spawn()?;
    std::thread::Builder::new()
        .name("ladybirdd-reaper".into())
        .spawn(move || {
            let _ = child.wait();
        })?;
    Ok(())
}

async fn session_framed<R, W>(
    mut rd: R,
    mut wr: W,
    mut rx: mpsc::UnboundedReceiver<Outgoing>,
    ctx: &mut Ctx<'_>,
) -> String
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let shared = ctx.shared;
    let writer = async move {
        let mut out: Vec<u8> = Vec::with_capacity(64 * 1024);
        loop {
            let Some(first) = rx.recv().await else {
                return "disconnected".to_string();
            };
            encode_framed(first, &mut out);
            while out.len() < WRITE_BATCH {
                match rx.try_recv() {
                    Ok(m) => encode_framed(m, &mut out),
                    Err(_) => break,
                }
            }
            if let Err(e) = wr.write_all(&out).await {
                return format!("write: {e}");
            }
            out.clear();
            if out.capacity() > 1024 * 1024 {
                out.shrink_to(64 * 1024);
            }
        }
    };
    let reader = async {
        let mut buf: Vec<u8> = Vec::with_capacity(READ_CHUNK);
        loop {
            shared.wait_for_room().await;
            if buf.capacity() - buf.len() < READ_CHUNK / 4 {
                buf.reserve(READ_CHUNK);
            }
            match rd.read_buf(&mut buf).await {
                Ok(0) => return "server closed the connection".to_string(),
                Ok(_) => {}
                Err(e) => return format!("read: {e}"),
            }
            let mut off = 0;
            loop {
                match frame::decode_frame(&buf[off..]) {
                    Ok(Some((kind, payload, used))) => {
                        if kind == FRAME_JSON {
                            ctx.json(payload);
                        } else if let Err(e) = ctx.binary(payload) {
                            return e;
                        }
                        off += used;
                        if ctx.batch_bytes >= BATCH_BYTES {
                            ctx.flush();
                        }
                    }
                    Ok(None) => break,
                    Err(e) => return format!("protocol error: {e}"),
                }
            }
            ctx.flush();
            buf.drain(..off);
            if buf.is_empty() && buf.capacity() > 4 * READ_CHUNK {
                buf = Vec::with_capacity(READ_CHUNK);
            }
        }
    };
    tokio::select! {
        r = reader => r,
        w = writer => w,
    }
}

fn encode_framed(m: Outgoing, out: &mut Vec<u8>) {
    match m {
        Outgoing::Json(s) => frame::encode_frame(FRAME_JSON, s.as_bytes(), out),
        Outgoing::Binary(b) => frame::encode_frame(FRAME_BINARY, &b, out),
    }
}

// ---------------------------------------------------------------- WebSocket

/// Percent-encode everything but RFC 3986 unreserved characters.
pub(crate) fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

async fn connect_ws(url: &str, token: &str) -> Result<Transport, String> {
    let sep = if url.contains('?') { '&' } else { '?' };
    let full = format!("{url}{sep}token={}", url_encode(token));
    let limit = frame::MAX_FRAME + 64;
    let cfg = WebSocketConfig::default()
        .max_message_size(Some(limit))
        .max_frame_size(Some(limit));
    let fut = tokio_tungstenite::connect_async_with_config(full, Some(cfg), true);
    match tokio::time::timeout(CONNECT_TIMEOUT, fut).await {
        Err(_) => Err("connect timed out".into()),
        Ok(Err(tungstenite::Error::Http(resp))) => Err(format!("http {}", resp.status())),
        Ok(Err(e)) => Err(e.to_string()),
        Ok(Ok((ws, _))) => Ok(Transport::Ws(Box::new(ws))),
    }
}

async fn session_ws(
    ws: WsStream,
    mut rx: mpsc::UnboundedReceiver<Outgoing>,
    ctx: &mut Ctx<'_>,
) -> String {
    let shared = ctx.shared;
    let (mut sink, mut stream) = ws.split();
    let writer = async move {
        loop {
            let Some(first) = rx.recv().await else {
                return "disconnected".to_string();
            };
            let mut size = 0usize;
            let mut next = Some(first);
            while let Some(m) = next.take() {
                let msg = match m {
                    Outgoing::Json(s) => {
                        size += s.len();
                        Message::Text(s.into())
                    }
                    Outgoing::Binary(b) => {
                        size += b.len();
                        Message::Binary(b.into())
                    }
                };
                if let Err(e) = sink.feed(msg).await {
                    return format!("write: {e}");
                }
                if size < WRITE_BATCH {
                    next = rx.try_recv().ok();
                }
            }
            if let Err(e) = sink.flush().await {
                return format!("write: {e}");
            }
        }
    };
    let reader = async {
        loop {
            shared.wait_for_room().await;
            let mut msg = stream.next().await;
            let mut n = 0;
            loop {
                match msg {
                    None => return "server closed the connection".to_string(),
                    Some(Err(e)) => return format!("read: {e}"),
                    Some(Ok(Message::Text(t))) => ctx.json(t.as_bytes()),
                    Some(Ok(Message::Binary(b))) => {
                        if let Err(e) = ctx.binary(&b) {
                            return e;
                        }
                    }
                    Some(Ok(Message::Close(_))) => {
                        return "server closed the connection".to_string();
                    }
                    Some(Ok(_)) => {} // ping/pong are handled by tungstenite
                }
                n += 1;
                if n >= 256 || ctx.batch_bytes >= BATCH_BYTES {
                    break;
                }
                // Batch whatever is already buffered, without waiting.
                match stream.next().now_or_never() {
                    Some(m) => msg = m,
                    None => break,
                }
            }
            ctx.flush();
        }
    };
    tokio::select! {
        r = reader => r,
        w = writer => w,
    }
}
