//! A pane's client-side terminal, shared between the UI thread and an optional parse thread.
//!
//! Without a parse thread (tests, benches, `LB_PARSE_THREAD=0`) [`PaneTerm::push`] parses inline,
//! exactly as before. With one ([`PaneTerm::start_parser`]) output bytes are handed to that
//! thread through a channel and the UI never parses: it only takes the lock briefly to read the
//! grid (the damaged rows of a frame) or to make a small change (resize, scroll, selection).
//!
//! Lock discipline:
//! - The parser feeds at most [`CHUNK`] bytes per lock hold and releases with
//!   [`MutexGuard::unlock_fair`], so a waiting UI thread gets the lock next (≤ one chunk of
//!   parse time, ~0.2 ms at 170 MiB/s), never after a whole flood.
//! - The UI takes it through [`PaneTerm::lock`] (or [`PaneTerm::with`]) and must not hold it
//!   across another `lock` of the same pane: re-entrant locking panics instead of deadlocking.
//!
//! Wakeups: the parser marks the pane dirty after every chunk and wakes the UI at the end of a
//! message (an echo is one small message, so it wakes at once) or every [`WAKE_EVERY`] while a
//! big message is being parsed, and never again until the UI has [`collect`](PaneTerm::collect)ed.
//!
//! Memory: once a pane has been quiet for [`IDLE_AFTER`], its parse thread compresses old
//! scrollback in small steps (`Terminal::compact_step`), releasing the lock in between. A view
//! that stops being scrolled back or selected is compressed again the same way. Panes that parse
//! inline are left as they are.
//!
//! Older lines: a pane on another computer has only the newest ones at first. The ones above come
//! in parts ([`PaneTerm::push_older`]); each is read beside the pane's terminal, without its lock.
//!
//! Flow control: with an ack function ([`PaneTerm::set_ack`]) every byte this pane consumes is
//! reported as it is parsed (inline or on the parse thread), and also bytes it throws away (pane
//! closed, held output dropped), so the server's credit for the pane tracks parse speed.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use lb_term::{Block, Place, SnapshotReader, TermEvent, Terminal};
use parking_lot::{Mutex, MutexGuard};

/// Bytes parsed per lock hold on the parse thread.
pub const CHUNK: usize = 32 * 1024;
/// Most bytes queued on a parse thread; more output waits on the UI side (`held`), so a pane
/// that floods faster than it parses never delays the bytes of other panes (their echoes).
pub const QUEUE_LIMIT: usize = 16 * 1024 * 1024;
/// Longest the UI goes without a wake while one large message is being parsed.
pub const WAKE_EVERY: Duration = Duration::from_millis(2);

/// Quiet time before old scrollback is compressed.
pub const IDLE_AFTER: Duration = Duration::from_secs(2);
/// Rows compressed per lock hold (well under a millisecond), and the pause between two holds.
const COMPACT_ROWS: usize = 256;
const COMPACT_PAUSE: Duration = Duration::from_millis(1);

pub type Waker = Arc<dyn Fn() + Send + Sync>;
/// Flow-control credit: `(bytes consumed, the parser is idle now)`.
pub type AckFn = Box<dyn Fn(usize, bool) + Send + Sync>;

/// A snapshot, for [`PaneTerm::push_reset`].
pub struct Fresh {
    pub data: Vec<u8>,
    /// The number of its first line, and columns and rows of the terminal it was taken of, if the
    /// server says so.
    pub at: Option<(i64, (u16, u16))>,
    /// Its size as far as flow control goes.
    pub credit: usize,
}

impl From<Vec<u8>> for Fresh {
    fn from(data: Vec<u8>) -> Fresh {
        Fresh {
            at: None,
            credit: data.len(),
            data,
        }
    }
}

impl Fresh {
    /// Resets the terminal, and gives it the size of the snapshot until all of it is in.
    fn begin(&self, t: &mut Terminal) {
        t.reset();
        if let Some((_, (cols, rows))) = self.at {
            t.resize(cols, rows);
        }
    }

    /// The number of the first line.
    fn first(&self) -> i64 {
        self.at.map_or(0, |(first, _)| first)
    }
}

