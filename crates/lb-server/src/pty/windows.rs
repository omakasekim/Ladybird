//! Windows I/O backend (ConPTY), same interface as the Unix `ioloop`: ConPTY hands out
//! anonymous pipes, which cannot be polled, so each pane gets a blocking reader thread and a
//! writer thread, and one command thread owns the bookkeeping (pause/resume, EOF grace,
//! exit reporting) with the same semantics as `ioloop.rs`.
//!
//! Type-checked only (cargo check --target x86_64-pc-windows-gnu); not run on Windows yet.

use super::PaneRt;
use crate::server::Server;
use bytes::Bytes;
use parking_lot::{Condvar, Mutex};
use portable_pty::Child;
use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// How long an exited process's PTY may keep producing output (held open by grandchildren).
const EOF_GRACE: Duration = Duration::from_millis(300);

/// The master side's byte streams (ConPTY output pipe and input pipe).
pub(super) struct Streams {
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
}

pub(super) enum Cmd {
    Add(Box<Entry>),
    /// The pane was killed or restarted: stop reading now, keep watching the child.
    Close(u64),
    /// The parser caught up: read again.
    Resume(u64),
    /// Input was queued.
    Write(u64),
    /// Exit status from the waiter thread.
    Exited(u64, i32),
    /// The reader thread hit EOF or an error.
    Eof(u64),
}

/// State shared between the command thread and a pane's reader/writer threads.
#[derive(Default)]
struct Shared {
    /// (paused, closed) for the reader.
    read: Mutex<(bool, bool)>,
    read_cv: Condvar,
    /// (input pending, closed) for the writer.
    write: Mutex<(bool, bool)>,
    write_cv: Condvar,
    closed: AtomicBool,
}

impl Shared {
    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.read.lock().1 = true;
        self.read_cv.notify_all();
        self.write.lock().1 = true;
        self.write_cv.notify_all();
    }

    fn paused(&self) -> bool {
        self.read.lock().0
    }
}

pub(super) struct Entry {
    pub srv: Arc<Server>,
    pub rt: Arc<PaneRt>,
    pub epoch: u64,
    pub token: u64,
    streams: Option<Streams>,
    child: Option<Box<dyn Child + Send + Sync>>,
    shared: Arc<Shared>,
    /// The reader is live (not closed, no EOF yet).
    open: bool,
    eof: bool,
    exit: Option<i32>,
    deadline: Option<Instant>,
    done: bool,
}

impl Entry {
    pub fn new(
        srv: Arc<Server>,
        rt: Arc<PaneRt>,
        epoch: u64,
        token: u64,
        file: Streams,
        child: Box<dyn Child + Send + Sync>,
    ) -> Entry {
        Entry {
            srv,
            rt,
            epoch,
            token,
            streams: Some(file),
            child: Some(child),
            shared: Arc::new(Shared::default()),
            open: true,
            eof: false,
            exit: None,
            deadline: None,
            done: false,
        }
    }
}

pub(super) struct Io {
    cmds: Mutex<Vec<Cmd>>,
    cv: Condvar,
    next: AtomicU64,
}

static IO: OnceLock<Result<&'static Io, String>> = OnceLock::new();

/// The process-wide I/O command thread (started on first use).
pub(super) fn get() -> std::io::Result<&'static Io> {
    IO.get_or_init(|| {
        let init = || -> std::io::Result<&'static Io> {
            let io: &'static Io = Box::leak(Box::new(Io {
                cmds: Mutex::new(Vec::new()),
                cv: Condvar::new(),
                next: AtomicU64::new(1),
            }));
            std::thread::Builder::new()
                .name("lb-io".into())
                .stack_size(512 * 1024)
                .spawn(move || run(io))?;
            Ok(io)
        };
        init().map_err(|e| e.to_string())
    })
    .as_ref()
    .copied()
    .map_err(|e| std::io::Error::other(e.clone()))
}

impl Io {
    pub fn token(&self) -> u64 {
        self.next.fetch_add(1, Ordering::Relaxed)
    }

    pub fn send(&self, c: Cmd) {
        self.cmds.lock().push(c);
        self.cv.notify_one();
    }
}

fn exit_code(s: portable_pty::ExitStatus) -> i32 {
    s.exit_code() as i32
}

fn run(io: &'static Io) {
    let mut entries: HashMap<u64, Box<Entry>> = HashMap::new();
    let mut cmds: Vec<Cmd> = Vec::new();
    loop {
        {
            let mut q = io.cmds.lock();
            if q.is_empty() {
                let now = Instant::now();
                match entries.values().filter_map(|e| e.deadline).min() {
                    Some(d) => {
                        let _ = io.cv.wait_for(&mut q, d.saturating_duration_since(now));
                    }
                    None => io.cv.wait(&mut q),
                }
            }
            std::mem::swap(&mut cmds, &mut *q);
        }
        for c in cmds.drain(..) {
            match c {
                Cmd::Add(mut e) => {
                    let token = e.token;
                    add(io, &mut e);
                    entries.insert(token, e);
                }
                Cmd::Close(t) => {
                    if let Some(e) = entries.get_mut(&t) {
                        e.close();
                        e.rt.drop_input();
                        e.maybe_finish();
                    }
                }
                Cmd::Resume(t) => {
                    if let Some(e) = entries.get_mut(&t) {
                        e.shared.read.lock().0 = false;
                        e.shared.read_cv.notify_all();
                    }
                }
                Cmd::Write(t) => {
                    if let Some(e) = entries.get_mut(&t) {
                        e.shared.write.lock().0 = true;
                        e.shared.write_cv.notify_all();
                    }
                }
                Cmd::Exited(t, code) => {
                    if let Some(e) = entries.get_mut(&t) {
                        e.exited(code);
                    }
                }
                Cmd::Eof(t) => {
                    if let Some(e) = entries.get_mut(&t) {
                        e.eof = true;
                        e.close();
                        e.maybe_finish();
                    }
                }
            }
        }
        let now = Instant::now();
        for e in entries.values_mut() {
            if e.deadline.is_some_and(|d| d <= now) {
                if e.shared.paused() {
                    // The parser is still draining output: keep reading before reporting.
                    e.deadline = Some(now + Duration::from_millis(50));
                } else {
                    e.deadline = None;
                    e.close();
                    e.maybe_finish();
                }
            }
        }
        entries.retain(|_, e| !e.done);
    }
}

