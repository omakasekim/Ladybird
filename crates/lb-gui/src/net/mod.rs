//! GUI network layer: one background thread running a tokio current_thread runtime, one task per server
//! connection (local Unix socket or remote WebSocket). The GUI thread talks to it through `Net`.
//!
//! Hot paths: calls and input go straight from the GUI thread into the connection's writer channel (no hop
//! through a manager task); output is read into a large reusable buffer, decoded a whole frame at a time
//! and handed to the GUI in batches under one lock. Output that has not been drained yet is capped at
//! `BACKPRESSURE_LIMIT` bytes: above it the readers stop reading and the OS socket buffer pushes back.
//!
//! Per-pane flow control: on every connect the net task asks for `conn.flow` (ARCHITECTURE "Wire
//! protocol"). When the server grants it, each pane has at most a window of unacked output in
//! flight and the GUI acks bytes as its parsers consume them ([`Acker`]), so a flooding pane is
//! held back on the server and its bytes never sit in front of another pane's echo here. Such
//! connections read past `BACKPRESSURE_LIMIT` (up to `FLOW_BACKPRESSURE_LIMIT`); older servers
//! refuse the method and the connection stays in the legacy mode. `LB_FLOW=0` turns it off,
//! `LB_FLOW_WINDOW=<bytes>` sets the window asked for (default [`FLOW_WINDOW`]). A server on
//! another computer is told as well that a pane that falls behind needs no more than
//! [`FEW_LINES`] lines of history with its screen (app/lines.rs gets the others).

pub mod clip;
mod conn;
#[cfg(test)]
mod mock;
mod ping;
pub mod servers;
mod ssh;
#[cfg(test)]
mod tests;
mod upload;
#[cfg(windows)]
mod windows;

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;

use lb_proto::{ErrorCode, RpcError};
use tokio::sync::{Notify, mpsc};

pub type ServerId = String;

#[derive(Clone, Debug)]
pub enum Endpoint {
    /// Local server in LADYBIRD_HOME `home`: read home/server.json (lb_proto::ServerFile) → connect to its `socket`
    /// (Unix socket, frames: u8 'J'|'B', u32 LE len, payload — lb_proto::frame). If server.json is missing or the
    /// connect fails, spawn `ladybirdd` (look next to std::env::current_exe() first, then PATH; env LADYBIRD_HOME=home;
    /// stdin/stdout/stderr null; own process group so it outlives the GUI; reap it on a thread) at most once per 5 s,
    /// and poll for the socket for up to 3 s. `spawn: false` disables spawning (tests).
    Local {
        home: std::path::PathBuf,
        spawn: bool,
    },
    /// Remote WebSocket server: url like "ws://host:7711/ws" or "wss://host:7711/ws"; the token
    /// goes in the Authorization header. Text frames = JSON control messages, binary frames =
    /// lb_proto::frame data payloads. wss:// pins the certificate in `home`/known_servers.json (trust on
    /// first use, refused on mismatch) or checks `fingerprint` when given. A token is never sent over
    /// plain ws:// to a non-loopback host.
    Remote {
        url: String,
        token: String,
        home: std::path::PathBuf,
        fingerprint: Option<String>,
    },
    /// A remote server's Unix socket forwarded to `socket` by an ssh control master (`lb connect ssh
    /// --openssh`). When the socket does not answer, the tunnel is re-established without prompting
    /// (BatchMode), at most once per 5 s. With `spec.native` (v0.5) the GUI opens its own russh
    /// session instead (net/ssh.rs) and `socket` is unused.
    Ssh {
        socket: std::path::PathBuf,
        spec: Box<lb_remote::ssh::SshSpec>,
    },
}

