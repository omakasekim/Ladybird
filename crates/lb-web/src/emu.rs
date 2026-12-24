//! A compact VT emulator for the web client, driven by the same `vte::ansi` parser that
//! alacritty_terminal (and so lb_term) uses. alacritty_terminal itself does not build for
//! `wasm32-unknown-unknown` (it pulls in `polling` for its PTY loop), so this file re-implements
//! the grid semantics it needs, following alacritty's behaviour closely enough that an lb_term
//! `snapshot()` replays to the same screen (checked by `tests/oracle.rs`).

mod margins;
mod rect;

use std::collections::VecDeque;
use unicode_width::UnicodeWidthChar;
use vte::ansi::{
    Attr, CharsetIndex, ClearMode, Color, CursorShape, CursorStyle, Handler, LineClearMode, Mode,
    NamedColor, NamedMode, NamedPrivateMode, PrivateMode, Rgb, StandardCharset,
    TabulationClearMode,
};

use crate::charset::National;

/// Cell flags (also the wire format of [`crate::WebTerm::row`]).
pub mod flags {
    pub const BOLD: u16 = 1;
    pub const DIM: u16 = 1 << 1;
    pub const ITALIC: u16 = 1 << 2;
    pub const UNDERLINE: u16 = 1 << 3;
    pub const DOUBLE_UNDERLINE: u16 = 1 << 4;
    pub const UNDERCURL: u16 = 1 << 5;
    pub const DOTTED_UNDERLINE: u16 = 1 << 6;
    pub const DASHED_UNDERLINE: u16 = 1 << 7;
    pub const INVERSE: u16 = 1 << 8;
    pub const HIDDEN: u16 = 1 << 9;
    pub const STRIKE: u16 = 1 << 10;
    pub const WIDE: u16 = 1 << 11;
    pub const SPACER: u16 = 1 << 12;
    pub const LEADING_SPACER: u16 = 1 << 13;
    /// The cell carries zero-width marks (see `cell_text`).
    pub const EXTRA: u16 = 1 << 14;
    /// alacritty's WRAPLINE flag moved off the last column by DCH: the line no longer wraps,
    /// but the cell still counts as non-empty (ED 2's scroll count). Not drawn.
    pub const STRAY_WRAP: u16 = 1 << 15;
    pub const ALL_UNDERLINES: u16 =
        UNDERLINE | DOUBLE_UNDERLINE | UNDERCURL | DOTTED_UNDERLINE | DASHED_UNDERLINE;
}

/// Colour encoding: 0 = default, `INDEXED | i` = palette index, `RGB | 0xRRGGBB` = true colour.
pub const INDEXED: u32 = 0x0100_0000;
pub const RGB: u32 = 0x0200_0000;
/// Set in a cell's `fg`, whose flags are all taken: protected from erasing (`rect.rs`). Not part
/// of the colour.
pub(crate) const PROTECTED: u32 = 0x8000_0000;

/// Mode bits (wire format of [`crate::WebTerm::modes`]).
pub mod modes {
    pub const LINE_WRAP: u32 = 1;
    pub const ORIGIN: u32 = 1 << 1;
    pub const INSERT: u32 = 1 << 2;
    pub const LNM: u32 = 1 << 3;
    pub const APP_CURSOR: u32 = 1 << 4;
    pub const APP_KEYPAD: u32 = 1 << 5;
    pub const BRACKETED_PASTE: u32 = 1 << 6;
    pub const SHOW_CURSOR: u32 = 1 << 7;
    pub const ALT_SCREEN: u32 = 1 << 8;
    pub const FOCUS: u32 = 1 << 9;
    pub const MOUSE_CLICK: u32 = 1 << 10;
    pub const MOUSE_DRAG: u32 = 1 << 11;
    pub const MOUSE_MOTION: u32 = 1 << 12;
    pub const SGR_MOUSE: u32 = 1 << 13;
    pub const ALTERNATE_SCROLL: u32 = 1 << 14;
    /// SGR-pixel mouse reports (DEC 1016), as lb-term/src/xterm.rs.
    pub const SGR_PIXELS: u32 = 1 << 15;
    /// UTF-8 mouse coordinates (DEC 1005). Only kept in mind: 1005 and 1006 turn each other off.
    pub const UTF8_MOUSE: u32 = 1 << 16;
    pub const MOUSE_ANY: u32 = MOUSE_CLICK | MOUSE_DRAG | MOUSE_MOTION;
    pub const DEFAULT: u32 = LINE_WRAP | SHOW_CURSOR | ALTERNATE_SCROLL;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub fg: u32,
    pub bg: u32,
    pub flags: u16,
    /// 1-based index into the line's `extra` strings (zero-width marks); 0 = none.
    pub extra: u16,
}

impl Cell {
    pub const BLANK: Cell = Cell {
        ch: ' ',
        fg: 0,
        bg: 0,
        flags: 0,
        extra: 0,
    };
    fn blank(bg: u32) -> Cell {
        Cell { bg, ..Cell::BLANK }
    }
    fn is_empty(&self) -> bool {
        // alacritty's `Cell::is_empty`: a zero-width mark or a visible decoration counts.
        const VISIBLE: u16 = flags::INVERSE
            | flags::UNDERLINE
            | flags::DOUBLE_UNDERLINE
            | flags::UNDERCURL
            | flags::DOTTED_UNDERLINE
            | flags::DASHED_UNDERLINE
            | flags::STRIKE
            | flags::EXTRA
            | flags::STRAY_WRAP
            | flags::SPACER
            | flags::LEADING_SPACER;
        (self.ch == ' ' || self.ch == '\t')
            && self.bg == 0
            && self.fg & !PROTECTED == 0
            && self.flags & VISIBLE == 0
    }
}

#[derive(Clone, Debug)]
pub struct Line {
    pub cells: Vec<Cell>,
    pub extra: Vec<String>,
    /// Soft-wrapped into the next line (alacritty's WRAPLINE on the last cell).
    pub wrapped: bool,
}

impl Line {
    fn new(cols: usize, bg: u32) -> Line {
        Line {
            cells: vec![Cell::blank(bg); cols],
            extra: Vec::new(),
            wrapped: false,
        }
    }
    fn reset(&mut self, bg: u32) {
        for c in &mut self.cells {
            *c = Cell::blank(bg);
        }
        self.extra.clear();
        self.wrapped = false;
    }
    /// After cells moved right: a [`flags::STRAY_WRAP`] that is in the last column again is
    /// alacritty's WRAPLINE.
    fn wrap_moved_back(&mut self) {
        if let Some(last) = self.cells.last_mut()
            && last.flags & flags::STRAY_WRAP != 0
        {
            last.flags &= !flags::STRAY_WRAP;
            self.wrapped = true;
        }
    }
    fn is_blank(&self) -> bool {
        self.cells.iter().all(Cell::is_empty)
    }
    /// Keep a cell's zero-width marks; returns their [`Cell::extra`]. Marks whose cells are gone
    /// are dropped when enough of them have come together.
    fn add_marks(&mut self, marks: String) -> u16 {
        if self.extra.len() >= (2 * self.cells.len()).max(64) {
            let old = std::mem::take(&mut self.extra);
            for c in &mut self.cells {
                if c.extra != 0
                    && let Some(m) = old.get(usize::from(c.extra) - 1)
                {
                    self.extra.push(m.clone());
                    c.extra = self.extra.len() as u16;
                }
            }
        }
        self.extra.push(marks);
        self.extra.len() as u16
    }
    /// Text of the line, wide spacers skipped, trailing blanks trimmed.
    pub fn text(&self) -> String {
        self.text_range(0, self.cells.len())
    }
    pub fn text_range(&self, from: usize, to: usize) -> String {
        let mut s = String::new();
        let to = to.min(self.cells.len());
        for c in self.cells.get(from..to).unwrap_or(&[]) {
            if c.flags & (flags::SPACER | flags::LEADING_SPACER) != 0 {
                continue;
            }
            s.push(if c.ch == '\t' { ' ' } else { c.ch });
            if c.extra != 0
                && let Some(z) = self.extra.get(c.extra as usize - 1)
            {
                s.push_str(z);
            }
        }
        let t = s.trim_end().len();
        s.truncate(t);
        s
    }
}

#[derive(Clone, Copy, Debug)]
struct Pen {
    fg: u32,
    bg: u32,
    flags: u16,
}

#[derive(Clone, Copy, Debug)]
struct Cursor {
    row: usize,
    col: usize,
    needs_wrap: bool,
    pen: Pen,
    charsets: [StandardCharset; 4],
}

impl Default for Cursor {
    fn default() -> Cursor {
        Cursor {
            row: 0,
            col: 0,
            needs_wrap: false,
            pen: Pen {
                fg: 0,
                bg: 0,
                flags: 0,
            },
            charsets: [StandardCharset::Ascii; 4],
        }
    }
}

struct Screen {
    lines: Vec<Line>,
    cursor: Cursor,
    saved: Cursor,
}

impl Screen {
    fn new(cols: usize, rows: usize) -> Screen {
        Screen {
            lines: (0..rows).map(|_| Line::new(cols, 0)).collect(),
            cursor: Cursor::default(),
            saved: Cursor::default(),
        }
    }
}

fn encode_color(c: Color) -> u32 {
    match c {
        Color::Spec(Rgb { r, g, b }) => {
            RGB | (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b)
        }
        Color::Indexed(i) => INDEXED | u32::from(i),
        Color::Named(n) => {
            let i = n as usize;
            if i < 16 {
                return INDEXED | i as u32;
            }
            match n {
                NamedColor::DimBlack => INDEXED,
                NamedColor::DimRed => INDEXED | 1,
                NamedColor::DimGreen => INDEXED | 2,
                NamedColor::DimYellow => INDEXED | 3,
                NamedColor::DimBlue => INDEXED | 4,
                NamedColor::DimMagenta => INDEXED | 5,
                NamedColor::DimCyan => INDEXED | 6,
                NamedColor::DimWhite => INDEXED | 7,
                _ => 0,
            }
        }
    }
}

