//! Plain-text capture and replayable snapshots.

use std::io::Write as _;

use alacritty_terminal::grid::{Charsets, Cursor, Dimensions, Grid};
use alacritty_terminal::index::Line;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::{Term, TermMode};
use alacritty_terminal::vte::ansi::{
    CharsetIndex, Color as VColor, CursorShape, NamedColor, StandardCharset,
};

use crate::Listener;
use crate::modestate::ModeState;

/// Graphics placement hooks invoked by [`snapshot`] / [`snapshot_with_mode`].
pub(crate) struct GfxHooks<'a> {
    /// Emitted right after the colour/title prelude, before any content.
    pub prelude: &'a [u8],
    /// Source grid lines (Line.0; negative = history) of the primary grid that carry image placements, sorted.
    pub primary_lines: &'a [i32],
    /// Screen rows of the alternate grid that carry image placements, sorted.
    pub alt_lines: &'a [i32],
    /// Writes the placement commands for one line. Called with the rebuilding terminal's cursor at
    /// column 0 OF THAT LINE, no pending wrap, default scroll region, origin mode off. The bytes it
    /// writes leave the cursor exactly there (they only use CUF, kitty APC with C=1, and CR).
    pub at_line: &'a dyn Fn(i32, bool /* alt */, &mut Vec<u8>),
    /// Emitted at the very end.
    pub trailer: &'a [u8],
}

#[cfg(test)]
fn noop_at_line(_line: i32, _alt: bool, _out: &mut Vec<u8>) {}

#[cfg(test)]
impl GfxHooks<'static> {
    pub(crate) const fn none() -> Self {
        GfxHooks {
            prelude: &[],
            primary_lines: &[],
            alt_lines: &[],
            at_line: &noop_at_line,
            trailer: &[],
        }
    }
}

const SPACERS: Flags = Flags::WIDE_CHAR_SPACER.union(Flags::LEADING_WIDE_CHAR_SPACER);

pub(crate) fn push_row_text(row: &[Cell], out: &mut String) {
    for c in row {
        if c.flags.intersects(SPACERS) {
            continue;
        }
        out.push(c.c);
        if c.extra.is_some()
            && let Some(z) = c.zerowidth()
        {
            out.extend(z.iter());
        }
    }
}

/// A narrow cell whose base is a regional indicator.
fn ri_base(c: &Cell) -> bool {
    crate::grapheme::is_regional_indicator(c.c) && !c.flags.intersects(Flags::WIDE_CHAR | SPACERS)
}

/// A narrow regional indicator with nothing joined to it (half of a flag that never paired).
/// Writing a regional indicator right after it would pair the two (`grapheme::join`).
fn standalone_ri(c: &Cell) -> bool {
    ri_base(c) && (c.extra.is_none() || c.zerowidth().is_none_or(<[char]>::is_empty))
}

/// Cells `i` and `i + 1` would join if written left to right.
fn ri_joins(row: &[Cell], i: usize) -> bool {
    standalone_ri(&row[i]) && row.get(i + 1).is_some_and(ri_base)
}

fn starts_wide(row: &[Cell]) -> bool {
    row.first()
        .is_some_and(|c| c.flags.contains(Flags::WIDE_CHAR))
}

pub(crate) fn wraps(row: &[Cell]) -> bool {
    row.last()
        .is_some_and(|c| c.flags.contains(Flags::WRAPLINE))
}

/// Text of grid lines `from..=to` (grid line numbers: negative = history), wraps joined,
/// trailing blanks per logical line trimmed.
pub(crate) fn text_lines(term: &Term<Listener>, from: i32, to: i32) -> String {
    let grid = term.grid();
    let top = -(grid.history_size() as i32);
    let bottom = grid.screen_lines() as i32 - 1;
    let (from, to) = (from.max(top), to.min(bottom));
    let mut out = String::new();
    let mut line_start = 0;
    let mut l = from;
    while l <= to {
        let row = &grid[Line(l)][..];
        push_row_text(row, &mut out);
        if !wraps(row) || l == to {
            let t = out[line_start..].trim_end().len() + line_start;
            out.truncate(t);
            if l != to {
                out.push('\n');
            }
            line_start = out.len();
        }
        l += 1;
    }
    out
}

/// Logical lines starting in grid lines `from..=to`, each with its absolute first line
/// (`top_abs` + grid line). A line wrapping past `to` is finished, up to 64 more rows. Returns
/// the grid line after the last row read.
pub(crate) fn for_each_line(
    term: &Term<Listener>,
    from: i32,
    to: i32,
    top_abs: i64,
    mut f: impl FnMut(i64, &str),
) -> i32 {
    let grid = term.grid();
    let top = -(grid.history_size() as i32);
    let bottom = grid.screen_lines() as i32 - 1;
    let (from, to) = (from.max(top), to.min(bottom));
    let mut buf = String::new();
    let mut l = from;
    let mut start = from;
    // Inside a logical line that wraps onto the next row.
    let mut open = false;
    while l <= bottom && (l <= to || (open && l <= to + 64)) {
        let row = &grid[Line(l)][..];
        push_row_text(row, &mut buf);
        l += 1;
        open = wraps(row);
        if !open {
            f(top_abs + i64::from(start), buf.trim_end());
            buf.clear();
            start = l;
        }
    }
    if open {
        f(top_abs + i64::from(start), buf.trim_end());
    }
    l
}

pub(crate) fn text(term: &Term<Listener>, scrollback: bool, lines: Option<usize>) -> String {
    let grid = term.grid();
    let top = if scrollback {
        -(grid.history_size() as i32)
    } else {
        0
    };
    let mut s = text_lines(term, top, grid.screen_lines() as i32 - 1);
    let t = s.trim_end().len();
    s.truncate(t);
    if let Some(n) = lines {
        let count = s.lines().count();
        if count > n {
            let mut skip = count - n;
            let mut idx = 0;
            for (i, b) in s.bytes().enumerate() {
                if b == b'\n' {
                    skip -= 1;
                    if skip == 0 {
                        idx = i + 1;
                        break;
                    }
                }
            }
            s.replace_range(..idx, "");
        }
    }
    s
}

pub(crate) fn screen_tail(term: &Term<Listener>, n: usize, out: &mut Vec<String>) {
    let grid = term.grid();
    let rows = grid.screen_lines();
    // Last non-blank row on screen.
    let mut last = rows;
    while last > 0 && grid[Line(last as i32 - 1)].is_clear() {
        last -= 1;
    }
    let first = last.saturating_sub(n);
    let count = last - first;
    out.resize_with(count, String::new);
    out.truncate(count);
    for (i, r) in (first..last).enumerate() {
        let s = &mut out[i];
        s.clear();
        push_row_text(&grid[Line(r as i32)][..], s);
        let t = s.trim_end().len();
        s.truncate(t);
    }
}

// ---- snapshot ---------------------------------------------------------------------------

/// Current SGR pen while emitting.
#[derive(Clone, PartialEq)]
struct Pen {
    fg: VColor,
    bg: VColor,
    ul: Option<VColor>,
    flags: Flags,
}

