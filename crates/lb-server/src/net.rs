//! Transports: Unix socket (J/B frames, no token) and TCP HTTP + WebSocket (token).

use crate::api;
use crate::conn::{ConnQueue, Out};
use crate::server::Server;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use futures_util::{SinkExt, StreamExt};
use lb_proto::frame::{self, FRAME_BINARY, FRAME_JSON, KIND_INPUT, KIND_OUTPUT, KIND_SNAPSHOT};
use lb_proto::{ErrorCode, Request, RpcError};
use serde_json::json;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UnixListener, UnixStream};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};

const READ_CHUNK: usize = 64 * 1024;

// ---------- shared ----------

fn output_json(pane: u32, data: &[u8]) -> String {
    json!({ "event": "pane.output", "data": { "pane": format!("p{pane}"), "data_b64": B64.encode(data) } }).to_string()
}

fn resync_json(pane: u32, data: &[u8]) -> String {
    json!({ "event": "pane.resync", "data": { "pane": format!("p{pane}"), "snapshot_b64": B64.encode(data) } })
        .to_string()
}

/// Pop the queued `Data` items of the same pane that directly follow (output coalescing).
fn merge_into(items: &mut VecDeque<Out>, pane: u32, out: &mut Vec<u8>) {
    while let Some(Out::Data(p, _)) = items.front() {
        if *p != pane {
            break;
        }
        if let Some(Out::Data(_, b)) = items.pop_front() {
            out.extend_from_slice(&b);
        }
    }
}

/// A pane's queue overflowed: queue a fresh snapshot, atomically with respect to new output.
fn resync(srv: &Server, conn: &Arc<ConnQueue>, pane: u32) {
    match srv.pane_rt(pane) {
        Some(rt) => rt.resync(conn),
        None => conn.finish_resync(pane, None),
    }
}

#[derive(serde::Deserialize)]
struct Peek<'a> {
    id: u64,
    #[serde(borrow)]
    method: std::borrow::Cow<'a, str>,
    #[serde(borrow, default)]
    params: Option<&'a serde_json::value::RawValue>,
}

#[derive(serde::Deserialize)]
struct InputB64<'a> {
    #[serde(borrow)]
    target: std::borrow::Cow<'a, str>,
    #[serde(borrow)]
    data_b64: &'a str,
}

/// Run the resyncs that are due; returns when the next deferred one is.
fn run_resyncs(srv: &Server, conn: &Arc<ConnQueue>, pending: &[u32]) -> Option<Duration> {
    let mut next: Option<Duration> = None;
    for &pane in pending {
        match conn.resync_due(pane) {
            None => resync(srv, conn, pane),
            Some(d) => next = Some(next.map_or(d, |n| n.min(d))),
        }
    }
    next
}

async fn handle_text(srv: &Arc<Server>, conn: &Arc<ConnQueue>, bytes: &[u8]) {
    // Fast path for big pastes: borrow the base64 from the frame and stream it to the PTY,
    // never building a JSON string or a whole decoded copy.
    if let Ok(peek) = serde_json::from_slice::<Peek>(bytes)
        && peek.method == "pane.input"
        && let Some(raw) = peek.params
        && let Ok(inp) = serde_json::from_str::<InputB64>(raw.get())
    {
        let r = api::input_b64(srv, &inp.target, inp.data_b64).await;
        api::respond(conn, peek.id, r);
        return;
    }
    match serde_json::from_slice::<Request>(bytes) {
        Ok(req) => api::handle(srv, conn, req).await,
        Err(e) => {
            let err = RpcError {
                code: ErrorCode::BadRequest,
                message: format!("bad request: {e}"),
            };
            conn.push_json(json!({ "id": 0, "error": err }).to_string().into());
        }
    }
}

