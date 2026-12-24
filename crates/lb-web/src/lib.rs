//! lb-web: the Ladybird browser client's terminal core, compiled to WebAssembly.
//!
//! The JavaScript side (`web/app.js`) owns the WebSocket, the DOM, the canvas and input
//! events. This crate owns what must be fast and exact: VT parsing (the `vte::ansi` parser that
//! lb_term uses), the grid and scrollback, damage tracking, and key/paste encoding.
//! See docs/web.md.

// The national character sets, shared the same way as the emoji tables below.
#[path = "../../lb-term/src/charset.rs"]
pub mod charset;
pub mod emu;
pub mod ext;
pub mod gfx;
// The emoji grapheme rules and tables, shared with lb_term (which cannot build for wasm).
#[path = "../../lb-term/src/emoji.rs"]
mod emoji;
pub mod keys;
pub mod mouse;
pub mod pick;
mod runs;

use emu::Emu;
use vte::ansi::{Processor, Timeout};
use wasm_bindgen::prelude::*;

/// Keeps the parser from holding synchronized updates (DEC 2026) back: images and the functions
/// in [`ext`] run at their place in the stream, so the text around them must too. What is held
/// back is the drawing ([`WebTerm::in_sync`]).
#[derive(Default)]
pub struct NoBuffer;

impl Timeout for NoBuffer {
    fn set_timeout(&mut self, _: std::time::Duration) {}
    fn clear_timeout(&mut self) {}
    fn pending_timeout(&self) -> bool {
        false
    }
}

/// Largest snapshot [`WebTerm::feed_deflated`] unpacks (images included).
const MAX_SNAPSHOT: usize = 256 << 20;

/// One pane's terminal.
#[wasm_bindgen]
pub struct WebTerm {
    emu: Emu,
    parser: Processor<NoBuffer>,
    tap: gfx::Tap,
    runs: runs::Runs,
}

impl WebTerm {
    pub fn emu(&self) -> &Emu {
        &self.emu
    }
}

#[wasm_bindgen]
impl WebTerm {
    #[wasm_bindgen(constructor)]
    pub fn new(cols: u16, rows: u16, scrollback: u32) -> WebTerm {
        WebTerm {
            emu: Emu::new(cols.into(), rows.into(), scrollback as usize),
            parser: Processor::new(),
            tap: gfx::Tap::default(),
            runs: runs::Runs::default(),
        }
    }

    /// Feed PTY output.
    pub fn feed(&mut self, bytes: &[u8]) {
        let follow = self.emu.display_offset() == 0;
        // vte ignores APC strings; the tap finds kitty graphics commands in them, and the
        // command runs once the parser has caught up to the string's end (the cursor is then
        // where lb_term's is when it runs the same command).
        let mut rest = bytes;
        while let Some(hit) = self.tap.scan(rest, &mut self.emu.gfx.resync) {
            let at = match hit {
                gfx::Hit::Apc(at) => {
                    self.runs
                        .advance(&mut self.parser, &mut self.emu, &rest[..=at]);
                    let apc = self.tap.take_text();
                    gfx::apc(&mut self.emu, &apc);
                    at
                }
                gfx::Hit::Sixel(at) | gfx::Hit::Iterm(at) | gfx::Hit::Hidden(at) => {
                    self.runs
                        .advance(&mut self.parser, &mut self.emu, &rest[..=at]);
                    match hit {
                        gfx::Hit::Iterm(_) => {
                            let osc = self.tap.take_text();
                            gfx::iterm(&mut self.emu, &osc);
                        }
                        gfx::Hit::Hidden(_) => self.emu.ext.hidden = self.tap.hidden(),
                        _ => {
                            if let Some(s) = self.tap.take_sixel() {
                                gfx::sixel_end(&mut self.emu, s);
                            }
                        }
                    }
                    at
                }
                // `vte` carries out what it has of the string.
                gfx::Hit::Cancel(at) => {
                    self.runs
                        .advance(&mut self.parser, &mut self.emu, &rest[..at]);
                    self.emu.cancelled = true;
                    self.runs
                        .advance(&mut self.parser, &mut self.emu, &rest[at..=at]);
                    self.emu.cancelled = false;
                    at
                }
                // The function's own meaning first, then its final byte for the parser.
                gfx::Hit::Csi(at) | gfx::Hit::Esc(at) | gfx::Hit::Designate(at) => {
                    self.runs
                        .advance(&mut self.parser, &mut self.emu, &rest[..at]);
                    match hit {
                        gfx::Hit::Csi(_) => ext::csi(&mut self.emu, self.tap.head(), rest[at]),
                        gfx::Hit::Esc(_) => ext::esc(&mut self.emu, rest[at]),
                        _ => ext::designate(&mut self.emu, self.tap.head(), rest[at]),
                    }
                    self.runs
                        .advance(&mut self.parser, &mut self.emu, &rest[at..=at]);
                    self.emu.ext.done();
                    at
                }
            };
            rest = &rest[at + 1..];
        }
        self.runs.advance(&mut self.parser, &mut self.emu, rest);
        if !self.emu.gfx.placements.is_empty() {
            let (first, alt) = (self.emu.first_abs_line(), self.emu.alt_active());
            self.emu.gfx.prune(first, alt);
        }
        if follow {
            self.emu.scroll_to_bottom();
        }
    }