const ATTR_FLAGS: Flags = Flags::BOLD
    .union(Flags::DIM)
    .union(Flags::ITALIC)
    .union(Flags::ALL_UNDERLINES)
    .union(Flags::INVERSE)
    .union(Flags::HIDDEN)
    .union(Flags::STRIKEOUT);

impl Pen {
    fn default_pen() -> Pen {
        Pen {
            fg: VColor::Named(NamedColor::Foreground),
            bg: VColor::Named(NamedColor::Background),
            ul: None,
            flags: Flags::empty(),
        }
    }
    fn of(c: &Cell) -> Pen {
        Pen {
            fg: c.fg,
            bg: c.bg,
            ul: if c.extra.is_some() {
                c.underline_color()
            } else {
                None
            },
            flags: c.flags & ATTR_FLAGS,
        }
    }
    fn bg_is_default(&self) -> bool {
        self.bg == VColor::Named(NamedColor::Background)
    }
    fn is_default(&self) -> bool {
        *self == Pen::default_pen()
    }
}

fn color_sgr(out: &mut Vec<u8>, c: VColor, base: u8) {
    // base: 30 fg, 40 bg, 50 underline (58/59).
    match c {
        VColor::Named(n) => {
            let i = n as usize;
            if i < 8 {
                let _ = write!(out, "{}", base as usize + i);
            } else if i < 16 && base != 50 {
                let _ = write!(out, "{}", base as usize + 60 + i - 8);
            } else if i < 16 {
                let _ = write!(out, "58;5;{i}");
            } else {
                match (n, base) {
                    (NamedColor::Foreground, 30) | (NamedColor::Background, 40) => {
                        let _ = write!(out, "{}", base + 9);
                    }
                    (_, 50) => out.extend_from_slice(b"59"),
                    // Odd combinations (fg = Background colour etc.): closest is default.
                    _ => {
                        let _ = write!(out, "{}", base + 9);
                    }
                }
            }
        }
        VColor::Indexed(i) => {
            let _ = write!(out, "{};5;{i}", base + 8);
        }
        VColor::Spec(rgb) => {
            let _ = write!(out, "{};2;{};{};{}", base + 8, rgb.r, rgb.g, rgb.b);
        }
    }
}

fn underline_code(f: Flags) -> Option<&'static [u8]> {
    if f.contains(Flags::UNDERCURL) {
        Some(b"4:3")
    } else if f.contains(Flags::DOUBLE_UNDERLINE) {
        Some(b"21")
    } else if f.contains(Flags::DOTTED_UNDERLINE) {
        Some(b"4:4")
    } else if f.contains(Flags::DASHED_UNDERLINE) {
        Some(b"4:5")
    } else if f.contains(Flags::UNDERLINE) {
        Some(b"4")
    } else {
        None
    }
}

/// Emit the SGR that moves `cur` to `want`.
fn set_pen(out: &mut Vec<u8>, cur: &mut Pen, want: &Pen) {
    if cur == want {
        return;
    }
    out.extend_from_slice(b"\x1b[");
    let mut first = true;
    let mut sep = |out: &mut Vec<u8>| {
        if !first {
            out.push(b';');
        }
        first = false;
    };
    let removed = cur.flags & !want.flags;
    let reset = !removed.is_empty() || (cur.ul.is_some() && want.ul.is_none());
    let mut base = if reset {
        sep(out);
        out.push(b'0');
        Pen::default_pen()
    } else {
        cur.clone()
    };
    let add = want.flags & !base.flags;
    let ul_changed = (want.flags & Flags::ALL_UNDERLINES) != (base.flags & Flags::ALL_UNDERLINES);
    for (f, code) in [
        (Flags::BOLD, &b"1"[..]),
        (Flags::DIM, b"2"),
        (Flags::ITALIC, b"3"),
        (Flags::INVERSE, b"7"),
        (Flags::HIDDEN, b"8"),
        (Flags::STRIKEOUT, b"9"),
    ] {
        if add.contains(f) {
            sep(out);
            out.extend_from_slice(code);
        }
    }
    if ul_changed && let Some(code) = underline_code(want.flags) {
        sep(out);
        out.extend_from_slice(code);
    }
    if base.fg != want.fg {
        sep(out);
        color_sgr(out, want.fg, 30);
    }
    if base.bg != want.bg {
        sep(out);
        color_sgr(out, want.bg, 40);
    }
    if base.ul != want.ul
        && let Some(c) = want.ul
    {
        sep(out);
        color_sgr(out, c, 50);
    }
    out.push(b'm');
    base = want.clone();
    *cur = base;
}

fn cell_is_blank(c: &Cell) -> bool {
    c.c == ' '
        && c.extra.is_none()
        && c.flags.is_empty()
        && c.fg == VColor::Named(NamedColor::Foreground)
        && c.bg == VColor::Named(NamedColor::Background)
}

struct Emitter {
    out: Vec<u8>,
    pen: Pen,
    link: Option<(String, String)>,
    charsets: Charsets,
    active_charset: CharsetIndex,
    /// A soft-wrapped row ends in a tab-marked cell: the mark is put back (see
    /// [`Emitter::put_carried_tab`]) once the next row's first write has set the row's WRAPLINE.
    deferred_tab: bool,
    /// The row just emitted soft-wraps and ends in a lone regional indicator: the next row's
    /// first write, if it is one too, must not pair with it ([`Emitter::row`]).
    ri_carry: bool,
    /// ESC 7 was used while emitting content, so the saved cursor must be emitted even when it
    /// is the default one.
    saved_clobbered: bool,
    /// Screen rows of the terminal being rebuilt.
    rows: usize,
}

impl Emitter {
    fn set_link(&mut self, want: Option<(String, String)>) {
        if self.link == want {
            return;
        }
        match &want {
            Some((id, uri)) => {
                let _ = write!(self.out, "\x1b]8;id={id};{uri}\x1b\\");
            }
            None => self.out.extend_from_slice(b"\x1b]8;;\x1b\\"),
        }
        self.link = want;
    }

    fn set_charsets(&mut self, want: Charsets) {
        for idx in [
            CharsetIndex::G0,
            CharsetIndex::G1,
            CharsetIndex::G2,
            CharsetIndex::G3,
        ] {
            if self.charsets[idx] != want[idx] {
                emit_charset_designation(&mut self.out, idx, want[idx]);
                self.charsets[idx] = want[idx];
            }
        }
    }

    fn set_active_charset(&mut self, want: CharsetIndex) {
        if self.active_charset != want {
            emit_active_charset(&mut self.out, want);
            self.active_charset = want;
        }
    }

    /// Ensure the active charset maps ASCII bytes literally before writing cell text.
    fn ensure_ascii_active(&mut self) {
        if self.charsets[self.active_charset] != StandardCharset::Ascii {
            if self.charsets[CharsetIndex::G0] == StandardCharset::Ascii {
                self.set_active_charset(CharsetIndex::G0);
            } else {
                self.set_active_charset(CharsetIndex::G0);
                emit_charset_designation(&mut self.out, CharsetIndex::G0, StandardCharset::Ascii);
                self.charsets[CharsetIndex::G0] = StandardCharset::Ascii;
            }
        }
    }

