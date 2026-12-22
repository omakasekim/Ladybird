//! `cargo run --release -p lb_term --example throughput -- FILE [chunk_kib]`
//! Feeds FILE through lb_term::Terminal::feed and through bare alacritty_terminal, best of 5.
use std::time::Instant;

use lb_term::alacritty_terminal::event::VoidListener;
use lb_term::alacritty_terminal::grid::Dimensions;
use lb_term::alacritty_terminal::term::{Config, Term};
use lb_term::alacritty_terminal::vte::ansi::Processor;

struct Size;
impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        50
    }
    fn screen_lines(&self) -> usize {
        50
    }
    fn columns(&self) -> usize {
        200
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let Some(path) = args.get(1) else {
        eprintln!("usage: throughput FILE [chunk_kib]");
        return;
    };
    let data = match std::fs::read(path) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("{path}: {e}");
            return;
        }
    };
    let chunk = args
        .get(2)
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(64)
        * 1024;
    let mb = data.len() as f64 / 1e6;
    let mut best_feed = f64::MAX;
    let mut best_pure = f64::MAX;
    for _ in 0..5 {
        let mut t = lb_term::Terminal::new(200, 50, 10_000);
        let s = Instant::now();
        let mut n = 0;
        for c in data.chunks(chunk) {
            n += t.feed(c).len();
        }
        best_feed = best_feed.min(s.elapsed().as_secs_f64());
        std::hint::black_box(n);

        let cfg = Config {
            scrolling_history: 10_000,
            kitty_keyboard: true,
            ..Config::default()
        };
        let mut term = Term::new(cfg, &Size, VoidListener);
        let mut p: Processor = Processor::new();
        let s = Instant::now();
        for c in data.chunks(chunk) {
            p.advance(&mut term, c);
        }
        best_pure = best_pure.min(s.elapsed().as_secs_f64());
        std::hint::black_box(term.history_size());
    }
    println!(
        "{path}: {mb:.0} MB, chunk {} KiB: lb_term feed {:.0} MB/s, bare alacritty {:.0} MB/s, overhead {:+.1}%",
        chunk / 1024,
        mb / best_feed,
        mb / best_pure,
        (best_feed / best_pure - 1.0) * 100.0
    );
}
