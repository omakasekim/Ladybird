//! Pane runtime: PTY, the emulator state, attached subscribers, and the I/O.
//!
//! Hot path (threads block in kqueue / on a condvar when idle, so idle CPU is 0):
//! - I/O loop (one thread for all panes, `ioloop`): read ≤ 64 KiB → push one shared `Bytes` to
//!   every attached connection queue (never blocks) and to the pane's parse queue. Clients get
//!   output before the server has even parsed it. Input and child exits go through it too.
//! - parse pool (a few threads for all panes): `Terminal::feed_into` on queued chunks, status
//!   heuristics, events. A pane is parsed by one worker at a time, in batches of ≤ 1 MiB.
//!
//! No JSON anywhere on this path. Reading and parsing overlap, so the PTY drains faster.

#[cfg(unix)]
mod ioloop;
// Windows: ConPTY pipes cannot be polled; a thread-based backend with the same interface.
#[cfg(windows)]
#[path = "pty/windows.rs"]
mod ioloop;
// Kitty graphics file reads off the I/O loop thread, in output order.
mod gfxread;
// To another server and from one.
#[cfg(unix)]
pub(crate) mod over;
#[cfg(unix)]
pub(crate) use ioloop::{Hold, Program};

/// Start what reads and writes the terminals, so that it is known to work.
#[cfg(unix)]
pub(crate) fn prepare() -> std::io::Result<()> {
    ioloop::get().map(|_| ())
}
pub mod sane;

use crate::conn::{ConnQueue, Lines, Most, Plan, Snapshot};
use crate::server::Server;
use crate::term::{StatusTracker, TermEvent, Terminal};
use bytes::Bytes;
use lb_proto::model::{Agent, StatusState};
use parking_lot::{Condvar, Mutex};
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtyPair, PtySize, native_pty_system};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};
use tokio::sync::{Notify, watch};

pub const READ_BUF: usize = 64 * 1024;
/// Input is queued for the PTY in chunks of this size.
pub const INPUT_CHUNK: usize = 64 * 1024;
/// Queued input above this makes `write_input` wait (a huge paste streams through).
const INPUT_LIMIT: usize = 16 * INPUT_CHUNK;
/// Max output parsed per pane per turn before other panes get a worker.
const PARSE_BATCH: usize = 1 << 20;
/// A pane that got more output than this since the last look (about 2 s ago) is busy: its old
/// scrollback is compressed later.
const COMPACT_QUIET: u64 = 256 * 1024;
/// The same between two looks of [`Server::save_hot_memory`], which come sooner after one another.
const HOT_QUIET: u64 = 16 * 1024;
/// A pane asks for that look each time its old scrollback has grown by so many bytes.
const HOT_STEP: u64 = 1 << 20;
/// For so long the parser compresses a pane itself after its output, while all panes together hold too much.
const HOT_SHARE: Duration = Duration::from_millis(20);
/// Rows compressed per hold of the pane's lock (well under a millisecond).
const COMPACT_ROWS: usize = 256;
/// How long [`PaneRt::renew`] waits for the old output to be parsed. After that the cursor stays
/// where the old program left it.
const RENEW_WAIT: Duration = Duration::from_millis(500);
/// How long a snapshot for a slow client waits for output that is not parsed yet. When a flood is
/// over that is enough for the rest of it.
const SETTLE: Duration = Duration::from_millis(250);
/// So many lines of a long scrollback are looked at to see how many fit in a snapshot.
const SAMPLE: usize = 20_000;
/// The most lines [`PaneRt::older`] gives at once, and the least, whatever their size.
const MOST_OLDER: usize = 20_000;
const FEW_OLDER: i64 = 64;
/// Scrollback without the `scrollback_lines` setting.
pub const SCROLLBACK_LINES: usize = 10_000;
/// The most `scrollback_lines` may ask for.
pub const MAX_SCROLLBACK_LINES: usize = 1_000_000;

/// What a client that attaches is sent.
pub struct Answer {
    /// The snapshot, unless it is in the text.
    pub lines: Option<Lines>,
    pub text: String,
    /// The size of the snapshot in it.
    pub size: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WaitState {
    pub exit_code: Option<i32>,
    pub state: StatusState,
    /// Attention need (v0.6, `wait { until: "prompt" }`).
    pub need: Option<lb_proto::model::Need>,
    /// Commands ended + process exits so far (`wait { fresh }`).
    pub ends: u64,
}

pub struct PaneInner {
    pub term: Terminal,
    pub tracker: StatusTracker,
    /// The agent that runs here, as the model has it, unless it only gives one answer and ends.
    pub agent: Option<Agent>,
    /// The process that was found to be an agent (`Server::check_foreground`).
    pub agent_pid: Option<i32>,
    /// Waiting / unread / finished state (attention.rs, v0.6).
    pub attn: crate::attention::Attn,
    /// Scrollback changed since the last flush.
    pub dirty: bool,
    /// The last [`stamp`](PaneInner::stamp) given out.
    stamps: u64,
    /// `Terminal::times_cleared` as the saved text has it ([`PaneRt::take_cleared`]).
    clears: u64,
}

impl PaneInner {
    /// A number for a state read under this lock and published after it: higher is later.
    pub fn stamp(&mut self) -> u64 {
        self.stamps += 1;
        self.stamps
    }

    /// When the screen is to be looked at next, for the status or for the question.
    pub fn look_due(&self) -> Option<Instant> {
        let status = self.tracker.next_deadline();
        let question = self.attn.look_due(&self.tracker);
        [status, question].into_iter().flatten().min()
    }

    /// Another program runs in the foreground. Returns true if the state of the pane changed.
    pub fn set_agent(&mut self, agent: Option<Agent>) -> bool {
        self.agent = agent;
        self.tracker.set_agent(agent.is_some())
    }
}

/// The stamps of the status and the attention state published last.
#[derive(Default)]
pub struct Published {
    pub status: u64,
    pub attention: u64,
    /// `Standing::followed` at that status.
    pub questions: u64,
}

/// Whether `stamp` is later than the last one published, which it then is.
pub fn newer(last: &mut u64, stamp: u64) -> bool {
    let new = stamp > *last;
    *last = stamp.max(*last);
    new
}

/// Raw output read from the PTY but not parsed yet, plus the attached connections.
/// The reader thread only ever takes this lock, so reading and fan-out never wait for parsing.
#[derive(Default)]
struct FeedQ {
    pending: VecDeque<Bytes>,
    /// `pending[0]` is the snapshot a restored pane starts from ([`PaneRt::restore`]).
    restoring: bool,
    pending_bytes: usize,
    /// The parser has taken chunks and is feeding them.
    parsing: bool,
    /// Queued on (or running in) the parse pool.
    scheduled: bool,
    /// The I/O loop stopped reading this pane (token) until the parser catches up.
    paused: Option<u64>,
    closed: bool,
    subs: Vec<Arc<ConnQueue>>,
    last_bell: Option<Instant>,
}

impl FeedQ {
    /// Output that is not parsed yet, for the end of a snapshot; `None` if it is too much for that.
    fn unparsed(&self, plan: &Plan) -> Option<Vec<Bytes>> {
        let fits = self.restoring || self.pending_bytes <= plan.output;
        fits.then(|| self.pending.iter().cloned().collect())
    }

