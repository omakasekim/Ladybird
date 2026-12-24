//! A pane on its way from one server to the next (handover/mod.rs): what the first one has of it, and
//! how the second one goes on with that.
//!
//! The program notices nothing. It is still a child of the same process, and its terminal was never closed.

use super::ioloop::{self, Program};
use super::{PaneInner, PaneRt, PtyIo, WaitState};
use crate::conn::ConnQueue;
use crate::handover::doc::{Blobs, PanePart, ProgramPart, WaitPart};
use crate::handover::soft;
use crate::server::Server;
use portable_pty::{Child, ChildKiller, ExitStatus, MasterPty, PtySize};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};
use std::time::Instant;

fn cvt(r: libc::c_int) -> io::Result<libc::c_int> {
    if r < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(r)
}

/// The terminal of a program that another server started.
pub(super) struct Master(OwnedFd);

impl Master {
    pub fn new(fd: OwnedFd) -> Master {
        Master(fd)
    }
}

impl MasterPty for Master {
    fn resize(&self, size: PtySize) -> anyhow::Result<()> {
        let ws = libc::winsize {
            ws_row: size.rows,
            ws_col: size.cols,
            ws_xpixel: size.pixel_width,
            ws_ypixel: size.pixel_height,
        };
        // SAFETY: TIOCSWINSZ reads one winsize.
        cvt(unsafe { libc::ioctl(self.0.as_raw_fd(), libc::TIOCSWINSZ as _, &ws) })?;
        Ok(())
    }

    fn get_size(&self) -> anyhow::Result<PtySize> {
        // SAFETY: a plain C struct that TIOCGWINSZ fills in.
        let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
        // SAFETY: as above.
        cvt(unsafe { libc::ioctl(self.0.as_raw_fd(), libc::TIOCGWINSZ as _, &mut ws) })?;
        Ok(PtySize {
            rows: ws.ws_row,
            cols: ws.ws_col,
            pixel_width: ws.ws_xpixel,
            pixel_height: ws.ws_ypixel,
        })
    }

    fn try_clone_reader(&self) -> anyhow::Result<Box<dyn io::Read + Send>> {
        Ok(Box::new(std::fs::File::from(self.0.try_clone()?)))
    }

    fn take_writer(&self) -> anyhow::Result<Box<dyn io::Write + Send>> {
        Ok(Box::new(std::fs::File::from(self.0.try_clone()?)))
    }

    fn process_group_leader(&self) -> Option<libc::pid_t> {
        // SAFETY: tcgetpgrp only takes a descriptor.
        let pid = unsafe { libc::tcgetpgrp(self.0.as_raw_fd()) };
        (pid > 0).then_some(pid)
    }

    fn as_raw_fd(&self) -> Option<RawFd> {
        Some(self.0.as_raw_fd())
    }

    fn tty_name(&self) -> Option<PathBuf> {
        None
    }
}

/// The program of a pane, whether this server started it or one before it, normally in this same process.
///
/// If the other server is gone and this is another process, the program is not our child, and `waitpid` knows
/// nothing about it. Then a thread watches it ([`wait_foreign`](Self::wait_foreign)).
#[derive(Clone, Debug)]
pub(super) struct Process {
    pid: libc::pid_t,
    /// How it ended, as `waitpid` would say it, once that is known; for a foreign one.
    seen: Option<Arc<OnceLock<libc::c_int>>>,
}

impl Process {
    /// `ours`: it is a child of this process. `None` for a number that is not one process.
    pub fn new(pid: u32, ours: bool) -> Option<Process> {
        let pid = libc::pid_t::try_from(pid).ok().filter(|p| *p > 1)?;
        let seen = (!ours).then(Arc::default);
        Some(Process { pid, seen })
    }

    /// Returns once it has ended, with what is known about how.
    pub fn wait_foreign(&self) {
        let status = foreign::wait(self.pid, || self.lives());
        if let (Some(seen), Some(s)) = (&self.seen, status) {
            let _ = seen.set(s);
        }
    }