/// Columns of the chars most text outside ASCII is made of: Hangul, Han, kana, box drawing. None of
/// them is an emoji, so none joins a cluster.
#[inline]
fn common_width(c: char) -> Option<usize> {
    match c {
        '\u{ac00}'..='\u{d7a3}'
        | '\u{4e00}'..='\u{9fff}'
        | '\u{3041}'..='\u{3096}'
        | '\u{30a1}'..='\u{30fa}' => Some(2),
        '\u{2500}'..='\u{259f}' => Some(1),
        _ => None,
    }
}

/// Cursor shape codes for the wire: 0 block, 1 underline, 2 beam, 3 hollow block.
fn shape_code(s: CursorShape) -> u8 {
    match s {
        CursorShape::Underline => 1,
        CursorShape::Beam => 2,
        CursorShape::HollowBlock => 3,
        _ => 0,
    }
}

pub struct Emu {
    cols: usize,
    rows: usize,
    primary: Screen,
    alt: Screen,
    alt_active: bool,
    history: VecDeque<Line>,
    max_history: usize,
    /// Lines scrolled back from the live screen (0 = following output).
    display_offset: usize,
    /// Scroll region: `top..bottom` (bottom exclusive).
    top: usize,
    bottom: usize,
    tabs: Vec<bool>,
    /// The set in GL (0..4 for G0..G3), and what DECSC saved of it, per screen.
    active_charset: usize,
    saved_gl: [usize; 2],
    pub mode: u32,
    pub title: String,
    title_stack: Vec<String>,
    cursor_shape: u8,
    /// OSC 4/10/11/12 overrides: 0..256 palette, 256 fg, 257 bg, 258 cursor.
    pub palette: Vec<Option<u32>>,
    pub palette_gen: u32,
    dirty: Vec<bool>,
    full_damage: bool,
    /// Where the cursor was last drawn (viewport row, col, visible).
    drawn_cursor: Option<(usize, usize)>,
    pub bells: u32,
    /// DECOM saved by DECSC, per screen.
    saved_origin: [bool; 2],
    /// Alternate screen entered with 47/1047: the primary's saved cursor from before.
    alt_saved: Option<Cursor>,
    /// The alternate screen as `CSI ? 47 l` left it, for 47 or 1047 to come back to (lb_term
    /// `xterm::State::alt_kept`). `None`: it is blank.
    alt_kept: Option<Vec<Line>>,
    /// Rows that wrapped at the right margin (empty: none).
    margin_wrapped: Vec<bool>,
    /// Inside an insert-mode print (see `input`).
    irm_busy: bool,
    /// Lines dropped off the top of history (absolute line numbers for image placements).
    evicted: u64,
    /// Images (kitty graphics, see `gfx.rs`).
    pub gfx: crate::gfx::Gfx,
    /// Modes of functions that only the server has (see `ext.rs`).
    pub ext: crate::ext::Ext,
    /// Inside a synchronized update (DEC 2026): the client holds the drawing back.
    pub sync: bool,
    /// The OSC string the parser is about to end was cancelled (CAN, SUB): it does nothing.
    pub(crate) cancelled: bool,
}

/// Titles kept by `CSI 22 t` (lb_term `ModeState::MAX_TITLES`).
const MAX_TITLES: usize = 64;

impl Emu {
    pub fn new(cols: usize, rows: usize, max_history: usize) -> Emu {
        let (cols, rows) = (cols.clamp(1, 1000), rows.clamp(1, 500));
        Emu {
            cols,
            rows,
            primary: Screen::new(cols, rows),
            alt: Screen::new(cols, rows),
            alt_active: false,
            history: VecDeque::new(),
            max_history,
            display_offset: 0,
            top: 0,
            bottom: rows,
            tabs: Self::default_tabs(cols),
            active_charset: 0,
            saved_gl: [0; 2],
            mode: modes::DEFAULT,
            title: String::new(),
            title_stack: Vec::new(),
            cursor_shape: 0,
            palette: vec![None; 259],
            palette_gen: 0,
            dirty: vec![true; rows],
            full_damage: true,
            drawn_cursor: None,
            bells: 0,
            saved_origin: [false; 2],
            alt_saved: None,
            alt_kept: None,
            margin_wrapped: Vec::new(),
            irm_busy: false,
            evicted: 0,
            gfx: crate::gfx::Gfx::default(),
            ext: crate::ext::Ext::default(),
            sync: false,
            cancelled: false,
        }
    }

    fn default_tabs(cols: usize) -> Vec<bool> {
        (0..cols).map(|i| i % 8 == 0).collect()
    }

    pub fn cols(&self) -> usize {
        self.cols
    }
    pub fn rows(&self) -> usize {
        self.rows
    }
    pub fn history_len(&self) -> usize {
        if self.alt_active {
            0
        } else {
            self.history.len()
        }
    }
    /// Older lines were left out of the snapshot, and there is a place for them.
    pub fn lacks_older(&self) -> bool {
        self.ext.hidden & crate::ext::hidden::OLDER != 0 && self.history.len() < self.max_history
    }
    pub fn display_offset(&self) -> usize {
        self.display_offset
    }

    /// Full reset (RIS-like, also clears history): before replaying a snapshot.
    pub fn hard_reset(&mut self) {
        let (c, r, h) = (self.cols, self.rows, self.max_history);
        let mut gfx = std::mem::take(&mut self.gfx);
        gfx.reset();
        *self = Emu::new(c, r, h);
        self.gfx = gfx;
    }

    /// Absolute line of screen row 0 (primary), or 0 on the alternate screen.
    pub fn screen_top(&self) -> i64 {
        if self.alt_active {
            0
        } else {
            (self.evicted + self.history.len() as u64) as i64
        }
    }

    /// Row `row` of the active screen, wherever the view is scrolled to.
    pub fn screen_line(&self, row: usize) -> Option<&Line> {
        self.scr().lines.get(row)
    }

    /// History line `i`, oldest first.
    pub fn history_line(&self, i: usize) -> Option<&Line> {
        self.history.get(i)
    }

    /// Absolute line of the oldest history line.
    pub fn first_abs_line(&self) -> i64 {
        self.evicted as i64
    }

    pub fn alt_active(&self) -> bool {
        self.alt_active
    }

    /// Cursor in placement coordinates (line, col, alt), as lb_term's `cursor_anchor`.
    pub fn cursor_anchor(&self) -> (i64, u16, bool) {
        let c = self.scr().cursor;
        (
            self.screen_top() + c.row as i64,
            c.col as u16,
            self.alt_active,
        )
    }

    /// The cursor after a kitty placement: `rows - 1` line feeds, then `cols` right of `col`.
    pub fn move_after_image(&mut self, col: u16, cols: u16, rows: u16) {
        for _ in 1..rows.max(1) {
            self.index();
        }
        let last = self.cols.saturating_sub(1);
        let c = (usize::from(col) + usize::from(cols)).min(last);
        Handler::goto_col(self, c);
    }

    /// The cursor after a sixel image: on the line below it, in the column it started in.
    pub(crate) fn move_below_image(&mut self, col: u16, rows: u16) {
        for _ in 0..rows {
            self.index();
        }
        Handler::goto_col(self, usize::from(col));
    }

    fn scr(&self) -> &Screen {
        if self.alt_active {
            &self.alt
        } else {
            &self.primary
        }
    }
    fn scr_mut(&mut self) -> &mut Screen {
        if self.alt_active {
            &mut self.alt
        } else {
            &mut self.primary
        }
    }
    fn cur(&mut self) -> &mut Cursor {
        &mut self.scr_mut().cursor
    }
    fn has(&self, m: u32) -> bool {
        self.mode & m != 0
    }

    // ------------------------------------------------------------------ damage

    fn damage_row(&mut self, row: usize) {
        if self.display_offset != 0 {
            self.full_damage = true;
            return;
        }
        if let Some(d) = self.dirty.get_mut(row) {
            *d = true;
        }
    }
    fn damage_all(&mut self) {
        self.full_damage = true;
    }

    /// Mark rows `from..=to` of the viewport dirty (selection changes, atlas resets).
    pub fn touch(&mut self, from: usize, to: usize) {
        for r in from..=to.min(self.rows.saturating_sub(1)) {
            self.dirty[r] = true;
        }
    }
    pub fn touch_all(&mut self) {
        self.full_damage = true;
    }

    /// Viewport rows to redraw since the last call (cursor moves included).
    pub fn take_damage(&mut self) -> Vec<u16> {
        let cur = self.cursor_view();
        let now = cur.filter(|_| self.has(modes::SHOW_CURSOR));
        if now != self.drawn_cursor {
            if let Some((r, _)) = self.drawn_cursor {
                self.dirty[r.min(self.rows - 1)] = true;
            }
            if let Some((r, _)) = now {
                self.dirty[r] = true;
            }
            self.drawn_cursor = now;
        }
        let out: Vec<u16> = if self.full_damage {
            (0..self.rows as u16).collect()
        } else {
            (0..self.rows)
                .filter(|&r| self.dirty[r])
                .map(|r| r as u16)
                .collect()
        };
        self.full_damage = false;
        self.dirty.iter_mut().for_each(|d| *d = false);
        out
    }

    // ------------------------------------------------------------------ viewport

    /// The line shown at viewport row `row`.
    pub fn view_line(&self, row: usize) -> Option<&Line> {
        let off = if self.alt_active {
            0
        } else {
            self.display_offset
        };
        if row < off {
            let h = &self.history;
            h.get(h.len() - off + row)
        } else {
            self.scr().lines.get(row - off)
        }
    }

    /// Cursor position in viewport coordinates (None when scrolled out of view).
    pub fn cursor_view(&self) -> Option<(usize, usize)> {
        let c = &self.scr().cursor;
        let off = if self.alt_active {
            0
        } else {
            self.display_offset
        };
        let row = c.row + off;
        if row >= self.rows {
            return None;
        }
        let mut col = c.col.min(self.cols - 1);
        if col > 0 && self.scr().lines[c.row].cells[col].flags & flags::SPACER != 0 {
            col -= 1;
        }
        Some((row, col))
    }