    /// What came after the first `had` chunks of it, for a client whose snapshot ends there.
    fn send_rest(&self, pane: u32, conn: &ConnQueue, had: Option<usize>) {
        for b in self.pending.iter().skip(had.unwrap_or(usize::MAX)) {
            conn.push_data(pane, b);
        }
    }
}

/// Input waiting for the PTY (written by the I/O loop).
#[derive(Default)]
struct InQ {
    bufs: VecDeque<Vec<u8>>,
    /// Bytes of `bufs[0]` already written.
    off: usize,
    bytes: usize,
}

impl InQ {
    fn clear(&mut self) {
        self.bufs.clear();
        self.off = 0;
        self.bytes = 0;
    }
}

/// Unparsed output above this makes the reader wait (backpressure to the PTY).
const PENDING_LIMIT: usize = 4 << 20;

struct PtyIo {
    master: Box<dyn MasterPty + Send>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    /// The I/O loop's handle for this process.
    token: u64,
}

pub struct PaneRt {
    pub num: u32,
    pub id: String,
    /// Lock order: `published` before the model and `inner`, `inner` before `feed`.
    pub inner: Mutex<PaneInner>,
    /// Held while a state change goes to the model, `wait` and the events (`Server::publish`).
    pub published: Mutex<Published>,
    feed: Mutex<FeedQ>,
    feed_cv: Condvar,
    io: Mutex<Option<PtyIo>>,
    inq: Mutex<InQ>,
    /// Input queue drained or process gone (wakes `write_input`).
    in_space: Notify,
    /// The server this pane reports to (set by `spawn_parser`).
    srv: OnceLock<Weak<Server>>,
    pub wait_tx: watch::Sender<WaitState>,
    /// The last `pane.input` no `wait { fresh }` has used yet: when, and `WaitState::ends` just
    /// before it. A command can be over before the `wait` that follows it arrives.
    sent: Mutex<Option<(Instant, u64)>>,
    epoch: AtomicU64,
    /// Held while output of one generation is queued ([`PaneRt::while_current`]) and while the
    /// generation changes: nothing of a killed process comes after `kill`.
    current: Mutex<()>,
    /// The PTY has unflushed output (cheap check for the flusher).
    pub dirty: AtomicBool,
    /// The I/O loop is taking output from the terminal: some of it may be in neither place, not there any
    /// more and not in `feed` yet ([`PaneRt::behind`]).
    reading: AtomicBool,
    /// Bytes parsed so far, and how many there were at the last [`compact`](PaneRt::compact).
    pub(crate) fed: AtomicU64,
    fed_seen: AtomicU64,
    /// The same at the last [`compact_hot`](PaneRt::compact_hot).
    fed_hot: AtomicU64,
    /// Bytes of scrollback that is not compressed, and how many there were when that was told to the server.
    pub(crate) hot: AtomicU64,
    hot_told: AtomicU64,
    /// (last scrollback flush, its cost): expensive snapshots back off.
    flush: Mutex<(Option<Instant>, Duration)>,
    /// Turns kitty graphics file transmissions into direct ones before anything sees the
    /// output, so no terminal (and no remote GUI) reads files (docs/graphics.md).
    gfx_files: Mutex<lb_term::graphics::FileRewriter>,
    /// Output waiting for those file reads, which run on a worker (`gfxread`), not on the
    /// I/O loop. Lock order: `feed` before `gfx_q`.
    gfx_q: Mutex<gfxread::GfxQ>,
    /// Real cell size in pixels from the GUI (`pane.resize` `cell_w`/`cell_h`); `None` until
    /// a client sends one. Fills the PTY winsize pixel fields and the terminal's image sizing.
    cell_px: Mutex<Option<(u16, u16)>>,
}

/// How long after a `pane.input` a `wait { fresh }` still counts what that input started.
const SENT_VALID: Duration = Duration::from_secs(60);

impl PaneRt {
    /// Tell the status whether the pane runs an interactive shell, before its first output.
    pub fn set_shell(&self, command: &[String]) {
        let shell = is_interactive_shell(command);
        self.inner.lock().tracker.set_shell(shell);
    }

    /// `pane.input` is about to write: a `wait { fresh }` that follows counts from here.
    pub fn note_sent(&self) {
        let ends = self.wait_tx.borrow().ends;
        *self.sent.lock() = Some((Instant::now(), ends));
    }

    /// `WaitState::ends` before the last input, if a `wait { fresh }` may still count from it.
    /// Taken: the next `fresh` starts from its own call again.
    pub fn take_sent(&self) -> Option<u64> {
        let (at, ends) = self.sent.lock().take()?;
        (at.elapsed() < SENT_VALID).then_some(ends)
    }

    pub fn new(num: u32, cols: u16, rows: u16, is_agent: bool) -> Arc<PaneRt> {
        let agent = is_agent.then_some(Agent::Other);
        Self::with_scrollback(num, cols, rows, agent, SCROLLBACK_LINES)
    }

    /// [`PaneRt::new`] keeping `lines` of scrollback (setting `scrollback_lines`).
    pub fn with_scrollback(
        num: u32,
        cols: u16,
        rows: u16,
        agent: Option<Agent>,
        lines: usize,
    ) -> Arc<PaneRt> {
        let (wait_tx, _) = watch::channel(WaitState {
            exit_code: None,
            state: StatusState::Idle,
            need: None,
            ends: 0,
        });
        Arc::new(PaneRt {
            num,
            id: format!("p{num}"),
            inner: Mutex::new(PaneInner {
                // Same bounds as `resize`: a crafted state.json or journal could ask for 65535x65535.
                term: Terminal::new(cols.clamp(2, 1000), rows.clamp(1, 500), lines),
                tracker: StatusTracker::new(agent.is_some()),
                agent,
                agent_pid: None,
                attn: Default::default(),
                dirty: false,
                stamps: 0,
                clears: 0,
            }),
            published: Mutex::default(),
            feed: Mutex::new(FeedQ::default()),
            feed_cv: Condvar::new(),
            io: Mutex::new(None),
            inq: Mutex::new(InQ::default()),
            in_space: Notify::new(),
            srv: OnceLock::new(),
            wait_tx,
            sent: Mutex::new(None),
            epoch: AtomicU64::new(0),
            current: Mutex::new(()),
            dirty: AtomicBool::new(false),
            reading: AtomicBool::new(false),
            fed: AtomicU64::new(0),
            fed_seen: AtomicU64::new(0),
            fed_hot: AtomicU64::new(0),
            hot: AtomicU64::new(0),
            hot_told: AtomicU64::new(0),
            flush: Mutex::new((None, Duration::ZERO)),
            gfx_files: Mutex::new(lb_term::graphics::FileRewriter::default()),
            gfx_q: Mutex::new(gfxread::GfxQ::default()),
            cell_px: Mutex::new(None),
        })
    }

    pub fn generation(&self) -> u64 {
        self.epoch.load(Ordering::SeqCst)
    }

    /// Run `f` (which queues output and never blocks) if the pane still runs generation `epoch`.
    fn while_current<R>(&self, epoch: u64, f: impl FnOnce() -> R) -> Option<R> {
        let _g = self.current.lock();
        (self.generation() == epoch).then(f)
    }

    /// Queue output for parsing and send it to attached clients. Never blocks. With `reader`
    /// (the I/O loop's token), returns true when the parser is more than `PENDING_LIMIT` behind:
    /// the loop then stops reading until `parse_turn` resumes it.
    fn push_output(self: &Arc<Self>, b: Bytes, reader: Option<u64>) -> bool {
        let mut f = self.feed.lock();
        if f.closed {
            return false;
        }
        for s in &f.subs {
            s.push_data(self.num, &b);
        }
        f.pending_bytes += b.len();
        f.pending.push_back(b);
        let pause = reader.filter(|_| f.pending_bytes > PENDING_LIMIT);
        if pause.is_some() {
            f.paused = pause;
        }
        let schedule = !f.scheduled;
        f.scheduled = true;
        drop(f);
        if schedule {
            pool_submit(self.clone());
        }
        pause.is_some()
    }

    fn push_pty(self: &Arc<Self>, b: Bytes, token: u64) -> bool {
        use lb_term::graphics::files::Scan;
        use std::borrow::Cow;
        // Only the cheap scan runs here (borrowed, no copy, unless the chunk holds a kitty file
        // transmission); file reads run on a `gfxread` worker, in order.
        let data = match self.gfx_files.lock().scan(&b) {
            // Not always all of it: what may be the start of a transmission waits for the next chunk.
            Scan::Done(Cow::Borrowed(now)) => gfxread::Data::Bytes(b.slice_ref(now)),
            Scan::Done(Cow::Owned(v)) => gfxread::Data::Bytes(Bytes::from(v)),
            Scan::Deferred(segs) => gfxread::Data::Segs(segs),
        };
        gfxread::push_pty(self, data, token)
    }

