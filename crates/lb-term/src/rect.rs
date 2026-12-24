//! Character protection and rectangles: DECSCA with DECSED, DECSEL and DECSERA, the ISO 6429
//! guarded areas (SPA / EPA), DECERA, DECFRA and DECCRA.
//!
//! A protected cell carries [`PROTECTED`], the one flag bit alacritty leaves free, set in the
//! pen and so copied by every print. What it protects from depends on how it was made
//! (`State::iso`): the DEC functions always keep protected cells, plain ED, EL and ECH only while
//! the ISO way is in use, as in xterm.

use std::ops::Range;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::vte::ansi::{ClearMode, Handler, LineClearMode};

use crate::counting::Counting;
use crate::margins::{ROW_FLAGS, columns, damage_all, damage_row, drop_selection, pos};
use crate::xterm::{blank, origin, repair_row, split_row};

/// Cell flag: protected from selective erase.
pub(crate) const PROTECTED: Flags = Flags::from_bits_retain(0x8000);

fn set_pen(h: &mut Counting<'_>, on: bool) {
    h.term.grid_mut().cursor.template.flags.set(PROTECTED, on);
}

/// DECSCA (`CSI Ps " q`): 1 protects what is printed next, 0 and 2 do not.
pub(crate) fn decsca(h: &mut Counting<'_>, ps: u16) {
    if ps <= 2 {
        h.mode.xt.iso = false;
        set_pen(h, ps == 1);
    }
}

/// SPA (`ESC V`) / EPA (`ESC W`).
pub(crate) fn guard(h: &mut Counting<'_>, on: bool) {
    if on {
        h.mode.xt.iso = true;
    }
    set_pen(h, on);
}

/// Must ED, EL and ECH look at the cells? Only in the ISO way.
#[inline]
pub(crate) fn guarded(h: &Counting<'_>) -> bool {
    h.mode.xt.iso
}

/// Any protected cell on the screen?
pub(crate) fn any_protected(h: &Counting<'_>) -> bool {
    let g = h.term.grid();
    (0..g.screen_lines()).any(|y| {
        g[Line(y as i32)][..]
            .iter()
            .any(|c| c.flags.contains(PROTECTED))
    })
}

/// Erase the unprotected cells of row `y` in `cols`.
fn erase(h: &mut Counting<'_>, y: usize, cols: Range<usize>) {
    let cols = cols.start..cols.end.min(h.term.columns());
    if cols.is_empty() {
        return;
    }
    // Both halves of a wide char are protected or none.
    for x in [cols.start, cols.end] {
        let row = &h.term.grid()[Line(y as i32)];
        if x < row.len() && !row[Column(x)].flags.contains(PROTECTED) {
            split_row(h, y, x);
        }
    }
    let bg = blank(h);
    let row = &mut h.term.grid_mut()[Line(y as i32)];
    let last = cols.end == row.len();
    for c in &mut row[Column(cols.start)..Column(cols.end)] {
        if !c.flags.contains(PROTECTED) {
            *c = bg.clone();
        }
    }
    if last {
        crate::margins::forget_wrapped(h, y..y + 1);
    }
    repair_row(h, y);
}

/// DECSEL, and EL in the ISO way.
pub(crate) fn erase_line(h: &mut Counting<'_>, mode: &LineClearMode) {
    h.term.grid_mut().cursor.input_needs_wrap = false;
    let (y, c) = pos(h);
    let cols = match mode {
        LineClearMode::Right => c..usize::MAX,
        LineClearMode::Left => 0..c + 1,
        LineClearMode::All => 0..usize::MAX,
    };
    erase(h, y, cols);
    drop_selection(h, &(y..y + 1));
    damage_row(h);
}

/// DECSED, and ED in the ISO way. Never moves the screen into the scrollback.
pub(crate) fn erase_display(h: &mut Counting<'_>, mode: ClearMode) {
    let (y, c) = pos(h);
    let rows = h.term.screen_lines();
    let whole = match mode {
        ClearMode::Below => {
            erase(h, y, c..usize::MAX);
            y + 1..rows
        }
        ClearMode::Above => {
            erase(h, y, 0..c + 1);
            0..y
        }
        ClearMode::All => 0..rows,
        ClearMode::Saved => return h.clear_screen(ClearMode::Saved),
    };
    let touched = whole.start.min(y)..whole.end.max(y + 1);
    for y in whole {
        erase(h, y, 0..usize::MAX);
    }
    drop_selection(h, &touched);
    damage_all(h);
}

/// ECH in the ISO way.
pub(crate) fn erase_chars(h: &mut Counting<'_>, n: usize) {
    let (y, c) = pos(h);
    erase(h, y, c..c.saturating_add(n.max(1)));
    damage_row(h);
}

/// A rectangle as sent: top, left, bottom, right; 1-based, 0 for the default.
pub(crate) type Raw = [u16; 4];

/// Rows and columns of the screen.
struct Rect {
    rows: Range<usize>,
    cols: Range<usize>,
}

/// Where coordinates count from, and where they end: the margins in DECOM, else the screen.
fn area(h: &Counting<'_>) -> Rect {
    if origin(h) {
        let (l, r) = columns(h);
        Rect {
            rows: h.mode.scroll_region.clone(),
            cols: l..r + 1,
        }
    } else {
        Rect {
            rows: 0..h.term.screen_lines(),
            cols: 0..h.term.columns(),
        }
    }
}

