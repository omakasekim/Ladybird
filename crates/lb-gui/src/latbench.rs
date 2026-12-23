//! Headless key-to-frame latency under an output flood (latency agent; never opens a window).
//!
//! Pane A is flooded with the 100 MiB mixed corpus while keys are typed into pane B. A small
//! in-process model of the app runs both ways:
//! - `inline` (the v0.2 path): one FIFO backlog, output parsed on the UI thread in 128 KiB
//!   slices with an 8 ms budget per turn, frames paced at the display interval;
//! - `threaded` (v0.3): per-pane parse threads (term/pane_term.rs), the UI only forwards bytes
//!   and builds damaged rows, and an echo of a key just sent gets an early frame
//!   (app/parse.rs, `ParseState::early_frame_ok`);
//! - `flow` (v0.4): threaded plus per-pane flow control (`conn.flow`): the server sends pane A
//!   only while its unacked bytes are under the window (`LB_FLOW_WINDOW`, default
//!   `net::FLOW_WINDOW`), pane B's echo never waits for credit, and the UI acks A's bytes as its
//!   parse thread consumes them (the real `PaneTerm` ack hook and `net::Acker` coalescing: a
//!   quarter window, or when the parser goes idle). The UI keeps draining (no `HELD_LIMIT` stop).
//!
//! The "server" is a thread that pushes the flood into a shared net queue at a fixed rate (with
//! the net layer's 8 MiB backpressure) and echoes each key to pane B through the same queue, so
//! the echo is behind whatever flood output was queued first, as on a real connection. The
//! "keyboard" is a thread that timestamps a key every ~30 ms and posts it to the UI loop.
//! Latency = key timestamp → the first frame whose pane-B build contains the echo is submitted
//! (frame ready; it goes on screen at the next vsync).
//!
//! Full run (needs `.scratch/perf/mixed100.txt`, see bench/baselines/gen_mixed.py):
//! `nice -n 15 cargo test --release -p lb_gui latbench -- --ignored --nocapture --test-threads=1`
//! Knobs: `LB_CORPUS`, `LB_LAT_SECS` (default 8), `LB_FLOOD_MBPS` (default 90; 0 = unpaced),
//! `LB_LAT_MODES` (comma list of inline,threaded,flow; default all), `LB_FLOW_WINDOW`.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use lb_term::TermEvent;
use lb_term::palette::Palette;

use crate::app::parse::ParseState;
use crate::layout;
use crate::render::text::Fonts;
use crate::render::{Batch, Inst, Renderer};
use crate::term::{PaneView, ViewStyle};
use crate::theme::{Resolved, builtin};
use crate::ui::Rect;

const WIDTH: u32 = 1920;
const HEIGHT: u32 = 1200;
const FONT_PX: f32 = 26.0;
const SLICE: usize = 128 * 1024;
const FEED_BUDGET: Duration = Duration::from_millis(8);
const FRAME_INTERVAL: Duration = Duration::from_nanos(16_666_667);
const NET_LIMIT: usize = crate::net::BACKPRESSURE_LIMIT;
const KEY_EVERY: Duration = Duration::from_millis(30);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    Inline,
    Threaded,
    Flow,
}

enum Ui {
    /// The net queue has data (sent once until drained, like net::Shared::woken).
    Net,
    /// A parse thread has something to collect.
    Parsed,
    /// A key pressed at this time.
    Key(Instant),
}

#[derive(Clone, Copy, PartialEq)]
enum Pane {
    A,
    B,
}

struct NetQ {
    q: Mutex<VecDeque<(Pane, Vec<u8>)>>,
    bytes: AtomicUsize,
    woken: AtomicBool,
}

impl NetQ {
    fn push(&self, p: Pane, data: Vec<u8>, ui: &mpsc::Sender<Ui>) {
        self.bytes.fetch_add(data.len(), Ordering::AcqRel);
        self.q.lock().unwrap().push_back((p, data));
        if !self.woken.swap(true, Ordering::AcqRel) {
            let _ = ui.send(Ui::Net);
        }
    }
    fn drain(&self, out: &mut VecDeque<(Pane, Vec<u8>)>) {
        let mut q = self.q.lock().unwrap();
        self.woken.store(false, Ordering::Release);
        let mut n = 0;
        for e in q.drain(..) {
            n += e.1.len();
            out.push_back(e);
        }
        self.bytes.fetch_sub(n, Ordering::AcqRel);
    }
}