    /// Feed a compressed snapshot (raw deflate: `snapshot_z_b64`, binary kind 6). False when it
    /// is damaged; nothing is fed then.
    pub fn feed_deflated(&mut self, z: &[u8]) -> bool {
        match miniz_oxide::inflate::decompress_to_vec_with_limit(z, MAX_SNAPSHOT) {
            Ok(b) => {
                self.feed(&b);
                true
            }
            Err(_) => false,
        }
    }

    /// Reset everything (before a snapshot is replayed into it).
    pub fn reset(&mut self) {
        self.emu.hard_reset();
        self.parser = Processor::new();
        self.tap = gfx::Tap::default();
        self.runs = runs::Runs::default();
    }

    /// The server terminal's cell size in pixels (`pane.attach` → `cell_px`); images are
    /// measured in these cells.
    pub fn set_cell_px(&mut self, w: u16, h: u16) {
        self.emu.gfx.cell_px = (w.max(1), h.max(1));
    }

    /// Changes whenever images or placements change.
    pub fn gfx_rev(&self) -> u32 {
        self.emu.gfx.revision
    }

    /// True once after a sequence only the server can resolve (see [`gfx`] and [`ext::hidden`]):
    /// re-attach the pane for a fresh snapshot.
    pub fn gfx_resync(&mut self) -> bool {
        std::mem::take(&mut self.emu.gfx.resync)
    }

    /// Images whose bytes have not been taken yet: 6 u32 each, id, generation, format (24,
    /// 32, 100 for PNG, 101 for JPEG), width, height, compressed (zlib).
    pub fn gfx_pending(&self) -> Vec<u32> {
        let mut v = Vec::new();
        for i in self.emu.gfx.images.values().filter(|i| i.data.is_some()) {
            v.extend_from_slice(&[
                i.id,
                i.generation,
                i.format,
                i.width,
                i.height,
                u32::from(i.compressed),
            ]);
        }
        v
    }

    /// Ids of every stored image (the client forgets decoded images no pane has any more).
    pub fn gfx_ids(&self) -> Vec<u32> {
        self.emu.gfx.images.keys().copied().collect()
    }

    /// Take an image's transmitted bytes (they leave WASM memory).
    pub fn gfx_take(&mut self, id: u32) -> Vec<u8> {
        self.emu
            .gfx
            .images
            .get_mut(&id)
            .and_then(|i| i.data.take())
            .unwrap_or_default()
    }

