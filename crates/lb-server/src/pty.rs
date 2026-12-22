//! Pane runtime: PTY, the emulator state, attached subscribers, and the I/O threads.
//!
//! Hot path, per pane (threads block in `read` / on a condvar when idle, so idle CPU is 0):
//! - reader: read ≤ 64 KiB → push one shared `Bytes` to every attached connection queue (never
//!   blocks) and to the parse queue. Clients get output before the server has even parsed it.
//! - parser: `Terminal::feed_into` on queued chunks, status heuristics, events.
//!
//! No JSON anywhere on this path. Reading and parsing overlap, so the PTY drains faster.

use crate::conn::ConnQueue;
use crate::server::Server;
use crate::term::{StatusTracker, TermEvent, Terminal};
use bytes::Bytes;
use lb_proto::model::StatusState;
use parking_lot::{Condvar, Mutex};
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use tokio::sync::watch;

pub const READ_BUF: usize = 64 * 1024;
/// Input is written to the PTY in chunks of this size by the writer thread.
pub const INPUT_CHUNK: usize = 64 * 1024;
pub const SCROLLBACK_LINES: usize = 10_000;

#[derive(Clone, Debug, PartialEq)]
pub struct WaitState {
    pub exit_code: Option<i32>,
    pub state: StatusState,
}

pub struct PaneInner {
    pub term: Terminal,
    pub tracker: StatusTracker,
    /// Scrollback changed since the last flush.
    pub dirty: bool,
}

/// Raw output read from the PTY but not parsed yet, plus the attached connections.
/// The reader thread only ever takes this lock, so reading and fan-out never wait for parsing.
#[derive(Default)]
struct FeedQ {
    pending: VecDeque<Bytes>,
    pending_bytes: usize,
    /// The parser has taken chunks and is feeding them.
    parsing: bool,
    closed: bool,
    subs: Vec<Arc<ConnQueue>>,
}

/// Unparsed output above this makes the reader wait (backpressure to the PTY).
const PENDING_LIMIT: usize = 4 << 20;

struct PtyIo {
    master: Box<dyn MasterPty + Send>,
    input: mpsc::SyncSender<Vec<u8>>,
    killer: Box<dyn ChildKiller + Send + Sync>,
}

pub struct PaneRt {
    pub num: u32,
    pub id: String,
    /// Lock order: `inner` before `feed`.
    pub inner: Mutex<PaneInner>,
    feed: Mutex<FeedQ>,
    feed_cv: Condvar,
    io: Mutex<Option<PtyIo>>,
    pub wait_tx: watch::Sender<WaitState>,
    epoch: AtomicU64,
    /// The PTY has unflushed output (cheap check for the flusher).
    pub dirty: AtomicBool,
    /// (last scrollback flush, its cost): expensive snapshots back off.
    flush: Mutex<(Option<Instant>, Duration)>,
}

impl PaneRt {
    pub fn new(num: u32, cols: u16, rows: u16, is_agent: bool) -> Arc<PaneRt> {
        let (wait_tx, _) = watch::channel(WaitState {
            exit_code: None,
            state: StatusState::Idle,
        });
        Arc::new(PaneRt {
            num,
            id: format!("p{num}"),
            inner: Mutex::new(PaneInner {
                term: Terminal::new(cols.max(2), rows.max(1), SCROLLBACK_LINES),
                tracker: StatusTracker::new(is_agent),
                dirty: false,
            }),
            feed: Mutex::new(FeedQ::default()),
            feed_cv: Condvar::new(),
            io: Mutex::new(None),
            wait_tx,
            epoch: AtomicU64::new(0),
            dirty: AtomicBool::new(false),
            flush: Mutex::new((None, Duration::ZERO)),
        })
    }

    pub fn generation(&self) -> u64 {
        self.epoch.load(Ordering::SeqCst)
    }

    /// Queue output (from the PTY or injected) for parsing and send it to attached clients.
    /// Blocks only when the parser is more than `PENDING_LIMIT` behind.
    fn push_output(&self, b: Bytes, wait_for_space: bool) {
        let mut f = self.feed.lock();
        while wait_for_space && f.pending_bytes > PENDING_LIMIT && !f.closed {
            self.feed_cv.wait(&mut f);
        }
        for s in &f.subs {
            s.push_data(self.num, &b);
        }
        f.pending_bytes += b.len();
        f.pending.push_back(b);
        drop(f);
        self.feed_cv.notify_all();
    }

