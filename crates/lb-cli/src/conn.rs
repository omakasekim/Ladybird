//! Blocking client connection: Unix socket (J/B frames) or WebSocket (text/binary frames).
//! No async runtime: a simple command is one connect, one write and one read.

use anyhow::{Context, Result, anyhow, bail};
use lb_proto::frame::{FRAME_BINARY, FRAME_JSON, decode_frame, encode_frame};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;
use tungstenite::{Message, WebSocket};

/// One message from the server.
pub enum Incoming {
    Json(Value),
    /// Binary terminal payload (kind, pane, bytes are decoded by the caller with `lb_proto::frame::decode_data`).
    Binary(Vec<u8>),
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
            let n = match r.read(&mut self.buf[len..]) {
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => 0,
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
        stream: UnixStream,
        reader: FrameReader,
    },
    Ws(Box<WebSocket<TcpStream>>),
}

pub struct Conn {
    pub transport: Transport,
    next_id: u64,
    /// Messages that arrived while waiting for a response (events, binary).
    pending: std::collections::VecDeque<Incoming>,
}

impl Conn {
    pub fn unix(path: &Path) -> std::io::Result<Conn> {
        let stream = UnixStream::connect(path)?;
        Ok(Conn::from_transport(Transport::Unix {
            stream,
            reader: FrameReader::new(),
        }))
    }

    /// `url` is `ws://host:port` (path `/ws` added when missing).
    pub fn websocket(url: &str, token: Option<&str>) -> Result<Conn> {
        if url.starts_with("wss://") {
            bail!(
                "wss:// is not supported by lb; tunnel the port (ssh -L, Tailscale) and use ws://"
            );
        }
        let rest = url
            .strip_prefix("ws://")
            .or_else(|| url.strip_prefix("http://"))
            .ok_or_else(|| anyhow!("--server must look like ws://host:port"))?;
        let (hostport, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/ws"),
        };
        let path = if path == "/" { "/ws" } else { path };
        let hostport = if hostport.contains(':') {
            hostport.to_string()
        } else {
            format!("{hostport}:{}", lb_proto::DEFAULT_PORT)
        };
        let mut full = format!("ws://{hostport}{path}");
        if let Some(t) = token {
            full.push(if full.contains('?') { '&' } else { '?' });
            full.push_str("token=");
            full.push_str(&percent_encode(t));
        }
        let tcp =
            TcpStream::connect(&hostport).with_context(|| format!("connecting to {hostport}"))?;
        tcp.set_nodelay(true).ok();
        let (ws, _resp) = tungstenite::client(full.as_str(), tcp).map_err(|e| match e {
            tungstenite::HandshakeError::Failure(tungstenite::Error::Http(r))
                if r.status() == 401 =>
            {
                anyhow!("unauthorized: wrong or missing token (use --token or LADYBIRD_TOKEN)")
            }
            other => anyhow!("websocket handshake failed: {other}"),
        })?;
        Ok(Conn::from_transport(Transport::Ws(Box::new(ws))))
    }

    fn from_transport(transport: Transport) -> Conn {
        Conn {
            transport,
            next_id: 1,
            pending: Default::default(),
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
                stream.write_all(&out)?;
            }
            Transport::Ws(ws) => {
                let text = String::from_utf8(bytes)?;
                ws.send(Message::text(text))?;
            }
        }
        Ok(())
    }

    pub fn send_binary(&mut self, payload: &[u8]) -> Result<()> {
        match &mut self.transport {
            Transport::Unix { stream, .. } => {
                let mut out = Vec::with_capacity(payload.len() + 5);
                encode_frame(FRAME_BINARY, payload, &mut out);
                stream.write_all(&out)?;
            }
            Transport::Ws(ws) => ws.send(Message::binary(payload.to_vec()))?,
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
    /// are queued for `recv`.
    pub fn call(&mut self, method: &str, params: Value) -> Result<Value> {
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
                    return Err(ServerError {
                        code: err
                            .get("code")
                            .and_then(Value::as_str)
                            .unwrap_or("internal")
                            .to_string(),
                        message: err
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                    }
                    .into());
                }
                return Ok(v.get("result").cloned().unwrap_or(Value::Null));
            }
            self.pending.push_back(msg);
        }
    }

    /// Set a read timeout (WebSocket attach polls; Unix uses threads instead).
    pub fn set_read_timeout(&mut self, d: Option<Duration>) -> std::io::Result<()> {
        match &mut self.transport {
            Transport::Unix { stream, .. } => stream.set_read_timeout(d),
            Transport::Ws(ws) => ws.get_mut().set_read_timeout(d),
        }
    }
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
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

    #[test]
    fn rejects_bad_frame_type() {
        let mut r: &[u8] = b"Xaaaaaaaa";
        assert!(FrameReader::new().read(&mut r).is_err());
    }

    #[test]
    fn percent() {
        assert_eq!(percent_encode("a b/+"), "a%20b%2F%2B");
    }
}
