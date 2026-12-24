//! Left and right margins (DECLRMM `CSI ? 69 h`, DECSLRM `CSI Pl ; Pr s`) and reverse
//! wraparound (`CSI ? 45 h`, `CSI ? 1045 h`).
//!
//! alacritty has neither. While margins narrower than the screen are set
//! ([`State::lr`](crate::xterm::State)), `Counting` sends every function that respects them
//! here: printing and autowrap, IND/LF/RI, SU/SD, IL/DL, ICH/DCH, the column insert and delete
//! functions, and cursor movement. A scroll inside such margins moves a rectangle of cells and
//! adds nothing to the scrollback (xterm).

use std::ops::Range;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::vte::ansi::{Handler, Mode, NamedMode};

use crate::counting::Counting;
use crate::grapheme::{Bounds, Joined};
use crate::xterm::{blank, origin, repair_row, split_row};

/// 0-based, inclusive.
#[inline]
pub(crate) fn lr(h: &Counting<'_>) -> Option<(usize, usize)> {
    h.mode.xt.lr.map(|(l, r)| (usize::from(l), usize::from(r)))
}

/// The margins, or the whole width.
#[inline]
pub(crate) fn columns(h: &Counting<'_>) -> (usize, usize) {
    lr(h).unwrap_or((0, h.term.columns() - 1))
}

#[inline]
pub(crate) fn pos(h: &Counting<'_>) -> (usize, usize) {
    let p = h.term.grid().cursor.point;
    (p.line.0.max(0) as usize, p.column.0)
}

/// Is the cursor's column between the margins?
#[inline]
pub(crate) fn in_columns(h: &Counting<'_>) -> bool {
    let (l, r) = columns(h);
    (l..=r).contains(&pos(h).1)
}

/// The columns the cursor can move in from where it is: a margin holds it back only from
/// inside.
#[inline]
fn reach(h: &Counting<'_>) -> (usize, usize) {
    let (l, r) = columns(h);
    let c = pos(h).1;
    (
        if c < l { 0 } else { l },
        if c > r { h.term.columns() - 1 } else { r },
    )
}

/// Move the cursor to a column and drop the pending wrap.
#[inline]
pub(crate) fn set_col(h: &mut Counting<'_>, col: usize) {
    let c = &mut h.term.grid_mut().cursor;
    c.point.column = Column(col);
    c.input_needs_wrap = false;
}

/// Mark the cursor's row as damaged. Keeps the cursor and its pending wrap.
#[inline]
pub(crate) fn damage_row(h: &mut Counting<'_>) {
    let wrap = h.term.grid().cursor.input_needs_wrap;
    h.term.move_forward(0);
    h.term.grid_mut().cursor.input_needs_wrap = wrap;
}

/// Mark everything as damaged: leaving insert mode does (alacritty's own function is private).
pub(crate) fn damage_all(h: &mut Counting<'_>) {
    let insert = h.term.mode().contains(TermMode::INSERT);
    h.term.unset_mode(Mode::Named(NamedMode::Insert));
    if insert {
        h.term.set_mode(Mode::Named(NamedMode::Insert));
    }
}

/// Rows whose cells moved or went: a selection there is gone.
pub(crate) fn drop_selection(h: &mut Counting<'_>, rows: &Range<usize>) {
    let range = Line(rows.start as i32)..Line(rows.end as i32);
    h.term.selection = h
        .term
        .selection
        .take()
        .filter(|s| !s.intersects_range(range));
}

// ---- the margins --------------------------------------------------------------------------

/// Set (or, with `None`, drop) the margins. The cursor stays; a wrap pending on a margin that is
/// gone does too, unless the cursor is not in the last column.
pub(crate) fn set_margins(h: &mut Counting<'_>, lr: Option<(u16, u16)>) {
    h.mode.xt.lr = lr;
    h.mode.xt.wrapped = Vec::new();
    h.mode.xt.update();
    fix_pending_wrap(h);
}

/// A wrap can be pending only in the last column or on the right margin: DECRC may bring one
/// back from other margins.
pub(crate) fn fix_pending_wrap(h: &mut Counting<'_>) {
    let (_, r) = columns(h);
    let last = h.term.columns() - 1;
    let c = &mut h.term.grid_mut().cursor;
    if c.point.column.0 != r && c.point.column.0 != last {
        c.input_needs_wrap = false;
    }
}

/// The cursor to its home position, the first one inside the margins in DECOM.
pub(crate) fn home(h: &mut Counting<'_>) {
    h.goto(0, 0);
}