    fn cell_link(c: &Cell) -> Option<(String, String)> {
        c.extra.as_ref()?;
        c.hyperlink()
            .map(|h| (h.id().to_owned(), h.uri().to_owned()))
    }

    fn put_cell(&mut self, c: &Cell) {
        set_pen(&mut self.out, &mut self.pen, &Pen::of(c));
        self.set_link(Self::cell_link(c));
        let mut b = [0u8; 4];
        self.out
            .extend_from_slice(c.c.encode_utf8(&mut b).as_bytes());
        if c.extra.is_some()
            && let Some(z) = c.zerowidth()
        {
            for ch in z {
                self.out
                    .extend_from_slice(ch.encode_utf8(&mut b).as_bytes());
            }
        }
    }

    /// Write `c` into the last column (the cursor is there, without a pending wrap). A cluster
    /// left narrow there was written with DECAWM off, where lb_term does not widen it; replayed
    /// with autowrap on it would widen and wrap, so autowrap is off for that one write.
    ///
    /// A lone regional indicator whose left neighbour is another one would pair with it. It is
    /// written over a blank placeholder in the same cell instead, with autowrap off: with the
    /// wrap pending, the cell the cursor is on counts as the left neighbour, and the write
    /// overwrites it.
    fn put_last_cell(&mut self, row: &[Cell], i: usize) {
        let c = &row[i];
        let narrow_cluster = !c.flags.contains(Flags::WIDE_CHAR)
            && c.extra.is_some()
            && c.zerowidth().is_some_and(|z| !z.is_empty());
        let ri_pair = i > 0 && ri_joins(row, i - 1);
        if narrow_cluster || ri_pair {
            self.out.extend_from_slice(b"\x1b[?7l");
        }
        if ri_pair {
            // Only the attributes: a blank that kept the cluster's zero-width chars would print
            // them (a lone `🇷`), and the real cell would then pair with it.
            let mut blank = c.clone();
            blank.c = ' ';
            blank.extra = None;
            self.put_cell(&blank);
        }
        self.put_cell(c);
        if narrow_cluster || ri_pair {
            self.out.extend_from_slice(b"\x1b[?7h");
        }
    }

