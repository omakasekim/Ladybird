//! `prof FILE [scrollback] [cols] [rows] [reps]`: feed FILE through lb_term only (for profiling).
use std::time::Instant;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let data = std::fs::read(a.get(1).map_or("", |s| s)).unwrap_or_default();
    let arg = |i: usize, d: usize| a.get(i).and_then(|s| s.parse().ok()).unwrap_or(d);
    let (sb, cols, rows, reps) = (arg(2, 10_000), arg(3, 200), arg(4, 50), arg(5, 3));
    let mut best = f64::MAX;
    for _ in 0..reps {
        let mut t = lb_term::Terminal::new(cols as u16, rows as u16, sb);
        if std::env::var_os("LB_NO_GRAPHEMES").is_some() {
            t.set_grapheme_clusters(false);
        }
        let s = Instant::now();
        for c in data.chunks(65536) {
            std::hint::black_box(t.feed(c));
        }
        best = best.min(s.elapsed().as_secs_f64());
    }
    println!(
        "{:.0} MiB/s (scrollback {sb}, {cols}x{rows})",
        data.len() as f64 / 1048576.0 / best
    );
}