    pub fn cursor_shape(&self) -> u8 {
        self.cursor_shape
    }

    pub fn scroll_view(&mut self, delta: i32) {
        let max = self.history_len();
        let next = (self.display_offset as i64 + i64::from(delta)).clamp(0, max as i64) as usize;
        if next != self.display_offset {
            self.display_offset = next;
            self.full_damage = true;
        }
    }
    pub fn scroll_to_bottom(&mut self) {
        if self.display_offset != 0 {
            self.display_offset = 0;
            self.full_damage = true;
        }
    }

    /// Text between two viewport cells (inclusive start, exclusive end column on the last row).
    /// Soft-wrapped rows are joined without a newline.
    pub fn text(&self, r0: usize, c0: usize, r1: usize, c1: usize) -> String {
        let ((r0, c0), (r1, c1)) = if (r0, c0) <= (r1, c1) {
            ((r0, c0), (r1, c1))
        } else {
            ((r1, c1), (r0, c0))
        };
        let mut out = String::new();
        for r in r0..=r1.min(self.rows - 1) {
            let Some(line) = self.view_line(r) else { break };
            let from = if r == r0 { c0 } else { 0 };
            let to = if r == r1 { c1 } else { self.cols };
            out.push_str(&line.text_range(from, to));
            if r != r1 && !line.wrapped {
                out.push('\n');
            }
        }
        out
    }

    // ------------------------------------------------------------------ resize

    pub fn resize(&mut self, cols: usize, rows: usize) {
        let (cols, rows) = (cols.clamp(1, 1000), rows.clamp(1, 500));
        if cols == self.cols && rows == self.rows {
            return;
        }
        for alt in [false, true] {
            let scr = if alt {
                &mut self.alt
            } else {
                &mut self.primary
            };
            for l in &mut scr.lines {
                l.cells.resize(cols, Cell::BLANK);
            }
            // Shrink: drop blank lines below the cursor first, then push the top into history.
            while scr.lines.len() > rows {
                let last = scr.lines.len() - 1;
                if last > scr.cursor.row && scr.lines[last].is_blank() {
                    scr.lines.pop();
                } else {
                    let l = scr.lines.remove(0);
                    if !alt {
                        self.history.push_back(l);
                    }
                    scr.cursor.row = scr.cursor.row.saturating_sub(1);
                    scr.saved.row = scr.saved.row.saturating_sub(1);
                }
            }
            // Grow: pull lines back from history (primary), else add blank lines at the bottom.
            while scr.lines.len() < rows {
                match (!alt).then(|| self.history.pop_back()).flatten() {
                    Some(mut l) => {
                        l.cells.resize(cols, Cell::BLANK);
                        scr.lines.insert(0, l);
                        scr.cursor.row += 1;
                        scr.saved.row += 1;
                    }
                    None => scr.lines.push(Line::new(cols, 0)),
                }
            }
            for c in [&mut scr.cursor, &mut scr.saved] {
                c.row = c.row.min(rows - 1);
                c.col = c.col.min(cols - 1);
                c.needs_wrap = false;
            }
        }
        for l in &mut self.history {
            l.cells.resize(cols, Cell::BLANK);
        }
        self.cols = cols;
        self.rows = rows;
        self.top = 0;
        self.bottom = rows;
        self.tabs = Self::default_tabs(cols);
        self.set_margins(None);
        if self.alt_kept.take().is_some() {
            self.ext.hidden |= crate::ext::hidden::KEPT;
        }
        self.dirty = vec![true; rows];
        self.display_offset = self.display_offset.min(self.history_len());
        self.drawn_cursor = None;
        self.full_damage = true;
    }

    // ------------------------------------------------------------------ grid ops

    fn line_mut(&mut self, row: usize) -> &mut Line {
        let r = row.min(self.rows - 1);
        &mut self.scr_mut().lines[r]
    }

    /// The line above screen row `row`, history included (alacritty's `line - 1`).
    fn prev_line_mut(&mut self, row: usize) -> Option<&mut Line> {
        if row > 0 {
            Some(self.line_mut(row - 1))
        } else if self.alt_active {
            None
        } else {
            self.history.back_mut()
        }
    }

    fn push_history(&mut self, l: Line) {
        if self.max_history == 0 {
            return;
        }
        self.history.push_back(l);
        if self.history.len() > self.max_history {
            self.history.pop_front();
            self.evicted += 1;
        } else if self.display_offset != 0 {
            self.display_offset += 1;
        }
    }

    /// Text moves up inside `origin..bottom`; blank lines appear at the bottom.
    fn scroll_up_from(&mut self, origin: usize, n: usize) {
        let n = n.min(self.bottom - self.top);
        if n == 0 || origin >= self.bottom {
            return;
        }
        let bg = self.scr().cursor.pen.bg;
        let (bottom, cols) = (self.bottom, self.cols);
        if origin == 0 && !self.alt_active {
            // Lines leaving the top go to history.
            let n = n.min(bottom);
            for i in 0..n {
                let l = std::mem::replace(&mut self.primary.lines[i], Line::new(cols, bg));
                self.push_history(l);
            }
            self.primary.lines[..bottom].rotate_left(n);
        } else {
            let n = n.min(bottom - origin);
            let lines = &mut self.scr_mut().lines;
            lines[origin..bottom].rotate_left(n);
            for l in &mut lines[bottom - n..bottom] {
                l.reset(bg);
            }
        }
        self.damage_all();
    }

    /// Text moves down inside `origin..bottom`; blank lines appear at `origin`.
    fn scroll_down_from(&mut self, origin: usize, n: usize) {
        let bottom = self.bottom;
        if origin >= bottom {
            return;
        }
        let n = n.min(self.bottom - self.top).min(bottom - origin);
        if n == 0 {
            return;
        }
        let bg = self.scr().cursor.pen.bg;
        let lines = &mut self.scr_mut().lines;
        lines[origin..bottom].rotate_right(n);
        for l in &mut lines[origin..origin + n] {
            l.reset(bg);
        }
        self.damage_all();
    }

    fn wrapline(&mut self) {
        if !self.has(modes::LINE_WRAP) {
            return;
        }
        let row = self.scr().cursor.row;
        self.line_mut(row).wrapped = true;
        if row + 1 >= self.bottom {
            self.index();
        } else {
            self.cur().row += 1;
        }
        let c = self.cur();
        c.col = 0;
        c.needs_wrap = false;
    }

    fn write_at_cursor(&mut self, ch: char, extra_flags: u16) {
        let cols = self.cols;
        let ch = {
            let c = self.scr().cursor;
            c.charsets[self.active_charset].map(ch)
        };
        let (row, col, pen) = {
            let c = &self.scr().cursor;
            (c.row, c.col.min(cols - 1), c.pen)
        };
        // Overwriting half of a wide char clears the other half.
        let f = self.scr().lines[row].cells[col].flags;
        if f & (flags::WIDE | flags::SPACER) != 0 {
            let line = self.line_mut(row);
            if f & flags::WIDE != 0 && col + 1 < cols {
                line.cells[col + 1].flags &= !flags::SPACER;
            } else if col > 0 {
                // alacritty `clear_wide`: also drops the zero-width marks.
                let left = &mut line.cells[col - 1];
                left.flags &= !(flags::WIDE | flags::EXTRA);
                left.ch = ' ';
                left.extra = 0;
            }
            if col <= 1
                && let Some(prev) = self.prev_line_mut(row)
            {
                prev.cells[cols - 1].flags &= !flags::LEADING_SPACER;
            }
        }
        let line = self.line_mut(row);
        // alacritty keeps WRAPLINE on the last cell.
        line.wrapped &= col + 1 != cols;
        line.cells[col] = Cell {
            ch,
            fg: pen.fg,
            bg: pen.bg,
            flags: pen.flags | extra_flags,
            extra: 0,
        };
        self.damage_row(row);
    }

    /// Printing ASCII is nothing but filling cells: no margins, insert mode or character set.
    pub(crate) fn plain_printing(&self) -> bool {
        !self.ext.special
            && !self.has(modes::INSERT)
            && self.scr().cursor.charsets[self.active_charset] == StandardCharset::Ascii
    }

    /// Print as much of `run` (printable ASCII) as fits into the cursor's row; see
    /// [`plain_printing`](Self::plain_printing). Returns how many chars that were: 0 when there
    /// are wide chars in the way, which [`write_at_cursor`](Self::write_at_cursor) takes apart.
    pub(crate) fn print_ascii_in_row(&mut self, run: &[u8]) -> usize {
        if self.scr().cursor.needs_wrap {
            self.wrapline();
        }
        let cols = self.cols;
        let Cursor { row, col, pen, .. } = self.scr().cursor;
        let col = col.min(cols - 1);
        let n = run.len().min(cols - col);
        let line = self.line_mut(row);
        let cells = &mut line.cells[col..col + n];
        if cells
            .iter()
            .any(|c| c.flags & (flags::WIDE | flags::SPACER) != 0)
        {
            return 0;
        }
        for (cell, b) in cells.iter_mut().zip(run) {
            *cell = Cell {
                ch: char::from(*b),
                fg: pen.fg,
                bg: pen.bg,
                flags: pen.flags,
                extra: 0,
            };
        }
        // alacritty keeps WRAPLINE on the last cell.
        line.wrapped &= col + n != cols;
        let cur = self.cur();
        cur.needs_wrap = col + n == cols;
        cur.col = (col + n).min(cols - 1);
        self.damage_row(row);
        n
    }