/// DECLRMM. Turning it off drops the margins; either way the cursor goes home (xterm).
pub(crate) fn set_mode(h: &mut Counting<'_>, on: bool) {
    h.mode.xt.lrmm = on;
    if !on {
        set_margins(h, None);
    }
    home(h);
}

/// `CSI Pl ; Pr s`, 1-based, 0 for the default. DECSLRM while DECLRMM is on, else SCOSC.
pub(crate) fn set_left_right(h: &mut Counting<'_>, left: u16, right: u16) {
    if !h.mode.xt.lrmm {
        return h.save_cursor_position();
    }
    let cols = h.term.columns() as u16;
    let left = left.max(1);
    let right = if right == 0 { cols } else { right.min(cols) };
    if left >= right {
        return;
    }
    let full = left == 1 && right == cols;
    set_margins(h, (!full).then(|| (left - 1, right - 1)));
    home(h);
}

// ---- lines wrapped at a margin --------------------------------------------------------------

/// Remember that row `y` wrapped at the right margin. alacritty's WRAPLINE means that the row
/// below continues it from its first column, which is not so here.
fn mark_wrapped(h: &mut Counting<'_>, y: usize) {
    let rows = h.term.screen_lines();
    let w = &mut h.mode.xt.wrapped;
    w.resize(rows, false);
    if let Some(w) = w.get_mut(y) {
        *w = true;
    }
}

/// Rows erased to their end do not wrap any more.
#[inline]
pub(crate) fn forget_wrapped(h: &mut Counting<'_>, rows: Range<usize>) {
    if !h.mode.xt.wrapped.is_empty() {
        for y in rows {
            if let Some(w) = h.mode.xt.wrapped.get_mut(y) {
                *w = false;
            }
        }
    }
}

fn wrapped(h: &Counting<'_>, y: usize) -> bool {
    if h.mode.xt.lr.is_some() {
        return h.mode.xt.wrapped.get(y).copied().unwrap_or(false);
    }
    let row = &h.term.grid()[Line(y as i32)];
    row[Column(row.len() - 1)].flags.contains(Flags::WRAPLINE)
}

// ---- moving cells -------------------------------------------------------------------------

/// Flags that say something about the row, not the cell: moved cells lose them.
pub(crate) const ROW_FLAGS: Flags = Flags::WRAPLINE.union(Flags::LEADING_WIDE_CHAR_SPACER);

/// Scroll the cells between the margins in `rows` by `n`, up or down.
pub(crate) fn scroll_rect(h: &mut Counting<'_>, rows: Range<usize>, n: usize, up: bool) {
    let n = n.max(1).min(rows.len());
    if n == 0 {
        return;
    }
    let (l, r) = columns(h);
    for y in rows.clone() {
        split_row(h, y, l);
        split_row(h, y, r + 1);
    }
    let bg = blank(h);
    let height = rows.len();
    let span = Column(l)..Column(r + 1);
    let mut buf: Vec<Cell> = Vec::with_capacity(r + 1 - l);
    let g = h.term.grid_mut();
    for i in 0..height {
        let to = if up { rows.start + i } else { rows.end - 1 - i };
        if i + n < height {
            let from = if up { to + n } else { to - n };
            buf.clear();
            buf.extend_from_slice(&g[Line(from as i32)][span.clone()]);
            for c in &mut buf {
                c.flags.remove(ROW_FLAGS);
            }
            g[Line(to as i32)][span.clone()].clone_from_slice(&buf);
        } else {
            g[Line(to as i32)][span.clone()].fill(bg.clone());
        }
    }
    if let Some(w) = h.mode.xt.wrapped.get_mut(rows.clone()) {
        if up {
            w.rotate_left(n);
            w[height - n..].fill(false);
        } else {
            w.rotate_right(n);
            w[..n].fill(false);
        }
    }
    drop_selection(h, &rows);
    damage_all(h);
}

/// Insert (or delete) `n` cells at column `c` of row `y`, moving the ones up to the right
/// margin.
pub(crate) fn shift_row(h: &mut Counting<'_>, y: usize, c: usize, n: usize, insert: bool) {
    let r = columns(h).1;
    if c > r {
        return;
    }
    let n = n.max(1).min(r + 1 - c);
    split_row(h, y, c);
    split_row(h, y, if insert { r + 1 - n } else { c + n });
    split_row(h, y, r + 1);
    let bg = blank(h);
    let cells = &mut h.term.grid_mut()[Line(y as i32)][Column(c)..Column(r + 1)];
    if insert {
        cells.rotate_right(n);
        cells[..n].fill(bg);
    } else {
        cells.rotate_left(n);
        let keep = cells.len() - n;
        cells[keep..].fill(bg);
    }
    for c in cells {
        c.flags.remove(ROW_FLAGS);
    }
    repair_row(h, y);
}