    /// Emit one grid row. `pending`: the previous row soft-wrapped into this one, so the first
    /// character must be written at column 0 without moving the cursor (that write performs the
    /// wrap). `next_starts_wide`: the next row begins with a wide char (for leading spacers).
    fn row(&mut self, row: &[Cell], mut pending: bool, next_starts_wide: bool) {
        let cols = row.len();
        // A tab mark deferred by the previous row, put back after this row's first write.
        let mut carry_tab = std::mem::take(&mut self.deferred_tab);
        let wrapped = wraps(row);
        let ri_after_wrap = std::mem::take(&mut self.ri_carry);
        self.ri_carry = wrapped && row.last().is_some_and(standalone_ri);
        // Last significant column.
        let mut end = cols;
        if !wrapped {
            while end > 0 && cell_is_blank(&row[end - 1]) {
                end -= 1;
            }
        }
        let mut col = 0; // our cursor column (usize::MAX = unknown)
        let mut i = 0;
        while i < end {
            let c = &row[i];
            if pending && i == 0 && ri_after_wrap && ri_base(c) && cols > 1 {
                // The wrap is pending on a lone regional indicator: written now, this one would
                // pair with it across the rows. A default blank performs the wrap; the row is
                // then written like any other, from column 0, where nothing precedes it.
                self.put_cell(&Cell::default());
                self.put_carried_tab(&mut carry_tab, cols);
                self.out.extend_from_slice(b"\x1b[1G");
                pending = false;
            }
            let first_after_wrap = pending && i == 0;
            if c.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER)
                && i + 1 == cols
                && next_starts_wide
                && !first_after_wrap
            {
                // The wide char that did not fit starts the next row: park the cursor here; writing
                // it recreates this spacer and the wrap.
                if col != i {
                    self.move_to(col, i);
                }
                return;
            }
            if c.flags.contains(Flags::WIDE_CHAR_SPACER)
                && i > 0
                && row[i - 1].flags.contains(Flags::WIDE_CHAR)
            {
                if c.c == '\t' {
                    // A tab passed over the spacer and marked it.
                    self.tab_mark(i, cols, wrapped);
                    col = usize::MAX;
                }
                i += 1;
                continue;
            }
            // An orphan spacer a tab marked is shown as nothing; replay it as a blank.
            let is_tab = c.c == '\t' && !c.flags.intersects(SPACERS);
            if !is_tab && !first_after_wrap && cell_is_blank(c) && !(wrapped && i + 1 == cols) {
                i += 1;
                continue;
            }
            if !first_after_wrap && ri_joins(row, i) {
                // Two separate regional indicators side by side (left so by DECAWM off or by
                // overwriting): written left to right they would join into one flag. Write the
                // run right to left, so each one's left neighbour is still blank.
                let mut last = i + 1;
                while last + 1 < cols && ri_joins(row, last) {
                    last += 1;
                }
                for j in (i..=last).rev() {
                    let _ = write!(self.out, "\x1b[{}G", j + 1);
                    if j + 1 == cols {
                        self.put_last_cell(row, j);
                    } else {
                        self.put_cell(&row[j]);
                    }
                }
                // The cursor is at i + 1, but the cells after it are written: never move over
                // them with spaces.
                col = usize::MAX;
                if wrapped && last + 1 == cols {
                    // The next row's first write must find the wrap pending in the last column.
                    let _ = write!(self.out, "\x1b[{cols}G");
                    self.put_last_cell(row, cols - 1);
                }
                i = last + 1;
                continue;
            }
            if !first_after_wrap && col != i {
                self.move_to(col, i);
            }
            let orphan_wide = c.flags.contains(Flags::WIDE_CHAR)
                && !row
                    .get(i + 1)
                    .is_some_and(|n| n.flags.contains(Flags::WIDE_CHAR_SPACER));
            if is_tab {
                // A tab only replaces the character of a blank cell: write the cell as a blank
                // first (keeps its colours and marks), step back, then replay the tab.
                let mut blank = c.clone();
                blank.c = ' ';
                self.put_cell(&blank);
                if first_after_wrap && !Pen::of(c).bg_is_default() && cols > 1 {
                    // Same BCE clean-up as below, before the tab moves the cursor.
                    set_pen(&mut self.out, &mut self.pen, &Pen::default_pen());
                    self.out.extend_from_slice(b"\x1b[K");
                }
                self.tab_mark(i, cols, wrapped);
                col = usize::MAX;
            } else if orphan_wide && i + 1 == cols && !wrapped && Self::wide_at_end_ok(row) {
                self.wide_at_end(row);
                col = usize::MAX;
            } else if c.flags.intersects(SPACERS) || (orphan_wide && i + 1 == cols) {
                // Unrepresentable leftovers (orphan spacers, or a wide char pushed into the last
                // column by ICH, which no write can place): keep the cell as a blank.
                let mut blank = c.clone();
                blank.c = ' ';
                blank
                    .flags
                    .remove(SPACERS | Flags::WRAPLINE | Flags::WIDE_CHAR);
                self.put_cell(&blank);
                col = i + 1;
            } else {
                if i + 1 == cols && !first_after_wrap {
                    self.put_last_cell(row, i);
                } else {
                    self.put_cell(c);
                }
                col = if orphan_wide {
                    // A wide char without its spacer (left by ICH/DCH): the emulator just wrote a
                    // spacer at i + 1. Insert a blank before it and delete it, so the wide char
                    // stays and the next cells can be written without clearing it.
                    set_pen(&mut self.out, &mut self.pen, &Pen::default_pen());
                    self.set_link(None);
                    let _ = write!(self.out, "\x1b[{}G\x1b[@", i + 2);
                    if i + 2 < cols {
                        let _ = write!(self.out, "\x1b[{}G\x1b[P", i + 3);
                    }
                    usize::MAX
                } else if c.flags.contains(Flags::WIDE_CHAR) {
                    if row.get(i + 1).is_some_and(|n| n.c == '\t') {
                        // A tab passed over the spacer and marked it.
                        self.tab_mark(i + 1, cols, wrapped);
                        usize::MAX
                    } else {
                        i + 2
                    }
                } else {
                    i + 1
                };
            }
            if first_after_wrap {
                pending = false;
                // The wrap may have scrolled and filled the new row with this cell's background
                // (BCE); clear the rest of the row with the default pen.
                let w = if c.flags.contains(Flags::WIDE_CHAR) {
                    2
                } else {
                    1
                };
                if !Pen::of(c).bg_is_default() && cols > w && !is_tab {
                    set_pen(&mut self.out, &mut self.pen, &Pen::default_pen());
                    self.out.extend_from_slice(b"\x1b[K");
                }
                self.put_carried_tab(&mut carry_tab, cols);
            }
            i += if c.flags.contains(Flags::WIDE_CHAR) && !orphan_wide {
                2
            } else {
                1
            };
        }
        if pending {
            // Empty row after a wrap: one blank to make the wrap happen.
            let blank = Cell::default();
            self.put_cell(&blank);
            self.put_carried_tab(&mut carry_tab, cols);
        }
        if carry_tab {
            // No write wrapped into this row (should not happen): keep the mark for later.
            self.deferred_tab = true;
        }
    }

    /// Mark cell `i` (already written as a blank) with a tab. On the last cell of a soft-wrapped
    /// row the tab would leave the cursor there without the pending wrap the next row needs to
    /// set WRAPLINE, so the mark is put back after that write instead. On a one-row screen the
    /// row has scrolled away by then: the mark is dropped and the wrap kept (writing the tab
    /// cancelled the wrap, so the next row's text overwrote this cell and the wrap was lost).
    fn tab_mark(&mut self, i: usize, cols: usize, wrapped: bool) {
        if wrapped && i + 1 == cols {
            if self.rows > 1 {
                self.deferred_tab = true;
            }
        } else {
            let _ = write!(self.out, "\x1b[{}G\t", i + 1);
        }
    }

    /// Put back the tab mark of the previous row's last cell (cursor: just after the first write
    /// on the row below it). Saving and restoring the cursor keeps its position, pending wrap,
    /// pen and charsets.
    fn put_carried_tab(&mut self, carry: &mut bool, cols: usize) {
        if std::mem::take(carry) {
            let _ = write!(self.out, "\x1b7\x1b[A\x1b[{cols}G\t\x1b8");
            self.saved_clobbered = true;
        }
    }

    /// The last row ended in a deferred tab mark with no row after it: mark it now (the
    /// cursor is still on that row; its pending wrap is restored with the cursor state later).
    fn flush_deferred_tab(&mut self, cols: usize) {
        if std::mem::take(&mut self.deferred_tab) {
            let _ = write!(self.out, "\x1b[{cols}G\t");
        }
    }

    /// Whether [`Self::wide_at_end`] can rebuild this row's last cell. Writing the wide char at
    /// `cols - 2` overwrites that cell; when it is a wide char's spacer at column 1, alacritty
    /// would also drop the previous row's leading spacer, so that layout is left to the fallback.
    fn wide_at_end_ok(row: &[Cell]) -> bool {
        let cols = row.len();
        if cols < 2 {
            return false;
        }
        let x = &row[cols - 2];
        !(x.flags.intersects(SPACERS | Flags::WIDE_CHAR) && cols - 2 <= 1)
    }

    /// Recreate a wide char sitting alone in the last column (ICH pushed its spacer off the row;
    /// no write can put a wide char there). Called after cells `0..cols - 1` were written: write
    /// the wide char one column early (its spacer lands in the last column), insert one blank
    /// before it so it slides into the last column and the spacer falls off, then rewrite the
    /// cell that the early write clobbered (and its wide char, if it was a spacer).
    fn wide_at_end(&mut self, row: &[Cell]) {
        let cols = row.len();
        let w = &row[cols - 1];
        let x = &row[cols - 2];
        let _ = write!(self.out, "\x1b[{}G", cols - 1);
        self.put_cell(w);
        set_pen(&mut self.out, &mut self.pen, &Pen::default_pen());
        self.set_link(None);
        let _ = write!(self.out, "\x1b[{}G\x1b[@", cols - 1);
        if x.flags.contains(Flags::WIDE_CHAR_SPACER)
            && cols >= 3
            && row[cols - 3].flags.contains(Flags::WIDE_CHAR)
        {
            let _ = write!(self.out, "\x1b[{}G", cols - 2);
            self.put_cell(&row[cols - 3].clone());
        } else if x.c == '\t' && !x.flags.intersects(SPACERS) {
            let mut blank = x.clone();
            blank.c = ' ';
            self.put_cell(&blank);
            let _ = write!(self.out, "\x1b[{}G\t", cols - 1);
        } else if !cell_is_blank(x) {
            let mut cell = x.clone();
            // A spacer without its wide char, or a second orphan wide char (writing it would
            // put its spacer over the last column): keep it as a blank.
            if cell.flags.intersects(SPACERS | Flags::WIDE_CHAR) {
                cell.c = ' ';
                cell.flags
                    .remove(SPACERS | Flags::WRAPLINE | Flags::WIDE_CHAR);
            }
            self.put_cell(&cell);
        }
    }

    /// Move from column `from` (usize::MAX = unknown) to `to` within the row.
    fn move_to(&mut self, from: usize, to: usize) {
        if from != usize::MAX && to > from {
            let gap = to - from;
            if gap <= 3 && self.pen.is_default() && self.link.is_none() {
                for _ in 0..gap {
                    self.out.push(b' ');
                }
            } else {
                let _ = write!(self.out, "\x1b[{gap}C");
            }
        } else {
            let _ = write!(self.out, "\x1b[{}G", to + 1);
        }
    }
}

