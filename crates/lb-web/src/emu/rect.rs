//! Character protection and rectangles on this grid: DECSCA with DECSED, DECSEL and DECSERA, the
//! ISO 6429 guarded areas (SPA / EPA), DECERA, DECFRA and DECCRA, as `lb-term/src/rect.rs` does them
//! on alacritty's. The function names are the same there. `tests/oracle.rs` compares the two.

use std::ops::Range;
use unicode_width::UnicodeWidthChar;
use vte::ansi::{ClearMode, Handler, LineClearMode};

use super::margins::ROW_FLAGS;
use super::{Cell, Emu, PROTECTED, flags, modes};

/// A rectangle as sent: top, left, bottom, right; 1-based, 0 for the default.
pub(crate) type Raw = [u16; 4];

/// Rows and columns of the screen.
struct Rect {
    rows: Range<usize>,
    cols: Range<usize>,
}

impl Cell {
    fn protected(&self) -> bool {
        self.fg & PROTECTED != 0
    }
}

impl Emu {
    fn protect_pen(&mut self, on: bool) {
        let pen = &mut self.cur().pen;
        pen.fg = (pen.fg & !PROTECTED) | if on { PROTECTED } else { 0 };
    }

    /// DECSCA (`CSI Ps " q`): 1 protects what is printed next, 0 and 2 do not.
    pub(crate) fn decsca(&mut self, ps: u16) {
        if ps <= 2 {
            self.ext.iso = false;
            self.protect_pen(ps == 1);
        }
    }

    /// SPA (`ESC V`) / EPA (`ESC W`).
    pub(crate) fn guard(&mut self, on: bool) {
        self.ext.iso |= on;
        self.protect_pen(on);
    }

    pub(super) fn any_protected(&self) -> bool {
        let lines = &self.scr().lines;
        lines.iter().any(|l| l.cells.iter().any(Cell::protected))
    }

    /// Erase the unprotected cells of row `y` in `cols`.
    fn erase(&mut self, y: usize, cols: Range<usize>) {
        let cols = cols.start..cols.end.min(self.cols);
        if cols.is_empty() {
            return;
        }
        // Both halves of a wide char are protected or none.
        for x in [cols.start, cols.end] {
            let cell = self.scr().lines[y].cells.get(x);
            if cell.is_some_and(|c| !c.protected()) {
                self.split_row(y, x);
            }
        }
        let blank = Cell::blank(self.scr().cursor.pen.bg);
        let line = self.line_mut(y);
        for c in &mut line.cells[cols.clone()] {
            if !c.protected() {
                *c = blank;
            }
        }
        let last = cols.end == line.cells.len();
        if last && !line.cells[cols.end - 1].protected() {
            line.wrapped = false;
        }
        if last {
            self.forget_wrapped(y..y + 1);
        }
        self.repair_row(y);
    }

    /// DECSEL, and EL in the ISO way.
    pub(crate) fn erase_line(&mut self, mode: &LineClearMode) {
        self.cur().needs_wrap = false;
        let (y, c) = self.pos();
        let cols = match mode {
            LineClearMode::Right => c..usize::MAX,
            LineClearMode::Left => 0..c + 1,
            LineClearMode::All => 0..usize::MAX,
        };
        self.erase(y, cols);
    }

    /// DECSED, and ED in the ISO way. Never moves the screen into the scrollback.
    pub(crate) fn erase_display(&mut self, mode: ClearMode) {
        let (y, c) = self.pos();
        let whole = match mode {
            ClearMode::Below => {
                self.erase(y, c..usize::MAX);
                y + 1..self.rows
            }
            ClearMode::Above => {
                self.erase(y, 0..c + 1);
                0..y
            }
            ClearMode::All => 0..self.rows,
            ClearMode::Saved => return self.clear_screen(ClearMode::Saved),
        };
        for y in whole {
            self.erase(y, 0..usize::MAX);
        }
    }

    /// ECH in the ISO way.
    pub(super) fn erase_unprotected(&mut self, n: usize) {
        let (y, c) = self.pos();
        self.erase(y, c..c.saturating_add(n.max(1)));
    }

