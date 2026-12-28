//! Bulk-print fast path for ground-state text.
//!
//! The forked parser in [`crate::vt`] hands each ESC-free span of PTY output to
//! [`RunHandler::input_text`]. Here [`Counting`] writes printable text straight into the
//! alacritty grid, a line at a time, instead of one `Term::input` call per char. The result
//! must be exactly what per-char dispatch produces: the same cells (char, colours, flags,
//! extra), the same cursor and pending-wrap flag. The differential test in `fast_tests.rs`
//! checks this against unmodified alacritty + vte.
//!
//! What stays on the exact per-char path (`Term::input`):
//! - the whole span, when insert mode is on, any G0–G3 charset is not ASCII (DEC line drawing),
//!   or the template cell carries wide-char flags;
//! - single chars at a pending wrap (autowrap, scrolling, eviction counting), zero-width and
//!   control-width chars, DEL, a wide char in the last column, and any char whose target cell
//!   is part of a wide char;
//! - invalid or cut-off UTF-8 is not consumed at all: the parser's own error handling takes it.

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::Column;
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::vte::ansi::{C0, CharsetIndex, Handler, StandardCharset};
use unicode_width::UnicodeWidthChar;

use crate::counting::Counting;
use crate::vt::{Ext, RunHandler};

/// Cell flags that make `Term::write_at_cursor` touch neighbouring cells.
const WIDE: Flags = Flags::WIDE_CHAR.union(Flags::WIDE_CHAR_SPACER);
/// Template flags `Term::input` would add and then strip again.
const WIDE_ANY: Flags = WIDE.union(Flags::LEADING_WIDE_CHAR_SPACER);