    /// [`print`](Self::print) for a char of [`common_width`], when that is only filling cells.
    /// False, and nothing done, when it is not.
    fn print_common(&mut self, ch: char, width: usize) -> bool {
        let Cursor {
            row,
            col,
            pen,
            needs_wrap,
            ..
        } = self.scr().cursor;
        let (end, cols) = (col + width, self.cols);
        if needs_wrap || end > cols || !self.plain_printing() {
            return false;
        }
        let line = self.line_mut(row);
        let cells = &mut line.cells[col..end];
        if cells
            .iter()
            .any(|c| c.flags & (flags::WIDE | flags::SPACER) != 0)
        {
            return false;
        }
        let cell = Cell {
            ch,
            fg: pen.fg,
            bg: pen.bg,
            flags: pen.flags,
            extra: 0,
        };
        cells[0] = cell;
        if let Some(second) = cells.get_mut(1) {
            *second = Cell {
                ch: ' ',
                flags: pen.flags | flags::SPACER,
                ..cell
            };
            cells[0].flags |= flags::WIDE;
        }
        // alacritty keeps WRAPLINE on the last cell.
        line.wrapped &= end != cols;
        let cur = self.cur();
        cur.needs_wrap = end == cols;
        cur.col = end.min(cols - 1);
        self.damage_row(row);
        true
    }

    fn goto_abs(&mut self, row: i64, col: usize) {
        let (off, max) = if self.has(modes::ORIGIN) {
            (self.top as i64, self.bottom as i64 - 1)
        } else {
            (0, self.rows as i64 - 1)
        };
        let r = (row + off).min(max).max(0) as usize;
        let cols = self.cols;
        let c = self.cur();
        c.row = r;
        c.col = col.min(cols - 1);
        c.needs_wrap = false;
    }

    fn reset_cells(&mut self, row: usize, from: usize, to: usize) {
        let bg = self.scr().cursor.pen.bg;
        let line = self.line_mut(row);
        let to = to.min(line.cells.len());
        if to == line.cells.len() && from < to {
            line.wrapped = false; // alacritty keeps WRAPLINE on the last cell
        }
        for c in &mut line.cells[from.min(to)..to] {
            *c = Cell::blank(bg);
        }
        self.damage_row(row);
    }

    fn swap_alt(&mut self) {
        self.ext.needs(&mut self.gfx, crate::ext::hidden::SWAP);
        self.margin_wrapped = Vec::new();
        if !self.alt_active {
            self.alt.cursor = self.primary.cursor;
            self.primary.saved = self.primary.cursor;
            let (cols, bg) = (self.cols, self.alt.cursor.pen.bg);
            for l in &mut self.alt.lines {
                *l = Line::new(cols, bg);
            }
        }
        self.alt_active = !self.alt_active;
        self.mode ^= modes::ALT_SCREEN;
        self.display_offset = 0;
        self.damage_all();
    }

    /// IND: a line feed whatever LNM says.
    fn index(&mut self) {
        if self.ext.margins.is_some() {
            return self.margin_index();
        }
        let row = self.scr().cursor.row;
        let next = row + 1;
        if next == self.bottom {
            self.scroll_up_from(self.top, 1);
        } else if next < self.rows {
            self.cur().row += 1;
        }
    }

    /// `c` through the national set in GL.
    fn translate(&self, c: char) -> char {
        if self.ext.translate {
            self.ext.national(self.active_charset).map(c)
        } else {
            c
        }
    }

    /// SCS with a national set.
    pub(crate) fn designate(&mut self, slot: usize, set: National) {
        self.cur().charsets[slot] = StandardCharset::Ascii;
        self.ext.sets[slot] = set;
        self.ext.update();
    }

    /// LS2 and LS3.
    pub(crate) fn locking_shift(&mut self, slot: usize) {
        self.active_charset = slot;
    }

    /// DECSTR (lb_term `xterm::soft_reset`).
    pub(crate) fn soft_reset(&mut self) {
        self.mode |= modes::SHOW_CURSOR | modes::LINE_WRAP;
        self.mode &= !(modes::INSERT | modes::ORIGIN | modes::APP_CURSOR | modes::APP_KEYPAD);
        (self.top, self.bottom) = (0, self.rows);
        self.ext.soft_reset();
        self.set_margins(None);
        let i = usize::from(self.alt_active);
        self.active_charset = 0;
        self.saved_gl = [0; 2];
        self.saved_origin[i] = false;
        self.ext.saved_sets[i] = Default::default();
        let s = self.scr_mut();
        s.cursor.charsets = Default::default();
        s.cursor.pen = Cursor::default().pen;
        s.saved = Cursor::default();
        self.damage_row(self.scr().cursor.row);
    }

    /// A private mode by its number, and whether it is on. `None` for the ones XTSAVE does not
    /// know, and for those that mean nothing here.
    fn private_mode(&self, mode: u16) -> Option<(PrivateMode, bool)> {
        use NamedPrivateMode as P;
        let (name, bit) = match mode {
            1 => (P::CursorKeys, modes::APP_CURSOR),
            6 => (P::Origin, modes::ORIGIN),
            7 => (P::LineWrap, modes::LINE_WRAP),
            25 => (P::ShowCursor, modes::SHOW_CURSOR),
            1000 => (P::ReportMouseClicks, modes::MOUSE_CLICK),
            1002 => (P::ReportCellMouseMotion, modes::MOUSE_DRAG),
            1003 => (P::ReportAllMouseMotion, modes::MOUSE_MOTION),
            1004 => (P::ReportFocusInOut, modes::FOCUS),
            1005 => (P::Utf8Mouse, modes::UTF8_MOUSE),
            1006 => (P::SgrMouse, modes::SGR_MOUSE),
            1007 => (P::AlternateScroll, modes::ALTERNATE_SCROLL),
            1049 => (P::SwapScreenAndSetRestoreCursor, modes::ALT_SCREEN),
            2004 => (P::BracketedPaste, modes::BRACKETED_PASTE),
            _ => {
                let on = match mode {
                    42 => self.ext.nrc,
                    45 => self.ext.rev_wrap,
                    47 | 1047 => self.alt_active,
                    69 => self.ext.lrmm,
                    80 => self.gfx.sixel_display,
                    1016 => self.has(modes::SGR_PIXELS),
                    1045 => self.ext.rev_wrap_ext,
                    _ => return None,
                };
                return Some((PrivateMode::Unknown(mode), on));
            }
        };
        Some((PrivateMode::Named(name), self.has(bit)))
    }

    /// XTSAVE of one mode. For 1048 that is DECSC, as in xterm.
    pub(crate) fn save_mode(&mut self, mode: u16) {
        if mode == 1048 {
            self.save_cursor_position();
        } else if let Some((_, on)) = self.private_mode(mode) {
            let saved = &mut self.ext.saved_modes;
            match saved.iter_mut().find(|(m, _)| *m == mode) {
                Some(s) => s.1 = on,
                None => saved.push((mode, on)),
            }
        }
    }

    /// XTRESTORE of one mode. One that was never saved, or has the saved value, is left alone;
    /// DECOM and DECLRMM come back without moving the cursor.
    pub(crate) fn restore_mode(&mut self, mode: u16) {
        if mode == 1048 {
            return self.restore_cursor_position();
        }
        let Some((name, now)) = self.private_mode(mode) else {
            return;
        };
        let Some(&(_, on)) = self.ext.saved_modes.iter().find(|(m, _)| *m == mode) else {
            return self.ext.needs(&mut self.gfx, crate::ext::hidden::MODES);
        };
        if now == on {
            return;
        }
        let at = matches!(mode, 6 | 69).then(|| self.scr().cursor);
        if on {
            self.set_private_mode(name);
        } else {
            self.unset_private_mode(name);
        }
        if let Some(at) = at {
            let c = self.cur();
            (c.row, c.col, c.needs_wrap) = (at.row, at.col, at.needs_wrap);
            self.fix_pending_wrap();
        }
    }
}

impl Handler for Emu {
    fn set_title(&mut self, t: Option<String>) {
        if !self.cancelled {
            self.title = t.unwrap_or_default();
        }
    }

    fn set_cursor_style(&mut self, s: Option<CursorStyle>) {
        self.cursor_shape = s.map_or(0, |s| shape_code(s.shape));
        self.damage_row(self.scr().cursor.row);
    }

    fn set_cursor_shape(&mut self, shape: CursorShape) {
        if !self.cancelled {
            self.cursor_shape = shape_code(shape);
        }
    }

    fn input(&mut self, c: char) {
        if !self.ext.special {
            return self.input_as_is(c);
        }
        // SS2 and SS3: this char only.
        let shift = self.ext.single_shift.take();
        let gl = self.active_charset;
        if let Some(slot) = shift {
            self.active_charset = slot;
            self.ext.update();
        }
        let c = self.translate(c);
        if self.ext.margins.is_some() {
            self.margin_input(c);
        } else {
            self.input_as_is(c);
        }
        if shift.is_some() {
            self.active_charset = gl;
        }
    }

    fn decaln(&mut self) {
        for row in 0..self.rows {
            let line = self.line_mut(row);
            line.cells.fill(Cell {
                ch: 'E',
                ..Cell::BLANK
            });
            line.extra.clear();
            line.wrapped = false;
        }
        self.damage_all();
        self.set_margins(None);
        // DEC STD 070 (lb_term): DECALN also resets the margins and homes the cursor.
        self.set_scrolling_region(1, None);
    }

    fn goto(&mut self, line: i32, col: usize) {
        let col = self.origin_col(col);
        self.goto_abs(i64::from(line), col);
    }

    fn goto_line(&mut self, line: i32) {
        let mut col = self.scr().cursor.col;
        // In DECOM the cursor comes back between the margins.
        if let Some((l, r)) = self.ext.margins
            && self.has(modes::ORIGIN)
        {
            col = col.clamp(l, r);
        }
        self.goto_abs(i64::from(line), col);
    }

    fn goto_col(&mut self, col: usize) {
        // xterm: column only (alacritty re-applied the DECOM row offset).
        let col = self.origin_col(col);
        let c = self.cur();
        c.col = col;
        c.needs_wrap = false;
    }

