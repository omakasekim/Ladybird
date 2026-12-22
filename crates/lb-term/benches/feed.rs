use std::hint::black_box;
use std::io::Write;
use std::time::{Duration, Instant};

use lb_term::Terminal;
use lb_term::alacritty_terminal::event::VoidListener;
use lb_term::alacritty_terminal::grid::Dimensions;
use lb_term::alacritty_terminal::term::{Config, Term};
use lb_term::alacritty_terminal::vte::ansi::Processor;

const COLS: u16 = 200;
const ROWS: u16 = 50;
const SCROLLBACK: usize = 10_000;
const TARGET_BYTES: usize = 64 * 1024 * 1024;
const CHUNK_SIZE: usize = 64 * 1024;
const RUNS: usize = 5;

struct Size {
    cols: usize,
    rows: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn range(&mut self, bound: usize) -> usize {
        (self.next_u64() as usize) % bound
    }

    fn byte(&mut self) -> u8 {
        self.next_u64() as u8
    }
}

fn gen_ascii() -> Vec<u8> {
    let mut rng = Rng::new(0x1111_2222_3333_4444);
    let mut buf = Vec::with_capacity(TARGET_BYTES + 256);
    while buf.len() < TARGET_BYTES {
        let len = rng.range(200);
        for _ in 0..len {
            buf.push(0x20 + (rng.range(95) as u8));
        }
        buf.extend_from_slice(b"\r\n");
    }
    buf.truncate(TARGET_BYTES);
    buf
}

fn gen_sgr() -> Vec<u8> {
    let mut rng = Rng::new(0x2222_3333_4444_5555);
    let mut buf = Vec::with_capacity(TARGET_BYTES + 256);
    let mut line_chars = 0usize;
    while buf.len() < TARGET_BYTES {
        let run = 1 + rng.range(8);
        match rng.range(6) {
            0 => {
                let r = rng.byte();
                let g = rng.byte();
                let b = rng.byte();
                let _ = write!(buf, "\x1b[38;2;{r};{g};{b}m");
            }
            1 => {
                let r = rng.byte();
                let g = rng.byte();
                let b = rng.byte();
                let _ = write!(buf, "\x1b[48;2;{r};{g};{b}m");
            }
            2 => {
                let c = rng.byte();
                let _ = write!(buf, "\x1b[38;5;{c}m");
            }
            3 => {
                let c = rng.byte();
                let _ = write!(buf, "\x1b[48;5;{c}m");
            }
            4 => {
                let code = match rng.range(4) {
                    0 => b"\x1b[1m".as_slice(),
                    1 => b"\x1b[22m".as_slice(),
                    2 => b"\x1b[3m".as_slice(),
                    _ => b"\x1b[23m".as_slice(),
                };
                buf.extend_from_slice(code);
            }
            _ => {
                buf.extend_from_slice(b"\x1b[0m");
            }
        }
        for _ in 0..run {
            buf.push(b'a' + (rng.range(26) as u8));
        }
        line_chars += run;
        if line_chars >= 120 {
            buf.extend_from_slice(b"\x1b[0m\r\n");
            line_chars = 0;
        }
    }
    buf.truncate(TARGET_BYTES);
    buf
}

fn gen_unicode() -> Vec<u8> {
    let mut rng = Rng::new(0x3333_4444_5555_6666);
    let tokens: &[&str] = &[
        "hello ",
        "world",
        "rust_term",
        " 가나다",
        "라마바사",
        "한글터미널",
        "日本語",
        "速度測定",
        "漢字混在",
        " 🚀",
        " 🔥",
        " ✨",
        " 🦀",
        " 🎯",
        " ⚡",
        "e\u{0301}",
        "a\u{0308}\u{0304}",
        "o\u{0302}\u{0323}",
        "n\u{0303}",
        "c\u{0327}",
        "0123456789",
    ];
    let mut buf = Vec::with_capacity(TARGET_BYTES + 256);
    let mut cols = 0usize;
    while buf.len() < TARGET_BYTES {
        let tok = tokens[rng.range(tokens.len())];
        buf.extend_from_slice(tok.as_bytes());
        cols += tok.chars().count();
        if cols >= 80 {
            buf.extend_from_slice(b"\r\n");
            cols = 0;
        }
    }
    buf.truncate(TARGET_BYTES);
    buf
}