#[cfg(test)]
std::thread_local! {
    /// Test-only switch so `fast_tests` can compare the fast path against our own per-char slow
    /// path with grapheme clustering enabled.
    pub(crate) static DISABLE_FAST_PATH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Does the cell immediately before `col` (skipping a `WIDE_CHAR_SPACER`) end with U+200D (ZWJ)?
/// When grapheme clustering is enabled, a following `Extended_Pictographic` char (even in the
/// BMP) must go through `Counting::input` -> `grapheme::join`.
#[inline]
fn prev_ends_with_zwj(row: &alacritty_terminal::grid::Row<Cell>, col: usize) -> bool {
    let Some(mut prev) = col.checked_sub(1) else {
        return false;
    };
    if row[Column(prev)].flags.contains(Flags::WIDE_CHAR_SPACER) {
        let Some(base) = prev.checked_sub(1) else {
            return false;
        };
        prev = base;
    }
    let cell = &row[Column(prev)];
    cell.extra.is_some()
        && cell
            .zerowidth()
            .is_some_and(|zw| zw.last() == Some(&'\u{200D}'))
}

/// Printable ASCII, 0x20..=0x7e (0x7f is printed by vte but dropped by `Term::input`).
#[inline(always)]
fn printable_ascii(b: u8) -> bool {
    b.wrapping_sub(0x20) < 0x5f
}

/// `c.width()` (what `Term::input` uses), with the big CJK blocks answered without the table
/// walk. `tests::char_width_matches_unicode_width` checks every code point of these ranges.
#[inline(always)]
pub(crate) fn char_width(c: char) -> Option<usize> {
    if is_common_wide(c) {
        return Some(2);
    }
    c.width()
}

/// The CJK blocks [`char_width`] answers inline (all width 2).
#[inline(always)]
pub(crate) fn is_common_wide(c: char) -> bool {
    let u = c as u32;
    (0xAC00..=0xD7A3).contains(&u)
        || (0x4E00..=0x9FFF).contains(&u)
        || (0x3041..=0x3096).contains(&u)
        || (0x30A1..=0x30FA).contains(&u)
}

/// Decode one complete, valid UTF-8 char at `bytes[i]` (a byte >= 0x80). `None` when the
/// sequence is invalid or cut off: the caller leaves those bytes to the parser.
#[inline(always)]
pub(crate) fn decode(bytes: &[u8], i: usize) -> Option<(char, usize)> {
    let b0 = bytes[i];
    if (0xC2..=0xDF).contains(&b0) {
        let b1 = *bytes.get(i + 1)?;
        if b1 & 0xC0 != 0x80 {
            return None;
        }
        let u = ((u32::from(b0) & 0x1F) << 6) | (u32::from(b1) & 0x3F);
        return char::from_u32(u).map(|c| (c, 2));
    }
    if (0xE0..=0xEF).contains(&b0) {
        let b1 = *bytes.get(i + 1)?;
        let b2 = *bytes.get(i + 2)?;
        if b1 & 0xC0 != 0x80 || b2 & 0xC0 != 0x80 {
            return None;
        }
        let u =
            ((u32::from(b0) & 0x0F) << 12) | ((u32::from(b1) & 0x3F) << 6) | (u32::from(b2) & 0x3F);
        if u < 0x800 {
            return None; // overlong
        }
        return char::from_u32(u).map(|c| (c, 3)); // surrogates give None
    }
    // Four-byte forms and invalid lead bytes: let std validate.
    let end = (i + 4).min(bytes.len());
    let s = match std::str::from_utf8(&bytes[i..end]) {
        Ok(s) => s,
        Err(e) => std::str::from_utf8(&bytes[i..i + e.valid_up_to()]).ok()?,
    };
    let c = s.chars().next()?;
    Some((c, c.len_utf8()))
}

impl Counting<'_> {
    /// Can text bypass `Term::input`? None of these conditions can change inside one ESC-free
    /// span: only escape sequences set insert mode, charsets or SGR.
    #[inline(always)]
    fn fast_ok(&self) -> bool {
        #[cfg(test)]
        if DISABLE_FAST_PATH.get() {
            return false;
        }
        let g = self.term.grid();
        let cs = &g.cursor.charsets;
        !self.term.mode().contains(TermMode::INSERT)
            && self.mode.xt.single_shift.is_none()
            && !self.mode.xt.translate
            && !g.cursor.template.flags.intersects(WIDE_ANY)
            && [
                CharsetIndex::G0,
                CharsetIndex::G1,
                CharsetIndex::G2,
                CharsetIndex::G3,
            ]
            .into_iter()
            .all(|i| cs[i] == StandardCharset::Ascii)
    }

    /// vte's `Performer::execute` for a C0 byte.
    #[inline(always)]
    fn execute_c0(&mut self, b: u8) {
        match b {
            C0::HT => self.put_tab(1),
            C0::BS => self.backspace(),
            C0::CR => self.carriage_return(),
            // As the forked parser: LF honours LNM.
            C0::LF | C0::VT | C0::FF => self.newline(),
            C0::BEL => self.bell(),
            C0::SUB => self.substitute(),
            C0::SI => self.set_active_charset(CharsetIndex::G0),
            C0::SO => self.set_active_charset(CharsetIndex::G1),
            _ => {}
        }
    }

    /// Write printable chars from `bytes[i..]` onto the cursor line, as `Term::input` would one
    /// at a time: same cells, same row `occ`, same cursor and wrap flag (`Term::input` records
    /// no damage of its own). Stops at a control byte, at the end of the line, and before any
    /// char that needs the per-char path. Returns the new offset and the last char written.
    #[inline(always)]
    fn write_line(&mut self, bytes: &[u8], mut i: usize) -> (usize, Option<char>) {
        let graphemes = self.extra.graphemes;
        let cols = self.term.columns();
        let grid = self.term.grid_mut();
        if grid.cursor.input_needs_wrap {
            return (i, None);
        }
        let line = grid.cursor.point.line;
        let start_col = grid.cursor.point.column.0;
        let mut col = start_col;
        // From inside the margins the line ends at the right one.
        let cols = match self.mode.xt.lr {
            Some((_, r)) if col <= usize::from(r) => usize::from(r) + 1,
            _ => cols,
        };
        let t = &grid.cursor.template;
        let (fg, bg, flags) = (t.fg, t.bg, t.flags);
        let extra = t.extra.clone();
        let row = &mut grid[line];
        let n = bytes.len();
        if graphemes && i < n && bytes[i] >= 0x80 && prev_ends_with_zwj(row, col) {
            return (i, None);
        }
        let mut last = None;
        while col < cols && i < n {
            let b = bytes[i];
            if printable_ascii(b) {
                // Measure first (read-only, so `occ` grows exactly as far as we write).
                let room = (cols - col).min(n - i);
                let cells = &row[Column(col)..Column(col + room)];
                let text = &bytes[i..i + room];
                let mut k = 0;
                let mut plain = extra.is_none();
                while k < room && printable_ascii(text[k]) && !cells[k].flags.intersects(WIDE) {
                    plain &= cells[k].extra.is_none();
                    k += 1;
                }
                if k == 0 {
                    break; // target cell is part of a wide char
                }
                let dst = &mut row[Column(col)..Column(col + k)];
                if plain {
                    // No hyperlink or zero-width data on either side: plain field stores, no
                    // reference counting.
                    for (cell, &b) in dst.iter_mut().zip(&text[..k]) {
                        cell.c = b as char;
                        cell.fg = fg;
                        cell.bg = bg;
                        cell.flags = flags;
                    }
                } else {
                    for (cell, &b) in dst.iter_mut().zip(&text[..k]) {
                        *cell = Cell {
                            c: b as char,
                            fg,
                            bg,
                            flags,
                            extra: extra.clone(),
                        };
                    }
                }
                last = Some(text[k - 1] as char);
                col += k;
                i += k;
                continue;
            }
            if b < 0x80 {
                break; // control byte or DEL
            }
            let Some((c, len)) = decode(bytes, i) else {
                break;
            };
            if ('\u{80}'..='\u{9f}').contains(&c) {
                break; // C1 control: executed, not printed
            }
            if graphemes
                && (crate::grapheme::is_regional_indicator(c)
                    || crate::grapheme::is_emoji_modifier(c))
            {
                break; // may join previous cluster or widen
            }
            match char_width(c) {
                Some(1) => {
                    if row[Column(col)].flags.intersects(WIDE) {
                        break;
                    }
                    row[Column(col)] = Cell {
                        c,
                        fg,
                        bg,
                        flags,
                        extra: extra.clone(),
                    };
                    col += 1;
                }
                Some(2) => {
                    if col + 1 >= cols {
                        break;
                    }
                    let (x, y) = (&row[Column(col)], &row[Column(col + 1)]);
                    if (x.flags | y.flags).intersects(WIDE) {
                        break;
                    }
                    let plain = extra.is_none() && x.extra.is_none() && y.extra.is_none();
                    let pair = &mut row[Column(col)..Column(col + 2)];
                    if plain {
                        pair[0].c = c;
                        pair[0].fg = fg;
                        pair[0].bg = bg;
                        pair[0].flags = flags | Flags::WIDE_CHAR;
                        pair[1].c = ' ';
                        pair[1].fg = fg;
                        pair[1].bg = bg;
                        pair[1].flags = flags | Flags::WIDE_CHAR_SPACER;
                    } else {
                        pair[0] = Cell {
                            c,
                            fg,
                            bg,
                            flags: flags | Flags::WIDE_CHAR,
                            extra: extra.clone(),
                        };
                        pair[1] = Cell {
                            c: ' ',
                            fg,
                            bg,
                            flags: flags | Flags::WIDE_CHAR_SPACER,
                            extra: extra.clone(),
                        };
                    }
                    col += 2;
                }
                _ => break,
            }
            last = Some(c);
            i += len;
        }
        if col > start_col {
            if col > self.extra.line_max {
                self.extra.line_max = col;
            }
            let cursor = &mut grid.cursor;
            if col < cols {
                cursor.point.column = Column(col);
            } else {
                cursor.point.column = Column(cols - 1);
                cursor.input_needs_wrap = true;
            }
        }
        (i, last)
    }
}