    /// Bytes that did not come from the PTY (hint lines, separators): parsed and forwarded in order.
    pub fn inject(&self, bytes: &[u8]) {
        self.push_output(Bytes::copy_from_slice(bytes), false);
    }

    /// Terminal state as bytes, including output not parsed yet. Call with `inner` locked.
    fn snapshot_locked(inner: &mut PaneInner, f: &FeedQ) -> Vec<u8> {
        let mut snap = inner.term.snapshot();
        for b in &f.pending {
            snap.extend_from_slice(b);
        }
        snap
    }

    /// Flush at most every 2 s, and no more than ~5% of the time for costly snapshots.
    pub fn flush_due(&self) -> bool {
        let f = self.flush.lock();
        f.0.is_none_or(|t| t.elapsed() >= (f.1 * 20).max(Duration::from_secs(2)))
    }

    pub fn flushed(&self, cost: Duration) {
        *self.flush.lock() = (Some(Instant::now()), cost);
    }

    /// Full snapshot (parsed state plus pending output); clears the dirty flag.
    pub fn snapshot_all(&self) -> Vec<u8> {
        let mut inner = self.inner.lock();
        let f = self.feed.lock();
        inner.dirty = false;
        Self::snapshot_locked(&mut inner, &f)
    }

    /// Subscribe `conn` and return the snapshot it starts from; `then` runs while both locks
    /// are held (queue the response there so no output can overtake it).
    pub fn attach(&self, conn: &Arc<ConnQueue>, then: impl FnOnce(Vec<u8>)) {
        let mut inner = self.inner.lock();
        let mut f = self.feed.lock();
        let snap = Self::snapshot_locked(&mut inner, &f);
        if !f.subs.iter().any(|c| Arc::ptr_eq(c, conn)) {
            f.subs.push(conn.clone());
        }
        conn.attached.lock().insert(self.num);
        conn.drop_pane(self.num);
        then(snap);
    }

    pub fn detach(&self, conn: &Arc<ConnQueue>) {
        self.feed.lock().subs.retain(|c| !Arc::ptr_eq(c, conn));
        conn.attached.lock().remove(&self.num);
        conn.drop_pane(self.num);
    }

