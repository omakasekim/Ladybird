//! Blocking client connection: Unix socket (J/B frames) or WebSocket (text/binary frames, ws:// or wss://).
//! No async runtime: a simple command is one connect, one write and one read.

use anyhow::{Context, Result, anyhow, bail};
use lb_proto::frame::{FRAME_BINARY, FRAME_JSON, decode_frame, encode_frame};
use lb_remote::pin;
use lb_remote::url::WsUrl;
use serde_json::{Value, json};
use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
#[cfg(unix)]
type LocalStream = std::os::unix::net::UnixStream;
#[cfg(windows)]
type LocalStream = std::fs::File;
use std::path::Path;
use std::time::{Duration, Instant};
use tungstenite::client::IntoClientRequest;
use tungstenite::error::ProtocolError;
use tungstenite::{Message, WebSocket};

/// Underlying byte stream for WebSocket connections (plain TCP or pinned TLS).
pub enum NetStream {
    Plain(TcpStream),
    Tls(Box<pin::SyncTls>),
}

impl NetStream {
    fn socket(&self) -> &TcpStream {
        match self {
            NetStream::Plain(s) => s,
            NetStream::Tls(s) => &s.sock,
        }
    }
}

impl Read for NetStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            NetStream::Plain(s) => again(|| s.read(buf)),
            NetStream::Tls(s) => again(|| s.read(buf)),
        }
    }
}

/// Reads once more when a signal has cut the last time short. Linux does that to every read with a time limit
/// when a program that was suspended (ctrl+z) goes on, and the connection is as good as before.
fn again(mut read: impl FnMut() -> std::io::Result<usize>) -> std::io::Result<usize> {
    loop {
        match read() {
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            r => return r,
        }
    }
}

impl Write for NetStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            NetStream::Plain(s) => s.write(buf),
            NetStream::Tls(s) => s.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            NetStream::Plain(s) => s.flush(),
            NetStream::Tls(s) => s.flush(),
        }
    }
}

/// One message from the server.
pub enum Incoming {
    Json(Value),
    /// Binary terminal payload (kind, pane, bytes are decoded by the caller with `lb_proto::frame::decode_data`).
    Binary(Vec<u8>),
}

/// A message to the server that nobody waits for ([`Conn::push`]).
pub enum Frame {
    Json(Value),
    Binary(Vec<u8>),
}

/// What [`Conn::next`] finds.
pub enum Next {
    Message(Incoming),
    Nothing,
    /// The server closed the connection.
    Closed,
}

/// Error returned by the server for a request.
#[derive(Debug)]
pub struct ServerError {
    pub code: String,
    pub message: String,
}

impl std::fmt::Display for ServerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}
impl std::error::Error for ServerError {}

impl ServerError {
    /// From the `error` of an answer.
    pub fn from_json(e: &Value) -> ServerError {
        let text = |k: &str, or: &str| e.get(k).and_then(Value::as_str).unwrap_or(or).to_string();
        ServerError {
            code: text("code", "internal"),
            message: text("message", ""),
        }
    }
}

/// Buffered reader for J/B frames on a byte stream.
pub struct FrameReader {
    buf: Vec<u8>,
    start: usize,
}

impl Default for FrameReader {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameReader {
    pub fn new() -> Self {
        FrameReader {
            buf: Vec::with_capacity(64 * 1024),
            start: 0,
        }
    }