impl RunHandler for Counting<'_> {
    fn apc(&mut self, data: &[u8]) {
        crate::graphics::apc(self, data);
    }

    fn dcs_hook(&mut self, params: &[u16], intermediates: &[u8], action: char) {
        // Graphics first: it drops any unfinished sixel, then ignores non-sixel DCS.
        crate::graphics::dcs_hook(self, params, intermediates, action);
        self.mode.xt.rqss = None;
        crate::xterm::rqss_hook(self, intermediates, action);
    }

    fn dcs_put(&mut self, bytes: &[u8]) {
        if !crate::xterm::rqss_put(self, bytes) {
            self.gfx.dcs_put(bytes);
        }
    }

    fn dcs_unhook(&mut self) {
        if !crate::xterm::rqss_unhook(self) {
            crate::graphics::dcs_unhook(self);
        }
    }

    fn dcs_cancel(&mut self) {
        self.mode.xt.rqss = None;
        self.gfx.dcs_cancel();
    }

    /// A few bytes of output could keep the terminal busy with 65,535 characters. After a screenful of the same one
    /// nothing changes on the screen any more but the column of the cursor. Where each of them is dear, because it
    /// moves the rest of the line or is translated, a line is enough.
    fn repeats(&self, n: usize) -> usize {
        let cols = self.term.columns();
        let set = self.term.grid().cursor.charsets[self.mode.active_charset];
        let dear = self.term.mode().contains(TermMode::INSERT)
            || self.mode.xt.special
            || set != StandardCharset::Ascii;
        let rows = if dear { 1 } else { self.term.screen_lines() };
        let most = (cols * rows).max(crate::xterm::REPEATS);
        match n > most {
            true => most + (n - most) % cols,
            false => n,
        }
    }

    fn soft_reset(&mut self) {
        crate::xterm::soft_reset(self);
    }

    fn xtversion(&mut self) {
        crate::xterm::xtversion(self);
    }

    fn dec_device_status(&mut self, arg: u16, id: u16) {
        crate::xterm::dec_device_status(self, arg, id);
    }

    fn ext(&mut self, e: Ext) {
        use crate::{margins, rect, xterm};
        match e {
            Ext::LeftRight(l, r) => margins::set_left_right(self, l, r),
            Ext::SaveMode(m) => xterm::save_mode(self, m),
            Ext::RestoreMode(m) => xterm::restore_mode(self, m),
            Ext::Protect(ps) => rect::decsca(self, ps),
            Ext::Guard(on) => rect::guard(self, on),
            Ext::EraseDisplay(mode) => rect::erase_display(self, mode),
            Ext::EraseLine(mode) => rect::erase_line(self, &mode),
            Ext::EraseRect { rect, selective } => {
                if selective {
                    rect::selective_erase_rect(self, rect);
                } else {
                    rect::erase_rect(self, rect);
                }
            }
            Ext::FillRect(ch, rect) => rect::fill_rect(self, ch, rect),
            Ext::CopyRect(rect, to) => rect::copy_rect(self, rect, to),
            Ext::Columns { n, insert } => {
                let c = margins::pos(self).1;
                margins::shift_columns(self, c, n.into(), insert);
            }
            Ext::BackIndex => margins::back_index(self),
            Ext::ForwardIndex => margins::forward_index(self),
            Ext::National(slot, set) => xterm::designate(self, slot, set),
            Ext::ColumnRelative(n) => xterm::column_relative(self, n.into()),
            Ext::RowRelative(n) => xterm::row_relative(self, n.into()),
        }
    }

    fn single_shift(&mut self, index: alacritty_terminal::vte::ansi::CharsetIndex) {
        crate::xterm::single_shift(self, index);
    }

    fn cell_size_pixels(&mut self) {
        let (w, h) = self.gfx.cell_px;
        self.gfx.reply(format!("\x1b[6;{h};{w}t"));
    }

    fn osc_1337(&mut self, params: &[&[u8]]) {
        crate::graphics::osc_1337(self, params);
    }

    fn xtsmgraphics(&mut self, item: u16, action: u16) {
        crate::graphics::xtsmgraphics(self, item, action);
    }

    fn input_text(&mut self, bytes: &[u8]) -> (usize, Option<char>) {
        if !self.fast_ok() {
            return (0, None);
        }
        let n = bytes.len();
        let mut i = 0;
        let mut last = None;
        while i < n {
            let b = bytes[i];
            if b < 0x20 {
                self.execute_c0(b);
                i += 1;
                continue;
            }
            let (next, l) = self.write_line(bytes, i);
            if l.is_some() {
                last = l;
            }
            i = next;
            if i >= n || bytes[i] < 0x20 {
                continue;
            }
            // The line writer stopped on a char it leaves to `Term::input`.
            if bytes[i] < 0x80 {
                let c = bytes[i] as char;
                self.input(c);
                last = Some(c);
                i += 1;
            } else {
                let Some((c, len)) = decode(bytes, i) else {
                    break; // invalid UTF-8: the parser's error path takes it from here
                };
                // A C1 control is executed by vte, which does nothing for C1 bytes.
                if !('\u{80}'..='\u{9f}').contains(&c) {
                    self.input(c);
                    last = Some(c);
                }
                i += len;
            }
        }
        (i, last)
    }
}
