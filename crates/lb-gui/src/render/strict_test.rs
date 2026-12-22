//! `STRICT_WEBGPU_COMPLIANCE` (see `instance_flags`) must not change a single pixel: render the
//! same terminal (text, SGR colors, box drawing, CJK, cursor) offscreen with and without it and
//! compare the frames byte for byte. No window, no surface.

use std::cell::Cell;

use crate::render::text::Fonts;
use crate::render::{Batch, Renderer};
use crate::term::{PaneView, ViewStyle};
use crate::ui::Rect;

thread_local! {
    /// Test override for `instance_flags` (renderers are created on the calling thread).
    pub(super) static FLAGS: Cell<Option<wgpu::InstanceFlags>> = const { Cell::new(None) };
}

fn frame(flags: wgpu::InstanceFlags) -> Option<Vec<u8>> {
    FLAGS.with(|f| f.set(Some(flags)));
    let fonts = Fonts::new("Menlo", 20.0, None);
    let cell = fonts.cell;
    let (cols, rows) = (40u16, 8u16);
    let w = (cell.w * f32::from(cols)).ceil() as u32 + 8;
    let h = (cell.h * f32::from(rows)).ceil() as u32 + 8;
    let r = Renderer::new_offscreen(w, h, fonts);
    FLAGS.with(|f| f.set(None));
    let mut r = match r {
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
        x: 2.0,
        y: 2.0,
        w: f32::from(cols) * cell.w,
        h: f32::from(rows) * cell.h,
    };
    let c = [0.4, 0.6, 0.9, 1.0];
    let st = ViewStyle {
        selection: c,
        search_match: c,
        search_current: c,
        cursor: c,
        cursor_text: [0.0, 0.0, 0.0, 1.0],
        link: c,
        failed: c,
        pad_x: 0.0,
        pad_y: 0.0,
    };
    v.term.lock().feed(
        "plain \x1b[1;31mbold red\x1b[0m \x1b[38;5;45m256\x1b[0m \x1b[48;2;20;120;60mtrue bg\x1b[0m\r\n\
         \u{250c}\u{2500}\u{2500}\u{2510} \u{d55c}\u{ad6d}\u{c5b4} \u{65e5}\u{672c} \x1b[4munder\x1b[0m \x1b[3mital\x1b[0m\r\n\
         $ "
        .as_bytes(),
    );
    v.build(&mut r.glyphs, &st, true, true, &[]);
    let mut list: Vec<&mut Batch> = vec![&mut v.batch];
    r.render([0.05, 0.05, 0.07, 1.0], &mut list);
    Some(r.read_pixels().expect("read pixels"))
}

#[test]
fn strict_webgpu_flag_renders_identical_pixels() {
    let Some(strict) = frame(wgpu::InstanceFlags::STRICT_WEBGPU_COMPLIANCE) else {
        return;
    };
    let Some(plain) = frame(wgpu::InstanceFlags::empty()) else {
        return;
    };
    assert_eq!(strict.len(), plain.len());
    let lit = strict
        .chunks(4)
        .filter(|p| p[0] > 100 || p[1] > 100)
        .count();
    assert!(lit > 100, "frame is blank ({lit} lit pixels)");
    let diff = strict.iter().zip(&plain).filter(|(a, b)| a != b).count();
    assert_eq!(
        diff, 0,
        "{diff} bytes differ between strict and default flags"
    );
}
