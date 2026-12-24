//! Per-connection outgoing queue.
//!
//! PTY reader threads push terminal data here without ever blocking: when a client is slow and
//! its queued data passes [`DATA_LIMIT`], further data for that pane is dropped and the pane is
//! behind: a fresh snapshot is made for it. Control messages (responses, events) are never dropped.
//!
//! Per-pane flow control (`conn.flow`, binary kind 5 acks; ARCHITECTURE "Wire protocol"): once a
//! client turns it on, each pane may have a window of output bytes in flight (queued here or
//! written to the socket, not acked yet). Output beyond that waits in the pane's own hold, not in
//! the shared queue, and is released as acks arrive, so one flooding pane never sits in front of
//! another pane's echo or of control messages. With flow control on, the shared [`DATA_LIMIT`]
//! does not apply (every pane is bounded on its own).
//!
//! What is in flight or held is old by the time the client shows it: a prompt after ctrl+c comes
//! behind all of it. So both are kept to about what the client takes in a second, measured by its
//! acks while the pane waits for them ([`Meter`]). A pane whose hold passes that drops it and is
//! behind. Its snapshot counts as in flight too and waits until at most half the window is.

use bytes::Bytes;
use lb_proto::frame::{FLOW_WINDOW_MAX, FLOW_WINDOW_MIN};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

/// Max terminal bytes queued per connection before we switch to resync.
pub const DATA_LIMIT: usize = 4 << 20;
/// Most event bytes queued for one connection. A client that stops reading (`lb events | less`, a
/// suspended window) would otherwise grow the server without limit; past this it is dropped, and
/// a client that is still alive reconnects and starts from a fresh state.
pub const EVENT_LIMIT: usize = 16 << 20;
/// Flow control: most output held per pane (beyond its window) before it resyncs instead. A
/// client that takes less than this in a second is a slow one, and gets less.
pub const HELD_LIMIT: usize = DATA_LIMIT;
/// Pieces of held output that comes from the server before (`handover`): about what a read brings.
#[cfg(unix)]
const HELD_PIECE: usize = 16 << 10;
/// The least a pane may have in flight, and may hold.
const LEAST: usize = FLOW_WINDOW_MIN as usize;
/// A client's speed is measured over at least this long.
const SPAN: Duration = Duration::from_millis(250);
/// A client may ack as late as it likes. One that says nothing for this long, and for twice as long
/// as its bytes should take, gets the whole window it was granted, and after twice that more.
const PATIENCE: Duration = Duration::from_secs(5);
/// Flow control window when `conn.flow` names none.
pub const FLOW_WINDOW_DEFAULT: usize = 2 << 20;
/// Snapshots below this are sent as they are, compression asked for or not.
const DEFLATE_MIN: usize = 4096;
/// The largest snapshot in one frame, and as text in an answer. Above `MAX_FRAME` a client gives up
/// the connection. Numbered lines come in as many frames as it takes, but nobody has to wait for more
/// than that at once: the client asks for the older ones.
const MOST_IN_FRAME: usize = 15 << 20;
const MOST_IN_ANSWER: usize = 11 << 20;
const MOST_NUMBERED: usize = 4 << 20;

pub enum Out {
    Json(Arc<str>),
    Data(u32, Bytes),
    /// Reset + snapshot bytes for a pane (after overflow).
    Snapshot(u32, Vec<u8>),
    /// The same, compressed (`conn.binary {"deflate": true}`).
    SnapshotZ(u32, Vec<u8>),
    /// Lines with their numbers (`conn.binary {"lines": true}`), instead of both.
    Lines(Lines),
    /// A WebSocket ping, for a page ([`ConnQueue::watch`]); the browser answers it by itself.
    Ping,
}

/// A snapshot, or lines of the scrollback, on the way to a client.
pub struct Snapshot {
    pub data: Packed,
    /// The number of its first line, and of the oldest one there is.
    pub first: i64,
    pub oldest: i64,
    /// Columns and rows of the terminal it is for.
    pub size: (u16, u16),
}

/// The same as binary kind 7.
pub struct Lines {
    pub pane: u32,
    /// The request that asked for them; 0: the pane starts anew with them.
    pub re: u64,
    pub lines: Snapshot,
    /// A part of the scrollback, which the client does not ack.
    pub older: bool,
}

impl Lines {
    pub fn frame(&self) -> lb_proto::frame::Lines<'_> {
        lb_proto::frame::Lines {
            re: self.re,
            first: self.lines.first,
            oldest: self.lines.oldest,
            size: self.lines.size,
            deflated: matches!(self.lines.data, Packed::Deflated(_)),
            more: false,
            bytes: self.lines.data.bytes(),
        }
    }
}

impl Out {
    /// The pane whose terminal starts anew with this, or which it is a part of, and how much of it
    /// counts as in flight.
    fn snapshot_of(&self) -> Option<(u32, usize)> {
        match self {
            Out::Snapshot(p, b) | Out::SnapshotZ(p, b) => Some((*p, b.len())),
            Out::Lines(l) => Some((l.pane, if l.older { 0 } else { l.lines.data.size() })),
            _ => None,
        }
    }
}

#[derive(Default)]
struct Q {
    items: VecDeque<Out>,
    data_bytes: usize,
    /// Bytes of queued events ([`EVENT_LIMIT`]).
    event_bytes: usize,
    /// The queued `state.changed`, if any: each one is the whole state, so a newer one replaces it.
    state: Option<Arc<str>>,
    resync: HashMap<u32, Resync>,
    /// Per-pane flow control; None = off (legacy clients).
    flow: Option<Flow>,
}

#[derive(Default)]
struct Resync {
    /// Output was dropped, and more is, until there is a snapshot of all of it.
    behind: bool,
    /// The snapshot is being made.
    making: bool,
    last: Option<Instant>,
}

struct Flow {
    /// The most a pane may have in flight, as granted.
    window: usize,
    /// History lines the client wants in a snapshot at most. One that says so can do with fewer
    /// when they would take long, and asks for the others when it needs them.
    lines: Option<usize>,
    panes: HashMap<u32, PaneFlow>,
}

struct PaneFlow {
    /// Bytes queued or sent and not acked yet.
    inflight: usize,
    /// The most there may be for now.
    window: usize,
    /// Output waiting for credit, in order.
    held: VecDeque<Bytes>,
    held_bytes: usize,
    meter: Meter,
    /// How long to wait for an ack.
    patience: Duration,
    /// Size of the last snapshot, as sent.
    snapshot: usize,
}

/// How fast a client takes a pane's output. Its acks say so only while the pane waits for them;
/// otherwise they tell how much there was to take.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Meter {
    /// Waiting for an ack since then. Another server begins to count for itself: while they change, nobody can
    /// ack anything.
    #[serde(skip)]
    since: Option<Instant>,
    /// In this span: time spent waiting, and bytes acked meanwhile.
    time: Duration,
    acked: usize,
    /// Bytes a second in the last whole span and in the one before. The higher one counts: a fast
    /// client may be busy with something else for a moment.
    rates: [Option<usize>; 2],
}