    /// Bytes that did not come from the PTY (hint lines, separators): parsed and forwarded in
    /// order (behind output still waiting for file reads).
    pub fn inject(self: &Arc<Self>, bytes: &[u8]) {
        if let Some(b) = gfxread::inject(self, Bytes::copy_from_slice(bytes)) {
            self.push_output(b, None);
        }
    }

    /// Make the pane ready for another program after the one before is gone: its modes are put
    /// back, the text stays, and the cursor is below it ([`sane`]). Then `text` is shown.
    pub fn renew(self: &Arc<Self>, text: &[u8]) {
        self.inject(sane::SANE);
        self.drain(RENEW_WAIT);
        let mut out = sane::below_text(&self.inner.lock().term);
        out.extend_from_slice(text);
        self.inject(&out);
    }

    /// Start a new pane from a saved snapshot, before any other output: parsed by the pool like
    /// output, but as what it is (`Terminal::feed_snapshot`).
    pub fn restore(self: &Arc<Self>, snapshot: Vec<u8>) {
        if snapshot.is_empty() {
            return;
        }
        self.feed.lock().restoring = true;
        self.push_output(Bytes::from(snapshot), None);
    }

    /// Compress old scrollback and free spare rows if the pane is quiet, a few rows per lock
    /// hold (`Terminal::compact_step`); `compress` is the setting. `None`: too much output just now, look again later.
    /// Otherwise whether it did anything.
    pub(crate) fn compact(&self, compress: bool) -> Option<bool> {
        let fed = self.fed.load(Ordering::Relaxed);
        if fed - self.fed_seen.swap(fed, Ordering::Relaxed) > COMPACT_QUIET {
            return None;
        }
        self.compact_now(compress, None)
    }

    /// The same for when all panes together hold much that is not compressed.
    pub(crate) fn compact_hot(&self) -> Option<bool> {
        let fed = self.fed.load(Ordering::Relaxed);
        if fed - self.fed_hot.swap(fed, Ordering::Relaxed) > HOT_QUIET {
            return None;
        }
        self.compact_now(true, None)
    }

    /// The same from the parser, which has just read all that the pane had printed. What floods in
    /// then pays for itself, instead of leaving it to one other thread that cannot keep up.
    fn compact_own(&self, srv: &Server, hot: u64) {
        if hot > crate::server::HOT_PANE
            && srv.hot_over.load(Ordering::Relaxed)
            && srv.setting_bool("scrollback_compress", true)
        {
            self.compact_now(true, Some(Instant::now() + HOT_SHARE));
        }
    }

    /// What the parser has left behind: the server hears of it at every [`HOT_STEP`].
    fn note_hot(&self, srv: &Server, hot: u64) {
        self.hot.store(hot, Ordering::Relaxed);
        let told = self.hot_told.load(Ordering::Relaxed);
        if hot < told {
            self.hot_told.store(hot, Ordering::Relaxed);
        } else if hot - told >= HOT_STEP {
            self.hot_told.store(hot, Ordering::Relaxed);
            srv.hot_grew.notify_one();
        }
    }

    /// `until`: no longer than that, and the rest later.
    fn compact_now(&self, compress: bool, until: Option<Instant>) -> Option<bool> {
        let mut did = false;
        loop {
            let mut g = self.inner.lock();
            if g.term.compression() != compress {
                g.term.set_compression(compress);
            }
            if !g.term.wants_compaction() {
                return Some(did);
            }
            if self.feed.lock().pending_bytes > 0 {
                return None;
            }
            did = true;
            let more = g.term.compact_step(COMPACT_ROWS);
            self.hot.store(g.term.hot_bytes() as u64, Ordering::Relaxed);
            parking_lot::MutexGuard::unlock_fair(g);
            if !more || until.is_some_and(|t| Instant::now() >= t) {
                return Some(did);
            }
        }
    }

    /// Drop queued input (the process is gone) and wake writers.
    fn drop_input(&self) {
        self.inq.lock().clear();
        self.in_space.notify_waiters();
    }

    /// Terminal state as bytes, with the newest `lines` lines of history, and `pictures` bytes of
    /// images at most. Call with `inner` locked.
    fn parsed(&self, inner: &mut PaneInner, lines: usize, pictures: usize) -> Vec<u8> {
        // Nothing is parsed before a restored pane's snapshot: that is where it starts.
        match self.feed.lock().restoring {
            true => Vec::new(),
            false => inner.term.snapshot_within(lines, pictures),
        }
    }

    /// Terminal state as bytes and what is not parsed yet, and how many chunks that is
    /// ([`FeedQ::unparsed`]). Call with `inner` locked: more output may come, but the parser takes
    /// none of it away.
    fn all_of(
        &self,
        inner: &mut PaneInner,
        plan: &Plan,
        lines: usize,
        pictures: usize,
    ) -> (Vec<u8>, Option<usize>) {
        let mut snap = self.parsed(inner, lines, pictures);
        let raw = self.feed.lock().unparsed(plan);
        for b in raw.iter().flatten() {
            snap.extend_from_slice(b);
        }
        (snap, raw.map(|r| r.len()))
    }

    /// The same as `plan` wants it for `conn`: history is left out until it fits. The I/O loop,
    /// which has other panes to read from, does not have to wait for this.
    fn packed(
        &self,
        inner: &mut PaneInner,
        conn: &ConnQueue,
        plan: &Plan,
    ) -> (Snapshot, Option<usize>) {
        let history = inner.term.primary_history();
        // A little less than its share of the lines: the screen is always there.
        let share = |lines: usize, size: usize| {
            (lines as f64 * 0.9 * plan.bytes as f64 / size.max(1) as f64) as usize
        };
        let mut lines = plan.lines.min(history);
        if lines > 2 * SAMPLE {
            // A large part of them may have to go: how long are they?
            let sample = conn.pack(self.parsed(inner, SAMPLE, 0));
            lines = lines.min(share(SAMPLE, sample.size()));
        }
        let (mut pictures, mut tries) = (usize::MAX, 0);
        loop {
            let (snap, had) = self.all_of(inner, plan, lines, pictures);
            let packed = conn.pack(snap);
            if lines == 0 && packed.size() > plan.frame && pictures > 0 {
                // It is not the history. They are base64: four bytes for three.
                pictures = match pictures {
                    usize::MAX => plan.frame / 8 * 5,
                    _ => 0,
                };
                continue;
            }
            tries += 1;
            if packed.size() <= plan.bytes || lines == 0 {
                let snapshot = Snapshot {
                    data: packed,
                    first: inner.term.snapshot_first(lines),
                    oldest: inner.term.first_stored_line(),
                    size: (inner.term.cols(), inner.term.rows()),
                };
                return (snapshot, had);
            }
            lines = if tries < 4 {
                share(lines, packed.size())
            } else {
                0
            };
        }
    }

    /// Flush at most every 2 s, and no more than ~5% of the time for costly snapshots.
    pub fn flush_due(&self) -> bool {
        let f = self.flush.lock();
        f.0.is_none_or(|t| t.elapsed() >= (f.1 * 20).max(Duration::from_secs(2)))
    }

    pub fn flushed(&self, cost: Duration) {
        *self.flush.lock() = (Some(Instant::now()), cost);
    }

    /// Whether the scrollback was cleared since the last call.
    pub fn take_cleared(&self) -> bool {
        let mut inner = self.inner.lock();
        let now = inner.term.times_cleared();
        std::mem::replace(&mut inner.clears, now) != now
    }

    /// Full snapshot (parsed state plus pending output); clears the dirty flag.
    pub fn snapshot_all(&self) -> Vec<u8> {
        let mut inner = self.inner.lock();
        inner.dirty = false;
        self.all_of(&mut inner, &Plan::ALL, usize::MAX, usize::MAX)
            .0
    }

