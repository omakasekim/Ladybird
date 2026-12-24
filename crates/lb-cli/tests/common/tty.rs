//! The terminal of somebody who runs `lb`: a pseudo-terminal, a way to it that may be slow, and at
//! its end a terminal that shows what comes, answers what it is asked, and types.
//!
//! `sshd`, the kernel and the routers take what a program writes long before it is on screen: they hold
//! [`Way::buffer`] bytes, and only then the program has to wait.

use lb_common::testdir::TestDir;
use lb_term::{TermEvent, Terminal};
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

pub const COLS: u16 = 100;
pub const ROWS: u16 = 30;
/// Read at a time: a hundredth of a second at 100 KB/s.
const PIECE: usize = 1000;
/// Somebody's shell, which has the terminal before and after `lb`. What it can read then goes into the
/// file $LB_LEFT, until nothing has come for so many tenths of a second.
const SHELL: &str = r#"
"$0" "$@"
code=$?
stty -icanon -echo min 0 time "$LB_TENTHS"
cat >"$LB_LEFT"
exit $code
"#;

#[derive(Clone, Copy, Debug)]
pub struct Way {
    /// Bytes a second.
    pub rate: f64,
    /// How long a byte is under way, there or back.
    pub delay: Duration,
    /// Bytes held in front of the narrow place.
    pub buffer: usize,
}

impl Way {
    /// A window on the same computer.
    pub const NEAR: Way = Way {
        rate: 200e6,
        delay: Duration::ZERO,
        buffer: 64 * 1024,
    };

    /// `kb` thousand bytes a second, and an answer after `ping` at the earliest. An OpenSSH server
    /// holds 2 MiB of a session's output.
    pub const fn ssh(kb: u32, ping: Duration) -> Way {
        Way {
            rate: kb as f64 * 1000.0,
            delay: Duration::from_nanos(ping.as_nanos() as u64 / 2),
            buffer: 2 << 20,
        }
    }

    fn takes(&self, bytes: usize) -> Duration {
        Duration::from_secs_f64(bytes as f64 / self.rate)
    }
}

type Piece = (Instant, Vec<u8>);

pub struct Tty {
    child: Child,
    pub term: Terminal,
    /// Bytes that arrived.
    pub read: usize,
    /// What the terminal answers when it is asked. Off for one that knows no questions.
    pub answers: bool,
    way: Way,
    from: Receiver<Piece>,
    next: Option<Piece>,
    to: Sender<Piece>,
    pty: File,
    dir: TestDir,
}