fn add(io: &'static Io, e: &mut Entry) {
    if let Some(Streams { reader, writer }) = e.streams.take() {
        let ok_r = spawn_reader(io, e, reader);
        let ok_w = spawn_writer(e, writer);
        if !ok_r || !ok_w {
            e.eof = true;
            e.close();
        }
    }
    if let Some(mut child) = e.child.take() {
        let token = e.token;
        let spawned = std::thread::Builder::new()
            .name(format!("lb-x-{}", e.rt.id))
            .stack_size(64 * 1024)
            .spawn(move || {
                let code = child.wait().map(exit_code).unwrap_or(-1);
                io.send(Cmd::Exited(token, code));
            });
        if spawned.is_err() {
            e.exited(-1);
        }
    }
    // Input queued before the loop saw the pane.
    e.shared.write.lock().0 = true;
    e.shared.write_cv.notify_all();
}

fn spawn_reader(io: &'static Io, e: &Entry, mut reader: Box<dyn Read + Send>) -> bool {
    let rt = e.rt.clone();
    let shared = e.shared.clone();
    let (token, epoch) = (e.token, e.epoch);
    std::thread::Builder::new()
        .name(format!("lb-r-{}", e.rt.id))
        .stack_size(256 * 1024)
        .spawn(move || {
            let mut buf = vec![0u8; super::READ_BUF];
            loop {
                {
                    let mut g = shared.read.lock();
                    while g.0 && !g.1 {
                        shared.read_cv.wait(&mut g);
                    }
                    if g.1 {
                        break;
                    }
                }
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if shared.closed.load(Ordering::SeqCst) {
                            break;
                        }
                        let chunk = Bytes::copy_from_slice(&buf[..n]);
                        match rt.while_current(epoch, || rt.push_pty(chunk, token)) {
                            None => break,
                            Some(true) => shared.read.lock().0 = true,
                            Some(false) => {}
                        }
                    }
                    Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                    // Broken pipe: ConPTY closed.
                    Err(_) => break,
                }
            }
            io.send(Cmd::Eof(token));
        })
        .is_ok()
}

fn spawn_writer(e: &Entry, mut writer: Box<dyn Write + Send>) -> bool {
    let rt = e.rt.clone();
    let shared = e.shared.clone();
    std::thread::Builder::new()
        .name(format!("lb-w-{}", e.rt.id))
        .stack_size(128 * 1024)
        .spawn(move || {
            loop {
                {
                    let mut g = shared.write.lock();
                    while !g.0 && !g.1 {
                        shared.write_cv.wait(&mut g);
                    }
                    if g.1 {
                        return;
                    }
                    g.0 = false;
                }
                // Take one buffer at a time; the blocking write runs without the queue lock.
                loop {
                    let next = {
                        let mut q = rt.inq.lock();
                        q.bufs.pop_front().map(|b| {
                            let off = std::mem::take(&mut q.off);
                            q.bytes = q.bytes.saturating_sub(b.len() - off);
                            (b, off)
                        })
                    };
                    let Some((b, off)) = next else {
                        break;
                    };
                    rt.in_space.notify_waiters();
                    if writer
                        .write_all(&b[off..])
                        .and_then(|_| writer.flush())
                        .is_err()
                    {
                        rt.drop_input();
                        return;
                    }
                }
            }
        })
        .is_ok()
}

impl Entry {
    /// Stop reading and writing (the threads exit at their next wake).
    fn close(&mut self) {
        self.open = false;
        self.shared.close();
    }

    fn exited(&mut self, code: i32) {
        if self.exit.is_some() {
            return;
        }
        self.exit = Some(code);
        self.child = None;
        if self.open && !self.eof {
            self.deadline = Some(Instant::now() + EOF_GRACE);
        }
        self.maybe_finish();
    }

    /// Exited and no more output: report it (off the command thread: draining may take a while).
    fn maybe_finish(&mut self) {
        let Some(code) = self.exit else {
            return;
        };
        if self.open || self.done {
            return;
        }
        self.done = true;
        self.deadline = None;
        self.rt.in_space.notify_waiters();
        let srv = self.srv.clone();
        let rt = self.rt.clone();
        let epoch = self.epoch;
        let report = move || {
            rt.drain(Duration::from_secs(5));
            srv.on_exit(&rt, epoch, code);
        };
        let spawned = std::thread::Builder::new()
            .name(format!("lb-x-{}", self.rt.id))
            .stack_size(256 * 1024)
            .spawn(report);
        if spawned.is_err() {
            self.rt.drain(Duration::from_millis(200));
            self.srv.on_exit(&self.rt, epoch, code);
        }
    }
}