/// Column to rewrite to recreate `input_needs_wrap` at the end of `row`, if representable.
fn pending_wrap_cell(row: &[Cell]) -> Option<usize> {
    let last = row.len().checked_sub(1)?;
    let c = &row[last];
    let wide_at = if c.flags.contains(Flags::WIDE_CHAR_SPACER) && last > 0 {
        last - 1
    } else {
        last
    };
    let cell = &row[wide_at];
    let ok = if wide_at == last {
        !c.flags.intersects(SPACERS | Flags::WIDE_CHAR) && c.c != '\t'
    } else {
        cell.flags.contains(Flags::WIDE_CHAR)
    };
    ok.then_some(wide_at)
}

fn emit_charset_designation(out: &mut Vec<u8>, idx: CharsetIndex, cs: StandardCharset) {
    let slot = match idx {
        CharsetIndex::G0 => b'(',
        CharsetIndex::G1 => b')',
        CharsetIndex::G2 => b'*',
        CharsetIndex::G3 => b'+',
    };
    let code = match cs {
        StandardCharset::Ascii => b'B',
        StandardCharset::SpecialCharacterAndLineDrawing => b'0',
    };
    out.extend_from_slice(&[0x1b, slot, code]);
}

fn emit_active_charset(out: &mut Vec<u8>, idx: CharsetIndex) {
    match idx {
        CharsetIndex::G0 => out.push(0x0f), // SI
        CharsetIndex::G1 => out.push(0x0e), // SO
        // vte 0.15 only parses SI (G0) and SO (G1); G2/G3 cannot be invoked via a byte stream.
        CharsetIndex::G2 | CharsetIndex::G3 => {}
    }
}

fn emit_tabs(out: &mut Vec<u8>, mode: &ModeState) {
    if mode.has_default_tabs() {
        return;
    }
    out.extend_from_slice(b"\x1b[3g");
    let mut moved = false;
    for (col, &set) in mode.tabs.iter().enumerate() {
        if set {
            let _ = write!(out, "\x1b[{}G\x1bH", col + 1);
            moved = true;
        }
    }
    if moved {
        out.extend_from_slice(b"\x1b[1;1H");
    }
}

fn emit_scroll_region(out: &mut Vec<u8>, mode: &ModeState) {
    if mode.has_default_scroll_region() {
        return;
    }
    let top = mode.scroll_region.start + 1;
    let bot = if mode.scroll_region.end > mode.scroll_region.start {
        mode.scroll_region.end
    } else {
        // Alacritty clamps both start and end to screen_lines when top > screen_lines.
        top + 1
    };
    let _ = write!(out, "\x1b[{top};{bot}r");
}

fn cursor_is_default(c: &Cursor<Cell>) -> bool {
    c.point.line.0 == 0
        && c.point.column.0 == 0
        && !c.input_needs_wrap
        && c.charsets == Charsets::default()
        && Pen::of(&c.template).is_default()
        && Emitter::cell_link(&c.template).is_none()
}

/// Emit history + screen of `grid` (primary screen layout: rows flow, scrolling into history).
fn emit_flow(
    e: &mut Emitter,
    grid: &Grid<Cell>,
    gfx: &GfxHooks<'_>,
    cold: Option<(&crate::cold::Cold, i64)>,
) {
    let top = -(grid.history_size() as i32);
    let rows = grid.screen_lines() as i32;
    // Cold rows go first, like the oldest history rows (no images live in them).
    let (pre, cold_pending) = match cold {
        Some((c, hot_first)) if !c.is_empty() => emit_cold(e, grid, c, hot_first),
        _ => (0, false),
    };
    // Without history, trailing blank screen rows need not be written.
    let mut bottom = rows - 1;
    if grid.history_size() == 0 && pre == 0 {
        while bottom >= 0 && grid[Line(bottom)][..].iter().all(cell_is_blank) {
            bottom -= 1;
        }
        bottom = bottom.max(0);
        // A soft-wrapped last row needs its (blank) continuation row to recreate the wrap.
        while bottom < rows - 1 && wraps(&grid[Line(bottom)][..]) {
            bottom += 1;
        }
    }
    let primary = gfx.primary_lines;
    let mut gfx_idx = 0;
    while gfx_idx < primary.len() && primary[gfx_idx] < top {
        gfx_idx += 1;
    }
    let mut pending = cold_pending;
    let mut l = top;
    while l <= bottom {
        let row = &grid[Line(l)][..];
        e.row(
            row,
            pending,
            l < bottom && starts_wide(&grid[Line(l + 1)][..]),
        );
        pending = wraps(row);
        // Flush any image line that would scroll off the top of the screen when advancing to l+1
        // (long soft-wrap chains or 1-row terminals).
        if l != bottom && gfx_idx < primary.len() && (l + 1) - primary[gfx_idx] >= rows {
            let cur_screen_row = ((l - top) as usize + pre).min(rows as usize - 1);
            let screen_top = l - cur_screen_row as i32;
            let old_pen = e.pen.clone();
            let old_link = e.link.clone();
            while gfx_idx < primary.len() && (l + 1) - primary[gfx_idx] >= rows {
                let p = primary[gfx_idx];
                gfx_idx += 1;
                if p < screen_top || p > l {
                    continue;
                }
                let _ = write!(e.out, "\x1b[{};1H", p - screen_top + 1);
                (gfx.at_line)(p, false, &mut e.out);
            }
            if pending {
                if let Some(wide_at) = pending_wrap_cell(row) {
                    let _ = write!(e.out, "\x1b[{};{}H", cur_screen_row + 1, wide_at + 1);
                    e.put_last_cell(row, wide_at);
                } else {
                    let _ = write!(e.out, "\x1b[{};{}H", cur_screen_row + 1, row.len());
                }
                set_pen(&mut e.out, &mut e.pen, &old_pen);
                e.set_link(old_link);
            } else {
                // Non-pending flush (rows == 1 or end of a long soft-wrap chain): return to column
                // 0 of the line just written.
                let _ = write!(e.out, "\x1b[{};1H", cur_screen_row + 1);
            }
        }
        if !pending && l != bottom {
            if !e.pen.is_default() && !(e.pen.bg == VColor::Named(NamedColor::Background)) {
                // Avoid painting the next line with the bg colour on scroll (BCE).
                set_pen(&mut e.out, &mut e.pen, &Pen::default_pen());
            }
            e.out.extend_from_slice(b"\r\n");
            // Cursor is now at column 0 of fresh line l + 1 with no pending wrap.
            while gfx_idx < primary.len() && primary[gfx_idx] <= l {
                let p = primary[gfx_idx];
                gfx_idx += 1;
                let up = (l + 1) - p;
                let _ = write!(e.out, "\x1b[{up}A");
                (gfx.at_line)(p, false, &mut e.out);
                let _ = write!(e.out, "\x1b[{up}B\r");
            }
        }
        l += 1;
    }
    e.flush_deferred_tab(grid.columns());
    // Visit any remaining image lines still on the rebuilding terminal's screen.
    if gfx_idx < primary.len() {
        let total = bottom - top + 1 + pre as i32;
        let screen_origin = if total >= rows {
            bottom - (rows - 1)
        } else {
            top
        };
        while gfx_idx < primary.len() {
            let p = primary[gfx_idx];
            gfx_idx += 1;
            if p >= screen_origin && p < rows {
                let _ = write!(e.out, "\x1b[{};1H", p - screen_origin + 1);
                (gfx.at_line)(p, false, &mut e.out);
            }
        }
    }
}

