//! Kitty graphics file reads (`t=f` / `t=t` / `t=s`, up to 64 MiB) off the I/O loop thread.
//!
//! The I/O loop only scans each chunk ([`FileRewriter::scan`], allocation-free and zero-copy
//! when the chunk holds no `ESC _ G`). A chunk with file reads, and every chunk or `inject` that
//! follows it while the pane still has deferred output, goes into the pane's ordered queue
//! ([`GfxQ`]). A small shared pool (up to [`MAX_WORKERS`] threads, started on demand) runs the
//! reads and calls `push_output` in order, one item per turn so one slow pane cannot starve
//! another's reads. Panes without pending reads never touch the pool.
//!
//! Backpressure: while a pane has deferred output, `push_pty` returns true and the I/O loop
//! stops reading that PTY; when the queue drains, the worker resumes it (or hands the pause to
//! the parser when the parser is itself more than `PENDING_LIMIT` behind). So a pane's queue
//! holds at most the chunks read before the pause took effect.
//!
//! A queued PTY item carries the pane generation it was read in; after a kill or restart it is
//! dropped unread. A closed pane drops its whole queue. Lock order: `feed` before `gfx_q`
//! (`drain` checks the queue with `feed` held); nothing here takes `feed` while holding `gfx_q`.
//!
//! [`FileRewriter::scan`]: lb_term::graphics::FileRewriter::scan

use super::{PENDING_LIMIT, PaneRt, ioloop};
use bytes::Bytes;
use lb_term::graphics::files::Segment;
use parking_lot::{Condvar, Mutex};
use std::collections::VecDeque;
use std::sync::{Arc, OnceLock};

/// Worker threads for file reads (they start on demand and then stay, idle in a condvar).
const MAX_WORKERS: usize = 3;

/// Output of one PTY chunk (or one `inject`) that must wait for earlier file reads.
pub(super) enum Data {
    Bytes(Bytes),
    Segs(Vec<Segment>),
    /// Test hook: a job that takes as long as the test wants.
    #[cfg(test)]
    Fake(Box<dyn FnOnce() -> Vec<u8> + Send>),
}

struct Item {
    /// Pane generation the chunk was read in; `None` for `inject` (kept across restarts).
    epoch: Option<u64>,
    data: Data,
}

/// A pane's deferred output, in order.
#[derive(Default)]
pub(super) struct GfxQ {
    items: VecDeque<Item>,
    /// Queued on or running in the pool; output must go through the queue while set.
    active: bool,
    /// The reader stopped for this queue (resumed when it drains).
    paused: Option<u64>,
}

impl GfxQ {
    /// Deferred output is queued or being produced.
    pub(super) fn busy(&self) -> bool {
        self.active
    }
}

/// PTY output after the scan: send `b` now, or queue it behind (or as) a file read.
/// Returns true when the reader must pause (see `PaneRt::push_output`).
pub(super) fn push_pty(rt: &Arc<PaneRt>, data: Data, token: u64) -> bool {
    let mut q = rt.gfx_q.lock();
    let data = match data {
        Data::Bytes(b) if !q.active => {
            drop(q);
            return rt.push_output(b, Some(token));
        }
        other => other,
    };
    q.items.push_back(Item {
        epoch: Some(rt.generation()),
        data,
    });
    q.paused = Some(token);
    let schedule = !q.active;
    q.active = true;
    drop(q);
    if schedule {
        submit(rt.clone());
    }
    true
}

/// `inject` while deferred output is pending queues behind it; returns `b` back otherwise.
pub(super) fn inject(rt: &Arc<PaneRt>, b: Bytes) -> Option<Bytes> {
    let mut q = rt.gfx_q.lock();
    if !q.active {
        return Some(b);
    }
    q.items.push_back(Item {
        epoch: None,
        data: Data::Bytes(b),
    });
    None
}