    fn insert_blank(&mut self, count: usize) {
        if self.ext.margins.is_some() {
            return self.shift_chars(count, true);
        }
        let cols = self.cols;
        let c0 = self.scr().cursor.col;
        self.split_at(c0);
        // The cells from `cols - n` fall off the row.
        if count.max(1) < cols.saturating_sub(c0) {
            self.split_at(cols - count.max(1));
        }
        let cur = self.scr().cursor;
        let col = cur.col.min(cols - 1);
        let count = count.min(cols - col);
        let bg = cur.pen.bg;
        let line = self.line_mut(cur.row);
        line.cells[col..].rotate_right(count);
        if count > 0 {
            line.wrapped = false; // alacritty's WRAPLINE cell falls into the blanked range
        }
        for c in &mut line.cells[col..col + count] {
            *c = Cell::blank(bg);
        }
        line.wrap_moved_back();
        self.damage_row(cur.row);
        self.repair_wide();
    }

    fn move_up(&mut self, n: usize) {
        self.vertical(true, n, false);
    }

    fn move_down(&mut self, n: usize) {
        // VPR is not held back by the bottom margin, except in DECOM.
        if self.ext.vpr && !self.has(modes::ORIGIN) {
            let last = self.rows - 1;
            let c = self.cur();
            c.row = c.row.saturating_add(n.max(1)).min(last);
            c.needs_wrap = false;
            return;
        }
        self.vertical(false, n, false);
    }

    fn move_forward(&mut self, n: usize) {
        if self.ext.margins.is_some() {
            return if self.ext.hpr {
                self.column_relative(n)
            } else {
                self.margin_forward(n)
            };
        }
        let cols = self.cols;
        let c = self.cur();
        c.col = (c.col + n).min(cols - 1);
        c.needs_wrap = false;
    }

    fn move_backward(&mut self, n: usize) {
        if self.moves_back_specially() {
            return self.margin_backward(n);
        }
        let c = self.cur();
        c.col = c.col.saturating_sub(n);
        c.needs_wrap = false;
    }

    fn move_down_and_cr(&mut self, n: usize) {
        self.vertical(false, n, true);
    }

    fn move_up_and_cr(&mut self, n: usize) {
        self.vertical(true, n, true);
    }

    fn put_tab(&mut self, mut count: u16) {
        // xterm: with a pending wrap the cursor stays put (alacritty broke the line).
        if self.scr().cursor.needs_wrap {
            return;
        }
        let (cols, from) = (self.cols, self.scr().cursor.col);
        while self.scr().cursor.col < cols && count != 0 {
            count -= 1;
            let c = self.scr().cursor;
            let ch = c.charsets[self.active_charset].map('\t');
            let cell = &mut self.line_mut(c.row).cells[c.col];
            if cell.ch == ' ' {
                cell.ch = ch;
            }
            loop {
                let cur = self.cur();
                if cur.col + 1 == cols {
                    break;
                }
                cur.col += 1;
                let col = cur.col;
                if self.tabs[col] {
                    break;
                }
            }
        }
        self.stop_tab(from);
    }

    fn backspace(&mut self) {
        if self.moves_back_specially() {
            return self.margin_backward(1);
        }
        let c = self.cur();
        if c.col > 0 {
            c.col -= 1;
            c.needs_wrap = false;
        }
    }

    fn carriage_return(&mut self) {
        let col = self.return_col();
        let c = self.cur();
        c.col = col;
        c.needs_wrap = false;
    }

    /// LF, VT and FF, which LNM makes return to the first column, and IND, which it does not
    /// touch: `vte` calls this for both.
    fn linefeed(&mut self) {
        self.index();
        if self.has(modes::LNM) && !self.ext.ind {
            self.carriage_return();
        }
    }

    fn bell(&mut self) {
        self.bells = self.bells.wrapping_add(1);
    }

    fn set_horizontal_tabstop(&mut self) {
        let col = self.scr().cursor.col.min(self.cols - 1);
        self.tabs[col] = true;
    }

    fn scroll_up(&mut self, n: usize) {
        if self.ext.margins.is_some() {
            return self.margin_scroll(n, true);
        }
        self.scroll_up_from(self.top, n);
    }

    fn scroll_down(&mut self, n: usize) {
        if self.ext.margins.is_some() {
            return self.margin_scroll(n, false);
        }
        self.scroll_down_from(self.top, n);
    }

    fn insert_blank_lines(&mut self, n: usize) {
        if self.ext.margins.is_some() {
            return self.margin_lines(n, true);
        }
        let row = self.scr().cursor.row;
        if (self.top..self.bottom).contains(&row) {
            self.scroll_down_from(row, n);
        }
        self.home_column_in_region();
    }

    fn delete_lines(&mut self, n: usize) {
        if self.ext.margins.is_some() {
            return self.margin_lines(n, false);
        }
        let row = self.scr().cursor.row;
        let n = n.min(self.rows - row);
        if n > 0 && (self.top..self.bottom).contains(&row) {
            self.scroll_up_from(row, n);
        }
        self.home_column_in_region();
    }

    fn erase_chars(&mut self, count: usize) {
        if self.ext.iso {
            return self.erase_unprotected(count);
        }
        let c = self.scr().cursor;
        self.split_at(c.col);
        self.split_at(c.col.saturating_add(count.max(1)));
        let start = c.col.min(self.cols - 1);
        self.reset_cells(c.row, start, start + count);
        self.repair_wide();
    }

    fn delete_chars(&mut self, count: usize) {
        if self.ext.margins.is_some() {
            return self.shift_chars(count, false);
        }
        let cols = self.cols;
        let c = self.scr().cursor;
        // xterm: at most the cells right of the cursor (lb_term `xterm::delete_chars`).
        let count = count.max(1).min(cols - c.col.min(cols - 1));
        self.split_at(c.col);
        self.split_at(c.col + count);
        let start = c.col.min(cols - 1);
        let end = (start + count).min(cols - 1);
        let num = cols - end;
        let bg = c.pen.bg;
        let line = self.line_mut(c.row);
        for off in 0..num {
            line.cells.swap(start + off, end + off);
        }
        // The last cell (alacritty's WRAPLINE carrier) moves left or is blanked below.
        if line.wrapped && end > start && cols - 1 - (end - start) < cols - count {
            line.cells[cols - 1 - (end - start)].flags |= flags::STRAY_WRAP;
        }
        line.wrapped = false;
        for cell in &mut line.cells[cols - count..] {
            *cell = Cell::blank(bg);
        }
        self.damage_row(c.row);
        self.repair_wide();
    }

    fn move_backward_tabs(&mut self, count: u16) {
        // xterm (lb_term `xterm::backward_tabs`): drop a pending wrap; no stop left → column 1.
        self.cur().needs_wrap = false;
        for _ in 0..count {
            let col = self.scr().cursor.col;
            if col == 0 {
                break;
            }
            let mut to = col;
            for i in (0..col).rev() {
                if self.tabs[i] {
                    to = i;
                    break;
                }
            }
            self.cur().col = to;
        }
        let col = self.scr().cursor.col;
        if col > 0 && !self.tabs.get(col).copied().unwrap_or(false) {
            self.cur().col = 0;
        }
    }

    fn move_forward_tabs(&mut self, count: u16) {
        let (cols, from) = (self.cols, self.scr().cursor.col);
        for _ in 0..count {
            let mut col = self.scr().cursor.col;
            if col == cols - 1 {
                break;
            }
            // The next tab stop, else the last column.
            col = (col + 1..cols).find(|&i| self.tabs[i]).unwrap_or(cols - 1);
            self.cur().col = col;
        }
        self.stop_tab(from);
    }

    fn save_cursor_position(&mut self) {
        if self.ext.slrm {
            return;
        }
        let i = usize::from(self.alt_active);
        self.saved_origin[i] = self.has(modes::ORIGIN);
        self.saved_gl[i] = self.active_charset;
        self.ext.saved_sets[i] = self.ext.sets;
        let s = self.scr_mut();
        s.saved = s.cursor;
    }

    fn restore_cursor_position(&mut self) {
        self.ext.needs(&mut self.gfx, crate::ext::hidden::SAVED);
        // xterm: DECRC restores DECOM too (setting it homes the cursor), then the cursor.
        let want = self.saved_origin[usize::from(self.alt_active)];
        self.set_origin(want);
        let s = self.scr_mut();
        s.cursor = s.saved;
        let (rows, cols) = (self.rows, self.cols);
        let c = self.cur();
        c.row = c.row.min(rows - 1);
        c.col = c.col.min(cols - 1);
        let i = usize::from(self.alt_active);
        self.active_charset = self.saved_gl[i];
        self.ext.sets = self.ext.saved_sets[i];
        self.ext.update();
        self.fix_pending_wrap();
    }

    fn clear_line(&mut self, mode: LineClearMode) {
        if self.ext.iso {
            return self.erase_line(&mode);
        }
        // xterm (lb_term `xterm::clear_line`): EL drops a pending wrap first, so EL 0 then
        // erases the last column too; partial erases repair split wide chars.
        self.cur().needs_wrap = false;
        let c = self.scr().cursor;
        let col = c.col.min(self.cols - 1);
        if !matches!(mode, LineClearMode::Left) {
            self.forget_wrapped(c.row..c.row + 1);
        }
        match mode {
            LineClearMode::Right => self.split_at(c.col),
            LineClearMode::Left => self.split_at(c.col + 1),
            LineClearMode::All => {}
        }
        match mode {
            LineClearMode::Right => self.reset_cells(c.row, col, self.cols),
            LineClearMode::Left => self.reset_cells(c.row, 0, col + 1),
            LineClearMode::All => self.reset_cells(c.row, 0, self.cols),
        }
        if !matches!(mode, LineClearMode::All) {
            self.repair_wide();
        }
    }

    fn set_color(&mut self, index: usize, color: Rgb) {
        if self.cancelled {
            return;
        }
        if let Some(slot) = self.palette.get_mut(index) {
            *slot =
                Some((u32::from(color.r) << 16) | (u32::from(color.g) << 8) | u32::from(color.b));
            self.palette_gen = self.palette_gen.wrapping_add(1);
            self.damage_all();
        }
    }

    fn reset_color(&mut self, index: usize) {
        if self.cancelled {
            return;
        }
        if let Some(slot) = self.palette.get_mut(index) {
            *slot = None;
            self.palette_gen = self.palette_gen.wrapping_add(1);
            self.damage_all();
        }
    }