    /// Subscribe `conn` and queue its response, which `answer` makes from the snapshot it starts
    /// from, so that no output can overtake it; the number is the size of the snapshot as sent.
    /// A client that names the `most` it wants acks the snapshot, and when much output is not
    /// parsed yet, it gets that with a second one. What it still `held` is left out, if it is the
    /// same here.
    /// This takes a while: not for a runtime worker.
    pub fn attach(
        &self,
        conn: &Arc<ConnQueue>,
        most: Option<Most>,
        held: Option<&lb_term::Held>,
        answer: impl FnOnce(Snapshot, Option<lb_term::Same>, &lb_term::Terminal) -> Answer,
    ) {
        let mut plan = conn.attach_plan(self.num, most);
        let mut inner = self.inner.lock();
        let kept = held.and_then(|h| inner.term.find_held(h));
        if let Some(k) = &kept {
            plan.lines = plan.lines.min((inner.term.top_line() - k.end) as usize);
        }
        let (snapshot, had) = self.packed(&mut inner, conn, &plan);
        let answer = answer(snapshot, kept, &inner.term);
        let mut f = self.feed.lock();
        if !f.subs.iter().any(|c| Arc::ptr_eq(c, conn)) {
            f.subs.push(conn.clone());
        }
        conn.attached.lock().insert(self.num);
        conn.drop_pane(self.num);
        if let Some(l) = answer.lines {
            conn.push_lines(l);
        }
        conn.push_json(answer.text.into());
        if most.is_some() {
            conn.attached(self.num, answer.size, had.is_none());
        }
        f.send_rest(self.num, conn, had);
    }

    /// A part of the scrollback for a client that has what is below it: at most `most` lines above
    /// `place`. `answer` gets the number of the place, if there is one, and the lines, if there are
    /// any. This takes a while: not for a runtime worker.
    pub fn older(
        &self,
        conn: &ConnQueue,
        place: &lb_term::Place,
        most: Most,
        answer: impl FnOnce(Option<i64>, Option<Snapshot>, &lb_term::Terminal),
    ) {
        let bytes = conn.attach_plan(self.num, Some(most)).bytes;
        let mut inner = self.inner.lock();
        let at = inner.term.find_place(place);
        let mut lines = most.lines.min(MOST_OLDER) as i64;
        let mut tries = 0;
        let part = at.filter(|_| lines > 0).and_then(|at| {
            loop {
                let (part, first) = inner.term.snapshot_lines(at - lines..at);
                if first >= at {
                    return None;
                }
                let packed = conn.pack(part);
                tries += 1;
                if packed.size() <= bytes || lines <= FEW_OLDER || tries == 4 {
                    return Some(Snapshot {
                        data: packed,
                        first,
                        oldest: inner.term.first_stored_line(),
                        size: (inner.term.cols(), 1),
                    });
                }
                let share = 0.9 * bytes as f64 / packed.size() as f64;
                lines = (((at - first) as f64 * share) as i64).max(FEW_OLDER);
            }
        });
        answer(at, part, &inner.term);
    }

    pub fn detach(&self, conn: &Arc<ConnQueue>) {
        self.feed.lock().subs.retain(|c| !Arc::ptr_eq(c, conn));
        conn.attached.lock().remove(&self.num);
        conn.drop_pane(self.num);
    }

    /// After a queue overflow: queue a fresh snapshot for `conn`, atomically with new output.
    /// This takes a while: not for a runtime worker.
    pub fn resync(&self, conn: &Arc<ConnQueue>) {
        self.resync_while(conn, || ());
    }

    /// `made` runs once the snapshot is made, before anything is queued.
    fn resync_while(&self, conn: &Arc<ConnQueue>, made: impl FnOnce()) {
        let plan = conn.plan(self.num);
        if plan.slow() {
            // Output that is not parsed yet would go out as it is, up to 4 MiB of it.
            self.drain(SETTLE);
        }
        let mut inner = self.inner.lock();
        let (snapshot, had) = self.packed(&mut inner, conn, &plan);
        made();
        let f = self.feed.lock();
        if !f.subs.iter().any(|c| Arc::ptr_eq(c, conn)) || !conn.is_behind(self.num) {
            // Detached, or attached again, which gave it a snapshot.
            conn.finish_resync(self.num, None, false);
            return;
        }
        conn.finish_resync(self.num, Some(snapshot), had.is_none());
        f.send_rest(self.num, conn, had);
    }

    /// Drop every subscriber and keep the pane running (an undoable close, closed.rs).
    pub fn detach_all(&self) -> Vec<Arc<ConnQueue>> {
        std::mem::take(&mut self.feed.lock().subs)
    }

    /// Pane closed: drop subscribers and stop the parser.
    pub fn close(&self) -> Vec<Arc<ConnQueue>> {
        let mut f = self.feed.lock();
        f.closed = true;
        let subs = std::mem::take(&mut f.subs);
        drop(f);
        self.feed_cv.notify_all();
        subs
    }

    /// Wait until everything read so far has been parsed (bounded), including output waiting
    /// for kitty file reads.
    pub fn drain(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        let mut f = self.feed.lock();
        while (!f.pending.is_empty() || f.parsing || self.gfx_q.lock().busy()) && !f.closed {
            if self.feed_cv.wait_until(&mut f, deadline).timed_out() {
                break;
            }
        }
    }

    /// Whether the program has printed something that is not on `inner`'s screen yet. Ask with `inner` locked:
    /// then nothing gets there in between. The places are looked at in the order in which output passes them,
    /// so none of it goes by unseen.
    pub fn behind(&self) -> bool {
        // Whoever has `io` just now may want `inner`: do not wait for it, but look again.
        let waits = self.io.try_lock().is_none_or(|io| {
            let io = io.as_ref();
            io.is_some_and(|io| unread(io.master.as_ref()))
        });
        if waits || self.reading.load(Ordering::SeqCst) {
            return true;
        }
        let f = self.feed.lock();
        !f.closed && (!f.pending.is_empty() || f.parsing || self.gfx_q.lock().busy())
    }

    /// Clear screen and scrollback (and the blocks in them), in order with pending output.
    pub fn clear(&self) {
        self.drain(Duration::from_millis(500));
        let mut inner = self.inner.lock();
        // lb_term::clear_history drops history before its ESC[2J, and alacritty's ESC[2J on the
        // primary screen pushes the screen into history; a second call removes that copy.
        inner.term.clear_history();
        inner.term.clear_history();
        inner.dirty = true;
        self.dirty.store(true, Ordering::Relaxed);
    }

    fn token(&self) -> Option<u64> {
        self.io.lock().as_ref().map(|io| io.token)
    }

    /// Terminal replies (DA, DSR, ...) go straight to the PTY, ahead of nothing else.
    fn reply(&self, bytes: Vec<u8>) {
        let Some(token) = self.token() else { return };
        {
            let mut q = self.inq.lock();
            q.bytes += bytes.len();
            q.bufs.push_back(bytes);
        }
        if let Ok(io) = ioloop::get() {
            io.send(ioloop::Cmd::Write(token));
        }
    }

    /// Another server is about to go on with this pane, and with its input.
    fn leaves(&self) -> bool {
        let srv = self.srv.get().and_then(Weak::upgrade);
        srv.is_some_and(|s| s.gate.is_closed())
    }

    /// Queue one chunk for the I/O loop; waits while `INPUT_LIMIT` bytes are queued.
    async fn send_chunk(&self, v: Vec<u8>) -> bool {
        loop {
            let space = self.in_space.notified();
            tokio::pin!(space);
            space.as_mut().enable();
            let Some(token) = self.token() else {
                return false;
            };
            {
                let mut q = self.inq.lock();
                if q.bytes < INPUT_LIMIT || self.leaves() {
                    q.bytes += v.len();
                    q.bufs.push_back(v);
                    drop(q);
                    match ioloop::get() {
                        Ok(io) => io.send(ioloop::Cmd::Write(token)),
                        Err(_) => return false,
                    }
                    return true;
                }
            }
            space.await;
        }
    }

    /// Queue input for the PTY in `INPUT_CHUNK` pieces through a small bounded queue.
    /// Returns false if the pane has no live process.
    pub async fn write_input(&self, data: &[u8]) -> bool {
        if self.token().is_none() {
            return false;
        }
        for chunk in data.chunks(INPUT_CHUNK) {
            if !self.send_chunk(chunk.to_vec()).await {
                return false;
            }
        }
        true
    }

