//! Left and right margins (DECLRMM, DECSLRM), inserting and deleting columns, DECBI and DECFI, and
//! reverse wraparound on this grid: what `lb-term/src/margins.rs` does on alacritty's. The
//! function names are the same there. `tests/oracle.rs` compares the two.

use std::ops::Range;
use unicode_width::UnicodeWidthChar;

use super::{Cell, Emu, Line, flags, modes};

/// Flags that say something about the row, not the cell: moved cells lose them.
pub(super) const ROW_FLAGS: u16 = flags::STRAY_WRAP | flags::LEADING_SPACER;

/// Cells taken out of one line for another, with their zero-width marks.
pub(super) struct Span {
    pub cells: Vec<Cell>,
    marks: Vec<String>,
}

impl Line {
    pub(super) fn span(&self, cols: Range<usize>) -> Span {
        let mut s = Span {
            cells: self.cells[cols].to_vec(),
            marks: Vec::new(),
        };
        for c in &mut s.cells {
            if c.extra != 0 {
                s.marks.push(
                    self.extra
                        .get(usize::from(c.extra) - 1)
                        .cloned()
                        .unwrap_or_default(),
                );
                c.extra = s.marks.len() as u16;
            }
        }
        s
    }

    /// Write a span at column `at`. Whether the row is wrapped does not change.
    pub(super) fn put(&mut self, at: usize, s: &Span) {
        for (i, c) in s.cells.iter().enumerate() {
            let mut c = *c;
            // The cell's own old marks must not be kept for it.
            self.cells[at + i] = Cell::BLANK;
            if c.extra != 0 {
                c.extra = self.add_marks(s.marks[usize::from(c.extra) - 1].clone());
            }
            self.cells[at + i] = c;
        }
    }
}

impl Emu {
    /// The margins, or the whole width.
    #[inline]
    pub(super) fn columns(&self) -> (usize, usize) {
        self.ext.margins.unwrap_or((0, self.cols - 1))
    }

    /// Row and column of the cursor.
    #[inline]
    pub(super) fn pos(&self) -> (usize, usize) {
        let c = &self.scr().cursor;
        (c.row, c.col)
    }

    pub(super) fn in_columns(&self) -> bool {
        let (l, r) = self.columns();
        (l..=r).contains(&self.pos().1)
    }

    /// The columns the cursor can move in from where it is: a margin holds it back only from
    /// inside.
    fn reach(&self) -> (usize, usize) {
        let (l, r) = self.columns();
        let c = self.pos().1;
        (
            if c < l { 0 } else { l },
            if c > r { self.cols - 1 } else { r },
        )
    }

    fn set_col(&mut self, col: usize) {
        let c = self.cur();
        c.col = col;
        c.needs_wrap = false;
    }

    /// Set (or, with `None`, drop) the margins. The cursor stays.
    pub(crate) fn set_margins(&mut self, lr: Option<(usize, usize)>) {
        self.ext.margins = lr;
        self.margin_wrapped = Vec::new();
        self.ext.hidden &= !crate::ext::hidden::WRAPPED;
        self.ext.update();
        self.fix_pending_wrap();
    }

    /// A wrap can be pending only in the last column or on the right margin: DECRC may bring one
    /// back from other margins.
    pub(super) fn fix_pending_wrap(&mut self) {
        let (r, last) = (self.columns().1, self.cols - 1);
        let c = self.cur();
        if c.col != r && c.col != last {
            c.needs_wrap = false;
        }
    }

    // ---- moving cells ----

    /// Scroll the cells between the margins in `rows` by `n`, up or down. Nothing goes to history.
    fn scroll_rect(&mut self, rows: Range<usize>, n: usize, up: bool) {
        let n = n.max(1).min(rows.len());
        if n == 0 {
            return;
        }
        let (l, r) = self.columns();
        for y in rows.clone() {
            self.split_row(y, l);
            self.split_row(y, r + 1);
        }
        let blank = Cell::blank(self.scr().cursor.pen.bg);
        let to_edge = r + 1 == self.cols;
        let height = rows.len();
        for i in 0..height {
            let to = if up { rows.start + i } else { rows.end - 1 - i };
            let moved = (i + n < height).then(|| {
                let from = if up { to + n } else { to - n };
                let mut s = self.scr().lines[from].span(l..r + 1);
                s.cells.iter_mut().for_each(|c| c.flags &= !ROW_FLAGS);
                s
            });
            let line = self.line_mut(to);
            match moved {
                Some(s) => line.put(l, &s),
                None => line.cells[l..=r].fill(blank),
            }
            line.wrapped &= !to_edge;
        }
        if let Some(w) = self.margin_wrapped.get_mut(rows) {
            if up {
                w.rotate_left(n);
                w[height - n..].fill(false);
            } else {
                w.rotate_right(n);
                w[..n].fill(false);
            }
        }
        self.damage_all();
    }