    /// Placements in the viewport, lowest z first: 13 i32 each: image id, generation, viewport
    /// row (negative when the top scrolled out), col, cols, rows, source x, y, w, h (w/h
    /// resolved against the image), offset x, y (pixels of a server cell), z.
    pub fn gfx_visible(&self) -> Vec<i32> {
        let e = &self.emu;
        let alt = e.alt_active();
        let top = e.screen_top() - e.display_offset() as i64;
        let mut v = Vec::new();
        for (p, row) in e.gfx.visible(top, e.rows() as u16, alt) {
            let Some(img) = e.gfx.images.get(&p.image_id) else {
                continue;
            };
            let [sx, sy, sw, sh] = p.src;
            let sw = if sw == 0 {
                img.width.saturating_sub(sx)
            } else {
                sw
            };
            let sh = if sh == 0 {
                img.height.saturating_sub(sy)
            } else {
                sh
            };
            v.extend_from_slice(&[
                p.image_id as i32,
                img.generation as i32,
                row.clamp(-65535, 65535) as i32,
                i32::from(p.col),
                i32::from(p.cols),
                i32::from(p.rows),
                sx as i32,
                sy as i32,
                sw as i32,
                sh as i32,
                i32::from(p.offset.0),
                i32::from(p.offset.1),
                p.z,
            ]);
        }
        v
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.emu.resize(cols.into(), rows.into());
    }

    pub fn cols(&self) -> u16 {
        self.emu.cols() as u16
    }
    pub fn rows(&self) -> u16 {
        self.emu.rows() as u16
    }

    /// Inside a synchronized update: hold the frame. There is no clock here: after 150 ms the
    /// client gives up on the update's end with `flush_sync`.
    pub fn in_sync(&self) -> bool {
        self.emu.sync
    }
    pub fn flush_sync(&mut self) {
        self.emu.sync = false;
    }

    /// Viewport rows that need a redraw since the last call (cursor moves included).
    pub fn damaged_rows(&mut self) -> Vec<u16> {
        self.emu.take_damage()
    }

    /// Mark viewport rows dirty (selection changed, atlas reset).
    pub fn touch(&mut self, from: u16, to: u16) {
        self.emu.touch(from.into(), to.into());
    }
    pub fn touch_all(&mut self) {
        self.emu.touch_all();
    }

    /// One viewport row: 4 u32 per cell: codepoint, fg, bg, flags (see `emu::flags`, colours
    /// `0` default / `0x01000000|index` / `0x02000000|rgb`).
    pub fn row(&self, row: u16) -> Vec<u32> {
        let Some(line) = self.emu.view_line(row.into()) else {
            return Vec::new();
        };
        let mut v = Vec::with_capacity(line.cells.len() * 4);
        for c in &line.cells {
            v.extend_from_slice(&[
                c.ch as u32,
                c.fg & !emu::PROTECTED,
                c.bg,
                u32::from(c.flags),
            ]);
        }
        v
    }

    /// Cell text including zero-width marks (for cells with the EXTRA flag).
    pub fn cell_text(&self, row: u16, col: u16) -> String {
        let Some(line) = self.emu.view_line(row.into()) else {
            return String::new();
        };
        let Some(c) = line.cells.get(usize::from(col)) else {
            return String::new();
        };
        let mut s = String::from(c.ch);
        if c.extra != 0
            && let Some(z) = line.extra.get(c.extra as usize - 1)
        {
            s.push_str(z);
        }
        s
    }

    /// `[row, col, shape, visible]`; row = -1 when the cursor is scrolled out of view.
    pub fn cursor(&self) -> Vec<i32> {
        let visible = i32::from(self.emu.mode & emu::modes::SHOW_CURSOR != 0);
        match self.emu.cursor_view() {
            Some((r, c)) => vec![
                r as i32,
                c as i32,
                i32::from(self.emu.cursor_shape()),
                visible,
            ],
            None => vec![-1, 0, 0, 0],
        }
    }

    pub fn title(&self) -> String {
        self.emu.title.clone()
    }

    /// Mode bits (see `emu::modes`).
    pub fn modes(&self) -> u32 {
        self.emu.mode
    }

    /// Bumps when a program changes palette colours (OSC 4/10/11/12).
    pub fn palette_gen(&self) -> u32 {
        self.emu.palette_gen
    }
    /// Program override of palette entry `i` (0..256, 256 fg, 257 bg, 258 cursor) as 0xRRGGBB,
    /// or -1.
    pub fn palette_override(&self, i: u16) -> i32 {
        self.emu
            .palette
            .get(usize::from(i))
            .copied()
            .flatten()
            .map_or(-1, |c| c as i32)
    }

    pub fn bells(&self) -> u32 {
        self.emu.bells
    }