    /// Like `write_input` but decodes base64 piece by piece: a big paste is never held whole.
    pub async fn write_input_b64(&self, b64: &str) -> Result<usize, &'static str> {
        use base64::Engine;
        if self.token().is_none() {
            return Err("pane process is not running");
        }
        let mut total = 0;
        // 4 base64 chars = 3 bytes; INPUT_CHUNK / 3 * 4 keeps pieces aligned.
        for piece in b64.as_bytes().chunks(INPUT_CHUNK / 3 * 4) {
            let v = base64::engine::general_purpose::STANDARD
                .decode(piece)
                .map_err(|_| "bad base64")?;
            total += v.len();
            if !self.send_chunk(v).await {
                return Err("pane process is not running");
            }
        }
        Ok(total)
    }

    /// Set the real cell size in pixels (clamped to 1..=1024). Returns true when it changed;
    /// the next [`PaneRt::resize`] reports it to the program.
    pub fn set_cell_px(&self, w: u16, h: u16) -> bool {
        let px = (w.clamp(1, 1024), h.clamp(1, 1024));
        let mut c = self.cell_px.lock();
        if *c == Some(px) {
            return false;
        }
        *c = Some(px);
        drop(c);
        self.inner.lock().term.set_cell_pixels(px.0, px.1);
        true
    }

    /// Cell size in pixels set by [`PaneRt::set_cell_px`], if any.
    pub fn cell_px(&self) -> Option<(u16, u16)> {
        *self.cell_px.lock()
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        let cols = cols.clamp(2, 1000);
        let rows = rows.clamp(1, 500);
        // Pixel fields for TIOCGWINSZ (sixel and image tools size from them); 0 when unknown.
        let (pixel_width, pixel_height) = match self.cell_px() {
            Some((w, h)) => (
                (u32::from(cols) * u32::from(w)).min(u32::from(u16::MAX)) as u16,
                (u32::from(rows) * u32::from(h)).min(u32::from(u16::MAX)) as u16,
            ),
            None => (0, 0),
        };
        if let Some(io) = self.io.lock().as_ref() {
            let _ = io.master.resize(PtySize {
                rows,
                cols,
                pixel_width,
                pixel_height,
            });
        }
        let due = {
            let mut g = self.inner.lock();
            let inner = &mut *g;
            let now = Instant::now();
            inner
                .attn
                .on_resize(now, || crate::ask::Screen::of(&inner.term, inner.agent));
            inner.term.resize(cols, rows);
            inner.tracker.on_resize(now);
            inner.look_due()
        };
        if let Some(srv) = self.srv.get().and_then(Weak::upgrade) {
            srv.look_by(due);
        }
    }

    #[cfg(unix)]
    pub fn foreground_pid(&self) -> Option<i32> {
        self.io
            .lock()
            .as_ref()
            .and_then(|io| io.master.process_group_leader())
    }

    /// Windows: no process groups on a ConPTY.
    #[cfg(windows)]
    pub fn foreground_pid(&self) -> Option<i32> {
        None
    }

    /// Stop the process (SIGHUP) and close the PTY. The I/O loop sees a new generation.
    pub fn kill(&self) {
        {
            let _g = self.current.lock();
            self.epoch.fetch_add(1, Ordering::SeqCst);
        }
        let io = self.io.lock().take();
        if let Some(mut io) = io {
            let _ = io.killer.kill();
            if let Ok(l) = ioloop::get() {
                l.send(ioloop::Cmd::Close(io.token));
            }
            drop(io);
        }
        self.drop_input();
    }

    /// End the process (`pid` and its group: SIGTERM, or SIGKILL with `force`) but keep the PTY:
    /// the exit is noticed like any other, so the pane stays with its output.
    pub fn terminate(&self, pid: u32, force: bool) {
        // Held while signalling: as long as `io` is there the process was not reaped, so the pid
        // is still its own.
        let mut io = self.io.lock();
        if let Some(io) = io.as_mut()
            && !signal_group(pid, force)
        {
            let _ = io.killer.kill();
        }
    }

    /// The process of generation `epoch` exited: drop its PTY. False if the pane was restarted or killed since.
    pub fn finish(&self, epoch: u64) -> bool {
        if self.generation() != epoch {
            return false;
        }
        self.io.lock().take();
        self.drop_input();
        true
    }

    pub fn is_running(&self) -> bool {
        self.io.lock().is_some()
    }
}

/// Signal every process of group `pgid` (SIGTERM, or SIGKILL with `force`). False when there is
/// none.
#[cfg(unix)]
pub fn signal_group(pgid: u32, force: bool) -> bool {
    // 0 and 1 would mean "my own group" and "everything".
    let Ok(pid) = i32::try_from(pgid) else {
        return false;
    };
    if pid <= 1 {
        return false;
    }
    let sig = if force { libc::SIGKILL } else { libc::SIGTERM };
    // SAFETY: kill(2) takes no pointers; a negative pid addresses one process group.
    unsafe { libc::kill(-pid, sig) == 0 }
}

#[cfg(not(unix))]
pub fn signal_group(_pgid: u32, _force: bool) -> bool {
    false
}

pub struct Spawn<'a> {
    pub argv: Vec<String>,
    pub cwd: &'a str,
    pub env: Vec<(String, String)>,
    pub cols: u16,
    pub rows: u16,
}

/// The ssh-agent a client forwards to this machine (docs/ssh.md, "Agent forwarding"): the link
/// `<home>/ssh-agent.sock`, which the client points at its current connection's socket. Every
/// pane gets it, however it was opened, so that each keeps a working agent across reconnects.
///
/// `own` is the agent this server was started with. It stays when the link leads nowhere (the
/// client that made it is gone) and `own` still exists.
#[cfg(unix)]
fn forwarded_agent(
    home: &std::path::Path,
    own: Option<&std::ffi::OsStr>,
) -> Option<std::path::PathBuf> {
    use std::os::unix::fs::FileTypeExt;
    let link = home.join("ssh-agent.sock");
    if !std::fs::symlink_metadata(&link).is_ok_and(|m| m.file_type().is_symlink()) {
        return None;
    }
    let is_socket =
        |p: &std::path::Path| std::fs::metadata(p).is_ok_and(|m| m.file_type().is_socket());
    let use_own = !is_socket(&link) && own.is_some_and(|o| is_socket(std::path::Path::new(o)));
    (!use_own).then_some(link)
}

#[cfg(not(unix))]
fn forwarded_agent(
    _home: &std::path::Path,
    _own: Option<&std::ffi::OsStr>,
) -> Option<std::path::PathBuf> {
    None
}

/// A new terminal. While several programs open terminals, macOS refuses one now and then (error -6,
/// about 1 in 2800 with eight at it) although hundreds are free, and the next try gets it. Besides,
/// a computer has a limited number (`kern.tty.ptmx_max`, 511), and others may close some in a moment.
fn open(size: PtySize) -> anyhow::Result<PtyPair> {
    retry(|| native_pty_system().openpty(size))
}

/// Up to six tries within 310 ms.
fn retry<T>(mut f: impl FnMut() -> anyhow::Result<T>) -> anyhow::Result<T> {
    let mut wait = Duration::from_millis(10);
    loop {
        match f() {
            Err(_) if wait <= Duration::from_millis(160) => std::thread::sleep(wait),
            r => return r,
        }
        wait *= 2;
    }
}