    /// Read one frame (type, payload). `Ok(None)` on clean EOF.
    pub fn read<R: Read>(&mut self, r: &mut R) -> Result<Option<(u8, Vec<u8>)>> {
        loop {
            match decode_frame(&self.buf[self.start..]) {
                Ok(Some((kind, payload, used))) => {
                    let out = payload.to_vec();
                    self.start += used;
                    if self.start == self.buf.len() {
                        self.buf.clear();
                        self.start = 0;
                    }
                    return Ok(Some((kind, out)));
                }
                Ok(None) => {}
                Err(e) => bail!("protocol error from server: {e}"),
            }
            if self.start > 0 {
                self.buf.drain(..self.start);
                self.start = 0;
            }
            let len = self.buf.len();
            self.buf.resize(len + 64 * 1024, 0);
            let n = match again(|| r.read(&mut self.buf[len..])) {
                Ok(n) => n,
                Err(e) => {
                    self.buf.truncate(len);
                    return Err(e.into());
                }
            };
            self.buf.truncate(len + n);
            if n == 0 {
                if self.buf.is_empty() {
                    return Ok(None);
                }
                bail!("server closed the connection mid-frame");
            }
        }
    }
}

pub enum Transport {
    Unix {
        stream: LocalStream,
        reader: FrameReader,
    },
    Ws(Box<WebSocket<NetStream>>),
}

pub struct Conn {
    pub transport: Transport,
    next_id: u64,
    /// Messages that arrived while waiting for a response (events, binary).
    pending: std::collections::VecDeque<Incoming>,
    /// Frames for a Unix socket that did not take them yet ([`Conn::flush`]).
    unsent: Vec<u8>,
    /// The server is on another computer, or behind a tunnel to one.
    pub far: bool,
}

impl Conn {
    pub fn unix(path: &Path) -> std::io::Result<Conn> {
        #[cfg(unix)]
        let stream = LocalStream::connect(path)?;
        #[cfg(windows)]
        let stream = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)?;
        Ok(Conn::from_transport(
            Transport::Unix {
                stream,
                reader: FrameReader::new(),
            },
            false,
        ))
    }

    /// The same for a socket that is a tunnel to another computer.
    pub fn tunnel(path: &Path) -> std::io::Result<Conn> {
        Conn::unix(path).map(|c| Conn { far: true, ..c })
    }

    /// A connected Unix stream (`lb ssh`: one end of a socketpair pumped over an SSH channel).
    #[cfg(unix)]
    pub fn from_unix_stream(stream: std::os::unix::net::UnixStream) -> Conn {
        let reader = FrameReader::new();
        Conn::from_transport(Transport::Unix { stream, reader }, true)
    }

    /// Connect to a `ws://` or `wss://` endpoint (path `/ws` added when missing).
    ///
    /// Checks the clear-text token policy before touching the network. For `wss://`, verifies the
    /// server certificate against `fingerprint` (if given) or `$home/known_servers.json` (trust on
    /// first use).
    /// `url` is `ws://` or `wss://host[:port][/path]`. wss pins the certificate (trust on first use).
    pub fn websocket(
        url: &str,
        token: Option<&str>,
        home: &Path,
        fingerprint: Option<&str>,
    ) -> Result<Conn> {
        let u = WsUrl::parse(url, lb_proto::DEFAULT_PORT)?;
        u.check_token_policy(token.is_some())?;
        let hostport = u.host_port();
        let stream = if u.tls {
            let plan = pin::plan(home, &u.host, &hostport, fingerprint)?;
            let prev = pin::KnownServers::load(home)?
                .get(&hostport)
                .map(|k| k.fingerprint.clone());
            let tcp = tcp_connect(&hostport)?;
            // Bound the handshake; normal reads block (attach sets its own timeouts).
            tcp.set_read_timeout(Some(CONNECT_TIMEOUT)).ok();
            let tls = pin::connect_sync(&plan, tcp)?;
            tls.sock.set_read_timeout(None).ok();
            if let Some(fp) = plan.verifier.seen()
                && prev.as_deref() != Some(fp.as_str())
            {
                eprintln!("lb: pinned certificate for {hostport} {fp}");
            }
            NetStream::Tls(Box::new(tls))
        } else {
            NetStream::Plain(tcp_connect(&hostport)?)
        };
        let mut req = u.full().into_client_request()?;
        if let Some(t) = token {
            let v = lb_remote::url::bearer(t)?;
            req.headers_mut().insert("authorization", v.parse()?);
        }
        let asked = Instant::now();
        let (ws, _resp) = tungstenite::client(req, stream).map_err(|e| match e {
            tungstenite::HandshakeError::Failure(tungstenite::Error::Http(r))
                if r.status() == 401 =>
            {
                anyhow!("unauthorized: wrong or missing token (use --token or LADYBIRD_TOKEN)")
            }
            tungstenite::HandshakeError::Failure(tungstenite::Error::Http(r))
                if r.status() == 403 && !u.tls =>
            {
                anyhow!("the server refused a token over plain ws:// (it has TLS on): use wss://")
            }
            // Nobody has answered: a tunnel takes a connection before it knows whether there is
            // anybody at its other end. Later there may be (`connect::way_back`).
            tungstenite::HandshakeError::Failure(
                e @ (tungstenite::Error::Io(_)
                | tungstenite::Error::Protocol(ProtocolError::HandshakeIncomplete)),
            ) => {
                let text = format!("websocket handshake failed: {e}");
                std::io::Error::new(ErrorKind::ConnectionAborted, text).into()
            }
            other => anyhow!("websocket handshake failed: {other}"),
        })?;
        // An address of this computer may be the end of a tunnel (`ssh -L`): it takes longer then.
        let peer = ws.get_ref().socket().peer_addr();
        let here = peer.is_ok_and(|a| a.ip().is_loopback());
        let far = !here || asked.elapsed() > AT_ONCE;
        Ok(Conn::from_transport(Transport::Ws(Box::new(ws)), far))
    }

