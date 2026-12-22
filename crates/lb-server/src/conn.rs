//! Per-connection outgoing queue.
//!
//! PTY reader threads push terminal data here without ever blocking: when a client is slow and
//! its queued data passes [`DATA_LIMIT`], further data for that pane is dropped and the pane is
//! marked for resync; the connection's writer then sends a fresh snapshot. Control messages
//! (responses, events) are never dropped.

use bytes::Bytes;
use parking_lot::Mutex;
use std::collections::{HashSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::Notify;

/// Max terminal bytes queued per connection before we switch to resync.
pub const DATA_LIMIT: usize = 4 << 20;

pub enum Out {
    Json(Arc<str>),
    Data(u32, Bytes),
    /// Reset + snapshot bytes for a pane (after overflow).
    Snapshot(u32, Vec<u8>),
}

#[derive(Default)]
struct Q {
    items: VecDeque<Out>,
    data_bytes: usize,
    resync: Vec<u32>,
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
    pub binary: AtomicBool,
    pub closed: AtomicBool,
    pub filter: Mutex<Option<Filter>>,
    /// Pane numbers attached by this connection.
    pub attached: Mutex<HashSet<u32>>,
    resync_at: Mutex<std::collections::HashMap<u32, std::time::Instant>>,
    /// Set when the connection authenticated with a share token (None = owner).
    pub grant: std::sync::OnceLock<crate::share::Grant>,
}

pub const RESYNC_GAP: std::time::Duration = std::time::Duration::from_millis(500);

impl ConnQueue {
    pub fn new(id: u64) -> Arc<ConnQueue> {
        Arc::new(ConnQueue {
            id,
            q: Mutex::new(Q::default()),
            notify: Notify::new(),
            binary: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            filter: Mutex::new(None),
            attached: Mutex::new(HashSet::new()),
            resync_at: Mutex::new(std::collections::HashMap::new()),
            grant: std::sync::OnceLock::new(),
        })
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Relaxed)
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
        self.notify.notify_one();
    }

    pub fn push_json(&self, msg: Arc<str>) {
        if self.is_closed() {
            return;
        }
        self.q.lock().items.push_back(Out::Json(msg));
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

    /// Take everything queued, plus the panes waiting for a resync.
    pub fn take(&self, into: &mut VecDeque<Out>) -> Vec<u32> {
        let mut q = self.q.lock();
        std::mem::swap(&mut q.items, into);
        q.data_bytes = 0;
        q.resync.clone()
    }

    /// Complete a resync. Must be called with the pane lock held so no data slips in between.
    pub fn finish_resync(&self, pane: u32, snapshot: Option<Vec<u8>>) {
        let mut q = self.q.lock();
        q.resync.retain(|p| *p != pane);
        if let Some(mut s) = snapshot {
            s.shrink_to_fit();
            let mut freed = 0;
            // Older data and snapshots for this pane are superseded.
            q.items.retain(|o| match o {
                Out::Data(p, b) if *p == pane => {
                    freed += b.len();
                    false
                }
                Out::Snapshot(p, b) if *p == pane => {
                    freed += b.len();
                    false
                }
                _ => true,
            });
            q.data_bytes = q.data_bytes.saturating_sub(freed) + s.len();
            q.items.push_back(Out::Snapshot(pane, s));
        }
        drop(q);
        self.notify.notify_one();
    }

    /// Forget queued data and pending resync for a pane (detach).
    pub fn drop_pane(&self, pane: u32) {
        let mut q = self.q.lock();
        q.resync.retain(|p| *p != pane);
        let mut freed = 0;
        q.items.retain(|o| match o {
            Out::Data(p, b) if *p == pane => {
                freed += b.len();
                false
            }
            Out::Snapshot(p, b) if *p == pane => {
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
}