async fn handle_binary(srv: &Arc<Server>, conn: &Arc<ConnQueue>, payload: &[u8]) {
    conn.binary.store(true, Ordering::Relaxed);
    if let Some((KIND_INPUT, pane, data)) = frame::decode_data(payload)
        && let Some(rt) = srv.pane_rt(pane)
    {
        rt.inner.lock().tracker.on_input(std::time::Instant::now());
        rt.write_input(data).await;
    }
}

// ---------- Unix socket ----------

pub async fn unix_accept(srv: Arc<Server>, listener: UnixListener) {
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                let srv = srv.clone();
                tokio::spawn(async move { unix_conn(srv, stream).await });
            }
            Err(e) => {
                crate::log(&format!("unix accept: {e}"));
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

async fn unix_conn(srv: Arc<Server>, stream: UnixStream) {
    let conn = srv.new_conn();
    let (mut rd, wr) = stream.into_split();
    let writer = tokio::spawn(unix_writer(srv.clone(), conn.clone(), wr));
    let mut buf: Vec<u8> = Vec::with_capacity(READ_CHUNK);
    'outer: loop {
        // Reserve exactly what a large frame needs (one allocation), else a read chunk.
        let want = if buf.len() >= 5 {
            let len = u32::from_le_bytes([buf[1], buf[2], buf[3], buf[4]]) as usize;
            (5 + len.min(frame::MAX_FRAME))
                .saturating_sub(buf.len())
                .max(READ_CHUNK)
        } else {
            READ_CHUNK
        };
        if buf.capacity() - buf.len() < want {
            buf.reserve(want);
        }
        match rd.read_buf(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let mut off = 0;
        loop {
            match frame::decode_frame(&buf[off..]) {
                Ok(Some((kind, payload, used))) => {
                    let start = off + 5;
                    let end = start + payload.len();
                    off += used;
                    match kind {
                        FRAME_JSON => handle_text(&srv, &conn, &buf[start..end]).await,
                        FRAME_BINARY => handle_binary(&srv, &conn, &buf[start..end]).await,
                        _ => break 'outer,
                    }
                }
                Ok(None) => break,
                Err(_) => break 'outer,
            }
        }
        buf.drain(..off);
        if buf.capacity() > 4 * READ_CHUNK && buf.len() < READ_CHUNK {
            buf.shrink_to(READ_CHUNK);
        }
    }
    srv.drop_conn(&conn);
    let _ = writer.await;
}

async fn unix_writer(
    srv: Arc<Server>,
    conn: Arc<ConnQueue>,
    mut wr: tokio::net::unix::OwnedWriteHalf,
) {
    let mut items = VecDeque::new();
    let mut buf: Vec<u8> = Vec::with_capacity(READ_CHUNK);
    let mut next_resync: Option<Duration> = None;
    'outer: loop {
        let pending = conn.take(&mut items);
        if items.is_empty() && (pending.is_empty() || next_resync.is_some()) {
            if conn.is_closed() {
                break;
            }
            conn.wait(next_resync.take()).await;
            continue;
        }
        let binary = conn.binary.load(Ordering::Relaxed);
        while let Some(o) = items.pop_front() {
            match o {
                Out::Json(s) => frame::encode_frame(FRAME_JSON, s.as_bytes(), &mut buf),
                Out::Data(pane, b) => {
                    if binary {
                        let start = buf.len();
                        buf.extend_from_slice(&[FRAME_BINARY, 0, 0, 0, 0, KIND_OUTPUT]);
                        buf.extend_from_slice(&pane.to_le_bytes());
                        buf.extend_from_slice(&b);
                        merge_into(&mut items, pane, &mut buf);
                        let len = (buf.len() - start - 5) as u32;
                        buf[start + 1..start + 5].copy_from_slice(&len.to_le_bytes());
                    } else {
                        let mut data = b.to_vec();
                        merge_into(&mut items, pane, &mut data);
                        frame::encode_frame(
                            FRAME_JSON,
                            output_json(pane, &data).as_bytes(),
                            &mut buf,
                        );
                    }
                }
                Out::Snapshot(pane, s) => {
                    if binary {
                        // Snapshots can be megabytes: write them straight from their buffer.
                        let len = (s.len() + 5) as u32;
                        buf.push(FRAME_BINARY);
                        buf.extend_from_slice(&len.to_le_bytes());
                        buf.push(KIND_SNAPSHOT);
                        buf.extend_from_slice(&pane.to_le_bytes());
                        if wr.write_all(&buf).await.is_err() || wr.write_all(&s).await.is_err() {
                            break 'outer;
                        }
                        buf.clear();
                    } else {
                        frame::encode_frame(FRAME_JSON, resync_json(pane, &s).as_bytes(), &mut buf);
                    }
                }
            }
        }
        if wr.write_all(&buf).await.is_err() {
            break;
        }
        buf.clear();
        if buf.capacity() > 1 << 20 {
            buf.shrink_to(READ_CHUNK);
        }
        next_resync = run_resyncs(&srv, &conn, &pending);
    }
    conn.close();
}

