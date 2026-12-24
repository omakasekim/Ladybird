//! Per-connection outgoing queue.
//!
//! PTY reader threads push terminal data here without ever blocking: when a client is slow and
//! its queued data passes [`DATA_LIMIT`], further data for that pane is dropped and the pane is
//! marked for resync; the connection's writer then sends a fresh snapshot. Control messages
//! (responses, events) are never dropped.
//!
//! Per-pane flow control (`conn.flow`, binary kind 5 acks; ARCHITECTURE "Wire protocol"): once a
//! client turns it on, each pane may have at most `window` output bytes in flight (queued here or
//! written to the socket, not acked yet). Output beyond that waits in the pane's own hold, not in
//! the shared queue, and is released as acks arrive, so one flooding pane never sits in front of
//! another pane's echo or of control messages. A pane whose hold passes [`HELD_LIMIT`] drops it
//! and resyncs (the snapshot is sent regardless of credit and counts as in flight). With flow
//! control on, the shared [`DATA_LIMIT`] does not apply (every pane is bounded on its own).

use bytes::Bytes;
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::Notify;

/// Max terminal bytes queued per connection before we switch to resync.
pub const DATA_LIMIT: usize = 4 << 20;
/// Most event bytes queued for one connection. A client that stops reading (`lb events | less`, a
/// suspended window) would otherwise grow the server without limit; past this it is dropped, and
/// a client that is still alive reconnects and starts from a fresh state.
pub const EVENT_LIMIT: usize = 16 << 20;
/// Flow control: most output held per pane (beyond its window) before it resyncs instead.
pub const HELD_LIMIT: usize = DATA_LIMIT;
/// Flow control window when `conn.flow` names none.
pub const FLOW_WINDOW_DEFAULT: usize = 2 << 20;
/// Snapshots below this are sent as they are, compression asked for or not.
const DEFLATE_MIN: usize = 4096;

pub enum Out {
    Json(Arc<str>),
    Data(u32, Bytes),
    /// Reset + snapshot bytes for a pane (after overflow).
    Snapshot(u32, Vec<u8>),
    /// The same, compressed (`conn.binary {"deflate": true}`).
    SnapshotZ(u32, Vec<u8>),
    /// A WebSocket ping, for a page ([`ConnQueue::watch`]); the browser answers it by itself.
    Ping,
}

#[derive(Default)]
struct Q {
    items: VecDeque<Out>,
    data_bytes: usize,
    /// Bytes of queued events ([`EVENT_LIMIT`]).
    event_bytes: usize,
    /// The queued `state.changed`, if any: each one is the whole state, so a newer one replaces it.
    state: Option<Arc<str>>,
    resync: Vec<u32>,
    /// Per-pane flow control; None = off (legacy clients).
    flow: Option<Flow>,
}

struct Flow {
    window: usize,
    panes: HashMap<u32, PaneFlow>,
}

#[derive(Default)]
struct PaneFlow {
    /// Bytes queued or sent and not acked yet.
    inflight: usize,
    /// Output waiting for credit, in order.
    held: VecDeque<Bytes>,
    held_bytes: usize,
}