/// The part of the rectangle inside [`area`]; `None` when there is none or its corners are the
/// wrong way round.
fn resolve(h: &Counting<'_>, [top, left, bottom, right]: Raw) -> Option<Rect> {
    let a = area(h);
    let span = |from: u16, to: u16, of: &Range<usize>| {
        let from = usize::from(from.max(1));
        let to = if to == 0 { of.len() } else { usize::from(to) };
        (from <= to && from <= of.len()).then(|| of.start + from - 1..of.start + to.min(of.len()))
    };
    Some(Rect {
        rows: span(top, bottom, &a.rows)?,
        cols: span(left, right, &a.cols)?,
    })
}

fn done(h: &mut Counting<'_>, rows: &Range<usize>) {
    drop_selection(h, rows);
    damage_all(h);
}

fn fill(h: &mut Counting<'_>, r: &Rect, cell: &Cell) {
    for y in r.rows.clone() {
        split_row(h, y, r.cols.start);
        split_row(h, y, r.cols.end);
        for c in &mut h.term.grid_mut()[Line(y as i32)][Column(r.cols.start)..Column(r.cols.end)] {
            let wrap = c.flags & Flags::WRAPLINE;
            *c = cell.clone();
            c.flags.insert(wrap);
        }
        repair_row(h, y);
    }
    done(h, &r.rows);
}

/// DECERA: protected cells go too.
pub(crate) fn erase_rect(h: &mut Counting<'_>, raw: Raw) {
    if let Some(r) = resolve(h, raw) {
        let bg = blank(h);
        fill(h, &r, &bg);
    }
}

/// DECFRA: `ch` (32..=126 through the set in GL, 160..=255 as Latin-1) with the pen.
pub(crate) fn fill_rect(h: &mut Counting<'_>, ch: u16, raw: Raw) {
    let c = match u8::try_from(ch) {
        Ok(b @ (32..=126 | 160..=255)) => char::from(b),
        _ => return,
    };
    let c = crate::xterm::translate(h, c);
    let slot = h.mode.active_charset;
    let g = h.term.grid();
    let mut cell = g.cursor.template.clone();
    cell.c = g.cursor.charsets[slot].map(c);
    cell.flags
        .remove(ROW_FLAGS | Flags::WIDE_CHAR | Flags::WIDE_CHAR_SPACER);
    if crate::fast::char_width(cell.c) != Some(1) {
        return;
    }
    if let Some(r) = resolve(h, raw) {
        fill(h, &r, &cell);
    }
}

/// DECSERA: only the unprotected cells.
pub(crate) fn selective_erase_rect(h: &mut Counting<'_>, raw: Raw) {
    if let Some(r) = resolve(h, raw) {
        for y in r.rows.clone() {
            erase(h, y, r.cols.clone());
        }
        done(h, &r.rows);
    }
}

/// DECCRA: copy `raw` so that its top left corner lands on `to` (row, column; 1-based). There is
/// one page.
pub(crate) fn copy_rect(h: &mut Counting<'_>, raw: Raw, to: [u16; 2]) {
    let Some(from) = resolve(h, raw) else {
        return;
    };
    let Some(to) = resolve(h, [to[0], to[1], 0, 0]) else {
        return;
    };
    let height = from.rows.len().min(to.rows.len());
    let width = from.cols.len().min(to.cols.len());
    let src = Column(from.cols.start)..Column(from.cols.start + width);
    // All of it first: the two may overlap.
    let mut cells: Vec<Cell> = Vec::with_capacity(width * height);
    for y in from.rows.start..from.rows.start + height {
        let start = cells.len();
        cells.extend_from_slice(&h.term.grid()[Line(y as i32)][src.clone()]);
        let row = &mut cells[start..];
        for i in 0..width {
            let f = row[i].flags;
            // Half of a wide char at the edge is a blank.
            let half = (f.contains(Flags::WIDE_CHAR_SPACER)
                && (i == 0 || !row[i - 1].flags.contains(Flags::WIDE_CHAR)))
                || (f.contains(Flags::WIDE_CHAR)
                    && !row
                        .get(i + 1)
                        .is_some_and(|n| n.flags.contains(Flags::WIDE_CHAR_SPACER)));
            let c = &mut row[i];
            c.flags.remove(ROW_FLAGS);
            if half {
                let (bg, fg) = (c.bg, c.fg);
                let flags = c
                    .flags
                    .difference(Flags::WIDE_CHAR | Flags::WIDE_CHAR_SPACER);
                *c = Cell {
                    fg,
                    bg,
                    flags,
                    ..Cell::default()
                };
            }
        }
    }
    let (x, end) = (to.cols.start, to.cols.start + width);
    for (row, y) in cells.chunks(width).zip(to.rows.clone()) {
        split_row(h, y, x);
        split_row(h, y, end);
        let dst = &mut h.term.grid_mut()[Line(y as i32)][Column(x)..Column(end)];
        for (d, s) in dst.iter_mut().zip(row) {
            let wrap = d.flags & Flags::WRAPLINE;
            *d = s.clone();
            d.flags.insert(wrap);
        }
        repair_row(h, y);
    }
    done(h, &(to.rows.start..to.rows.start + height));
}

#[cfg(test)]
#[path = "rect_tests.rs"]
mod tests;
