//! Scrollback memory and feed speed, cold scrollback on vs off (footprint agent).
//!
//! `cargo run --release -p lb_term --example scrollmem -- FILE [panes] [cols] [rows] [scrollback]`
//! Feeds FILE into `panes` terminals and prints the process RSS before and after, then the feed
//! rate of one terminal (best of 5), for cold scrollback on and off (`Terminal::with_cold`).
use std::time::Instant;

fn rss_kb() -> u64 {
    let pid = std::process::id().to_string();
    std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &pid])
        .output()
        .ok()
        .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse().ok())
        .unwrap_or(0)
}

fn cpu_s() -> f64 {
    let pid = std::process::id().to_string();
    let out = std::process::Command::new("ps")
        .args(["-o", "time=", "-p", &pid])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .unwrap_or_default();
    // [[hh:]mm:]ss.ss
    out.split(':')
        .fold(0.0, |acc, p| acc * 60.0 + p.parse::<f64>().unwrap_or(0.0))
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let Some(path) = args.get(1) else {
        eprintln!("usage: scrollmem FILE [panes] [cols] [rows] [scrollback]");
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
    let (panes, cols, rows, sb) = (
        arg(2, 10),
        arg(3, 160) as u16,
        arg(4, 48) as u16,
        arg(5, 10_000),
    );
    let which = std::env::var("LB_COLD_MODE").unwrap_or_else(|_| "both".into());
    for on in [false, true] {
        if (which == "on" && !on) || (which == "off" && on) {
            continue;
        }
        let tag = if on { "cold" } else { "hot" };
        let r0 = rss_kb();
        let mut ts: Vec<lb_term::Terminal> = (0..panes)
            .map(|_| lb_term::Terminal::with_cold(cols, rows, sb, on))
            .collect();
        for t in &mut ts {
            for c in data.chunks(64 * 1024) {
                std::hint::black_box(t.feed(c).len());
            }
        }
        let rf = rss_kb();
        println!(
            "{tag}: rss right after the feed +{:.1} MB",
            rf.saturating_sub(r0) as f64 / 1024.0
        );
        // Background compression starts once output pauses.
        std::thread::sleep(std::time::Duration::from_millis(1500));
        let r1 = rss_kb();
        let hist = ts[0].history_size();
        let cold: usize = ts.iter().map(|t| t.cold_bytes()).sum();
        println!(
            "{tag}: {panes} panes {cols}x{rows} sb {sb}: history {hist} lines/pane, rss +{:.1} MB ({:.2} MB/pane), cold blocks {:.2} MB total",
            (r1.saturating_sub(r0)) as f64 / 1024.0,
            (r1.saturating_sub(r0)) as f64 / 1024.0 / panes as f64,
            cold as f64 / 1e6
        );
        // Search the whole scrollback of one pane.
        let s = Instant::now();
        let mut q = lb_term::search::Search::new(r"error: line 0\d+5 ", None)
            .unwrap_or_else(|e| panic!("{e}"));
        while !q.step(&ts[0], 2000) {}
        println!(
            "{tag}: search all {} matches in {:.1} ms",
            q.count(),
            s.elapsed().as_secs_f64() * 1e3
        );
        let s = Instant::now();
        let snap = ts[0].snapshot();
        println!(
            "{tag}: snapshot {} KB in {:.1} ms",
            snap.len() / 1024,
            s.elapsed().as_secs_f64() * 1e3
        );
        let s = Instant::now();
        ts[0].scroll_to_top();
        for _ in 0..200 {
            ts[0].scroll_page(false);
            std::hint::black_box(ts[0].row_text(0));
        }
        println!(
            "{tag}: 200 page-downs from the top in {:.2} ms",
            s.elapsed().as_secs_f64() * 1e3
        );
        drop(ts);
        let mut best = f64::MAX;
        let c0 = cpu_s();
        let reps: usize = std::env::var("SCROLLMEM_REPS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(5);
        for _ in 0..reps {
            let mut t = lb_term::Terminal::with_cold(cols, rows, sb, on);
            let s = Instant::now();
            for c in data.chunks(64 * 1024) {
                std::hint::black_box(t.feed(c).len());
            }
            best = best.min(s.elapsed().as_secs_f64());
        }
        let cpu = cpu_s() - c0;
        println!(
            "{tag}: feed {:.1} MB/s (best of 5), process CPU {:.1} ms/MB",
            data.len() as f64 / 1e6 / best,
            cpu * 1e3 / (reps as f64 * data.len() as f64 / 1e6)
        );
    }
}
