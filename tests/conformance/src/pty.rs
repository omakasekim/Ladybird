//! The terminal loop through a real kernel PTY pair.
//!
//! A thread plays the terminal emulator: it reads the PTY master, feeds `lb_term`, and writes
//! every reply back to the master, as ladybirdd does. The test plays the program: it writes to
//! the slave (raw mode) and reads the answers from the slave. Grid checks wait on a `CSI 5 n`
//! fence first, so every byte written before it has been parsed.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use lb_term::{TermEvent, Terminal};

pub struct PtyLoop {
    slave: OwnedFd,
    term: Arc<Mutex<Terminal>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    /// Bytes read from the slave but not yet consumed.
    pending: Vec<u8>,
}

fn cvt(r: libc::c_int) -> io::Result<libc::c_int> {
    if r < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(r)
    }
}

fn poll_in(fd: i32, ms: i32) -> bool {
    let mut p = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: one valid pollfd.
    let n = unsafe { libc::poll(&mut p, 1, ms) };
    n > 0 && (p.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0
}

fn write_all(fd: i32, mut b: &[u8]) -> io::Result<()> {
    while !b.is_empty() {
        // SAFETY: b is a valid buffer of b.len() bytes.
        let n = unsafe { libc::write(fd, b.as_ptr().cast(), b.len()) };
        if n < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted || e.kind() == io::ErrorKind::WouldBlock {
                std::thread::sleep(Duration::from_millis(1));
                continue;
            }
            return Err(e);
        }
        b = &b[n as usize..];
    }
    Ok(())
}

impl PtyLoop {
    pub fn spawn(cols: u16, rows: u16) -> io::Result<PtyLoop> {
        let mut m: libc::c_int = -1;
        let mut s: libc::c_int = -1;
        let ws = libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: cols * 8,
            ws_ypixel: rows * 16,
        };
        // SAFETY: out-pointers are valid; name and termios may be null. openpty only reads the size,
        // which it takes as `*mut` on macOS and as `*const` on Linux.
        cvt(unsafe {
            libc::openpty(
                &mut m,
                &mut s,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::from_ref(&ws).cast_mut(),
            )
        })?;
        // SAFETY: openpty returned two fresh descriptors we now own.
        let (master, slave) = unsafe { (OwnedFd::from_raw_fd(m), OwnedFd::from_raw_fd(s)) };
        // Raw mode: no echo, no CR/LF translation, byte-at-a-time reads.
        // SAFETY: termios is plain data, filled by tcgetattr.
        unsafe {
            let mut t: libc::termios = std::mem::zeroed();
            cvt(libc::tcgetattr(slave.as_raw_fd(), &mut t))?;
            libc::cfmakeraw(&mut t);
            cvt(libc::tcsetattr(slave.as_raw_fd(), libc::TCSANOW, &t))?;
        }
        let term = Arc::new(Mutex::new(Terminal::new(cols, rows, 1000)));
        let stop = Arc::new(AtomicBool::new(false));
        let (t2, s2) = (term.clone(), stop.clone());
        let thread = std::thread::spawn(move || {
            let fd = master.as_raw_fd();
            let mut buf = [0u8; 4096];
            let mut out = Vec::new();
            while !s2.load(Ordering::Relaxed) {
                if !poll_in(fd, 10) {
                    continue;
                }
                // SAFETY: buf is valid for its length.
                let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
                if n <= 0 {
                    break; // EIO once the slave is closed
                }
                out.clear();
                if let Ok(mut t) = t2.lock() {
                    t.feed_into(&buf[..n as usize], &mut out);
                }
                for e in &out {
                    if let TermEvent::Reply(r) = e
                        && write_all(fd, r).is_err()
                    {
                        return;
                    }
                }
            }
        });
        Ok(PtyLoop {
            slave,
            term,
            stop,
            thread: Some(thread),
            pending: Vec::new(),
        })
    }

    /// The program writes to its terminal.
    pub fn write(&mut self, bytes: impl AsRef<[u8]>) {
        write_all(self.slave.as_raw_fd(), bytes.as_ref()).expect("write to pty slave");
    }

    /// Read from the slave until `done(bytes so far)` or the timeout; returns the bytes read
    /// and keeps nothing back.
    pub fn read_until(&mut self, done: impl Fn(&[u8]) -> bool, timeout: Duration) -> Vec<u8> {
        let fd = self.slave.as_raw_fd();
        let end = Instant::now() + timeout;
        let mut got = std::mem::take(&mut self.pending);
        let mut buf = [0u8; 1024];
        while !done(&got) {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            if !poll_in(fd, left.as_millis().clamp(1, 50) as i32) {
                continue;
            }
            // SAFETY: buf is valid for its length.
            let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
            if n <= 0 {
                break;
            }
            got.extend_from_slice(&buf[..n as usize]);
        }
        got
    }

    /// Write `q` and read until the answer ends with `fin` (a final byte or string).
    pub fn query(&mut self, q: &str, fin: &str) -> String {
        self.write(q);
        let f = fin.as_bytes().to_vec();
        let r = self.read_until(|b| b.ends_with(&f), Duration::from_secs(5));
        String::from_utf8_lossy(&r).into_owned()
    }

    /// Wait until everything written so far has been parsed (DSR 5 fence).
    pub fn fence(&mut self) {
        let r = self.query("\x1b[5n", "\x1b[0n");
        assert!(r.ends_with("\x1b[0n"), "no DSR fence reply: {r:?}");
    }

    /// Read the terminal state (call [`PtyLoop::fence`] first).
    pub fn with_term<R>(&self, f: impl FnOnce(&Terminal) -> R) -> R {
        let t = self.term.lock().expect("terminal lock");
        f(&t)
    }
}

impl Drop for PtyLoop {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