    fn waitpid(&self, flags: libc::c_int) -> io::Result<Option<ExitStatus>> {
        let mut status = 0;
        loop {
            // SAFETY: waitpid writes one int.
            let r = unsafe { libc::waitpid(self.pid, &mut status, flags) };
            if r == self.pid {
                return Ok(Some(ended(status)));
            }
            if r == 0 {
                return Ok(None);
            }
            let e = io::Error::last_os_error();
            match e.raw_os_error() {
                Some(libc::EINTR) => {}
                Some(libc::ECHILD) => {
                    let seen = self.seen.as_ref().ok_or(e)?;
                    return match seen.get() {
                        Some(status) => Ok(Some(ended(*status))),
                        None if self.lives() => Ok(None),
                        None => Err(io::Error::other("nobody saw how it ended")),
                    };
                }
                _ => return Err(e),
            }
        }
    }

    fn lives(&self) -> bool {
        // SAFETY: signal 0 only asks whether there is such a process.
        let r = unsafe { libc::kill(self.pid, 0) };
        r == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
}

/// The end of a process that is not our child.
mod foreign {
    /// macOS tells everybody of the same user how a process ended.
    #[cfg(target_os = "macos")]
    pub fn wait(pid: libc::pid_t, lives: impl Fn() -> bool) -> Option<libc::c_int> {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        // SAFETY: plain system calls; the structs live for as long as each call, and the descriptor is
        // closed when this returns.
        unsafe {
            let queue = libc::kqueue();
            if queue < 0 {
                return poll(lives);
            }
            let queue = OwnedFd::from_raw_fd(queue);
            let mut change: libc::kevent = std::mem::zeroed();
            change.ident = pid as libc::uintptr_t;
            change.filter = libc::EVFILT_PROC;
            change.flags = libc::EV_ADD | libc::EV_ONESHOT;
            change.fflags = libc::NOTE_EXIT | libc::NOTE_EXITSTATUS;
            let fd = queue.as_raw_fd();
            if libc::kevent(fd, &change, 1, std::ptr::null_mut(), 0, std::ptr::null()) < 0 {
                return poll(lives);
            }
            let mut event: libc::kevent = std::mem::zeroed();
            loop {
                match libc::kevent(fd, std::ptr::null(), 0, &mut event, 1, std::ptr::null()) {
                    1 => break,
                    _ if std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) => {}
                    _ => return poll(lives),
                }
            }
            let known = event.fflags & libc::NOTE_EXITSTATUS != 0;
            known.then_some(event.data as libc::c_int)
        }
    }