impl Meter {
    fn per_second(&self) -> usize {
        (self.acked as u128 * 1000 / self.time.as_millis().max(1)) as usize
    }

    /// What this span comes to if nothing more is acked in it: the client takes that much at least.
    fn so_far(&self) -> usize {
        self.acked * (1000 / SPAN.as_millis() as usize)
    }

    fn rate(&self) -> Option<usize> {
        let whole = self.rates.into_iter().flatten().max()?;
        Some(whole.max(self.so_far()))
    }

    /// The speed as far as it is known by now.
    fn guess(&self) -> Option<usize> {
        self.rate()
            .or_else(|| (self.acked > 0).then(|| self.per_second()))
    }

    /// Count the time up to now, if it is waited.
    fn count(&mut self, now: Instant) {
        if let Some(t) = &mut self.since {
            self.time += now.saturating_duration_since(*t);
            *t = now;
        }
    }

    /// True at the end of a span.
    fn acked(&mut self, bytes: usize, now: Instant) -> bool {
        self.count(now);
        if self.since.is_none() {
            return false;
        }
        self.acked += bytes;
        let whole = self.time >= SPAN;
        if whole {
            self.rates = [Some(self.per_second()), self.rates[0]];
            (self.time, self.acked) = (Duration::ZERO, 0);
        }
        whole
    }
}

/// The window a pane starts with: on a slow link the first flood would fill the whole one before
/// anything is known about it. It grows as soon as acks show that the client takes more. A client
/// that can do with fewer lines ([`Flow::lines`]) has reason to expect such a link.
fn first_window(granted: usize, lines: Option<usize>) -> usize {
    match lines {
        Some(_) => LEAST,
        None => (granted / 4).max(LEAST),
    }
}

impl PaneFlow {
    fn new(granted: usize, lines: Option<usize>) -> PaneFlow {
        PaneFlow {
            inflight: 0,
            window: first_window(granted, lines),
            held: VecDeque::new(),
            held_bytes: 0,
            meter: Meter::default(),
            patience: PATIENCE,
            snapshot: 0,
        }
    }

    fn acked(&mut self, bytes: usize, granted: usize, now: Instant) {
        // Late acks for an earlier attachment say nothing about this one.
        let bytes = bytes.min(self.inflight);
        self.inflight -= bytes;
        self.patience = PATIENCE;
        let whole = self.meter.acked(bytes, now);
        let least = if whole { LEAST } else { self.window };
        let rate = self.meter.rate().unwrap_or(self.meter.so_far());
        self.window = rate.max(least).min(granted);
    }

    /// To be called after every change: does the pane wait for the client?
    fn note(&mut self, behind: bool, now: Instant) {
        let waits = match behind {
            true => !self.has_room(),
            false => !self.held.is_empty(),
        };
        if waits {
            self.meter.since.get_or_insert(now);
        } else if behind {
            // It is the server's turn, to make a snapshot.
            self.meter.count(now);
            self.meter.since = None;
        } else {
            // All is well, and by the next time the phone may be in another network.
            self.meter = Meter::default();
        }
    }

    /// The most output to hold. A snapshot of the size of the last one would not be there any
    /// sooner than as much output.
    fn hold(&self) -> usize {
        match self.meter.rate() {
            Some(rate) => rate.max(self.snapshot).clamp(LEAST, HELD_LIMIT),
            None => HELD_LIMIT,
        }
    }

    /// Room for a snapshot?
    fn has_room(&self) -> bool {
        self.inflight <= self.window / 2
    }

    /// How much longer to wait for an ack. `None` when the pane does not wait for one, zero when
    /// this client acks late: it then has its whole window.
    fn late(&mut self, granted: usize, now: Instant) -> Option<Duration> {
        let since = self.meter.since?;
        let speed = self.meter.guess().unwrap_or(usize::MAX).max(1);
        let takes = Duration::from_secs_f64(2.0 * self.inflight as f64 / speed as f64);
        let left = self
            .patience
            .max(takes)
            .saturating_sub(now.saturating_duration_since(since));
        if left.is_zero() {
            self.meter.count(now);
            self.patience *= 2;
            self.window = granted;
        }
        Some(left)
    }
}

/// A snapshot on its way to a client ([`ConnQueue::pack`]).
pub enum Packed {
    Plain(Vec<u8>),
    Deflated(Vec<u8>),
}

impl Packed {
    pub fn bytes(&self) -> &[u8] {
        match self {
            Packed::Plain(s) | Packed::Deflated(s) => s,
        }
    }

    pub fn size(&self) -> usize {
        self.bytes().len()
    }
}

/// The most history a client that attaches wants, and the size of a snapshot above which it can
/// wait for some of it.
#[derive(Clone, Copy)]
pub struct Most {
    pub lines: usize,
    pub bytes: usize,
}

/// What a snapshot for a client may hold ([`ConnQueue::plan`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plan {
    /// Bytes of output that is not parsed yet. With more than that the pane stays behind.
    pub output: usize,
    /// Lines of history.
    pub lines: usize,
    /// Its size as sent, as long as leaving out history helps.
    pub bytes: usize,
    /// Its size in any case: pictures are left out too.
    pub frame: usize,
}

impl Plan {
    pub const ALL: Plan = Plan {
        output: usize::MAX,
        lines: usize::MAX,
        bytes: usize::MAX,
        frame: usize::MAX,
    };

    /// Whether the client may take its time, so that it is worth waiting for a better snapshot.
    pub fn slow(&self) -> bool {
        self.output < usize::MAX
    }
}

impl Q {
    fn is_behind(&self, pane: u32) -> bool {
        self.resync.get(&pane).is_some_and(|r| r.behind)
    }

    /// Too far behind: drop what waits. Only a snapshot helps.
    fn fall_behind(&mut self, pane: u32, now: Instant) {
        self.purge(pane, false);
        self.resync.entry(pane).or_default().behind = true;
        self.note(pane, now);
    }

    /// `lines`: what the client wants at most, if it says so ([`Flow::lines`]).
    fn plan(&self, pane: u32, lines: Option<usize>) -> Plan {
        let pf = self.flow.as_ref().and_then(|f| f.panes.get(&pane));
        let most = lines.unwrap_or(usize::MAX);
        match pf.and_then(|pf| pf.meter.guess()) {
            Some(speed) if speed < HELD_LIMIT => Plan {
                output: speed.max(LEAST),
                lines: most,
                bytes: match lines {
                    Some(_) => (speed / 2).max(LEAST / 8),
                    None => usize::MAX,
                },
                ..Plan::ALL
            },
            // Its speed is not known yet, and it can do without the output.
            None if lines.is_some() => Plan {
                output: 4 * LEAST,
                lines: most,
                ..Plan::ALL
            },
            _ => Plan {
                lines: most,
                ..Plan::ALL
            },
        }
    }

    fn note(&mut self, pane: u32, now: Instant) {
        let behind = self.is_behind(pane);
        if let Some(pf) = self.flow.as_mut().and_then(|f| f.panes.get_mut(&pane)) {
            pf.note(behind, now);
        }
    }

