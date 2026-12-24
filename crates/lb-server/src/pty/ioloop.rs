//! One event loop for every pane's PTY: reads, writes and child exits on a single kqueue
//! (`polling` crate), so a server with 50 panes runs one I/O thread instead of 150.
//!
//! - Read: a readable master fd is drained (≤ 1 MiB per wake per pane, for fairness) into the
//!   pane's feed queue, which fans out to clients and schedules a parse. Past `PENDING_LIMIT`
//!   unparsed bytes the pane's read interest is switched off until the parser catches up
//!   (backpressure to the PTY, as the old blocking reader did by waiting).
//! - Write: input is queued on the pane (`InQ`) and written here when the fd is writable.
//! - Exit: kqueue `EVFILT_PROC`/`NOTE_EXIT` on the child (macOS/BSD), or a pidfd
//!   (`pidfd_open`, readable on exit) in the same poller on Linux; where neither is available
//!   (Linux < 5.3, other platforms) or registration fails, a small waiter thread per child
//!   reports the exit.
//!   The exit is reported after the PTY hit EOF, or 300 ms after the exit (grandchildren may
//!   hold the slave open), like before.
//! - Rest: before another program takes over ([`Hold`]) every loop stops between two turns and
//!   says which programs it has. What they print then stays in the kernel.
//! - A program that is not a child of this process ([`over::Process`]) has its waiter thread, which
//!   asks the system in another way.
//!
//! The fd shares its open file description with portable-pty's master, which is only used for
//! ioctls (resize, foreground pgrp), so making it non-blocking is safe.

use super::{PaneRt, over};
use crate::server::Server;
use bytes::Bytes;
use parking_lot::{Condvar, Mutex};
use polling::{Event, Events, PollMode, Poller};
use portable_pty::Child;
use std::collections::HashMap;
use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::{AsFd, AsRawFd};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// Max `READ_BUF`s read from one pane per wake before serving the others (1 MiB).
const READS_PER_WAKE: usize = 16;
/// How long an exited process's PTY may keep producing output (held open by grandchildren).
const EOF_GRACE: Duration = Duration::from_millis(300);
/// First and longest pause between attempts to reap a process whose exit was announced.
const REAP_FIRST: Duration = Duration::from_millis(1);
const REAP_MAX: Duration = Duration::from_millis(100);
/// A loop turn that read this much means output is flooding ...
const FLOOD_BYTES: usize = 32 * 1024;
/// ... and the loop naps this long before the next wait (≈ 20 KiB more per read burst at
/// 100 MB/s; well under a frame).
const FLOOD_NAP: Duration = Duration::from_micros(200);

pub(super) enum Cmd {
    Add(Box<Entry>),
    /// The pane was killed or restarted: close the fd now, keep watching the child.
    Close(u64),
    /// The parser caught up: read again.
    Resume(u64),
    /// Input was queued.
    Write(u64),
    /// A fallback waiter thread: the process can be reaped.
    Ended(u64),
    /// Stop once this turn is over.
    Hold(Arc<Hold>),
}

/// A program as its loop knows it.
pub(crate) struct Program {
    pub rt: Arc<PaneRt>,
    /// The generation of the pane that it is.
    pub epoch: u64,
    pub pid: Option<u32>,
    /// It is a child of this process.
    pub ours: bool,
    /// Its terminal is read to the end.
    pub eof: bool,
    /// How it ended, if it has.
    pub exit: Option<i32>,
}

#[derive(Default)]
struct Held {
    programs: Vec<Program>,
    stopped: usize,
    over: bool,
}

/// All loops at rest, until [`Hold::release`].
#[derive(Default)]
pub(crate) struct Hold {
    st: Mutex<Held>,
    cv: Condvar,
}

impl Hold {
    /// Stop all loops there are; `None` if one of them does not by `until`.
    pub fn new(until: Instant) -> Option<Arc<Hold>> {
        let hold = Arc::new(Hold::default());
        let loops: Vec<&'static Loop> = match IO.get() {
            Some(Ok(io)) => io.shards.iter().filter_map(|s| s.get().copied()?).collect(),
            _ => Vec::new(),
        };
        for lp in &loops {
            lp.send(Cmd::Hold(hold.clone()));
        }
        let mut st = hold.st.lock();
        while st.stopped < loops.len() {
            if hold.cv.wait_until(&mut st, until).timed_out() && st.stopped < loops.len() {
                drop(st);
                hold.release();
                return None;
            }
        }
        drop(st);
        Some(hold)
    }

    /// What the loops have. Only the first call gets it.
    pub fn programs(&self) -> Vec<Program> {
        std::mem::take(&mut self.st.lock().programs)
    }

    pub fn release(&self) {
        self.st.lock().over = true;
        self.cv.notify_all();
    }

    /// A loop is here, with these.
    fn rest(&self, programs: Vec<Program>) {
        let mut st = self.st.lock();
        st.programs.extend(programs);
        st.stopped += 1;
        self.cv.notify_all();
        while !st.over {
            self.cv.wait(&mut st);
        }
    }
}