    fn clear_screen(&mut self, mode: ClearMode) {
        // Before the images go: neither depends on the other.
        let guarded = self.ext.iso && !matches!(mode, ClearMode::Saved) && self.any_protected();
        if matches!(mode, ClearMode::All) && !self.gfx.placements.is_empty() {
            // ED 2 clears the images on the screen first (lb_term `graphics::on_clear_screen`).
            let (top, rows, alt) = (self.screen_top(), self.rows as i64, self.alt_active);
            self.gfx.clear_screen(top, rows, alt);
        }
        if guarded {
            return self.erase_display(mode);
        }
        let c = self.scr().cursor;
        match mode {
            ClearMode::Above => self.forget_wrapped(0..c.row),
            ClearMode::Below => self.forget_wrapped(c.row..self.rows),
            ClearMode::All => self.forget_wrapped(0..self.rows),
            ClearMode::Saved => {}
        }
        match mode {
            ClearMode::Above => self.split_at(c.col + 1),
            ClearMode::Below => self.split_at(c.col),
            _ => {}
        }
        let bg = c.pen.bg;
        match mode {
            ClearMode::Above => {
                // Every row above (lb_term `xterm::clear_above_fix`), then the cursor row.
                for r in 0..c.row {
                    self.line_mut(r).reset(bg);
                }
                self.reset_cells(c.row, 0, c.col + 1);
                self.repair_wide();
            }
            ClearMode::Below => {
                self.reset_cells(c.row, c.col.min(self.cols - 1), self.cols);
                for r in c.row + 1..self.rows {
                    self.line_mut(r).reset(bg);
                }
                // ED 0 starting on a spacer must not leave half a wide char.
                self.repair_wide();
            }
            ClearMode::All => {
                if self.alt_active {
                    for r in 0..self.rows {
                        self.line_mut(r).reset(bg);
                    }
                } else {
                    // Like alacritty: scroll the used part of the screen into history.
                    let used = self.used_lines();
                    let (top, bottom) = (self.top, self.bottom);
                    self.top = 0;
                    self.bottom = self.rows;
                    self.scroll_up_from(0, used);
                    self.top = top;
                    self.bottom = bottom;
                    for r in 0..self.rows {
                        self.line_mut(r).reset(bg);
                    }
                }
            }
            ClearMode::Saved => {
                if !self.alt_active {
                    self.evicted += self.history.len() as u64;
                    self.history.clear();
                    self.display_offset = 0;
                    self.ext.hidden &= !crate::ext::hidden::OLDER;
                }
            }
        }
        self.damage_all();
    }

    fn clear_tabs(&mut self, mode: TabulationClearMode) {
        match mode {
            TabulationClearMode::Current => {
                let col = self.scr().cursor.col.min(self.cols - 1);
                self.tabs[col] = false;
            }
            TabulationClearMode::All => self.tabs.iter_mut().for_each(|t| *t = false),
        }
    }

    fn set_tabs(&mut self, interval: u16) {
        // DECST8C only (lb_term `xterm::set_tabs`).
        if interval == 8 {
            self.tabs = Self::default_tabs(self.cols);
        }
    }

    fn reset_state(&mut self) {
        let (c, r, h) = (self.cols, self.rows, self.max_history);
        let mut fresh = Emu::new(c, r, h);
        // RIS keeps nothing; alacritty clears history too.
        fresh.palette_gen = self.palette_gen.wrapping_add(1);
        fresh.gfx = std::mem::take(&mut self.gfx);
        fresh.gfx.reset();
        fresh.evicted = self.evicted + self.history.len() as u64;
        *self = fresh;
    }

    fn reverse_index(&mut self) {
        if self.ext.margins.is_some() {
            return self.margin_reverse_index();
        }
        let row = self.scr().cursor.row;
        if row == self.top {
            self.scroll_down_from(self.top, 1);
        } else {
            self.cur().row = row.saturating_sub(1);
        }
    }

    fn terminal_attribute(&mut self, attr: Attr) {
        use flags::*;
        let p = &mut self.cur().pen;
        match attr {
            // The pen keeps its protection: only DECSCA, SPA and EPA change that.
            Attr::Foreground(c) => p.fg = encode_color(c) | p.fg & PROTECTED,
            Attr::Background(c) => p.bg = encode_color(c),
            Attr::Reset => {
                p.fg &= PROTECTED;
                p.bg = 0;
                p.flags = 0;
            }
            Attr::Reverse => p.flags |= INVERSE,
            Attr::CancelReverse => p.flags &= !INVERSE,
            Attr::Bold => p.flags |= BOLD,
            // vte maps SGR 21 to CancelBold; xterm and lb_term make it double underline.
            Attr::CancelBold => p.flags = (p.flags & !ALL_UNDERLINES) | DOUBLE_UNDERLINE,
            Attr::Dim => p.flags |= DIM,
            Attr::CancelBoldDim => p.flags &= !(BOLD | DIM),
            Attr::Italic => p.flags |= ITALIC,
            Attr::CancelItalic => p.flags &= !ITALIC,
            Attr::Underline => p.flags = (p.flags & !ALL_UNDERLINES) | UNDERLINE,
            Attr::DoubleUnderline => p.flags = (p.flags & !ALL_UNDERLINES) | DOUBLE_UNDERLINE,
            Attr::Undercurl => p.flags = (p.flags & !ALL_UNDERLINES) | UNDERCURL,
            Attr::DottedUnderline => p.flags = (p.flags & !ALL_UNDERLINES) | DOTTED_UNDERLINE,
            Attr::DashedUnderline => p.flags = (p.flags & !ALL_UNDERLINES) | DASHED_UNDERLINE,
            Attr::CancelUnderline => p.flags &= !ALL_UNDERLINES,
            Attr::Hidden => p.flags |= HIDDEN,
            Attr::CancelHidden => p.flags &= !HIDDEN,
            Attr::Strike => p.flags |= STRIKE,
            Attr::CancelStrike => p.flags &= !STRIKE,
            _ => {}
        }
    }

    fn set_mode(&mut self, mode: Mode) {
        match mode {
            Mode::Named(NamedMode::Insert) => self.mode |= modes::INSERT,
            Mode::Named(NamedMode::LineFeedNewLine) => self.mode |= modes::LNM,
            _ => {}
        }
    }

    fn unset_mode(&mut self, mode: Mode) {
        match mode {
            Mode::Named(NamedMode::Insert) => self.mode &= !modes::INSERT,
            Mode::Named(NamedMode::LineFeedNewLine) => self.mode &= !modes::LNM,
            _ => {}
        }
    }

    fn set_private_mode(&mut self, mode: PrivateMode) {
        if self.xterm_private_mode(mode, true) {
            return;
        }
        let PrivateMode::Named(m) = mode else { return };
        use NamedPrivateMode as P;
        match m {
            P::SwapScreenAndSetRestoreCursor => {
                if !self.alt_active {
                    self.swap_alt();
                }
            }
            P::ShowCursor => self.mode |= modes::SHOW_CURSOR,
            P::CursorKeys => self.mode |= modes::APP_CURSOR,
            P::ReportMouseClicks => {
                self.mode = (self.mode & !modes::MOUSE_ANY) | modes::MOUSE_CLICK;
            }
            P::ReportCellMouseMotion => {
                self.mode = (self.mode & !modes::MOUSE_ANY) | modes::MOUSE_DRAG;
            }
            P::ReportAllMouseMotion => {
                self.mode = (self.mode & !modes::MOUSE_ANY) | modes::MOUSE_MOTION;
            }
            P::ReportFocusInOut => self.mode |= modes::FOCUS,
            P::BracketedPaste => self.mode |= modes::BRACKETED_PASTE,
            P::SgrMouse => self.mode = (self.mode & !modes::UTF8_MOUSE) | modes::SGR_MOUSE,
            P::Utf8Mouse => self.mode = (self.mode & !modes::SGR_MOUSE) | modes::UTF8_MOUSE,
            P::AlternateScroll => self.mode |= modes::ALTERNATE_SCROLL,
            P::LineWrap => self.mode |= modes::LINE_WRAP,
            P::Origin => {
                self.mode |= modes::ORIGIN;
                self.goto(0, 0);
            }
            P::ColumnMode => self.deccolm(),
            P::SyncUpdate => self.sync = true,
            _ => {}
        }
    }

    fn unset_private_mode(&mut self, mode: PrivateMode) {
        if self.xterm_private_mode(mode, false) {
            return;
        }
        let PrivateMode::Named(m) = mode else { return };
        use NamedPrivateMode as P;
        match m {
            P::SwapScreenAndSetRestoreCursor => {
                if self.alt_active {
                    self.swap_alt();
                }
            }
            P::ShowCursor => self.mode &= !modes::SHOW_CURSOR,
            P::CursorKeys => self.mode &= !modes::APP_CURSOR,
            P::ReportMouseClicks => self.mode &= !modes::MOUSE_CLICK,
            P::ReportCellMouseMotion => self.mode &= !modes::MOUSE_DRAG,
            P::ReportAllMouseMotion => self.mode &= !modes::MOUSE_MOTION,
            P::ReportFocusInOut => self.mode &= !modes::FOCUS,
            P::BracketedPaste => self.mode &= !modes::BRACKETED_PASTE,
            P::SgrMouse => self.mode &= !modes::SGR_MOUSE,
            P::Utf8Mouse => self.mode &= !modes::UTF8_MOUSE,
            P::AlternateScroll => self.mode &= !modes::ALTERNATE_SCROLL,
            P::LineWrap => {
                // DECAWM reset also drops a pending wrap (DEC STD 070).
                self.mode &= !modes::LINE_WRAP;
                self.cur().needs_wrap = false;
            }
            P::Origin => {
                // DECOM reset homes the cursor, as set does.
                self.mode &= !modes::ORIGIN;
                let c = self.cur();
                c.row = 0;
                c.col = 0;
                c.needs_wrap = false;
            }
            P::ColumnMode => self.deccolm(),
            P::SyncUpdate => self.sync = false,
            _ => {}
        }
    }