#[derive(Debug)]
pub enum NetEvent {
    Connected {
        server: ServerId,
    },
    Disconnected {
        server: ServerId,
        reason: String,
        retry_in_ms: u64,
    },
    Response {
        server: ServerId,
        id: u64,
        result: Result<serde_json::Value, RpcError>,
    },
    Event {
        server: ServerId,
        event: String,
        data: serde_json::Value,
    },
    /// Binary pane output (kind 1). `pane` is the numeric part of "p17".
    Output {
        server: ServerId,
        pane: u32,
        data: Vec<u8>,
    },
    /// Binary pane snapshot (kind 3): reset this pane's terminal, then feed `data`. Never merged with Output;
    /// order relative to Output of the same pane is preserved.
    Snapshot {
        server: ServerId,
        pane: u32,
        data: Vec<u8>,
    },
    /// The same with line numbers, or a part of the scrollback (kind 7).
    Lines(Box<Lines>),
    /// (v0.5) A native SSH server sent a host key that is not in known_hosts. Sent once per server
    /// and key; the connection keeps retrying, and succeeds once `question.accept()` recorded it.
    HostKey {
        server: ServerId,
        question: Box<lb_remote::native::HostKeyQuestion>,
    },
    /// (v0.6) A native SSH server sent a key that differs from the one recorded in known_hosts.
    /// The connection is refused; this is sent once per server and key so the app can show the
    /// warning (and, behind a typed confirmation, offer `question.replace()`).
    HostKeyChanged {
        server: ServerId,
        question: Box<lb_remote::native::HostKeyQuestion>,
        path: std::path::PathBuf,
        line: usize,
    },
    /// (v0.6) An encrypted identity file needs its passphrase. Answer with
    /// `Net::ssh_passphrase(id, ..)`; the connection waits (and skips the key on `None`).
    Passphrase {
        server: ServerId,
        id: u64,
        key: std::path::PathBuf,
    },
    /// (v0.6) A native SSH domain's progress worth showing (a forward failed, reconnected).
    SshNote {
        server: ServerId,
        text: String,
    },
    /// (v0.7) A remote connection's measured round trip, and whether an answer is overdue
    /// (net/ping.rs). Sent when that changes.
    Link {
        server: ServerId,
        rtt_ms: Option<f32>,
        stalled: bool,
    },
    /// (v0.5) A native SSH server has no `ladybirdd`. Sent once per server; after
    /// `Net::ssh_allow_install` the next retry uploads a verified local tarball.
    ServerMissing {
        server: ServerId,
        os: String,
        arch: String,
    },
    /// Progress of `Net::upload` (at most ~10 per second), then once with `result` set: the server-side
    /// path, or an error message.
    Upload {
        server: ServerId,
        id: u64,
        name: String,
        sent: u64,
        total: u64,
        result: Option<Result<String, String>>,
    },
}

/// Lines of a pane with their numbers, from a server that knows `conn.binary {"lines": true}`.
#[derive(Debug)]
pub struct Lines {
    pub server: ServerId,
    pub pane: u32,
    /// The request that asked for them, whose answer comes next. 0: the pane starts anew with them.
    pub re: u64,
    /// The number of the first line in the pane's scrollback there, and of the oldest one there is.
    pub first: i64,
    pub oldest: i64,
    /// Columns and rows of the terminal the bytes are for.
    pub size: (u16, u16),
    pub data: Vec<u8>,
    /// How many bytes these were on the way: what counts for flow control.
    pub packed: usize,
}

/// Readers pause while more than this many output bytes wait to be drained.
pub const BACKPRESSURE_LIMIT: usize = 8 * 1024 * 1024;
/// Flow-controlled connections (the server bounds each pane) read until this much is queued.
pub const FLOW_BACKPRESSURE_LIMIT: usize = 64 * 1024 * 1024;
/// Flow-control window asked for per pane (`LB_FLOW_WINDOW` overrides).
pub const FLOW_WINDOW: u32 = 2 * 1024 * 1024;

/// Lines of history that come with the screen of a pane on another computer. Those above are
/// asked for by the lines below them, and these do not change any more as the screen does.
pub const FEW_LINES: usize = 64;