    /// After a queue overflow: queue a fresh snapshot for `conn`, atomically with new output.
    pub fn resync(&self, conn: &Arc<ConnQueue>) {
        let mut inner = self.inner.lock();
        let f = self.feed.lock();
        if f.subs.iter().any(|c| Arc::ptr_eq(c, conn)) {
            let snap = Self::snapshot_locked(&mut inner, &f);
            conn.finish_resync(self.num, Some(snap));
        } else {
            conn.finish_resync(self.num, None);
        }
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

    /// Wait until everything read so far has been parsed (bounded).
    pub fn drain(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        let mut f = self.feed.lock();
        while (!f.pending.is_empty() || f.parsing) && !f.closed {
            if self.feed_cv.wait_until(&mut f, deadline).timed_out() {
                break;
            }
        }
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

    fn reply(&self, bytes: Vec<u8>) {
        if let Some(io) = self.io.lock().as_ref() {
            let _ = io.input.try_send(bytes);
        }
    }

    fn input_tx(&self) -> Option<mpsc::SyncSender<Vec<u8>>> {
        self.io.lock().as_ref().map(|io| io.input.clone())
    }

    /// Hand one chunk to the writer thread; waits (off the async runtime) when it is behind.
    async fn send_chunk(tx: &mpsc::SyncSender<Vec<u8>>, v: Vec<u8>) -> bool {
        match tx.try_send(v) {
            Ok(()) => true,
            Err(mpsc::TrySendError::Full(v)) => {
                let tx = tx.clone();
                tokio::task::spawn_blocking(move || tx.send(v).is_ok())
                    .await
                    .unwrap_or(false)
            }
            Err(mpsc::TrySendError::Disconnected(_)) => false,
        }
    }

    /// Queue input for the PTY in `INPUT_CHUNK` pieces through a small bounded queue.
    /// Returns false if the pane has no live process.
    pub async fn write_input(&self, data: &[u8]) -> bool {
        let Some(tx) = self.input_tx() else {
            return false;
        };
        for chunk in data.chunks(INPUT_CHUNK) {
            if !Self::send_chunk(&tx, chunk.to_vec()).await {
                return false;
            }
        }
        true
    }

    /// Like `write_input` but decodes base64 piece by piece: a big paste is never held whole.
    pub async fn write_input_b64(&self, b64: &str) -> Result<usize, &'static str> {
        use base64::Engine;
        let Some(tx) = self.input_tx() else {
            return Err("pane process is not running");
        };
        let mut total = 0;
        // 4 base64 chars = 3 bytes; INPUT_CHUNK / 3 * 4 keeps pieces aligned.
        for piece in b64.as_bytes().chunks(INPUT_CHUNK / 3 * 4) {
            let v = base64::engine::general_purpose::STANDARD
                .decode(piece)
                .map_err(|_| "bad base64")?;
            total += v.len();
            if !Self::send_chunk(&tx, v).await {
                return Err("pane process is not running");
            }
        }
        Ok(total)
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        let cols = cols.clamp(2, 1000);
        let rows = rows.clamp(1, 500);
        if let Some(io) = self.io.lock().as_ref() {
            let _ = io.master.resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            });
        }
        self.inner.lock().term.resize(cols, rows);
    }

    pub fn foreground_pid(&self) -> Option<i32> {
        self.io
            .lock()
            .as_ref()
            .and_then(|io| io.master.process_group_leader())
    }

    /// Stop the process (SIGHUP) and close the PTY. Old reader threads see a new generation.
    pub fn kill(&self) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
        if let Some(mut io) = self.io.lock().take() {
            let _ = io.killer.kill();
            drop(io);
        }
    }

    /// The process of generation `epoch` exited: drop its PTY. False if the pane was restarted or killed since.
    pub fn finish(&self, epoch: u64) -> bool {
        if self.generation() != epoch {
            return false;
        }
        self.io.lock().take();
        true
    }

    pub fn is_running(&self) -> bool {
        self.io.lock().is_some()
    }
}

pub struct Spawn<'a> {
    pub argv: Vec<String>,
    pub cwd: &'a str,
    pub env: Vec<(String, String)>,
    pub cols: u16,
    pub rows: u16,
}

/// Start the pane's process. Returns its pid.
pub fn start(srv: &Arc<Server>, rt: &Arc<PaneRt>, spec: Spawn<'_>) -> anyhow::Result<Option<u32>> {
    let size = PtySize {
        rows: spec.rows.clamp(1, 500),
        cols: spec.cols.clamp(2, 1000),
        pixel_width: 0,
        pixel_height: 0,
    };
    let pair = native_pty_system().openpty(size)?;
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
    for (k, v) in &spec.env {
        cmd.env(k, v);
    }
    let mut child = pair.slave.spawn_command(cmd)?;
    drop(pair.slave);
    let pid = child.process_id();
    let mut reader = pair.master.try_clone_reader()?;
    let mut writer = pair.master.take_writer()?;
    let killer = child.clone_killer();
    // Small bounded queue: a huge paste streams through ~1 MiB at a time.
    let (in_tx, in_rx) = mpsc::sync_channel::<Vec<u8>>(16);
    let epoch = rt.epoch.fetch_add(1, Ordering::SeqCst) + 1;
    rt.wait_tx.send_modify(|w| w.exit_code = None);
    *rt.io.lock() = Some(PtyIo {
        master: pair.master,
        input: in_tx.clone(),
        killer,
    });

    // Writer: owns the PTY write end; blocking writes never touch the async runtime.
    std::thread::Builder::new()
        .name(format!("lb-w-{}", rt.id))
        .stack_size(64 * 1024)
        .spawn(move || {
            while let Ok(buf) = in_rx.recv() {
                if writer.write_all(&buf).is_err() {
                    break;
                }
                let _ = writer.flush();
            }
        })?;

    // Reader: the hot path.
    let (eof_tx, eof_rx) = mpsc::channel::<()>();
    {
        let rt = rt.clone();
        std::thread::Builder::new()
            .name(format!("lb-r-{}", rt.id))
            .stack_size(512 * 1024)
            .spawn(move || {
                read_loop(&rt, epoch, &mut reader);
                let _ = eof_tx.send(());
            })?;
    }
    // Waiter: exit status, reported after the reader drained the PTY (or 300 ms).
    {
        let srv = srv.clone();
        let rt = rt.clone();
        std::thread::Builder::new()
            .name(format!("lb-x-{}", rt.id))
            .stack_size(64 * 1024)
            .spawn(move || {
                let code = match child.wait() {
                    Ok(s) => {
                        if s.signal().is_some() && s.exit_code() == 1 {
                            129
                        } else {
                            s.exit_code() as i32
                        }
                    }
                    Err(_) => -1,
                };
                let _ = eof_rx.recv_timeout(Duration::from_millis(300));
                rt.drain(Duration::from_secs(5));
                srv.on_exit(&rt, epoch, code);
            })?;
    }
    Ok(pid)
}