    fn set_scrolling_region(&mut self, top: usize, bottom: Option<usize>) {
        let bottom = bottom.unwrap_or(self.rows);
        if top >= bottom {
            return;
        }
        self.top = (top.max(1) - 1).min(self.rows);
        self.bottom = bottom.min(self.rows);
        self.goto(0, 0);
    }

    fn set_keypad_application_mode(&mut self) {
        self.mode |= modes::APP_KEYPAD;
    }

    fn unset_keypad_application_mode(&mut self) {
        self.mode &= !modes::APP_KEYPAD;
    }

    fn configure_charset(&mut self, index: CharsetIndex, charset: StandardCharset) {
        self.designate(index as usize, National::None);
        self.cur().charsets[index as usize] = charset;
    }

    fn set_active_charset(&mut self, index: CharsetIndex) {
        self.active_charset = index as usize;
    }

    fn push_title(&mut self) {
        if self.ext.icon_title {
            return;
        }
        if self.title_stack.len() >= MAX_TITLES {
            self.title_stack.remove(0);
        }
        self.title_stack.push(self.title.clone());
    }

    fn pop_title(&mut self) {
        if self.ext.icon_title {
            return;
        }
        if let Some(t) = self.title_stack.pop() {
            self.title = t;
        }
    }
}

impl Emu {
    /// Print a char that needs no translation, with no margins set.
    fn input_as_is(&mut self, c: char) {
        if self.has(modes::INSERT) && !self.irm_busy {
            // lb_term `xterm::insert_input`: print, then repair wide chars the shift split.
            if !self.scr().cursor.needs_wrap {
                self.split_at(self.scr().cursor.col);
            }
            self.irm_busy = true;
            self.input_as_is(c);
            self.irm_busy = false;
            self.repair_wide();
            return;
        }
        // ASCII never joins a cluster (`emoji::join_rule`).
        if matches!(c, ' '..='~') {
            return self.print(c, 1);
        }
        // Nor do these, and their width needs no table.
        if let Some(width) = common_width(c) {
            if !self.print_common(c, width) {
                self.print(c, width);
            }
            return;
        }
        if self.join(c, None) {
            return;
        }
        match c.width() {
            None => {}
            Some(0) => self.zero_width(c),
            Some(width) => self.print(c, width),
        }
    }

    /// A zero-width char goes to the cell before the cursor.
    fn zero_width(&mut self, c: char) {
        let cur = self.scr().cursor;
        let mut col = cur.col.min(self.cols - 1);
        if !cur.needs_wrap {
            col = col.saturating_sub(1);
        }
        if self.scr().lines[cur.row].cells[col].flags & flags::SPACER != 0 {
            col = col.saturating_sub(1);
        }
        self.push_zerowidth(cur.row, col, c);
        self.damage_row(cur.row);
    }

    /// Print a char of width 1 or 2 at the cursor, over the whole width of the screen.
    fn print(&mut self, c: char, width: usize) {
        let cols = self.cols;
        let pending = self.scr().cursor.needs_wrap;
        if pending {
            self.wrapline();
        }
        if self.has(modes::INSERT) {
            let cur = self.scr().cursor;
            if cur.col + width < cols {
                // alacritty's swap loop, verbatim (with width 2 it is not a plain rotation).
                let line = self.line_mut(cur.row);
                for i in (cur.col..cols - width).rev() {
                    line.cells.swap(i + width, i);
                }
                line.wrapped = false; // the WRAPLINE cell ends under the cursor
                line.wrap_moved_back();
            }
        }
        if width == 1 {
            self.write_at_cursor(c, 0);
        } else {
            let mut left = None;
            if self.scr().cursor.col + 1 >= cols {
                if self.has(modes::LINE_WRAP) {
                    let row = self.scr().cursor.row;
                    self.write_at_cursor(' ', flags::LEADING_SPACER);
                    self.wrapline();
                    left = (!pending && self.scr().cursor.row == row + 1).then_some(row);
                } else {
                    self.cur().needs_wrap = true;
                    return;
                }
            }
            self.write_at_cursor(c, flags::WIDE);
            self.cur().col += 1;
            self.write_at_cursor(' ', flags::SPACER);
            // lb_term's `keep_spacer`: going over another wide character has taken the mark away.
            if let Some(row) = left {
                self.line_mut(row).cells[cols - 1].flags |= flags::LEADING_SPACER;
            }
        }
        let cur = self.cur();
        if cur.col + 1 < cols {
            cur.col += 1;
        } else {
            cur.needs_wrap = true;
        }
    }

    /// lb_term `xterm::repair_wide`, on the cursor row.
    fn repair_wide(&mut self) {
        self.repair_row(self.scr().cursor.row);
    }

    /// Blank a wide char without its spacer and a spacer without its wide char.
    fn repair_row(&mut self, row: usize) {
        let bg = self.scr().cursor.pen.bg;
        let cols = self.cols;
        let line = self.line_mut(row);
        let mut prev_wide = false;
        for i in 0..cols {
            let f = line.cells[i].flags;
            let wide = f & flags::WIDE != 0;
            if f & flags::SPACER != 0 && !prev_wide {
                line.cells[i] = Cell::blank(bg);
                line.wrapped &= i + 1 != cols;
            }
            if wide {
                let ok = i + 1 < cols && line.cells[i + 1].flags & flags::SPACER != 0;
                if !ok {
                    line.cells[i] = Cell::blank(bg);
                    line.wrapped &= i + 1 != cols;
                }
                prev_wide = ok;
            } else {
                prev_wide = false;
            }
        }
        self.damage_row(row);
    }

    /// How many rows ED 2 moves into the scrollback: up to the last one with content, none of a
    /// blank screen (lb_term `Counting::used_rows`).
    fn used_lines(&self) -> usize {
        let cols = self.cols;
        for i in (0..self.rows * cols).rev() {
            let line = &self.primary.lines[i / cols];
            // alacritty keeps WRAPLINE on the row's last cell.
            let wrap = i % cols == cols - 1 && line.wrapped;
            if wrap || !line.cells[i % cols].is_empty() {
                return i / cols + 1;
            }
        }
        0
    }

    /// lb_term `xterm::split_at`: an edit boundary at column `x` that falls on a wide char's
    /// spacer would cut the glyph in half: blank both halves first.
    fn split_at(&mut self, x: usize) {
        self.split_row(self.scr().cursor.row, x);
    }

    /// The same for screen row `row`.
    fn split_row(&mut self, row: usize, x: usize) {
        let cols = self.cols;
        if x == 0 || x >= cols {
            return;
        }
        let bg = self.scr().cursor.pen.bg;
        let line = self.line_mut(row);
        if line.cells[x].flags & flags::SPACER != 0 && line.cells[x - 1].flags & flags::WIDE != 0 {
            line.cells[x - 1] = Cell::blank(bg);
            line.cells[x] = Cell::blank(bg);
            line.wrapped &= x + 1 != cols;
        }
    }

    /// IL/DL leave the cursor at the left margin when the cursor is in the region.
    fn home_column_in_region(&mut self) {
        let row = self.scr().cursor.row;
        if (self.top..self.bottom).contains(&row) {
            let c = self.cur();
            c.col = 0;
            c.needs_wrap = false;
        }
    }

    /// CUU/CUD/CNL/CPL as xterm (lb_term `xterm::vertical`): stop at the scroll margins when
    /// inside them, at the screen edge otherwise; no DECOM offset.
    fn vertical(&mut self, up: bool, n: usize, cr: bool) {
        let (top, bottom, rows) = (self.top, self.bottom, self.rows);
        let col = self.return_col();
        let c = self.cur();
        let cur = c.row;
        let n = n.max(1);
        c.row = if up {
            let lo = if cur >= top { top } else { 0 };
            cur.saturating_sub(n).max(lo)
        } else {
            let hi = if cur < bottom {
                bottom.saturating_sub(1)
            } else {
                rows - 1
            };
            cur.saturating_add(n).min(hi)
        };
        if cr {
            c.col = col;
        }
        c.needs_wrap = false;
    }

    /// A 0-based column as sent: in DECOM it counts from the left margin and ends at the right.
    fn origin_col(&self, col: usize) -> usize {
        match self.ext.margins {
            Some((l, r)) if self.has(modes::ORIGIN) => l.saturating_add(col).min(r),
            _ => col.min(self.cols - 1),
        }
    }

    fn set_origin(&mut self, on: bool) {
        if on == self.has(modes::ORIGIN) {
            return;
        }
        if on {
            self.set_private_mode(PrivateMode::Named(NamedPrivateMode::Origin));
        } else {
            // alacritty's own reset (flag only): lb_term calls the Term directly here, so
            // DECRC/1049 keep the restored cursor, pending wrap included.
            self.mode &= !modes::ORIGIN;
        }
    }