    /// Scroll the view into history (`delta` > 0 = up).
    pub fn scroll(&mut self, delta: i32) {
        self.emu.scroll_view(delta);
    }
    pub fn scroll_to_bottom(&mut self) {
        self.emu.scroll_to_bottom();
    }
    pub fn display_offset(&self) -> u32 {
        self.emu.display_offset() as u32
    }
    pub fn history_len(&self) -> u32 {
        self.emu.history_len() as u32
    }
    /// The server has older lines that belong into this history: it left them out because the link
    /// is slow. Attaching again gets them.
    pub fn lacks_older(&self) -> bool {
        self.emu.lacks_older()
    }

    /// Text of a viewport range (selection copy).
    pub fn text(&self, r0: u16, c0: u16, r1: u16, c1: u16) -> String {
        self.emu.text(r0.into(), c0.into(), r1.into(), c1.into())
    }

    // Absolute lines (pick.rs) are f64 here: exact up to 2^53, and no BigInt in JavaScript.

    /// Absolute line of viewport row 0.
    pub fn view_top(&self) -> f64 {
        let off = if self.emu.alt_active() {
            0
        } else {
            self.emu.display_offset()
        };
        (self.emu.screen_top() - off as i64) as f64
    }
    /// Absolute line of the cursor.
    pub fn cursor_line(&self) -> f64 {
        self.emu.cursor_anchor().0 as f64
    }
    /// Text between two absolute positions (end exclusive), wrapped lines joined.
    pub fn text_abs(&self, l0: f64, c0: u16, l1: f64, c1: u16) -> String {
        self.emu
            .text_abs((l0 as i64, c0.into()), (l1 as i64, c1.into()))
    }
    /// The address or word at a cell: `[line, col, line, col, is address]`, empty on blanks.
    pub fn word_at(&self, line: f64, col: u16) -> Vec<f64> {
        self.emu
            .word_at(line as i64, col.into())
            .map_or(Vec::new(), |(a, b, url)| {
                vec![
                    a.0 as f64,
                    a.1 as f64,
                    b.0 as f64,
                    b.1 as f64,
                    f64::from(u8::from(url)),
                ]
            })
    }
    /// The whole wrapped line at `line`: `[line, col, line, col]`.
    pub fn line_at(&self, line: f64) -> Vec<f64> {
        self.emu.line_at(line as i64).map_or(Vec::new(), |(a, b)| {
            vec![a.0 as f64, a.1 as f64, b.0 as f64, b.1 as f64]
        })
    }
}

/// Encode a key (`KeyboardEvent.key`, modifier bits 1 shift, 2 alt, 4 ctrl, 8 meta).
/// Returns an empty array when the key is not a terminal key (let the browser have it).
#[wasm_bindgen]
pub fn encode_key(key: &str, mods: u8, app_cursor: bool) -> Vec<u8> {
    keys::encode(key, mods, app_cursor).unwrap_or_default()
}

/// A mouse report for the program, or an empty array when its mouse mode does not want this
/// event (see `mouse.rs`; `modes` from [`WebTerm::modes`], `px` the position in the server's
/// cell pixels, used by SGR-pixels).
#[wasm_bindgen]
#[allow(clippy::too_many_arguments)]
pub fn mouse_report(
    button: u8,
    action: u8,
    col: u32,
    row: u32,
    px_x: u32,
    px_y: u32,
    mods: u8,
    modes: u32,
) -> Vec<u8> {
    let mut out = Vec::new();
    mouse::encode(
        button,
        action,
        col,
        row,
        (px_x, px_y),
        mods,
        modes,
        &mut out,
    );
    out
}

/// Wheel lines on the alternate screen without mouse reporting: arrow keys, or empty.
#[wasm_bindgen]
pub fn alt_scroll(lines: i32, modes: u32) -> Vec<u8> {
    let mut out = Vec::new();
    mouse::alternate_scroll(lines, modes, &mut out);
    out
}

/// Ctrl+char (the touch toolbar's sticky ctrl): the C0 byte, or -1.
#[wasm_bindgen]
pub fn ctrl_byte(c: char) -> i32 {
    keys::ctrl_byte(c).map_or(-1, i32::from)
}

/// Clipboard text → bytes to send (bracketed and defanged when the app asked for it).
#[wasm_bindgen]
pub fn paste_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    keys::paste(text, bracketed)
}

#[wasm_bindgen]
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}