/// Lines from further up, for [`PaneTerm::push_older`].
pub struct Older {
    /// Output that rebuilds them (`Terminal::snapshot_lines`), and how many they are.
    pub data: Vec<u8>,
    pub lines: usize,
    /// The first lines here when they were asked for: they belong right above.
    pub place: Place,
    /// Command blocks that end among them, and what to add to their line numbers.
    pub blocks: Vec<Block>,
    pub delta: i64,
}

impl Older {
    /// Puts them above the lines of a pane.
    fn put(self, term: &Mutex<Terminal>) -> Above {
        let mut older = Terminal::new(self.place.cols, 1, self.lines);
        older.set_replies(false);
        let (w, h) = term.lock().cell_pixels();
        older.set_cell_pixels(w, h);
        older.feed_snapshot(&self.data);
        let end = older.top_line();
        let mut t = term.lock();
        let (now, top) = (t.place(), t.top_line());
        let same = Place {
            above: now.above,
            ..self.place
        } == now;
        if !same || t.put_above(now.line, &mut older, 0..end) == 0 {
            return Above::default();
        }
        // There were not enough numbers for them.
        let moved = t.top_line() - top;
        t.import_blocks(&self.blocks, self.delta + moved);
        Above {
            below: Some(now.line + moved),
            moved,
        }
    }
}

/// What became of some [`Older`] lines.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Above {
    /// The number of the line they are above. None when the lines here are others by now.
    pub below: Option<i64>,
    /// What all line numbers here have become higher by.
    pub moved: i64,
}

enum Msg {
    Data(Vec<u8>),
    /// Throw the state away, then parse these bytes (a resync snapshot).
    Reset(Fresh),
    Older(Box<Older>),
    /// The UI left something to compress (see [`Shared::idle`]).
    Idle,
}

struct Shared {
    term: Mutex<Terminal>,
    /// Thread token of the UI thread while it holds `term` through [`PaneTerm::lock`].
    owner: AtomicU64,
    /// The grid changed since the last collect.
    dirty: AtomicBool,
    /// A wake was sent and the UI has not collected since.
    woken: AtomicBool,
    /// A reset (snapshot) was applied since the last collect.
    reset: AtomicBool,
    /// Events produced by the parser, for the UI.
    events: Mutex<Vec<TermEvent>>,
    /// The last older lines are in (or not).
    above: Mutex<Option<Above>>,
    /// Bytes handed to the parser and not parsed yet.
    queued: AtomicUsize,
    /// Messages fully parsed.
    parsed: AtomicU64,
    /// The parse thread will look for old scrollback to compress once the pane is quiet.
    idle: AtomicBool,
    /// The pane is gone: the parser drops what is still queued.
    closed: AtomicBool,
    /// Flow-control credit for consumed bytes.
    ack: std::sync::OnceLock<AckFn>,
}

impl Shared {
    fn ack(&self, n: usize, idle: bool) {
        if let Some(a) = self.ack.get() {
            a(n, idle);
        }
    }
}

fn thread_token() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    thread_local! {
        static ID: u64 = NEXT.fetch_add(1, Ordering::Relaxed);
    }
    ID.with(|i| *i)
}

/// What [`PaneTerm::collect`] found.
#[derive(Debug, Default, PartialEq)]
pub struct Collected {
    /// The grid changed: the pane needs a frame.
    pub dirty: bool,
    /// A snapshot replaced the state: rebuild every row.
    pub reset: bool,
    /// What became of the lines given to [`PaneTerm::push_older`].
    pub above: Option<Above>,
}

pub struct PaneTerm {
    sh: Arc<Shared>,
    tx: Option<mpsc::Sender<Msg>>,
    /// Messages sent to the parser (UI side).
    sent: u64,
    /// Output waiting for room on the parse thread's queue (UI side), in order.
    held: std::collections::VecDeque<Msg>,
    held_bytes: usize,
}

impl Drop for PaneTerm {
    fn drop(&mut self) {
        // The parse thread ends when the channel closes; it skips the rest of its queue.
        self.sh.closed.store(true, Ordering::Release);
        let credit = self.held.iter().map(msg_credit).sum::<usize>();
        if credit > 0 {
            self.sh.ack(credit, true);
        }
    }
}

/// See [`PaneTerm::clone_handle`].
pub struct TermHandle {
    sh: Arc<Shared>,
    tx: Option<mpsc::Sender<Msg>>,
}