/// Start the pane's process. Returns its pid.
pub fn start(srv: &Arc<Server>, rt: &Arc<PaneRt>, spec: Spawn<'_>) -> anyhow::Result<Option<u32>> {
    let size = PtySize {
        rows: spec.rows.clamp(1, 500),
        cols: spec.cols.clamp(2, 1000),
        pixel_width: 0,
        pixel_height: 0,
    };
    let pair = open(size)?;
    let Some(prog) = spec.argv.first() else {
        anyhow::bail!("empty command")
    };
    let mut cmd = CommandBuilder::new(prog);
    cmd.args(&spec.argv[1..]);
    let cwd = if std::path::Path::new(spec.cwd).is_dir() {
        spec.cwd.to_string()
    } else {
        home_dir()
    };
    cmd.cwd(&cwd);
    for (k, v) in [
        ("TERM", "xterm-256color"),
        ("COLORTERM", "truecolor"),
        ("TERM_PROGRAM", "Ladybird"),
        ("TERM_PROGRAM_VERSION", lb_proto::VERSION),
    ] {
        cmd.env(k, v);
    }
    cmd.env("LADYBIRD_PANE", &rt.id);
    cmd.env("LADYBIRD_SOCKET", srv.socket.as_os_str());
    cmd.env("LADYBIRD_HOME", srv.home.as_os_str());
    if let Some(sock) = forwarded_agent(&srv.home, std::env::var_os("SSH_AUTH_SOCK").as_deref()) {
        cmd.env("SSH_AUTH_SOCK", sock);
    }
    for (k, v) in &spec.env {
        cmd.env(k, v);
    }
    let io = ioloop::get()?;
    lb_common::child::before_fork();
    let child = pair.slave.spawn_command(cmd)?;
    #[cfg(unix)]
    let child = over::started(child);
    drop(pair.slave);
    let pid = child.process_id();
    let file = match master_file(pair.master.as_ref()) {
        Ok(f) => f,
        Err(e) => {
            let mut child = child;
            let _ = child.kill();
            let _ = child.wait();
            return Err(e.into());
        }
    };
    let killer = child.clone_killer();
    let epoch = {
        let _g = rt.current.lock();
        rt.epoch.fetch_add(1, Ordering::SeqCst) + 1
    };
    let token = io.token();
    rt.wait_tx.send_modify(|w| w.exit_code = None);
    rt.inq.lock().clear();
    // Locked, so that a program that ends right away is not finished before `io` is set, and stays
    // there for good. And the loop sees `Add` before any `Write` for this token.
    let mut slot = rt.io.lock();
    io.send(ioloop::Cmd::Add(Box::new(ioloop::Entry::new(
        srv.clone(),
        rt.clone(),
        epoch,
        token,
        file,
        Some(child),
    ))));
    *slot = Some(PtyIo {
        master: pair.master,
        killer,
        token,
    });
    Ok(pid)
}

/// Windows: the ConPTY output and input pipes for the I/O backend.
#[cfg(windows)]
fn master_file(master: &(dyn MasterPty + Send)) -> std::io::Result<ioloop::Streams> {
    Ok(ioloop::Streams {
        reader: master.try_clone_reader().map_err(std::io::Error::other)?,
        writer: master.take_writer().map_err(std::io::Error::other)?,
    })
}

/// Whether the terminal has output that nobody has read. (Its programs have ended: no.)
#[cfg(unix)]
fn unread(master: &(dyn MasterPty + Send)) -> bool {
    let Some(fd) = master.as_raw_fd() else {
        return false;
    };
    let mut look = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: one `pollfd`, and `fd` is open as long as `master` is there. It does not wait.
    let one = unsafe { libc::poll(&mut look, 1, 0) } == 1;
    one && look.revents & (libc::POLLIN | libc::POLLHUP) == libc::POLLIN
}

/// Windows: the pipe is read by a thread that always waits in it.
#[cfg(windows)]
fn unread(_: &(dyn MasterPty + Send)) -> bool {
    false
}

/// A non-blocking handle on the master side for the I/O loop.
#[cfg(unix)]
fn master_file(master: &(dyn MasterPty + Send)) -> std::io::Result<std::fs::File> {
    use std::os::fd::{AsRawFd as _, BorrowedFd, OwnedFd};
    let raw = master
        .as_raw_fd()
        .ok_or_else(|| std::io::Error::other("pty has no fd"))?;
    // SAFETY: `raw` is the master's open fd, alive for this call (we hold `master`).
    let fd: OwnedFd = unsafe { BorrowedFd::borrow_raw(raw) }.try_clone_to_owned()?;
    // SAFETY: plain fcntl on an fd we own.
    let fl = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFL) };
    if fl < 0
        // SAFETY: as above.
        || unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, fl | libc::O_NONBLOCK) } < 0
    {
        return Err(std::io::Error::last_os_error());
    }
    Ok(std::fs::File::from(fd))
}

/// Attach the pane to its server and make sure the parse pool runs. (Parsing used to be one
/// thread per pane; it is now a shared pool, see `parse_turn`.)
pub fn spawn_parser(srv: &Arc<Server>, rt: &Arc<PaneRt>) -> std::io::Result<()> {
    let _ = rt.srv.set(Arc::downgrade(srv));
    pool()?;
    Ok(())
}

struct Pool {
    q: Mutex<PoolQ>,
    cv: Condvar,
    max: usize,
}

#[derive(Default)]
struct PoolQ {
    ready: VecDeque<Arc<PaneRt>>,
    /// Workers started / waiting for work. Workers start on demand (none while every pane is
    /// idle, up to `max` under parallel floods) and then stay.
    spawned: usize,
    idle: usize,
}

static POOL: OnceLock<&'static Pool> = OnceLock::new();

fn pool() -> std::io::Result<&'static Pool> {
    Ok(POOL.get_or_init(|| {
        let max = std::env::var("LB_PARSE_THREADS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or_else(|| {
                std::thread::available_parallelism()
                    .map(|n| n.get().saturating_sub(2))
                    .unwrap_or(2)
            })
            .clamp(1, 6);
        Box::leak(Box::new(Pool {
            q: Mutex::new(PoolQ::default()),
            cv: Condvar::new(),
            max,
        }))
    }))
}

fn pool_submit(rt: Arc<PaneRt>) {
    let Ok(p) = pool() else { return };
    let mut q = p.q.lock();
    q.ready.push_back(rt);
    if q.idle > 0 {
        drop(q);
        p.cv.notify_one();
        return;
    }
    if q.spawned < p.max {
        let i = q.spawned;
        q.spawned += 1;
        drop(q);
        let ok = std::thread::Builder::new()
            .name(format!("lb-parse-{i}"))
            .stack_size(1 << 20)
            .spawn(move || worker(p))
            .is_ok();
        if !ok {
            p.q.lock().spawned -= 1;
        }
    }
    // Otherwise every worker is busy and will pick it up.
}

#[derive(Default)]
struct Scratch {
    events: Vec<TermEvent>,
    chunks: Vec<Bytes>,
}

fn worker(p: &'static Pool) {
    let mut s = Scratch::default();
    loop {
        let mut rt = {
            let mut q = p.q.lock();
            loop {
                if let Some(rt) = q.ready.pop_front() {
                    break rt;
                }
                q.idle += 1;
                p.cv.wait(&mut q);
                q.idle -= 1;
            }
        };
        // Keep parsing the same pane while nobody else is waiting (no handoff, warm caches);
        // otherwise go to the back of the queue so a flood can't starve other panes.
        while parse_turn(&rt, &mut s) {
            let mut q = p.q.lock();
            if q.ready.is_empty() {
                continue;
            }
            q.ready.push_back(rt);
            rt = match q.ready.pop_front() {
                Some(r) => r,
                None => break,
            };
        }
    }
}