fn read_loop(rt: &Arc<PaneRt>, epoch: u64, reader: &mut Box<dyn Read + Send>) {
    let mut buf = vec![0u8; READ_BUF];
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        if rt.epoch.load(Ordering::Relaxed) != epoch {
            break;
        }
        rt.push_output(Bytes::copy_from_slice(&buf[..n]), true);
    }
}

/// One parser thread per pane: feeds queued output into the emulator, off the read path.
pub fn spawn_parser(srv: &Arc<Server>, rt: &Arc<PaneRt>) -> std::io::Result<()> {
    let srv = srv.clone();
    let rt = rt.clone();
    std::thread::Builder::new()
        .name(format!("lb-p-{}", rt.id))
        .stack_size(1 << 20)
        .spawn(move || parse_loop(&srv, &rt))?;
    Ok(())
}

fn parse_loop(srv: &Arc<Server>, rt: &Arc<PaneRt>) {
    let mut events: Vec<TermEvent> = Vec::new();
    let mut chunks: Vec<Bytes> = Vec::new();
    let mut last_bell: Option<Instant> = None;
    loop {
        {
            let mut f = rt.feed.lock();
            while f.pending.is_empty() && !f.closed {
                rt.feed_cv.wait(&mut f);
            }
            if f.closed {
                return;
            }
        }
        let now = Instant::now();
        let status = {
            let mut g = rt.inner.lock();
            {
                let mut f = rt.feed.lock();
                chunks.extend(f.pending.drain(..));
                f.pending_bytes = 0;
                f.parsing = true;
            }
            rt.feed_cv.notify_all();
            let inner = &mut *g;
            let mut changed = false;
            for c in chunks.drain(..) {
                let before = events.len();
                inner.term.feed_into(&c, &mut events);
                // Tracker effects of events first (in order), then this chunk's output.
                for ev in &events[before..] {
                    changed |= match ev {
                        TermEvent::Bell => inner.tracker.on_bell(now),
                        TermEvent::Notify { body, .. } => inner.tracker.on_notify(now, body),
                        TermEvent::Status { state, reason } => {
                            inner.tracker.on_protocol(*state, reason.clone())
                        }
                        TermEvent::CommandStart { .. } => inner.tracker.on_command_start(now),
                        TermEvent::CommandEnd { exit_code, .. } => {
                            inner.tracker.on_command_end(now, *exit_code)
                        }
                        _ => false,
                    };
                }
                changed |= inner.tracker.on_output(now, &c);
            }
            inner.dirty = true;
            changed.then(|| crate::server::tracked(&inner.tracker))
        };
        {
            rt.feed.lock().parsing = false;
            rt.feed_cv.notify_all();
        }
        if !events.is_empty() {
            dispatch_events(srv, rt, &mut events, &mut last_bell, now);
        }
        if !rt.dirty.swap(true, Ordering::Relaxed) {
            srv.scroll_dirty.notify_one();
        }
        if srv.ticker_idle.swap(false, Ordering::SeqCst) || status.is_some() {
            srv.tick.notify_one();
        }
        if let Some(t) = status {
            srv.on_tracked(rt, t);
        }
    }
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

pub fn home_dir() -> String {
    std::env::var("HOME").unwrap_or_else(|_| "/".into())
}

/// The user's login shell.
pub fn default_shell() -> String {
    std::env::var("SHELL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/bin/zsh".into())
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