/// Emit the cold rows (oldest first) as flowing lines; returns how many were written. Ends
/// like a finished history row: on a fresh line, or pending a soft wrap into the hot top.
fn emit_cold(
    e: &mut Emitter,
    grid: &Grid<Cell>,
    cold: &crate::cold::Cold,
    hot_first: i64,
) -> (usize, bool) {
    let cols = grid.columns();
    let hot_top_wide = grid.history_size() + grid.screen_lines() > 0
        && starts_wide(&grid[Line(-(grid.history_size() as i32))][..]);
    let mut prev: Option<Vec<Cell>> = None;
    let mut pending = false;
    let mut n = 0;
    let put = |e: &mut Emitter, row: &[Cell], next_wide: bool, pending: &mut bool| {
        e.row(row, *pending, next_wide);
        *pending = wraps(row);
        if !*pending {
            if !e.pen.is_default() && !(e.pen.bg == VColor::Named(NamedColor::Background)) {
                set_pen(&mut e.out, &mut e.pen, &Pen::default_pen());
            }
            e.out.extend_from_slice(b"\r\n");
        }
    };
    cold.rows(cold.first_abs(), hot_first, cols, |_, cells| {
        if let Some(p) = prev.as_mut() {
            put(e, p, starts_wide(cells), &mut pending);
            p.clear();
            p.extend_from_slice(cells);
        } else {
            prev = Some(cells.to_vec());
        }
        n += 1;
    });
    if let Some(p) = prev {
        put(e, &p, hot_top_wide, &mut pending);
    }
    (n, pending)
}

/// Emit a screen with absolute positioning (alternate screen).
fn emit_screen(e: &mut Emitter, grid: &Grid<Cell>) {
    set_pen(&mut e.out, &mut e.pen, &Pen::default_pen());
    e.out.extend_from_slice(b"\x1b[H\x1b[2J");
    let rows = grid.screen_lines() as i32;
    let mut pending = false;
    for l in 0..rows {
        let row = &grid[Line(l)][..];
        if !pending {
            if row.iter().all(cell_is_blank) {
                continue;
            }
            let _ = write!(e.out, "\x1b[{};1H", l + 1);
        }
        e.row(
            row,
            pending,
            l + 1 < rows && starts_wide(&grid[Line(l + 1)][..]),
        );
        pending = wraps(row) && l + 1 < rows;
    }
    e.flush_deferred_tab(grid.columns());
}

/// A row whose last cell can be rewritten to set a pending wrap, and from which vertical steps
/// that keep the pending wrap reach `line`: used when `line` itself soft-wraps, because
/// rewriting its own last cell would clear `WRAPLINE` (a cursor moved by `RI`, or rows scrolled
/// under it, keeps its pending wrap on a wrapped row). Returns `(row, cell, steps)`, `steps > 0`
/// meaning `RI` upwards from a row below, `steps < 0` meaning `LF` downwards from a row above.
/// No step may scroll (`RI` at the region top, `LF` at its bottom), and with origin mode on the
/// row must lie inside the region (`CUP` clamps to it).
fn pending_wrap_via_steps(
    grid: &Grid<Cell>,
    line: usize,
    region: &std::ops::Range<usize>,
    origin: bool,
) -> Option<(usize, usize, isize)> {
    let rows = grid.screen_lines();
    let mut k = line + 1;
    while k < rows {
        if region.start == k || (origin && k >= region.end) {
            break;
        }
        let row = &grid[Line(k as i32)][..];
        // A wrapped row would lose its WRAPLINE, except the bottom row, whose WRAPLINE no
        // replay recreates anyway (nothing follows it on screen).
        if (!wraps(row) || k + 1 == rows)
            && let Some(w) = pending_wrap_cell(row)
        {
            return Some((k, w, (k - line) as isize));
        }
        k += 1;
    }
    let mut k = line;
    while k > 0 {
        k -= 1;
        if region.end == k + 1 || (origin && k < region.start) {
            break;
        }
        let row = &grid[Line(k as i32)][..];
        if !wraps(row)
            && let Some(w) = pending_wrap_cell(row)
        {
            return Some((k, w, -((line - k) as isize)));
        }
    }
    None
}

fn emit_cursor_state(
    e: &mut Emitter,
    grid: &Grid<Cell>,
    cursor: &Cursor<Cell>,
    origin_start: Option<usize>,
    region: &std::ops::Range<usize>,
) -> bool {
    let p = cursor.point;
    let cols = grid.columns();
    let rows = grid.screen_lines();
    let tpl = &cursor.template;
    let cup_row = if let Some(region_start) = origin_start {
        (p.line.0.max(0) as usize).saturating_sub(region_start) + 1
    } else {
        p.line.0.max(0) as usize + 1
    };
    let mut done = false;
    if cursor.input_needs_wrap
        && p.column.0 + 1 == cols
        && p.line.0 >= 0
        && (p.line.0 as usize) < rows
        && wraps(&grid[p.line][..])
        && let Some((k, wide_at, steps)) =
            pending_wrap_via_steps(grid, p.line.0 as usize, region, origin_start.is_some())
    {
        let row = &grid[Line(k as i32)][..];
        e.ensure_ascii_active();
        let k_row = (cup_row as isize + steps) as usize;
        let _ = write!(e.out, "\x1b[{k_row};{}H", wide_at + 1);
        e.put_last_cell(row, wide_at);
        let step: &[u8] = if steps > 0 { b"\x1bM" } else { b"\n" };
        for _ in 0..steps.unsigned_abs() {
            e.out.extend_from_slice(step);
        }
        // The row keeps its WRAPLINE: no WRAPLINE fix-up is needed by the caller.
        set_pen(&mut e.out, &mut e.pen, &Pen::of(tpl));
        e.set_link(Emitter::cell_link(tpl));
        e.set_charsets(cursor.charsets);
        return false;
    }
    if cursor.input_needs_wrap
        && p.column.0 + 1 == cols
        && p.line.0 >= 0
        && (p.line.0 as usize) < rows
    {
        let row = &grid[p.line][..];
        if let Some(wide_at) = pending_wrap_cell(row) {
            e.ensure_ascii_active();
            let _ = write!(e.out, "\x1b[{cup_row};{}H", wide_at + 1);
            e.put_last_cell(row, wide_at);
            done = true;
        }
    }
    if !done {
        let _ = write!(e.out, "\x1b[{cup_row};{}H", p.column.0 + 1);
    }
    set_pen(&mut e.out, &mut e.pen, &Pen::of(tpl));
    e.set_link(Emitter::cell_link(tpl));
    e.set_charsets(cursor.charsets);
    done
}

