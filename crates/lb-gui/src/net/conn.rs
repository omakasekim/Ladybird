//! One connection task: connect, run the session (reader + batching writer), reconnect with backoff.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use futures_util::{FutureExt, SinkExt, StreamExt};
use lb_proto::frame::{self, FRAME_BINARY, FRAME_JSON, KIND_LINES, KIND_OUTPUT, KIND_SNAPSHOT};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{self, Message, protocol::WebSocketConfig};

use super::{Endpoint, FEW_LINES, Lines, NetEvent, Outgoing, Shared};

/// The most that numbered lines may be, unpacked: far more than any answer to this window has.
const MOST_UNPACKED: usize = 256 << 20;
const READ_CHUNK: usize = 256 * 1024;
/// Flush decoded events to the GUI at least this often (bytes) within one read burst.
const BATCH_BYTES: usize = 1024 * 1024;
const WRITE_BATCH: usize = 4 * 1024 * 1024;
const BACKOFF_START_MS: u64 = 100;
const BACKOFF_MAX_MS: u64 = 5000;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

type WsStream = tokio_tungstenite::WebSocketStream<NetIo>;

/// Plain TCP or TLS (pinned, see lb_remote::pin) under the WebSocket.
pub(crate) enum NetIo {
    Plain(tokio::net::TcpStream),
    Tls(Box<lb_remote::pin::TokioTls>),
}