/// Parse up to `PARSE_BATCH` of the pane's queued output. Returns true if more is queued (the
/// pane stays scheduled and goes to the back of the queue, so one flood can't starve others).
fn parse_turn(rt: &Arc<PaneRt>, s: &mut Scratch) -> bool {
    let srv = rt.srv.get().and_then(Weak::upgrade);
    let (now, status, attn, due, hot) = {
        let mut g = rt.inner.lock();
        // Not before: somebody else may have kept the lock for long, and the screen has settled when nothing
        // came for a while after this.
        let now = Instant::now();
        let mut snapshot = false;
        let resume = {
            let mut f = rt.feed.lock();
            if f.closed || srv.is_none() {
                f.pending.clear();
                f.restoring = false;
                f.pending_bytes = 0;
                f.scheduled = false;
                drop(f);
                rt.feed_cv.notify_all();
                return false;
            }
            let mut took = 0;
            while took < PARSE_BATCH {
                let Some(c) = f.pending.pop_front() else {
                    break;
                };
                took += c.len();
                s.chunks.push(c);
            }
            snapshot |= std::mem::take(&mut f.restoring);
            rt.fed.fetch_add(took as u64, Ordering::Relaxed);
            f.pending_bytes -= took;
            f.parsing = true;
            if f.pending_bytes <= PENDING_LIMIT {
                f.paused.take()
            } else {
                None
            }
        };
        if let Some(t) = resume
            && let Ok(io) = ioloop::get()
        {
            io.send(ioloop::Cmd::Resume(t));
        }
        let inner = &mut *g;
        let mut changed = false;
        for c in s.chunks.drain(..) {
            let before = s.events.len();
            if std::mem::take(&mut snapshot) {
                s.events.append(&mut inner.term.feed_snapshot(&c));
                inner.clears = inner.term.times_cleared();
            } else {
                inner.term.feed_into(&c, &mut s.events);
            }
            // Tracker effects of events first (in order), then this chunk's output.
            for ev in &s.events[before..] {
                inner.attn.on_event(ev);
                changed |= match ev {
                    TermEvent::Bell => inner.tracker.on_bell(now),
                    TermEvent::Notify { body, .. } => inner.tracker.on_notify(now, body),
                    TermEvent::Status { state, reason } => {
                        inner.tracker.on_protocol(*state, reason.clone())
                    }
                    TermEvent::Report(r) => inner.tracker.on_program_report(r.clone()),
                    TermEvent::ReportCleared(id) => inner.tracker.on_report_cleared(now, id),
                    TermEvent::Prompt => inner.tracker.on_prompt(),
                    TermEvent::CommandStart { .. } => inner.tracker.on_command_start(now),
                    TermEvent::CommandEnd { exit_code, .. } => {
                        inner.tracker.on_command_end(now, *exit_code)
                    }
                    _ => false,
                };
                if matches!(ev, TermEvent::Report(_) | TermEvent::ReportCleared(_)) {
                    // Only the tracker knows what all reports together come to.
                    inner.attn.on_status(inner.tracker.state());
                }
            }
            changed |= inner.tracker.on_output(now, &c);
            inner.attn.on_output(now, &c);
        }
        inner.dirty = true;
        // Attention is re-derived only when an event or a status change may have moved it.
        let attn = match &srv {
            Some(srv) if changed || inner.attn.dirty() => {
                crate::attention::refresh(inner, now, &srv.attn.get())
            }
            _ => None,
        };
        let status = changed.then(|| crate::server::tracked(inner));
        let hot = inner.term.hot_bytes() as u64;
        (now, status, attn, inner.look_due(), hot)
    };
    rt.feed.lock().parsing = false;
    rt.feed_cv.notify_all();
    let Some(srv) = srv else { return false };
    if !s.events.is_empty() {
        let mut last_bell = rt.feed.lock().last_bell;
        dispatch_events(&srv, rt, &mut s.events, &mut last_bell, now);
        rt.feed.lock().last_bell = last_bell;
    }
    if !rt.dirty.swap(true, Ordering::Relaxed) {
        srv.scroll_dirty.notify_one();
    }
    rt.note_hot(&srv, hot);
    srv.look_by(due);
    if status.is_some() {
        srv.tick.notify_one();
    }
    if status.is_some() || attn.is_some() {
        srv.publish(rt, status, attn);
    }
    // Stay scheduled while output is queued.
    let mut f = rt.feed.lock();
    let more = !f.pending.is_empty() && !f.closed;
    if !more {
        f.scheduled = false;
        drop(f);
        // For `settle`.
        rt.feed_cv.notify_all();
        rt.compact_own(&srv, hot);
    }
    more
}

/// Host-side effects of a batch of events, coalesced: one title/cwd (the last), bells at most
/// every 100 ms, replies straight back to the PTY.
fn dispatch_events(
    srv: &Arc<Server>,
    rt: &Arc<PaneRt>,
    events: &mut Vec<TermEvent>,
    last_bell: &mut Option<Instant>,
    now: Instant,
) {
    let last_title = events
        .iter()
        .rposition(|e| matches!(e, TermEvent::Title(_) | TermEvent::ResetTitle));
    let last_cwd = events.iter().rposition(|e| matches!(e, TermEvent::Cwd(_)));
    let mut bell = false;
    for (i, ev) in events.drain(..).enumerate() {
        match ev {
            TermEvent::Reply(bytes) => rt.reply(bytes),
            TermEvent::Title(_) | TermEvent::ResetTitle if Some(i) != last_title => {}
            TermEvent::Cwd(_) if Some(i) != last_cwd => {}
            TermEvent::Bell => bell = true,
            other => srv.on_term_event(rt, other),
        }
    }
    if bell
        && last_bell.is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_millis(100))
    {
        *last_bell = Some(now);
        srv.on_term_event(rt, TermEvent::Bell);
    }
}

#[cfg(unix)]
pub fn home_dir() -> String {
    std::env::var("HOME").unwrap_or_else(|_| "/".into())
}

#[cfg(windows)]
pub fn home_dir() -> String {
    std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .unwrap_or_else(|_| r"C:\".into())
}

/// Default pane command: the login shell (`$SHELL -l`; Windows: the shell alone).
pub fn default_shell_argv() -> Vec<String> {
    if cfg!(windows) {
        vec![default_shell()]
    } else {
        vec![default_shell(), "-l".into()]
    }
}

/// Windows: `%COMSPEC%` (cmd.exe) unless `settings.shell` names pwsh or another shell.
#[cfg(windows)]
pub fn default_shell() -> String {
    std::env::var("COMSPEC")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "cmd.exe".into())
}