pub(super) struct Entry {
    pub srv: Arc<Server>,
    pub rt: Arc<PaneRt>,
    pub epoch: u64,
    pub token: u64,
    pub file: Option<File>,
    pub child: Option<Box<dyn Child + Send + Sync>>,
    pid: Option<u32>,
    eof: bool,
    exit: Option<i32>,
    deadline: Option<Instant>,
    /// The exit was announced but the process could not be reaped yet: when to ask again, and
    /// how long to wait after that.
    reap: Option<(Instant, Duration)>,
    paused: bool,
    writing: bool,
    /// Registered for kqueue exit notification.
    #[cfg_attr(
        not(any(
            target_os = "macos",
            target_os = "ios",
            target_os = "freebsd",
            target_os = "netbsd",
            target_os = "openbsd",
            target_os = "dragonfly"
        )),
        allow(dead_code)
    )]
    proc_watch: Option<std::num::NonZeroI32>,
    /// Linux: the child's pidfd while it is registered with the poller.
    #[cfg(target_os = "linux")]
    pidfd: Option<std::os::fd::OwnedFd>,
    /// Set for a process that is not our child.
    foreign: Option<over::Process>,
    done: bool,
}

impl Entry {
    pub fn new(
        srv: Arc<Server>,
        rt: Arc<PaneRt>,
        epoch: u64,
        token: u64,
        file: File,
        child: Option<Box<dyn Child + Send + Sync>>,
    ) -> Entry {
        Entry {
            srv,
            rt,
            epoch,
            token,
            file: Some(file),
            pid: child.as_ref().and_then(|c| c.process_id()),
            child,
            eof: false,
            exit: None,
            deadline: None,
            reap: None,
            paused: false,
            writing: false,
            proc_watch: None,
            #[cfg(target_os = "linux")]
            pidfd: None,
            foreign: None,
            done: false,
        }
    }

    /// The same for a program that another server has watched until now, and what that one has seen.
    /// `foreign`: when it is not a child of this process.
    pub fn adopted(
        mut self,
        eof: bool,
        exit: Option<i32>,
        foreign: Option<over::Process>,
    ) -> Entry {
        self.foreign = foreign;
        self.eof = eof;
        if eof {
            self.file = None;
        }
        if exit.is_some() {
            self.exit = exit;
            self.child = None;
            // As long as others have its terminal open there may be more output.
            self.deadline = Some(Instant::now() + EOF_GRACE);
        }
        self
    }
}

/// One shard: a poller, its command queue and the thread running `run`.
pub(super) struct Loop {
    poller: Poller,
    cmds: Mutex<Vec<Cmd>>,
}

impl Loop {
    fn send(&self, c: Cmd) {
        let mut q = self.cmds.lock();
        let wake = q.is_empty();
        q.push(c);
        drop(q);
        if wake {
            let _ = self.poller.notify();
        }
    }
}

/// Routes commands to I/O loop shards by token. macOS PTYs hand out ≤ 1 KiB per read, so one
/// thread tops out near ~150 MB/s of syscalls; several panes flooding at once are spread over
/// up to `shards` loops, started on demand (a server whose panes are quiet runs one).
pub(super) struct Io {
    next: AtomicU64,
    shards: Box<[OnceLock<Option<&'static Loop>>]>,
}

static IO: OnceLock<Result<&'static Io, String>> = OnceLock::new();

fn start_loop(i: usize) -> std::io::Result<&'static Loop> {
    let lp: &'static Loop = Box::leak(Box::new(Loop {
        poller: Poller::new()?,
        cmds: Mutex::new(Vec::new()),
    }));
    std::thread::Builder::new()
        .name(format!("lb-io-{i}"))
        .stack_size(512 * 1024)
        .spawn(move || run(lp))?;
    Ok(lp)
}