impl AsyncRead for NetIo {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        match self.get_mut() {
            NetIo::Plain(s) => std::pin::Pin::new(s).poll_read(cx, buf),
            NetIo::Tls(s) => std::pin::Pin::new(s.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for NetIo {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        match self.get_mut() {
            NetIo::Plain(s) => std::pin::Pin::new(s).poll_write(cx, buf),
            NetIo::Tls(s) => std::pin::Pin::new(s.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        match self.get_mut() {
            NetIo::Plain(s) => std::pin::Pin::new(s).poll_flush(cx),
            NetIo::Tls(s) => std::pin::Pin::new(s.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        match self.get_mut() {
            NetIo::Plain(s) => std::pin::Pin::new(s).poll_shutdown(cx),
            NetIo::Tls(s) => std::pin::Pin::new(s.as_mut()).poll_shutdown(cx),
        }
    }
}

enum Transport {
    #[cfg(unix)]
    Unix(tokio::net::UnixStream),
    #[cfg(windows)]
    Pipe(tokio::net::windows::named_pipe::NamedPipeClient),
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
        #[cfg(unix)]
        let mut hold = None;
        let attempt = match &ep {
            Endpoint::Local { home, spawn } => connect_local(&shared, home, *spawn).await,
            Endpoint::Remote {
                url,
                token,
                home,
                fingerprint,
            } => connect_ws(url, token, home, fingerprint.as_deref()).await,
            #[cfg(unix)]
            Endpoint::Ssh { spec, .. } if spec.native => {
                match super::ssh::connect(&shared, &server, spec).await {
                    Ok(s) => Ok(Transport::Unix(s)),
                    Err(f) => {
                        hold = f.hold;
                        Err(f.reason)
                    }
                }
            }
            Endpoint::Ssh { socket, spec } => connect_ssh(&shared, socket, spec).await,
        };
        let reason = match attempt {
            Err(e) => e,
            Ok(transport) => {
                backoff = BACKOFF_START_MS;
                let (tx, rx) = mpsc::unbounded_channel();
                let flow = Arc::new(AtomicU32::new(0));
                let typed = Arc::new(tokio::sync::Notify::new());
                if !shared.register(&server, gen_id, tx, flow.clone(), typed.clone()) {
                    return;
                }
                let guard = Guard {
                    shared: shared.clone(),
                    server: server.clone(),
                    gen_id,
                };
                let far = !matches!(ep, Endpoint::Local { .. });
                // Ask for per-pane flow control before the GUI's first request (so before any
                // attach); an older server answers an error and we stay in the legacy mode.
                request_flow(&shared, &server, &flow, far);
                shared.push(NetEvent::Connected {
                    server: server.clone(),
                });
                // Ends with the session (dropping the set aborts it).
                let mut ping = tokio::task::JoinSet::new();
                if far {
                    ping.spawn(super::ping::run(
                        shared.clone(),
                        server.clone(),
                        typed,
                        super::ping::Pace::default(),
                    ));
                }
                let mut ctx = Ctx {
                    shared: &shared,
                    server: &server,
                    gen_id,
                    warned: false,
                    batch: Vec::new(),
                    batch_bytes: 0,
                    part: Vec::new(),
                    flow,
                };
                let reason = match transport {
                    #[cfg(unix)]
                    Transport::Unix(s) => {
                        let (rd, wr) = s.into_split();
                        session_framed(rd, wr, rx, &mut ctx).await
                    }
                    #[cfg(windows)]
                    Transport::Pipe(p) => {
                        let (rd, wr) = tokio::io::split(p);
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
        #[cfg(unix)]
        if let Some(hold) = hold {
            shared.push(NetEvent::Disconnected {
                server: server.clone(),
                reason,
                retry_in_ms: hold.max().as_millis() as u64,
            });
            hold.wait(&shared, &server).await;
            continue;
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

/// Send `conn.flow` and record the granted window when the answer comes. `far`: the server is on
/// another computer.
fn request_flow(shared: &Shared, server: &str, flow: &Arc<AtomicU32>, far: bool) {
    use lb_proto::frame::{FLOW_WINDOW_MAX, FLOW_WINDOW_MIN};
    let window = shared.flow_req.load(Ordering::Acquire);
    if window == 0 {
        return;
    }
    let mut params = serde_json::json!({ "window": window });
    if far {
        params["lines"] = FEW_LINES.into();
    }
    let Some(reply) = shared.call_internal(server, "conn.flow", params) else {
        return;
    };
    let flow = flow.clone();
    tokio::spawn(async move {
        if let Ok(Ok(v)) = reply.await
            && let Some(w) = v.get("window").and_then(serde_json::Value::as_u64)
            && (FLOW_WINDOW_MIN as u64..=FLOW_WINDOW_MAX as u64).contains(&w)
        {
            flow.store(w as u32, Ordering::Release);
        }
    });
}

// ---------------------------------------------------------------- decoding

struct Ctx<'a> {
    shared: &'a Shared,
    server: &'a str,
    gen_id: u64,
    warned: bool,
    batch: Vec<NetEvent>,
    batch_bytes: usize,
    /// Numbered lines of which more is to come.
    part: Vec<u8>,
    /// Flow-control window granted (0 = off).
    flow: Arc<AtomicU32>,
}

impl Ctx<'_> {
    fn flush(&mut self) {
        self.batch_bytes = 0;
        self.shared.push_batch(&mut self.batch);
    }

    fn json(&mut self, text: &[u8]) {
        match serde_json::from_slice::<lb_proto::ServerMessage>(text) {
            Ok(lb_proto::ServerMessage::Response { id, result, error }) => {
                let mut res = Some(match error {
                    Some(e) => Err(e),
                    None => Ok(result.unwrap_or(serde_json::Value::Null)),
                });
                if self
                    .shared
                    .take_internal(self.server, self.gen_id, id, &mut res)
                {
                    return;
                }
                if !self.shared.take_pending(self.server, self.gen_id, id) {
                    return;
                }
                if let Some(result) = res {
                    self.batch.push(NetEvent::Response {
                        server: self.server.to_string(),
                        id,
                        result,
                    });
                }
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
            KIND_LINES => {
                let l = frame::Lines::decode(data).ok_or("protocol error: short lines")?;
                if self.part.len() + l.bytes.len() > MOST_UNPACKED {
                    return Err("protocol error: too many lines at once".into());
                }
                self.part.extend_from_slice(l.bytes);
                if l.more {
                    return Ok(());
                }
                let bytes = std::mem::take(&mut self.part);
                let packed = bytes.len();
                let data = match l.deflated {
                    true => {
                        miniz_oxide::inflate::decompress_to_vec_with_limit(&bytes, MOST_UNPACKED)
                            .map_err(|e| format!("protocol error: {e}"))?
                    }
                    false => bytes,
                };
                self.batch_bytes += data.len();
                self.batch.push(NetEvent::Lines(Box::new(Lines {
                    server: self.server.to_string(),
                    pane,
                    re: l.re,
                    first: l.first,
                    oldest: l.oldest,
                    size: l.size,
                    data,
                    packed,
                })));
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
    let file = std::fs::read_to_string(&path)
        .map_err(|e| e.to_string())
        .and_then(|t| serde_json::from_str::<lb_proto::ServerFile>(&t).map_err(|e| e.to_string()));
    let sf = match file {
        Ok(sf) => sf,
        // A server that could not write the file (full disk) still listens at the usual place.
        Err(e) => {
            return tokio::net::UnixStream::connect(home.join("ladybird.sock"))
                .await
                .map_err(|_| format!("{}: {e}", path.display()));
        }
    };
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

/// How long a server this process started may take to answer. Restoring many panes on a busy
/// machine is slow; a server that failed is noticed at once.
#[cfg(unix)]
const START_TIMEOUT: Duration = Duration::from_secs(10);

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
    let gone = spawn_daemon(home).map_err(|e| format!("{first}; cannot start ladybirdd: {e}"))?;
    let deadline = tokio::time::Instant::now() + START_TIMEOUT;
    loop {
        tokio::time::sleep(Duration::from_millis(50)).await;
        if let Ok(s) = try_local(home).await {
            return Ok(Transport::Unix(s));
        }
        // "another ladybirdd": `lb` started one at the same moment, and that one is coming up.
        if let Ok(why) = gone.try_recv()
            && !why.contains("another ladybirdd is already running")
        {
            return Err(why);
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(format!(
                "started ladybirdd but it did not come up within {} s; see {}",
                START_TIMEOUT.as_secs(),
                home.join("server.log").display()
            ));
        }
    }
}

/// Windows: the server's named pipe (same J/B framing as the Unix socket).
#[cfg(windows)]
async fn connect_local(
    shared: &Shared,
    home: &std::path::Path,
    spawn: bool,
) -> Result<Transport, String> {
    use super::windows::{open_pipe, spawn_daemon};
    let first = match open_pipe(home).await {
        Ok(p) => return Ok(Transport::Pipe(p)),
        Err(e) => e,
    };
    if !spawn || !shared.may_spawn(home) {
        return Err(first);
    }
    spawn_daemon(home).map_err(|e| format!("{first}; cannot start ladybirdd: {e}"))?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        tokio::time::sleep(Duration::from_millis(50)).await;
        if let Ok(p) = open_pipe(home).await {
            return Ok(Transport::Pipe(p));
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(format!(
                "{first}; started ladybirdd but it did not come up within 3 s"
            ));
        }
    }
}

#[cfg(not(any(unix, windows)))]
async fn connect_local(
    _shared: &Shared,
    _home: &std::path::Path,
    _spawn: bool,
) -> Result<Transport, String> {
    Err("local servers need Unix sockets; use a ws:// endpoint".into())
}

/// Start `ladybirdd` with its output in `<home>/server.log`, like `lb` does. The receiver gets
/// the reason when the server ends.
#[cfg(unix)]
fn spawn_daemon(home: &std::path::Path) -> std::io::Result<std::sync::mpsc::Receiver<String>> {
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
        None => lb_common::program::command("ladybirdd"),
    };
    let log_path = home.join("server.log");
    let log = std::fs::create_dir_all(home).and_then(|()| {
        use std::os::unix::fs::OpenOptionsExt as _;
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&log_path)
    });
    // Without a log (full disk) the server still runs and says itself what is wrong.
    let (out, err) = match log.and_then(|f| Ok((f.try_clone()?, f))) {
        Ok((a, b)) => (Stdio::from(a), Stdio::from(b)),
        Err(_) => (Stdio::null(), Stdio::null()),
    };
    let from = std::fs::metadata(&log_path).map_or(0, |m| m.len());
    cmd.env("LADYBIRD_HOME", home)
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err)
        .process_group(0);
    let mut child = cmd.spawn()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("ladybirdd-reaper".into())
        .spawn(move || {
            let status = child.wait();
            let _ = tx.send(ended(status, &log_path, from));
        })?;
    Ok(rx)
}

/// Why a server stopped: its exit status and the last line it wrote after `from`.
#[cfg(unix)]
fn ended(
    status: std::io::Result<std::process::ExitStatus>,
    log: &std::path::Path,
    from: u64,
) -> String {
    use std::io::{Read as _, Seek as _};
    let mut text = Vec::new();
    if let Ok(mut f) = std::fs::File::open(log)
        && f.seek(std::io::SeekFrom::Start(from)).is_ok()
    {
        let _ = f.take(64 * 1024).read_to_end(&mut text);
    }
    let text = String::from_utf8_lossy(&text);
    let status = status.map_or_else(|e| e.to_string(), |s| s.to_string());
    match text.lines().rfind(|l| !l.trim().is_empty()) {
        Some(l) => format!("ladybirdd stopped ({status}): {}", l.trim()),
        None => format!("ladybirdd stopped ({status})"),
    }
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
            shared
                .wait_for_room(ctx.flow.load(Ordering::Acquire) != 0)
                .await;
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

async fn connect_ws(
    url: &str,
    token: &str,
    home: &std::path::Path,
    fingerprint: Option<&str>,
) -> Result<Transport, String> {
    use lb_remote::url::WsUrl;
    let u = WsUrl::parse(url, lb_proto::DEFAULT_PORT).map_err(|e| e.to_string())?;
    let token = (!token.is_empty()).then_some(token);
    // Never put a token on the wire in clear text to another machine.
    u.check_token_policy(token.is_some())
        .map_err(|e| e.to_string())?;
    let host_port = u.host_port();
    let tcp = match tokio::time::timeout(
        CONNECT_TIMEOUT,
        tokio::net::TcpStream::connect(host_port.as_str()),
    )
    .await
    {
        Err(_) => return Err("connect timed out".into()),
        Ok(Err(e)) => return Err(format!("{host_port}: {e}")),
        Ok(Ok(s)) => s,
    };
    let _ = tcp.set_nodelay(true);
    let io = if u.tls {
        let plan = lb_remote::pin::plan(home, &u.host, &host_port, fingerprint)
            .map_err(|e| format!("{e:#}"))?;
        match tokio::time::timeout(CONNECT_TIMEOUT, lb_remote::pin::connect_tokio(&plan, tcp)).await
        {
            Err(_) => return Err("TLS handshake timed out".into()),
            Ok(Err(e)) => return Err(format!("{e:#}")),
            Ok(Ok(s)) => NetIo::Tls(Box::new(s)),
        }
    } else {
        NetIo::Plain(tcp)
    };
    let limit = frame::MAX_FRAME + 64;
    let cfg = WebSocketConfig::default()
        .max_message_size(Some(limit))
        .max_frame_size(Some(limit));
    let mut req = u.full().into_client_request().map_err(|e| e.to_string())?;
    if let Some(t) = token {
        let v = lb_remote::url::bearer(t).map_err(|e| e.to_string())?;
        let v = v.parse().map_err(|_| "bad token".to_string())?;
        req.headers_mut().insert("authorization", v);
    }
    let fut = tokio_tungstenite::client_async_with_config(req, io, Some(cfg));
    match tokio::time::timeout(CONNECT_TIMEOUT, fut).await {
        Err(_) => Err("websocket handshake timed out".into()),
        Ok(Err(tungstenite::Error::Http(resp))) if resp.status() == 401 => {
            Err("http 401: unauthorized (wrong token)".into())
        }
        Ok(Err(tungstenite::Error::Http(resp))) => Err(format!("http {}", resp.status())),
        Ok(Err(e)) => Err(e.to_string()),
        Ok(Ok((ws, _))) => Ok(Transport::Ws(Box::new(ws))),
    }
}

/// `lb connect ssh` servers: the forwarded socket, re-establishing the tunnel (never prompting) when
/// it does not answer.
#[cfg(unix)]
async fn connect_ssh(
    shared: &Shared,
    socket: &std::path::Path,
    spec: &lb_remote::ssh::SshSpec,
) -> Result<Transport, String> {
    let first = match tokio::net::UnixStream::connect(socket).await {
        Ok(s) => return Ok(Transport::Unix(s)),
        Err(e) => format!("{}: {e}", socket.display()),
    };
    // Unit tests never run a real ssh.
    if cfg!(test) && std::env::var_os("LADYBIRD_SSH").is_none() {
        return Err(first);
    }
    if !shared.may_spawn(socket) {
        return Err(first);
    }
    let (spec, sock) = (spec.clone(), socket.to_path_buf());
    tokio::task::spawn_blocking(move || lb_remote::ssh::establish(&spec, &sock, false))
        .await
        .map_err(|e| format!("{first}; ssh: {e}"))?
        .map_err(|e| format!("{first}; ssh: {e:#}"))?;
    tokio::net::UnixStream::connect(socket)
        .await
        .map(Transport::Unix)
        .map_err(|e| format!("{}: {e} (after re-establishing ssh)", socket.display()))
}

#[cfg(not(unix))]
async fn connect_ssh(
    _shared: &Shared,
    _socket: &std::path::Path,
    _spec: &lb_remote::ssh::SshSpec,
) -> Result<Transport, String> {
    Err("ssh servers need Unix sockets".into())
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
            shared
                .wait_for_room(ctx.flow.load(Ordering::Acquire) != 0)
                .await;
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