    /// lb_term `xterm::private_mode`: 47/1047/1048, DECCOLM ignored, 1049 with DECOM.
    fn xterm_private_mode(&mut self, mode: PrivateMode, on: bool) -> bool {
        match mode {
            PrivateMode::Unknown(42) => {
                self.ext.nrc = on;
                self.ext.update();
                true
            }
            // DECSDM: sixels at the top left of the screen, which do not move the cursor.
            PrivateMode::Unknown(80) => {
                self.gfx.sixel_display = on;
                true
            }
            PrivateMode::Unknown(45) => {
                self.ext.rev_wrap = on;
                true
            }
            PrivateMode::Unknown(1045) => {
                self.ext.rev_wrap_ext = on;
                true
            }
            // DECLRMM: off drops the margins; either way the cursor goes home.
            PrivateMode::Unknown(69) => {
                self.ext.lrmm = on;
                if !on {
                    self.set_margins(None);
                }
                self.goto(0, 0);
                true
            }
            PrivateMode::Unknown(1048) => {
                if on {
                    self.save_cursor_position();
                } else {
                    self.restore_cursor_position();
                }
                true
            }
            PrivateMode::Unknown(n @ (47 | 1047)) => {
                // 1047 clears the alternate screen when it leaves it, 47 does not.
                if !on && n == 47 && self.alt_active {
                    let blank = self.alt.lines.iter().all(Line::is_blank);
                    self.alt_kept = (!blank).then(|| std::mem::take(&mut self.alt.lines));
                    if !blank {
                        self.alt.lines = vec![Line::new(self.cols, 0); self.rows];
                    }
                }
                self.alt_no_save(on);
                true
            }
            PrivateMode::Named(NamedPrivateMode::ColumnMode) => true,
            // One extended-coordinates mode at a time, as in xterm (lb-term/src/xterm.rs).
            PrivateMode::Unknown(1016) => {
                if on {
                    self.mode &= !(modes::SGR_MOUSE | modes::UTF8_MOUSE);
                    self.mode |= modes::SGR_PIXELS;
                } else {
                    self.mode &= !modes::SGR_PIXELS;
                }
                true
            }
            PrivateMode::Named(NamedPrivateMode::SgrMouse | NamedPrivateMode::Utf8Mouse) => {
                if on {
                    self.mode &= !modes::SGR_PIXELS;
                }
                false
            }
            PrivateMode::Named(NamedPrivateMode::SwapScreenAndSetRestoreCursor) => {
                if on && !self.alt_active {
                    self.saved_origin[0] = self.has(modes::ORIGIN);
                    self.ext.saved_sets[0] = self.ext.sets;
                    self.alt_saved = None;
                    self.alt_kept = None;
                    self.ext.hidden &= !crate::ext::hidden::KEPT;
                } else if !on && self.alt_active {
                    if self.alt_saved.is_some() {
                        self.alt_no_save(false);
                        return true;
                    }
                    self.swap_alt();
                    let p = self.primary.cursor;
                    let want = self.saved_origin[0];
                    self.set_origin(want);
                    let c = self.cur();
                    c.row = p.row;
                    c.col = p.col;
                    self.ext.sets = self.ext.saved_sets[0];
                    self.ext.update();
                    self.fix_pending_wrap();
                    return true;
                }
                false
            }
            _ => false,
        }
    }

    /// 47/1047: switch screens without saving the cursor (shared between screens).
    fn alt_no_save(&mut self, on: bool) {
        if on && !self.alt_active {
            let saved = self.primary.saved;
            self.swap_alt();
            self.alt_saved = Some(saved);
            self.saved_origin[1] = false;
            self.ext.saved_sets[1] = Default::default();
            self.ext.needs(&mut self.gfx, crate::ext::hidden::KEPT);
            if let Some(kept) = self.alt_kept.take() {
                self.alt.lines = kept;
            }
        } else if !on && self.alt_active {
            let cursor = self.alt.cursor;
            self.swap_alt();
            self.primary.cursor = cursor;
            if let Some(saved) = self.alt_saved.take() {
                self.primary.saved = saved;
            }
        }
    }

    /// lb_term's grapheme join (`lb-term/src/grapheme.rs`), on this grid: returns true when
    /// `c` joined the previous cell's cluster. The rule itself is shared: `emoji::join_rule`.
    /// `bounds`: the left margin, which nothing joins across, and the column after the last one.
    fn join(&mut self, c: char, bounds: Option<(usize, usize)>) -> bool {
        use crate::emoji::join_rule;
        let cur = self.scr().cursor;
        let cols = self.cols;
        if bounds.is_some_and(|(l, _)| cur.col == l && !cur.needs_wrap) {
            return false;
        }
        let col = if cur.needs_wrap {
            cur.col.min(cols - 1)
        } else {
            match cur.col.checked_sub(1) {
                Some(c) => c,
                None => return false,
            }
        };
        let row = cur.row;
        let line = &self.scr().lines[row];
        let f = line.cells[col].flags;
        let prev = if f & flags::SPACER != 0 {
            match col.checked_sub(1) {
                Some(b) if line.cells[b].flags & flags::WIDE != 0 => b,
                _ => return false,
            }
        } else if f & flags::LEADING_SPACER != 0 {
            return false;
        } else {
            col
        };
        let cell = line.cells[prev];
        let base = cell.ch;
        let is_wide = cell.flags & flags::WIDE != 0;
        let zw: &str = if cell.extra == 0 {
            ""
        } else {
            line.extra
                .get(cell.extra as usize - 1)
                .map_or("", String::as_str)
        };
        let zw_empty = zw.is_empty();
        let zw_last = zw.chars().last();
        let Some(widen) = join_rule(base, is_wide, zw_empty, zw_last, c) else {
            return false;
        };
        self.push_zerowidth(row, prev, c);
        if widen {
            match bounds {
                Some((_, end)) if prev + 1 >= end => {
                    if self.has(modes::LINE_WRAP) {
                        self.carry_cluster(row, prev);
                    }
                }
                _ => self.widen(row, prev, bounds.map_or(cols, |(_, end)| end)),
            }
        }
        self.damage_row(row);
        true
    }

    fn push_zerowidth(&mut self, row: usize, col: usize, c: char) {
        let line = self.line_mut(row);
        let cell = line.cells[col];
        if cell.extra == 0 {
            let idx = line.add_marks(c.to_string());
            let cell = &mut line.cells[col];
            cell.extra = idx;
            cell.flags |= flags::EXTRA;
        } else if let Some(s) = line.extra.get_mut(cell.extra as usize - 1)
            && s.len() < 64
        {
            s.push(c);
        }
    }

    /// Widen the narrow cell at (row, x) to two columns (lb_term `grapheme::widen`). Text ends
    /// before column `end`.
    fn widen(&mut self, row: usize, x: usize, end: usize) {
        let cols = self.cols;
        if cols < 2 {
            return;
        }
        const CLEAR: u16 = flags::WIDE | flags::SPACER | flags::LEADING_SPACER;
        if x + 1 < end {
            let mut clear_prev_leading = false;
            {
                let line = self.line_mut(row);
                let tf = line.cells[x + 1].flags;
                if tf & (flags::WIDE | flags::SPACER) != 0 {
                    if tf & flags::WIDE != 0 && x + 2 < cols {
                        line.cells[x + 2].flags &= !flags::SPACER;
                    }
                    if x == 0 {
                        clear_prev_leading = true;
                    }
                }
                let mut wide = line.cells[x];
                wide.flags |= flags::WIDE;
                let spacer = Cell {
                    ch: ' ',
                    fg: wide.fg,
                    bg: wide.bg,
                    flags: (wide.flags & !CLEAR & !flags::EXTRA) | flags::SPACER,
                    extra: 0,
                };
                line.cells[x] = wide;
                line.cells[x + 1] = spacer;
                line.wrapped &= x + 2 != cols;
            }
            if clear_prev_leading && let Some(prev) = self.prev_line_mut(row) {
                prev.cells[cols - 1].flags &= !flags::LEADING_SPACER;
            }
            let c = self.cur();
            if x + 2 < end {
                c.col = x + 2;
                c.needs_wrap = false;
            } else {
                c.col = end - 1;
                c.needs_wrap = true;
            }
            return;
        }
        // Last column: move the cluster to the next line behind a leading spacer.
        if !self.has(modes::LINE_WRAP) {
            return;
        }
        let (mut cluster, zw) = {
            let line = self.line_mut(row);
            let cell = line.cells[x];
            let zw = if cell.extra != 0 {
                line.extra.get(cell.extra as usize - 1).cloned()
            } else {
                None
            };
            line.cells[x] = Cell {
                ch: ' ',
                fg: cell.fg,
                bg: cell.bg,
                flags: (cell.flags & !CLEAR & !flags::EXTRA) | flags::LEADING_SPACER,
                extra: 0,
            };
            line.wrapped = true;
            (cell, zw)
        };
        cluster.flags = (cluster.flags & !flags::LEADING_SPACER) | flags::WIDE;
        self.damage_row(row);
        self.index();
        let nrow = self.scr().cursor.row;
        {
            let line = self.line_mut(nrow);
            if line.cells[1].flags & flags::WIDE != 0 && cols > 2 {
                line.cells[2].flags &= !flags::SPACER;
            }
            let spacer = Cell {
                ch: ' ',
                fg: cluster.fg,
                bg: cluster.bg,
                flags: (cluster.flags & !CLEAR & !flags::EXTRA) | flags::SPACER,
                extra: 0,
            };
            cluster.extra = 0;
            cluster.flags &= !flags::EXTRA;
            line.cells[0] = cluster;
            line.cells[1] = spacer;
            line.wrapped &= cols > 2;
        }
        if let Some(z) = zw {
            for ch in z.chars() {
                self.push_zerowidth(nrow, 0, ch);
            }
        }
        let c = self.cur();
        if cols > 2 {
            c.col = 2;
            c.needs_wrap = false;
        } else {
            c.col = 1;
            c.needs_wrap = true;
        }
        self.damage_row(nrow);
    }

    fn deccolm(&mut self) {
        self.set_scrolling_region(1, None);
        let bg = self.scr().cursor.pen.bg;
        for r in 0..self.rows {
            self.line_mut(r).reset(bg);
        }
        self.damage_all();
    }

    /// Row text of a viewport row (for tests and copy).
    pub fn row_text(&self, row: usize) -> String {
        self.view_line(row).map(Line::text).unwrap_or_default()
    }

    /// Raw cursor (screen row, col, pending wrap) for tests.
    pub fn raw_cursor(&self) -> (usize, usize, bool) {
        let c = &self.scr().cursor;
        (c.row, c.col, c.needs_wrap)
    }

    pub fn history_text(&self, i: usize) -> Option<String> {
        self.history.get(i).map(Line::text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_widths_match_the_tables() {
        let mut n = 0;
        for c in '\0'..=char::MAX {
            if let Some(w) = common_width(c) {
                n += 1;
                assert_eq!(c.width(), Some(w), "{c:?}");
                assert!(!crate::emoji::is_extended_pictographic(c), "{c:?}");
                assert!(!crate::emoji::is_emoji_modifier(c), "{c:?}");
                assert!(!crate::emoji::is_regional_indicator(c), "{c:?}");
            }
        }
        assert_eq!(n, 11_172 + 20_992 + 86 + 90 + 160);
    }
}