    fn from_transport(transport: Transport, far: bool) -> Conn {
        Conn {
            transport,
            next_id: 1,
            pending: Default::default(),
            unsent: Vec::new(),
            far,
        }
    }

    pub fn next_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn send_json(&mut self, v: &Value) -> Result<()> {
        let bytes = serde_json::to_vec(v)?;
        match &mut self.transport {
            Transport::Unix { stream, .. } => {
                let mut out = Vec::with_capacity(bytes.len() + 5);
                encode_frame(FRAME_JSON, &bytes, &mut out);
                stream.write_all(&out).map_err(lost)?;
            }
            Transport::Ws(ws) => {
                let text = String::from_utf8(bytes)?;
                ws.send(Message::text(text)).map_err(lost)?;
            }
        }
        Ok(())
    }

    /// Blocking read of the next server message. `Ok(None)` when the server closed the connection.
    pub fn recv(&mut self) -> Result<Option<Incoming>> {
        if let Some(m) = self.pending.pop_front() {
            return Ok(Some(m));
        }
        self.recv_raw()
    }

    fn recv_raw(&mut self) -> Result<Option<Incoming>> {
        match &mut self.transport {
            Transport::Unix { stream, reader } => match reader.read(stream)? {
                None => Ok(None),
                Some((FRAME_JSON, payload)) => Ok(Some(Incoming::Json(
                    serde_json::from_slice(&payload).context("server sent invalid JSON")?,
                ))),
                Some((_, payload)) => Ok(Some(Incoming::Binary(payload))),
            },
            Transport::Ws(ws) => loop {
                match ws.read() {
                    Ok(Message::Text(t)) => {
                        return Ok(Some(Incoming::Json(
                            serde_json::from_str(t.as_str()).context("server sent invalid JSON")?,
                        )));
                    }
                    Ok(Message::Binary(b)) => return Ok(Some(Incoming::Binary(b.to_vec()))),
                    Ok(Message::Close(_)) => return Ok(None),
                    Ok(_) => continue,
                    Err(
                        tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed,
                    ) => {
                        return Ok(None);
                    }
                    Err(e) => return Err(e.into()),
                }
            },
        }
    }

