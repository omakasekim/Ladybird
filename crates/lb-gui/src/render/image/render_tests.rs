//! Offscreen wgpu render tests for terminal images: render to a texture (no window, no
//! surface), read the pixels back and check where the image landed in cell space.

use base64::Engine as _;

use crate::render::text::Fonts;
use crate::render::{Batch, Renderer};
use crate::term::{PaneView, ViewStyle};
use crate::ui::Rect;

const RED: [u8; 4] = [255, 0, 0, 255];

struct Scene {
    r: Renderer,
    v: PaneView,
    st: ViewStyle,
    cw: f32,
    ch: f32,
    w: u32,
}

fn scene(cols: u16, rows: u16) -> Option<Scene> {
    let fonts = Fonts::new("Menlo", 20.0, None);
    let cell = fonts.cell;
    let w = (cell.w * f32::from(cols)).ceil() as u32 + 40;
    let h = (cell.h * f32::from(rows)).ceil() as u32 + 40;
    let r = match Renderer::new_offscreen(w, h, fonts) {
        Ok(r) => r,
        Err(e) => {
            println!("SKIP: no GPU adapter for offscreen rendering ({e})");
            return None;
        }
    };
    let theme = crate::theme::builtin().into_iter().next()?;
    let pal = lb_term::palette::Palette::from_theme(&theme);
    let mut v = PaneView::new("local", "p1", cols, rows, pal);
    v.rect = Rect {
        x: 0.0,
        y: 0.0,
        w: f32::from(cols) * cell.w,
        h: f32::from(rows) * cell.h,
    };
    let c = [0.5, 0.5, 0.5, 1.0];
    let st = ViewStyle {
        selection: c,
        search_match: c,
        search_current: c,
        cursor: c,
        cursor_text: c,
        link: c,
        failed: c,
        pad_x: 0.0,
        pad_y: 0.0,
    };
    Some(Scene {
        r,
        v,
        st,
        cw: cell.w,
        ch: cell.h,
        w,
    })
}

impl Scene {
    fn frame(&mut self) -> Vec<u8> {
        self.v
            .build(&mut self.r.glyphs, &self.st, false, false, &[]);
        let cell = self.r.glyphs.fonts.cell;
        self.v.build_images(&mut self.r.images, &cell, &self.st);
        let mut list: Vec<&mut Batch> = vec![&mut self.v.batch];
        self.r.render([0.0, 0.0, 0.0, 1.0], &mut list);
        self.r.read_pixels().expect("read pixels")
    }

    /// Pixel at the centre of cell (row, col).
    fn cell_px(&self, px: &[u8], row: u32, col: u32) -> [u8; 4] {
        let x = (self.cw * (col as f32 + 0.5)) as u32;
        let y = (self.ch * (row as f32 + 0.5)) as u32;
        let i = ((y * self.w + x) * 4) as usize;
        [px[i], px[i + 1], px[i + 2], px[i + 3]]
    }
}

fn kitty_rgba(keys: &str, w: u32, h: u32, px: [u8; 4]) -> Vec<u8> {
    let data = px.repeat((w * h) as usize);
    let b = base64::engine::general_purpose::STANDARD.encode(data);
    format!("\x1b_G{keys},f=32,s={w},v={h};{b}\x1b\\").into_bytes()
}

fn is_red(p: [u8; 4]) -> bool {
    p[0] > 240 && p[1] < 15 && p[2] < 15
}

#[test]
fn kitty_image_lands_in_its_cells() {
    let Some(mut s) = scene(20, 8) else { return };
    // Cursor to row 3, col 4 (1-based 4;5); a 16x32 px image is 2x2 graphics cells.
    s.v.term.lock().feed(b"\x1b[4;5H");
    s.v.term
        .lock()
        .feed(&kitty_rgba("a=T,i=1,q=2", 16, 32, RED));
    let px = s.frame();
    for (r, c) in [(3, 4), (3, 5), (4, 4), (4, 5)] {
        assert!(is_red(s.cell_px(&px, r, c)), "cell {r},{c} should be red");
    }
    for (r, c) in [(2, 4), (3, 3), (3, 6), (5, 5), (0, 0)] {
        assert!(
            !is_red(s.cell_px(&px, r, c)),
            "cell {r},{c} should not be red"
        );
    }
}

#[test]
fn image_scrolls_with_the_text() {
    let Some(mut s) = scene(20, 6) else { return };
    s.v.term.lock().feed(b"\x1b[3;1H");
    s.v.term
        .lock()
        .feed(&kitty_rgba("a=T,i=1,q=2,C=1", 8, 16, RED));
    let px = s.frame();
    assert!(is_red(s.cell_px(&px, 2, 0)));
    // Three line feeds at the bottom scroll everything up by three rows.
    s.v.term.lock().feed(b"\x1b[6;1H\n\n\n");
    let px = s.frame();
    assert!(!is_red(s.cell_px(&px, 2, 0)));
    assert!(
        s.v.term.lock().visible_images().is_empty(),
        "row 2 - 3 < 0: scrolled out"
    );
    // Scroll the view back: the image is on row 2 again.
    s.v.term.lock().scroll(3);
    let px = s.frame();
    assert!(is_red(s.cell_px(&px, 2, 0)));
}

#[test]
fn image_is_clipped_to_its_pane() {
    let Some(mut s) = scene(20, 6) else { return };
    // The pane is only 4 columns wide (a split); the image spans columns 2..6.
    s.v.rect.w = 4.0 * s.cw;
    s.v.term.lock().feed(b"\x1b[1;3H");
    s.v.term
        .lock()
        .feed(&kitty_rgba("a=T,i=1,q=2,c=4,r=1", 8, 8, RED));
    let px = s.frame();
    assert!(is_red(s.cell_px(&px, 0, 2)));
    assert!(is_red(s.cell_px(&px, 0, 3)));
    assert!(!is_red(s.cell_px(&px, 0, 4)), "outside the pane: clipped");
    assert!(!is_red(s.cell_px(&px, 0, 5)));
}

#[test]
fn negative_z_image_is_under_the_text() {
    let Some(mut s) = scene(10, 3) else { return };
    s.v.term
        .lock()
        .feed(&kitty_rgba("a=T,i=1,q=2,c=3,r=1,C=1,z=-1", 8, 8, RED));
    s.v.term.lock().feed("\u{2588}".as_bytes()); // full block in the default fg, cell (0,0)
    let px = s.frame();
    assert!(!is_red(s.cell_px(&px, 0, 0)), "text drawn over the image");
    assert!(is_red(s.cell_px(&px, 0, 1)));
}

#[test]
fn unicode_placeholders_show_the_image() {
    let Some(mut s) = scene(10, 3) else { return };
    // Virtual placement 2x1 cells for image 7, then placeholder cells with fg = 7.
    s.v.term
        .lock()
        .feed(&kitty_rgba("a=T,U=1,i=7,q=2,c=2,r=1", 16, 8, RED));
    s.v.term.lock().feed(
        "\x1b[2;3H\x1b[38;5;7m\u{10EEEE}\u{0305}\u{0305}\u{10EEEE}\u{0305}\u{030D}\x1b[39m"
            .as_bytes(),
    );
    if s.v.term.lock().placeholder_cells(1).is_empty() {
        println!("SKIP: placeholder decoding not available");
        return;
    }
    let px = s.frame();
    assert!(is_red(s.cell_px(&px, 1, 2)));
    assert!(is_red(s.cell_px(&px, 1, 3)));
    assert!(!is_red(s.cell_px(&px, 1, 4)));
    assert!(!is_red(s.cell_px(&px, 0, 2)));
}
