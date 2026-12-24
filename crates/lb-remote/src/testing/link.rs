//! A slow connection for tests and measurements: a proxy in front of a server's Unix socket, or of a
//! port of this computer, that lets so many bytes a second through in each direction, every one of them
//! late, as the way to another computer does. It counts them, breaks every connection
//! ([`SlowLink::cut`]) and turns new ones away ([`SlowLink::down`]).
//!
//! Only std and threads, so it works beside any runtime, and from a test that has none.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// What a way is like, the same in both directions.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Speed {
    /// Bytes a second.
    pub rate: f64,
    /// How long a byte is under way.
    pub delay: Duration,
    /// Bytes that may stand in front of the narrow place (the sender's socket buffer, the queue of a
    /// router) before the sender has to wait.
    pub buffer: usize,
}

impl Speed {
    /// `kb` thousand bytes a second and an answer after `ping` at the earliest.
    pub fn new(kb: u32, ping: Duration) -> Speed {
        Speed {
            rate: f64::from(kb) * 1000.0,
            delay: ping / 2,
            buffer: 64 * 1024,
        }
    }

    fn takes(&self, bytes: usize) -> Duration {
        Duration::from_secs_f64(bytes as f64 / self.rate)
    }
}

/// Read at a time: what a frame of a network carries, more or less.
const PIECE: usize = 1400;
/// Pieces under way at most: what the receiver does not take holds up the sender in the end.
const UNDER_WAY: usize = 4096;

/// One end of a connection.
enum End {
    Unix(UnixStream),
    Tcp(TcpStream),
}

impl End {
    fn try_clone(&self) -> std::io::Result<End> {
        Ok(match self {
            End::Unix(s) => End::Unix(s.try_clone()?),
            End::Tcp(s) => End::Tcp(s.try_clone()?),
        })
    }

    fn shutdown(&self, how: Shutdown) {
        let _ = match self {
            End::Unix(s) => s.shutdown(how),
            End::Tcp(s) => s.shutdown(how),
        };
    }

    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            End::Unix(s) => s.read(buf),
            End::Tcp(s) => s.read(buf),
        }
    }

    fn write_all(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        match self {
            End::Unix(s) => s.write_all(bytes),
            End::Tcp(s) => s.write_all(bytes),
        }
    }
}

/// Where somebody listens.
#[derive(Clone)]
enum Place {
    Unix(PathBuf),
    Tcp(u16),
}

impl Place {
    fn connect(&self) -> std::io::Result<End> {
        Ok(match self {
            Place::Unix(path) => End::Unix(UnixStream::connect(path)?),
            Place::Tcp(port) => {
                let s = TcpStream::connect((Ipv4Addr::LOCALHOST, *port))?;
                s.set_nodelay(true)?;
                End::Tcp(s)
            }
        })
    }
}

struct Shared {
    speed: Mutex<Speed>,
    down: AtomicBool,
    closing: AtomicBool,
    /// Bytes delivered from the server and to it.
    from_server: AtomicU64,
    to_server: AtomicU64,
    /// Both ends of every connection made so far.
    ends: Mutex<Vec<(End, End)>>,
}

