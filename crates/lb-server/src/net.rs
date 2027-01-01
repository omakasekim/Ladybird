//! Transports: Unix socket (J/B frames, no token) and TCP HTTP + WebSocket (token), optionally TLS.
//!
//! With TLS on, the TCP port takes both: a connection whose first byte is a TLS record (0x16) gets a
//! TLS handshake, anything else is plain HTTP, which then only serves `/health` to non-loopback peers
//! (so a token is never accepted in clear text from the network).

use crate::api;
#[cfg(unix)]
use crate::conn::Open;
use crate::conn::{ConnQueue, Out, Packed};
#[cfg(unix)]
use crate::handover::doc::{Blobs, ConnPart};
use crate::handover::gate::{Pass, Task};
use crate::server::Server;
use crate::tcpfwd::TcpMux;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use bytes::{Buf, Bytes};
use futures_util::{SinkExt, StreamExt};
use lb_proto::frame::{
    self, FRAME_BINARY, FRAME_JSON, KIND_ACK, KIND_INPUT, KIND_OUTPUT, KIND_SNAPSHOT,
    KIND_SNAPSHOT_Z, KIND_TCP,
};
use lb_proto::{ErrorCode, Request, RpcError};
use serde_json::json;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
#[cfg(unix)]
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc;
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

/// Have the snapshots made that are due, on threads that may wait for a pane and take their time:
/// the writer goes on with other panes. Returns when to look again.
fn start_resyncs(srv: &Arc<Server>, conn: &Arc<ConnQueue>) -> Option<Duration> {
    let (due, next) = conn.due_resyncs();
    for pane in due {
        let (srv, conn) = (srv.clone(), conn.clone());
        let pass = srv.gate.join("a snapshot");
        tokio::task::spawn_blocking(move || {
            let _pass = pass;
            match srv.pane_rt(pane) {
                Some(rt) => rt.resync(&conn),
                None => conn.finish_resync(pane, None, false),
            }
        });
    }
    next
}

async fn handle_text(
    srv: &Arc<Server>,
    conn: &Arc<ConnQueue>,
    mux: &Arc<TcpMux>,
    bytes: &[u8],
    pass: Pass,
) {
    // Share-token connections: every request is scope-checked first (share.rs).
    if let Some(g) = conn.grant.get() {
        return crate::share::handle_scoped(srv, conn, g, bytes, pass).await;
    }
    // Per-connection TCP channels live here, next to the transport.
    if let Ok(peek) = serde_json::from_slice::<Peek>(bytes)
        && (peek.method == "tcp.forward" || peek.method == "tcp.close")
    {
        let params = peek
            .params
            .and_then(|r| serde_json::from_str::<serde_json::Value>(r.get()).ok())
            .unwrap_or(serde_json::Value::Null);
        mux.request(conn, peek.id, &peek.method, &params);
        return;
    }
    // Fast path for big pastes: borrow the base64 from the frame and stream it to the PTY,
    // never building a JSON string or a whole decoded copy.
    if let Ok(peek) = serde_json::from_slice::<Peek>(bytes)
        && peek.method == "pane.input"
        && let Some(raw) = peek.params
        && let Ok(inp) = serde_json::from_str::<InputB64>(raw.get())
    {
        pass.name(crate::handover::gate::INPUT);
        let r = api::input_b64(srv, &inp.target, inp.data_b64).await;
        api::respond(conn, peek.id, r);
        return;
    }
    match serde_json::from_slice::<Request>(bytes) {
        Ok(req) => api::handle(srv, conn, req, pass).await,
        Err(e) => {
            let err = RpcError {
                code: ErrorCode::BadRequest,
                message: format!("bad request: {e}"),
            };
            conn.push_json(json!({ "id": 0, "error": err }).to_string().into());
        }
    }
}

/// `pass`: for one that [`changes`] something.
async fn handle_binary(
    srv: &Arc<Server>,
    conn: &Arc<ConnQueue>,
    mux: &Arc<TcpMux>,
    payload: &[u8],
    pass: Option<Pass>,
) {
    match frame::decode_data(payload) {
        Some((KIND_INPUT, pane, data)) => {
            if let Some(p) = &pass {
                p.name(crate::handover::gate::INPUT);
            }
            conn.binary.store(true, Ordering::Relaxed);
            if !crate::share::may_input(srv, conn, pane) {
                return;
            }
            if let Some(rt) = srv.pane_rt(pane) {
                if conn.grant.get().is_none()
                    && crate::ask::Keys::of(data) != crate::ask::Keys::Report
                {
                    srv.push.typed();
                }
                crate::attention::on_input(srv, &rt, data);
                srv.may_choose(&rt, data);
                srv.shares.tap(pane, data);
                rt.write_input(data).await;
            }
        }
        Some((KIND_TCP, channel, data)) if conn.grant.get().is_none() => {
            mux.data(channel, data).await
        }
        Some((KIND_ACK, _, _)) => {
            // Flow control credit (conn.flow); malformed acks are ignored.
            if let Some((pane, bytes)) = frame::decode_ack(payload) {
                conn.ack(pane, bytes);
            }
        }
        _ => conn.binary.store(true, Ordering::Relaxed),
    }
}

