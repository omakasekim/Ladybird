//! lb-web: the Ladybird browser client's terminal core, compiled to WebAssembly.
//!
//! The JavaScript side (`web/app.js`) owns the WebSocket, the DOM, the canvas and input
//! events. This crate owns what must be fast and exact: VT parsing (the `vte::ansi` parser that
//! lb_term uses), the grid and scrollback, damage tracking, and key/paste encoding.
//! See docs/web.md.

pub mod emu;
mod grapheme;
pub mod keys;

use emu::Emu;
use vte::ansi::{Processor, Timeout};
use wasm_bindgen::prelude::*;

/// Synchronized-update (DEC 2026) state. No clock here: the JS side flushes a stuck update
/// after 150 ms with [`WebTerm::flush_sync`].
#[derive(Default)]
pub struct SyncFlag(bool);

impl Timeout for SyncFlag {
    fn set_timeout(&mut self, _: std::time::Duration) {
        self.0 = true;
    }
    fn clear_timeout(&mut self) {
        self.0 = false;
    }
    fn pending_timeout(&self) -> bool {
        self.0
    }
}

/// One pane's terminal.
#[wasm_bindgen]
pub struct WebTerm {
    emu: Emu,
    parser: Processor<SyncFlag>,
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
        }
    }

    /// Feed PTY output.
    pub fn feed(&mut self, bytes: &[u8]) {
        let follow = self.emu.display_offset() == 0;
        self.parser.advance(&mut self.emu, bytes);
        if follow {
            self.emu.scroll_to_bottom();
        }
    }

    /// Reset everything (before a snapshot is replayed into it).
    pub fn reset(&mut self) {
        self.emu.hard_reset();
        self.parser = Processor::new();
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

    /// Inside a synchronized update: hold the frame (at most 150 ms, then `flush_sync`).
    pub fn in_sync(&self) -> bool {
        self.parser.sync_timeout().pending_timeout()
    }
    pub fn flush_sync(&mut self) {
        self.parser.stop_sync(&mut self.emu);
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
            v.extend_from_slice(&[c.ch as u32, c.fg, c.bg, u32::from(c.flags)]);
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

    /// Text of a viewport range (selection copy).
    pub fn text(&self, r0: u16, c0: u16, r1: u16, c1: u16) -> String {
        self.emu.text(r0.into(), c0.into(), r1.into(), c1.into())
    }
}

/// Encode a key (`KeyboardEvent.key`, modifier bits 1 shift, 2 alt, 4 ctrl, 8 meta).
/// Returns an empty array when the key is not a terminal key (let the browser have it).
#[wasm_bindgen]
pub fn encode_key(key: &str, mods: u8, app_cursor: bool) -> Vec<u8> {
    keys::encode(key, mods, app_cursor).unwrap_or_default()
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