/// Restore `cursor` when `ORIGIN` mode is active and `cursor.point.line` lies outside
/// `scroll_region` (on the same side as `saved_cursor`). `CUP` would clamp to the region, so
/// recall `saved_cursor` and step vertically with `LF`/`RI` and horizontally with `CR`/`CUF`.
fn emit_cursor_outside_region(e: &mut Emitter, grid: &Grid<Cell>, cursor: &Cursor<Cell>) {
    let saved = &grid.saved_cursor;
    let saved_line = saved.point.line.0.max(0) as usize;
    let cur_line = cursor.point.line.0.max(0) as usize;
    e.out.extend_from_slice(b"\x1b8");
    e.pen = Pen::of(&saved.template);
    e.link = Emitter::cell_link(&saved.template);
    e.charsets = saved.charsets;
    if cur_line > saved_line {
        for _ in 0..(cur_line - saved_line) {
            e.out.push(b'\n');
        }
    } else if cur_line < saved_line {
        for _ in 0..(saved_line - cur_line) {
            e.out.extend_from_slice(b"\x1bM");
        }
    }
    let cols = grid.columns();
    let rows = grid.screen_lines();
    let mut done = false;
    if cursor.input_needs_wrap && cursor.point.column.0 + 1 == cols && cur_line < rows {
        let row = &grid[cursor.point.line][..];
        if let Some(wide_at) = pending_wrap_cell(row) {
            e.ensure_ascii_active();
            e.out.push(b'\r');
            if wide_at > 0 {
                let _ = write!(e.out, "\x1b[{wide_at}C");
            }
            e.put_last_cell(row, wide_at);
            done = true;
        }
    }
    if !done {
        e.out.push(b'\r');
        if cursor.point.column.0 > 0 {
            let _ = write!(e.out, "\x1b[{}C", cursor.point.column.0);
        }
    }
    set_pen(&mut e.out, &mut e.pen, &Pen::of(&cursor.template));
    e.set_link(Emitter::cell_link(&cursor.template));
    e.set_charsets(cursor.charsets);
}

/// `saved_origin`: DECSC also saved DECOM (xterm; `xterm.rs`). The replay's region is still the
/// full screen here, so with DECOM on CUP stays absolute.
fn emit_saved_cursor(e: &mut Emitter, grid: &Grid<Cell>, saved_origin: bool) {
    if cursor_is_default(&grid.saved_cursor) && !e.saved_clobbered && !saved_origin {
        return;
    }
    let full = 0..grid.screen_lines();
    if saved_origin {
        e.out.extend_from_slice(b"\x1b[?6h");
    }
    let origin_start = saved_origin.then_some(0);
    let rewrote_wrap = emit_cursor_state(e, grid, &grid.saved_cursor, origin_start, &full);
    e.out.extend_from_slice(b"\x1b7");
    if saved_origin {
        e.out.extend_from_slice(b"\x1b[?6l");
    }
    // Rewriting row[last] to set input_needs_wrap clears WRAPLINE; restore it if the row wrapped.
    if rewrote_wrap {
        let p = grid.saved_cursor.point;
        let rows = grid.screen_lines() as i32;
        if p.line.0 >= 0 && p.line.0 + 1 < rows && wraps(&grid[p.line][..]) {
            let next_row = &grid[Line(p.line.0 + 1)][..];
            if let Some(first) = next_row.first() {
                let wide_ok = !first.flags.contains(Flags::WIDE_CHAR)
                    || next_row
                        .get(1)
                        .is_some_and(|n| n.flags.contains(Flags::WIDE_CHAR_SPACER));
                if wide_ok && !first.flags.intersects(SPACERS) {
                    e.ensure_ascii_active();
                    if first.c == '\t' {
                        let mut blank = first.clone();
                        blank.c = ' ';
                        e.put_cell(&blank);
                        e.out.extend_from_slice(b"\x1b[1G\t");
                    } else {
                        e.put_cell(first);
                    }
                }
            }
        }
    }
}

fn emit_modes(out: &mut Vec<u8>, m: TermMode, mok: u8) {
    let mut set = |on: bool, code: &str| {
        if on {
            let _ = write!(out, "\x1b[?{code}h");
        }
    };
    set(m.contains(TermMode::APP_CURSOR), "1");
    set(m.contains(TermMode::BRACKETED_PASTE), "2004");
    set(m.contains(TermMode::FOCUS_IN_OUT), "1004");
    set(m.contains(TermMode::MOUSE_REPORT_CLICK), "1000");
    set(m.contains(TermMode::MOUSE_DRAG), "1002");
    set(m.contains(TermMode::MOUSE_MOTION), "1003");
    set(m.contains(TermMode::SGR_MOUSE), "1006");
    set(m.contains(TermMode::URGENCY_HINTS), "1042");
    // Alternate scroll is on by default in alacritty: only emit when off.
    if !m.contains(TermMode::ALTERNATE_SCROLL) {
        out.extend_from_slice(b"\x1b[?1007l");
    }
    if !m.contains(TermMode::LINE_WRAP) {
        out.extend_from_slice(b"\x1b[?7l");
    }
    if !m.contains(TermMode::SHOW_CURSOR) {
        out.extend_from_slice(b"\x1b[?25l");
    }
    if m.contains(TermMode::APP_KEYPAD) {
        out.extend_from_slice(b"\x1b=");
    }
    if m.contains(TermMode::INSERT) {
        out.extend_from_slice(b"\x1b[4h");
    }
    if m.contains(TermMode::LINE_FEED_NEW_LINE) {
        out.extend_from_slice(b"\x1b[20h");
    }
    let mut kitty = 0u8;
    for (f, b) in [
        (TermMode::DISAMBIGUATE_ESC_CODES, 1),
        (TermMode::REPORT_EVENT_TYPES, 2),
        (TermMode::REPORT_ALTERNATE_KEYS, 4),
        (TermMode::REPORT_ALL_KEYS_AS_ESC, 8),
        (TermMode::REPORT_ASSOCIATED_TEXT, 16),
    ] {
        if m.contains(f) {
            kitty |= b;
        }
    }
    if kitty != 0 {
        let _ = write!(out, "\x1b[>{kitty}u");
    }
    if mok != 0 {
        let _ = write!(out, "\x1b[>4;{mok}m");
    }
}

/// Snapshot with default [`ModeState`] (for callers that only have `Term`).
/// Callers with a tracked [`ModeState`] should prefer [`snapshot_with_mode`].
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn snapshot(
    term: &mut Term<Listener>,
    title: &str,
    mok: u8,
    in_sync: bool,
    gfx: &GfxHooks<'_>,
) -> Vec<u8> {
    let mode = ModeState::new(term.columns(), term.screen_lines());
    snapshot_with_mode(term, title, mok, in_sync, &mode, gfx)
}