impl Shared {
    fn speed(&self) -> Speed {
        *self.speed.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The proxy. Dropping it breaks its connections and removes its socket.
pub struct SlowLink {
    at: Place,
    shared: Arc<Shared>,
}

impl SlowLink {
    /// Listens on `path` and passes on to the server at `server`.
    pub fn start(path: &Path, server: &Path, speed: Speed) -> std::io::Result<SlowLink> {
        let listener = UnixListener::bind(path)?;
        let accept = move || listener.accept().map(|(s, _)| End::Unix(s));
        let server = Place::Unix(server.to_path_buf());
        SlowLink::listen(Place::Unix(path.to_path_buf()), accept, server, speed)
    }

    /// Listens on a port of its own ([`port`](Self::port)) and passes on to port `server`, all on this
    /// computer.
    pub fn tcp(server: u16, speed: Speed) -> std::io::Result<SlowLink> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let at = Place::Tcp(listener.local_addr()?.port());
        let accept = move || {
            let (s, _) = listener.accept()?;
            s.set_nodelay(true)?;
            Ok(End::Tcp(s))
        };
        SlowLink::listen(at, accept, Place::Tcp(server), speed)
    }

    fn listen(
        at: Place,
        accept: impl Fn() -> std::io::Result<End> + Send + 'static,
        server: Place,
        speed: Speed,
    ) -> std::io::Result<SlowLink> {
        let shared = Arc::new(Shared {
            speed: Mutex::new(speed),
            down: AtomicBool::new(false),
            closing: AtomicBool::new(false),
            from_server: AtomicU64::new(0),
            to_server: AtomicU64::new(0),
            ends: Mutex::new(Vec::new()),
        });
        let sh = shared.clone();
        std::thread::Builder::new()
            .name("slow-link".into())
            .spawn(move || {
                loop {
                    let near = accept();
                    if sh.closing.load(Ordering::Acquire) {
                        return;
                    }
                    let Ok(near) = near else { continue };
                    if sh.down.load(Ordering::Acquire) {
                        continue;
                    }
                    let Ok(far) = server.connect() else {
                        continue;
                    };
                    // A thread that could not start leaves its end closed: the client notices.
                    let _ = connect(&sh, near, far);
                }
            })?;
        Ok(SlowLink { at, shared })
    }

    /// The socket of [`start`](Self::start).
    pub fn path(&self) -> &Path {
        match &self.at {
            Place::Unix(path) => path,
            Place::Tcp(port) => panic!("it listens on port {port}"),
        }
    }

    /// The port of [`tcp`](Self::tcp).
    pub fn port(&self) -> u16 {
        match &self.at {
            Place::Tcp(port) => *port,
            Place::Unix(path) => panic!("it listens on {}", path.display()),
        }
    }

    /// Bytes the client got so far, all connections together.
    pub fn from_server(&self) -> u64 {
        self.shared.from_server.load(Ordering::Relaxed)
    }

    /// Bytes the server got so far.
    pub fn to_server(&self) -> u64 {
        self.shared.to_server.load(Ordering::Relaxed)
    }

    pub fn set_speed(&self, speed: Speed) {
        *self
            .shared
            .speed
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = speed;
    }

    /// Breaks every connection; what was under way is lost. New ones are welcome.
    pub fn cut(&self) {
        let mut ends = self
            .shared
            .ends
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for (a, b) in ends.drain(..) {
            a.shutdown(Shutdown::Both);
            b.shutdown(Shutdown::Both);
        }
    }

    /// While `down`, new connections end at once. Those there are stay: see [`cut`](Self::cut).
    pub fn down(&self, down: bool) {
        self.shared.down.store(down, Ordering::Release);
    }
}

impl Drop for SlowLink {
    fn drop(&mut self) {
        self.shared.closing.store(true, Ordering::Release);
        self.cut();
        // Wakes the listener, which then sees that it is over.
        let _ = self.at.connect();
        if let Place::Unix(path) = &self.at {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn connect(sh: &Arc<Shared>, near: End, far: End) -> std::io::Result<()> {
    let ends = (near.try_clone()?, far.try_clone()?);
    sh.ends
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(ends);
    way(sh, near.try_clone()?, far.try_clone()?, |s| &s.to_server)?;
    way(sh, far, near, |s| &s.from_server)
}

type Piece = (Instant, Vec<u8>);

/// One direction: a thread that takes and one that delivers.
fn way(
    sh: &Arc<Shared>,
    from: End,
    to: End,
    count: fn(&Shared) -> &AtomicU64,
) -> std::io::Result<()> {
    let (tx, rx) = sync_channel::<Piece>(UNDER_WAY);
    let (a, b) = (sh.clone(), sh.clone());
    std::thread::Builder::new()
        .name("slow-link-in".into())
        .spawn(move || take(&a, from, &tx))?;
    std::thread::Builder::new()
        .name("slow-link-out".into())
        .spawn(move || deliver(rx, to, count(&b)))?;
    Ok(())
}

fn take(sh: &Shared, mut from: End, tx: &SyncSender<Piece>) {
    let mut buf = [0u8; PIECE];
    // When everything taken so far is through the narrow place.
    let mut free = Instant::now();
    loop {
        let n = match from.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        let speed = sh.speed();
        free = free.max(Instant::now()) + speed.takes(n);
        if tx.send((free + speed.delay, buf[..n].to_vec())).is_err() {
            return;
        }
        let waits = free.saturating_duration_since(Instant::now());
        std::thread::sleep(waits.saturating_sub(speed.takes(speed.buffer)));
    }
}

fn deliver(rx: Receiver<Piece>, mut to: End, count: &AtomicU64) {
    for (at, piece) in rx {
        std::thread::sleep(at.saturating_duration_since(Instant::now()));
        if to.write_all(&piece).is_err() {
            break;
        }
        count.fetch_add(piece.len() as u64, Ordering::Relaxed);
    }
    to.shutdown(Shutdown::Write);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A server that sends `n` bytes to whoever says something, and returns what it was told.
    fn server(dir: &Path, n: usize) -> PathBuf {
        let path = dir.join("server.sock");
        let l = UnixListener::bind(&path).unwrap();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let mut s = s.unwrap();
                std::thread::spawn(move || {
                    let mut b = [0u8; 64];
                    while matches!(s.read(&mut b), Ok(1..)) {
                        if s.write_all(&vec![7u8; n]).is_err() {
                            return;
                        }
                    }
                });
            }
        });
        path
    }

