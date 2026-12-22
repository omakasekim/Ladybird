//! Headless offscreen render and feed benchmarks (never opens a window).
//!
//! Run with:
//! `nice -n 15 cargo test --release -p lb_gui perfbench -- --ignored --nocapture --test-threads=1`

use std::path::PathBuf;
use std::time::{Duration, Instant};

use lb_term::TermEvent;
use lb_term::palette::Palette;

use crate::layout;
use crate::render::text::{Fonts, system_db};
use crate::render::{Batch, Inst, Renderer};
use crate::term::{PaneView, ViewStyle};
use crate::theme::{Resolved, builtin};
use crate::ui::Rect;

const WIDTH: u32 = 1920;
const HEIGHT: u32 = 1200;
const SCALE: f32 = 2.0;
const FONT_PX: f32 = 26.0;
const SLICE: usize = 128 * 1024;
const FEED_BUDGET: Duration = Duration::from_millis(8);
const FRAME_INTERVAL: Duration = Duration::from_nanos(16_666_667);

pub(crate) fn corpus_path() -> PathBuf {
    if let Some(p) = std::env::var_os("LB_CORPUS") {
        return PathBuf::from(p);
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join("Documents/Ladybird/.scratch/perf/mixed100.txt")
}

pub(crate) fn percentile(sorted: &[f64], pct: usize) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) * pct) / 100;
    sorted[idx]
}

fn make_pane(cell_w: f32, cell_h: f32, theme: &lb_proto::Theme, st: &ViewStyle) -> PaneView {
    let rect = Rect::new(0.0, 0.0, WIDTH as f32, HEIGHT as f32);
    let (cols, rows) = layout::grid(rect, cell_w, cell_h, st.pad_x, st.pad_y);
    let pal = Palette::from_theme(theme);
    let mut pane = PaneView::new("local", "p1", cols, rows, pal);
    pane.term
        .lock()
        .set_cell_pixels(cell_w as u16, cell_h as u16);
    pane.rect = rect;
    pane.resize(cols, rows);
    pane
}

fn feed_slice(pane: &mut PaneView, data: &[u8], evs: &mut Vec<TermEvent>) {
    evs.clear();
    pane.term.lock().feed_into(data, evs);
    for e in evs.drain(..) {
        if !matches!(e, TermEvent::ClipboardSet(_) | TermEvent::Reply(_)) {
            pane.palette_dirty = true;
        }
    }
}