pub(crate) fn snapshot_with_mode(
    term: &mut Term<Listener>,
    title: &str,
    mok: u8,
    in_sync: bool,
    mode: &ModeState,
    gfx: &GfxHooks<'_>,
) -> Vec<u8> {
    snapshot_with_cold(term, title, mok, in_sync, mode, gfx, None)
}

/// [`snapshot_with_mode`] plus the cold scrollback rows (`cold.rs`), emitted before the hot
/// history: `(store, absolute line of the oldest hot row)`.
pub(crate) fn snapshot_with_cold(
    term: &mut Term<Listener>,
    title: &str,
    mok: u8,
    in_sync: bool,
    mode: &ModeState,
    gfx: &GfxHooks<'_>,
    cold: Option<(&crate::cold::Cold, i64)>,
) -> Vec<u8> {
    let mut e = Emitter {
        out: Vec::with_capacity(4096),
        pen: Pen::default_pen(),
        link: None,
        charsets: Charsets::default(),
        active_charset: CharsetIndex::G0,
        deferred_tab: false,
        ri_carry: false,
        saved_clobbered: false,
        rows: term.screen_lines(),
    };
    // Program colour overrides.
    {
        let colors = term.colors();
        for i in 0..259 {
            if let Some(c) = colors[i] {
                let _ = match i {
                    0..=255 => write!(
                        e.out,
                        "\x1b]4;{i};rgb:{:02x}/{:02x}/{:02x}\x1b\\",
                        c.r, c.g, c.b
                    ),
                    256..=258 => write!(
                        e.out,
                        "\x1b]{};rgb:{:02x}/{:02x}/{:02x}\x1b\\",
                        i - 246,
                        c.r,
                        c.g,
                        c.b
                    ),
                    _ => Ok(()),
                };
            }
        }
    }
    if !title.is_empty() {
        let clean: String = title.chars().filter(|c| !c.is_control()).collect();
        let _ = write!(e.out, "\x1b]2;{clean}\x1b\\");
    }
    e.out.extend_from_slice(gfx.prelude);
    emit_tabs(&mut e.out, mode);
    let alt = term.mode().contains(TermMode::ALT_SCREEN);
    if alt {
        // Peek at the primary screen: swap, read, swap back and restore the alt grid.
        let alt_grid = term.grid().clone();
        let selection = term.selection.take();
        term.swap_alt();
        emit_flow(&mut e, term.grid(), gfx, cold);
        // 1049h saves the primary cursor (point, wrap, pen, charsets) into primary.saved_cursor.
        let full = 0..term.screen_lines();
        emit_cursor_state(&mut e, term.grid(), &term.grid().cursor, None, &full);
        term.swap_alt();
        *term.grid_mut() = alt_grid;
        term.selection = selection;
        e.out.extend_from_slice(b"\x1b[?1049h");
        // Ensure alt screen cells are written with ASCII active regardless of primary charsets.
        e.ensure_ascii_active();
        emit_screen(&mut e, term.grid());
        let rows = term.screen_lines() as i32;
        for &row in gfx.alt_lines {
            if row >= 0 && row < rows {
                let _ = write!(e.out, "\x1b[{};1H", row + 1);
                (gfx.at_line)(row, true, &mut e.out);
            }
        }
    } else {
        emit_flow(&mut e, term.grid(), gfx, cold);
    }
    let saved_origin = mode.xt.saved_origin[usize::from(alt)];
    emit_saved_cursor(&mut e, term.grid(), saved_origin);
    emit_scroll_region(&mut e.out, mode);
    let origin = term.mode().contains(TermMode::ORIGIN);
    if origin {
        e.out.extend_from_slice(b"\x1b[?6h");
        let cur_line = term.grid().cursor.point.line.0.max(0) as usize;
        let saved_line = term.grid().saved_cursor.point.line.0.max(0) as usize;
        let same_side = (cur_line < mode.scroll_region.start
            && saved_line < mode.scroll_region.start)
            || (cur_line >= mode.scroll_region.end && saved_line >= mode.scroll_region.end);
        // ESC 8 restores DECOM too, so it only helps when DECSC saved it on.
        if !mode.scroll_region.contains(&cur_line) && same_side && saved_origin {
            emit_cursor_outside_region(&mut e, term.grid(), &term.grid().cursor);
        } else {
            emit_cursor_state(
                &mut e,
                term.grid(),
                &term.grid().cursor,
                Some(mode.scroll_region.start),
                &mode.scroll_region,
            );
        }
    } else if !saved_origin
        && term.grid().cursor.input_needs_wrap
        && term.grid().saved_cursor.input_needs_wrap
        && term.grid().cursor.point == term.grid().saved_cursor.point
    {
        // The cursor sits where the saved one does, wrap pending (just restored with ESC 8,
        // say): restoring it recreates the pending wrap without rewriting a cell, so the row
        // keeps its WRAPLINE. Pen, link and charsets (which leave the wrap alone) follow.
        let (saved, cur) = (&term.grid().saved_cursor, &term.grid().cursor);
        e.out.extend_from_slice(b"\x1b8");
        e.pen = Pen::of(&saved.template);
        e.link = Emitter::cell_link(&saved.template);
        e.charsets = saved.charsets;
        set_pen(&mut e.out, &mut e.pen, &Pen::of(&cur.template));
        e.set_link(Emitter::cell_link(&cur.template));
        e.set_charsets(cur.charsets);
    } else {
        emit_cursor_state(
            &mut e,
            term.grid(),
            &term.grid().cursor,
            None,
            &mode.scroll_region,
        );
    }
    e.set_active_charset(mode.active_charset);
    let style = term.cursor_style();
    if style != Default::default() {
        let n = match (style.shape, style.blinking) {
            (CursorShape::Underline, true) => 3,
            (CursorShape::Underline, false) => 4,
            (CursorShape::Beam, true) => 5,
            (CursorShape::Beam, false) => 6,
            (_, true) => 1,
            (_, false) => 2,
        };
        let _ = write!(e.out, "\x1b[{n} q");
    }
    emit_modes(&mut e.out, *term.mode(), mok);
    // SGR-pixel mouse (DEC 1016, xterm.rs): not a TermMode bit, so emit_modes can't see it.
    if mode.xt.sgr_pixels {
        e.out.extend_from_slice(b"\x1b[?1016h");
    }
    // Bidi modes (bidi.rs): BDSM, SCP, DECSET 2500/2501.
    let bidi = mode.xt.bidi;
    if bidi.explicit {
        e.out.extend_from_slice(b"\x1b[8l");
    }
    if bidi.rtl {
        e.out.extend_from_slice(b"\x1b[2 k");
    }
    if bidi.box_mirror {
        e.out.extend_from_slice(b"\x1b[?2500h");
    }
    if bidi.autodetect {
        e.out.extend_from_slice(b"\x1b[?2501h");
    }
    if in_sync {
        e.out.extend_from_slice(b"\x1b[?2026h");
    }
    e.out.extend_from_slice(gfx.trailer);
    e.out
}

#[cfg(test)]
#[path = "snapshot_tests.rs"]
mod snapshot_tests;