    /// The part of the rectangle inside the margins (in DECOM) or the screen; `None` when there
    /// is none or its corners are the wrong way round.
    fn resolve(&self, [top, left, bottom, right]: Raw) -> Option<Rect> {
        let (rows, cols) = if self.has(modes::ORIGIN) {
            let (l, r) = self.columns();
            (self.top..self.bottom, l..r + 1)
        } else {
            (0..self.rows, 0..self.cols)
        };
        let span = |from: u16, to: u16, of: &Range<usize>| {
            let from = usize::from(from.max(1));
            let to = if to == 0 { of.len() } else { usize::from(to) };
            (from <= to && from <= of.len())
                .then(|| of.start + from - 1..of.start + to.min(of.len()))
        };
        Some(Rect {
            rows: span(top, bottom, &rows)?,
            cols: span(left, right, &cols)?,
        })
    }

    fn fill(&mut self, r: &Rect, cell: Cell) {
        for y in r.rows.clone() {
            self.split_row(y, r.cols.start);
            self.split_row(y, r.cols.end);
            for c in &mut self.line_mut(y).cells[r.cols.clone()] {
                let wrap = c.flags & flags::STRAY_WRAP;
                *c = cell;
                c.flags |= wrap;
            }
            self.repair_row(y);
        }
    }

    /// DECERA: protected cells go too.
    pub(crate) fn erase_rect(&mut self, raw: Raw) {
        if let Some(r) = self.resolve(raw) {
            self.fill(&r, Cell::blank(self.scr().cursor.pen.bg));
        }
    }

    /// DECFRA: `ch` (32..=126 through the set in GL, 160..=255 as Latin-1) with the pen.
    pub(crate) fn fill_rect(&mut self, ch: u16, raw: Raw) {
        let c = match u8::try_from(ch) {
            Ok(b @ (32..=126 | 160..=255)) => char::from(b),
            _ => return,
        };
        let c = self.translate(c);
        let cur = self.scr().cursor;
        let ch = cur.charsets[self.active_charset].map(c);
        if ch.width() != Some(1) {
            return;
        }
        if let Some(r) = self.resolve(raw) {
            let cell = Cell {
                ch,
                fg: cur.pen.fg,
                bg: cur.pen.bg,
                flags: cur.pen.flags,
                extra: 0,
            };
            self.fill(&r, cell);
        }
    }

    /// DECSERA: only the unprotected cells.
    pub(crate) fn selective_erase_rect(&mut self, raw: Raw) {
        if let Some(r) = self.resolve(raw) {
            for y in r.rows {
                self.erase(y, r.cols.clone());
            }
        }
    }

    /// DECCRA: copy `raw` so that its top left corner lands on `to` (row, column; 1-based).
    pub(crate) fn copy_rect(&mut self, raw: Raw, to: [u16; 2]) {
        let (Some(from), Some(to)) = (self.resolve(raw), self.resolve([to[0], to[1], 0, 0])) else {
            return;
        };
        let height = from.rows.len().min(to.rows.len());
        let width = from.cols.len().min(to.cols.len());
        // All of it first: the two may overlap.
        let mut spans = Vec::with_capacity(height);
        for y in from.rows.start..from.rows.start + height {
            let mut s = self.scr().lines[y].span(from.cols.start..from.cols.start + width);
            for i in 0..width {
                let f = s.cells[i].flags;
                // Half of a wide char at the edge is a blank.
                let half = (f & flags::SPACER != 0
                    && (i == 0 || s.cells[i - 1].flags & flags::WIDE == 0))
                    || (f & flags::WIDE != 0
                        && s.cells
                            .get(i + 1)
                            .is_none_or(|n| n.flags & flags::SPACER == 0));
                let c = &mut s.cells[i];
                c.flags &= !ROW_FLAGS;
                if half {
                    c.ch = ' ';
                    c.flags &= !(flags::WIDE | flags::SPACER | flags::EXTRA);
                    c.extra = 0;
                }
            }
            spans.push(s);
        }
        let (x, end) = (to.cols.start, to.cols.start + width);
        for (mut s, y) in spans.into_iter().zip(to.rows) {
            self.split_row(y, x);
            self.split_row(y, end);
            let line = self.line_mut(y);
            for (new, old) in s.cells.iter_mut().zip(&line.cells[x..end]) {
                new.flags |= old.flags & flags::STRAY_WRAP;
            }
            line.put(x, &s);
            self.repair_row(y);
        }
    }
}