/// ICH / DCH between the margins. Nothing happens outside them.
pub(crate) fn shift_chars(h: &mut Counting<'_>, n: usize, insert: bool) {
    if in_columns(h) {
        let (y, c) = pos(h);
        shift_row(h, y, c, n, insert);
        damage_row(h);
    }
}

/// DECIC / DECDC: insert or delete columns at column `c` in every row of the scroll region. The
/// cursor must be inside the margins.
pub(crate) fn shift_columns(h: &mut Counting<'_>, c: usize, n: usize, insert: bool) {
    let rows = h.mode.scroll_region.clone();
    if !rows.contains(&pos(h).0) || !in_columns(h) {
        return;
    }
    for y in rows.clone() {
        shift_row(h, y, c, n, insert);
    }
    drop_selection(h, &rows);
    damage_all(h);
}

/// DECBI (`ESC 6`): one column left; on the left margin the content moves right instead.
pub(crate) fn back_index(h: &mut Counting<'_>) {
    let (l, _) = columns(h);
    let c = pos(h).1;
    if c == l {
        shift_columns(h, l, 1, true);
    } else if c > 0 {
        set_col(h, c - 1);
        damage_row(h);
    }
}

/// DECFI (`ESC 9`): one column right; on the right margin the content moves left instead.
pub(crate) fn forward_index(h: &mut Counting<'_>) {
    let (l, r) = columns(h);
    let c = pos(h).1;
    if c == r {
        shift_columns(h, l, 1, false);
    } else if c + 1 < h.term.columns() {
        set_col(h, c + 1);
        damage_row(h);
    }
}

/// IL / DL between the margins: the cursor goes to the left one.
pub(crate) fn shift_lines(h: &mut Counting<'_>, n: usize, insert: bool) {
    let end = h.mode.scroll_region.end;
    let y = pos(h).0;
    if h.mode.scroll_region.contains(&y) && in_columns(h) {
        scroll_rect(h, y..end, n, !insert);
        let l = columns(h).0;
        set_col(h, l);
    }
}

/// SU / SD between the margins.
pub(crate) fn scroll(h: &mut Counting<'_>, n: usize, up: bool) {
    let rows = h.mode.scroll_region.clone();
    scroll_rect(h, rows, n, up);
}

/// IND / LF: on the bottom margin the rectangle scrolls, if the cursor is inside it.
pub(crate) fn index(h: &mut Counting<'_>) {
    let y = pos(h).0;
    let region = h.mode.scroll_region.clone();
    if y + 1 == region.end {
        if in_columns(h) {
            scroll_rect(h, region, 1, true);
        }
    } else if y + 1 < h.term.screen_lines() {
        damage_row(h);
        h.term.grid_mut().cursor.point.line += 1;
        damage_row(h);
    }
}

/// RI.
pub(crate) fn reverse_index(h: &mut Counting<'_>) {
    let y = pos(h).0;
    let region = h.mode.scroll_region.clone();
    if y == region.start {
        if in_columns(h) {
            scroll_rect(h, region, 1, false);
        }
    } else if y > 0 {
        damage_row(h);
        h.term.grid_mut().cursor.point.line -= 1;
        damage_row(h);
    }
}

// ---- cursor movement ------------------------------------------------------------------------

/// The column CR goes to: the left margin, or the first column from left of it (never in
/// DECOM).
pub(crate) fn return_col(h: &Counting<'_>) -> usize {
    match lr(h) {
        Some((l, _)) if origin(h) || pos(h).1 >= l => l,
        _ => 0,
    }
}

pub(crate) fn carriage_return(h: &mut Counting<'_>) {
    damage_row(h);
    let c = return_col(h);
    set_col(h, c);
    damage_row(h);
}

/// CUF: stops at the right margin.
pub(crate) fn forward(h: &mut Counting<'_>, n: usize) {
    let max = reach(h).1;
    let c = pos(h).1;
    h.term.move_forward(n.max(1).min(max - c));
}