/// The user's login shell.
#[cfg(unix)]
pub fn default_shell() -> String {
    std::env::var("SHELL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(fallback_shell)
}

/// `$SHELL` unset: macOS ships zsh as the default login shell.
#[cfg(target_os = "macos")]
fn fallback_shell() -> String {
    "/bin/zsh".into()
}

/// `$SHELL` unset elsewhere: the passwd entry's shell, else `/bin/sh` (containers and minimal
/// images have no zsh).
#[cfg(all(unix, not(target_os = "macos")))]
fn fallback_shell() -> String {
    // SAFETY: getpwuid returns null or a pointer to static storage valid until the next
    // getpw* call; we copy pw_shell out immediately and check both pointers for null.
    let from_passwd = unsafe {
        let pw = libc::getpwuid(libc::geteuid());
        if pw.is_null() || (*pw).pw_shell.is_null() {
            None
        } else {
            std::ffi::CStr::from_ptr((*pw).pw_shell)
                .to_str()
                .ok()
                .map(str::to_owned)
        }
    };
    from_passwd
        .filter(|s| !s.is_empty() && std::path::Path::new(s).is_file())
        .unwrap_or_else(|| "/bin/sh".into())
}

pub fn is_shell(argv: &[String]) -> bool {
    argv.first().is_some_and(|a| {
        let base = a.rsplit('/').next().unwrap_or(a).trim_start_matches('-');
        matches!(
            base,
            "zsh"
                | "bash"
                | "fish"
                | "sh"
                | "dash"
                | "ksh"
                | "tcsh"
                | "csh"
                | "nu"
                | "elvish"
                | "xonsh"
        )
    })
}

/// An interactive shell: a shell binary with only option flags (no script, no `-c`).
pub fn is_interactive_shell(argv: &[String]) -> bool {
    is_shell(argv)
        && argv
            .iter()
            .skip(1)
            .all(|a| a.starts_with('-') && (a.starts_with("--") || !a.contains('c')))
}

/// Resolve a program on PATH; if it cannot be found, run it through the login shell so the
/// user's PATH applies (the server may have been started from Finder with a bare PATH).
pub fn resolve_argv(argv: Vec<String>) -> Vec<String> {
    let Some(prog) = argv.first() else {
        return argv;
    };
    if prog.contains('/') || is_shell(&argv) || on_path(prog) {
        return argv;
    }
    let mut v = vec![
        default_shell(),
        "-lc".into(),
        "exec \"$@\"".into(),
        "ladybird".into(),
    ];
    v.extend(argv);
    v
}

fn on_path(prog: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(prog).is_file()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conn::Out;

    #[test]
    fn a_terminal_that_is_refused_for_a_moment_is_asked_for_again() {
        let mut left = 3;
        let got = retry(|| {
            left -= 1;
            anyhow::ensure!(left == 0, "failed to openpty");
            Ok(7)
        });
        assert_eq!(got.unwrap(), 7);
        let (mut tries, t) = (0, Instant::now());
        let r: anyhow::Result<()> = retry(|| {
            tries += 1;
            anyhow::bail!("no more terminals")
        });
        assert_eq!(r.unwrap_err().to_string(), "no more terminals");
        assert_eq!(tries, 6);
        assert!(t.elapsed() < Duration::from_secs(5));
    }

    /// Whoever has the lock of a pane may keep it for long when the computer is busy. What a program printed
    /// meanwhile is on the screen only after that, and has not settled before the time for it is over.
    #[test]
    fn output_is_as_new_as_the_screen_that_shows_it() {
        let home = lb_common::testdir::TestDir::new("late");
        let tokio = tokio::runtime::Runtime::new().unwrap();
        let srv = Server::new(home.to_path_buf(), "t".into(), tokio.handle().clone());
        let srv = Arc::new(srv);
        let rt = PaneRt::new(1, 80, 24, false);
        spawn_parser(&srv, &rt).unwrap();
        let (begin, free) = {
            let _busy = rt.inner.lock();
            let begin = Instant::now();
            rt.push_output(Bytes::from_static(b"Continue? [y/N] "), None);
            std::thread::sleep(Duration::from_millis(100));
            (begin, Instant::now())
        };
        let (due, settle) = loop {
            let g = rt.inner.lock();
            if !g.term.row_text(0).trim().is_empty() {
                break (g.look_due().unwrap(), g.tracker.settle());
            }
            drop(g);
            assert!(begin.elapsed() < Duration::from_secs(30));
            std::thread::sleep(Duration::from_millis(1));
        };
        assert!(due >= free + settle, "{:?} too early", free + settle - due);
    }

    /// Output is noticed wherever it waits: in the terminal, or to be parsed.
    #[test]
    fn what_is_printed_and_not_on_the_screen_yet_is_known() {
        let home = lb_common::testdir::TestDir::new("behind");
        let tokio = tokio::runtime::Runtime::new().unwrap();
        let srv = Server::new(home.to_path_buf(), "t".into(), tokio.handle().clone());
        let srv = Arc::new(srv);
        let rt = PaneRt::new(1, 80, 24, false);
        spawn_parser(&srv, &rt).unwrap();
        let on_the_screen = |want: &str| {
            let t = Instant::now();
            loop {
                let g = rt.inner.lock();
                if g.term.row_text(0).contains(want) && !rt.behind() {
                    break;
                }
                drop(g);
                assert!(t.elapsed() < Duration::from_secs(30), "no {want:?}");
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        {
            let _no_parsing = rt.inner.lock();
            assert!(!rt.behind());
            rt.push_output(Bytes::from_static(b"one"), None);
            assert!(rt.behind());
        }
        on_the_screen("one");
        {
            let _no_parsing = rt.inner.lock();
            rt.reading.store(true, Ordering::SeqCst);
            assert!(rt.behind());
            rt.reading.store(false, Ordering::SeqCst);
            assert!(!rt.behind());
            let _busy = rt.io.lock();
            assert!(rt.behind(), "nobody knows");
        }
        rt.close();
        assert!(!rt.behind(), "nothing is parsed any more");
    }

    #[cfg(unix)]
    #[test]
    fn a_terminal_says_whether_something_waits_in_it() {
        let pair = portable_pty::native_pty_system()
            .openpty(PtySize::default())
            .unwrap();
        let mut c = CommandBuilder::new("/bin/sh");
        c.args(["-c", "printf one; read x; printf two"]);
        let mut child = pair.slave.spawn_command(c).unwrap();
        let master = pair.master.as_ref();
        let mut file = master_file(master).unwrap();
        let mut write = file.try_clone().unwrap();
        let mut waits = |want: &str| {
            let t = Instant::now();
            while !unread(master) {
                assert!(t.elapsed() < Duration::from_secs(30), "no {want:?}");
                std::thread::sleep(Duration::from_millis(1));
            }
            let (mut got, mut b) = (String::new(), [0; 64]);
            while !got.ends_with(want) {
                match std::io::Read::read(&mut file, &mut b) {
                    Ok(n) => got.push_str(std::str::from_utf8(&b[..n]).unwrap()),
                    Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::WouldBlock),
                }
                assert!(t.elapsed() < Duration::from_secs(30), "{got:?}");
            }
        };
        waits("one");
        assert!(!unread(master), "it is read");
        std::io::Write::write_all(&mut write, b"\n").unwrap();
        waits("two");
        child.wait().unwrap();
        drop(pair.slave);
        assert!(!unread(master), "nobody prints any more");
    }

    /// Nobody waits for a snapshot to be put together. Output that comes meanwhile is in neither
    /// the snapshot nor lost: it comes right after it.
    #[test]
    fn output_during_a_snapshot_comes_after_it() {
        let home = lb_common::testdir::TestDir::new("fit");
        let tokio = tokio::runtime::Runtime::new().unwrap();
        let srv = Server::new(home.to_path_buf(), "t".into(), tokio.handle().clone());
        let srv = Arc::new(srv);
        let rt = PaneRt::new(1, 80, 24, false);
        spawn_parser(&srv, &rt).unwrap();
        let conn = ConnQueue::new(1);
        let mut items = VecDeque::new();
        rt.attach(&conn, None, None, |_, _, _| {
            rt.push_output(Bytes::from_static(b"0\r\n"), None);
            Answer {
                lines: None,
                text: "answer".into(),
                size: 0,
            }
        });
        conn.take(&mut items);
        assert!(matches!(items.pop_front(), Some(Out::Json(m)) if *m == *"answer"));
        assert!(matches!(items.pop_front(), Some(Out::Data(1, b)) if b == "0\r\n"));
        assert!(items.is_empty());

        // Counting up, while the client falls behind again and again. One number comes while each snapshot is made,
        // and the others whenever the computer gets to them.
        let count = Arc::new(Mutex::new(0));
        let more = {
            let (rt, count) = (rt.clone(), count.clone());
            move || {
                let mut n = count.lock();
                *n += 1;
                rt.push_output(Bytes::from(format!("{n}\r\n")), None);
            }
        };
        let others = std::thread::spawn({
            let more = more.clone();
            move || (0..60_000).for_each(|_| more())
        });
        let mut shown = Terminal::new(80, 24, SCROLLBACK_LINES);
        shown.feed(b"0\r\n");
        let mut lines = Vec::<usize>::new();
        let mut last = false;
        while !last {
            last = others.is_finished();
            let too_much = Bytes::from(vec![0; crate::conn::DATA_LIMIT + 1]);
            conn.push_data(1, &too_much);
            assert!(conn.is_behind(1));
            rt.resync_while(&conn, &more);
            conn.take(&mut items);
            assert!(matches!(items.front(), Some(Out::Snapshot(1, _))));
            assert!(items.len() > 1, "what came while it was made is lost");
            for o in items.drain(..) {
                match o {
                    Out::Snapshot(1, s) => {
                        shown = Terminal::new(80, 24, SCROLLBACK_LINES);
                        shown.feed_snapshot(&s);
                    }
                    Out::Data(1, b) => {
                        shown.feed(&b);
                    }
                    _ => panic!("only output and snapshots"),
                }
            }
            let text = shown.text(true, Some(3000));
            lines = text.lines().map(|l| l.parse().unwrap()).collect();
            assert!(lines.windows(2).all(|w| w[1] == w[0] + 1), "{text}");
        }
        others.join().unwrap();
        assert_eq!(lines.last(), Some(&*count.lock()));
    }
}