pub struct Report {
    pub mode: Mode,
    pub keys: usize,
    pub lat_ms: Vec<f64>,
    /// Key timestamp → the UI loop handled it (UI thread busy elsewhere).
    pub input_ms: Vec<f64>,
    /// Pane A bytes handed to the pane (drained from the net queue).
    pub flood_mib: f64,
    /// Pane A bytes actually parsed (equal to `flood_mib` inline).
    pub parsed_mib: f64,
    pub secs: f64,
    pub frames: usize,
    pub frame_ms_p99: f64,
}

impl Report {
    fn pct(&self, p: usize) -> f64 {
        crate::perfbench::percentile(&self.lat_ms, p)
    }
    pub fn print(&self, tag: &str) {
        let name = match self.mode {
            Mode::Inline => "inline",
            Mode::Threaded => "threaded",
            Mode::Flow => "flow",
        };
        println!(
            "{tag}.{name}: keys {} echoed {}, key->frame p50 {:.2} ms, p90 {:.2}, p99 {:.2}, max {:.2}; flood {:.1} MiB in {:.2} s = {:.1} MiB/s (parsed {:.1} MiB/s); frames {} (build+submit p99 {:.2} ms)",
            self.keys,
            self.lat_ms.len(),
            self.pct(50),
            self.pct(90),
            self.pct(99),
            self.lat_ms.last().copied().unwrap_or(0.0),
            self.flood_mib,
            self.secs,
            self.flood_mib / self.secs.max(1e-9),
            self.parsed_mib / self.secs.max(1e-9),
            self.frames,
            self.frame_ms_p99,
        );
        println!(
            "{tag}.{name}.input_delay: p50 {:.2} ms, p99 {:.2} ms (key -> UI loop sees it)",
            crate::perfbench::percentile(&self.input_ms, 50),
            crate::perfbench::percentile(&self.input_ms, 99),
        );
    }
}

struct Rig {
    r: Renderer,
    st: ViewStyle,
    clear: [f32; 4],
    bg: [f32; 4],
    theme: lb_proto::Theme,
}

impl Rig {
    fn new() -> Option<Rig> {
        let fonts = Fonts::new("Menlo", FONT_PX, None);
        let r = match Renderer::new_offscreen(WIDTH, HEIGHT, fonts) {
            Ok(r) => r,
            Err(e) => {
                println!("SKIP: no GPU adapter ({e})");
                return None;
            }
        };
        let theme = builtin().into_iter().next()?;
        let res = Resolved::from_theme(&theme);
        let st = ViewStyle {
            selection: res.selection.0,
            search_match: res.search_match.0,
            search_current: res.search_current.0,
            cursor: res.cursor.0,
            cursor_text: res.cursor_text.0,
            link: res.link.0,
            failed: res.gutter_failed.0,
            pad_x: 20.0,
            pad_y: 16.0,
        };
        Some(Rig {
            r,
            st,
            clear: res.chrome_bg.0,
            bg: res.bg.0,
            theme,
        })
    }

    fn pane(&self, id: &str, rect: Rect) -> PaneView {
        let cell = self.r.glyphs.fonts.cell;
        let (cols, rows) = layout::grid(rect, cell.w, cell.h, self.st.pad_x, self.st.pad_y);
        let mut v = PaneView::new("local", id, cols, rows, Palette::from_theme(&self.theme));
        v.term.lock().set_cell_pixels(cell.w as u16, cell.h as u16);
        v.rect = rect;
        v
    }
}