// ---------- TCP: HTTP + WebSocket ----------

pub async fn tcp_accept(srv: Arc<Server>, listener: TcpListener) {
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                let _ = stream.set_nodelay(true);
                let srv = srv.clone();
                tokio::spawn(async move { tcp_conn(srv, stream).await });
            }
            Err(e) => {
                crate::log(&format!("tcp accept: {e}"));
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

struct Head {
    path: String,
    query: String,
    headers: Vec<(String, String)>,
    rest: Vec<u8>,
}

impl Head {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

async fn read_head(stream: &mut TcpStream) -> Option<Head> {
    let mut buf = Vec::with_capacity(2048);
    let end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if buf.len() > 16 * 1024 {
            return None;
        }
        let mut tmp = [0u8; 2048];
        let n = stream.read(&mut tmp).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
    };
    let text = std::str::from_utf8(&buf[..end]).ok()?;
    let mut lines = text.split("\r\n");
    let mut first = lines.next()?.split(' ');
    if first.next()? != "GET" {
        return None;
    }
    let target = first.next()?;
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let headers = lines
        .filter_map(|l| {
            l.split_once(':')
                .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        })
        .collect();
    Some(Head {
        path: path.to_string(),
        query: query.to_string(),
        headers,
        rest: buf[end + 4..].to_vec(),
    })
}

fn query_param<'a>(q: &'a str, key: &str) -> Option<&'a str> {
    q.split('&')
        .filter_map(|kv| kv.split_once('='))
        .find(|(k, _)| *k == key)
        .map(|(_, v)| v)
}

/// Constant-time comparison.
pub fn token_ok(given: &str, want: &str) -> bool {
    let (a, b) = (given.as_bytes(), want.as_bytes());
    if a.len() != b.len() || b.is_empty() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

async fn reply(stream: &mut TcpStream, status: &str, ctype: &str, body: &str) {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes()).await;
    let _ = stream.shutdown().await;
}