/// Produce one item's bytes (runs the file reads).
fn produce(data: Data) -> Bytes {
    match data {
        Data::Bytes(b) => b,
        Data::Segs(segs) => {
            let cap = segs
                .iter()
                .map(|s| match s {
                    Segment::Bytes(b) => b.len(),
                    Segment::Job(_) => 256,
                })
                .sum();
            let mut out = Vec::with_capacity(cap);
            for seg in &segs {
                match seg {
                    Segment::Bytes(b) => out.extend_from_slice(b),
                    Segment::Job(job) => job.run_into(&mut out),
                }
            }
            Bytes::from(out)
        }
        #[cfg(test)]
        Data::Fake(f) => Bytes::from(f()),
    }
}

/// One item of `rt`'s queue. Returns true while more is queued.
fn turn(rt: &Arc<PaneRt>) -> bool {
    let closed = rt.feed.lock().closed;
    let item = {
        let mut q = rt.gfx_q.lock();
        if closed {
            q.items.clear();
        }
        q.items.pop_front()
    };
    if let Some(item) = item
        && item.epoch.is_none_or(|e| e == rt.generation())
    {
        let b = produce(item.data);
        // Checked again: the pane may have been restarted during a long read.
        if !b.is_empty() {
            match item.epoch {
                Some(e) => {
                    rt.while_current(e, || rt.push_output(b, None));
                }
                None => {
                    rt.push_output(b, None);
                }
            }
        }
    }
    let resume = {
        let mut q = rt.gfx_q.lock();
        if !q.items.is_empty() {
            return true;
        }
        q.active = false;
        q.paused.take()
    };
    if let Some(t) = resume {
        resume_reader(rt, t);
    }
    // Wake `drain` (it waits on `feed_cv` with `feed` held, so take it to not lose the wake).
    drop(rt.feed.lock());
    rt.feed_cv.notify_all();
    false
}

/// The queue drained: read again, unless the parser is behind (it then resumes the reader).
fn resume_reader(rt: &Arc<PaneRt>, token: u64) {
    let mut f = rt.feed.lock();
    if f.closed {
        return;
    }
    if f.pending_bytes > PENDING_LIMIT {
        f.paused = Some(token);
        return;
    }
    drop(f);
    if let Ok(io) = ioloop::get() {
        io.send(ioloop::Cmd::Resume(token));
    }
}

struct Pool {
    q: Mutex<PoolQ>,
    cv: Condvar,
}

#[derive(Default)]
struct PoolQ {
    ready: VecDeque<Arc<PaneRt>>,
    spawned: usize,
    idle: usize,
}

static POOL: OnceLock<Pool> = OnceLock::new();

fn pool() -> &'static Pool {
    POOL.get_or_init(|| Pool {
        q: Mutex::new(PoolQ::default()),
        cv: Condvar::new(),
    })
}

fn submit(rt: Arc<PaneRt>) {
    let p = pool();
    let mut q = p.q.lock();
    q.ready.push_back(rt);
    // An idle worker counts until it has woken up, so one may be promised to an earlier pane
    // already: only as many idle workers as panes waiting are enough.
    if q.idle >= q.ready.len() {
        drop(q);
        p.cv.notify_one();
        return;
    }
    if q.spawned < MAX_WORKERS {
        let i = q.spawned;
        q.spawned += 1;
        drop(q);
        let ok = std::thread::Builder::new()
            .name(format!("lb-gfx-{i}"))
            .stack_size(256 * 1024)
            .spawn(move || worker(p))
            .is_ok();
        if !ok {
            let mut q = p.q.lock();
            q.spawned -= 1;
            if q.spawned == 0 {
                // No worker at all: run the queue here rather than stall the pane forever.
                let ready = std::mem::take(&mut q.ready);
                drop(q);
                for rt in ready {
                    while turn(&rt) {}
                }
            }
        }
    }
    // Otherwise every worker is busy or on its way, and one will pick it up.
}