#[test]
#[ignore]
fn feed_render_mixed() {
    let path = corpus_path();
    let corpus = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) => {
            println!("feed_render_mixed: SKIP ({}: {e})", path.display());
            return;
        }
    };
    if corpus.is_empty() {
        println!("feed_render_mixed: SKIP ({} is empty)", path.display());
        return;
    }
    let mib = corpus.len() as f64 / (1024.0 * 1024.0);

    let fonts = Fonts::new("Menlo", FONT_PX, None);
    let mut r = Renderer::new_offscreen(WIDTH, HEIGHT, fonts).expect("new_offscreen");
    let theme = builtin().into_iter().next().expect("builtin theme");
    let resolved = Resolved::from_theme(&theme);
    let pad_x = (10.0 * SCALE).round();
    let pad_y = (8.0 * SCALE).round();
    let st = ViewStyle {
        selection: resolved.selection.0,
        search_match: resolved.search_match.0,
        search_current: resolved.search_current.0,
        cursor: resolved.cursor.0,
        cursor_text: resolved.cursor_text.0,
        link: resolved.link.0,
        failed: resolved.gutter_failed.0,
        pad_x,
        pad_y,
    };
    let cell = r.glyphs.fonts.cell;
    let mut pane = make_pane(cell.w, cell.h, &theme, &st);
    let (cols, rows) = pane.grid_size();
    let mut core_batch = Batch::default();
    let clear = resolved.chrome_bg.0;

    println!("bench: feed_render_mixed");
    println!("corpus: {}", path.display());
    println!("corpus_bytes: {}", corpus.len());
    println!("corpus_mib: {mib:.3}");
    println!("viewport: {WIDTH}x{HEIGHT} (scale={SCALE}, font_px={FONT_PX}, grid={cols}x{rows})");

    // Mode 1: paced loop simulating app.rs pump() (128 KiB slices, 8 ms budget) +
    // about_to_wait() (at most one frame per 16.67 ms using a virtual clock).
    let mut off = 0usize;
    let mut evs = Vec::new();
    let mut feed_total = Duration::ZERO;
    let mut render_total = Duration::ZERO;
    let mut build_total = Duration::ZERO;
    let mut gpu_total = Duration::ZERO;
    let mut frame_ms = Vec::new();
    let mut uploaded_total: u64 = 0;
    let mut instances_total: u64 = 0;
    let mut virtual_time = Duration::ZERO;
    let mut last_frame_vtime: Option<Duration> = None;

    let t_wall = Instant::now();
    while off < corpus.len() {
        let turn_start = Instant::now();
        let turn_deadline = turn_start + FEED_BUDGET;
        while off < corpus.len() {
            let end = (off + SLICE).min(corpus.len());
            feed_slice(&mut pane, &corpus[off..end], &mut evs);
            off = end;
            if off < corpus.len() && Instant::now() >= turn_deadline {
                break;
            }
        }
        let feed_dt = turn_start.elapsed();
        feed_total += feed_dt;
        virtual_time += feed_dt;

        let due = last_frame_vtime.is_none_or(|prev| virtual_time >= prev + FRAME_INTERVAL);
        if due || off >= corpus.len() {
            let t_frame = Instant::now();
            let failed: Vec<i64> = if pane.term.lock().has_shell_integration() {
                pane.term
                    .lock()
                    .blocks()
                    .iter()
                    .filter(|b| b.exit_code.is_some_and(|c| c != 0))
                    .map(|b| b.prompt_line)
                    .collect()
            } else {
                Vec::new()
            };
            pane.build(&mut r.glyphs, &st, true, true, &failed);
            core_batch.insts.clear();
            core_batch.insts.push(Inst::fill(
                0.0,
                0.0,
                WIDTH as f32,
                HEIGHT as f32,
                resolved.bg.0,
            ));
            core_batch.mark_all();
            let build_dt = t_frame.elapsed();

            let t_gpu = Instant::now();
            // Like the app: submit and poll, never wait for the GPU inside a frame.
            let stats = r.render(clear, &mut [&mut core_batch, &mut pane.batch]);
            let gpu_dt = t_gpu.elapsed();
            let frame_dt = t_frame.elapsed();

            build_total += build_dt;
            gpu_total += gpu_dt;
            render_total += frame_dt;
            virtual_time += frame_dt;
            last_frame_vtime = Some(virtual_time);
            frame_ms.push(frame_dt.as_secs_f64() * 1e3);
            uploaded_total += stats.uploaded_bytes as u64;
            instances_total += stats.instances as u64;
        }
    }
    let t_drain = Instant::now();
    r.wait_idle();
    let drain_ms = t_drain.elapsed().as_secs_f64() * 1e3;
    let wall_s = t_wall.elapsed().as_secs_f64();
    let frames = frame_ms.len();
    frame_ms.sort_by(f64::total_cmp);
    let mean_ms = if frames > 0 {
        render_total.as_secs_f64() * 1e3 / frames as f64
    } else {
        0.0
    };
    let p50_ms = percentile(&frame_ms, 50);
    let p99_ms = percentile(&frame_ms, 99);
    let avg_uploaded = if frames > 0 {
        uploaded_total as f64 / frames as f64
    } else {
        0.0
    };
    let avg_instances = if frames > 0 {
        instances_total as f64 / frames as f64
    } else {
        0.0
    };

    println!("paced.wall_s: {wall_s:.4}");
    println!("paced.throughput_mib_s: {:.2}", mib / wall_s);
    println!("paced.frames: {frames}");
    println!("paced.feed_s: {:.4}", feed_total.as_secs_f64());
    println!(
        "paced.feed_cpu_ms_per_mib: {:.3}",
        feed_total.as_secs_f64() * 1e3 / mib
    );
    println!("paced.render_s: {:.4}", render_total.as_secs_f64());
    println!("paced.render_build_s: {:.4}", build_total.as_secs_f64());
    println!("paced.render_submit_s: {:.4}", gpu_total.as_secs_f64());
    println!("paced.final_gpu_drain_ms: {drain_ms:.3}");
    println!("paced.feed_share_of_ceiling: see unpaced_feed (paced MiB/s / unpaced MiB/s)");
    println!(
        "paced.render_ms_per_mib: {:.3}",
        render_total.as_secs_f64() * 1e3 / mib
    );
    println!("paced.frame_mean_ms: {mean_ms:.3}");
    println!("paced.frame_p50_ms: {p50_ms:.3}");
    println!("paced.frame_p99_ms: {p99_ms:.3}");
    println!("paced.uploaded_bytes_per_frame: {avg_uploaded:.1}");
    println!("paced.instances_per_frame: {avg_instances:.1}");

    // Mode 2: unpaced-feed ceiling (no rendering).
    let mut feed_pane = make_pane(cell.w, cell.h, &theme, &st);
    let mut off = 0usize;
    let t_unpaced = Instant::now();
    while off < corpus.len() {
        let end = (off + SLICE).min(corpus.len());
        feed_slice(&mut feed_pane, &corpus[off..end], &mut evs);
        off = end;
    }
    let unpaced_s = t_unpaced.elapsed().as_secs_f64();
    println!("unpaced_feed.wall_s: {unpaced_s:.4}");
    println!("unpaced_feed.throughput_mib_s: {:.2}", mib / unpaced_s);
    println!("unpaced_feed.cpu_ms_per_mib: {:.3}", unpaced_s * 1e3 / mib);
}