/// The `conn.flow` window to ask for; None = flow control off (`LB_FLOW=0`).
pub(crate) fn flow_request() -> Option<u32> {
    if std::env::var("LB_FLOW").is_ok_and(|v| v == "0") {
        return None;
    }
    Some(
        std::env::var("LB_FLOW_WINDOW")
            .ok()
            .and_then(|v| v.parse::<u32>().ok())
            .unwrap_or(FLOW_WINDOW),
    )
}

/// Flow-control credit for one pane of one connection: counts output bytes as they are consumed
/// and sends a kind-5 ack once a quarter window has built up, or at once on `flush` (the pane's
/// parser went idle). Clones share the count. Before the server grants flow control (and on
/// servers without it) nothing is sent; acks after the connection dropped go nowhere.
#[derive(Clone)]
pub struct Acker {
    inner: Arc<AckInner>,
}

struct AckInner {
    tx: mpsc::UnboundedSender<Outgoing>,
    /// Granted window (0 = off), shared with the connection.
    flow: Arc<AtomicU32>,
    pane: u32,
    pending: AtomicUsize,
}

impl Acker {
    pub fn consumed(&self, n: usize, flush: bool) {
        let a = &self.inner;
        let p = a.pending.fetch_add(n, Ordering::AcqRel) + n;
        let window = a.flow.load(Ordering::Acquire) as usize;
        if window == 0 {
            // Not granted (yet): keep a bounded count; a late grant then credits it (the server
            // clamps acks beyond what it has in flight).
            if p > 1 << 30 {
                a.pending.store(0, Ordering::Release);
            }
            return;
        }
        if p == 0 || (p < window / 4 && !flush) {
            return;
        }
        let mut take = a.pending.swap(0, Ordering::AcqRel);
        while take > 0 {
            let n = take.min(u32::MAX as usize);
            take -= n;
            let mut payload = Vec::with_capacity(9);
            lb_proto::frame::encode_ack(a.pane, n as u32, &mut payload);
            if a.tx.send(Outgoing::Binary(payload)).is_err() {
                return;
            }
        }
    }
}

/// A frame for a connection's writer, not yet transport-encoded.
pub(crate) enum Outgoing {
    Json(String),
    /// A binary data payload (lb_proto::frame::encode_data output).
    Binary(Vec<u8>),
}

/// A connection that is currently up.
struct Live {
    gen_id: u64,
    tx: mpsc::UnboundedSender<Outgoing>,
    /// Flow-control window granted by the server (0 = off).
    flow: Arc<AtomicU32>,
    /// Told about every input sent (net/ping.rs).
    typed: Arc<Notify>,
    pending: HashSet<u64>,
    /// Calls made by the net thread itself (uploads): answered here, never shown to the GUI.
    internal: HashMap<u64, tokio::sync::oneshot::Sender<Result<serde_json::Value, RpcError>>>,
}

type Reply = tokio::sync::oneshot::Receiver<Result<serde_json::Value, RpcError>>;

#[derive(Default)]
struct Registry {
    /// Current generation per configured server; a task whose generation is not here is stale.
    gens: HashMap<ServerId, u64>,
    live: HashMap<ServerId, Live>,
}

pub(crate) struct Shared {
    queue: Mutex<VecDeque<NetEvent>>,
    /// True while a wake has been sent and `drain` has not run since.
    woken: AtomicBool,
    wake: Arc<dyn Fn() + Send + Sync>,
    /// Bytes of terminal data queued but not drained.
    queued_bytes: AtomicUsize,
    drained: Notify,
    registry: Mutex<Registry>,
    closing: AtomicBool,
    /// Last daemon spawn per home (rate limit, shared by all connections).
    spawns: Mutex<HashMap<std::path::PathBuf, std::time::Instant>>,
    /// Request ids (GUI calls and internal calls share one sequence).
    next_id: AtomicU64,
    /// `conn.flow` window asked for on connect (0 = flow control off).
    pub(crate) flow_req: AtomicU32,
    /// Native SSH servers (net/ssh.rs).
    ssh: ssh::SshState,
    #[cfg(test)]
    peak_bytes: AtomicUsize,
}