impl TermHandle {
    pub fn lock(&self) -> TermGuard<'_> {
        lock_shared(&self.sh, self.tx.as_ref())
    }

    /// Like [`lock`](Self::lock) but gives up after `wait` (the parse thread holds the lock and
    /// was preempted, say): a frame then keeps the pane's previous rows.
    pub fn try_lock_for(&self, wait: Duration) -> Option<TermGuard<'_>> {
        let me = thread_token();
        assert!(
            self.sh.owner.load(Ordering::Acquire) != me,
            "PaneTerm::lock: this thread already holds the pane lock"
        );
        let g = self.sh.term.try_lock_for(wait)?;
        self.sh.owner.store(me, Ordering::Release);
        Some(TermGuard {
            g,
            sh: &self.sh,
            tx: self.tx.as_ref(),
        })
    }
}

fn lock_shared<'a>(sh: &'a Shared, tx: Option<&'a mpsc::Sender<Msg>>) -> TermGuard<'a> {
    let me = thread_token();
    assert!(
        sh.owner.load(Ordering::Acquire) != me,
        "PaneTerm::lock: this thread already holds the pane lock"
    );
    let g = sh.term.lock();
    sh.owner.store(me, Ordering::Release);
    TermGuard { g, sh, tx }
}

/// UI-side lock on the terminal (see the module docs).
pub struct TermGuard<'a> {
    g: MutexGuard<'a, Terminal>,
    sh: &'a Shared,
    /// The parse thread's queue, if the pane has one.
    tx: Option<&'a mpsc::Sender<Msg>>,
}

impl std::ops::Deref for TermGuard<'_> {
    type Target = Terminal;
    fn deref(&self) -> &Terminal {
        &self.g
    }
}

impl std::ops::DerefMut for TermGuard<'_> {
    fn deref_mut(&mut self) -> &mut Terminal {
        &mut self.g
    }
}

impl Drop for TermGuard<'_> {
    fn drop(&mut self) {
        // Scrolled back down or deselected, say: there may be something to compress again.
        if let Some(tx) = self.tx
            && self.g.wants_compaction()
            && !self.sh.idle.swap(true, Ordering::AcqRel)
        {
            let _ = tx.send(Msg::Idle);
        }
        self.sh.owner.store(0, Ordering::Release);
    }
}

impl PaneTerm {
    pub fn new(term: Terminal) -> PaneTerm {
        PaneTerm {
            sh: Arc::new(Shared {
                term: Mutex::new(term),
                owner: AtomicU64::new(0),
                dirty: AtomicBool::new(false),
                woken: AtomicBool::new(false),
                reset: AtomicBool::new(false),
                events: Mutex::new(Vec::new()),
                above: Mutex::new(None),
                queued: AtomicUsize::new(0),
                parsed: AtomicU64::new(0),
                idle: AtomicBool::new(false),
                closed: AtomicBool::new(false),
                ack: std::sync::OnceLock::new(),
            }),
            tx: None,
            sent: 0,
            held: std::collections::VecDeque::new(),
            held_bytes: 0,
        }
    }