    /// Linux tells when, but not how.
    #[cfg(target_os = "linux")]
    pub fn wait(pid: libc::pid_t, lives: impl Fn() -> bool) -> Option<libc::c_int> {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        // SAFETY: plain system calls; the descriptor is closed when this returns.
        unsafe {
            let fd = libc::syscall(libc::SYS_pidfd_open, pid, 0u32);
            let Some(fd) = libc::c_int::try_from(fd).ok().filter(|f| *f >= 0) else {
                return poll(lives);
            };
            let fd = OwnedFd::from_raw_fd(fd);
            let mut p = libc::pollfd {
                fd: fd.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            while libc::poll(&mut p, 1, -1) < 1 {
                if std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                    return poll(lives);
                }
            }
        }
        None
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    pub fn wait(_: libc::pid_t, lives: impl Fn() -> bool) -> Option<libc::c_int> {
        poll(lives)
    }

    fn poll(lives: impl Fn() -> bool) -> Option<libc::c_int> {
        while lives() {
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        None
    }
}

/// What `waitpid` says, as a shell puts it: the code of the program itself, or 128 and the signal that ended it.
fn ended(status: libc::c_int) -> ExitStatus {
    let code = match libc::WIFSIGNALED(status) {
        true => 128 + libc::WTERMSIG(status),
        false => libc::WEXITSTATUS(status),
    };
    ExitStatus::with_exit_code(code as u32)
}

impl ChildKiller for Process {
    fn kill(&mut self) -> io::Result<()> {
        // SAFETY: kill(2) takes no pointers, and `pid` is one process that was not reaped.
        cvt(unsafe { libc::kill(self.pid, libc::SIGHUP) }).map(|_| ())
    }

    fn clone_killer(&self) -> Box<dyn ChildKiller + Send + Sync> {
        Box::new(self.clone())
    }
}

impl Child for Process {
    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.waitpid(libc::WNOHANG)
    }

    fn wait(&mut self) -> io::Result<ExitStatus> {
        loop {
            if let Some(s) = self.waitpid(0)? {
                return Ok(s);
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    fn process_id(&self) -> Option<u32> {
        u32::try_from(self.pid).ok()
    }
}

/// A program that this server has just started. It is waited for in the one way there is for all.
pub(super) fn started(child: Box<dyn Child + Send + Sync>) -> Box<dyn Child + Send + Sync> {
    match child.process_id().and_then(|pid| Process::new(pid, true)) {
        // To drop the other one ends nothing.
        Some(p) => Box::new(p),
        None => child,
    }
}

/// Take over a descriptor that this process was started with.
pub(crate) fn own(fd: RawFd) -> io::Result<OwnedFd> {
    if !crate::handover::fds::is_open(fd) {
        return Err(io::Error::other(format!("descriptor {fd} is not open")));
    }
    crate::handover::fds::close_on_exec(fd, true)?;
    // SAFETY: it is open, and the document gives each one to one owner.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

impl PaneRt {
    /// Nothing is read any more ([`ioloop::Hold`]). Wait until everything that was is parsed, and what
    /// follows from it is done. False when that takes longer than until `until`.
    pub(crate) fn settle(&self, until: Instant) -> bool {
        let mut f = self.feed.lock();
        loop {
            let busy = f.scheduled || !f.pending.is_empty() || self.gfx_q.lock().busy();
            if !busy || f.closed {
                return true;
            }
            if self.feed_cv.wait_until(&mut f, until).timed_out() {
                return false;
            }
        }
    }

    /// Input for a program that does not read it need not wait any more: it goes over as it is
    /// (`send_chunk`).
    pub(crate) fn take_all_input(&self) {
        self.in_space.notify_waiters();
    }

    /// Everything about this pane, at rest: a snapshot, and what is not in it. `programs`: those of all panes,
    /// as their loops have them, with some that are none of a pane any more.
    pub(crate) fn hand_over(&self, programs: &[Program], blobs: &Blobs) -> PanePart {
        let own = |p: &&Program| std::ptr::eq(&*p.rt, self) && p.epoch == self.generation();
        let program = programs.iter().find(own);
        let master = {
            let io = self.io.lock();
            io.as_ref().and_then(|io| io.master.as_raw_fd())
        };
        let program = match (master, program) {
            (Some(fd), Some(p)) => Some(ProgramPart {
                fd,
                pid: p.pid,
                ours: p.ours,
                eof: p.eof,
                exit: p.exit,
            }),
            _ => None,
        };
        let input = {
            let q = self.inq.lock();
            let mut v = Vec::with_capacity(q.bytes);
            for (i, b) in q.bufs.iter().enumerate() {
                v.extend_from_slice(if i == 0 { &b[q.off..] } else { b });
            }
            v
        };
        let questions = self.published.lock().questions;
        let files = self.gfx_files.lock().unfinished();
        let (sent, cell_px) = (*self.sent.lock(), self.cell_px());
        let w = self.wait_tx.borrow().clone();
        let mut g = self.inner.lock();
        let inner = &mut *g;
        let snapshot = inner.term.snapshot();
        PanePart {
            num: self.num,
            cols: inner.term.cols(),
            rows: inner.term.rows(),
            scrollback: inner.term.scrollback_limit(),
            snapshot: blobs.add(snapshot),
            carry: inner.term.carry(),
            files,
            input: blobs.add(input),
            program,
            dirty: self.dirty.load(Ordering::Relaxed),
            wait: WaitPart {
                exit_code: w.exit_code,
                state: w.state,
                need: w.need,
                ends: w.ends,
            },
            sent,
            cell_px,
            agent: inner.agent,
            agent_pid: inner.agent_pid,
            clears: inner.clears,
            tracker: soft::give(&inner.tracker),
            attention: soft::give(&inner.attn),
            questions,
        }
    }

    /// The pane as `part` has it, for `srv`: nothing is read from its terminal and nothing written to it
    /// before [`go_on`](Self::go_on).
    pub(crate) fn take_over(srv: &Arc<Server>, part: &PanePart, data: &[u8]) -> Arc<PaneRt> {
        let rt =
            PaneRt::with_scrollback(part.num, part.cols, part.rows, part.agent, part.scrollback);
        {
            let mut g = rt.inner.lock();
            let inner: &mut PaneInner = &mut g;
            inner.term.feed_snapshot(part.snapshot.of(data));
            inner.term.take_on(part.carry.clone());
            inner.clears = part.clears;
            inner.dirty = part.dirty;
            inner.agent_pid = part.agent_pid;
            if let Some(t) = soft::take("status", &part.tracker) {
                inner.tracker = t;
            }
            if let Some(a) = soft::take("attention", &part.attention) {
                inner.attn = a;
            }
        }
        rt.dirty.store(part.dirty, Ordering::Relaxed);
        rt.gfx_files.lock().go_on(part.files.clone());
        *rt.sent.lock() = part.sent;
        *rt.cell_px.lock() = part.cell_px;
        rt.published.lock().questions = part.questions;
        rt.wait_tx.send_replace(WaitState {
            exit_code: part.wait.exit_code,
            state: part.wait.state,
            need: part.wait.need,
            ends: part.wait.ends,
        });
        let _ = rt.srv.set(Arc::downgrade(srv));
        let input = part.input.of(data);
        if !input.is_empty() {
            let mut q = rt.inq.lock();
            q.bytes = input.len();
            q.bufs.push_back(input.to_vec());
        }
        rt
    }

    /// `conn` was attached to it there.
    pub(crate) fn follow(&self, conn: &Arc<ConnQueue>) {
        self.feed.lock().subs.push(conn.clone());
    }

    /// Read and write the terminal of its program from now on, and watch for its end. `ours`: it is a child
    /// of this process.
    pub(crate) fn go_on(
        self: &Arc<Self>,
        srv: &Arc<Server>,
        p: &ProgramPart,
        ours: bool,
    ) -> anyhow::Result<()> {
        let master = Master::new(own(p.fd)?);
        let file = super::master_file(&master)?;
        let child = p.pid.and_then(|pid| Process::new(pid, ours));
        let killer: Box<dyn ChildKiller + Send + Sync> = match &child {
            Some(c) => Box::new(c.clone()),
            None => Box::new(NoProgram),
        };
        let foreign = child.clone().filter(|_| !ours);
        let io = ioloop::get()?;
        let epoch = {
            let _g = self.current.lock();
            self.epoch.fetch_add(1, Ordering::SeqCst) + 1
        };
        let token = io.token();
        let child = child.map(|c| Box::new(c) as Box<dyn Child + Send + Sync>);
        let entry = ioloop::Entry::adopted(
            ioloop::Entry::new(srv.clone(), self.clone(), epoch, token, file, child),
            p.eof,
            p.exit,
            foreign,
        );
        let mut slot = self.io.lock();
        io.send(ioloop::Cmd::Add(Box::new(entry)));
        *slot = Some(PtyIo {
            master: Box::new(master),
            killer,
            token,
        });
        Ok(())
    }
}

/// Stands for a program without a process id, which only happens when it has ended.
#[derive(Debug)]
struct NoProgram;

impl ChildKiller for NoProgram {
    fn kill(&mut self) -> io::Result<()> {
        Err(io::Error::from_raw_os_error(libc::ESRCH))
    }

    fn clone_killer(&self) -> Box<dyn ChildKiller + Send + Sync> {
        Box::new(NoProgram)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A program has ended while a child of it still has the terminal, so its output is not at the end: the
    /// next server has to be told how it ended, because nobody can ask again. (macOS takes the terminal away
    /// from such a child, so there this lasts for a moment only.)
    #[test]
    fn how_a_program_ended_goes_over_before_the_end_of_its_output() {
        let rt = PaneRt::with_scrollback(1, 80, 24, None, 100);
        let file = std::fs::File::open("/dev/null").unwrap();
        *rt.io.lock() = Some(PtyIo {
            master: Box::new(Master::new(file.into())),
            killer: Box::new(NoProgram),
            token: 1,
        });
        let ended = Program {
            rt: rt.clone(),
            epoch: rt.generation(),
            pid: Some(5),
            ours: true,
            eof: false,
            exit: Some(7),
        };
        let p = rt.hand_over(&[ended], &Blobs::default()).program.unwrap();
        assert_eq!((p.exit, p.eof), (Some(7), false));
    }
}