/// Bytes of terminal data in an event: the readers wait when there are too many.
fn waiting(ev: &NetEvent) -> usize {
    match ev {
        NetEvent::Output { data, .. } | NetEvent::Snapshot { data, .. } => data.len(),
        NetEvent::Lines(l) => l.data.len(),
        _ => 0,
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic while holding one of these locks leaves plain data behind; keep going.
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn offline() -> RpcError {
    RpcError {
        code: ErrorCode::Internal,
        message: "offline".into(),
    }
}

impl Shared {
    /// Queue a batch of events under one lock; merges consecutive Output of the same server+pane.
    pub(crate) fn push_batch(&self, events: &mut Vec<NetEvent>) {
        if events.is_empty() || self.closing.load(Ordering::Relaxed) {
            events.clear();
            return;
        }
        let mut added = 0usize;
        let need_wake = {
            let mut q = lock(&self.queue);
            for ev in events.drain(..) {
                match ev {
                    NetEvent::Output { server, pane, data } => {
                        added += data.len();
                        if let Some(NetEvent::Output {
                            server: s,
                            pane: p,
                            data: d,
                        }) = q.back_mut()
                            && *p == pane
                            && *s == server
                        {
                            d.extend_from_slice(&data);
                            continue;
                        }
                        q.push_back(NetEvent::Output { server, pane, data });
                    }
                    other => {
                        added += waiting(&other);
                        q.push_back(other);
                    }
                }
            }
            if added > 0 {
                let _now = self.queued_bytes.fetch_add(added, Ordering::AcqRel) + added;
                #[cfg(test)]
                self.peak_bytes.fetch_max(_now, Ordering::Relaxed);
            }
            !self.woken.swap(true, Ordering::AcqRel)
        };
        if need_wake {
            (self.wake)();
        }
    }

    pub(crate) fn push(&self, ev: NetEvent) {
        let mut v = vec![ev];
        self.push_batch(&mut v);
    }

    /// Wait until queued output is at or below the limit (or return at once if it already is).
    /// `flow`: the connection is flow-controlled (a higher limit, see the module docs).
    pub(crate) async fn wait_for_room(&self, flow: bool) {
        let limit = if flow {
            FLOW_BACKPRESSURE_LIMIT
        } else {
            BACKPRESSURE_LIMIT
        };
        loop {
            let notified = self.drained.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.queued_bytes.load(Ordering::Acquire) <= limit {
                return;
            }
            notified.await;
        }
    }

    /// Register a live connection. Fails (returns false) if this task generation is stale.
    pub(crate) fn register(
        &self,
        server: &str,
        gen_id: u64,
        tx: mpsc::UnboundedSender<Outgoing>,
        flow: Arc<AtomicU32>,
        typed: Arc<Notify>,
    ) -> bool {
        let mut r = lock(&self.registry);
        if r.gens.get(server) != Some(&gen_id) {
            return false;
        }
        r.live.insert(
            server.to_string(),
            Live {
                gen_id,
                tx,
                flow,
                typed,
                pending: HashSet::new(),
                internal: HashMap::new(),
            },
        );
        true
    }

    /// A call from the net thread; the answer comes back on the returned receiver (Err offline when the
    /// connection drops first). None when not connected.
    pub(crate) fn call_internal(
        &self,
        server: &str,
        method: &str,
        params: serde_json::Value,
    ) -> Option<Reply> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let text = serde_json::to_string(&lb_proto::Request {
            id,
            method: method.to_string(),
            params,
        })
        .ok()?;
        let (tx, rx) = tokio::sync::oneshot::channel();
        let mut r = lock(&self.registry);
        let l = r.live.get_mut(server)?;
        l.tx.send(Outgoing::Json(text)).ok()?;
        l.internal.insert(id, tx);
        Some(rx)
    }

    /// An internal call's answer; true if it was one (then it is consumed here).
    pub(crate) fn take_internal(
        &self,
        server: &str,
        gen_id: u64,
        id: u64,
        result: &mut Option<Result<serde_json::Value, RpcError>>,
    ) -> bool {
        let tx = {
            let mut r = lock(&self.registry);
            match r.live.get_mut(server) {
                Some(l) if l.gen_id == gen_id => l.internal.remove(&id),
                _ => None,
            }
        };
        match (tx, result.take()) {
            (Some(tx), Some(res)) => {
                let _ = tx.send(res);
                true
            }
            (_, res) => {
                *result = res;
                false
            }
        }
    }

    /// Remove a live connection (if it is still this generation) and fail its pending calls.
    pub(crate) fn unregister(&self, server: &str, gen_id: u64) {
        let live = {
            let mut r = lock(&self.registry);
            match r.live.get(server) {
                Some(l) if l.gen_id == gen_id => r.live.remove(server),
                _ => None,
            }
        };
        if let Some(l) = live {
            self.fail_pending(server, l);
        }
    }

    fn fail_pending(&self, server: &str, live: Live) {
        let mut ids: Vec<u64> = live.pending.into_iter().collect();
        ids.sort_unstable();
        let mut evs: Vec<NetEvent> = ids
            .into_iter()
            .map(|id| NetEvent::Response {
                server: server.to_string(),
                id,
                result: Err(offline()),
            })
            .collect();
        self.push_batch(&mut evs);
    }

    /// A response arrived: true if `id` was pending on this connection (then deliver it).
    pub(crate) fn take_pending(&self, server: &str, gen_id: u64, id: u64) -> bool {
        let mut r = lock(&self.registry);
        match r.live.get_mut(server) {
            Some(l) if l.gen_id == gen_id => l.pending.remove(&id),
            _ => false,
        }
    }

    /// Whether `gen_id` is still the configured connection for `server` (not replaced/disconnected).
    pub(crate) fn is_current(&self, server: &str, gen_id: u64) -> bool {
        lock(&self.registry).gens.get(server) == Some(&gen_id)
    }

    pub(crate) fn is_closing(&self) -> bool {
        self.closing.load(Ordering::Relaxed)
    }

    pub(crate) fn may_spawn(&self, home: &std::path::Path) -> bool {
        let mut s = lock(&self.spawns);
        let now = std::time::Instant::now();
        match s.get(home) {
            Some(t) if now.duration_since(*t) < std::time::Duration::from_secs(5) => false,
            _ => {
                s.insert(home.to_path_buf(), now);
                true
            }
        }
    }
}

enum Cmd {
    Connect {
        id: ServerId,
        gen_id: u64,
        ep: Endpoint,
    },
    Disconnect {
        id: ServerId,
    },
    Upload {
        server: ServerId,
        id: u64,
        path: std::path::PathBuf,
        name: String,
    },
}

pub struct Net {
    shared: Arc<Shared>,
    cmd: Option<mpsc::UnboundedSender<Cmd>>,
    thread: Option<JoinHandle<()>>,
    next_gen: AtomicU64,
}

impl Net {
    /// Spawns ONE background thread running a tokio current_thread runtime; each connection is a task.
    /// `wake` is called (from the net thread) when new events become available. Coalesced: called only when
    /// the queue goes from "drained" to "has events".
    pub fn start(wake: Arc<dyn Fn() + Send + Sync>) -> Net {
        let shared = Arc::new(Shared {
            queue: Mutex::new(VecDeque::new()),
            woken: AtomicBool::new(false),
            wake,
            queued_bytes: AtomicUsize::new(0),
            drained: Notify::new(),
            registry: Mutex::new(Registry::default()),
            closing: AtomicBool::new(false),
            spawns: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            flow_req: AtomicU32::new(flow_request().unwrap_or(0)),
            ssh: ssh::SshState::default(),
            #[cfg(test)]
            peak_bytes: AtomicUsize::new(0),
        });
        let (tx, rx) = mpsc::unbounded_channel();
        let sh = shared.clone();
        let thread = std::thread::Builder::new()
            .name("ladybird-net".into())
            .spawn(move || run_thread(sh, rx));
        let thread = match thread {
            Ok(t) => Some(t),
            Err(e) => {
                lb_common::errln!("ladybird: cannot start network thread: {e}");
                None
            }
        };
        Net {
            shared,
            cmd: Some(tx),
            thread,
            next_gen: AtomicU64::new(1),
        }
    }

    /// Start (or replace) a connection. Reconnects forever with backoff 100 ms doubling to 5 s (reset after a
    /// successful connect); emits Disconnected{retry_in_ms} on each failure/drop and Connected on success.
    pub fn connect(&self, id: ServerId, ep: Endpoint) {
        let gen_id = self.next_gen.fetch_add(1, Ordering::Relaxed);
        let old = {
            let mut r = lock(&self.shared.registry);
            r.gens.insert(id.clone(), gen_id);
            r.live.remove(&id)
        };
        if let Some(l) = old {
            self.shared.fail_pending(&id, l);
        }
        if let Some(c) = &self.cmd {
            let _ = c.send(Cmd::Connect { id, gen_id, ep });
        }
    }

    pub fn disconnect(&self, id: &str) {
        let old = {
            let mut r = lock(&self.shared.registry);
            r.gens.remove(id);
            r.live.remove(id)
        };
        if let Some(l) = old {
            self.shared.fail_pending(id, l);
        }
        if let Some(c) = &self.cmd {
            let _ = c.send(Cmd::Disconnect { id: id.to_string() });
        }
        // Native SSH: stop its port forwards (a later connect starts them again).
        self.ssh_stop_forwards(id);
    }

    /// Send a JSON request {"id","method","params"}; returns the id (unique per Net, from 1). If the server is
    /// not connected, a Response with Err(RpcError{code: Internal, message: "offline"}) is queued instead.
    pub fn call(&self, server: &str, method: &str, params: serde_json::Value) -> u64 {
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed);
        let req = lb_proto::Request {
            id,
            method: method.to_string(),
            params,
        };
        let sent = match serde_json::to_string(&req) {
            Ok(text) => {
                let mut r = lock(&self.shared.registry);
                match r.live.get_mut(server) {
                    Some(l) if l.tx.send(Outgoing::Json(text)).is_ok() => {
                        l.pending.insert(id);
                        true
                    }
                    _ => false,
                }
            }
            Err(_) => false,
        };
        if !sent {
            self.shared.push(NetEvent::Response {
                server: server.to_string(),
                id,
                result: Err(offline()),
            });
        }
        id
    }

    /// Upload a local file to `server`'s uploads/ dir in chunks (`fs.upload` with `upload_id`/`more`),
    /// read and encoded off the GUI thread, a few chunks in flight. Any size up to the server's cap
    /// (512 MiB). Returns an id; progress and the result arrive as `NetEvent::Upload`.
    pub fn upload(&self, server: &str, path: std::path::PathBuf, name: String) -> u64 {
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed);
        let sent = self.cmd.as_ref().is_some_and(|c| {
            c.send(Cmd::Upload {
                server: server.to_string(),
                id,
                path,
                name: name.clone(),
            })
            .is_ok()
        });
        if !sent {
            self.shared.push(NetEvent::Upload {
                server: server.to_string(),
                id,
                name,
                sent: 0,
                total: 0,
                result: Some(Err("offline".into())),
            });
        }
        id
    }

    /// Send pane input as a binary frame (kind 2, pane number, bytes). Dropped silently when offline.
    pub fn input(&self, server: &str, pane: u32, bytes: &[u8]) {
        let r = lock(&self.shared.registry);
        if let Some(l) = r.live.get(server) {
            let mut payload = Vec::new();
            lb_proto::frame::encode_data(lb_proto::frame::KIND_INPUT, pane, bytes, &mut payload);
            let _ = l.tx.send(Outgoing::Binary(payload));
            l.typed.notify_one();
        }
    }

    /// Non-blocking: move all queued events into `out` (append). Consecutive Output events for the same
    /// server+pane are already merged into one Vec.
    pub fn drain(&self, out: &mut Vec<NetEvent>) {
        let mut freed = 0usize;
        {
            let mut q = lock(&self.shared.queue);
            self.shared.woken.store(false, Ordering::Release);
            out.reserve(q.len());
            for ev in q.drain(..) {
                freed += waiting(&ev);
                out.push(ev);
            }
        }
        if freed > 0 {
            let before = self.shared.queued_bytes.fetch_sub(freed, Ordering::AcqRel);
            let after = before - freed;
            if (before > BACKPRESSURE_LIMIT && after <= BACKPRESSURE_LIMIT)
                || (before > FLOW_BACKPRESSURE_LIMIT && after <= FLOW_BACKPRESSURE_LIMIT)
            {
                self.shared.drained.notify_waiters();
            }
        }
    }

    /// The `conn.flow` window to ask for on the next connects (None = flow control off).
    #[cfg(test)] // the GUI uses LB_FLOW / LB_FLOW_WINDOW
    pub fn set_flow_request(&self, window: Option<u32>) {
        self.shared
            .flow_req
            .store(window.unwrap_or(0), Ordering::Release);
    }

    /// Flow-control credit handle for `server`'s pane (see [`Acker`]); None when offline. Bound
    /// to the current connection: after a reconnect, get a new one.
    pub fn acker(&self, server: &str, pane: u32) -> Option<Acker> {
        let r = lock(&self.shared.registry);
        let l = r.live.get(server)?;
        Some(Acker {
            inner: Arc::new(AckInner {
                tx: l.tx.clone(),
                flow: l.flow.clone(),
                pane,
                pending: AtomicUsize::new(0),
            }),
        })
    }

    /// The flow-control window `server` granted (0 = off, legacy server, or offline).
    pub fn flow_window(&self, server: &str) -> u32 {
        lock(&self.shared.registry)
            .live
            .get(server)
            .map_or(0, |l| l.flow.load(Ordering::Acquire))
    }

    /// Output bytes queued but not yet drained.
    #[cfg(test)]
    pub fn queued_output_bytes(&self) -> usize {
        self.shared.queued_bytes.load(Ordering::Acquire)
    }

    /// Whether `server` currently has a live connection.
    #[cfg(test)]
    pub fn is_connected(&self, server: &str) -> bool {
        lock(&self.shared.registry).live.contains_key(server)
    }
}

