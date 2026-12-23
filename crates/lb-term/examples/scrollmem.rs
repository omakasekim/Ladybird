//! Compressed scrollback against plain scrollback: CPU time of feeding, compressing and reading.
//!
//! `cargo run --release -p lb_term --example scrollmem -- FILE [runs] [cols] [rows] [scrollback]`
//!
//! Every figure is the median of `runs` runs (default 9) with the lowest and highest, in process
//! CPU time; the runs with compression on and off take turns, so load on the machine hits both.
//! For the memory of a whole server see `bench/footprint.py`.
use std::hint::black_box;

use lb_term::Terminal;

const CHUNK: usize = 64 * 1024;

/// CPU time of this process in milliseconds.
#[cfg(unix)]
fn cpu_ms() -> f64 {
    let mut t = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: only writes the struct it is given.
    unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut t) };
    t.tv_sec as f64 * 1e3 + t.tv_nsec as f64 / 1e6
}

/// Elapsed time where there is no simple clock for CPU time.
#[cfg(not(unix))]
fn cpu_ms() -> f64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let start = START.get_or_init(std::time::Instant::now);
    start.elapsed().as_secs_f64() * 1e3
}

fn timed<R>(f: impl FnOnce() -> R) -> (f64, R) {
    let from = cpu_ms();
    let r = f();
    (cpu_ms() - from, r)
}

fn feed(t: &mut Terminal, data: &[u8]) {
    for c in data.chunks(CHUNK) {
        black_box(t.feed(c).len());
    }
}

/// `[plain, compressed]` samples of one figure.
struct Row {
    name: &'static str,
    unit: &'static str,
    of: [Vec<f64>; 2],
}

fn show(v: &mut [f64]) -> String {
    v.sort_by(f64::total_cmp);
    match (v.first(), v.last()) {
        (Some(lo), Some(hi)) => format!("{:.2} ({lo:.2}-{hi:.2})", v[v.len() / 2]),
        _ => "-".into(),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let Some(path) = args.get(1) else {
        eprintln!("usage: scrollmem FILE [runs] [cols] [rows] [scrollback]");
        return;
    };
    let data = match std::fs::read(path) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("{path}: {e}");
            return;
        }
    };
    let arg = |i: usize, d: usize| args.get(i).and_then(|s| s.parse().ok()).unwrap_or(d);
    let runs = arg(2, 9).max(1);
    let (cols, rows, limit) = (arg(3, 160) as u16, arg(4, 48) as u16, arg(5, 10_000));
    let mb = data.len() as f64 / 1e6;
    let mut table: Vec<Row> = Vec::new();
    let mut add = |name, unit, on: bool, v: f64| {
        let i = table.iter().position(|r| r.name == name);
        let i = i.unwrap_or_else(|| {
            table.push(Row {
                name,
                unit,
                of: [Vec::new(), Vec::new()],
            });
            table.len() - 1
        });
        table[i].of[usize::from(on)].push(v);
    };
    // Feeding alone comes first: the other figures leave the allocator in different states, which
    // showed as a difference where the two do the same.
    for run in 0..runs {
        for on in [run % 2 == 0, run % 2 != 0] {
            let mut t = Terminal::new(cols, rows, limit);
            t.set_compression(on);
            let (ms, ()) = timed(|| feed(&mut t, &data));
            add("feed, new terminal", "ms/MB", on, ms / mb);
            let (ms, ()) = timed(|| feed(&mut t, &data));
            add("feed, full history", "ms/MB", on, ms / mb);
        }
    }
    let mut sizes = String::new();
    for run in 0..runs {
        for on in [run % 2 == 0, run % 2 != 0] {
            let mut t = Terminal::new(cols, rows, limit);
            t.set_compression(on);
            feed(&mut t, &data);

            // What an idle server does, in the pieces it does it in.
            let mut longest = 0f64;
            let mut total = 0.0;
            loop {
                let (ms, more) = timed(|| t.compact_step(256));
                longest = longest.max(ms);
                total += ms;
                if !more {
                    break;
                }
            }
            add("compress the history", "ms", on, total);
            add("longest step of that", "ms", on, longest);
            if on {
                sizes = format!(
                    "{} of {} rows compressed to {:.2} MB",
                    t.frozen_rows(),
                    t.history_size(),
                    t.frozen_bytes() as f64 / 1e6
                );
            }

            let (ms, s) = timed(|| t.snapshot());
            black_box(s.len());
            add("snapshot", "ms", on, ms);
            let (ms, n) = timed(|| {
                let mut q = lb_term::search::Search::new(r"line \d+5 ", None).ok()?;
                while !q.step(&t, 2000) {}
                Some(q.count())
            });
            black_box(n);
            add("search everything", "ms", on, ms);

            let (ms, ()) = timed(|| feed(&mut t, &data));
            add("feed, after idling", "ms/MB", on, ms / mb);
            t.compact();
            let (ms, ()) = timed(|| {
                t.scroll_to_top();
                black_box(t.row_text(0));
            });
            add("jump to the top", "ms", on, ms);
            t.scroll_to_bottom();

            // The worst case: output that pauses all the time.
            let mut t = Terminal::new(cols, rows, limit);
            t.set_compression(on);
            let (ms, ()) = timed(|| {
                for c in data.chunks(CHUNK) {
                    black_box(t.feed(c).len());
                    t.compact();
                }
            });
            add("feed, idling every 64 KiB", "ms/MB", on, ms / mb);
        }
    }
    println!(
        "{path}: {mb:.1} MB, {cols}x{rows}, {limit} lines of scrollback, {runs} runs; {sizes}"
    );
    println!("{:34} {:>24} {:>24}", "CPU time", "plain", "compressed");
    for r in &mut table {
        let [plain, compressed] = &mut r.of;
        println!(
            "{:34} {:>24} {:>24}",
            format!("{} [{}]", r.name, r.unit),
            show(plain),
            show(compressed)
        );
    }
}
