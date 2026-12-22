//! Image memory across terminals: one least-recently-used ledger per process (setting
//! `graphics.max_mb`), on top of each terminal's own caps ([`super::Limits`]).
//!
//! Each [`super::Graphics`] reports its images here. When the sum passes the cap, the least
//! recently used images of any terminal are chosen. The terminal that stored the image frees
//! its own victims at once; other terminals get them in a mailbox and free them the next time
//! they are touched (parse, render, animate): no terminal ever locks another one. The ledger
//! forgets mailed victims at once, so it never evicts twice for the same bytes.
//!
//! [`Budget::trim_to`] frees down to a target (memory pressure). Cap 0 = no global cap.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

#[derive(Default)]
struct Owner {
    /// image id -> (last use, bytes)
    images: HashMap<u32, (u64, usize)>,
    mailbox: Vec<u32>,
    mail: Arc<AtomicBool>,
}

#[derive(Default)]
struct Ledger {
    cap: usize,
    total: usize,
    clock: u64,
    owners: HashMap<u64, Owner>,
}

impl Ledger {
    /// Evict least recently used images until `total <= target`, never `keep`. Victims of
    /// `me` are returned; others are mailed.
    fn evict_to(&mut self, target: usize, me: u64, keep: Option<u32>) -> Vec<u32> {
        let mut mine = Vec::new();
        if self.total <= target {
            return mine;
        }
        let mut all: Vec<(u64, u64, u32, usize)> = self
            .owners
            .iter()
            .flat_map(|(&o, ow)| {
                ow.images
                    .iter()
                    .map(move |(&id, &(last, bytes))| (last, o, id, bytes))
            })
            .filter(|&(_, o, id, _)| !(o == me && Some(id) == keep))
            .collect();
        all.sort_unstable_by_key(|v| v.0);
        for (_, o, id, bytes) in all {
            if self.total <= target {
                break;
            }
            let Some(ow) = self.owners.get_mut(&o) else {
                continue;
            };
            ow.images.remove(&id);
            self.total = self.total.saturating_sub(bytes);
            if o == me {
                mine.push(id);
            } else {
                ow.mailbox.push(id);
                ow.mail.store(true, Ordering::Release);
            }
        }
        mine
    }
}

/// A shared image budget. [`Budget::global`] is the process-wide one every terminal uses
/// unless given another (tests).
#[derive(Clone, Default)]
pub struct Budget(Arc<Mutex<Ledger>>);

/// Default of setting `graphics.max_mb`.
pub const DEFAULT_MAX_MB: usize = 512;

static NEXT_OWNER: AtomicU64 = AtomicU64::new(1);

impl Budget {
    pub fn new(cap_bytes: usize) -> Budget {
        let b = Budget::default();
        b.lock().cap = cap_bytes;
        b
    }