impl Drop for Net {
    fn drop(&mut self) {
        self.shared.closing.store(true, Ordering::Relaxed);
        self.cmd = None; // closes the command channel: the manager loop ends
        self.shared.drained.notify_waiters();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn run_thread(shared: Arc<Shared>, mut rx: mpsc::UnboundedReceiver<Cmd>) {
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            lb_common::errln!("ladybird: cannot start network runtime: {e}");
            return;
        }
    };
    rt.block_on(async move {
        let mut tasks: HashMap<ServerId, tokio::task::JoinHandle<()>> = HashMap::new();
        while let Some(cmd) = rx.recv().await {
            match cmd {
                Cmd::Connect { id, gen_id, ep } => {
                    if let Some(old) = tasks.remove(&id) {
                        old.abort();
                    }
                    let task = tokio::spawn(conn::run(shared.clone(), id.clone(), gen_id, ep));
                    tasks.insert(id, task);
                }
                Cmd::Disconnect { id } => {
                    if let Some(old) = tasks.remove(&id) {
                        old.abort();
                    }
                }
                Cmd::Upload {
                    server,
                    id,
                    path,
                    name,
                } => {
                    tokio::spawn(upload::run(shared.clone(), server, id, path, name));
                }
            }
            tasks.retain(|_, t| !t.is_finished());
        }
        for (_, t) in tasks.drain() {
            t.abort();
        }
    });
    // Dropping the runtime drops every remaining task (and closes their sockets).
    drop(rt);
}