fn gen_tui() -> Vec<u8> {
    let mut buf = Vec::with_capacity(TARGET_BYTES + 8192);
    let spinner = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
    let hbar: String = "─".repeat(usize::from(COLS) - 2);
    let mut frame = 0usize;
    while buf.len() < TARGET_BYTES {
        let spin = spinner[frame % spinner.len()];
        // Header box
        let _ = write!(buf, "\x1b[1;1H\x1b[2K\x1b[38;5;75m┌{hbar}┐\x1b[0m");
        let _ = write!(
            buf,
            "\x1b[2;1H\x1b[2K\x1b[38;5;75m│\x1b[0m \x1b[1;38;2;120;200;255m{spin} Agent Session\x1b[0m  frame={frame:<8} status=\x1b[38;2;120;220;120mworking\x1b[0m  model=gemini  ctx=42%\x1b[2;{COLS}H\x1b[38;5;75m│\x1b[0m"
        );
        let _ = write!(buf, "\x1b[3;1H\x1b[2K\x1b[38;5;75m├{hbar}┤\x1b[0m");
        // Body rows (rows 4..=45)
        for r in 4..=45usize {
            let line_no = frame + r;
            let color = 30 + ((line_no % 6) * 35);
            let _ = write!(
                buf,
                "\x1b[{r};1H\x1b[2K\x1b[38;5;75m│\x1b[0m \x1b[38;2;{color};180;210m[{line_no:05}]\x1b[0m reading crates/lb-term/src/lib.rs ... ok ({}ms)",
                (line_no * 13) % 97
            );
            if r % 5 == 0 {
                let _ = write!(buf, " \x1b[3m\x1b[38;5;245m// cached\x1b[0m");
            }
            let _ = write!(buf, "\x1b[{r};{COLS}H\x1b[38;5;75m│\x1b[0m");
        }
        // Input box & footer
        let _ = write!(buf, "\x1b[46;1H\x1b[2K\x1b[38;5;75m├{hbar}┤\x1b[0m");
        let _ = write!(
            buf,
            "\x1b[47;1H\x1b[2K\x1b[38;5;75m│\x1b[0m \x1b[1m>\x1b[0m run bench iteration {frame}\x1b[47;{COLS}H\x1b[38;5;75m│\x1b[0m"
        );
        let _ = write!(buf, "\x1b[48;1H\x1b[2K\x1b[38;5;75m└{hbar}┘\x1b[0m");
        let _ = write!(
            buf,
            "\x1b[49;1H\x1b[2K\x1b[48;5;236m\x1b[38;5;252m NORMAL  |  frame {frame}  |  200x50  |  Enter send  Esc cancel\x1b[K\x1b[0m"
        );
        let _ = write!(buf, "\x1b[50;1H\x1b[2K\x1b[47;{}H", 26 + (frame % 10));
        frame += 1;
    }
    buf.truncate(TARGET_BYTES);
    buf
}

fn gen_osc() -> Vec<u8> {
    let mut buf = Vec::with_capacity(TARGET_BYTES + 1024);
    let states = ["working", "waiting", "done", "idle"];
    let mut line = 0usize;
    while buf.len() < TARGET_BYTES {
        if line.is_multiple_of(20) {
            let marker = match (line / 20) % 4 {
                0 => "\x1b]133;A\x07",
                1 => "\x1b]133;B\x07",
                2 => "\x1b]133;C\x07",
                _ => "\x1b]133;D;0\x07",
            };
            buf.extend_from_slice(marker.as_bytes());
        }
        if line.is_multiple_of(100) {
            let state = states[(line / 100) % states.len()];
            let _ = write!(buf, "\x1b]7711;status={state};reason=line-{line}\x07");
        }
        let _ = write!(
            buf,
            "item {line:06}: \x1b]8;;https://example.com/files/mod_{line}.rs\x1b\\mod_{line}.rs\x1b]8;;\x1b\\  details=ok\r\n"
        );
        line += 1;
    }
    buf.truncate(TARGET_BYTES);
    buf
}

fn bench_feed(data: &[u8]) -> (Duration, Terminal) {
    let mut best = Duration::MAX;
    let mut last_term = None;
    for _ in 0..RUNS {
        let mut term = Terminal::new(COLS, ROWS, SCROLLBACK);
        let start = Instant::now();
        for chunk in data.chunks(CHUNK_SIZE) {
            let events = term.feed(black_box(chunk));
            black_box(events);
        }
        let elapsed = start.elapsed();
        if elapsed < best {
            best = elapsed;
        }
        last_term = Some(term);
    }
    (best, last_term.expect("RUNS >= 1"))
}