fn worker(p: &'static Pool) {
    loop {
        let rt = {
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
        // One item per turn, then the back of the queue: a pane with many reads cannot starve
        // the others.
        if turn(&rt) {
            p.q.lock().ready.push_back(rt);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conn::{ConnQueue, Out};
    use base64::Engine as _;
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    fn sub(rt: &Arc<PaneRt>) -> Arc<ConnQueue> {
        let c = ConnQueue::new(1);
        rt.feed.lock().subs.push(c.clone());
        c
    }

    /// Everything the subscriber got so far, concatenated.
    fn got(c: &ConnQueue, acc: &mut Vec<u8>) {
        let mut items = VecDeque::new();
        c.take(&mut items);
        for o in items {
            if let Out::Data(_, b) = o {
                acc.extend_from_slice(&b);
            }
        }
    }

    fn wait_for(c: &ConnQueue, acc: &mut Vec<u8>, want: usize) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while acc.len() < want && Instant::now() < deadline {
            got(c, acc);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn idle(rt: &PaneRt) -> bool {
        !rt.gfx_q.lock().busy()
    }

    fn tiny_png() -> Vec<u8> {
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend_from_slice(&[0, 0, 0, 13]);
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&[0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0]);
        png
    }

    #[test]
    fn file_transmission_then_text_stays_in_order() {
        let dir = lb_common::testdir::TestDir::new("gfxread");
        let file = dir.join("img.png");
        let png = tiny_png();
        std::fs::write(&file, &png).unwrap();
        let b64 = |d: &[u8]| base64::engine::general_purpose::STANDARD.encode(d);
        let cmd = format!(
            "\x1b_Ga=T,f=100,t=f,i=5;{}\x1b\\",
            b64(file.to_str().unwrap().as_bytes())
        );

        let rt = PaneRt::new(9001, 80, 24, false);
        let c = sub(&rt);
        // Plain output with nothing pending: straight through, no pause.
        assert!(!rt.push_pty(Bytes::from_static(b"start "), 7));
        // The file chunk is deferred and pauses the reader; text after it queues behind.
        assert!(rt.push_pty(Bytes::from(format!("A{cmd}B")), 7));
        let _ = rt.push_pty(Bytes::from_static(b"C"), 7);
        rt.inject(b"D");
        let expected = format!("start A\x1b_Ga=T,f=100,t=d,i=5;{}\x1b\\BCD", b64(&png));
        let mut acc = Vec::new();
        wait_for(&c, &mut acc, expected.len());
        assert_eq!(String::from_utf8_lossy(&acc), expected);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !idle(&rt) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(idle(&rt));
        assert!(rt.gfx_q.lock().paused.is_none(), "reader resumed");
        // Drained: plain output goes straight through again.
        assert!(!rt.push_pty(Bytes::from_static(b"E"), 7));
        got(&c, &mut acc);
        assert!(acc.ends_with(b"BCDE"));
    }

    /// A picture sent directly goes through as it is, wherever a read ends.
    #[test]
    fn a_picture_in_two_reads() {
        let sent = b"A\x1b_Ga=T,f=32,s=1,v=1,i=5,m=1;AAAA\x1b\\\x1b_Gm=0;/w==\x1b\\B\x1b_X\x1b\\C";
        for at in 0..=sent.len() {
            let rt = PaneRt::new(9006, 80, 24, false);
            let c = sub(&rt);
            for part in [&sent[..at], &sent[at..]] {
                assert!(!rt.push_pty(Bytes::from_static(part), 7));
            }
            let mut acc = Vec::new();
            got(&c, &mut acc);
            let (acc, sent) = (String::from_utf8_lossy(&acc), String::from_utf8_lossy(sent));
            assert_eq!(acc, sent, "split at {at}");
        }
    }

    #[test]
    fn slow_read_does_not_block_other_panes() {
        let slow = PaneRt::new(9002, 80, 24, false);
        let fast = PaneRt::new(9003, 80, 24, false);
        let cs = sub(&slow);
        let cf = sub(&fast);
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let job = Data::Fake(Box::new(move || {
            let _ = rx.recv_timeout(Duration::from_secs(10));
            b"IMG".to_vec()
        }));
        assert!(push_pty(&slow, job, 1));
        assert!(push_pty(
            &slow,
            Data::Bytes(Bytes::from_static(b"after")),
            1
        ));

        // Another pane's plain output and its own deferred read are not held up.
        assert!(!fast.push_pty(Bytes::from_static(b"hello"), 2));
        assert!(push_pty(
            &fast,
            Data::Fake(Box::new(|| b"-fastimg".to_vec())),
            2
        ));
        let mut acc = Vec::new();
        wait_for(&cf, &mut acc, b"hello-fastimg".len());
        assert_eq!(acc, b"hello-fastimg");

        let mut slow_acc = Vec::new();
        got(&cs, &mut slow_acc);
        assert!(
            slow_acc.is_empty(),
            "slow pane output must wait for its read"
        );
        assert!(!idle(&slow));
        tx.send(()).unwrap();
        wait_for(&cs, &mut slow_acc, b"IMGafter".len());
        assert_eq!(slow_acc, b"IMGafter");
    }

    /// Two panes asking at once while one worker idles: the wake-up of the first is not enough
    /// for both, so the second gets a worker of its own.
    #[test]
    fn one_idle_worker_is_not_promised_twice() {
        for round in 0..20 {
            let warm = PaneRt::new(9100 + round * 3, 80, 24, false);
            assert!(push_pty(&warm, Data::Fake(Box::new(Vec::new)), 1));
            let deadline = Instant::now() + Duration::from_secs(5);
            while (!idle(&warm) || pool().q.lock().idle == 0) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
            let slow = PaneRt::new(9101 + round * 3, 80, 24, false);
            let fast = PaneRt::new(9102 + round * 3, 80, 24, false);
            let cf = sub(&fast);
            let (tx, rx) = std::sync::mpsc::channel::<()>();
            let job = Data::Fake(Box::new(move || {
                let _ = rx.recv_timeout(Duration::from_secs(20));
                Vec::new()
            }));
            assert!(push_pty(&slow, job, 1));
            assert!(push_pty(&fast, Data::Fake(Box::new(|| b"x".to_vec())), 2));
            let mut acc = Vec::new();
            wait_for(&cf, &mut acc, 1);
            assert_eq!(acc, b"x", "round {round}");
            tx.send(()).unwrap();
        }
    }

    #[test]
    fn restart_drops_pending_reads_but_keeps_injects() {
        let rt = PaneRt::new(9004, 80, 24, false);
        let c = sub(&rt);
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        assert!(push_pty(
            &rt,
            Data::Fake(Box::new(move || {
                let _ = rx.recv_timeout(Duration::from_secs(10));
                b"OLD".to_vec()
            })),
            3
        ));
        assert!(push_pty(
            &rt,
            Data::Bytes(Bytes::from_static(b"old-text")),
            3
        ));
        rt.inject(b"--restarted--");
        rt.epoch.fetch_add(1, Ordering::SeqCst);
        // Err when the read was dropped before a pool thread picked it up, see below: that is no failure.
        let _ = tx.send(());
        let mut acc = Vec::new();
        wait_for(&c, &mut acc, b"--restarted--".len());
        assert_eq!(acc, b"--restarted--");
        rt.drain(Duration::from_secs(5));
        assert!(idle(&rt));
    }

    #[test]
    fn drain_waits_for_deferred_output_and_close_drops_it() {
        let rt = PaneRt::new(9005, 80, 24, false);
        let c = sub(&rt);
        assert!(push_pty(
            &rt,
            Data::Fake(Box::new(|| {
                std::thread::sleep(Duration::from_millis(100));
                b"late".to_vec()
            })),
            4
        ));
        rt.drain(Duration::from_secs(5));
        assert!(
            idle(&rt),
            "drain returns only after deferred output went out"
        );
        let mut acc = Vec::new();
        got(&c, &mut acc);
        assert_eq!(acc, b"late");

        let (tx, rx) = std::sync::mpsc::channel::<()>();
        assert!(push_pty(
            &rt,
            Data::Fake(Box::new(move || {
                let _ = rx.recv_timeout(Duration::from_secs(10));
                b"x".to_vec()
            })),
            4
        ));
        assert!(push_pty(&rt, Data::Bytes(Bytes::from_static(b"y")), 4));
        rt.close();
        // Err when close() dropped the read before a pool thread picked it up (the closure and
        // its receiver are gone): that is the behaviour under test, not a failure.
        let _ = tx.send(());
        let deadline = Instant::now() + Duration::from_secs(5);
        while !idle(&rt) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(idle(&rt));
        assert!(rt.gfx_q.lock().items.is_empty());
    }
}