/// The process-wide I/O router (its first loop starts here).
pub(super) fn get() -> std::io::Result<&'static Io> {
    IO.get_or_init(|| {
        let n = std::env::var("LB_IO_THREADS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or_else(|| {
                std::thread::available_parallelism()
                    .map(|n| n.get() / 3)
                    .unwrap_or(1)
            })
            .clamp(1, 4);
        let first = start_loop(0).map_err(|e| e.to_string())?;
        let shards: Box<[OnceLock<Option<&'static Loop>>]> =
            (0..n).map(|_| OnceLock::new()).collect();
        let _ = shards[0].set(Some(first));
        Ok(&*Box::leak(Box::new(Io {
            next: AtomicU64::new(1),
            shards,
        })))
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
        let t = match &c {
            Cmd::Add(e) => e.token,
            Cmd::Close(t) | Cmd::Resume(t) | Cmd::Write(t) | Cmd::Ended(t) => *t,
            // Goes to every loop, not to that of a program.
            Cmd::Hold(_) => return,
        };
        let i = (t as usize) % self.shards.len();
        let lp = self.shards[i]
            .get_or_init(|| start_loop(i).ok())
            .or_else(|| self.shards[0].get().copied().flatten());
        if let Some(lp) = lp {
            lp.send(c);
        }
    }
}

fn fd_key(token: u64) -> usize {
    (token as usize) << 1
}

#[cfg_attr(
    not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
        target_os = "dragonfly",
        target_os = "linux"
    )),
    allow(dead_code)
)]
fn proc_key(token: u64) -> usize {
    ((token as usize) << 1) | 1
}

fn exit_code(s: portable_pty::ExitStatus) -> i32 {
    s.exit_code() as i32
}

fn run(io: &'static Loop) {
    let mut entries: HashMap<u64, Box<Entry>> = HashMap::new();
    let mut events = Events::new();
    let mut buf = vec![0u8; super::READ_BUF];
    let mut cmds: Vec<Cmd> = Vec::new();
    let mut read_last_turn = 0usize;
    loop {
        if read_last_turn >= FLOOD_BYTES {
            // Flooding: let the PTYs fill up a little so each wake reads more than the ~1 KiB
            // macOS hands out per read (fewer kevent/EAGAIN syscalls per byte). Never when
            // output is interactive-sized.
            std::thread::sleep(FLOOD_NAP);
        }
        read_last_turn = 0;
        let now = Instant::now();
        let timeout = entries
            .values()
            .flat_map(|e| [e.deadline, e.reap.map(|(at, _)| at)])
            .flatten()
            .min()
            .map(|d| d.saturating_duration_since(now));
        events.clear();
        let _ = io.poller.wait(&mut events, timeout);
        std::mem::swap(&mut cmds, &mut *io.cmds.lock());
        let mut hold = None;
        for c in cmds.drain(..) {
            match c {
                Cmd::Add(e) => {
                    let token = e.token;
                    let mut e = e;
                    add(io, &mut e);
                    entries.insert(token, e);
                }
                Cmd::Close(t) => {
                    if let Some(e) = entries.get_mut(&t) {
                        close_fd(io, e);
                        e.rt.drop_input();
                        e.maybe_finish(io);
                    }
                }
                Cmd::Resume(t) => {
                    if let Some(e) = entries.get_mut(&t)
                        && e.paused
                    {
                        e.paused = false;
                        read_last_turn += e.read(io, &mut buf);
                        e.rearm(io);
                    }
                }
                Cmd::Write(t) => {
                    if let Some(e) = entries.get_mut(&t) {
                        e.write(io);
                    }
                }
                Cmd::Ended(t) => {
                    if let Some(e) = entries.get_mut(&t) {
                        e.proc_event(io);
                        e.reap_later();
                    }
                }
                Cmd::Hold(h) => hold = Some(h),
            }
        }
        for ev in events.iter() {
            let token = (ev.key >> 1) as u64;
            let Some(e) = entries.get_mut(&token) else {
                continue;
            };
            if ev.key & 1 == 1 {
                e.proc_event(io);
                e.reap_later();
                continue;
            }
            if ev.readable {
                read_last_turn += e.read(io, &mut buf);
            }
            if ev.writable {
                e.write(io);
            }
        }
        let now = Instant::now();
        for e in entries.values_mut() {
            if e.reap.is_some_and(|(at, _)| at <= now) {
                e.proc_event(io);
                e.reap_later();
            }
            if e.deadline.is_some_and(|d| d <= now) {
                if e.paused {
                    // The parser is still draining output: keep reading before reporting.
                    e.deadline = Some(now + Duration::from_millis(50));
                } else {
                    e.deadline = None;
                    close_fd(io, e);
                    e.maybe_finish(io);
                }
            }
        }
        entries.retain(|_, e| !e.done);
        if let Some(h) = hold {
            h.rest(entries.values().map(|e| e.program()).collect());
        }
    }
}

