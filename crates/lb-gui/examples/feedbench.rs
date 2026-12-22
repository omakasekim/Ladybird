//! Feed throughput of lb_term as the GUI uses it: `cargo run --release -p lb_gui --example feedbench`.
use std::time::Instant;

fn run(label: &str, cols: u16, rows: u16, sb: usize, data: &[u8], chunk: usize) {
    let mut t = lb_term::Terminal::new(cols, rows, sb);
    let mut evs = Vec::new();
    let t0 = Instant::now();
    for c in data.chunks(chunk) {
        evs.clear();
        t.feed_into(c, &mut evs);
    }
    let s = t0.elapsed().as_secs_f64();
    println!("{label:40} {:7.1} MB/s", data.len() as f64 / 1e6 / s);
}

fn main() {
    let yes: Vec<u8> = b"y\n".repeat(25_000_000);
    let text: Vec<u8> =
        std::fs::read(std::env::args().nth(1).unwrap_or_default()).unwrap_or_else(|_| {
            b"hello world this is a line of text \x1b[31mred\x1b[0m 0123456789\n".repeat(800_000)
        });
    for (cols, rows) in [(80u16, 24u16), (120, 40), (200, 60)] {
        for sb in [1_000usize, 10_000] {
            run(
                &format!("yes  {cols}x{rows} sb={sb}"),
                cols,
                rows,
                sb,
                &yes,
                1 << 20,
            );
            run(
                &format!("text {cols}x{rows} sb={sb}"),
                cols,
                rows,
                sb,
                &text,
                1 << 20,
            );
        }
    }
}