fn bench_feed_raw(data: &[u8]) -> Duration {
    let mut best = Duration::MAX;
    for _ in 0..RUNS {
        let mut term = Terminal::new(COLS, ROWS, SCROLLBACK);
        let start = Instant::now();
        for chunk in data.chunks(CHUNK_SIZE) {
            term.feed_raw(black_box(chunk));
        }
        black_box(term.history_size());
        let elapsed = start.elapsed();
        if elapsed < best {
            best = elapsed;
        }
    }
    best
}

fn bench_counted(data: &[u8]) -> Duration {
    let mut best = Duration::MAX;
    for _ in 0..RUNS {
        let mut term = Terminal::new(COLS, ROWS, SCROLLBACK);
        let start = Instant::now();
        for chunk in data.chunks(CHUNK_SIZE) {
            term.feed_counted(black_box(chunk));
        }
        black_box(term.history_size());
        let elapsed = start.elapsed();
        if elapsed < best {
            best = elapsed;
        }
    }
    best
}

fn bench_pure_alacritty(data: &[u8]) -> Duration {
    let mut best = Duration::MAX;
    for _ in 0..RUNS {
        let config = Config {
            scrolling_history: SCROLLBACK,
            kitty_keyboard: true,
            ..Config::default()
        };
        let size = Size {
            cols: usize::from(COLS),
            rows: usize::from(ROWS),
        };
        let mut term = Term::new(config, &size, VoidListener);
        let mut parser: Processor = Processor::new();
        let start = Instant::now();
        for chunk in data.chunks(CHUNK_SIZE) {
            parser.advance(&mut term, black_box(chunk));
        }
        black_box(term.history_size());
        let elapsed = start.elapsed();
        if elapsed < best {
            best = elapsed;
        }
    }
    best
}

fn mib_per_sec(bytes: usize, d: Duration) -> f64 {
    (bytes as f64) / (1024.0 * 1024.0) / d.as_secs_f64()
}

fn main() {
    let workloads: [(&str, Vec<u8>); 5] = [
        ("ascii", gen_ascii()),
        ("sgr", gen_sgr()),
        ("unicode", gen_unicode()),
        ("tui", gen_tui()),
        ("osc", gen_osc()),
    ];

    println!(
        "| Workload | feed (MiB/s) | counted only (MiB/s) | feed_raw (MiB/s) | alacritty (MiB/s) | wrapper overhead vs pure |"
    );
    println!("|---|---:|---:|---:|---:|---:|");

    let mut ascii_term: Option<Terminal> = None;

    for (name, data) in &workloads {
        let (t_wrap, term) = bench_feed(data);
        let t_raw = bench_feed_raw(data);
        let t_count = bench_counted(data);
        let t_pure = bench_pure_alacritty(data);
        let overhead_pct = (t_wrap.as_secs_f64() / t_pure.as_secs_f64() - 1.0) * 100.0;
        println!(
            "| {name} | {:.1} | {:.1} | {:.1} | {:.1} | {:+.1}% |",
            mib_per_sec(data.len(), t_wrap),
            mib_per_sec(data.len(), t_count),
            mib_per_sec(data.len(), t_raw),
            mib_per_sec(data.len(), t_pure),
            overhead_pct,
        );
        if *name == "ascii" {
            ascii_term = Some(term);
        }
    }

    let mut term = ascii_term.expect("ascii workload ran");
    let mut best_snap = Duration::MAX;
    let mut snap_len = 0usize;
    for _ in 0..RUNS {
        let start = Instant::now();
        let snap = term.snapshot();
        let elapsed = start.elapsed();
        snap_len = black_box(snap).len();
        if elapsed < best_snap {
            best_snap = elapsed;
        }
    }

    let mut best_text = Duration::MAX;
    let mut text_len = 0usize;
    for _ in 0..RUNS {
        let start = Instant::now();
        let text = term.text(true, None);
        let elapsed = start.elapsed();
        text_len = black_box(text).len();
        if elapsed < best_text {
            best_text = elapsed;
        }
    }

    println!();
    println!(
        "| Operation (ascii, {} lines scrollback) | time (ms) | size (bytes) |",
        term.history_size()
    );
    println!("|---|---:|---:|");
    println!(
        "| `Terminal::snapshot()` | {:.2} | {snap_len} |",
        best_snap.as_secs_f64() * 1000.0
    );
    println!(
        "| `Terminal::text(true, None)` | {:.2} | {text_len} |",
        best_text.as_secs_f64() * 1000.0
    );
}