fn add(io: &'static Loop, e: &mut Entry) {
    if let Some(f) = &e.file {
        // SAFETY: the fd is deleted from the poller (close_fd) before `file` is dropped.
        let r = unsafe {
            io.poller.add_with_mode(
                f.as_raw_fd(),
                Event::readable(fd_key(e.token)),
                PollMode::Level,
            )
        };
        if r.is_err() {
            // Not pollable: treat as closed (the pane shows no output, the exit is still seen).
            e.file = None;
            e.eof = true;
        }
    }
    if e.foreign.is_some() && e.child.is_some() {
        waiter_thread(io, e);
    } else if e.child.is_some() {
        watch_exit(io, e);
    }
    // Input queued before the loop saw the pane.
    e.write(io);
    e.maybe_finish(io);
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd",
    target_os = "dragonfly"
))]
fn watch_exit(io: &'static Loop, e: &mut Entry) {
    use polling::os::kqueue::{PollerKqueueExt, Process, ProcessOps};
    let pid = e
        .child
        .as_ref()
        .and_then(|c| c.process_id())
        .and_then(|p| std::num::NonZeroI32::new(p as i32));
    if let Some(pid) = pid {
        // SAFETY: `pid` is our unreaped child: it is only reaped (try_wait) after this filter
        // fired or was deleted, so the pid cannot be reused while registered.
        let filter = unsafe { Process::from_pid(pid, ProcessOps::Exit) };
        match io
            .poller
            .add_filter(filter, proc_key(e.token), PollMode::Oneshot)
        {
            Ok(()) => {
                e.proc_watch = Some(pid);
                // It may have exited before the filter was in place.
                e.proc_event(io);
                return;
            }
            Err(_) => {
                // SAFETY: as above; deleting only cleans up the poller's bookkeeping.
                let _ = io
                    .poller
                    .delete_filter(unsafe { Process::from_pid(pid, ProcessOps::Exit) });
                if let Some(Ok(Some(s))) = e.child.as_mut().map(|c| c.try_wait()) {
                    let code = exit_code(s);
                    e.child = None;
                    e.exited(io, code);
                    return;
                }
            }
        }
    }
    waiter_thread(io, e);
}

/// Linux: a pidfd (kernel 5.3+) becomes readable when the child exits; it sits in the same
/// epoll set as the PTY fds, so no waiter thread is needed. Falls back to the waiter thread when
/// `pidfd_open` is missing (ENOSYS), refused (seccomp, EPERM) or the poller rejects the fd.
#[cfg(target_os = "linux")]
fn watch_exit(io: &'static Loop, e: &mut Entry) {
    use std::os::fd::{FromRawFd, OwnedFd};
    let pid = e.child.as_ref().and_then(|c| c.process_id());
    if let Some(pid) = pid.filter(|&p| p > 0 && p <= i32::MAX as u32) {
        // SAFETY: plain syscall with integer arguments; `pid` is our unreaped child, so it
        // cannot have been reused by another process.
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, 0u32) };
        if fd >= 0 && fd <= i32::MAX as libc::c_long {
            // SAFETY: the kernel just returned this fd and nothing else owns it.
            let fd = unsafe { OwnedFd::from_raw_fd(fd as i32) };
            // SAFETY: the fd is deleted from the poller (`unwatch_pidfd`) before it is dropped.
            let r = unsafe {
                io.poller.add_with_mode(
                    fd.as_raw_fd(),
                    Event::readable(proc_key(e.token)),
                    PollMode::Oneshot,
                )
            };
            if r.is_ok() {
                e.pidfd = Some(fd);
                // It may have exited before the fd was registered (a zombie's pidfd is readable
                // at once, so this is only the fast path).
                e.proc_event(io);
                return;
            }
        }
    }
    waiter_thread(io, e);
}