    /// Send a request and wait for its response. Events and binary frames that arrive in the meantime
    /// are queued for `recv`. A method the server does not know is explained by its version when it
    /// is another one: the usual cause is a server that was started before an upgrade.
    pub fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        let mut r = self.request(method, params);
        if let Err(e) = &mut r
            && let Some(e) = e.downcast_mut::<ServerError>()
            && e.code == "not_found"
            && e.message.starts_with("unknown method")
            && let Ok(info) = self.request("server.info", json!({}))
            && let Some(v) = info["version"].as_str()
            && v != lb_proto::VERSION
        {
            e.message = format!(
                "{} (the running server is Ladybird {v}, this lb is {}). {}",
                e.message,
                lb_proto::VERSION,
                if lb_common::version::newer(lb_proto::VERSION, v) {
                    crate::restart::how_to_upgrade(&info)
                } else {
                    "Use the lb that came with that server"
                }
            );
        }
        r
    }

    /// The server's version, from `server.info`.
    pub fn server_version(&mut self) -> Option<String> {
        let info = self.request("server.info", json!({})).ok()?;
        info.get("version")?.as_str().map(String::from)
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id();
        self.send_json(&json!({ "id": id, "method": method, "params": params }))?;
        loop {
            let msg = self
                .recv_raw()?
                .ok_or_else(|| anyhow!("server closed the connection before answering {method}"))?;
            if let Incoming::Json(v) = &msg
                && v.get("id").and_then(Value::as_u64) == Some(id)
            {
                if let Some(err) = v.get("error").filter(|e| !e.is_null()) {
                    return Err(ServerError::from_json(err).into());
                }
                return Ok(v.get("result").cloned().unwrap_or(Value::Null));
            }
            self.pending.push_back(msg);
        }
    }

    /// [`recv`](Self::recv) gives up after this time. A named pipe (Windows) knows no such thing and
    /// goes on waiting.
    pub fn set_read_timeout(&mut self, d: Option<Duration>) -> std::io::Result<()> {
        match &mut self.transport {
            #[cfg(unix)]
            Transport::Unix { stream, .. } => stream.set_read_timeout(d),
            #[cfg(windows)]
            Transport::Unix { .. } => {
                let _ = d;
                Ok(())
            }
            Transport::Ws(ws) => ws.get_ref().socket().set_read_timeout(d),
        }
    }

    /// From now on [`push`](Self::push), [`flush`](Self::flush) and [`next`](Self::next) do what goes
    /// without waiting, for a thread that both reads and writes.
    #[cfg(unix)]
    pub fn do_not_wait(&mut self) -> std::io::Result<()> {
        match &mut self.transport {
            Transport::Unix { stream, .. } => stream.set_nonblocking(true),
            Transport::Ws(ws) => ws.get_ref().socket().set_nonblocking(true),
        }
    }

    /// Without `poll(2)` reading waits for a few milliseconds instead. Not for a named pipe, which
    /// is a file here and has no such thing.
    #[cfg(windows)]
    pub fn do_not_wait(&mut self) -> std::io::Result<()> {
        match &mut self.transport {
            Transport::Unix { .. } => Err(std::io::ErrorKind::Unsupported.into()),
            Transport::Ws(ws) => {
                let socket = ws.get_ref().socket();
                socket.set_read_timeout(Some(Duration::from_millis(8)))
            }
        }
    }

    #[cfg(unix)]
    pub fn fd(&self) -> std::os::fd::BorrowedFd<'_> {
        use std::os::fd::AsFd;
        match &self.transport {
            Transport::Unix { stream, .. } => stream.as_fd(),
            Transport::Ws(ws) => ws.get_ref().socket().as_fd(),
        }
    }

    /// Put a frame behind those that are still to be sent.
    pub fn push(&mut self, frame: Frame) -> Result<()> {
        match &mut self.transport {
            Transport::Unix { .. } => match frame {
                Frame::Json(v) => {
                    encode_frame(FRAME_JSON, &serde_json::to_vec(&v)?, &mut self.unsent)
                }
                Frame::Binary(b) => encode_frame(FRAME_BINARY, &b, &mut self.unsent),
            },
            Transport::Ws(ws) => {
                let message = match frame {
                    Frame::Json(v) => Message::text(v.to_string()),
                    Frame::Binary(b) => Message::binary(b),
                };
                // What the socket does not take, it keeps.
                match ws.write(message) {
                    Err(e) if !blocked_ws(&e) => return Err(lost(e)),
                    _ => {}
                }
            }
        }
        Ok(())
    }

    /// Send what there is to send. False when the socket does not take all of it yet.
    pub fn flush(&mut self) -> Result<bool> {
        match &mut self.transport {
            Transport::Unix { stream, .. } => {
                let mut sent = 0;
                while sent < self.unsent.len() {
                    match stream.write(&self.unsent[sent..]) {
                        Ok(0) => return Err(lost("it takes nothing any more")),
                        Ok(n) => sent += n,
                        Err(e) if e.kind() == ErrorKind::Interrupted => {}
                        Err(e) if blocked(&e) => break,
                        Err(e) => return Err(lost(e)),
                    }
                }
                self.unsent.drain(..sent);
                Ok(self.unsent.is_empty())
            }
            Transport::Ws(ws) => match ws.flush() {
                Ok(()) => Ok(true),
                Err(e) if blocked_ws(&e) => Ok(false),
                Err(e) => Err(lost(e)),
            },
        }
    }

    /// The next message that is here.
    pub fn next(&mut self) -> Result<Next> {
        match self.recv() {
            Ok(Some(m)) => Ok(Next::Message(m)),
            Ok(None) => Ok(Next::Closed),
            Err(e) => {
                let nothing = match e.downcast_ref::<tungstenite::Error>() {
                    Some(ws) => blocked_ws(ws),
                    None => e.downcast_ref().is_some_and(blocked),
                };
                if nothing { Ok(Next::Nothing) } else { Err(e) }
            }
        }
    }

    /// The client goes. A WebSocket says so.
    pub fn goodbye(&mut self) {
        if let Transport::Ws(ws) = &mut self.transport {
            let _ = ws.close(None);
        }
    }
}