#[test]
#[ignore]
fn startup_offscreen() {
    println!("bench: startup_offscreen");
    for run in 1..=3 {
        let t_db = Instant::now();
        let db = system_db();
        let db_ms = t_db.elapsed().as_secs_f64() * 1e3;
        drop(db);

        let t_fonts = Instant::now();
        let fonts = Fonts::new("Menlo", FONT_PX, None);
        let fonts_ms = t_fonts.elapsed().as_secs_f64() * 1e3;

        let (r, gpu) =
            Renderer::new_offscreen_timed(WIDTH, HEIGHT, fonts).expect("new_offscreen_timed");
        drop(r);

        println!("startup.run{run}.system_db_ms: {db_ms:.2}");
        println!("startup.run{run}.fonts_new_ms: {fonts_ms:.2}");
        println!("startup.run{run}.gpu_instance_ms: {:.2}", gpu.instance_ms);
        println!("startup.run{run}.gpu_adapter_ms: {:.2}", gpu.adapter_ms);
        println!("startup.run{run}.gpu_device_ms: {:.2}", gpu.device_ms);
        println!(
            "startup.run{run}.gpu_shader_pipeline_ms: {:.2}",
            gpu.pipeline_ms
        );
        println!("startup.run{run}.gpu_atlas_ms: {:.2}", gpu.atlas_ms);
        println!("startup.run{run}.gpu_total_ms: {:.2}", gpu.total_ms);
    }
}

/// Pass-through allocator that counts allocations made on the current thread while a
/// `count_allocs` scope is active (other tests and threads are unaffected).
mod counting {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

    pub struct Counting;

    thread_local! {
        static ON: Cell<bool> = const { Cell::new(false) };
        static N: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
    }

    fn note(size: usize) {
        // `try_with`: the TLS may be gone during thread teardown.
        let _ = ON.try_with(|on| {
            if on.get() {
                let _ = N.try_with(|n| {
                    let (c, b) = n.get();
                    n.set((c + 1, b + size as u64));
                });
            }
        });
    }

    // SAFETY: forwards every call unchanged to `System`; only adds thread-local counting.
    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, l: Layout) -> *mut u8 {
            note(l.size());
            // SAFETY: same contract as the caller's.
            unsafe { System.alloc(l) }
        }
        unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
            note(l.size());
            // SAFETY: same contract as the caller's.
            unsafe { System.alloc_zeroed(l) }
        }
        unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
            note(new);
            // SAFETY: same contract as the caller's.
            unsafe { System.realloc(p, l, new) }
        }
        unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
            // SAFETY: same contract as the caller's.
            unsafe { System.dealloc(p, l) }
        }
    }

    /// (allocations, bytes) made by `f` on this thread.
    pub fn count<R>(f: impl FnOnce() -> R) -> (R, u64, u64) {
        N.with(|n| n.set((0, 0)));
        ON.with(|on| on.set(true));
        let r = f();
        ON.with(|on| on.set(false));
        let (c, b) = N.with(|n| n.get());
        (r, c, b)
    }
}