    /// Remove a pane's queued (not yet taken) Data, and Snapshots too if `snapshots`, plus its
    /// flow-control hold. Queued bytes never reach the client, so they leave its in-flight count.
    fn purge(&mut self, pane: u32, snapshots: bool) {
        let mut freed = 0;
        self.items.retain(|o| match (o, o.snapshot_of()) {
            (Out::Data(p, b), _) if *p == pane => {
                freed += b.len();
                false
            }
            (_, Some((p, n))) if snapshots && p == pane => {
                freed += n;
                false
            }
            _ => true,
        });
        self.data_bytes = self.data_bytes.saturating_sub(freed);
        if let Some(pf) = self.flow.as_mut().and_then(|f| f.panes.get_mut(&pane)) {
            pf.inflight = pf.inflight.saturating_sub(freed);
            pf.held.clear();
            pf.held_bytes = 0;
        }
    }

    /// Move a pane's held output into the queue while it has credit. True if any moved.
    fn release(&mut self, pane: u32) -> bool {
        let Some(f) = self.flow.as_mut() else {
            return false;
        };
        let Some(pf) = f.panes.get_mut(&pane) else {
            return false;
        };
        let mut any = false;
        while pf.inflight < pf.window {
            let Some(b) = pf.held.pop_front() else {
                break;
            };
            pf.held_bytes -= b.len();
            pf.inflight += b.len();
            self.data_bytes += b.len();
            self.items.push_back(Out::Data(pane, b));
            any = true;
        }
        any
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Filter {
    /// None = every kind.
    pub kinds: Option<HashSet<String>>,
    pub session: Option<String>,
}

impl Filter {
    pub fn wants(&self, kind: &str) -> bool {
        self.kinds.as_ref().is_none_or(|k| k.contains(kind))
    }
}

/// What the two tasks of a connection had in their hands when they stopped, for another server to go on
/// with (`handover`), or for them.
#[derive(Default)]
pub struct Parked {
    /// Read, but not used: from the beginning of a frame.
    pub unread: Vec<u8>,
    /// Frames that are not written yet, in order. A part of the first one may be.
    pub unsent: VecDeque<Bytes>,
}

/// A request that takes as long as it takes: others on this connection do not wait for it, and another
/// server could take it over.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Open {
    /// `wait`.
    Wait(crate::api::Waiting),
    /// `server.restart`: the next server answers it.
    Restart,
    /// `tcp.forward`, still connecting.
    Connect,
}

pub struct ConnQueue {
    pub id: u64,
    q: Mutex<Q>,
    notify: Notify,
    gone: Notify,
    pub binary: AtomicBool,
    /// Send snapshots compressed (clients on another computer).
    pub deflate: AtomicBool,
    /// Send them as numbered lines ([`Out::Lines`]), for a client that keeps what it has and asks
    /// for the older ones when it needs them.
    pub numbered: AtomicBool,
    pub closed: AtomicBool,
    pub filter: Mutex<Option<Filter>>,
    /// Pane numbers attached by this connection.
    pub attached: Mutex<HashSet<u32>>,
    /// Set when the connection authenticated with a share token (None = owner).
    pub grant: std::sync::OnceLock<crate::share::Grant>,
    /// The proxy name this connection came in by (hosts.rs); None = straight to the listener.
    pub via: std::sync::OnceLock<String>,
    /// A page: when something last came from it. None for every other client.
    heard: Mutex<Option<Instant>>,
    /// Nothing for so long that it no longer counts as present (`share::page_beat`).
    pub away: AtomicBool,
    /// Requests by their number.
    pub open: Mutex<BTreeMap<u64, Open>>,
    pub parked: Mutex<Parked>,
    /// The descriptor of a client on the Unix socket, which another program can go on with.
    #[cfg(unix)]
    pub fd: std::sync::OnceLock<std::os::fd::RawFd>,
    /// Its connections to this computer's own ports.
    pub mux: std::sync::OnceLock<std::sync::Weak<crate::tcpfwd::TcpMux>>,
}

/// Snapshots for a pane that is behind start at least this long after one another: a client too
/// slow for its output gets one now and then instead of a stream of them.
pub const RESYNC_GAP: Duration = Duration::from_millis(500);

impl ConnQueue {
    pub fn new(id: u64) -> Arc<ConnQueue> {
        Arc::new(ConnQueue {
            id,
            q: Mutex::new(Q::default()),
            notify: Notify::new(),
            gone: Notify::new(),
            binary: AtomicBool::new(false),
            deflate: AtomicBool::new(false),
            numbered: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            filter: Mutex::new(None),
            attached: Mutex::new(HashSet::new()),
            grant: std::sync::OnceLock::new(),
            via: std::sync::OnceLock::new(),
            heard: Mutex::new(None),
            away: AtomicBool::new(false),
            open: Mutex::default(),
            parked: Mutex::default(),
            #[cfg(unix)]
            fd: std::sync::OnceLock::new(),
            mux: std::sync::OnceLock::new(),
        })
    }

    /// The connection as `part` has it, which another server had until now.
    #[cfg(unix)]
    pub(crate) fn take_over(part: &crate::handover::doc::ConnPart, data: &[u8]) -> Arc<ConnQueue> {
        let c = ConnQueue::new(part.id);
        c.binary.store(part.binary, Ordering::Relaxed);
        c.deflate.store(part.deflate, Ordering::Relaxed);
        c.numbered.store(part.numbered, Ordering::Relaxed);
        *c.filter.lock() = part.filter.clone();
        *c.attached.lock() = part.attached.iter().copied().collect();
        let now = Instant::now();
        let mut q = c.q.lock();
        q.flow = part.flow.as_ref().map(|f| Flow {
            window: f.window,
            lines: f.lines,
            panes: HashMap::new(),
        });
        for p in part.flow.iter().flat_map(|f| &f.panes) {
            let held = p.held.of(data);
            let mut pf = PaneFlow::new(p.window, None);
            pf.inflight = p.inflight;
            pf.window = p.window;
            pf.meter = p.meter.clone();
            pf.patience = p.patience;
            pf.snapshot = p.snapshot;
            pf.held_bytes = held.len();
            // In pieces again: each goes as a whole, and there is seldom room for all of it.
            let held = Bytes::copy_from_slice(held);
            let pieces = (0..held.len()).step_by(HELD_PIECE);
            pf.held
                .extend(pieces.map(|i| held.slice(i..held.len().min(i + HELD_PIECE))));
            if let Some(f) = q.flow.as_mut() {
                f.panes.insert(p.pane, pf);
            }
        }
        for &pane in &part.behind {
            q.resync.entry(pane).or_default().behind = true;
        }
        for p in part.flow.iter().flat_map(|f| &f.panes) {
            q.note(p.pane, now);
        }
        drop(q);
        c
    }