    /// Lock the terminal for a short UI read or write.
    ///
    /// # Panics
    /// If this thread already holds this pane's lock (a deadlock otherwise).
    pub fn lock(&self) -> TermGuard<'_> {
        lock_shared(&self.sh, self.tx.as_ref())
    }

    /// A lock-only handle to the same terminal (lets a `&mut self` method hold the lock while it
    /// updates its other fields).
    pub fn clone_handle(&self) -> TermHandle {
        TermHandle {
            sh: self.sh.clone(),
            tx: self.tx.clone(),
        }
    }

    /// Run `f` with the terminal locked.
    pub fn with<R>(&self, f: impl FnOnce(&mut Terminal) -> R) -> R {
        f(&mut self.lock())
    }

    /// Report consumed bytes to `f` from now on (flow control). The first one set stays.
    pub fn set_ack(&self, f: AckFn) {
        let _ = self.sh.ack.set(f);
    }

    pub fn has_ack(&self) -> bool {
        self.sh.ack.get().is_some()
    }

    /// Bytes of this pane consumed outside [`push`](Self::push) (the UI parsed them itself).
    pub fn ack(&self, n: usize, idle: bool) {
        self.sh.ack(n, idle);
    }

    /// Whether a parse thread owns parsing for this pane.
    pub fn threaded(&self) -> bool {
        self.tx.is_some()
    }

    /// Start the parse thread. `wake` is called (from that thread) when there is something to
    /// collect. No-op if one is running or the thread cannot be spawned (parsing stays inline).
    pub fn start_parser(&mut self, name: &str, wake: Waker) {
        if self.tx.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel::<Msg>();
        let sh = self.sh.clone();
        let spawned = std::thread::Builder::new()
            .name(format!("lb-parse-{name}"))
            .stack_size(1 << 20)
            .spawn(move || parse_loop(&sh, &rx, &wake));
        if spawned.is_ok() {
            self.tx = Some(tx);
        }
    }

    /// PTY output for this pane. Parsed inline (events appended to `evs`) without a parse
    /// thread; queued for the parse thread otherwise (its events come out of `collect`).
    pub fn push(&mut self, data: Vec<u8>, evs: &mut Vec<TermEvent>) {
        self.send(Msg::Data(data), evs);
    }

    /// Reset, then parse a snapshot (a resync), in order with earlier output.
    pub fn push_reset(&mut self, fresh: impl Into<Fresh>, evs: &mut Vec<TermEvent>) {
        self.send(Msg::Reset(fresh.into()), evs);
    }

    /// Put lines above the ones there are; `collect` tells when they are there.
    pub fn push_older(&mut self, older: Older) {
        self.send(Msg::Older(Box::new(older)), &mut Vec::new());
    }

    fn send(&mut self, msg: Msg, evs: &mut Vec<TermEvent>) {
        if self.tx.is_some()
            && (!self.held.is_empty() || self.sh.queued.load(Ordering::Acquire) > QUEUE_LIMIT)
        {
            self.held_bytes += msg_len(&msg);
            self.held.push_back(msg);
            return;
        }
        self.send_now(msg, evs);
    }

    /// Move held output to the parse thread while its queue has room. Called on collect.
    pub fn flush_held(&mut self, evs: &mut Vec<TermEvent>) {
        while self.sh.queued.load(Ordering::Acquire) <= QUEUE_LIMIT {
            let Some(m) = self.held.pop_front() else {
                break;
            };
            self.held_bytes -= msg_len(&m);
            self.send_now(m, evs);
        }
    }

    /// Output held on the UI side (see [`QUEUE_LIMIT`]).
    pub fn held_bytes(&self) -> usize {
        self.held_bytes
    }

    fn send_now(&mut self, msg: Msg, evs: &mut Vec<TermEvent>) {
        let msg = match &self.tx {
            Some(tx) => {
                let n = msg_len(&msg);
                self.sh.queued.fetch_add(n, Ordering::AcqRel);
                match tx.send(msg) {
                    Ok(()) => {
                        self.sent += 1;
                        return;
                    }
                    Err(mpsc::SendError(m)) => {
                        // The parse thread is gone (it panicked): parse here from now on.
                        self.sh.queued.fetch_sub(n, Ordering::AcqRel);
                        self.tx = None;
                        m
                    }
                }
            }
            None => msg,
        };
        match msg {
            Msg::Data(d) => {
                self.lock().feed_into(&d, evs);
                self.sh.ack(d.len(), true);
            }
            Msg::Reset(f) => {
                let mut t = self.lock();
                let own = (t.cols(), t.rows());
                f.begin(&mut t);
                evs.append(&mut t.feed_snapshot_at(&f.data, f.first()));
                t.resize(own.0, own.1);
                drop(t);
                self.sh.reset.store(true, Ordering::Release);
                self.sh.ack(f.credit, true);
            }
            Msg::Older(o) => {
                let above = o.put(&self.sh.term);
                *self.sh.above.lock() = Some(above);
            }
            // Only sent to a parse thread.
            Msg::Idle => {}
        }
        self.sh.dirty.store(true, Ordering::Release);
        self.sent += 1;
        self.sh.parsed.fetch_add(1, Ordering::AcqRel);
    }

    /// UI side: take what the parser produced since the last call (events appended to `evs`).
    pub fn collect(&self, evs: &mut Vec<TermEvent>) -> Collected {
        self.sh.woken.store(false, Ordering::Release);
        {
            let mut q = self.sh.events.lock();
            evs.append(&mut q);
        }
        Collected {
            dirty: self.sh.dirty.swap(false, Ordering::AcqRel),
            reset: self.sh.reset.swap(false, Ordering::AcqRel),
            above: self.sh.above.lock().take(),
        }
    }

    /// Bytes waiting for the parse thread.
    #[cfg(test)]
    pub fn queued_bytes(&self) -> usize {
        self.sh.queued.load(Ordering::Acquire)
    }

    /// Messages pushed so far.
    #[cfg(test)]
    pub fn sent(&self) -> u64 {
        self.sent
    }

    /// Messages fully parsed so far (equal to [`sent`](Self::sent) once the parser is idle).
    #[cfg(test)]
    pub fn parsed(&self) -> u64 {
        self.sh.parsed.load(Ordering::Acquire)
    }

    /// Block until everything pushed so far is parsed (tests and benches), up to `timeout`.
    #[cfg(test)]
    pub fn wait_idle(&mut self, timeout: Duration) -> bool {
        let end = Instant::now() + timeout;
        let mut evs = Vec::new();
        while self.parsed() < self.sent || !self.held.is_empty() {
            if Instant::now() >= end {
                return false;
            }
            self.flush_held(&mut evs);
            std::thread::sleep(Duration::from_micros(100));
        }
        true
    }
}

