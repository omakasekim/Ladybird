//! The WASM build itself, under Node (wasm-bindgen-test). Run with:
//! `CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER=wasm-bindgen-test-runner \
//!  cargo test -p lb_web --target wasm32-unknown-unknown --test node`
#![cfg(target_arch = "wasm32")]

use lb_web::emu::{INDEXED, RGB, flags, modes};
use lb_web::{WebTerm, alt_scroll, ctrl_byte, encode_key, mouse_report, paste_bytes};
use wasm_bindgen_test::*;

fn text(t: &WebTerm, row: u16) -> String {
    t.text(row, 0, row, t.cols())
}

#[wasm_bindgen_test]
fn parses_and_wraps() {
    let mut t = WebTerm::new(10, 3, 100);
    t.feed(b"hello world, wrapped");
    assert_eq!(text(&t, 0), "hello worl");
    assert_eq!(text(&t, 1), "d, wrapped");
    // Soft wraps join on copy.
    assert_eq!(t.text(0, 0, 1, 10), "hello world, wrapped");
    assert_eq!(t.cursor()[..2], [1, 9]);
}

#[wasm_bindgen_test]
fn colours_and_flags_in_the_render_model() {
    let mut t = WebTerm::new(10, 2, 0);
    t.feed(b"\x1b[1;31mR\x1b[0;38;2;1;2;3;48;5;200mT\x1b[0;4;7mU\x1b[0m");
    let r = t.row(0);
    assert_eq!(r[0], 'R' as u32);
    assert_eq!(r[1], INDEXED | 1);
    assert_eq!(r[3] as u16 & flags::BOLD, flags::BOLD);
    assert_eq!(r[4 + 1], RGB | 0x010203);
    assert_eq!(r[4 + 2], INDEXED | 200);
    assert_eq!(
        r[8 + 3] as u16 & (flags::UNDERLINE | flags::INVERSE),
        flags::UNDERLINE | flags::INVERSE
    );
    assert_eq!(r[12..16], [' ' as u32, 0, 0, 0]);
}

#[wasm_bindgen_test]
fn hangul_is_wide() {
    let mut t = WebTerm::new(6, 2, 0);
    t.feed("한국어".as_bytes());
    let r = t.row(0);
    assert_eq!(char::from_u32(r[0]), Some('한'));
    assert_ne!(r[3] as u16 & flags::WIDE, 0);
    assert_ne!(r[7] as u16 & flags::SPACER, 0);
    assert_eq!(text(&t, 0), "한국어");
    // The third syllable filled the row: next one wraps.
    t.feed("다".as_bytes());
    assert_eq!(text(&t, 1), "다");
}

#[wasm_bindgen_test]
fn damage_tracks_rows_and_scroll() {
    let mut t = WebTerm::new(8, 4, 50);
    assert_eq!(t.damaged_rows().len(), 4, "first frame draws everything");
    assert!(t.damaged_rows().is_empty());
    t.feed(b"\x1b[2;1Hab");
    assert_eq!(t.damaged_rows(), vec![0, 1]);
    for _ in 0..10 {
        t.feed(b"line\r\n");
    }
    assert_eq!(t.damaged_rows().len(), 4);
    assert!(t.history_len() > 0);
    t.scroll(2);
    assert_eq!(t.display_offset(), 2);
    assert_eq!(t.damaged_rows().len(), 4);
    t.feed(b"x");
    assert_eq!(
        t.display_offset(),
        2,
        "reading history is not yanked by output"
    );
    t.scroll_to_bottom();
    assert_eq!(t.display_offset(), 0);
}

#[wasm_bindgen_test]
fn alt_screen_and_modes() {
    let mut t = WebTerm::new(8, 3, 50);
    t.feed(b"shell\x1b[?1049h\x1b[?1h\x1b[?2004hvim");
    assert_ne!(t.modes() & modes::ALT_SCREEN, 0);
    assert_ne!(t.modes() & modes::APP_CURSOR, 0);
    assert_ne!(t.modes() & modes::BRACKETED_PASTE, 0);
    assert_eq!(text(&t, 0), "     vim");
    t.feed(b"\x1b[?1049l");
    assert_eq!(text(&t, 0), "shell");
}

/// The grid takes a synchronized update in at once (images and what follows them need the
/// right cursor); `in_sync` keeps the page from drawing it, and nothing of it is lost for later.
#[wasm_bindgen_test]
fn synchronized_update_holds_the_drawing_until_its_end() {
    let mut t = WebTerm::new(8, 2, 0);
    t.damaged_rows();
    t.feed(b"\x1b[?2026hpartial");
    assert!(t.in_sync());
    assert_eq!(text(&t, 0), "partial");
    t.feed(b"\x1b[?2026l");
    assert!(!t.in_sync());
    assert_eq!(t.damaged_rows(), [0], "drawn now");
    assert_eq!(text(&t, 0), "partial");
    t.feed(b"\x1b[?2026hstuck");
    t.flush_sync();
    assert!(!t.in_sync());
    assert_eq!(text(&t, 0), "partials");
    assert_eq!(text(&t, 1), "tuck");
}

