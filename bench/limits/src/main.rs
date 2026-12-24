//! `cargo run --release -p lb_limits`: does the terminal still do its work in the stored number of
//! instructions and heap bytes? Ends with 1 when something got slower or bigger, with 2 when this
//! system does not count instructions. `LB_LIMITS=update` stores the new figures.
//!
//! An argument measures only the cases whose name contains it and checks nothing.

use std::alloc::{GlobalAlloc, Layout, System};
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};

use lb_limits::data::{self, COLS, ROWS};
use lb_limits::{Figure, check, fewest, instructions};
use lb_term::Terminal;
use lb_term::search::Search;
use lb_web::WebTerm;

const LINES: usize = 10_000;
const CHUNK: usize = 64 * 1024;
const RUNS: usize = 5;

/// Bytes allocated and not freed.
static LIVE: AtomicUsize = AtomicUsize::new(0);

struct Counting;

// SAFETY: every call goes to `System` unchanged; only a counter is added.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        LIVE.fetch_add(l.size(), Ordering::Relaxed);
        // SAFETY: the caller's contract.
        unsafe { System.alloc(l) }
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        LIVE.fetch_add(l.size(), Ordering::Relaxed);
        // SAFETY: the caller's contract.
        unsafe { System.alloc_zeroed(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        LIVE.fetch_sub(l.size(), Ordering::Relaxed);
        // SAFETY: the caller's contract.
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        LIVE.fetch_add(new, Ordering::Relaxed);
        LIVE.fetch_sub(l.size(), Ordering::Relaxed);
        // SAFETY: the caller's contract.
        unsafe { System.realloc(p, l, new) }
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

fn fed(data: &[u8]) -> Terminal {
    let mut t = Terminal::new(COLS, ROWS, LINES);
    feed(&mut t, data);
    t
}

fn feed(t: &mut Terminal, data: &[u8]) {
    for c in data.chunks(CHUNK) {
        std::hint::black_box(t.feed(c));
    }
}

/// Measures the cases whose names contain the filter.
struct Cases {
    only: Option<String>,
    done: Vec<Figure>,
}

impl Cases {
    fn wants(&self, name: &str) -> bool {
        self.only.as_ref().is_none_or(|o| name.contains(o))
    }

    fn work<S, R>(
        &mut self,
        name: &str,
        unit: (&'static str, usize),
        setup: impl FnMut() -> S,
        work: impl FnMut(&mut S) -> R,
    ) {
        if self.wants(name)
            && let Some(n) = fewest(RUNS, setup, work)
        {
            self.done.push(Figure {
                name: name.into(),
                value: n / unit.1 as f64,
                unit: unit.0,
                slack: 0.05,
            });
        }
    }

    /// KiB on the heap that `make`'s result holds.
    fn heap<S>(&mut self, name: &str, make: impl FnOnce() -> S) {
        if self.wants(name) {
            let before = LIVE.load(Ordering::Relaxed);
            let s = make();
            let held = LIVE.load(Ordering::Relaxed) - before;
            drop(s);
            self.done.push(Figure {
                name: name.into(),
                value: held as f64 / 1024.0,
                unit: "KiB on the heap",
                slack: 0.03,
            });
        }
    }
}

fn main() -> ExitCode {
    if instructions().is_none() {
        eprintln!("NOT CHECKED: this system does not count instructions per process (macOS does).");
        return ExitCode::from(2);
    }
    let only = std::env::args().nth(1);
    let mut c = Cases {
        only,
        done: Vec::new(),
    };
    let (plain, colour, unicode) = (
        data::plain(30_000),
        data::colour(20_000),
        data::unicode(15_000),
    );
    let (tui, osc, images) = (data::tui(300), data::osc(20_000), data::images(6));

    let new = || Terminal::new(COLS, ROWS, LINES);
    let streams: [(&str, &[u8]); 6] = [
        ("plain", &plain),
        ("colour", &colour),
        ("unicode", &unicode),
        ("tui", &tui),
        ("osc", &osc),
        ("images", &images),
    ];
    for (name, data) in streams {
        let unit = ("instructions/byte", data.len());
        c.work(&format!("feed {name}"), unit, new, |t| feed(t, data));
    }
    // Typing: a few bytes at a time.
    let keys = b"a\x1b[32mb\x1b[0m\x08 ";
    c.work(
        "feed small chunks",
        ("instructions/feed", 20_000),
        new,
        |t| {
            for _ in 0..20_000 {
                std::hint::black_box(t.feed(keys));
            }
        },
    );

    let row = ("instructions/row", LINES + usize::from(ROWS));
    for (name, data) in &streams[..5] {
        let mut t = fed(data);
        if *name != "tui" {
            c.work(&format!("snapshot {name}"), row, || (), |()| t.snapshot());
            let s = t.snapshot();
            c.work(&format!("restore {name}"), row, new, |n| {
                n.feed_snapshot(&s)
            });
        }
    }
    let mut cold = fed(&colour);
    cold.compact();
    c.work("snapshot compressed", row, || (), |()| cold.snapshot());
    let t = fed(&colour);
    c.work("text", row, || (), |()| t.text(true, None));
    let marked = fed(&unicode);
    for (name, t) in [("search", &t), ("search unicode", &marked)] {
        c.work(
            name,
            row,
            || (),
            |()| {
                let mut s = Search::new("needle|zzz+", None).expect("a valid pattern");
                s.run(t);
                s.count()
            },
        );
    }
    c.work("compress", row, || fed(&colour), Terminal::compact);
    c.work(
        "resize",
        row,
        || fed(&colour),
        |t| t.resize(COLS - 37, ROWS),
    );

    for (name, data) in [("plain", &plain), ("colour", &colour), ("tui", &tui)] {
        c.work(
            &format!("browser {name}"),
            ("instructions/byte", data.len()),
            || WebTerm::new(COLS, ROWS, 5000),
            |t| {
                for part in data.chunks(16 * 1024) {
                    t.feed(part);
                }
            },
        );
    }

    c.heap("pane, empty", || Terminal::new(80, 24, LINES));
    c.heap("pane, full", || fed(&colour));
    c.heap("pane, compressed", || {
        let mut t = fed(&colour);
        t.compact();
        t
    });

    if c.only.is_some() {
        for f in &c.done {
            println!("{:<22} {:>12.2}  {}", f.name, f.value, f.unit);
        }
        return ExitCode::SUCCESS;
    }
    match check("terminal", &c.done) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => {
            eprintln!("over a limit, or not stored: see docs/speed.md");
            ExitCode::FAILURE
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