    /// How much of each pane is on its way to this client, and which panes it needs a snapshot of.
    #[cfg(unix)]
    pub(crate) fn hand_over_flow(
        &self,
        blobs: &crate::handover::doc::Blobs,
    ) -> (Option<crate::handover::doc::FlowPart>, Vec<u32>) {
        use crate::handover::doc::{FlowPart, PaneFlowPart};
        let (q, now) = (self.q.lock(), Instant::now());
        let meter = |pf: &PaneFlow| {
            let mut m = pf.meter.clone();
            m.count(now);
            m
        };
        let flow = q.flow.as_ref().map(|f| FlowPart {
            window: f.window,
            lines: f.lines,
            panes: f
                .panes
                .iter()
                .map(|(&pane, pf)| PaneFlowPart {
                    pane,
                    inflight: pf.inflight,
                    window: pf.window,
                    meter: meter(pf),
                    patience: pf.patience,
                    snapshot: pf.snapshot,
                    held: blobs.add(pf.held.iter().flat_map(|b| b.iter().copied()).collect()),
                })
                .collect(),
        });
        let behind = q.resync.iter().filter(|(_, r)| r.behind);
        (flow, behind.map(|(&p, _)| p).collect())
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Relaxed)
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
        self.notify.notify_one();
        self.gone.notify_one();
    }

    /// Resolves once the connection is closed (one waiter: the task that reads from it).
    pub async fn gone(&self) {
        while !self.is_closed() {
            self.gone.notified().await;
        }
    }

    /// This is a page. A phone that sleeps or loses its network does not say goodbye, so it is
    /// pinged, and what comes back is noted.
    pub fn watch(&self) {
        *self.heard.lock() = Some(Instant::now());
    }

    /// Something came in. True when the client had counted as away.
    pub fn hear(&self) -> bool {
        match self.heard.lock().as_mut() {
            Some(t) => {
                *t = Instant::now();
                self.away.swap(false, Ordering::Relaxed)
            }
            None => false,
        }
    }

    /// How long a page has been silent; None for other clients.
    pub fn silent(&self) -> Option<Duration> {
        self.heard.lock().map(|t| t.elapsed())
    }

    pub fn ping(&self) {
        if !self.is_closed() {
            self.q.lock().items.push_back(Out::Ping);
            self.notify.notify_one();
        }
    }

    pub fn push_json(&self, msg: Arc<str>) {
        if self.is_closed() {
            return;
        }
        self.q.lock().items.push_back(Out::Json(msg));
        self.notify.notify_one();
    }

    /// Queue an event. `whole_state`: a `state.changed`, which replaces one still queued.
    pub fn push_event(&self, msg: Arc<str>, whole_state: bool) {
        if self.is_closed() {
            return;
        }
        let mut q = self.q.lock();
        if whole_state && let Some(old) = q.state.take() {
            q.items
                .retain(|o| !matches!(o, Out::Json(m) if Arc::ptr_eq(m, &old)));
            q.event_bytes = q.event_bytes.saturating_sub(old.len());
        }
        if q.event_bytes + msg.len() > EVENT_LIMIT {
            q.items.clear();
            q.event_bytes = 0;
            q.data_bytes = 0;
            drop(q);
            crate::log(&format!(
                "client {}: dropped, it stopped reading events ({} MiB waiting)",
                self.id,
                EVENT_LIMIT >> 20
            ));
            self.close();
            return;
        }
        q.event_bytes += msg.len();
        if whole_state {
            q.state = Some(msg.clone());
        }
        q.items.push_back(Out::Json(msg));
        drop(q);
        self.notify.notify_one();
    }

    /// Never blocks. Called by PTY reader threads with the pane lock held.
    pub fn push_data(&self, pane: u32, data: &Bytes) {
        if self.is_closed() {
            return;
        }
        let mut q = self.q.lock();
        if q.is_behind(pane) {
            return;
        }
        if let Some(f) = q.flow.as_mut() {
            let (granted, lines) = (f.window, f.lines);
            let pf = f
                .panes
                .entry(pane)
                .or_insert_with(|| PaneFlow::new(granted, lines));
            if !pf.held.is_empty() || pf.inflight >= pf.window {
                if pf.held_bytes + data.len() <= pf.hold() {
                    pf.held_bytes += data.len();
                    pf.held.push_back(data.clone());
                    if pf.meter.since.is_none() {
                        pf.note(false, Instant::now());
                    }
                    return;
                }
                q.fall_behind(pane, Instant::now());
                drop(q);
                self.notify.notify_one();
                return;
            }
            pf.inflight += data.len();
        } else if q.data_bytes + data.len() > DATA_LIMIT {
            q.fall_behind(pane, Instant::now());
            drop(q);
            self.notify.notify_one();
            return;
        }
        q.data_bytes += data.len();
        q.items.push_back(Out::Data(pane, data.clone()));
        drop(q);
        self.notify.notify_one();
    }

    /// Turn per-pane flow control on (or change its window); returns the window granted
    /// (clamped to `lb_proto::frame::FLOW_WINDOW_MIN..=FLOW_WINDOW_MAX`). `lines`: [`Flow::lines`].
    pub fn set_flow(&self, window: Option<u64>, lines: Option<usize>) -> usize {
        let w = window.map_or(FLOW_WINDOW_DEFAULT as u64, |w| {
            w.clamp(FLOW_WINDOW_MIN as u64, FLOW_WINDOW_MAX as u64)
        }) as usize;
        let mut q = self.q.lock();
        let f = q.flow.get_or_insert_with(|| Flow {
            window: w,
            lines,
            panes: HashMap::new(),
        });
        (f.window, f.lines) = (w, lines);
        for pf in f.panes.values_mut() {
            pf.window = pf.window.max(first_window(w, lines)).min(w);
        }
        let panes: Vec<u32> = f.panes.keys().copied().collect();
        let mut any = false;
        let now = Instant::now();
        for p in panes {
            any |= q.release(p);
            q.note(p, now);
        }
        drop(q);
        if any {
            self.notify.notify_one();
        }
        w
    }

    /// The client consumed `bytes` of a pane's output (binary kind 5). Unknown panes and acks
    /// beyond what is in flight are clamped; without flow control it is ignored.
    pub fn ack(&self, pane: u32, bytes: u32) {
        self.ack_at(pane, bytes as usize, Instant::now());
    }

    fn ack_at(&self, pane: u32, bytes: usize, now: Instant) {
        let mut q = self.q.lock();
        let behind = q.is_behind(pane);
        let Some(f) = q.flow.as_mut() else { return };
        let granted = f.window;
        let Some(pf) = f.panes.get_mut(&pane) else {
            return;
        };
        pf.acked(bytes, granted, now);
        let wake = if behind {
            pf.has_room()
        } else if pf.held_bytes > pf.hold() {
            // Known by now to be slower than what waits for it.
            q.fall_behind(pane, now);
            true
        } else {
            q.release(pane)
        };
        q.note(pane, now);
        drop(q);
        if wake {
            self.notify.notify_one();
        }
    }

    /// Flow control state of a pane: (in flight, held). Tests and diagnostics.
    #[cfg(test)]
    pub fn flow_state(&self, pane: u32) -> Option<(usize, usize)> {
        let q = self.q.lock();
        let f = q.flow.as_ref()?;
        Some(
            f.panes
                .get(&pane)
                .map_or((0, 0), |p| (p.inflight, p.held_bytes)),
        )
    }

