//! Scrolling by pixels (term/scroll.rs), drawn offscreen: whatever the shift, a pane shows
//! exactly the pixels a taller pane shows there.

use std::time::{Duration, Instant};

use super::text::Fonts;
use super::{Batch, FrameStats, Renderer};
use crate::term::{PaneView, SearchState, ViewStyle};
use crate::ui::Rect;

const COLS: u16 = 20;
/// Lines of output; the last one is empty and holds the cursor.
const LINES: usize = 16;
const PAD: f32 = 5.0;

/// Backgrounds, underlines, wide characters, accents and an image over two lines.
fn output() -> Vec<u8> {
    let mut s = String::new();
    for i in 0..LINES - 1 {
        s += &match i % 5 {
            0 => format!("\x1b[44mline {i}\x1b[0m plain"),
            1 => format!("\x1b[4:3mcurl {i}\x1b[0m \x1b[9mgone\x1b[0m"),
            2 => format!("한글 {i} e\u{301}\u{323} \x1b[7minv\x1b[0m"),
            3 => format!("│ {i} ├──┤ █▄▀ match"),
            _ => format!("match {i} \x1b[1mbold\x1b[0m"),
        };
        if i == 6 {
            // 2x2 red pixels over 3x2 cells, the cursor stays.
            s += "\x1b_Ga=T,f=32,s=2,v=2,c=3,r=2,C=1,q=2;/wAA//8AAP//AAD//wAA/w==\x1b\\";
        }
        s += "\r\n";
    }
    s.into_bytes()
}

struct Rig {
    r: Renderer,
    v: PaneView,
    st: ViewStyle,
}

impl Rig {
    /// `None` without a GPU adapter.
    fn new(rows: u16) -> Option<Rig> {
        let fonts = Fonts::new("Menlo", 26.0, None);
        let cell = fonts.cell;
        let w = (f32::from(COLS) * cell.w + PAD * 2.0).ceil();
        let h = (f32::from(rows) * cell.h + PAD * 2.0).ceil();
        let r = match Renderer::new_offscreen(w as u32, h as u32, fonts) {
            Ok(r) => r,
            Err(e) => {
                println!("SKIP: no GPU adapter for offscreen rendering ({e})");
                return None;
            }
        };
        let theme = crate::theme::builtin().into_iter().next()?;
        let pal = lb_term::palette::Palette::from_theme(&theme);
        let mut v = PaneView::new("local", "p1", COLS, rows, pal);
        v.rect = Rect::new(0.0, 0.0, w, h);
        {
            let mut t = v.term.lock();
            t.set_cell_pixels(cell.w as u16, cell.h as u16);
            t.feed(&output());
            let first = t.first_abs_line();
            t.select_abs_lines(first + 3, first + 7);
        }
        let mut search = lb_term::search::Search::new("match", None).ok()?;
        while !search.step(&v.term.lock(), 4000) {}
        let mut s = SearchState::new(search, &v.term.lock());
        s.current = Some(1);
        v.search = Some(s);
        let c = |r, g, b| [r, g, b, 1.0];
        let st = ViewStyle {
            selection: c(0.2, 0.3, 0.6),
            search_match: c(0.5, 0.4, 0.0),
            search_current: c(0.9, 0.6, 0.0),
            cursor: c(0.9, 0.2, 0.2),
            cursor_text: c(0.0, 0.0, 0.0),
            link: c(0.4, 0.6, 1.0),
            failed: c(1.0, 0.0, 0.0),
            pad_x: PAD,
            pad_y: PAD,
        };
        Some(Rig { r, v, st })
    }

    fn frame(&mut self, now: Instant) -> (FrameStats, Option<Instant>) {
        let cell = self.r.glyphs.fonts.cell;
        let shared = self.v.term.clone_handle();
        let mut t = shared.lock();
        let refresh = Duration::from_millis(8);
        let due = self.v.glide(&mut t, cell.h, false, now, refresh);
        let (g, st) = (&mut self.r.glyphs, &self.st);
        self.v.build_with(&mut t, g, st, true, true, &[]);
        self.v
            .build_images_with(&mut t, &mut self.r.images, &cell, &self.st);
        drop(t);
        let mut list: Vec<&mut Batch> = vec![&mut self.v.batch];
        (self.r.render([0.0, 0.0, 0.0, 1.0], &mut list), due)
    }

    /// Pixel rows `y..y + n` of the last frame.
    fn px(&self, y: usize, n: usize) -> Vec<u8> {
        let row = self.v.rect.w as usize * 4;
        let px = self.r.read_pixels().expect("read pixels");
        px[y * row..(y + n) * row].to_vec()
    }
}

#[test]
fn a_shifted_pane_shows_the_same_pixels_as_a_taller_one() {
    let (Some(mut tall), Some(mut pane)) = (Rig::new(LINES as u16), Rig::new(5)) else {
        return;
    };
    let now = Instant::now();
    tall.frame(now);
    pane.frame(now);
    let ch = pane.r.glyphs.fonts.cell.h as usize;
    let pad = PAD as usize;
    let edge = pane.px(0, pad);
    let bottom = (LINES - 5) * ch;
    let mut up = 0;
    // Down the whole output in uneven steps, across lines, the image and both highlights.
    for step in [3, 7, ch - 1, 1, 2 * ch + 5, 11, ch, 3 * ch + 2, 13, 9] {
        up += step;
        pane.v.scroll.pixels(step as f32, now);
        pane.frame(now);
        assert_eq!(pane.v.shift as usize, up % ch);
        let want = tall.px(pad + bottom - up, 5 * ch);
        assert!(pane.px(pad, 5 * ch) == want, "{up} px up");
        assert!(pane.px(0, pad) == edge, "{up} px up: rows in the padding");
        assert!(pane.px(pad + 5 * ch, pad) == edge, "{up} px up: below");
    }
}

#[test]
fn a_pane_at_rest_draws_and_uploads_nothing_new() {
    let Some(mut pane) = Rig::new(5) else {
        return;
    };
    // Its image and cursor are drawn anew each frame; without them nothing is left to send.
    pane.v.term.lock().feed(b"\x1b_Ga=d,q=2\x1b\\\x1b[?25l");
    let mut now = Instant::now();
    pane.frame(now);
    pane.v.scroll.pixels(40.0, now);
    let mut due = pane.frame(now).1;
    let mut frames = 1;
    while let Some(t) = due {
        now = t;
        due = pane.frame(now).1;
        frames += 1;
        assert!(frames < 100);
    }
    assert!(frames > 3, "it settled over a few frames: {frames}");
    assert_eq!(pane.v.shift, 0.0);
    assert!(pane.v.batch.clip.is_none());
    let (stats, due) = pane.frame(now);
    assert_eq!((stats.uploaded_bytes, due), (0, None));

    // Asked to be still (copy mode, reduced motion), it lands at once.
    pane.v.scroll.pixels(5.0, now);
    let cell = pane.r.glyphs.fonts.cell;
    let shared = pane.v.term.clone_handle();
    let refresh = Duration::from_millis(8);
    let due = pane.v.glide(&mut shared.lock(), cell.h, true, now, refresh);
    assert_eq!((due, pane.v.shift), (None, 0.0));
    // So it does once a block is folded.
    pane.v.scroll.pixels(5.0, now);
    pane.v.blocks.folded.push(1);
    let due = pane
        .v
        .glide(&mut shared.lock(), cell.h, false, now, refresh);
    assert_eq!((due, pane.v.shift), (None, 0.0));
}