fn blocked(e: &std::io::Error) -> bool {
    matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
}

fn blocked_ws(e: &tungstenite::Error) -> bool {
    matches!(e, tungstenite::Error::Io(e) if blocked(e))
}

/// A failed write to the server. Text only: an `io::Error` in the chain with `BrokenPipe` means
/// "stdout was closed, fine" to `main`, and a server that died is not fine.
fn lost(e: impl std::fmt::Display) -> anyhow::Error {
    anyhow!("lost the connection to the server: {e}")
}

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// An answer of this computer does not take longer.
const AT_ONCE: Duration = Duration::from_millis(10);

/// TCP connect with a timeout per resolved address.
fn tcp_connect(hostport: &str) -> Result<TcpStream> {
    use std::net::ToSocketAddrs;
    let mut last = None;
    for addr in hostport
        .to_socket_addrs()
        .with_context(|| format!("resolving {hostport}"))?
    {
        match TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
            Ok(s) => {
                s.set_nodelay(true).ok();
                return Ok(s);
            }
            Err(e) => last = Some(e),
        }
    }
    match last {
        Some(e) => Err(e).with_context(|| format!("connecting to {hostport}")),
        None => bail!("{hostport} resolved to no addresses"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_reader_splits_and_joins() {
        let mut wire = Vec::new();
        encode_frame(FRAME_JSON, br#"{"a":1}"#, &mut wire);
        encode_frame(FRAME_BINARY, &[1, 2, 0, 0, 0, b'x'], &mut wire);
        // Feed one byte at a time.
        struct Trickle(Vec<u8>, usize);
        impl Read for Trickle {
            fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
                if self.1 >= self.0.len() {
                    return Ok(0);
                }
                b[0] = self.0[self.1];
                self.1 += 1;
                Ok(1)
            }
        }
        let mut r = Trickle(wire, 0);
        let mut fr = FrameReader::new();
        let (k, p) = fr.read(&mut r).unwrap().unwrap();
        assert_eq!((k, p.as_slice()), (FRAME_JSON, &br#"{"a":1}"#[..]));
        let (k, p) = fr.read(&mut r).unwrap().unwrap();
        assert_eq!(
            (k, p.as_slice()),
            (FRAME_BINARY, &[1, 2, 0, 0, 0, b'x'][..])
        );
        assert!(fr.read(&mut r).unwrap().is_none());
    }

    /// A signal in the middle of a wait is not the end of the connection.
    #[test]
    fn an_interrupted_read_goes_on() {
        struct Signals(Vec<u8>, bool);
        impl Read for Signals {
            fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
                self.1 = !self.1;
                if self.1 {
                    return Err(ErrorKind::Interrupted.into());
                }
                let n = self.0.len().min(3);
                b[..n].copy_from_slice(&self.0[..n]);
                self.0.drain(..n);
                Ok(n)
            }
        }
        let mut wire = Vec::new();
        encode_frame(FRAME_JSON, br#"{"a":1}"#, &mut wire);
        let (mut r, mut fr) = (Signals(wire, false), FrameReader::new());
        let (_, p) = fr.read(&mut r).unwrap().unwrap();
        assert_eq!(p, br#"{"a":1}"#);
        assert!(fr.read(&mut r).unwrap().is_none(), "the real end");
    }

    #[test]
    fn rejects_bad_frame_type() {
        let mut r: &[u8] = b"Xaaaaaaaa";
        assert!(FrameReader::new().read(&mut r).is_err());
    }

    #[test]
    fn token_policy_fails_before_connect() {
        let err = Conn::websocket(
            "ws://10.255.255.1:7711",
            Some("secret"),
            Path::new("/tmp"),
            None,
        )
        .err()
        .unwrap();
        assert!(
            err.to_string()
                .contains("refusing to send the token in clear text"),
            "{err}"
        );
    }
}