    #[test]
    fn it_takes_its_time_counts_and_breaks() {
        let dir = tempfile::tempdir().unwrap();
        let at = server(dir.path(), 30_000);
        let speed = Speed::new(100, Duration::from_millis(100));
        let link = SlowLink::start(&dir.path().join("l.sock"), &at, speed).unwrap();
        let mut c = UnixStream::connect(link.path()).unwrap();
        let t = Instant::now();
        c.write_all(b"go").unwrap();
        let mut b = [0u8; 1];
        c.read_exact(&mut b).unwrap();
        let first = t.elapsed();
        assert!(first >= Duration::from_millis(100), "{first:?}");
        let mut rest = vec![0u8; 29_999];
        c.read_exact(&mut rest).unwrap();
        // 30,000 bytes at 100,000 a second, and the way there and back.
        let all = t.elapsed();
        assert!(all >= Duration::from_millis(399), "{all:?}");
        assert!(rest.iter().all(|&b| b == 7));
        assert_eq!((link.from_server(), link.to_server()), (30_000, 2));
        link.cut();
        assert_eq!(c.read(&mut b).unwrap_or(0), 0);
        // Nobody gets through, then everybody.
        link.down(true);
        let mut c = UnixStream::connect(link.path()).unwrap();
        let _ = c.write_all(b"go");
        assert_eq!(c.read(&mut b).unwrap_or(0), 0);
        link.down(false);
        link.set_speed(Speed::new(100_000, Duration::ZERO));
        let mut c = UnixStream::connect(link.path()).unwrap();
        c.write_all(b"go").unwrap();
        c.read_exact(&mut b).unwrap();
        let path = link.path().to_path_buf();
        drop(link);
        assert!(!path.exists());
    }

    #[test]
    fn the_same_for_a_port() {
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let mut b = [0u8; 2];
                let mut s = s.unwrap();
                let _ = s.read_exact(&mut b);
                let _ = s.write_all(&[8u8; 10_000]);
            }
        });
        let link = SlowLink::tcp(port, Speed::new(100, Duration::from_millis(100))).unwrap();
        let mut c = TcpStream::connect(("127.0.0.1", link.port())).unwrap();
        let t = Instant::now();
        c.write_all(b"go").unwrap();
        let mut all = Vec::new();
        c.read_to_end(&mut all).unwrap();
        let took = t.elapsed();
        assert!(took >= Duration::from_millis(199), "{took:?}");
        assert_eq!((all.len(), link.from_server()), (10_000, 10_000));
        link.cut();
        link.down(true);
        let mut c = TcpStream::connect(("127.0.0.1", link.port())).unwrap();
        let _ = c.write_all(b"go");
        assert_eq!(c.read(&mut [0u8; 1]).unwrap_or(0), 0);
    }
}