    /// Insert (or delete) `n` cells at column `c` of row `y`, moving the ones up to the right
    /// margin.
    fn shift_row(&mut self, y: usize, c: usize, n: usize, insert: bool) {
        let r = self.columns().1;
        if c > r {
            return;
        }
        let n = n.max(1).min(r + 1 - c);
        self.split_row(y, c);
        self.split_row(y, if insert { r + 1 - n } else { c + n });
        self.split_row(y, r + 1);
        let blank = Cell::blank(self.scr().cursor.pen.bg);
        let to_edge = r + 1 == self.cols;
        let line = self.line_mut(y);
        let cells = &mut line.cells[c..=r];
        if insert {
            cells.rotate_right(n);
            cells[..n].fill(blank);
        } else {
            cells.rotate_left(n);
            let keep = cells.len() - n;
            cells[keep..].fill(blank);
        }
        cells.iter_mut().for_each(|c| c.flags &= !ROW_FLAGS);
        line.wrapped &= !to_edge;
        self.repair_row(y);
    }

    /// ICH / DCH between the margins. Nothing happens outside them.
    pub(super) fn shift_chars(&mut self, n: usize, insert: bool) {
        if self.in_columns() {
            let (y, c) = self.pos();
            self.shift_row(y, c, n, insert);
        }
    }

    /// DECIC / DECDC: insert or delete columns at column `c` in every row of the scroll region.
    pub(crate) fn shift_columns(&mut self, c: usize, n: usize, insert: bool) {
        let rows = self.top..self.bottom;
        if !rows.contains(&self.pos().0) || !self.in_columns() {
            return;
        }
        for y in rows {
            self.shift_row(y, c, n, insert);
        }
    }

    /// The same at the cursor.
    pub(crate) fn shift_columns_here(&mut self, n: usize, insert: bool) {
        self.shift_columns(self.pos().1, n, insert);
    }

    /// DECBI: one column left; on the left margin the content moves right instead.
    pub(crate) fn back_index(&mut self) {
        let (l, _) = self.columns();
        let c = self.pos().1;
        if c == l {
            self.shift_columns(l, 1, true);
        } else if c > 0 {
            self.set_col(c - 1);
        }
    }

    /// DECFI: one column right; on the right margin the content moves left instead.
    pub(crate) fn forward_index(&mut self) {
        let (l, r) = self.columns();
        let c = self.pos().1;
        if c == r {
            self.shift_columns(l, 1, false);
        } else if c + 1 < self.cols {
            self.set_col(c + 1);
        }
    }

    /// IL / DL between the margins: the cursor goes to the left one.
    pub(super) fn margin_lines(&mut self, n: usize, insert: bool) {
        let y = self.pos().0;
        if (self.top..self.bottom).contains(&y) && self.in_columns() {
            self.scroll_rect(y..self.bottom, n, !insert);
            self.set_col(self.columns().0);
        }
    }

    /// SU / SD between the margins.
    pub(super) fn margin_scroll(&mut self, n: usize, up: bool) {
        self.scroll_rect(self.top..self.bottom, n, up);
    }

    /// IND / LF: on the bottom margin the rectangle scrolls, if the cursor is inside it.
    pub(super) fn margin_index(&mut self) {
        let y = self.pos().0;
        if y + 1 == self.bottom {
            if self.in_columns() {
                self.margin_scroll(1, true);
            }
        } else if y + 1 < self.rows {
            self.cur().row += 1;
        }
    }

    /// RI.
    pub(super) fn margin_reverse_index(&mut self) {
        let y = self.pos().0;
        if y == self.top {
            if self.in_columns() {
                self.margin_scroll(1, false);
            }
        } else if y > 0 {
            self.cur().row -= 1;
        }
    }

    // ---- cursor movement ----

    /// The column CR goes to: the left margin, or the first column from left of it (never in
    /// DECOM).
    pub(super) fn return_col(&self) -> usize {
        match self.ext.margins {
            Some((l, _)) if self.has(modes::ORIGIN) || self.pos().1 >= l => l,
            _ => 0,
        }
    }

    /// CUF: stops at the right margin.
    pub(super) fn margin_forward(&mut self, n: usize) {
        let max = self.reach().1;
        let c = self.pos().1;
        self.set_col(c + n.max(1).min(max - c));
    }

    /// HPR: not held back by the right margin, except in DECOM.
    pub(super) fn column_relative(&mut self, n: usize) {
        let last = if self.has(modes::ORIGIN) {
            self.columns().1
        } else {
            self.cols - 1
        };
        let c = self.pos().1;
        self.set_col(c + n.max(1).min(last.saturating_sub(c)));
    }

    /// Do margins or reverse wraparound change what CUB and BS do?
    #[inline]
    pub(super) fn moves_back_specially(&self) -> bool {
        self.ext.margins.is_some() || self.ext.rev_wrap || self.ext.rev_wrap_ext
    }