/// Run one mode for `secs` seconds of flood (wrapping around `corpus`).
pub fn run(mode: Mode, corpus: Arc<Vec<u8>>, secs: f64, mbps: f64) -> Option<Report> {
    let mut rig = Rig::new()?;
    let half = WIDTH as f32 / 2.0;
    let mut a = rig.pane("p1", Rect::new(0.0, 0.0, half, HEIGHT as f32));
    let mut b = rig.pane("p2", Rect::new(half, 0.0, half, HEIGHT as f32));
    let (ui_tx, ui_rx) = mpsc::channel::<Ui>();
    // Flow mode: pane A's unacked bytes (the server's in-flight count) and the window.
    let window = std::env::var("LB_FLOW_WINDOW")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(crate::net::FLOW_WINDOW as usize);
    let inflight_a = Arc::new(AtomicUsize::new(0));
    // Pane A bytes its parser consumed (threaded and flow; inline parses what it drains).
    let parsed_a = Arc::new(AtomicUsize::new(0));
    if mode != Mode::Inline {
        // Flow: as net::Acker, credit every quarter window or when the parser goes idle.
        let inflight = inflight_a.clone();
        let parsed = parsed_a.clone();
        let pending = AtomicUsize::new(0);
        let flow = mode == Mode::Flow;
        a.term.set_ack(Box::new(move |n, idle| {
            parsed.fetch_add(n, Ordering::Relaxed);
            if !flow {
                return;
            }
            let p = pending.fetch_add(n, Ordering::AcqRel) + n;
            if p > 0 && (p >= window / 4 || idle) {
                let take = pending.swap(0, Ordering::AcqRel);
                // Acked bytes were counted in flight before they were sent: no underflow.
                inflight.fetch_sub(take, Ordering::AcqRel);
            }
        }));
    }
    if mode != Mode::Inline {
        for v in [&mut a, &mut b] {
            let tx = ui_tx.clone();
            let id = v.id.clone();
            v.term.start_parser(
                &id,
                Arc::new(move || {
                    let _ = tx.send(Ui::Parsed);
                }),
            );
        }
    }
    let mut evs: Vec<TermEvent> = Vec::new();
    b.term.push(b"$ ".to_vec(), &mut evs);

    let net = Arc::new(NetQ {
        q: Mutex::new(VecDeque::new()),
        bytes: AtomicUsize::new(0),
        woken: AtomicBool::new(false),
    });
    let stop = Arc::new(AtomicBool::new(false));
    let (key_tx, key_rx) = mpsc::channel::<()>();
    let dur = Duration::from_secs_f64(secs);

    // Server: flood A at `mbps`, echo keys to B through the same queue.
    let server = {
        let net = net.clone();
        let ui = ui_tx.clone();
        let stop = stop.clone();
        let corpus = corpus.clone();
        let inflight_a = inflight_a.clone();
        std::thread::spawn(move || {
            let t0 = Instant::now();
            let mut sent = 0usize;
            let mut off = 0usize;
            let mut col = 2usize;
            while t0.elapsed() < dur && !stop.load(Ordering::Relaxed) {
                while key_rx.try_recv().is_ok() {
                    col += 1;
                    let echo = if col > 60 {
                        col = 3;
                        b"\r\n$ k".to_vec()
                    } else {
                        b"k".to_vec()
                    };
                    net.push(Pane::B, echo, &ui);
                }
                let limit = if mode == Mode::Flow {
                    crate::net::FLOW_BACKPRESSURE_LIMIT
                } else {
                    NET_LIMIT
                };
                if net.bytes.load(Ordering::Acquire) > limit
                    || (mode == Mode::Flow && inflight_a.load(Ordering::Acquire) >= window)
                {
                    // Flow mode: no credit for A, the server holds its output (B never waits).
                    std::thread::sleep(Duration::from_micros(200));
                    continue;
                }
                if mbps > 0.0 {
                    let due = t0 + Duration::from_secs_f64(sent as f64 / (mbps * 1e6));
                    let now = Instant::now();
                    if due > now {
                        std::thread::sleep((due - now).min(Duration::from_micros(500)));
                        continue;
                    }
                }
                let end = (off + SLICE).min(corpus.len());
                if mode == Mode::Flow {
                    inflight_a.fetch_add(end - off, Ordering::AcqRel);
                }
                net.push(Pane::A, corpus[off..end].to_vec(), &ui);
                sent += end - off;
                off = if end >= corpus.len() { 0 } else { end };
            }
            // Late keys still get their echo.
            let t_end = Instant::now();
            while t_end.elapsed() < Duration::from_millis(300) {
                while key_rx.try_recv().is_ok() {
                    net.push(Pane::B, b"k".to_vec(), &ui);
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            sent
        })
    };
    // Keyboard: one key every ~30 ms (jittered so keys don't lock to the frame clock).
    let keyboard = {
        let ui = ui_tx.clone();
        let stop = stop.clone();
        std::thread::spawn(move || {
            let mut n = 0u64;
            std::thread::sleep(Duration::from_millis(200));
            let t0 = Instant::now();
            while t0.elapsed() + Duration::from_millis(100) < dur && !stop.load(Ordering::Relaxed) {
                let _ = ui.send(Ui::Key(Instant::now()));
                n += 1;
                let jitter = n * 7919 % 13;
                std::thread::sleep(KEY_EVERY + Duration::from_millis(jitter));
            }
        })
    };
    drop(ui_tx);

    // The UI loop.
    let mut backlog: VecDeque<(Pane, Vec<u8>)> = VecDeque::new();
    let mut keys: VecDeque<Instant> = VecDeque::new(); // sent, echo not yet framed
    let mut keys_total = 0usize;
    // Echo messages pushed to B (inline: fed) so far; message 0 is the prompt.
    let mut b_msgs_inline = 1u64;
    let b_echo_base = b.term.sent(); // messages to B before the first echo (the prompt)
    let mut lat_ms = Vec::new();
    let mut input_ms = Vec::new();
    let mut frame_ms = Vec::new();
    let mut parse = ParseState::new();
    let mut last_frame = Instant::now() - FRAME_INTERVAL;
    let mut needs_redraw = true;
    let mut core = Batch::default();
    let mut flood_bytes = 0usize;
    let mut key_pending = false;
    let t_start = Instant::now();
    let deadline = t_start + dur + Duration::from_millis(400);
    loop {
        let now = Instant::now();
        if now > deadline {
            break;
        }
        let timeout = if needs_redraw {
            (last_frame + FRAME_INTERVAL).saturating_duration_since(now)
        } else {
            Duration::from_millis(20)
        };
        let mut got = Vec::new();
        match ui_rx.recv_timeout(timeout) {
            Ok(e) => got.push(e),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        while let Ok(e) = ui_rx.try_recv() {
            got.push(e);
        }
        let mut pump = false;
        for e in got {
            match e {
                Ui::Key(t) => {
                    // To the server first, ahead of any output work (input priority).
                    let _ = key_tx.send(());
                    keys.push_back(t);
                    input_ms.push(t.elapsed().as_secs_f64() * 1e3);
                    keys_total += 1;
                    key_pending = true;
                }
                Ui::Net | Ui::Parsed => pump = true,
            }
        }
        if pump || !backlog.is_empty() {
            match mode {
                Mode::Threaded | Mode::Flow => {
                    if mode == Mode::Flow
                        || a.term.held_bytes() + b.term.held_bytes()
                            <= crate::app::parse::HELD_LIMIT
                    {
                        net.drain(&mut backlog);
                    }
                    while let Some((p, d)) = backlog.pop_front() {
                        let v = if p == Pane::A { &mut a } else { &mut b };
                        if p == Pane::A {
                            flood_bytes += d.len();
                        }
                        v.term.push(d, &mut evs);
                    }
                    for (v, is_b) in [(&mut a, false), (&mut b, true)] {
                        evs.clear();
                        v.term.flush_held(&mut evs);
                        let c = v.term.collect(&mut evs);
                        if !evs.is_empty() {
                            v.palette_dirty = true;
                        }
                        if c.dirty {
                            needs_redraw = true;
                            if is_b && key_pending {
                                key_pending = false;
                                parse.urgent = true;
                            }
                        }
                    }
                }
                Mode::Inline => {
                    net.drain(&mut backlog);
                    let t0 = Instant::now();
                    let dl = t0 + FEED_BUDGET;
                    'ev: while let Some((p, mut d)) = backlog.pop_front() {
                        let mut off = 0;
                        while off < d.len() {
                            let end = (off + SLICE).min(d.len());
                            evs.clear();
                            let v = if p == Pane::A { &mut a } else { &mut b };
                            v.term.lock().feed_into(&d[off..end], &mut evs);
                            if p == Pane::A {
                                flood_bytes += end - off;
                            }
                            off = end;
                            if off < d.len() && Instant::now() > dl {
                                d.drain(..off);
                                backlog.push_front((p, d));
                                break 'ev;
                            }
                        }
                        if p == Pane::B {
                            b_msgs_inline += 1;
                        }
                        needs_redraw = true;
                        if Instant::now() > dl {
                            break;
                        }
                    }
                }
            }
        }
        // about_to_wait: frame when due (paced), or at once for an echo (threaded only).
        let now = Instant::now();
        if needs_redraw {
            let due = last_frame + FRAME_INTERVAL;
            let early =
                mode != Mode::Inline && now < due && parse.early_frame_ok(now, FRAME_INTERVAL);
            if now >= due || early {
                parse.urgent = false;
                needs_redraw = false;
                last_frame = now;
                let t_frame = Instant::now();
                // B's echo count as of this build (read before building: those are in).
                let b_done = match mode {
                    Mode::Threaded | Mode::Flow => b.term.parsed().saturating_sub(b_echo_base),
                    Mode::Inline => b_msgs_inline - 1,
                };
                let glyphs = &mut rig.r.glyphs;
                let mut b_built = true;
                for (v, focused) in [(&mut a, false), (&mut b, true)] {
                    match mode {
                        // As App::frame: one bounded lock per pane, skip it if the parser holds it.
                        Mode::Threaded | Mode::Flow => {
                            let h = v.term.clone_handle();
                            match h.try_lock_for(crate::app::parse::FRAME_LOCK_WAIT) {
                                Some(mut t) => {
                                    v.build_with(&mut t, glyphs, &rig.st, focused, true, &[])
                                }
                                None => {
                                    needs_redraw = true;
                                    if focused {
                                        b_built = false;
                                    }
                                }
                            }
                        }
                        Mode::Inline => v.build(glyphs, &rig.st, focused, true, &[]),
                    }
                }
                let b_done = if b_built { b_done } else { 0 };
                core.insts.clear();
                core.insts
                    .push(Inst::fill(0.0, 0.0, WIDTH as f32, HEIGHT as f32, rig.bg));
                core.mark_all();
                rig.r
                    .render(rig.clear, &mut [&mut core, &mut a.batch, &mut b.batch]);
                let ready = Instant::now();
                frame_ms.push((ready - t_frame).as_secs_f64() * 1e3);
                // Every key whose echo is in this frame.
                let echoed_before = keys_total - keys.len();
                let in_frame = (b_done as usize).saturating_sub(echoed_before);
                for _ in 0..in_frame.min(keys.len()) {
                    if let Some(t) = keys.pop_front() {
                        lat_ms.push((ready - t).as_secs_f64() * 1e3);
                    }
                }
            }
        }
    }
    stop.store(true, Ordering::Relaxed);
    let _ = keyboard.join();
    let _ = server.join();
    let secs = t_start.elapsed().as_secs_f64();
    lat_ms.sort_by(f64::total_cmp);
    input_ms.sort_by(f64::total_cmp);
    frame_ms.sort_by(f64::total_cmp);
    rig.r.wait_idle();
    Some(Report {
        mode,
        keys: keys_total,
        lat_ms,
        input_ms,
        flood_mib: flood_bytes as f64 / (1024.0 * 1024.0),
        parsed_mib: match mode {
            Mode::Inline => flood_bytes,
            _ => parsed_a.load(Ordering::Relaxed),
        } as f64
            / (1024.0 * 1024.0),
        secs,
        frames: frame_ms.len(),
        frame_ms_p99: crate::perfbench::percentile(&frame_ms, 99),
    })
}

/// The full A/B: 100 MiB corpus, server-rate flood.
#[test]
#[ignore]
fn latbench_flood() {
    let path = crate::perfbench::corpus_path();
    let corpus = match std::fs::read(&path) {
        Ok(b) if !b.is_empty() => Arc::new(b),
        _ => {
            println!("latbench_flood: SKIP (no corpus at {})", path.display());
            return;
        }
    };
    let secs: f64 = std::env::var("LB_LAT_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(8.0);
    let mbps: f64 = std::env::var("LB_FLOOD_MBPS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(90.0);
    println!(
        "latbench: corpus {} ({:.1} MiB), {secs} s, flood {} MB/s, keys every ~{} ms, 60 Hz frames",
        path.display(),
        corpus.len() as f64 / 1048576.0,
        if mbps > 0.0 {
            format!("{mbps}")
        } else {
            "unpaced".into()
        },
        KEY_EVERY.as_millis()
    );
    let modes: Vec<Mode> = match std::env::var("LB_LAT_MODES") {
        Ok(m) => m
            .split(',')
            .filter_map(|m| match m.trim() {
                "inline" => Some(Mode::Inline),
                "threaded" => Some(Mode::Threaded),
                "flow" => Some(Mode::Flow),
                _ => None,
            })
            .collect(),
        Err(_) => vec![Mode::Inline, Mode::Threaded, Mode::Flow],
    };
    for mode in modes {
        if let Some(r) = run(mode, corpus.clone(), secs, mbps) {
            r.print("latbench");
        }
    }
}

/// Timing bounds of the always-on tests below. They are wall-clock numbers, so on a loaded
/// machine (parallel test binaries, a fuzzer, niced builds) they only warn; `LB_LAT_STRICT=1`
/// makes them fail. What always fails: no key echo framed at all.
fn check_bounds(name: &str, r: &Report, min_flood_mib: f64) {
    let strict = std::env::var_os("LB_LAT_STRICT").is_some_and(|v| v != "0");
    assert!(
        r.keys == 0 || !r.lat_ms.is_empty(),
        "{name}: none of {} key echoes was framed",
        r.keys
    );
    let p50 = if r.lat_ms.is_empty() { 0.0 } else { r.pct(50) };
    let mut misses = Vec::new();
    if r.keys < 10 {
        misses.push(format!("keys {}", r.keys));
    }
    if r.lat_ms.len() + 2 < r.keys {
        misses.push(format!("echoes framed {} of {}", r.lat_ms.len(), r.keys));
    }
    if r.flood_mib <= min_flood_mib {
        misses.push(format!("flood {:.1} MiB", r.flood_mib));
    }
    // The median: a loaded test machine preempts threads.
    if p50 >= 30.0 {
        misses.push(format!("key->frame p50 {p50:.1} ms"));
    }
    if misses.is_empty() {
        return;
    }
    let msg = format!("{name}: outside the bounds: {}", misses.join(", "));
    if strict {
        panic!("{msg}");
    }
    eprintln!("{msg} (not failing: set LB_LAT_STRICT=1 on an idle machine)");
}

/// Short always-on version with a synthetic flood: the echo frame comes promptly with parse
/// threads. The bound is loose (loaded CI machines); the real numbers come from
/// `latbench_flood`.
#[test]
fn echo_frame_stays_fast_under_flood() {
    let line =
        b"\x1b[32mok\x1b[0m compile 42 files \xed\x95\x9c\xea\xb8\x80 0xdeadbeef warning text\r\n";
    let corpus = Arc::new(line.repeat(64 * 1024));
    let Some(r) = run(Mode::Threaded, corpus, 1.5, 60.0) else {
        return;
    };
    r.print("echo_frame_stays_fast_under_flood");
    check_bounds("echo_frame_stays_fast_under_flood", &r, 5.0);
}

/// The same with per-pane flow control: the flooding pane is held to its window by credit, the
/// echo pane is not, and the flood still moves.
#[test]
fn echo_frame_stays_fast_under_flood_with_flow() {
    let line =
        b"\x1b[32mok\x1b[0m compile 42 files \xed\x95\x9c\xea\xb8\x80 0xdeadbeef warning text\r\n";
    let corpus = Arc::new(line.repeat(64 * 1024));
    let Some(r) = run(Mode::Flow, corpus, 1.5, 0.0) else {
        return;
    };
    r.print("echo_frame_stays_fast_under_flood_with_flow");
    // Bound by parse speed here (debug builds parse a few MiB/s), not by what was queued.
    check_bounds("echo_frame_stays_fast_under_flood_with_flow", &r, 1.0);
}