impl Q {
    /// Remove a pane's queued (not yet taken) Data, and Snapshots too if `snapshots`, plus its
    /// flow-control hold. Queued bytes never reach the client, so they leave its in-flight count.
    fn purge(&mut self, pane: u32, snapshots: bool) {
        let mut freed = 0;
        self.items.retain(|o| match o {
            Out::Data(p, b) if *p == pane => {
                freed += b.len();
                false
            }
            Out::Snapshot(p, b) | Out::SnapshotZ(p, b) if snapshots && *p == pane => {
                freed += b.len();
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
        let window = f.window;
        let Some(pf) = f.panes.get_mut(&pane) else {
            return false;
        };
        let mut any = false;
        while pf.inflight < window {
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

#[derive(Clone, Debug, Default)]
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

pub struct ConnQueue {
    pub id: u64,
    q: Mutex<Q>,
    notify: Notify,
    gone: Notify,
    pub binary: AtomicBool,
    /// Send snapshots compressed (the web client: a phone's link, and it re-attaches often).
    pub deflate: AtomicBool,
    pub closed: AtomicBool,
    pub filter: Mutex<Option<Filter>>,
    /// Pane numbers attached by this connection.
    pub attached: Mutex<HashSet<u32>>,
    resync_at: Mutex<std::collections::HashMap<u32, std::time::Instant>>,
    /// Set when the connection authenticated with a share token (None = owner).
    pub grant: std::sync::OnceLock<crate::share::Grant>,
    /// The proxy name this connection came in by (hosts.rs); None = straight to the listener.
    pub via: std::sync::OnceLock<String>,
    /// A page: when something last came from it. None for every other client.
    heard: Mutex<Option<std::time::Instant>>,
    /// Nothing for so long that it no longer counts as present (`share::page_beat`).
    pub away: AtomicBool,
}

pub const RESYNC_GAP: std::time::Duration = std::time::Duration::from_millis(500);

impl ConnQueue {
    pub fn new(id: u64) -> Arc<ConnQueue> {
        Arc::new(ConnQueue {
            id,
            q: Mutex::new(Q::default()),
            notify: Notify::new(),
            gone: Notify::new(),
            binary: AtomicBool::new(false),
            deflate: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            filter: Mutex::new(None),
            attached: Mutex::new(HashSet::new()),
            resync_at: Mutex::new(std::collections::HashMap::new()),
            grant: std::sync::OnceLock::new(),
            via: std::sync::OnceLock::new(),
            heard: Mutex::new(None),
            away: AtomicBool::new(false),
        })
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
        *self.heard.lock() = Some(std::time::Instant::now());
    }

    /// Something came in. True when the client had counted as away.
    pub fn hear(&self) -> bool {
        match self.heard.lock().as_mut() {
            Some(t) => {
                *t = std::time::Instant::now();
                self.away.swap(false, Ordering::Relaxed)
            }
            None => false,
        }
    }

    /// How long a page has been silent; None for other clients.
    pub fn silent(&self) -> Option<std::time::Duration> {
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
        if q.resync.contains(&pane) {
            return;
        }
        if let Some(f) = q.flow.as_mut() {
            let window = f.window;
            let pf = f.panes.entry(pane).or_default();
            if !pf.held.is_empty() || pf.inflight >= window {
                if pf.held_bytes + data.len() > HELD_LIMIT {
                    // Too far behind: drop what waits and resync this pane only.
                    q.purge(pane, false);
                    q.resync.push(pane);
                    drop(q);
                    self.notify.notify_one();
                    return;
                }
                pf.held_bytes += data.len();
                pf.held.push_back(data.clone());
                return;
            }
            pf.inflight += data.len();
            q.data_bytes += data.len();
            q.items.push_back(Out::Data(pane, data.clone()));
            drop(q);
            self.notify.notify_one();
            return;
        }
        if q.data_bytes + data.len() > DATA_LIMIT {
            // Overflow: drop what is queued for this pane; the writer will send a snapshot.
            let mut freed = 0;
            q.items.retain(|o| match o {
                Out::Data(p, b) if *p == pane => {
                    freed += b.len();
                    false
                }
                _ => true,
            });
            q.data_bytes = q.data_bytes.saturating_sub(freed);
            q.resync.push(pane);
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
    /// (clamped to `lb_proto::frame::FLOW_WINDOW_MIN..=FLOW_WINDOW_MAX`).
    pub fn set_flow(&self, window: Option<u64>) -> usize {
        use lb_proto::frame::{FLOW_WINDOW_MAX, FLOW_WINDOW_MIN};
        let w = window.map_or(FLOW_WINDOW_DEFAULT as u64, |w| {
            w.clamp(FLOW_WINDOW_MIN as u64, FLOW_WINDOW_MAX as u64)
        }) as usize;
        let mut q = self.q.lock();
        let panes: Vec<u32> = match q.flow.as_mut() {
            Some(f) => {
                f.window = w;
                f.panes.keys().copied().collect()
            }
            None => {
                q.flow = Some(Flow {
                    window: w,
                    panes: HashMap::new(),
                });
                Vec::new()
            }
        };
        let mut any = false;
        for p in panes {
            any |= q.release(p);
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
        let mut q = self.q.lock();
        let Some(pf) = q.flow.as_mut().and_then(|f| f.panes.get_mut(&pane)) else {
            return;
        };
        pf.inflight = pf.inflight.saturating_sub(bytes as usize);
        if q.release(pane) {
            drop(q);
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

    /// Take everything queued, plus the panes waiting for a resync.
    pub fn take(&self, into: &mut VecDeque<Out>) -> Vec<u32> {
        let mut q = self.q.lock();
        std::mem::swap(&mut q.items, into);
        q.data_bytes = 0;
        q.event_bytes = 0;
        q.state = None;
        q.resync.clone()
    }

    /// Complete a resync. Must be called with the pane lock held so no data slips in between.
    pub fn finish_resync(&self, pane: u32, snapshot: Option<Vec<u8>>) {
        let small = snapshot.as_deref().and_then(|s| self.deflated(s));
        let mut q = self.q.lock();
        q.resync.retain(|p| *p != pane);
        if let Some(s) = snapshot {
            let compressed = small.is_some();
            let mut s = small.unwrap_or(s);
            s.shrink_to_fit();
            // Older data and snapshots (and, with flow control, held output) are superseded.
            q.purge(pane, true);
            // Sent regardless of credit; counts as in flight.
            if let Some(f) = q.flow.as_mut() {
                f.panes.entry(pane).or_default().inflight += s.len();
            }
            q.data_bytes += s.len();
            q.items.push_back(if compressed {
                Out::SnapshotZ(pane, s)
            } else {
                Out::Snapshot(pane, s)
            });
        }
        drop(q);
        self.notify.notify_one();
    }

    /// `s` compressed, when this connection asked for that and it is worth it.
    pub fn deflated(&self, s: &[u8]) -> Option<Vec<u8>> {
        if !self.deflate.load(Ordering::Relaxed) || s.len() < DEFLATE_MIN {
            return None;
        }
        // The pane's lock is held: the fastest level. Text still shrinks to a tenth.
        let z = miniz_oxide::deflate::compress_to_vec(s, 1);
        (z.len() < s.len()).then_some(z)
    }

    /// Forget queued data and pending resync for a pane (detach).
    pub fn drop_pane(&self, pane: u32) {
        let mut q = self.q.lock();
        q.resync.retain(|p| *p != pane);
        if let Some(f) = q.flow.as_mut() {
            // A fresh start: late acks for the old attachment are clamped.
            f.panes.remove(&pane);
        }
        let mut freed = 0;
        q.items.retain(|o| match o {
            Out::Data(p, b) if *p == pane => {
                freed += b.len();
                false
            }
            Out::Snapshot(p, b) | Out::SnapshotZ(p, b) if *p == pane => {
                freed += b.len();
                false
            }
            _ => true,
        });
        q.data_bytes = q.data_bytes.saturating_sub(freed);
    }

    /// Resyncs are rate-limited per pane: a client too slow for a pane's output gets a fresh
    /// snapshot at most every `RESYNC_GAP` instead of a stream of them.
    /// None = do it now (recorded); Some(d) = try again in `d`.
    pub fn resync_due(&self, pane: u32) -> Option<std::time::Duration> {
        let now = std::time::Instant::now();
        let mut m = self.resync_at.lock();
        match m.get(&pane) {
            Some(t) if now.saturating_duration_since(*t) < RESYNC_GAP => {
                Some(RESYNC_GAP - now.saturating_duration_since(*t))
            }
            _ => {
                m.insert(pane, now);
                None
            }
        }
    }

    /// Writer idle wait: until something is queued, or until a deferred resync is due.
    pub async fn wait(&self, next_resync: Option<std::time::Duration>) {
        match next_resync {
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
        let resync = c.take(&mut items);
        assert_eq!(resync, vec![3]);
        assert_eq!(items.len(), 2); // the json + pane 4 data
        c.finish_resync(3, Some(b"snap".to_vec()));
        let mut items = VecDeque::new();
        assert!(c.take(&mut items).is_empty());
        assert!(matches!(items.front(), Some(Out::Snapshot(3, _))));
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

    fn drain(c: &ConnQueue) -> (Vec<(u32, usize, bool)>, Vec<u32>) {
        let mut items = VecDeque::new();
        let resync = c.take(&mut items);
        let v = items
            .into_iter()
            .filter_map(|o| match o {
                Out::Data(p, b) => Some((p, b.len(), false)),
                Out::Snapshot(p, s) | Out::SnapshotZ(p, s) => Some((p, s.len(), true)),
                Out::Json(_) | Out::Ping => None,
            })
            .collect();
        (v, resync)
    }

    #[test]
    fn snapshots_come_compressed_when_asked_for() {
        let big: Vec<u8> = b"compress me \x1b[0m".repeat(4000);
        let c = ConnQueue::new(1);
        let mut items = VecDeque::new();
        c.finish_resync(2, Some(big.clone()));
        c.take(&mut items);
        assert!(matches!(items.pop_front(), Some(Out::Snapshot(2, s)) if s == big));
        c.deflate.store(true, Ordering::Relaxed);
        c.set_flow(Some(64 * 1024));
        // A newer one replaces the one still waiting, and only its own bytes count.
        c.finish_resync(2, Some(big.repeat(2)));
        c.finish_resync(2, Some(big.clone()));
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
        c.finish_resync(2, Some(b"$ ".to_vec()));
        c.take(&mut items);
        assert!(matches!(items.pop_front(), Some(Out::Snapshot(2, _))));
    }

    #[test]
    fn flow_holds_past_window_and_releases_on_ack() {
        let c = ConnQueue::new(1);
        assert_eq!(c.set_flow(Some(64 * 1024)), 64 * 1024);
        let chunk = Bytes::from(vec![b'x'; 40 * 1024]);
        for _ in 0..3 {
            c.push_data(1, &chunk);
        }
        c.push_json("{\"event\":\"x\"}".into());
        c.push_data(2, &Bytes::from_static(b"echo"));
        // Admitted while under the window (40K, then 80K); the third waits in pane 1's hold.
        assert_eq!(c.flow_state(1), Some((80 * 1024, 40 * 1024)));
        let mut items = VecDeque::new();
        assert!(c.take(&mut items).is_empty());
        assert_eq!(items.len(), 4, "two pane-1 chunks, the json, pane 2's echo");
        assert!(matches!(items.back(), Some(Out::Data(2, _))));
        // More output while held keeps order: behind the hold, even after credit comes back.
        c.push_data(1, &Bytes::from_static(b"tail"));
        c.ack(1, 40 * 1024);
        let (v, _) = drain(&c);
        assert_eq!(v, vec![(1, 40 * 1024, false)]);
        assert_eq!(c.flow_state(1), Some((80 * 1024, 4)));
        c.ack(1, 80 * 1024);
        assert_eq!(drain(&c).0, vec![(1, 4, false)]);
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
            c.set_flow(Some(1)),
            lb_proto::frame::FLOW_WINDOW_MIN as usize
        );
        assert_eq!(
            c.set_flow(Some(u64::MAX)),
            lb_proto::frame::FLOW_WINDOW_MAX as usize
        );
        assert_eq!(c.set_flow(None), FLOW_WINDOW_DEFAULT);
        c.ack(99, u32::MAX); // unknown pane
        c.push_data(1, &Bytes::from_static(b"abc"));
        c.ack(1, u32::MAX); // more than in flight
        assert_eq!(c.flow_state(1), Some((0, 0)));
        assert_eq!(c.flow_state(7), Some((0, 0)));
    }

    #[test]
    fn flow_window_growth_releases_held() {
        let c = ConnQueue::new(1);
        c.set_flow(Some(64 * 1024));
        let chunk = Bytes::from(vec![0u8; 64 * 1024]);
        c.push_data(1, &chunk);
        c.push_data(1, &chunk);
        assert_eq!(c.flow_state(1), Some((64 * 1024, 64 * 1024)));
        c.set_flow(Some(1 << 20));
        assert_eq!(c.flow_state(1), Some((128 * 1024, 0)));
    }

    #[test]
    fn flow_hold_overflow_resyncs_one_pane() {
        let c = ConnQueue::new(1);
        let window = c.set_flow(Some(64 * 1024));
        let chunk = Bytes::from(vec![b'x'; 1 << 20]);
        c.push_data(1, &chunk); // in flight (past the window at once)
        let (v, _) = drain(&c); // "sent"
        assert_eq!(v.len(), 1);
        for _ in 0..HELD_LIMIT / chunk.len() {
            c.push_data(1, &chunk);
        }
        assert_eq!(c.flow_state(1), Some((1 << 20, HELD_LIMIT)));
        c.push_data(2, &Bytes::from_static(b"echo"));
        c.push_data(1, &chunk); // overflows the hold
        c.push_data(1, &chunk); // dropped while the resync is pending
        let (v, resync) = drain(&c);
        assert_eq!(resync, vec![1]);
        assert_eq!(v, vec![(2, 4, false)], "only the other pane's output");
        assert_eq!(
            c.flow_state(1),
            Some((1 << 20, 0)),
            "the sent MiB is still in flight"
        );
        // The snapshot goes out regardless of credit and counts as in flight.
        let snap = vec![b's'; 3 * window];
        c.finish_resync(1, Some(snap));
        let (v, resync) = drain(&c);
        assert!(resync.is_empty());
        assert_eq!(v, vec![(1, 3 * window, true)]);
        assert_eq!(c.flow_state(1), Some(((1 << 20) + 3 * window, 0)));
        // Later output waits for acks of the snapshot.
        c.push_data(1, &Bytes::from_static(b"after"));
        assert!(drain(&c).0.is_empty());
        c.ack(1, (1 << 20) + 3 * window as u32 - 1);
        assert_eq!(drain(&c).0, vec![(1, 5, false)]);
        // Detach forgets the pane.
        c.drop_pane(1);
        assert_eq!(c.flow_state(1), Some((0, 0)));
    }
}