#[wasm_bindgen_test]
fn reset_and_resize() {
    let mut t = WebTerm::new(8, 2, 10);
    t.feed(b"abc\x1b]0;title\x07");
    assert_eq!(t.title(), "title");
    t.reset();
    assert_eq!(text(&t, 0), "");
    t.resize(20, 5);
    assert_eq!((t.cols(), t.rows()), (20, 5));
    assert_eq!(t.row(4).len(), 80);
}

#[wasm_bindgen_test]
fn keys_and_paste() {
    assert_eq!(encode_key("Enter", 0, false), b"\r");
    assert_eq!(encode_key("ArrowUp", 0, true), b"\x1bOA");
    assert_eq!(encode_key("c", 4, false), [3]);
    assert!(
        encode_key("a", 0, false).is_empty(),
        "text comes from input events"
    );
    assert!(
        encode_key("v", 8, false).is_empty(),
        "cmd+v stays a browser paste"
    );
    assert_eq!(ctrl_byte('d'), 4);
    assert_eq!(ctrl_byte('é'), -1);
    assert_eq!(
        paste_bytes("a\x1b[201~b\n", true),
        b"\x1b[200~a[201~b\r\x1b[201~"
    );
}

#[wasm_bindgen_test]
fn osc_palette_overrides() {
    let mut t = WebTerm::new(4, 1, 0);
    let g = t.palette_gen();
    t.feed(b"\x1b]4;1;rgb:ff/00/80\x07");
    assert_ne!(t.palette_gen(), g);
    assert_eq!(t.palette_override(1), 0xff0080);
    assert_eq!(t.palette_override(2), -1);
}

#[wasm_bindgen_test]
fn mouse_reports_follow_the_programs_modes() {
    let mut t = WebTerm::new(80, 24, 10);
    assert!(mouse_report(0, 0, 3, 4, 0, 0, 0, t.modes()).is_empty());
    t.feed(b"\x1b[?1002h\x1b[?1006h");
    assert_eq!(
        mouse_report(0, 0, 3, 4, 0, 0, 4, t.modes()),
        b"\x1b[<16;4;5M"
    );
    assert_eq!(
        mouse_report(0, 2, 5, 4, 0, 0, 0, t.modes()),
        b"\x1b[<32;6;5M"
    );
    assert_eq!(
        mouse_report(4, 0, 0, 0, 0, 0, 0, t.modes()),
        b"\x1b[<64;1;1M"
    );
    t.feed(b"\x1b[?1016h");
    assert_eq!(t.modes() & modes::SGR_PIXELS, modes::SGR_PIXELS);
    assert_eq!(
        mouse_report(0, 1, 3, 4, 27, 70, 0, t.modes()),
        b"\x1b[<0;28;71m"
    );
    t.feed(b"\x1b[?1000l\x1b[?1002l\x1b[?1049h");
    assert_eq!(alt_scroll(-2, t.modes()), b"\x1b[B\x1b[B");
}

#[wasm_bindgen_test]
fn kitty_images_reach_javascript_as_bytes_and_placements() {
    let mut t = WebTerm::new(20, 6, 10);
    t.set_cell_px(10, 20);
    // 2x2 RGBA, base64 of 16 bytes of 0xff.
    t.feed(b"ab\x1b_Ga=T,f=32,s=2,v=2,i=5,c=3,r=2;/////////////////////w==\x1b\\cd");
    assert_eq!(t.gfx_pending(), vec![5, 1, 32, 2, 2, 0]);
    assert_eq!(t.gfx_take(5), vec![0xff; 16]);
    let v = t.gfx_visible();
    assert_eq!(v[..6], [5, 1, 0, 2, 3, 2]);
    // The cursor moved past the image: right by 3 columns, down rows - 1.
    assert_eq!(t.cursor()[..2], [1, 7]);
    assert!(!t.gfx_resync());
    // A sixel image is decoded here (no clock in this target), a GIF is left to the server.
    t.feed(b"\x1b[4;1H\x1bPq#0~\x1b\\");
    assert!(!t.gfx_resync());
    assert_eq!(t.gfx_pending()[2..], [32, 1, 6, 0]);
    assert_eq!(t.cursor()[..2], [4, 0]);
    t.feed(b"\x1b]1337;File=inline=1:R0lGODlhAQABAAAAADs=\x07");
    assert!(t.gfx_resync());
}