/// The bytes there are to parse.
fn msg_len(m: &Msg) -> usize {
    match m {
        Msg::Data(d) => d.len(),
        Msg::Reset(f) => f.data.len(),
        Msg::Older(o) => o.data.len(),
        Msg::Idle => 0,
    }
}

/// What the server waits to hear about them.
fn msg_credit(m: &Msg) -> usize {
    match m {
        Msg::Data(d) => d.len(),
        Msg::Reset(f) => f.credit,
        Msg::Older(_) | Msg::Idle => 0,
    }
}

fn parse_loop(sh: &Shared, rx: &mpsc::Receiver<Msg>, wake: &Waker) {
    let mut evs: Vec<TermEvent> = Vec::new();
    let mut last_wake = Instant::now();
    let notify = |end_of_msg: bool, last_wake: &mut Instant| {
        sh.dirty.store(true, Ordering::Release);
        if (end_of_msg || last_wake.elapsed() >= WAKE_EVERY)
            && !sh.woken.swap(true, Ordering::AcqRel)
        {
            *last_wake = Instant::now();
            wake();
        }
    };
    // How long to wait for output before compressing some old scrollback; `None`: there is none.
    let mut idle: Option<Duration> = None;
    loop {
        let msg = match idle {
            None => match rx.recv() {
                Ok(m) => m,
                Err(_) => return,
            },
            Some(wait) => match rx.recv_timeout(wait) {
                Ok(m) => m,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    let mut t = sh.term.lock();
                    let more = t.compact_step(COMPACT_ROWS);
                    if !more {
                        sh.idle.store(false, Ordering::Release);
                    }
                    MutexGuard::unlock_fair(t);
                    idle = more.then_some(COMPACT_PAUSE);
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            },
        };
        if sh.closed.load(Ordering::Acquire) {
            sh.ack(msg_credit(&msg), true);
            continue;
        }
        let (fresh, data) = match msg {
            Msg::Data(d) => (None, d),
            Msg::Reset(mut f) => {
                let data = std::mem::take(&mut f.data);
                (Some(f), data)
            }
            Msg::Older(o) => {
                let n = o.data.len();
                let above = o.put(&sh.term);
                *sh.above.lock() = Some(above);
                sh.queued.fetch_sub(n, Ordering::AcqRel);
                sh.parsed.fetch_add(1, Ordering::AcqRel);
                notify(true, &mut last_wake);
                continue;
            }
            Msg::Idle => {
                idle = Some(IDLE_AFTER);
                continue;
            }
        };
        // A snapshot is fed in pieces too; it starts with a part for the terminal itself.
        let mut snapshot = fresh
            .as_ref()
            .map(|f| SnapshotReader::new(&data).at(f.first()));
        let ack = |n: usize| {
            if fresh.is_none() {
                sh.ack(n, false);
            }
        };
        let mut own = (0, 0);
        let mut off = 0;
        loop {
            let end = (off + CHUNK).min(data.len());
            let mut more = end < data.len();
            {
                let mut t = sh.term.lock();
                match (&mut snapshot, &fresh) {
                    (Some(r), Some(f)) => {
                        if off == 0 {
                            own = (t.cols(), t.rows());
                            f.begin(&mut t);
                        }
                        more = r.step(&mut t, CHUNK, &mut evs);
                        if !more {
                            t.resize(own.0, own.1);
                        }
                    }
                    _ => t.feed_into(&data[off..end], &mut evs),
                }
                if !more {
                    let wants = t.wants_compaction();
                    sh.idle.store(wants, Ordering::Release);
                    idle = wants.then_some(IDLE_AFTER);
                }
                MutexGuard::unlock_fair(t);
            }
            if fresh.is_some() && off == 0 {
                sh.reset.store(true, Ordering::Release);
            }
            // The last piece accounts for whatever was not output.
            let end = if more { end } else { data.len() };
            sh.queued.fetch_sub(end - off, Ordering::AcqRel);
            ack(end - off);
            if !evs.is_empty() {
                sh.events.lock().append(&mut evs);
            }
            off = end;
            if !more || sh.closed.load(Ordering::Acquire) {
                // Closed mid-message: the rest is consumed too.
                sh.queued.fetch_sub(data.len() - off, Ordering::AcqRel);
                ack(data.len() - off);
                break;
            }
            notify(false, &mut last_wake);
        }
        sh.parsed.fetch_add(1, Ordering::AcqRel);
        let credit = fresh.map_or(0, |f| f.credit);
        sh.ack(credit, sh.queued.load(Ordering::Acquire) == 0);
        notify(true, &mut last_wake);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn term() -> PaneTerm {
        let mut t = Terminal::new(40, 5, 100);
        t.set_replies(false);
        PaneTerm::new(t)
    }

    #[test]
    fn inline_parse_without_thread() {
        let mut p = term();
        let mut evs = Vec::new();
        p.push(b"hi\x1b]0;title\x07".to_vec(), &mut evs);
        assert!(!evs.is_empty(), "inline parse returns events at once");
        assert_eq!(p.lock().cursor().col, 2);
        assert_eq!(p.parsed(), p.sent());
        let c = p.collect(&mut evs);
        assert!(c.dirty);
    }

    #[test]
    fn threaded_parse_in_order_with_reset_and_wakes() {
        let wakes = Arc::new(AtomicUsize::new(0));
        let w = wakes.clone();
        let mut p = term();
        p.start_parser(
            "t",
            Arc::new(move || {
                w.fetch_add(1, Ordering::Relaxed);
            }),
        );
        assert!(p.threaded());
        let mut evs = Vec::new();
        // Bigger than one chunk, then a reset, then a title (an event).
        p.push(vec![b'x'; CHUNK * 3 + 7], &mut evs);
        p.push_reset(b"ab".to_vec(), &mut evs);
        p.push(b"c\x1b]2;hello\x07".to_vec(), &mut evs);
        assert!(evs.is_empty(), "threaded push never parses inline");
        assert!(p.wait_idle(Duration::from_secs(5)));
        assert_eq!(p.queued_bytes(), 0);
        let c = p.collect(&mut evs);
        assert!(c.dirty && c.reset);
        assert!(
            evs.iter().any(|e| matches!(e, TermEvent::Title(_))),
            "{evs:?}"
        );
        let t = p.lock();
        assert_eq!(t.cursor().col, 3, "reset applied before the later bytes");
        drop(t);
        assert!(wakes.load(Ordering::Relaxed) >= 1);
        // Nothing new: not dirty.
        assert_eq!(p.collect(&mut evs), Collected::default());
    }

    #[test]
    #[should_panic(expected = "already holds")]
    fn reentrant_lock_panics() {
        let p = term();
        let _a = p.lock();
        let _b = p.lock();
    }

    /// The UI gets the lock within about one chunk while the parser floods.
    #[test]
    fn ui_lock_is_fair_under_flood() {
        let mut p = term();
        p.start_parser("flood", Arc::new(|| {}));
        let mut evs = Vec::new();
        let line = b"\x1b[31mflood line 0123456789 abcdefghij\x1b[0m\r\n".repeat(2000);
        let start = Instant::now();
        for _ in 0..40 {
            p.push(line.clone(), &mut evs);
        }
        let mut waits = Vec::new();
        for _ in 0..50 {
            let t0 = Instant::now();
            let g = p.lock();
            waits.push(t0.elapsed());
            drop(g);
            std::thread::sleep(Duration::from_micros(300));
        }
        assert!(p.wait_idle(Duration::from_secs(60)));
        let flood = start.elapsed();
        // The flood has 50 chunks and more, so one of them is a small part of its time on any
        // computer. The median, not the worst: a loaded machine can preempt the parser while it
        // holds the lock. An unfair lock would make the UI wait for many of them.
        waits.sort();
        let median = waits[waits.len() / 2];
        assert!(median < flood / 10, "median wait {median:?} of {flood:?}");
    }

    /// A quiet pane compresses its old scrollback, also after the UI held it back.
    #[test]
    fn quiet_panes_compress_old_scrollback() {
        fn frozen(p: &PaneTerm, want: impl Fn(usize) -> bool) -> usize {
            let end = Instant::now() + IDLE_AFTER + Duration::from_secs(20);
            loop {
                let n = p.lock().frozen_rows();
                if want(n) || Instant::now() > end {
                    return n;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        let mut t = Terminal::new(40, 5, 3000);
        t.set_replies(false);
        let mut p = PaneTerm::new(t);
        p.start_parser("idle", Arc::new(|| {}));
        let mut evs = Vec::new();
        let text: String = (0..3000).map(|i| format!("line {i}\r\n")).collect();
        p.push(text.into_bytes(), &mut evs);
        assert!(p.wait_idle(Duration::from_secs(10)));
        assert!(frozen(&p, |n| n > 2000) > 2000);
        // Scrolled to the top all of it is needed; at the bottom again it is not.
        {
            let mut t = p.lock();
            t.scroll_to_top();
            assert_eq!(t.row_text(0), "line 0");
            assert_eq!(t.frozen_rows(), 0);
        }
        std::thread::sleep(IDLE_AFTER + Duration::from_millis(300));
        assert_eq!(p.lock().frozen_rows(), 0, "the view needs the rows");
        p.lock().scroll_to_bottom();
        assert!(frozen(&p, |n| n > 2000) > 2000);
        assert_eq!(p.lock().history_size(), 2996);
    }

    fn counting_ack(p: &PaneTerm) -> (Arc<AtomicUsize>, Arc<AtomicUsize>) {
        let total = Arc::new(AtomicUsize::new(0));
        let idles = Arc::new(AtomicUsize::new(0));
        let (t, i) = (total.clone(), idles.clone());
        p.set_ack(Box::new(move |n, idle| {
            t.fetch_add(n, Ordering::SeqCst);
            if idle {
                i.fetch_add(1, Ordering::SeqCst);
            }
        }));
        (total, idles)
    }

    /// Every byte pushed is acked once parsed, inline or threaded, snapshots included.
    #[test]
    fn acks_track_parsed_bytes() {
        let mut evs = Vec::new();
        let mut inline = term();
        let (total, _) = counting_ack(&inline);
        assert!(inline.has_ack());
        inline.push(b"abc".to_vec(), &mut evs);
        inline.push_reset(b"de".to_vec(), &mut evs);
        assert_eq!(total.load(Ordering::SeqCst), 5);

        let mut p = term();
        let (total, idles) = counting_ack(&p);
        p.start_parser("ack", Arc::new(|| {}));
        let big = CHUNK * 5 + 3;
        p.push(vec![b'x'; big], &mut evs);
        p.push_reset(b"snap".to_vec(), &mut evs);
        p.push(b"y".to_vec(), &mut evs);
        assert!(p.wait_idle(Duration::from_secs(10)));
        let deadline = Instant::now() + Duration::from_secs(5);
        while total.load(Ordering::SeqCst) < big + 5 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(total.load(Ordering::SeqCst), big + 5);
        assert!(idles.load(Ordering::SeqCst) >= 1, "idle flush at the end");
    }

    /// Output dropped with the pane (held on the UI side) is still credited.
    #[test]
    fn dropped_pane_acks_what_it_held() {
        let mut p = term();
        let (total, _) = counting_ack(&p);
        let mut evs = Vec::new();
        p.start_parser("hold", Arc::new(|| {}));
        p.sh.queued.fetch_add(QUEUE_LIMIT + 1, Ordering::SeqCst); // pretend the queue is full
        p.push(vec![b'z'; 1000], &mut evs);
        assert_eq!(p.held_bytes(), 1000);
        drop(p);
        assert_eq!(total.load(Ordering::SeqCst), 1000);
    }
}
