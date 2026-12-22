//! Plain-text capture and replayable snapshots.

use std::io::Write as _;

use alacritty_terminal::grid::{Dimensions, Grid};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::{Term, TermMode};
use alacritty_terminal::vte::ansi::{Color as VColor, CursorShape, NamedColor};

use crate::Listener;

const SPACERS: Flags = Flags::WIDE_CHAR_SPACER.union(Flags::LEADING_WIDE_CHAR_SPACER);

fn push_row_text(row: &[Cell], out: &mut String) {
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

fn starts_wide(row: &[Cell]) -> bool {
    row.first()
        .is_some_and(|c| c.flags.contains(Flags::WIDE_CHAR))
}

fn wraps(row: &[Cell]) -> bool {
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

    /// Emit one grid row. `pending`: the previous row soft-wrapped into this one, so the first
    /// character must be written at column 0 without moving the cursor (that write performs the
    /// wrap). `next_starts_wide`: the next row begins with a wide char (for leading spacers).
    fn row(&mut self, row: &[Cell], mut pending: bool, next_starts_wide: bool) {
        let cols = row.len();
        let wrapped = wraps(row);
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
                    let _ = write!(self.out, "\x1b[{}G\t", i + 1);
                    col = usize::MAX;
                }
                i += 1;
                continue;
            }
            let is_tab = c.c == '\t';
            if !is_tab && !first_after_wrap && cell_is_blank(c) && !(wrapped && i + 1 == cols) {
                i += 1;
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
                let _ = write!(self.out, "\x1b[{}G\t", i + 1);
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
                self.put_cell(c);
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
                        let _ = write!(self.out, "\x1b[{}G\t", i + 2);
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

/// Emit history + screen of `grid` (primary screen layout: rows flow, scrolling into history).
fn emit_flow(e: &mut Emitter, grid: &Grid<Cell>) {
    let top = -(grid.history_size() as i32);
    let rows = grid.screen_lines() as i32;
    // Without history, trailing blank screen rows need not be written.
    let mut bottom = rows - 1;
    if grid.history_size() == 0 {
        while bottom >= 0 && grid[Line(bottom)].is_clear() {
            bottom -= 1;
        }
        bottom = bottom.max(0);
        // A soft-wrapped last row needs its (blank) continuation row to recreate the wrap.
        while bottom < rows - 1 && wraps(&grid[Line(bottom)][..]) {
            bottom += 1;
        }
    }
    let mut pending = false;
    let mut l = top;
    while l <= bottom {
        let row = &grid[Line(l)][..];
        e.row(
            row,
            pending,
            l < bottom && starts_wide(&grid[Line(l + 1)][..]),
        );
        pending = wraps(row);
        if !pending && l != bottom {
            if !e.pen.is_default() && !(e.pen.bg == VColor::Named(NamedColor::Background)) {
                // Avoid painting the next line with the bg colour on scroll (BCE).
                set_pen(&mut e.out, &mut e.pen, &Pen::default_pen());
            }
            e.out.extend_from_slice(b"\r\n");
        }
        l += 1;
    }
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
}

fn emit_cursor(e: &mut Emitter, grid: &Grid<Cell>) {
    let p = grid.cursor.point;
    let cols = grid.columns();
    let tpl = &grid.cursor.template;
    let mut done = false;
    if grid.cursor.input_needs_wrap && p.column.0 + 1 == cols {
        // Rewrite the last cell (or the wide char ending there) so the next character wraps,
        // as it would have.
        let c = &grid[p];
        let wide_at = if c.flags.contains(Flags::WIDE_CHAR_SPACER) && p.column.0 > 0 {
            p.column.0 - 1
        } else {
            p.column.0
        };
        let cell = &grid[p.line][Column(wide_at)];
        let ok = if wide_at == p.column.0 {
            !c.flags.intersects(SPACERS | Flags::WIDE_CHAR) && c.c != '\t'
        } else {
            cell.flags.contains(Flags::WIDE_CHAR)
        };
        if ok {
            let _ = write!(e.out, "\x1b[{};{}H", p.line.0 + 1, wide_at + 1);
            e.put_cell(&cell.clone());
            done = true;
        }
    }
    if !done {
        let _ = write!(e.out, "\x1b[{};{}H", p.line.0 + 1, p.column.0 + 1);
    }
    set_pen(&mut e.out, &mut e.pen, &Pen::of(tpl));
    e.set_link(Emitter::cell_link(tpl));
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

pub(crate) fn snapshot(term: &mut Term<Listener>, title: &str, mok: u8, in_sync: bool) -> Vec<u8> {
    let mut e = Emitter {
        out: Vec::with_capacity(4096),
        pen: Pen::default_pen(),
        link: None,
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
    let alt = term.mode().contains(TermMode::ALT_SCREEN);
    if alt {
        // Peek at the primary screen: swap, read, swap back and restore the alt grid.
        let alt_grid = term.grid().clone();
        let selection = term.selection.take();
        term.swap_alt();
        emit_flow(&mut e, term.grid());
        emit_cursor(&mut e, term.grid());
        // The alternate screen starts with the primary cursor (and its pen), as on 1049h.
        term.swap_alt();
        *term.grid_mut() = alt_grid;
        term.selection = selection;
        e.out.extend_from_slice(b"\x1b[?1049h");
        emit_screen(&mut e, term.grid());
    } else {
        emit_flow(&mut e, term.grid());
    }
    emit_cursor(&mut e, term.grid());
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
    if in_sync {
        e.out.extend_from_slice(b"\x1b[?2026h");
    }
    e.out
}
