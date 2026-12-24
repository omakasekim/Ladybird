//! The connection of `lb attach`, read and written by a thread of its own: keys go out while the
//! terminal is still busy with output, and output comes in while a program does not read what was
//! pasted.

use super::Event;
use crate::conn::{Conn, Frame, Incoming, Next};
use anyhow::Result;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Bytes that have come and are not on screen yet. A server with flow control never sends that many
/// ahead; one without has to wait.
const MOST_WAITING: usize = 4 << 20;

#[derive(Default)]
struct Queue {
    frames: VecDeque<Frame>,
    /// Nothing comes after these.
    last: bool,
}

struct Shared {
    queue: Mutex<Queue>,
    waiting: AtomicUsize,
    /// The thread has ended.
    over: AtomicBool,
    wake: Wake,
}

impl Shared {
    fn queue(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The way to the server.
#[derive(Clone)]
pub(super) struct Link(Arc<Shared>);

impl Link {
    /// What comes goes to `events`, with `number`: messages of an earlier connection may still be
    /// there when a new one starts.
    pub fn start(mut conn: Conn, number: u32, events: Sender<Event>) -> Result<Link> {
        conn.do_not_wait()?;
        let shared = Arc::new(Shared {
            queue: Mutex::default(),
            waiting: AtomicUsize::new(0),
            over: AtomicBool::new(false),
            wake: Wake::new()?,
        });
        let sh = shared.clone();
        std::thread::Builder::new()
            .name("lb-link".into())
            .spawn(move || {
                let why = run(conn, &sh, |m| events.send(Event::Came(number, m)).is_ok());
                sh.over.store(true, Ordering::Release);
                let _ = events.send(Event::Lost(number, why.err()));
            })?;
        Ok(Link(shared))
    }

    pub fn send(&self, frame: Frame) {
        self.0.queue().frames.push_back(frame);
        self.0.wake.wake();
    }

    /// So many bytes of what came are on screen.
    pub fn shown(&self, bytes: usize) {
        let before = self.0.waiting.fetch_sub(bytes, Ordering::AcqRel);
        if before >= MOST_WAITING && before - bytes < MOST_WAITING {
            self.0.wake.wake();
        }
    }

    /// Ends the connection when everything is sent, which `most` is enough for.
    pub fn close(&self, most: Duration) {
        self.0.queue().last = true;
        self.0.wake.wake();
        let end = Instant::now() + most;
        while !self.0.over.load(Ordering::Acquire) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

fn run(mut conn: Conn, sh: &Shared, came: impl Fn(Incoming) -> bool) -> Result<()> {
    loop {
        sh.wake.sleeps_again();
        let (frames, last) = {
            let mut q = sh.queue();
            (std::mem::take(&mut q.frames), q.last)
        };
        for f in frames {
            conn.push(f)?;
        }
        let sent = conn.flush()?;
        if last && sent {
            conn.goodbye();
            return Ok(());
        }
        let full = loop {
            if sh.waiting.load(Ordering::Acquire) >= MOST_WAITING {
                break true;
            }
            match conn.next()? {
                Next::Message(m) => {
                    if let Incoming::Binary(b) = &m {
                        sh.waiting.fetch_add(b.len(), Ordering::AcqRel);
                    }
                    if !came(m) {
                        return Ok(());
                    }
                }
                Next::Nothing => break false,
                Next::Closed => return Ok(()),
            }
        };
        sh.wake.wait(&conn, !full, !sent)?;
    }
}

/// Wakes the thread that waits for the connection.
#[cfg(unix)]
struct Wake {
    from: std::os::unix::net::UnixStream,
    to: std::os::unix::net::UnixStream,
    awake: AtomicBool,
}

#[cfg(unix)]
impl Wake {
    fn new() -> std::io::Result<Wake> {
        let (from, to) = std::os::unix::net::UnixStream::pair()?;
        from.set_nonblocking(true)?;
        to.set_nonblocking(true)?;
        Ok(Wake {
            from,
            to,
            awake: AtomicBool::new(false),
        })
    }

    fn wake(&self) {
        use std::io::Write;
        if !self.awake.swap(true, Ordering::AcqRel) {
            // If there is no room, the thread has enough to wake up for.
            let _ = (&self.to).write(&[0]);
        }
    }

    /// To be called before looking for what is new: whoever wakes it from now on has more. In this
    /// order, or the byte that wakes it could be gone while it counts as awake.
    fn sleeps_again(&self) {
        use std::io::Read;
        let _ = (&self.from).read(&mut [0; 16]);
        self.awake.swap(false, Ordering::AcqRel);
    }

    fn wait(&self, conn: &Conn, read: bool, write: bool) -> std::io::Result<()> {
        use rustix::event::{PollFd, PollFlags, poll};
        let mut flags = PollFlags::empty();
        flags.set(PollFlags::IN, read);
        flags.set(PollFlags::OUT, write);
        let mut fds = [
            PollFd::new(&self.from, PollFlags::IN),
            PollFd::from_borrowed_fd(conn.fd(), flags),
        ];
        // With nothing to wait for, a connection that has ended would wake it again and again.
        let n = if flags.is_empty() { 1 } else { 2 };
        match poll(&mut fds[..n], None) {
            Ok(_) | Err(rustix::io::Errno::INTR) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
}

/// Elsewhere reading waits a few milliseconds ([`Conn::do_not_wait`]), and then the thread looks.
#[cfg(not(unix))]
struct Wake;

#[cfg(not(unix))]
impl Wake {
    fn new() -> std::io::Result<Wake> {
        Ok(Wake)
    }

    fn wake(&self) {}

    fn sleeps_again(&self) {}

    fn wait(&self, _conn: &Conn, read: bool, _write: bool) -> std::io::Result<()> {
        if !read {
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use lb_proto::frame::{FRAME_BINARY, FRAME_JSON, encode_frame};
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    use std::sync::mpsc::{Receiver, channel};

    fn start() -> (Link, UnixStream, Receiver<Event>) {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let most = Some(Duration::from_secs(20));
        theirs.set_read_timeout(most).unwrap();
        theirs.set_write_timeout(most).unwrap();
        let (tx, rx) = channel();
        let link = Link::start(Conn::from_unix_stream(ours), 7, tx).unwrap();
        (link, theirs, rx)
    }

    fn frame(kind: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        encode_frame(kind, payload, &mut out);
        out
    }

    fn next(events: &Receiver<Event>) -> Event {
        events.recv_timeout(Duration::from_secs(20)).unwrap()
    }

    /// A long paste goes to a program that does not read. Output comes all the same, and nothing of the
    /// paste is lost when it reads again.
    #[test]
    fn output_does_not_wait_for_a_paste() {
        let (link, mut server, events) = start();
        let paste = vec![b'p'; 8 << 20];
        link.send(Frame::Binary(paste.clone()));
        link.send(Frame::Binary(b"behind it".to_vec()));
        for i in 0..50u8 {
            server.write_all(&frame(FRAME_BINARY, &[i; 1000])).unwrap();
            let Event::Came(7, Incoming::Binary(b)) = next(&events) else {
                panic!("not what was sent");
            };
            assert_eq!(b, [i; 1000]);
        }
        let mut all = [
            frame(FRAME_BINARY, &paste),
            frame(FRAME_BINARY, b"behind it"),
        ]
        .concat();
        let mut got = vec![0; all.len()];
        server.read_exact(&mut got).unwrap();
        assert!(got == all);
        // What was typed last still goes out, and then the server hears that nobody is there.
        link.send(Frame::Binary(b"last".to_vec()));
        link.close(Duration::from_secs(20));
        all.clear();
        server.read_to_end(&mut all).unwrap();
        assert_eq!(all, frame(FRAME_BINARY, b"last"));
        assert!(matches!(next(&events), Event::Lost(7, None)));
    }

    /// The terminal takes nothing: neither does this, after a while.
    #[test]
    fn it_does_not_collect_without_end() {
        let (link, mut server, events) = start();
        let kib = frame(FRAME_BINARY, &[b'x'; 1024]);
        server.set_nonblocking(true).unwrap();
        let (mut sent, mut since) = (0, Instant::now());
        while since.elapsed() < Duration::from_millis(500) {
            match server.write(&kib[sent % kib.len()..]) {
                Ok(n) => {
                    sent += n;
                    since = Instant::now();
                }
                Err(_) => std::thread::sleep(Duration::from_millis(1)),
            }
        }
        assert!(sent < MOST_WAITING + (2 << 20), "{sent} bytes");
        // Whatever is shown makes room.
        for _ in 0..MOST_WAITING / 1024 {
            assert!(matches!(next(&events), Event::Came(..)));
            link.shown(1024);
        }
        // As soon as the thread that reads has got to it.
        let t = Instant::now();
        while server.write(&kib[sent % kib.len()..]).is_err() {
            assert!(t.elapsed() < Duration::from_secs(20), "no room again");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Every frame goes out by itself, whoever sends it, and whenever.
    #[test]
    fn nobody_waits_for_the_next_frame() {
        let (link, server, _events) = start();
        for round in 0..300 {
            for _ in 0..4 {
                let link = link.clone();
                std::thread::spawn(move || link.send(Frame::Json(serde_json::json!(round))));
            }
            let mut buf = vec![0; 4 * frame(FRAME_JSON, round.to_string().as_bytes()).len()];
            (&server).read_exact(&mut buf).unwrap();
        }
    }
}