    pub fn global() -> &'static Budget {
        static G: OnceLock<Budget> = OnceLock::new();
        G.get_or_init(Budget::default)
    }

    fn lock(&self) -> MutexGuard<'_, Ledger> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Set the cap (0 = none). Lowering it evicts at once (by mail).
    pub fn set_cap(&self, cap_bytes: usize) {
        let mut l = self.lock();
        l.cap = cap_bytes;
        if cap_bytes > 0 {
            l.evict_to(cap_bytes, 0, None);
        }
    }

    /// Apply setting `graphics_max_mb` (MiB; missing or invalid = [`DEFAULT_MAX_MB`], 0 = no
    /// global cap).
    pub fn set_cap_setting(&self, v: Option<&serde_json::Value>) {
        let mb = v
            .and_then(serde_json::Value::as_f64)
            .filter(|m| m.is_finite() && *m >= 0.0)
            .unwrap_or(DEFAULT_MAX_MB as f64)
            .min(65536.0);
        self.set_cap((mb * 1048576.0) as usize);
    }

    pub fn cap(&self) -> usize {
        self.lock().cap
    }

    /// Bytes of all images in the ledger.
    pub fn total(&self) -> usize {
        self.lock().total
    }

    /// Free least recently used images until at most `target` bytes are held (memory
    /// pressure). Returns the bytes freed.
    pub fn trim_to(&self, target: usize) -> usize {
        let mut l = self.lock();
        let before = l.total;
        l.evict_to(target, 0, None);
        before - l.total
    }

    pub(crate) fn register(&self) -> (u64, Arc<AtomicBool>) {
        let id = NEXT_OWNER.fetch_add(1, Ordering::Relaxed);
        let mail = Arc::new(AtomicBool::new(false));
        self.lock().owners.insert(
            id,
            Owner {
                mail: mail.clone(),
                ..Owner::default()
            },
        );
        (id, mail)
    }

    pub(crate) fn unregister(&self, owner: u64) {
        let mut l = self.lock();
        if let Some(o) = l.owners.remove(&owner) {
            let held: usize = o.images.values().map(|v| v.1).sum();
            l.total = l.total.saturating_sub(held);
        }
    }

    /// Record (or resize) an image. Returns this owner's own victims, to free now.
    pub(crate) fn put(&self, owner: u64, id: u32, bytes: usize) -> Vec<u32> {
        let mut l = self.lock();
        l.clock += 1;
        let now = l.clock;
        let Some(o) = l.owners.get_mut(&owner) else {
            return Vec::new();
        };
        let old = o.images.insert(id, (now, bytes)).map_or(0, |v| v.1);
        l.total = (l.total + bytes).saturating_sub(old);
        let cap = l.cap;
        if cap > 0 && l.total > cap {
            l.evict_to(cap, owner, Some(id))
        } else {
            Vec::new()
        }
    }

    /// Mark an image used.
    pub(crate) fn touch(&self, owner: u64, id: u32) {
        let mut l = self.lock();
        l.clock += 1;
        let now = l.clock;
        if let Some(e) = l.owners.get_mut(&owner).and_then(|o| o.images.get_mut(&id)) {
            e.0 = now;
        }
    }

    pub(crate) fn remove(&self, owner: u64, id: u32) {
        let mut l = self.lock();
        let Some(o) = l.owners.get_mut(&owner) else {
            return;
        };
        if let Some((_, b)) = o.images.remove(&id) {
            l.total = l.total.saturating_sub(b);
        }
    }

    /// Victims mailed to `owner` by other terminals.
    pub(crate) fn take_mail(&self, owner: u64) -> Vec<u32> {
        let mut l = self.lock();
        match l.owners.get_mut(&owner) {
            Some(o) => {
                o.mail.store(false, Ordering::Release);
                std::mem::take(&mut o.mailbox)
            }
            None => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lru_across_owners_by_mail() {
        let b = Budget::new(100);
        let (a, amail) = b.register();
        let (c, _) = b.register();
        assert!(b.put(a, 1, 40).is_empty());
        assert!(b.put(c, 1, 40).is_empty());
        b.touch(a, 1);
        // 120 > 100: c's image 1 is the least recently used.
        assert!(b.put(a, 2, 40).is_empty());
        assert_eq!(b.total(), 80);
        assert!(!amail.load(Ordering::Acquire));
        assert_eq!(b.take_mail(c), vec![1]);
        // Now a's own oldest goes first, never the one being stored.
        assert_eq!(b.put(a, 3, 50), vec![1]);
        assert_eq!(b.total(), 90);
        b.unregister(a);
        assert_eq!(b.total(), 0);
    }

    #[test]
    fn trim_and_lower_cap() {
        let b = Budget::new(0);
        let (a, mail) = b.register();
        for i in 0..10 {
            assert!(b.put(a, i, 10).is_empty());
        }
        assert_eq!(b.total(), 100);
        assert_eq!(b.trim_to(50), 50);
        assert!(mail.load(Ordering::Acquire));
        assert_eq!(b.take_mail(a), vec![0, 1, 2, 3, 4]);
        b.set_cap(20);
        assert_eq!(b.total(), 20);
        assert_eq!(b.take_mail(a).len(), 3);
    }
}