#[global_allocator]
static ALLOC: counting::Counting = counting::Counting;

struct FrameRig {
    r: Renderer,
    pane: PaneView,
    st: ViewStyle,
    clear: [f32; 4],
}

impl FrameRig {
    fn new() -> Option<FrameRig> {
        let fonts = Fonts::new("Menlo", FONT_PX, None);
        let r = match Renderer::new_offscreen(WIDTH, HEIGHT, fonts) {
            Ok(r) => r,
            Err(e) => {
                println!("SKIP: no GPU adapter ({e})");
                return None;
            }
        };
        let theme = builtin().into_iter().next()?;
        let resolved = Resolved::from_theme(&theme);
        let st = ViewStyle {
            selection: resolved.selection.0,
            search_match: resolved.search_match.0,
            search_current: resolved.search_current.0,
            cursor: resolved.cursor.0,
            cursor_text: resolved.cursor_text.0,
            link: resolved.link.0,
            failed: resolved.gutter_failed.0,
            pad_x: 20.0,
            pad_y: 16.0,
        };
        let cell = r.glyphs.fonts.cell;
        let pane = make_pane(cell.w, cell.h, &theme, &st);
        Some(FrameRig {
            r,
            pane,
            st,
            clear: resolved.chrome_bg.0,
        })
    }

    /// Build + render one frame: ((build allocs, bytes), (render allocs, bytes), uploaded).
    fn frame(&mut self, cursor_on: bool) -> ((u64, u64), (u64, u64), usize) {
        let ((), ba, bb) = counting::count(|| {
            self.pane
                .build(&mut self.r.glyphs, &self.st, true, cursor_on, &[]);
        });
        let (stats, ra, rb) =
            counting::count(|| self.r.render(self.clear, &mut [&mut self.pane.batch]));
        ((ba, bb), (ra, rb), stats.uploaded_bytes)
    }
}

/// Allocations per frame on the pane path, and that an unchanged frame uploads no row data.
#[test]
fn frame_allocs() {
    let Some(mut rig) = FrameRig::new() else {
        return;
    };
    let line =
        b"\x1b[32mok\x1b[0m compile 42 files \xed\x95\x9c\xea\xb8\x80 0xdeadbeef warning\r\n";
    let warm: Vec<u8> = line.repeat(400);
    rig.pane.term.lock().feed(&warm);
    // Warm up: glyph atlas, row caches, GPU buffers.
    for _ in 0..3 {
        rig.frame(true);
        rig.pane.term.lock().feed(&warm[..line.len() * 60]);
    }
    rig.frame(true);
    rig.frame(true);
    let idle = rig.frame(true);
    rig.pane.term.lock().feed(b"one more line\r\n");
    let one = rig.frame(true);
    rig.pane.term.lock().feed(&warm[..line.len() * 60]);
    let scroll = rig.frame(true);
    let blink = rig.frame(false);
    for (name, ((ba, bb), (ra, rb), up)) in [
        ("idle", idle),
        ("one_line", one),
        ("full_scroll", scroll),
        ("blink", blink),
    ] {
        println!(
            "frame_allocs.{name}: build {ba} allocs / {bb} B, render {ra} allocs / {rb} B, uploaded {up} B"
        );
    }
    let inst = std::mem::size_of::<Inst>();
    // Idle and blink frames re-send only the overlay (cursor), never the rows.
    assert!(idle.2 <= 16 * inst, "idle frame uploaded {} B", idle.2);
    assert!(blink.2 <= 16 * inst, "blink frame uploaded {} B", blink.2);
    assert_eq!(idle.0.0, 0, "idle build allocates");
    assert_eq!(blink.0.0, 0, "blink build allocates");
}