    /// Take everything queued.
    pub fn take(&self, into: &mut VecDeque<Out>) {
        let mut q = self.q.lock();
        std::mem::swap(&mut q.items, into);
        q.data_bytes = 0;
        q.event_bytes = 0;
        q.state = None;
    }

    /// Panes that are behind and get a snapshot now, for the caller to have made
    /// ([`finish_resync`](Self::finish_resync)), and when to ask again. Those that wait for room
    /// are asked for when acks make it.
    pub fn due_resyncs(&self) -> (Vec<u32>, Option<Duration>) {
        self.due_resyncs_at(Instant::now())
    }

    fn due_resyncs_at(&self, now: Instant) -> (Vec<u32>, Option<Duration>) {
        let mut q = self.q.lock();
        let Q { resync, flow, .. } = &mut *q;
        let (mut due, mut late) = (Vec::new(), Vec::new());
        let mut next: Option<Duration> = None;
        let mut later = |d: Duration| next = Some(next.map_or(d, |n| n.min(d)));
        if let Some(f) = flow {
            for (&pane, pf) in &mut f.panes {
                match pf.late(f.window, now) {
                    Some(Duration::ZERO) => late.push(pane),
                    Some(left) => later(left),
                    None => {}
                }
            }
        }
        for (&pane, r) in resync.iter_mut().filter(|(_, r)| r.behind && !r.making) {
            let pf = flow.as_ref().and_then(|f| f.panes.get(&pane));
            if pf.is_some_and(|pf| !pf.has_room()) && !late.contains(&pane) {
                continue;
            }
            let ago = r.last.map(|t| now.saturating_duration_since(t));
            match ago.map_or(Duration::ZERO, |ago| RESYNC_GAP.saturating_sub(ago)) {
                Duration::ZERO => {
                    (r.making, r.last) = (true, Some(now));
                    due.push(pane);
                }
                left => later(left),
            }
        }
        for pane in late {
            q.release(pane);
            q.note(pane, now);
        }
        (due, next)
    }

    /// Whether the client still waits for a snapshot of this pane: attaching gave it one too.
    pub fn is_behind(&self, pane: u32) -> bool {
        self.q.lock().is_behind(pane)
    }

    /// What a snapshot of a pane that is behind may hold.
    pub fn plan(&self, pane: u32) -> Plan {
        let q = self.q.lock();
        let plan = q.plan(pane, q.flow.as_ref().and_then(|f| f.lines));
        self.bounded(plan, MOST_IN_FRAME)
    }

    /// The same for the snapshot that attaching gives, to a client that wants no more than `most`.
    pub fn attach_plan(&self, pane: u32, most: Option<Most>) -> Plan {
        let plan = most.map_or(Plan::ALL, |m| {
            let plan = self.q.lock().plan(pane, Some(m.lines));
            let bytes = plan.bytes.min(m.bytes);
            Plan { bytes, ..plan }
        });
        self.bounded(plan, MOST_IN_ANSWER)
    }

    /// `frame`: the most a client takes at once that gets no numbered lines.
    fn bounded(&self, plan: Plan, frame: usize) -> Plan {
        if self.numbered.load(Ordering::Relaxed) {
            let bytes = plan.bytes.min(MOST_NUMBERED);
            return Plan { bytes, ..plan };
        }
        let bytes = plan.bytes.min(frame);
        Plan {
            bytes,
            frame,
            ..plan
        }
    }

    /// Queue lines that somebody asked for. The answer to that comes after them.
    pub fn push_lines(&self, lines: Lines) {
        if self.is_closed() {
            return;
        }
        let mut q = self.q.lock();
        if !lines.older {
            q.data_bytes += lines.lines.data.size();
        }
        q.items.push_back(Out::Lines(lines));
        drop(q);
        self.notify.notify_one();
    }

    /// The answer to such a `pane.attach` is queued, with a snapshot of `size` bytes, which the
    /// client acks like output. `behind` as in [`finish_resync`](Self::finish_resync).
    pub fn attached(&self, pane: u32, size: usize, behind: bool) {
        let now = Instant::now();
        let mut q = self.q.lock();
        if let Some(f) = q.flow.as_mut() {
            let mut pf = PaneFlow::new(f.window, f.lines);
            pf.inflight = size;
            f.panes.insert(pane, pf);
        }
        if behind {
            let r = q.resync.entry(pane).or_default();
            (r.behind, r.last) = (true, Some(now));
        }
        q.note(pane, now);
        drop(q);
        if behind {
            self.notify.notify_one();
        }
    }

    /// Complete a resync. Must be called with the pane lock held so no data slips in between.
    /// `behind`: output is missing in the snapshot already, so another one has to follow.
    pub fn finish_resync(&self, pane: u32, snapshot: Option<Snapshot>, behind: bool) {
        self.finish_resync_at(pane, snapshot, behind, Instant::now());
    }

    fn finish_resync_at(&self, pane: u32, snapshot: Option<Snapshot>, behind: bool, now: Instant) {
        let mut q = self.q.lock();
        if let Some(r) = q.resync.get_mut(&pane) {
            (r.making, r.behind) = (false, behind);
        }
        if let Some(s) = snapshot {
            let size = s.data.size();
            // Older data and snapshots (and, with flow control, held output) are superseded.
            q.purge(pane, true);
            if let Some(f) = q.flow.as_mut() {
                let (granted, lines) = (f.window, f.lines);
                let pf = f
                    .panes
                    .entry(pane)
                    .or_insert_with(|| PaneFlow::new(granted, lines));
                pf.inflight += size;
                pf.snapshot = size;
            }
            q.data_bytes += size;
            q.items
                .push_back(match (self.numbered.load(Ordering::Relaxed), s) {
                    (true, lines) => Out::Lines(Lines {
                        pane,
                        re: 0,
                        lines,
                        older: false,
                    }),
                    (false, s) => match s.data {
                        Packed::Plain(s) => Out::Snapshot(pane, s),
                        Packed::Deflated(z) => Out::SnapshotZ(pane, z),
                    },
                });
        }
        q.note(pane, now);
        drop(q);
        self.notify.notify_one();
    }

    /// A snapshot as this connection gets it: compressed when it asked for that and it is worth it.
    pub fn pack(&self, mut s: Vec<u8>) -> Packed {
        if self.deflate.load(Ordering::Relaxed) && s.len() >= DEFLATE_MIN {
            // The pane's lock is held: the fastest level. Text still shrinks to a tenth.
            let mut z = miniz_oxide::deflate::compress_to_vec(&s, 1);
            if z.len() < s.len() {
                z.shrink_to_fit();
                return Packed::Deflated(z);
            }
        }
        s.shrink_to_fit();
        Packed::Plain(s)
    }