    /// Did row `y` wrap into the next one? After a snapshot only the server may know: the output
    /// in one does not say where a row wrapped at a margin.
    fn wrapped_into_next(&mut self, y: usize) -> bool {
        if self.ext.margins.is_some() {
            self.ext.needs(&mut self.gfx, crate::ext::hidden::WRAPPED);
            return self.margin_wrapped.get(y).copied().unwrap_or(false);
        }
        self.scr().lines[y].wrapped
    }

    /// Rows erased to their end do not wrap any more.
    pub(super) fn forget_wrapped(&mut self, rows: Range<usize>) {
        if let Some(w) = self.margin_wrapped.get_mut(rows) {
            w.fill(false);
        }
    }

    /// CUB and BS: stop at the left margin. In reverse wraparound mode (with autowrap on) they go
    /// on at the right margin of the row above: mode 45 only when that row wrapped into this one,
    /// mode 1045 always, and from the top margin to the bottom one.
    pub(super) fn margin_backward(&mut self, n: usize) {
        let mut n = n.max(1);
        let (l, _) = self.reach();
        let (mut y, mut c) = self.pos();
        let extended = self.ext.rev_wrap_ext;
        if !(extended || self.ext.rev_wrap) || !self.has(modes::LINE_WRAP) {
            self.set_col(c - n.min(c - l));
            return;
        }
        if self.scr().cursor.needs_wrap {
            // The cursor is already past the last char.
            n -= 1;
        }
        let right = self.columns().1;
        let region = self.top..self.bottom;
        loop {
            let l = if c < l { 0 } else { l };
            let step = n.min(c - l);
            c -= step;
            n -= step;
            if n == 0 {
                break;
            }
            if y == region.start && !region.is_empty() {
                if !extended {
                    break;
                }
                y = region.end - 1;
            } else if y == 0 {
                break;
            } else if extended || self.wrapped_into_next(y - 1) {
                y -= 1;
            } else {
                break;
            }
            c = right;
            n -= 1;
        }
        self.cur().row = y;
        self.set_col(c);
    }

    /// After a tab: no further than the right margin, from left of it.
    pub(super) fn stop_tab(&mut self, from: usize) {
        if let Some((_, r)) = self.ext.margins
            && from <= r
            && self.pos().1 > r
        {
            self.cur().col = r;
        }
    }

    // ---- printing ----

    /// Autowrap: to the left margin of the next line, scrolling at the bottom margin.
    fn margin_wrap(&mut self) {
        let (y, rows) = (self.pos().0, self.rows);
        self.margin_wrapped.resize(rows, false);
        self.margin_wrapped[y] = true;
        self.margin_index();
        self.set_col(self.columns().0);
    }

    /// Print a char between the margins.
    #[cold]
    pub(super) fn margin_input(&mut self, c: char) {
        let Some(width) = c.width() else { return };
        let (l, r) = self.columns();
        let end = self.reach().1;
        if self.join(c, Some((l, end + 1))) {
            return;
        }
        if width == 0 {
            return self.zero_width(c);
        }
        let autowrap = self.has(modes::LINE_WRAP);
        if autowrap && self.scr().cursor.needs_wrap {
            self.margin_wrap();
        }
        if width == 2 && self.pos().1 == self.reach().1 {
            // No room for it (the margins are at least two columns apart).
            if !autowrap {
                self.cur().needs_wrap = true;
                return;
            }
            self.margin_wrap();
        }
        let (y, col) = self.pos();
        let end = if col > r { self.cols - 1 } else { r };
        let insert = self.has(modes::INSERT);
        if insert {
            self.shift_chars(width, true);
            self.mode &= !modes::INSERT;
        }
        self.print(c, width);
        if insert {
            self.mode |= modes::INSERT;
            self.repair_row(y);
        }
        if col + width > end {
            let c = self.cur();
            c.col = end;
            c.needs_wrap = true;
        }
    }

    /// A cluster that became wide in the last column before the margin: it goes to the next line.
    pub(super) fn carry_cluster(&mut self, row: usize, x: usize) {
        const CLEAR: u16 = flags::WIDE | flags::SPACER | ROW_FLAGS;
        let mut s = self.scr().lines[row].span(x..x + 1);
        let old = s.cells[0];
        let spacer = Cell {
            ch: ' ',
            flags: old.flags & !(CLEAR | flags::EXTRA),
            extra: 0,
            ..old
        };
        let line = self.line_mut(row);
        line.cells[x] = spacer;
        if x + 1 == line.cells.len() {
            line.wrapped = false;
        }
        self.margin_wrap();

        s.cells[0].flags = (old.flags & !CLEAR) | flags::WIDE;
        s.cells.push(Cell {
            flags: spacer.flags | flags::SPACER,
            ..spacer
        });
        let (y, c) = self.pos();
        let end = self.reach().1;
        self.split_row(y, c);
        self.split_row(y, c + 2);
        let to_edge = c + 2 >= self.cols;
        let line = self.line_mut(y);
        line.put(c, &s);
        line.wrapped &= !to_edge;
        let cur = self.cur();
        cur.col = (c + 2).min(end);
        cur.needs_wrap = c + 2 > end;
        self.damage_all();
    }
}