/// CUB and BS: stop at the left margin. In reverse wraparound mode (with autowrap on) they go on
/// at the right margin of the row above: mode 45 only when that row wrapped into this one, mode
/// 1045 always, and from the top margin to the bottom one.
pub(crate) fn backward(h: &mut Counting<'_>, n: usize) {
    let mut n = n.max(1);
    let (extended, wrap) = (h.mode.xt.rev_wrap_ext, h.mode.xt.rev_wrap);
    let (l, _) = reach(h);
    if !(extended || wrap) || !h.term.mode().contains(TermMode::LINE_WRAP) {
        let c = pos(h).1;
        h.term.move_backward(n.min(c - l));
        return;
    }
    damage_row(h);
    if h.term.grid().cursor.input_needs_wrap {
        // The cursor is already past the last char.
        n -= 1;
    }
    let right = columns(h).1;
    let region = h.mode.scroll_region.clone();
    let (mut y, mut c) = pos(h);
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
        } else if extended || wrapped(h, y - 1) {
            y -= 1;
        } else {
            break;
        }
        c = right;
        n -= 1;
    }
    let cursor = &mut h.term.grid_mut().cursor;
    cursor.point.line = Line(y as i32);
    cursor.point.column = Column(c);
    cursor.input_needs_wrap = false;
    damage_row(h);
}

/// After a tab: no further than the right margin, from left of it.
pub(crate) fn stop_tab(h: &mut Counting<'_>, from: usize) {
    if let Some((_, r)) = lr(h)
        && from <= r
        && pos(h).1 > r
    {
        h.term.grid_mut().cursor.point.column = Column(r);
    }
}

// ---- printing -------------------------------------------------------------------------------

/// Autowrap: to the left margin of the next line, scrolling at the bottom margin.
fn wrap(h: &mut Counting<'_>) {
    let y = pos(h).0;
    mark_wrapped(h, y);
    index(h);
    let l = columns(h).0;
    set_col(h, l);
}

/// Print a char, already translated, between the margins.
#[cold]
pub(crate) fn input(h: &mut Counting<'_>, c: char) {
    let Some((l, r)) = lr(h) else {
        return h.term.input(c);
    };
    let Some(width) = crate::fast::char_width(c) else {
        return;
    };
    let last = h.term.columns() - 1;
    if h.extra.graphemes {
        let bounds = Bounds {
            left: l,
            end: reach(h).1 + 1,
        };
        match crate::grapheme::join(h.term, c, Some(bounds)) {
            Joined::No => {}
            Joined::Carried(cluster) => {
                wrap(h);
                return put_cluster(h, *cluster);
            }
            Joined::InPlace | Joined::Wrapped => return,
        }
    }
    if width == 0 {
        return h.term.input(c);
    }
    let autowrap = h.term.mode().contains(TermMode::LINE_WRAP);
    if autowrap && h.term.grid().cursor.input_needs_wrap {
        wrap(h);
    }
    if width == 2 && pos(h).1 == reach(h).1 {
        // No room for it (the margins are at least two columns apart).
        if !autowrap {
            h.term.grid_mut().cursor.input_needs_wrap = true;
            return;
        }
        wrap(h);
    }
    let (y, col) = pos(h);
    let end = if col > r { last } else { r };
    let insert = h.term.mode().contains(TermMode::INSERT);
    if insert {
        shift_chars(h, width, true);
        h.term.unset_mode(Mode::Named(NamedMode::Insert));
    }
    h.term.input(c);
    if insert {
        h.term.set_mode(Mode::Named(NamedMode::Insert));
        repair_row(h, y);
    }
    if col + width > end {
        let cursor = &mut h.term.grid_mut().cursor;
        cursor.point.column = Column(end);
        cursor.input_needs_wrap = true;
    }
}

/// Write a cluster that did not fit before the right margin at the cursor.
fn put_cluster(h: &mut Counting<'_>, cluster: Cell) {
    let (y, c) = pos(h);
    let end = reach(h).1;
    split_row(h, y, c);
    split_row(h, y, c + 2);
    let spacer = crate::grapheme::spacer_of(&cluster);
    let row = &mut h.term.grid_mut()[Line(y as i32)];
    row[Column(c)] = cluster;
    row[Column(c + 1)] = spacer;
    let cursor = &mut h.term.grid_mut().cursor;
    cursor.point.column = Column((c + 2).min(end));
    cursor.input_needs_wrap = c + 2 > end;
    damage_row(h);
}

#[cfg(test)]
#[path = "margins_tests.rs"]
mod tests;