    /// Forget queued data and pending resync for a pane (detach).
    pub fn drop_pane(&self, pane: u32) {
        let mut q = self.q.lock();
        q.resync.remove(&pane);
        if let Some(f) = q.flow.as_mut() {
            // A fresh start: late acks for the old attachment are clamped.
            f.panes.remove(&pane);
        }
        let mut freed = 0;
        q.items.retain(|o| match (o, o.snapshot_of()) {
            (Out::Data(p, b), _) if *p == pane => {
                freed += b.len();
                false
            }
            (_, Some((p, n))) if p == pane => {
                freed += n;
                false
            }
            _ => true,
        });
        q.data_bytes = q.data_bytes.saturating_sub(freed);
    }

    /// Writer idle wait: until something is queued, or until it is time to look again
    /// ([`due_resyncs`](Self::due_resyncs)).
    pub async fn wait(&self, next: Option<Duration>) {
        match next {
            Some(d) => {
                tokio::select! {
                    _ = self.notify.notified() => {}
                    _ = tokio::time::sleep(d) => {}
                }
            }
            None => self.notify.notified().await,
        }
    }

    pub fn wants(&self, kind: &str) -> Option<Filter> {
        let f = self.filter.lock();
        f.as_ref().filter(|f| f.wants(kind)).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Everything there is, as far as a frame holds it.
    const ALL: Plan = Plan {
        bytes: MOST_IN_FRAME,
        frame: MOST_IN_FRAME,
        ..Plan::ALL
    };

    fn snap(c: &ConnQueue, bytes: Vec<u8>) -> Option<Snapshot> {
        Some(Snapshot {
            data: c.pack(bytes),
            first: 0,
            oldest: 0,
            size: (80, 24),
        })
    }

    #[test]
    fn overflow_marks_resync_and_keeps_control() {
        let c = ConnQueue::new(1);
        let chunk = Bytes::from(vec![b'x'; 1 << 20]);
        for _ in 0..8 {
            c.push_data(3, &chunk);
        }
        c.push_json("{\"event\":\"x\"}".into());
        c.push_data(3, &chunk); // overflows
        c.push_data(3, &chunk); // dropped
        c.push_data(4, &Bytes::from_static(b"other"));
        let mut items = VecDeque::new();
        c.take(&mut items);
        assert_eq!(items.len(), 2); // the json + pane 4 data
        assert_eq!(c.due_resyncs(), (vec![3], None));
        assert_eq!(c.due_resyncs(), (vec![], None), "it is being made");
        c.finish_resync(3, snap(&c, b"snap".to_vec()), false);
        let mut items = VecDeque::new();
        c.take(&mut items);
        assert!(matches!(items.front(), Some(Out::Snapshot(3, _))));
        assert!(!c.is_behind(3));
        assert_eq!(c.plan(3), ALL, "no flow control, no speed");
        // The next one comes no sooner than RESYNC_GAP after it.
        for _ in 0..5 {
            c.push_data(3, &chunk);
        }
        let (due, next) = c.due_resyncs();
        assert!(due.is_empty() && next.unwrap() <= RESYNC_GAP, "{next:?}");
        let later = Instant::now() + RESYNC_GAP;
        assert_eq!(c.due_resyncs_at(later), (vec![3], None));
    }

    #[test]
    fn a_client_that_stops_reading_events_stays_small_and_is_dropped() {
        let c = ConnQueue::new(1);
        let msg = |n: usize, len: usize| -> Arc<str> { format!("{n}:{}", "x".repeat(len)).into() };
        // Whole states replace each other: a thousand of them take the room of one.
        for i in 0..1000 {
            c.push_event(msg(i, 1 << 20), true);
        }
        c.push_event(msg(0, 10), false);
        assert!(!c.is_closed());
        let mut items = VecDeque::new();
        c.take(&mut items);
        let got: Vec<&str> = items
            .iter()
            .map(|o| match o {
                Out::Json(m) => m.split(':').next().unwrap(),
                _ => "?",
            })
            .collect();
        assert_eq!(
            got,
            ["999", "0"],
            "the newest state, then what came after it"
        );
        // Taken means sent: the next state is queued again, not swapped with a sent one.
        c.push_event(msg(7, 10), true);
        items.clear();
        c.take(&mut items);
        assert_eq!(items.len(), 1);
        // Other events add up to the limit, then the client goes.
        for i in 0..EVENT_LIMIT >> 20 {
            c.push_event(msg(i, (1 << 20) - 8), false);
        }
        assert!(!c.is_closed());
        c.push_event(msg(0, 1 << 20), false);
        assert!(c.is_closed());
        items.clear();
        c.take(&mut items);
        assert!(items.is_empty(), "nothing is kept for a dropped client");
    }

    /// What the writer would send: (pane, bytes, whether it is a snapshot).
    fn drain(c: &ConnQueue) -> Vec<(u32, usize, bool)> {
        let mut items = VecDeque::new();
        c.take(&mut items);
        items
            .into_iter()
            .filter_map(|o| match o {
                Out::Data(p, b) => Some((p, b.len(), false)),
                Out::Json(_) | Out::Ping => None,
                o => o.snapshot_of().map(|(p, n)| (p, n, true)),
            })
            .collect()
    }

    const KB: usize = 1024;
    const MS: Duration = Duration::from_millis(1);

    fn bytes(n: usize) -> Bytes {
        Bytes::from(vec![b'x'; n])
    }

    /// A pane that floods a client with a window of 128 KiB until output has to wait. Returns when
    /// that began and how many bytes are in flight.
    fn flooded(c: &ConnQueue, granted: usize) -> (Instant, usize) {
        assert_eq!(c.set_flow(Some(granted as u64), None), granted);
        while c.flow_state(1).unwrap().1 == 0 {
            c.push_data(1, &bytes(16 * KB));
        }
        drain(c);
        (Instant::now(), c.flow_state(1).unwrap().0)
    }

    #[test]
    fn snapshots_come_compressed_when_asked_for() {
        let big: Vec<u8> = b"compress me \x1b[0m".repeat(4000);
        let c = ConnQueue::new(1);
        let mut items = VecDeque::new();
        c.finish_resync(2, snap(&c, big.clone()), false);
        c.take(&mut items);
        assert!(matches!(items.pop_front(), Some(Out::Snapshot(2, s)) if s == big));
        c.deflate.store(true, Ordering::Relaxed);
        c.set_flow(Some(64 * 1024), None);
        // A newer one replaces the one still waiting, and only its own bytes count.
        c.finish_resync(2, snap(&c, big.repeat(2)), false);
        c.finish_resync(2, snap(&c, big.clone()), false);
        c.take(&mut items);
        let Some(Out::SnapshotZ(2, z)) = items.pop_front() else {
            panic!("not compressed");
        };
        assert!(items.is_empty() && z.len() * 10 < big.len(), "{}", z.len());
        assert_eq!(miniz_oxide::inflate::decompress_to_vec(&z).unwrap(), big);
        assert_eq!(
            c.flow_state(2),
            Some((z.len(), 0)),
            "acks count what was sent"
        );
        // Not worth it: sent as it is.
        c.finish_resync(2, snap(&c, b"$ ".to_vec()), false);
        c.take(&mut items);
        assert!(matches!(items.pop_front(), Some(Out::Snapshot(2, _))));
    }

    #[test]
    fn flow_holds_past_window_and_releases_on_ack() {
        let c = ConnQueue::new(1);
        assert_eq!(c.set_flow(Some(64 * 1024), None), 64 * 1024);
        let chunk = Bytes::from(vec![b'x'; 40 * 1024]);
        for _ in 0..3 {
            c.push_data(1, &chunk);
        }
        c.push_json("{\"event\":\"x\"}".into());
        c.push_data(2, &Bytes::from_static(b"echo"));
        // Admitted while under the window (40K, then 80K); the third waits in pane 1's hold.
        assert_eq!(c.flow_state(1), Some((80 * 1024, 40 * 1024)));
        let mut items = VecDeque::new();
        c.take(&mut items);
        assert_eq!(items.len(), 4, "two pane-1 chunks, the json, pane 2's echo");
        assert!(matches!(items.back(), Some(Out::Data(2, _))));
        // More output while held keeps order: behind the hold, even after credit comes back.
        c.push_data(1, &Bytes::from_static(b"tail"));
        c.ack(1, 40 * 1024);
        assert_eq!(drain(&c), vec![(1, 40 * 1024, false)]);
        assert_eq!(c.flow_state(1), Some((80 * 1024, 4)));
        c.ack(1, 80 * 1024);
        assert_eq!(drain(&c), vec![(1, 4, false)]);
        assert_eq!(c.flow_state(1), Some((4, 0)));
        // Pane 2 never waited on pane 1.
        assert_eq!(c.flow_state(2), Some((4, 0)));
    }

    #[test]
    fn flow_acks_are_clamped_and_windows_bounded() {
        let c = ConnQueue::new(1);
        // Without flow control acks are ignored and nothing is tracked.
        c.ack(1, u32::MAX);
        assert_eq!(c.flow_state(1), None);
        assert_eq!(
            c.set_flow(Some(1), None),
            lb_proto::frame::FLOW_WINDOW_MIN as usize
        );
        assert_eq!(
            c.set_flow(Some(u64::MAX), None),
            lb_proto::frame::FLOW_WINDOW_MAX as usize
        );
        assert_eq!(c.set_flow(None, None), FLOW_WINDOW_DEFAULT);
        c.ack(99, u32::MAX); // unknown pane
        c.push_data(1, &Bytes::from_static(b"abc"));
        c.ack(1, u32::MAX); // more than in flight
        assert_eq!(c.flow_state(1), Some((0, 0)));
        assert_eq!(c.flow_state(7), Some((0, 0)));
    }

    #[test]
    fn flow_window_growth_releases_held() {
        let c = ConnQueue::new(1);
        c.set_flow(Some(64 * 1024), None);
        let chunk = Bytes::from(vec![0u8; 64 * 1024]);
        c.push_data(1, &chunk);
        c.push_data(1, &chunk);
        assert_eq!(c.flow_state(1), Some((64 * 1024, 64 * 1024)));
        c.set_flow(Some(1 << 20), None);
        assert_eq!(c.flow_state(1), Some((128 * 1024, 0)));
    }

    #[test]
    fn flow_hold_overflow_resyncs_one_pane() {
        let c = ConnQueue::new(1);
        let window = c.set_flow(Some(64 * 1024), None);
        let chunk = Bytes::from(vec![b'x'; 1 << 20]);
        c.push_data(1, &chunk); // in flight (past the window at once)
        assert_eq!(drain(&c).len(), 1); // "sent"
        for _ in 0..HELD_LIMIT / chunk.len() {
            c.push_data(1, &chunk);
        }
        assert_eq!(c.flow_state(1), Some((1 << 20, HELD_LIMIT)));
        c.push_data(2, &Bytes::from_static(b"echo"));
        c.push_data(1, &chunk); // overflows the hold
        c.push_data(1, &chunk); // dropped while the pane is behind
        assert_eq!(
            drain(&c),
            vec![(2, 4, false)],
            "only the other pane's output"
        );
        assert_eq!(
            c.flow_state(1),
            Some((1 << 20, 0)),
            "the sent MiB is still in flight"
        );
        // The snapshot waits until at most half the window is in flight, and counts as in flight.
        assert!(c.is_behind(1));
        assert!(c.due_resyncs().0.is_empty());
        c.ack(1, (1 << 20) - window as u32 / 2 - 1);
        assert!(c.due_resyncs().0.is_empty());
        c.ack(1, 1);
        assert_eq!(c.due_resyncs().0, vec![1]);
        c.push_data(1, &chunk); // it is in the snapshot
        c.finish_resync(1, snap(&c, vec![b's'; 3 * window]), false);
        assert_eq!(drain(&c), vec![(1, 3 * window, true)]);
        assert_eq!(c.flow_state(1), Some((window / 2 + 3 * window, 0)));
        // Later output waits for acks of the snapshot.
        c.push_data(1, &Bytes::from_static(b"after"));
        assert!(drain(&c).is_empty());
        c.ack(1, 3 * window as u32);
        assert_eq!(drain(&c), vec![(1, 5, false)]);
        // Detach forgets the pane.
        c.drop_pane(1);
        assert_eq!(c.flow_state(1), Some((0, 0)));
    }

    /// 100 KB/s: old output must not wait for minutes in front of the prompt that ends it.
    #[test]
    fn a_slow_client_has_a_second_of_output_waiting_at_most() {
        let c = ConnQueue::new(1);
        let (t, inflight) = flooded(&c, 128 * KB);
        assert!(inflight <= 80 * KB, "not all of the window at first");
        while c.flow_state(1).unwrap().1 < 2048 * KB {
            c.push_data(1, &bytes(16 * KB));
        }
        // Too early to tell.
        c.ack_at(1, 8 * KB, t + 80 * MS);
        assert!(!c.is_behind(1));
        // 32 KiB in 320 ms.
        c.ack_at(1, 24 * KB, t + 320 * MS);
        assert!(c.is_behind(1), "2 MiB would take it 20 s");
        assert_eq!(c.flow_state(1).unwrap().1, 0);
        let now = t + 640 * MS;
        c.ack_at(1, 32 * KB, now);
        assert_eq!(c.due_resyncs_at(now).0, vec![1]);
        let plan = c.plan(1);
        assert!((80 * KB..=110 * KB).contains(&plan.output), "{plan:?}");
        assert!(plan.slow());
        assert_eq!(
            plan.bytes, ALL.bytes,
            "this client did not say that it can do with less"
        );
        c.finish_resync(1, snap(&c, vec![b's'; 30 * KB]), false);
        // From now on no more than that waits from the start.
        let before = c.flow_state(1).unwrap().0;
        for _ in 0..200 {
            c.push_data(1, &bytes(KB));
        }
        let (inflight, _) = c.flow_state(1).unwrap();
        assert!(
            before < inflight && inflight <= 101 * KB,
            "{before} {inflight}"
        );
        assert_eq!(c.plan(1), ALL, "caught up, so nothing is known");
    }

    #[test]
    fn a_client_that_can_do_with_less_gets_a_snapshot_for_its_speed() {
        let c = ConnQueue::new(1);
        let (t, inflight) = flooded(&c, 128 * KB);
        c.set_flow(Some(128 * KB as u64), Some(5000));
        for _ in 0..80 {
            c.push_data(1, &bytes(64 * KB));
        }
        assert!(c.is_behind(1), "4 MiB are too much for anybody");
        c.ack_at(1, inflight, t + 1000 * MS);
        let plan = c.plan(1);
        assert_eq!(plan.lines, 5000);
        assert!((25 * KB..=45 * KB).contains(&plan.bytes), "{plan:?}");
        // The parser is still behind by more than that: output went on, so the pane does too.
        assert_eq!(c.due_resyncs_at(t + 1000 * MS).0, vec![1]);
        c.finish_resync(1, snap(&c, vec![b's'; 100]), true);
        assert!(c.is_behind(1));
        c.push_data(1, &bytes(10));
        assert_eq!(drain(&c), vec![(1, 100, true)]);
        let (due, next) = c.due_resyncs_at(t + 1200 * MS);
        assert_eq!((due, next), (vec![], Some(300 * MS)));
        assert_eq!(c.due_resyncs_at(t + 1500 * MS).0, vec![1]);
    }

    /// Acks that come fast open the whole window, and nothing is dropped that fits the hold.
    #[test]
    fn a_fast_client_keeps_its_window_and_its_output() {
        let c = ConnQueue::new(1);
        let (mut t, _) = flooded(&c, 2048 * KB);
        let mut sent = 0;
        for _ in 0..400 {
            for _ in 0..16 {
                c.push_data(1, &bytes(64 * KB));
            }
            t += MS;
            let (inflight, _) = c.flow_state(1).unwrap();
            c.ack_at(1, inflight, t);
            assert!(!c.is_behind(1));
            assert!(!c.plan(1).slow());
            sent += drain(&c).iter().map(|x| x.1).sum::<usize>();
        }
        assert!(sent > 390 << 20, "{sent}");
        c.push_data(1, &bytes(64 * KB));
        while c.flow_state(1).unwrap().1 == 0 {
            c.push_data(1, &bytes(64 * KB));
        }
        assert_eq!(c.flow_state(1).unwrap().0, 2048 * KB);
    }

    /// A quiet pane says nothing about the link: its acks come when there is something to ack.
    #[test]
    fn speed_is_measured_only_while_output_waits() {
        let c = ConnQueue::new(1);
        c.set_flow(Some(128 * KB as u64), None);
        let t = Instant::now();
        c.push_data(1, &bytes(40 * KB));
        c.ack_at(1, 40 * KB, t + Duration::from_secs(3600));
        let (_, inflight) = flooded(&c, 128 * KB);
        assert_eq!(c.plan(1), ALL);
        // The last of it goes out: nothing waits any more, and the next flood starts afresh.
        c.ack(1, inflight as u32);
        assert_eq!(c.flow_state(1).unwrap().1, 0);
        c.ack_at(1, 1, t + Duration::from_secs(7200));
        assert_eq!(c.plan(1), ALL);
    }

    /// Small snapshots of a pane that is behind, half a second apart: not a slow link.
    #[test]
    fn the_time_between_snapshots_does_not_count() {
        let c = ConnQueue::new(1);
        let (mut t, inflight) = flooded(&c, 128 * KB);
        for _ in 0..80 {
            c.push_data(1, &bytes(64 * KB));
        }
        assert!(c.is_behind(1));
        t += 2 * MS;
        c.ack_at(1, inflight, t);
        assert!(!c.plan(1).slow(), "{:?}", c.plan(1));
        for _ in 0..20 {
            assert_eq!(c.due_resyncs_at(t).0, vec![1]);
            c.finish_resync(1, snap(&c, vec![b's'; 2 * KB]), true);
            t += RESYNC_GAP;
            c.ack_at(1, 2 * KB, t);
            assert!(!c.plan(1).slow(), "{:?}", c.plan(1));
        }
    }

    /// The same when nothing else is known about the client: it counts as a slow one only until it
    /// has taken the next snapshot.
    #[test]
    fn a_fast_client_that_was_busy_is_known_again_at_once() {
        let c = ConnQueue::new(1);
        let (mut t, inflight) = flooded(&c, 2048 * KB);
        for _ in 0..80 {
            c.push_data(1, &bytes(64 * KB));
        }
        assert!(c.is_behind(1));
        t += 1000 * MS;
        c.ack_at(1, inflight, t);
        assert!(c.plan(1).slow());
        assert_eq!(c.due_resyncs_at(t).0, vec![1]);
        c.finish_resync_at(1, snap(&c, vec![b's'; 1200 * KB]), true, t);
        t += 10 * MS;
        c.ack_at(1, 1200 * KB, t);
        assert!(!c.plan(1).slow(), "{:?}", c.plan(1));
    }

    /// A client that has something else to do for a moment keeps its output.
    #[test]
    fn one_slow_moment_is_not_a_slow_link() {
        let c = ConnQueue::new(1);
        let (mut t, _) = flooded(&c, 2048 * KB);
        let mut step = |ms: u32, n: usize| {
            t += ms * MS;
            c.ack_at(1, n, t);
            while c.flow_state(1).unwrap().1 < 3072 * KB {
                c.push_data(1, &bytes(64 * KB));
            }
            assert!(!c.is_behind(1));
        };
        for _ in 0..100 {
            step(5, 512 * KB);
        }
        step(400, 512 * KB);
        for _ in 0..100 {
            step(5, 512 * KB);
        }
    }

    /// The protocol does not say how early a client has to ack.
    #[test]
    fn a_client_that_acks_late_is_not_left_waiting() {
        let c = ConnQueue::new(1);
        let (t, inflight) = flooded(&c, 1024 * KB);
        for _ in 0..60 {
            c.push_data(1, &bytes(16 * KB));
        }
        assert!(inflight < 512 * KB);
        let (due, next) = c.due_resyncs_at(t);
        assert!(due.is_empty() && next.unwrap() <= PATIENCE, "{next:?}");
        c.due_resyncs_at(t + PATIENCE);
        assert!(c.flow_state(1).unwrap().0 >= 1024 * KB, "all of the window");
        drain(&c);
        // A pane that is behind gets a snapshot then, and more only after longer and longer.
        for _ in 0..80 {
            c.push_data(1, &bytes(64 * KB));
        }
        assert!(c.is_behind(1));
        let mut now = t + PATIENCE;
        let mut given = Vec::new();
        for _ in 0..80 {
            now += Duration::from_secs(1);
            if !c.due_resyncs_at(now).0.is_empty() {
                given.push(now.duration_since(t).as_secs());
                c.finish_resync(1, snap(&c, vec![b's'; 100]), true);
            }
        }
        assert_eq!(given, [15, 35, 75]);
        // One ack, and it counts as awake.
        c.ack_at(1, 1100 * KB, now);
        assert_eq!(c.due_resyncs_at(now).0, vec![1]);
    }
}