#[cfg(not(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd",
    target_os = "dragonfly",
    target_os = "linux"
)))]
fn watch_exit(io: &'static Loop, e: &mut Entry) {
    waiter_thread(io, e);
}

/// Fallback: a tiny thread waits for the end and tells the loop, which reaps the process. (If the thread
/// did, the exit code would be lost when another program takes over right after.)
fn waiter_thread(io: &'static Loop, e: &mut Entry) {
    let (token, pid, foreign) = (e.token, e.pid, e.foreign.clone());
    let spawned = std::thread::Builder::new()
        .name(format!("lb-x-{}", e.rt.id))
        .stack_size(64 * 1024)
        .spawn(move || {
            match foreign {
                Some(p) => p.wait_foreign(),
                None => wait_for_end(pid),
            }
            io.send(Cmd::Ended(token));
        });
    if spawned.is_err() {
        e.exited(io, -1);
    }
}

/// Returns once process `pid` can be reaped, without doing it.
fn wait_for_end(pid: Option<u32>) {
    let Some(pid) = pid.filter(|p| *p > 0) else {
        return;
    };
    loop {
        // SAFETY: `info` is a plain C struct that waitid fills in; WNOWAIT leaves the process as it is.
        let r = unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            let how = libc::WEXITED | libc::WNOWAIT;
            libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, how)
        };
        let again = std::io::Error::last_os_error().kind() == ErrorKind::Interrupted;
        if r == 0 || !again {
            return;
        }
    }
}

fn close_fd(io: &'static Loop, e: &mut Entry) {
    if let Some(f) = e.file.take() {
        let _ = io.poller.delete(f.as_fd());
        drop(f);
    }
    e.paused = false;
    e.writing = false;
}

impl Entry {
    fn program(&self) -> Program {
        Program {
            rt: self.rt.clone(),
            epoch: self.epoch,
            pid: self.pid,
            ours: self.foreign.is_none(),
            eof: self.eof || self.file.is_none(),
            exit: self.exit,
        }
    }

    fn rearm(&self, io: &'static Loop) {
        if let Some(f) = &self.file {
            let key = fd_key(self.token);
            let ev = match (!self.paused, self.writing) {
                (true, true) => Event::all(key),
                (true, false) => Event::readable(key),
                (false, true) => Event::writable(key),
                (false, false) => Event::none(key),
            };
            let _ = io.poller.modify_with_mode(f, ev, PollMode::Level);
        }
    }

    /// Drain the PTY. macOS hands out ≤ 1 KiB per read, so reads are coalesced into one
    /// buffer (up to `READ_BUF`) and pushed as one chunk: one allocation, one fan-out and one
    /// parse wake per 64 KiB instead of per KiB.
    /// Returns the bytes read.
    fn read(&mut self, io: &'static Loop, buf: &mut [u8]) -> usize {
        self.rt.reading.store(true, Ordering::SeqCst);
        let n = self.read_all(io, buf);
        self.rt.reading.store(false, Ordering::SeqCst);
        n
    }