// ---------- Unix socket ----------

/// Out of file descriptors, `accept` fails until one is free: try ten times a second, but do not
/// fill the log with it.
#[derive(Default)]
struct AcceptErrors {
    logged: Option<std::time::Instant>,
}

impl AcceptErrors {
    async fn pause(&mut self, what: &str, e: &std::io::Error) {
        if self
            .logged
            .is_none_or(|t| t.elapsed() > Duration::from_secs(30))
        {
            self.logged = Some(std::time::Instant::now());
            crate::log(&format!("{what} accept: {e}"));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Defence in depth on top of the 0600 socket: the peer must run as our effective uid
/// (`getpeereid` on macOS/BSD, `SO_PEERCRED` on Linux, via tokio's `peer_cred`).
#[cfg(unix)]
fn peer_is_owner(stream: &UnixStream) -> std::io::Result<bool> {
    // SAFETY: geteuid has no preconditions and cannot fail.
    let me = unsafe { libc::geteuid() };
    stream.peer_cred().map(|c| c.uid() == me)
}

#[cfg(unix)]
pub async fn unix_accept(srv: Arc<Server>, listener: UnixListener) {
    use std::os::fd::AsRawFd as _;
    let mut errors = AcceptErrors::default();
    let mut task = srv.tasks.join();
    loop {
        let r = tokio::select! {
            r = listener.accept() => r,
            // Who comes now waits in the listener, for the next server or for this one.
            _ = task.asked() => {
                task.rest().await;
                continue;
            }
        };
        match r {
            Ok((stream, _)) => {
                match peer_is_owner(&stream) {
                    Ok(true) => {}
                    Ok(false) => {
                        crate::log("unix: refused a connection from another user");
                        continue;
                    }
                    // The peer is unknown because it already hung up (a probe, on macOS): still
                    // refused, but it is not somebody else.
                    Err(_) => continue,
                }
                let conn = srv.new_conn();
                let _ = conn.fd.set(stream.as_raw_fd());
                serve_unix(&srv, conn, stream);
            }
            Err(e) => errors.pause("unix", &e).await,
        }
    }
}

/// Read and write a client on the Unix socket from now on.
#[cfg(unix)]
pub(crate) fn serve_unix(srv: &Arc<Server>, conn: Arc<ConnQueue>, stream: UnixStream) {
    let (rd, wr) = stream.into_split();
    tokio::spawn(stream_conn(srv.clone(), conn, srv.tasks.join(), rd, wr));
}

/// May this frame change something? Then it is only handled inside the gate.
fn changes(kind: u8, payload: &[u8]) -> bool {
    kind == FRAME_JSON || payload.first() == Some(&KIND_INPUT)
}

/// The reader stops here. `unread`: what it has read and not used.
async fn park_reader(conn: &ConnQueue, task: &mut Task, unread: &[u8]) {
    conn.parked.lock().unread = unread.to_vec();
    task.rest().await;
    conn.parked.lock().unread = Vec::new();
}

/// J/B frames over any byte stream: Unix socket halves, or a Windows named pipe. It starts with what `conn`
/// has [`parked`](ConnQueue::parked).
pub(crate) async fn stream_conn<R, W>(
    srv: Arc<Server>,
    conn: Arc<ConnQueue>,
    mut task: Task,
    mut rd: R,
    wr: W,
) where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (mux, tcp_rx) = TcpMux::new();
    let _ = conn.mux.set(Arc::downgrade(&mux));
    let writer = tokio::spawn(unix_writer(
        srv.clone(),
        conn.clone(),
        srv.tasks.join(),
        wr,
        tcp_rx,
    ));
    let mut buf: Vec<u8> = std::mem::take(&mut conn.parked.lock().unread);
    'outer: loop {
        let mut off = 0;
        loop {
            match frame::decode_frame(&buf[off..]) {
                Ok(Some((kind, payload, used))) => {
                    let start = off + 5;
                    let end = start + payload.len();
                    let mut pass = None;
                    if changes(kind, payload) {
                        pass = srv.gate.try_enter("a request");
                        if pass.is_none() {
                            tokio::select! {
                                _ = srv.gate.opened() => {}
                                _ = task.asked() => park_reader(&conn, &mut task, &buf[off..]).await,
                            }
                            continue;
                        }
                    }
                    off += used;
                    let payload = &buf[start..end];
                    match (kind, pass) {
                        (FRAME_JSON, Some(pass)) => {
                            handle_text(&srv, &conn, &mux, payload, pass).await;
                        }
                        (FRAME_BINARY, pass) => {
                            let work = handle_binary(&srv, &conn, &mux, payload, pass);
                            tokio::pin!(work);
                            loop {
                                // A port may take its bytes as slowly as it likes. That goes on also
                                // while this task rests.
                                tokio::select! {
                                    biased;
                                    _ = &mut work => break,
                                    _ = task.asked() => {
                                        park_reader(&conn, &mut task, &buf[off..]).await;
                                    }
                                }
                            }
                        }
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
        if task.is_asked() {
            park_reader(&conn, &mut task, &buf).await;
        }
        tokio::select! {
            biased;
            r = rd.read_buf(&mut buf) => {
                if matches!(r, Ok(0) | Err(_)) {
                    break;
                }
            }
            _ = task.asked() => {}
        }
    }
    // The writer may take a while to find out, and nobody has to wait for that.
    drop(task);
    mux.shutdown();
    srv.drop_conn(&conn);
    let _ = writer.await;
}

/// Move queued TCP-channel payloads into `out` without waiting (bounded per round).
fn drain_tcp(rx: &mut mpsc::Receiver<Vec<u8>>, mut each: impl FnMut(Vec<u8>)) {
    let mut n = 0usize;
    while n < (1 << 20) {
        match rx.try_recv() {
            Ok(p) => {
                n += p.len();
                each(p);
            }
            Err(_) => break,
        }
    }
}

/// `o` as a frame at the end of `buf`, with the output that directly follows it in `items`. The bytes of a
/// snapshot, which can be megabytes, go into `big` as they are: that comes right after `buf`.
fn encode(
    o: Out,
    items: &mut VecDeque<Out>,
    binary: bool,
    buf: &mut Vec<u8>,
    big: &mut VecDeque<Bytes>,
) {
    match o {
        // Pages only, and they come by WebSocket.
        Out::Ping => {}
        Out::Json(s) => frame::encode_frame(FRAME_JSON, s.as_bytes(), buf),
        Out::Data(pane, b) if binary => {
            let start = buf.len();
            buf.extend_from_slice(&[FRAME_BINARY, 0, 0, 0, 0, KIND_OUTPUT]);
            buf.extend_from_slice(&pane.to_le_bytes());
            buf.extend_from_slice(&b);
            merge_into(items, pane, buf);
            let len = (buf.len() - start - 5) as u32;
            buf[start + 1..start + 5].copy_from_slice(&len.to_le_bytes());
        }
        Out::Data(pane, b) => {
            let mut data = b.to_vec();
            merge_into(items, pane, &mut data);
            frame::encode_frame(FRAME_JSON, output_json(pane, &data).as_bytes(), buf);
        }
        Out::SnapshotZ(pane, z) => {
            let mut p = Vec::with_capacity(z.len() + 5);
            frame::encode_data(KIND_SNAPSHOT_Z, pane, &z, &mut p);
            frame::encode_frame(FRAME_BINARY, &p, buf);
        }
        Out::Lines(l) => {
            // As many frames as it takes, each with a head of its own.
            let head = |part: frame::Lines| {
                let mut head = vec![FRAME_BINARY, 0, 0, 0, 0];
                part.encode_head(l.pane, &mut head);
                let len = (head.len() - 5 + part.bytes.len()) as u32;
                head[1..5].copy_from_slice(&len.to_le_bytes());
                (head, part.bytes.len())
            };
            let parts: Vec<(Vec<u8>, usize)> = l.frame().parts().map(head).collect();
            let (Packed::Plain(b) | Packed::Deflated(b)) = l.lines.data;
            let mut bytes = Bytes::from(b);
            for (head, len) in parts {
                if big.is_empty() {
                    buf.extend_from_slice(&head);
                } else {
                    big.push_back(head.into());
                }
                big.push_back(bytes.split_to(len));
            }
        }
        Out::Snapshot(pane, s) if binary => {
            let len = (s.len() + 5) as u32;
            buf.push(FRAME_BINARY);
            buf.extend_from_slice(&len.to_le_bytes());
            buf.push(KIND_SNAPSHOT);
            buf.extend_from_slice(&pane.to_le_bytes());
            big.push_back(s.into());
        }
        Out::Snapshot(pane, s) => {
            frame::encode_frame(FRAME_JSON, resync_json(pane, &s).as_bytes(), buf);
        }
    }
}

/// All of them.
fn frames(items: &mut VecDeque<Out>, binary: bool) -> Vec<u8> {
    let (mut buf, mut big) = (Vec::new(), VecDeque::new());
    while let Some(o) = items.pop_front() {
        encode(o, items, binary, &mut buf, &mut big);
        for b in big.drain(..) {
            buf.extend_from_slice(&b);
        }
    }
    buf
}

enum Sent {
    All,
    /// The task is to stop, and so many of the bytes are written.
    Some(usize),
    /// Nobody reads them.
    Gone,
}

async fn send<W: AsyncWrite + Unpin>(wr: &mut W, task: &mut Task, bytes: &[u8]) -> Sent {
    let mut done = 0;
    while done < bytes.len() {
        if task.is_asked() {
            return Sent::Some(done);
        }
        tokio::select! {
            biased;
            // Either it has written so many bytes, or none.
            r = wr.write(&bytes[done..]) => match r {
                Ok(0) | Err(_) => return Sent::Gone,
                Ok(n) => done += n,
            },
            _ = task.asked() => return Sent::Some(done),
        }
    }
    Sent::All
}

/// The writer stops here, with `owed` not written.
async fn park_writer(conn: &ConnQueue, task: &mut Task, owed: &mut VecDeque<Bytes>) {
    conn.parked.lock().unsent = std::mem::take(owed);
    task.rest().await;
    *owed = std::mem::take(&mut conn.parked.lock().unsent);
}

async fn unix_writer<W: AsyncWrite + Unpin>(
    srv: Arc<Server>,
    conn: Arc<ConnQueue>,
    mut task: Task,
    mut wr: W,
    mut tcp_rx: mpsc::Receiver<Vec<u8>>,
) {
    let mut items = VecDeque::new();
    let mut buf: Vec<u8> = Vec::with_capacity(READ_CHUNK);
    let mut big = VecDeque::new();
    let mut owed = std::mem::take(&mut conn.parked.lock().unsent);
    'outer: loop {
        while let Some(b) = owed.pop_front() {
            match send(&mut wr, &mut task, &b).await {
                Sent::All => {}
                Sent::Some(n) => {
                    owed.push_front(b.slice(n..));
                    park_writer(&conn, &mut task, &mut owed).await;
                }
                Sent::Gone => break 'outer,
            }
        }
        drain_tcp(&mut tcp_rx, |p| {
            frame::encode_frame(FRAME_BINARY, &p, &mut buf)
        });
        let next = start_resyncs(&srv, &conn);
        conn.take(&mut items);
        if items.is_empty() && buf.is_empty() {
            if conn.is_closed() {
                break;
            }
            tokio::select! {
                _ = conn.wait(next) => {}
                Some(p) = tcp_rx.recv() => frame::encode_frame(FRAME_BINARY, &p, &mut buf),
                _ = task.asked() => park_writer(&conn, &mut task, &mut owed).await,
            }
            continue;
        }
        let binary = conn.binary.load(Ordering::Relaxed);
        loop {
            // Up to the next big snapshot, or all.
            while big.is_empty()
                && let Some(o) = items.pop_front()
            {
                encode(o, &mut items, binary, &mut buf, &mut big);
            }
            let last = big.is_empty();
            let mut left = None;
            let parts = std::iter::once(&buf[..]).chain(big.iter().map(|b| &b[..]));
            for (i, part) in parts.enumerate() {
                match send(&mut wr, &mut task, part).await {
                    Sent::All => {}
                    Sent::Some(n) => {
                        left = Some((i, n));
                        break;
                    }
                    Sent::Gone => break 'outer,
                }
            }
            if let Some((i, n)) = left {
                owed.push_back(std::mem::take(&mut buf).into());
                owed.append(&mut big);
                owed.drain(..i);
                if let Some(first) = owed.front_mut() {
                    first.advance(n);
                }
                owed.push_back(frames(&mut items, binary).into());
                park_writer(&conn, &mut task, &mut owed).await;
                continue 'outer;
            }
            buf.clear();
            big.clear();
            if last {
                break;
            }
        }
        if buf.capacity() > 1 << 20 {
            buf.shrink_to(READ_CHUNK);
        }
    }
    conn.close();
}

/// What another server needs to go on with a client on the Unix socket, whose tasks rest. `None` when it is
/// over, or came another way.
#[cfg(unix)]
pub(crate) fn hand_over(srv: &Server, conn: &ConnQueue, blobs: &Blobs) -> Option<ConnPart> {
    let fd = *conn.fd.get()?;
    if conn.is_closed() {
        return None;
    }
    let mux = conn.mux.get().and_then(std::sync::Weak::upgrade);
    let (channels, connecting) = mux.map(|m| m.open()).unwrap_or_default();
    let binary = conn.binary.load(Ordering::Relaxed);
    // Together: an answer goes from the one to the other as soon as what it says is saved.
    let held = srv.journal.held(conn.id, || {
        let mut items = VecDeque::new();
        conn.take(&mut items);
        let more = frames(&mut items, binary);
        if !more.is_empty() {
            conn.parked.lock().unsent.push_back(more.into());
        }
    });
    let (unread, unsent) = {
        let p = conn.parked.lock();
        let unsent: Vec<u8> = p.unsent.iter().flat_map(|b| b.iter().copied()).collect();
        (p.unread.clone(), unsent)
    };
    let (flow, behind) = conn.hand_over_flow(blobs);
    let open = conn.open.lock().clone();
    let connecting = connecting.into_iter().map(|id| (id, Open::Connect));
    Some(ConnPart {
        id: conn.id,
        fd,
        unread: blobs.add(unread),
        unsent: blobs.add(unsent),
        held: held.iter().map(|m| m.to_string()).collect(),
        open: open.into_iter().chain(connecting).collect(),
        binary,
        deflate: conn.deflate.load(Ordering::Relaxed),
        numbered: conn.numbered.load(Ordering::Relaxed),
        filter: conn.filter.lock().clone(),
        attached: conn.attached.lock().iter().copied().collect(),
        flow,
        behind,
        channels,
    })
}

/// The same client for this server, which goes on with it. Its requests are answered when it is served.
#[cfg(unix)]
pub(crate) fn take_over(srv: &Arc<Server>, part: &ConnPart, data: &[u8]) -> Arc<ConnQueue> {
    let conn = ConnQueue::take_over(part, data);
    let mut p = conn.parked.lock();
    p.unread = part.unread.of(data).to_vec();
    p.unsent
        .push_back(Bytes::copy_from_slice(part.unsent.of(data)));
    let mut ends = Vec::new();
    for &c in &part.channels {
        frame::encode_frame(FRAME_BINARY, &crate::tcpfwd::eof_frame(c), &mut ends);
    }
    p.unsent.push_back(ends.into());
    drop(p);
    for &pane in &part.attached {
        match srv.pane_rt(pane) {
            Some(rt) => rt.follow(&conn),
            None => {
                conn.attached.lock().remove(&pane);
            }
        }
    }
    srv.conns.lock().push(conn.clone());
    conn
}

// ---------- TCP: HTTP + WebSocket (+ TLS) ----------

pub async fn tcp_accept(
    srv: Arc<Server>,
    listener: TcpListener,
    tls: Option<Arc<crate::tls::Tls>>,
) {
    let mut errors = AcceptErrors::default();
    let mut task = srv.tasks.join();
    loop {
        let r = tokio::select! {
            r = listener.accept() => r,
            _ = task.asked() => {
                task.rest().await;
                continue;
            }
        };
        match r {
            Ok((stream, peer)) => {
                let _ = stream.set_nodelay(true);
                let srv = srv.clone();
                let tls = tls.clone();
                tokio::spawn(async move { tcp_dispatch(srv, stream, peer, tls).await });
            }
            Err(e) => errors.pause("tcp", &e).await,
        }
    }
}

fn peer_is_loopback(peer: &std::net::SocketAddr) -> bool {
    match peer.ip() {
        std::net::IpAddr::V4(a) => a.is_loopback(),
        std::net::IpAddr::V6(a) => {
            a.is_loopback() || a.to_ipv4_mapped().is_some_and(|v| v.is_loopback())
        }
    }
}

async fn tcp_dispatch(
    srv: Arc<Server>,
    stream: TcpStream,
    peer: std::net::SocketAddr,
    tls: Option<Arc<crate::tls::Tls>>,
) {
    let local_loopback = stream.local_addr().is_ok_and(|a| a.ip().is_loopback());
    let Some(tls) = tls else {
        return tcp_conn(srv, stream, true, local_loopback, false).await;
    };
    let mut first = [0u8; 1];
    let peeked = tokio::time::timeout(Duration::from_secs(10), stream.peek(&mut first)).await;
    match peeked {
        Ok(Ok(1)) if first[0] == 0x16 => {
            let hs =
                tokio::time::timeout(Duration::from_secs(10), tls.acceptor.accept(stream)).await;
            match hs {
                Ok(Ok(s)) => tcp_conn(srv, s, true, local_loopback, true).await,
                Ok(Err(e)) => crate::log(&format!("tls handshake from {peer}: {e}")),
                Err(_) => crate::log(&format!("tls handshake from {peer}: timeout")),
            }
        }
        Ok(Ok(1)) => tcp_conn(srv, stream, peer_is_loopback(&peer), local_loopback, false).await,
        _ => {}
    }
}

/// A parsed HTTP request head (only `GET` is accepted).
#[derive(Debug)]
pub struct Head {
    pub path: String,
    pub query: String,
    pub headers: Vec<(String, String)>,
    pub rest: Vec<u8>,
}

/// Largest request head we read before giving up.
pub const MAX_HEAD: usize = 16 * 1024;

impl Head {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// Is a header that decides who may connect there twice? Which one counts is anyone's guess
    /// (a proxy may have checked the other), so such a request is refused.
    fn ambiguous(&self) -> bool {
        ["host", "origin", "authorization", "sec-websocket-protocol"]
            .iter()
            .any(|n| {
                let same = |h: &&(String, String)| h.0.eq_ignore_ascii_case(n);
                self.headers.iter().filter(same).count() > 1
            })
    }
}

async fn read_head<S: AsyncRead + Unpin>(stream: &mut S) -> Option<Head> {
    let mut buf = Vec::with_capacity(2048);
    let end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if buf.len() > MAX_HEAD {
            return None;
        }
        let mut tmp = [0u8; 2048];
        let n = stream.read(&mut tmp).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
    };
    parse_head(&buf, end)
}

/// Parse a request head; `end` is the offset of the blank line (`\r\n\r\n`) in `buf`.
/// Pure and panic-free on any input (fuzzed: fuzz target `http_head`).
pub fn parse_head(buf: &[u8], end: usize) -> Option<Head> {
    let head = buf.get(..end)?;
    let rest = buf.get(end.checked_add(4)?..)?;
    let text = std::str::from_utf8(head).ok()?;
    let mut lines = text.split("\r\n");
    let mut first = lines.next()?.split(' ');
    if first.next()? != "GET" {
        return None;
    }
    let target = first.next()?;
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut headers = Vec::new();
    for l in lines {
        let Some((k, v)) = l.split_once(':') else {
            continue;
        };
        // `Host : x`, ` Host: x` (a folded line): a proxy may read these another way than we do.
        if k.is_empty() || k.bytes().any(|b| b <= b' ' || b == 0x7f) {
            return None;
        }
        headers.push((k.to_string(), v.trim().to_string()));
    }
    Some(Head {
        path: path.to_string(),
        query: query.to_string(),
        headers,
        rest: rest.to_vec(),
    })
}

/// DNS-rebinding guard: when the listener is on loopback, the `Host` header (if any) must name
/// loopback (`localhost`, `127.0.0.1`, `[::1]`, any port). A page on `evil.example` that rebinds
/// its name to 127.0.0.1 still sends `Host: evil.example` and is refused.
pub fn host_allowed(host: Option<&str>, loopback_listener: bool) -> bool {
    let Some(h) = host else { return true };
    if !loopback_listener {
        return true;
    }
    let h = h.trim();
    let name = if let Some(rest) = h.strip_prefix('[') {
        match rest.split_once(']') {
            Some((ip6, port)) if port.is_empty() || port.starts_with(':') => ip6,
            _ => return false,
        }
    } else {
        h.rsplit_once(':').map_or(h, |(n, _)| n)
    };
    name.eq_ignore_ascii_case("localhost")
        || name
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// Cross-site WebSocket hijacking guard. Native clients (the GUI, `lb`, phones' apps) send no
/// `Origin`; browsers always do. A request with an `Origin` is refused unless that exact origin is
/// listed in `allowed` (from `LADYBIRD_WS_ORIGINS`, comma-separated). `null` is never allowed.
pub fn origin_allowed(origin: Option<&str>, allowed: &str) -> bool {
    let Some(o) = origin else { return true };
    let o = o.trim();
    if o.is_empty() || o.eq_ignore_ascii_case("null") {
        return false;
    }
    allowed
        .split(',')
        .map(str::trim)
        .any(|a| !a.is_empty() && !a.eq_ignore_ascii_case("null") && a.eq_ignore_ascii_case(o))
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

async fn reply<S: AsyncWrite + Unpin>(stream: &mut S, status: &str, ctype: &str, body: &str) {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes()).await;
    let _ = stream.shutdown().await;
}

/// One HTTP request, maybe upgraded to a WebSocket. `may_auth`: false for plain-text connections from
/// the network while TLS is on; those only get `/health` (and a redirect from `/app` to https).
/// `secure`: the connection is TLS (the web client's origin is then `https://`).
async fn tcp_conn<S>(srv: Arc<Server>, mut stream: S, may_auth: bool, loopback: bool, secure: bool)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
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
    if head.ambiguous() {
        reply(
            &mut stream,
            "400 Bad Request",
            "text/plain",
            "bad request: a header is there twice\n",
        )
        .await;
        return;
    }
    // A reverse proxy on this machine reaches the loopback listener with the public name in
    // `Host`. Only the owner's own list says which names those are, and that they are https
    // (hosts.rs); what the request says about itself is never evidence.
    let proxied = loopback
        .then(|| srv.hosts.find(head.header("host")))
        .flatten();
    let hidden = loopback && crate::hosts::forwarded(&head.headers);
    if proxied.is_none() && (hidden || !host_allowed(head.header("host"), loopback)) {
        reply(
            &mut stream,
            "403 Forbidden",
            "text/plain",
            "forbidden host\nBehind a reverse proxy? Run `lb share host` on this computer.\n",
        )
        .await;
        return;
    }
    // The origin the browser sees: the proxy's, always https, or this listener's own; and the path
    // the proxy serves us under.
    let (host, prefix, secure) = match &proxied {
        Some(entry) => {
            let (host, prefix) = crate::hosts::split(entry);
            (Some(host), prefix, true)
        }
        None => (head.header("host"), "", secure),
    };
    let path = crate::hosts::inner_path(&head.path, prefix);
    // `https://name` or `https://name/ladybird` is what one types.
    let front = proxied.is_some() && path == "/";
    if (front || crate::web::is_app_path(path)) && crate::web::enabled() {
        let resp = if may_auth && (front || path == "/app") {
            crate::web::redirect_app(prefix)
        } else if may_auth {
            let gz = crate::web::accepts_gzip(head.header("accept-encoding"));
            crate::web::response(path, host, secure, gz)
        } else {
            match crate::web::redirect_https(path, host) {
                Some(r) => r,
                None => b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .to_vec(),
            }
        };
        let _ = stream.write_all(&resp).await;
        let _ = stream.shutdown().await;
        return;
    }
    match path {
        "/health" => {
            let body = json!({ "ok": true, "version": lb_proto::VERSION }).to_string();
            reply(&mut stream, "200 OK", "application/json", &body).await;
        }
        "/ws" if !may_auth => {
            reply(
                &mut stream,
                "403 Forbidden",
                "application/json",
                r#"{"error":"tls_required","message":"this server takes tokens over TLS only: use wss://"}"#,
            )
            .await;
        }
        "/ws" => {
            let bearer = head
                .header("authorization")
                .and_then(|v| v.strip_prefix("Bearer "));
            let origins = std::env::var("LADYBIRD_WS_ORIGINS").unwrap_or_default();
            let origin = head.header("origin");
            // The web client at /app is same-origin with this listener (web.rs).
            let web_origin = origin.is_some()
                && crate::web::enabled()
                && crate::web::same_origin(origin, host, secure);
            if !web_origin && !origin_allowed(origin, &origins) {
                reply(
                    &mut stream,
                    "403 Forbidden",
                    "text/plain",
                    "forbidden origin\n",
                )
                .await;
                return;
            }
            // Browsers can't set headers on a WebSocket: the web client sends its token as a
            // subprotocol (`ladybird, lb.token.<token>`), so it never appears in a URL.
            let (proto_token, proto_offered) =
                crate::web::protocol_token(head.header("sec-websocket-protocol"));
            // A proxy writes the URLs it is asked for into its log.
            if proxied.is_some() && query_param(&head.query, "token").is_some() {
                reply(
                    &mut stream,
                    "400 Bad Request",
                    "application/json",
                    r#"{"error":"token_in_url","message":"send the token in the Authorization header, not in the URL"}"#,
                )
                .await;
                return;
            }
            let token = query_param(&head.query, "token")
                .or(bearer)
                .or(proto_token)
                .unwrap_or("");
            // Owner token, else a scoped share token (hashed, see share.rs).
            let grant = if token_ok(token, &srv.token) {
                None
            } else {
                srv.shares.check(token)
            };
            if grant.is_none() && !token_ok(token, &srv.token) {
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
            let proto = if proto_offered {
                format!("Sec-WebSocket-Protocol: {}\r\n", crate::web::SUBPROTOCOL)
            } else {
                String::new()
            };
            let resp = format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n{proto}\r\n"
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
            ws_conn(srv, ws, grant, proxied, proto_offered).await;
        }
        _ => reply(&mut stream, "404 Not Found", "text/plain", "not found\n").await,
    }
}

fn ws_message(o: Out, items: &mut VecDeque<Out>, binary: bool, out: &mut Vec<Message>) {
    out.push(match o {
        Out::Ping => Message::Ping(Default::default()),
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
        Out::SnapshotZ(pane, z) => {
            let mut payload = Vec::with_capacity(z.len() + 5);
            frame::encode_data(KIND_SNAPSHOT_Z, pane, &z, &mut payload);
            Message::binary(payload)
        }
        Out::Lines(l) => {
            out.extend(l.frame().parts().map(|part| {
                let mut payload = Vec::new();
                part.encode(l.pane, &mut payload);
                Message::binary(payload)
            }));
            return;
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
    });
}

async fn ws_conn<S>(
    srv: Arc<Server>,
    ws: WebSocketStream<S>,
    grant: Option<crate::share::Grant>,
    via: Option<String>,
    page: bool,
) where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let conn = srv.new_conn();
    if page {
        conn.watch();
        srv.shares.beat_kick.notify_one();
    }
    if let Some(g) = grant {
        let _ = conn.grant.set(g);
        srv.shares.reaper_kick.notify_one();
    }
    if let Some(h) = via {
        let _ = conn.via.set(h);
        // Removed between the handshake and here: `share.host_remove` did not see this one.
        crate::share::close_gone_hosts(&srv);
    }
    let (mux, mut tcp_rx) = TcpMux::new();
    let (mut sink, mut stream) = ws.split();
    let mut writer = {
        let srv = srv.clone();
        let conn = conn.clone();
        tokio::spawn(async move {
            let mut items = VecDeque::new();
            let mut tcp: Vec<Vec<u8>> = Vec::new();
            let mut out = Vec::new();
            'outer: loop {
                drain_tcp(&mut tcp_rx, |p| tcp.push(p));
                let next = start_resyncs(&srv, &conn);
                conn.take(&mut items);
                if items.is_empty() && tcp.is_empty() {
                    if conn.is_closed() {
                        break;
                    }
                    tokio::select! {
                        _ = conn.wait(next) => {}
                        Some(p) = tcp_rx.recv() => tcp.push(p),
                    }
                    continue;
                }
                for p in tcp.drain(..) {
                    if sink.feed(Message::binary(p)).await.is_err() {
                        break 'outer;
                    }
                }
                let binary = conn.binary.load(Ordering::Relaxed);
                while let Some(o) = items.pop_front() {
                    ws_message(o, &mut items, binary, &mut out);
                    for msg in out.drain(..) {
                        if sink.feed(msg).await.is_err() {
                            break 'outer;
                        }
                    }
                }
                if sink.flush().await.is_err() {
                    break;
                }
            }
            conn.close();
            let _ = sink.close().await;
        })
    };
    // A connection the server closes (revoked, expired, its proxy name removed) is read no more:
    // a client that ignores the close frame must not go on giving orders.
    loop {
        let msg = tokio::select! {
            biased;
            _ = conn.gone() => break,
            m = stream.next() => m,
        };
        let Some(msg) = msg else { break };
        // Pongs too.
        if msg.is_ok() && conn.hear() {
            srv.shares.presence_dirty.notify_one();
        }
        match msg {
            Ok(Message::Text(t)) => {
                let pass = srv.gate.enter("a request").await;
                handle_text(&srv, &conn, &mux, t.as_bytes(), pass).await;
            }
            Ok(Message::Binary(b)) => {
                let pass = match changes(FRAME_BINARY, &b) {
                    true => Some(srv.gate.enter("a request").await),
                    false => None,
                };
                handle_binary(&srv, &conn, &mux, &b, pass).await;
            }
            Ok(Message::Close(_)) | Err(_) => break,
            Ok(_) => {}
        }
    }
    mux.shutdown();
    srv.drop_conn(&conn);
    // The close frame goes out if the other side still takes anything.
    if tokio::time::timeout(Duration::from_secs(2), &mut writer)
        .await
        .is_err()
    {
        writer.abort();
    }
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

    #[test]
    fn host_guard() {
        for ok in [
            "localhost",
            "localhost:7711",
            "127.0.0.1:7711",
            "127.9.9.9",
            "[::1]:7711",
            "[::1]",
            "LOCALHOST",
        ] {
            assert!(host_allowed(Some(ok), true), "{ok}");
        }
        for bad in [
            "evil.example",
            "evil.example:7711",
            "127.0.0.1.nip.io",
            "[::1",
            "[::1]x",
            "",
            "0.0.0.0:7711",
            "localhost.evil",
        ] {
            assert!(!host_allowed(Some(bad), true), "{bad}");
        }
        assert!(host_allowed(None, true));
        assert!(host_allowed(Some("my-mac.tailnet.ts.net"), false));
    }

    #[test]
    fn origin_guard() {
        assert!(origin_allowed(None, ""));
        assert!(!origin_allowed(Some("https://evil.example"), ""));
        assert!(!origin_allowed(Some("null"), "null"));
        assert!(!origin_allowed(Some(""), ""));
        assert!(!origin_allowed(Some("http://localhost:3000"), ""));
        assert!(origin_allowed(
            Some("http://localhost:3000"),
            "https://a.b, http://localhost:3000"
        ));
        assert!(!origin_allowed(
            Some("http://localhost:3001"),
            "http://localhost:3000"
        ));
    }

    #[test]
    fn head_parse() {
        let b = b"GET /ws?token=x HTTP/1.1\r\nHost: localhost\r\nOrigin: https://e.x\r\n\r\nrest";
        let end = b.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let h = parse_head(b, end).unwrap();
        assert_eq!((h.path.as_str(), h.query.as_str()), ("/ws", "token=x"));
        assert_eq!(h.header("ORIGIN"), Some("https://e.x"));
        assert_eq!(h.rest, b"rest");
        assert!(parse_head(b"POST / HTTP/1.1\r\n\r\n", 15).is_none());
        assert!(parse_head(b"GET", 99).is_none());
        assert!(parse_head(b"GET / HTTP/1.1\r\n\r", 14).is_none());
    }
}