async fn tcp_conn(srv: Arc<Server>, mut stream: TcpStream) {
    let Ok(Some(head)) =
        tokio::time::timeout(Duration::from_secs(10), read_head(&mut stream)).await
    else {
        reply(
            &mut stream,
            "400 Bad Request",
            "text/plain",
            "bad request\n",
        )
        .await;
        return;
    };
    match head.path.as_str() {
        "/health" => {
            let body = json!({ "ok": true, "version": lb_proto::VERSION }).to_string();
            reply(&mut stream, "200 OK", "application/json", &body).await;
        }
        "/ws" => {
            let bearer = head
                .header("authorization")
                .and_then(|v| v.strip_prefix("Bearer "));
            let token = query_param(&head.query, "token").or(bearer).unwrap_or("");
            if !token_ok(token, &srv.token) {
                reply(
                    &mut stream,
                    "401 Unauthorized",
                    "application/json",
                    r#"{"error":"unauthorized"}"#,
                )
                .await;
                return;
            }
            let upgrade = head
                .header("upgrade")
                .is_some_and(|v| v.eq_ignore_ascii_case("websocket"));
            let Some(key) = head.header("sec-websocket-key").filter(|_| upgrade) else {
                reply(
                    &mut stream,
                    "400 Bad Request",
                    "text/plain",
                    "websocket upgrade required\n",
                )
                .await;
                return;
            };
            let accept =
                tokio_tungstenite::tungstenite::handshake::derive_accept_key(key.as_bytes());
            let resp = format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
            );
            if stream.write_all(resp.as_bytes()).await.is_err() {
                return;
            }
            let mut cfg = WebSocketConfig::default();
            cfg.max_message_size = Some(frame::MAX_FRAME + 1024);
            cfg.max_frame_size = Some(frame::MAX_FRAME + 1024);
            let ws =
                WebSocketStream::from_partially_read(stream, head.rest, Role::Server, Some(cfg))
                    .await;
            ws_conn(srv, ws).await;
        }
        _ => reply(&mut stream, "404 Not Found", "text/plain", "not found\n").await,
    }
}

fn ws_message(o: Out, items: &mut VecDeque<Out>, binary: bool) -> Message {
    match o {
        Out::Json(s) => Message::text(s.as_ref()),
        Out::Data(pane, b) => {
            if binary {
                let mut payload = Vec::with_capacity(b.len() + 5);
                payload.push(KIND_OUTPUT);
                payload.extend_from_slice(&pane.to_le_bytes());
                payload.extend_from_slice(&b);
                merge_into(items, pane, &mut payload);
                Message::binary(payload)
            } else {
                let mut data = b.to_vec();
                merge_into(items, pane, &mut data);
                Message::text(output_json(pane, &data))
            }
        }
        Out::Snapshot(pane, s) => {
            if binary {
                let mut payload = Vec::with_capacity(s.len() + 5);
                frame::encode_data(KIND_SNAPSHOT, pane, &s, &mut payload);
                Message::binary(payload)
            } else {
                Message::text(resync_json(pane, &s))
            }
        }
    }
}

async fn ws_conn(srv: Arc<Server>, ws: WebSocketStream<TcpStream>) {
    let conn = srv.new_conn();
    let (mut sink, mut stream) = ws.split();
    let writer = {
        let srv = srv.clone();
        let conn = conn.clone();
        tokio::spawn(async move {
            let mut items = VecDeque::new();
            let mut next_resync: Option<Duration> = None;
            'outer: loop {
                let pending = conn.take(&mut items);
                if items.is_empty() && (pending.is_empty() || next_resync.is_some()) {
                    if conn.is_closed() {
                        break;
                    }
                    conn.wait(next_resync.take()).await;
                    continue;
                }
                let binary = conn.binary.load(Ordering::Relaxed);
                while let Some(o) = items.pop_front() {
                    let msg = ws_message(o, &mut items, binary);
                    if sink.feed(msg).await.is_err() {
                        break 'outer;
                    }
                }
                if sink.flush().await.is_err() {
                    break;
                }
                next_resync = run_resyncs(&srv, &conn, &pending);
            }
            conn.close();
            let _ = sink.close().await;
        })
    };
    while let Some(msg) = stream.next().await {
        match msg {
            Ok(Message::Text(t)) => handle_text(&srv, &conn, t.as_bytes()).await,
            Ok(Message::Binary(b)) => handle_binary(&srv, &conn, &b).await,
            Ok(Message::Close(_)) | Err(_) => break,
            Ok(_) => {}
        }
    }
    srv.drop_conn(&conn);
    let _ = writer.await;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tokens() {
        assert!(token_ok("abc", "abc"));
        assert!(!token_ok("abd", "abc"));
        assert!(!token_ok("", ""));
        assert!(!token_ok("ab", "abc"));
        assert_eq!(query_param("a=1&token=xyz", "token"), Some("xyz"));
    }
}