    fn read_all(&mut self, io: &'static Loop, buf: &mut [u8]) -> usize {
        let mut hit_eof = false;
        let mut total = 0;
        'wake: while !self.paused && total < READS_PER_WAKE * buf.len() {
            let mut filled = 0;
            let mut drained = false;
            while filled < buf.len() {
                let Some(mut f) = self.file.as_ref() else {
                    return total;
                };
                match f.read(&mut buf[filled..]) {
                    Ok(0) => {
                        hit_eof = true;
                        break;
                    }
                    Ok(n) => filled += n,
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {
                        drained = true;
                        break;
                    }
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    // EIO: the slave side is closed.
                    Err(_) => {
                        hit_eof = true;
                        break;
                    }
                }
            }
            total += filled;
            if filled > 0 {
                let chunk = Bytes::copy_from_slice(&buf[..filled]);
                let push = || self.rt.push_pty(chunk, self.token);
                match self.rt.while_current(self.epoch, push) {
                    None => {
                        close_fd(io, self);
                        return total;
                    }
                    Some(true) => {
                        self.paused = true;
                        self.rearm(io);
                    }
                    Some(false) => {}
                }
            }
            if hit_eof || drained {
                break 'wake;
            }
        }
        if !hit_eof {
            // Drained, paused or out of budget: level-triggered polling brings us back.
            return total;
        }
        self.eof = true;
        close_fd(io, self);
        self.maybe_finish(io);
        total
    }

    fn write(&mut self, io: &'static Loop) {
        let Some(mut f) = self.file.as_ref() else {
            return;
        };
        let want = {
            let mut g = self.rt.inq.lock();
            let q = &mut *g;
            let before = q.bytes;
            while let Some(front) = q.bufs.front() {
                match f.write(&front[q.off..]) {
                    Ok(n) => {
                        q.off += n;
                        q.bytes -= n;
                        if q.off >= front.len() {
                            q.bufs.pop_front();
                            q.off = 0;
                        }
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(_) => {
                        q.clear();
                        break;
                    }
                }
            }
            if q.bytes < before {
                self.rt.in_space.notify_waiters();
            }
            !q.bufs.is_empty()
        };
        if want != self.writing {
            self.writing = want;
            self.rearm(io);
        }
    }

    fn proc_event(&mut self, io: &'static Loop) {
        if self.exit.is_some() {
            return;
        }
        let r = match self.child.as_mut() {
            Some(c) => c.try_wait(),
            None => return,
        };
        let code = match r {
            Ok(Some(s)) => exit_code(s),
            // Not exited (the check right after registering, or a spurious wake): wait for
            // the event. A oneshot pidfd must be re-armed for the next one.
            Ok(None) => {
                #[cfg(target_os = "linux")]
                if let Some(fd) = &self.pidfd {
                    let _ = io.poller.modify(fd, Event::readable(proc_key(self.token)));
                }
                return;
            }
            Err(_) => -1,
        };
        self.exited(io, code);
    }

    /// After an exit event. kqueue announces an exit while the process is still on its way out, so
    /// `try_wait` can say "not yet" (about 1 in 100 on a busy Mac), and that event comes only once:
    /// keep asking. A pidfd is readable only when the process can be reaped, and is armed again.
    fn reap_later(&mut self) {
        #[cfg(target_os = "linux")]
        let again = self.pidfd.is_some();
        #[cfg(not(target_os = "linux"))]
        let again = false;
        if self.exit.is_some() || self.child.is_none() || again {
            self.reap = None;
            return;
        }
        let wait = self.reap.map_or(REAP_FIRST, |(_, w)| w);
        self.reap = Some((Instant::now() + wait, (wait * 2).min(REAP_MAX)));
    }

    fn exited(&mut self, io: &'static Loop, code: i32) {
        if self.exit.is_some() {
            return;
        }
        self.exit = Some(code);
        self.child = None;
        #[cfg(any(
            target_os = "macos",
            target_os = "ios",
            target_os = "freebsd",
            target_os = "netbsd",
            target_os = "openbsd",
            target_os = "dragonfly"
        ))]
        if let Some(pid) = self.proc_watch.take() {
            use polling::os::kqueue::{PollerKqueueExt, Process, ProcessOps};
            // The kernel dropped the filter on exit; this cleans the poller's bookkeeping (it
            // ignores ENOENT). SAFETY: only the pid is used, to identify the registration.
            let _ = io
                .poller
                .delete_filter(unsafe { Process::from_pid(pid, ProcessOps::Exit) });
        }
        #[cfg(target_os = "linux")]
        if let Some(fd) = self.pidfd.take() {
            let _ = io.poller.delete(&fd);
            drop(fd);
        }
        if self.file.is_some() && !self.eof {
            self.deadline = Some(Instant::now() + EOF_GRACE);
        }
        self.maybe_finish(io);
    }

    /// Exited and no more output: report it (off the loop: draining may take a while).
    fn maybe_finish(&mut self, _io: &'static Loop) {
        let Some(code) = self.exit else {
            return;
        };
        if self.file.is_some() || self.done {
            return;
        }
        self.done = true;
        self.deadline = None;
        self.rt.in_space.notify_waiters();
        let srv = self.srv.clone();
        let rt = self.rt.clone();
        let epoch = self.epoch;
        let pass = srv.gate.join("the end of a program");
        let report = move || {
            let _pass = pass;
            rt.drain(Duration::from_secs(5));
            srv.on_exit(&rt, epoch, code);
        };
        let spawned = std::thread::Builder::new()
            .name(format!("lb-x-{}", self.rt.id))
            .stack_size(256 * 1024)
            .spawn(report);
        if spawned.is_err() {
            // No thread: report inline (the drain is bounded).
            self.rt.drain(Duration::from_millis(200));
            self.srv.on_exit(&self.rt, epoch, code);
        }
    }
}