impl Tty {
    pub fn start(lb: Command, way: Way) -> Tty {
        let dir = TestDir::short("tty");
        let mut lb = in_a_shell(&lb);
        // An answer that is on its way when `lb` ends comes within the time there and back.
        let tenths = (way.delay * 4).as_millis() / 100 + 1;
        lb.env("LB_LEFT", dir.join("left"))
            .env("LB_TENTHS", tenths.to_string());
        let size = winsize(COLS, ROWS);
        let (mut master, mut slave) = (-1, -1);
        // SAFETY: both pointers are to live integers, `size` outlives the call, and null means the
        // default name and settings.
        let r = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::from_ref(&size).cast_mut(),
            )
        };
        assert_eq!(r, 0, "openpty: {}", std::io::Error::last_os_error());
        // SAFETY: openpty has just made them, and nobody else has them.
        let (pty, slave) = unsafe { (File::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
        lb.stdin(slave.try_clone().unwrap())
            .stdout(slave.try_clone().unwrap())
            .stderr(slave.try_clone().unwrap());
        // SAFETY: only two system calls, on the descriptor the child has as its stdin.
        unsafe {
            lb.pre_exec(|| {
                // This terminal is its own, or it would not hear of another size.
                if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = lb.spawn().unwrap();
        // The command holds the other end open as long as it lives.
        drop(lb);
        let (tx, from) = channel();
        let mut out = pty.try_clone().unwrap();
        std::thread::spawn(move || {
            let mut buf = [0u8; PIECE];
            // When everything taken so far is through the narrow place.
            let mut free = Instant::now();
            loop {
                // After a sleep that took too long (a virtual Mac may take 100 ms for 10) the next reads
                // make up for it. Only the time in which there is nothing to take is lost.
                let idle = !readable(&out);
                let Ok(n @ 1..) = out.read(&mut buf) else {
                    return;
                };
                if idle {
                    free = free.max(Instant::now());
                }
                free += way.takes(n);
                if tx.send((free + way.delay, buf[..n].to_vec())).is_err() {
                    return;
                }
                let waits = free.saturating_duration_since(Instant::now());
                std::thread::sleep(waits.saturating_sub(way.takes(way.buffer)));
            }
        });
        let (to, keys) = channel::<Piece>();
        let mut typed = pty.try_clone().unwrap();
        std::thread::spawn(move || {
            for (at, bytes) in keys {
                std::thread::sleep(at.saturating_duration_since(Instant::now()));
                if typed.write_all(&bytes).is_err() {
                    return;
                }
            }
        });
        Tty {
            child,
            term: Terminal::new(COLS, ROWS, 20_000),
            read: 0,
            answers: true,
            way,
            from,
            next: None,
            to,
            pty,
            dir,
        }
    }

    pub fn send(&mut self, s: &str) {
        let at = Instant::now() + self.way.delay;
        self.to.send((at, s.as_bytes().to_vec())).unwrap();
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.term.resize(cols, rows);
        let size = winsize(cols, rows);
        // SAFETY: the descriptor is ours, and `size` outlives the call.
        let r = unsafe { libc::ioctl(self.pty.as_raw_fd(), libc::TIOCSWINSZ, &size) };
        assert_eq!(r, 0, "TIOCSWINSZ: {}", std::io::Error::last_os_error());
    }

    fn show(&mut self, bytes: &[u8]) {
        self.read += bytes.len();
        for e in self.term.feed(bytes) {
            if let TermEvent::Reply(r) = e
                && self.answers
            {
                let _ = self.to.send((Instant::now() + self.way.delay, r));
            }
        }
    }

    /// Shows what comes until then, or the next piece of it. False when it is time.
    fn piece(&mut self, until: Instant) -> bool {
        let left = || until.saturating_duration_since(Instant::now());
        if self.next.is_none() {
            self.next = self.from.recv_timeout(left()).ok();
        }
        match self.next.take_if(|(at, _)| *at <= until) {
            Some((at, bytes)) => {
                std::thread::sleep(at.saturating_duration_since(Instant::now()));
                self.show(&bytes);
                true
            }
            None => {
                std::thread::sleep(left());
                false
            }
        }
    }

    /// Lets `d` go by.
    pub fn pump(&mut self, d: Duration) {
        let end = Instant::now() + d;
        while self.piece(end) {}
    }

    /// How long it takes until the terminal is as it should be. None: not within `most`.
    pub fn until(
        &mut self,
        most: Duration,
        mut is: impl FnMut(&mut Terminal) -> bool,
    ) -> Option<Duration> {
        let t = Instant::now();
        while t.elapsed() < most {
            if is(&mut self.term) {
                return Some(t.elapsed());
            }
            self.piece(Instant::now() + Duration::from_millis(5));
        }
        None
    }

    pub fn until_text(&mut self, text: &str, most: Duration) -> Option<Duration> {
        self.until(most, |t| t.text(false, None).contains(text))
    }

    #[track_caller]
    pub fn shows(&mut self, text: &str) -> Duration {
        let Some(took) = self.until_text(text, Duration::from_secs(60)) else {
            panic!("no {text:?} in\n{}", self.term.text(false, None));
        };
        took
    }

    /// Nothing comes for a while.
    pub fn quiet(&mut self) {
        let mut last = (Instant::now(), self.read);
        while last.0.elapsed() < Duration::from_millis(600) {
            self.pump(Duration::from_millis(20));
            if self.read != last.1 {
                last = (Instant::now(), self.read);
            }
        }
    }

    /// Waits until `lb` has ended by itself.
    #[track_caller]
    pub fn ended(&mut self, most: Duration) -> ExitStatus {
        let t = Instant::now();
        loop {
            self.pump(Duration::from_millis(10));
            if let Some(s) = self.child.try_wait().unwrap() {
                return s;
            }
            assert!(t.elapsed() < most, "it still runs");
        }
    }

    /// What the shell got after `lb` had [`ended`](Self::ended): answers that came too late.
    pub fn left_over(&self) -> String {
        let left = std::fs::read(self.dir.join("left")).expect("written by the shell");
        String::from_utf8_lossy(&left).into_owned()
    }
}

/// The same command, run by [`SHELL`].
fn in_a_shell(lb: &Command) -> Command {
    let mut sh = Command::new("/bin/sh");
    sh.args(["-c", SHELL])
        .arg(lb.get_program())
        .args(lb.get_args());
    for (name, value) in lb.get_envs() {
        match value {
            Some(v) => sh.env(name, v),
            None => sh.env_remove(name),
        };
    }
    if let Some(dir) = lb.get_current_dir() {
        sh.current_dir(dir);
    }
    sh
}

/// Whether there is something to read now.
fn readable(f: &File) -> bool {
    let mut p = libc::pollfd {
        fd: f.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: one live entry, and it does not wait.
    unsafe { libc::poll(&mut p, 1, 0) > 0 }
}

fn winsize(cols: u16, rows: u16) -> libc::winsize {
    libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

impl Drop for Tty {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
