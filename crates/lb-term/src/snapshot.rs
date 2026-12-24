//! Plain-text capture and replayable snapshots.

use std::io::Write as _;

use alacritty_terminal::grid::{Charsets, Cursor, Dimensions, Grid};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::{Term, TermMode};
use alacritty_terminal::vte::ansi::{
    CharsetIndex, Color as VColor, CursorShape, NamedColor, StandardCharset,
};

use crate::Listener;
use crate::charset::National;
use crate::cold::Cold;
use crate::compact::Rows;
use crate::modestate::ModeState;
use crate::rect::PROTECTED;
use crate::xterm::SLOTS;

/// Graphics placement hooks invoked by [`snapshot`].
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
    const N: usize = 32;
    for part in row.chunks(N) {
        // Nearly always plain ASCII: copied as bytes.
        let mut bytes = [0u8; N];
        let mut plain = true;
        for (b, c) in bytes.iter_mut().zip(part) {
            *b = c.c as u8;
            plain &= c.c.is_ascii() & c.extra.is_none() & !c.flags.intersects(SPACERS);
        }
        if plain && let Ok(s) = std::str::from_utf8(&bytes[..part.len()]) {
            out.push_str(s);
            continue;
        }
        for c in part {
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
}

/// Could `c` join a char without zero-width chars? What [`crate::emoji::join_rule`] can say yes to
/// then: half a flag, a skin tone, an emoji presentation selector.
#[inline]
fn joins_bare(c: char) -> bool {
    c >= '\u{fe0f}'
        && (c == '\u{fe0f}'
            || crate::emoji::is_regional_indicator(c)
            || crate::emoji::is_emoji_modifier(c))
}

/// Printed right after the cluster in `a`, would `b` be added to it (`grapheme::join`) instead of
/// starting a cell of its own? Two halves of flags, a skin tone after an emoji, an emoji after a
/// joiner: neighbours like that are left by overwriting, or by printing with autowrap off.
fn joins(a: &Cell, b: &Cell) -> bool {
    if (a.extra.is_none() && !joins_bare(b.c))
        || b.c.is_ascii()
        || a.flags.intersects(SPACERS)
        || b.flags.intersects(SPACERS)
    {
        return false;
    }
    let zw = a.zerowidth().unwrap_or(&[]);
    let wide = a.flags.contains(Flags::WIDE_CHAR);
    crate::emoji::join_rule(a.c, wide, zw.is_empty(), zw.last().copied(), b.c).is_some()
}

/// Column after the cluster that starts in column `i`.
fn cluster_end(row: &[Cell], i: usize) -> usize {
    let wide = row[i].flags.contains(Flags::WIDE_CHAR)
        && row
            .get(i + 1)
            .is_some_and(|s| s.flags.contains(Flags::WIDE_CHAR_SPACER));
    i + 1 + usize::from(wide)
}

/// The start of the cluster after the one in column `i`, if the two would join when written left
/// to right.
fn joined_next(row: &[Cell], i: usize) -> Option<usize> {
    let n = cluster_end(row, i);
    let next = row.get(n)?;
    let whole = !next.flags.contains(Flags::WIDE_CHAR) || cluster_end(row, n) == n + 2;
    (whole && joins(&row[i], next)).then_some(n)
}

/// The cluster that starts in column `i` would join the one before it.
fn joins_left(row: &[Cell], i: usize) -> bool {
    i > 0 && joined_next(row, last_cluster(&row[..i])) == Some(i)
}

/// The start of the last cluster of a row.
fn last_cluster(row: &[Cell]) -> usize {
    let last = row.len().saturating_sub(1);
    if last > 0
        && row[last].flags.contains(Flags::WIDE_CHAR_SPACER)
        && row[last - 1].flags.contains(Flags::WIDE_CHAR)
    {
        last - 1
    } else {
        last
    }
}

pub(crate) fn wraps(row: &[Cell]) -> bool {
    row.last()
        .is_some_and(|c| c.flags.contains(Flags::WRAPLINE))
}

/// Written left to right on a blank row, do the cells from column `i` on come back exactly as they
/// are? Those before it do, and those from `end` on are blank. `after_wrap`: the row above wraps
/// into this one. `next`: first cell of the row below. False is always safe: the snapshot is then
/// checked by replaying it (`exact.rs`).
fn replays(row: &[Cell], mut i: usize, end: usize, after_wrap: bool, next: Option<&Cell>) -> bool {
    let cols = row.len();
    let wrapped = wraps(row);
    while i < end {
        let c = &row[i];
        let last = i + 1 == cols;
        if c.flags.contains(Flags::WRAPLINE) && !last {
            return false;
        }
        let kind = c.flags & !(ATTR_FLAGS | Flags::WRAPLINE);
        let mut at = i;
        if kind.is_empty() {
            if c.extra.is_none() && (' '..='~').contains(&c.c) {
                // Nothing joins an ASCII char on its own.
                i += 1;
                continue;
            }
            if c.c == '\t' {
                if (wrapped && last) || (after_wrap && i == 0) {
                    return false;
                }
            } else if !cluster_replays(c, last) {
                return false;
            }
        } else if kind == Flags::WIDE_CHAR {
            let Some(s) = row.get(i + 1) else {
                return false;
            };
            if s.c != ' '
                || (s.flags.contains(Flags::WRAPLINE) && i + 2 != cols)
                || s.flags & !(ATTR_FLAGS | Flags::WRAPLINE) != Flags::WIDE_CHAR_SPACER
                || s.zerowidth().is_some_and(|z| !z.is_empty())
                || Pen::of(s) != Pen::of(c)
                || Emitter::cell_link(s) != Emitter::cell_link(c)
                || !cluster_replays(c, last)
            {
                return false;
            }
            at = i + 1;
        } else if kind == Flags::LEADING_WIDE_CHAR_SPACER {
            // Writing the wide char below makes this spacer, in its colours.
            return last
                && i > 0
                && wrapped
                && !next.is_some_and(|n| joins(&row[last_cluster(&row[..i])], n))
                && c.c == ' '
                && c.zerowidth().is_none_or(<[char]>::is_empty)
                && next.is_some_and(|n| {
                    n.flags.contains(Flags::WIDE_CHAR)
                        && crate::fast::char_width(n.c) == Some(2)
                        && Pen::of(n) == Pen::of(c)
                        && Emitter::cell_link(n) == Emitter::cell_link(c)
                });
        } else {
            return false;
        }
        // The char written next must not join this cell.
        let follows = if at + 1 < cols {
            row.get(at + 1)
        } else if wrapped {
            next
        } else {
            None
        };
        if follows.is_some_and(|n| joins(c, n)) {
            return false;
        }
        i = at + 1;
    }
    true
}

/// A narrow cell with a cluster that is two columns wide when it is printed: written where there
/// was no room for it (the last column or the right margin, with autowrap off) and, perhaps,
/// moved since.
fn squeezed(c: &Cell) -> bool {
    let zw = c.zerowidth().unwrap_or(&[]);
    !c.flags.contains(Flags::WIDE_CHAR)
        && crate::fast::char_width(c.c) == Some(1)
        && zw.iter().enumerate().any(|(k, &z)| {
            let before = k.checked_sub(1).map(|k| zw[k]);
            crate::emoji::join_rule(c.c, false, k == 0, before, z) == Some(true)
        })
}

/// Printing the chars of `c` one after another makes this one cell.
fn cluster_replays(c: &Cell, last: bool) -> bool {
    let mut wide = match crate::fast::char_width(c.c) {
        Some(1) => false,
        Some(2) => true,
        _ => return false,
    };
    let zw = c.zerowidth().unwrap_or(&[]);
    for (k, &z) in zw.iter().enumerate() {
        let before = k.checked_sub(1).map(|k| zw[k]);
        match crate::emoji::join_rule(c.c, wide, k == 0, before, z) {
            Some(true) if last => return false,
            Some(widen) => wide |= widen,
            None if crate::fast::char_width(z) != Some(0) => return false,
            None => {}
        }
    }
    !c.c.is_control() && wide == c.flags.contains(Flags::WIDE_CHAR)
}

/// Text of grid lines `from..=to` (grid line numbers: negative = history), wraps joined,
/// trailing blanks per logical line trimmed.
pub(crate) fn text_lines(rows: &mut Rows<'_>, from: i32, to: i32) -> String {
    let (from, to) = (from.max(rows.top()), to.min(rows.bottom()));
    let mut out = String::new();
    let mut line_start = 0;
    let mut l = from;
    while l <= to {
        let row = rows.row(l);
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
    rows: &mut Rows<'_>,
    from: i32,
    to: i32,
    top_abs: i64,
    mut f: impl FnMut(i64, &str),
) -> i32 {
    let bottom = rows.bottom();
    let (from, to) = (from.max(rows.top()), to.min(bottom));
    let mut buf = String::new();
    let mut l = from;
    let mut start = from;
    // Inside a logical line that wraps onto the next row.
    let mut open = false;
    while l <= bottom && (l <= to || (open && l <= to + 64)) {
        let row = rows.row(l);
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

pub(crate) fn text(rows: &mut Rows<'_>, scrollback: bool, lines: Option<usize>) -> String {
    let top = if scrollback { rows.top() } else { 0 };
    let bottom = rows.bottom();
    let mut s = text_lines(rows, top, bottom);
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
    .union(Flags::STRIKEOUT)
    .union(PROTECTED);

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

/// `n` in decimal, without the formatting machinery.
fn put_num(out: &mut Vec<u8>, n: u8) {
    if n >= 100 {
        out.push(b'0' + n / 100);
    }
    if n >= 10 {
        out.push(b'0' + n / 10 % 10);
    }
    out.push(b'0' + n % 10);
}

fn color_sgr(out: &mut Vec<u8>, c: VColor, base: u8) {
    // base: 30 fg, 40 bg, 50 underline (58/59).
    match c {
        VColor::Named(n) => {
            let i = n as usize;
            if i < 8 {
                put_num(out, base + i as u8);
            } else if i < 16 && base != 50 {
                put_num(out, base + 60 + i as u8 - 8);
            } else if i < 16 {
                out.extend_from_slice(b"58;5;");
                put_num(out, i as u8);
            } else {
                // Odd combinations (fg = Background colour etc.): closest is default.
                put_num(out, base + 9);
            }
        }
        VColor::Indexed(i) => {
            put_num(out, base + 8);
            out.extend_from_slice(b";5;");
            put_num(out, i);
        }
        VColor::Spec(rgb) => {
            put_num(out, base + 8);
            out.extend_from_slice(b";2");
            for v in [rgb.r, rgb.g, rgb.b] {
                out.push(b';');
                put_num(out, v);
            }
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
    if (cur.flags ^ want.flags).contains(PROTECTED) {
        // DECSCA is not a graphic rendition: SGR 0 leaves it.
        let on = want.flags.contains(PROTECTED);
        let _ = write!(out, "\x1b[{}\"q", u8::from(on));
        cur.flags.set(PROTECTED, on);
    }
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
    let protected = want.flags & PROTECTED;
    let reset = !removed.is_empty() || (cur.ul.is_some() && want.ul.is_none());
    let mut base = if reset {
        sep(out);
        out.push(b'0');
        let mut p = Pen::default_pen();
        p.flags |= protected;
        p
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

/// Default colours, no attributes.
#[inline]
fn cell_is_default(c: &Cell) -> bool {
    c.flags.is_empty()
        && matches!(c.fg, VColor::Named(NamedColor::Foreground))
        && matches!(c.bg, VColor::Named(NamedColor::Background))
}

#[inline]
fn cell_is_blank(c: &Cell) -> bool {
    c.c == ' ' && cell_is_default(c) && crate::exact::no_extra(c)
}

/// Columns of a cell that is written as its one char, whatever is around it: printable ASCII, box
/// drawing, or a CJK char with its spacer. 0: look closer.
#[inline]
fn plain_width(row: &[Cell], i: usize) -> usize {
    let c = &row[i];
    if ATTR_FLAGS.contains(c.flags) && matches!(c.c, ' '..='~' | '\u{2500}'..='\u{259f}') {
        return 1;
    }
    let wide = ATTR_FLAGS.contains(c.flags - Flags::WIDE_CHAR)
        && c.flags.contains(Flags::WIDE_CHAR)
        && crate::fast::is_common_wide(c.c)
        && row.get(i + 1).is_some_and(|s| {
            s.c == ' '
                && s.flags == (c.flags - Flags::WIDE_CHAR) | Flags::WIDE_CHAR_SPACER
                && s.fg == c.fg
                && s.bg == c.bg
                && same_extra(s, c)
        });
    if wide { 2 } else { 0 }
}

/// How many of the first `cells` are printable ASCII and look like `first`.
fn ascii_run(cells: &[Cell], first: &Cell) -> usize {
    let is = |c: &&Cell| {
        matches!(c.c, ' '..='~') && ATTR_FLAGS.contains(c.flags) && c.flags == first.flags
    };
    if first.extra.is_none() && cell_is_default(first) {
        // The common case, with constant patterns (single compares).
        let same = |c: &&Cell| c.extra.is_none() && cell_is_default(c);
        return cells.iter().take_while(|c| is(c) && same(c)).count();
    }
    let same = |c: &&Cell| c.fg == first.fg && c.bg == first.bg && same_extra(c, first);
    cells.iter().take_while(|c| is(c) && same(c)).count()
}

/// The same underline colour, link and zero-width chars, by the pointer. False is always safe.
#[inline]
fn same_extra(a: &Cell, b: &Cell) -> bool {
    match (&a.extra, &b.extra) {
        (None, None) => true,
        (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b),
        _ => false,
    }
}

struct Emitter {
    out: Vec<u8>,
    pen: Pen,
    link: Option<(String, String)>,
    charsets: Charsets,
    /// National sets in the slots (`charset.rs`), where `charsets` has ASCII.
    national: [National; 4],
    active_charset: CharsetIndex,
    /// A soft-wrapped row ends in a tab-marked cell: the mark is put back (see
    /// [`Emitter::put_carried_tab`]) once the next row's first write has set the row's WRAPLINE.
    deferred_tab: bool,
    /// The last cluster of the row just emitted, when it soft-wraps: the next row's first write
    /// must not join it ([`Emitter::row`]).
    carry: Option<Cell>,
    /// The row just emitted ends in the spacer of a wide char that did not fit: the cursor waits
    /// there, in the last column, for the next row's wide char.
    parked: bool,
    /// ESC 7 was used while emitting content, so the saved cursor must be emitted even when it
    /// is the default one.
    saved_clobbered: bool,
    /// Screen rows of the terminal being rebuilt.
    rows: usize,
    /// Something was written that may not come back exactly: check it (`exact.rs`).
    unsure: bool,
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

    fn set_charsets(&mut self, want: Charsets, national: [National; 4]) {
        for (i, idx) in SLOTS.into_iter().enumerate() {
            if self.charsets[idx] != want[idx] || self.national[i] != national[i] {
                emit_charset_designation(&mut self.out, idx, want[idx], national[i]);
                self.charsets[idx] = want[idx];
                self.national[i] = national[i];
            }
        }
    }

    fn is_ascii(&self, idx: CharsetIndex) -> bool {
        self.charsets[idx] == StandardCharset::Ascii
            && self.national[idx as usize] == National::None
    }

    fn set_active_charset(&mut self, want: CharsetIndex) {
        if self.active_charset != want {
            emit_active_charset(&mut self.out, want);
            self.active_charset = want;
        }
    }

    /// Ensure the active charset maps ASCII bytes literally before writing cell text.
    fn ensure_ascii_active(&mut self) {
        if !self.is_ascii(self.active_charset) {
            if self.is_ascii(CharsetIndex::G0) {
                self.set_active_charset(CharsetIndex::G0);
            } else {
                self.set_active_charset(CharsetIndex::G0);
                emit_charset_designation(
                    &mut self.out,
                    CharsetIndex::G0,
                    StandardCharset::Ascii,
                    National::None,
                );
                self.charsets[CharsetIndex::G0] = StandardCharset::Ascii;
                self.national[0] = National::None;
            }
        }
    }

    /// [`set_link`](Self::set_link) to the link of `c`, copied only when it is another one.
    fn set_cell_link(&mut self, c: &Cell) {
        let want = c.extra.as_ref().and_then(|_| c.hyperlink());
        let same = match (&self.link, &want) {
            (None, None) => true,
            (Some((id, uri)), Some(h)) => id == h.id() && uri == h.uri(),
            _ => false,
        };
        if !same {
            self.set_link(want.map(|h| (h.id().to_owned(), h.uri().to_owned())));
        }
    }

    fn cell_link(c: &Cell) -> Option<(String, String)> {
        c.extra.as_ref()?;
        c.hyperlink()
            .map(|h| (h.id().to_owned(), h.uri().to_owned()))
    }

    fn put_cell(&mut self, c: &Cell) {
        set_pen(&mut self.out, &mut self.pen, &Pen::of(c));
        self.set_cell_link(c);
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

    /// Write the row's last cluster, which starts in column `i` (the cursor is there, without a
    /// pending wrap). One left narrow in the last column was written with DECAWM off, where lb_term
    /// does not widen it; replayed with autowrap on it would widen and wrap, so autowrap is off for
    /// that one write.
    ///
    /// One in the last column that would join its left neighbour is written over a blank
    /// placeholder in the same cell, with autowrap off: with the wrap pending, the cell the cursor
    /// is on counts as the left neighbour, and the write overwrites it.
    fn put_last_cell(&mut self, row: &[Cell], i: usize) {
        let c = &row[i];
        let narrow = i + 1 == row.len();
        let narrow_cluster = narrow
            && !c.flags.contains(Flags::WIDE_CHAR)
            && c.zerowidth().is_some_and(|z| !z.is_empty());
        let pair = narrow && joins_left(row, i);
        if narrow_cluster || pair {
            self.out.extend_from_slice(b"\x1b[?7l");
        }
        if pair {
            // Only the attributes: a blank that kept the cluster's zero-width chars would print
            // them (a lone `🇷`), and the real cell would then pair with it.
            let mut blank = c.clone();
            blank.c = ' ';
            blank.extra = None;
            self.put_cell(&blank);
        }
        self.put_cell(c);
        if narrow_cluster || pair {
            self.out.extend_from_slice(b"\x1b[?7h");
        }
    }

    /// Write the cluster in column `i` where it cannot widen or join its left neighbour: at the
    /// end of the row with autowrap off, from where deleting the blanks before it moves it into
    /// place. Nothing right of `i` is written yet, and there is a blank left of the end.
    fn put_by_shifting(&mut self, c: &Cell, i: usize, cols: usize) {
        let at = cols - 1 - usize::from(c.flags.contains(Flags::WIDE_CHAR));
        let _ = write!(self.out, "\x1b[{}G\x1b[?7l", at + 1);
        self.put_cell(c);
        set_pen(&mut self.out, &mut self.pen, &Pen::default_pen());
        self.set_link(None);
        let _ = write!(self.out, "\x1b[?7h\x1b[{}G\x1b[{}P", i + 1, at - i);
    }

    /// Emit one grid row. `pending`: the previous row soft-wrapped into this one, so the first
    /// character must be written at column 0 without moving the cursor (that write performs the
    /// wrap). `next`: first cell of the row below (a wide char there explains a leading spacer).
    fn row(&mut self, row: &[Cell], mut pending: bool, next: Option<&Cell>) {
        let cols = row.len();
        let wrapped = wraps(row);
        // Last significant column.
        let mut end = cols;
        if !wrapped {
            while end > 0 && cell_is_blank(&row[end - 1]) {
                end -= 1;
            }
        }
        self.unsure |= self.deferred_tab;
        let mut checked = false;
        let next_starts_wide = next.is_some_and(|c| c.flags.contains(Flags::WIDE_CHAR));
        // A tab mark deferred by the previous row, put back after this row's first write.
        let mut carry_tab = std::mem::take(&mut self.deferred_tab);
        let carry = self.carry.take();
        let parked = std::mem::take(&mut self.parked);
        let text = match row.split_last() {
            Some((c, rest)) if c.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) => rest,
            _ => row,
        };
        self.carry = text
            .get(last_cluster(text))
            .filter(|c| wrapped && !c.c.is_ascii())
            .cloned();
        let mut col = 0; // our cursor column (usize::MAX = unknown)
        let mut i = 0;
        while i < end {
            if !(pending && i == 0) {
                (i, col) = self.plain_cells(row, i, end, col);
                if i == end {
                    break;
                }
            }
            if !checked {
                // The plain cells before this one come back in any case.
                checked = true;
                self.unsure |= !replays(row, i, end, pending, next);
            }
            let c = &row[i];
            if pending
                && i == 0
                && cols > 1
                && (carry.as_ref().is_some_and(|a| joins(a, c))
                    || joined_next(row, 0).is_some()
                    || squeezed(c))
            {
                // The wrap is pending on a cluster this one would join across the rows, or it
                // would join the one after it, or it would widen. A default blank performs the wrap; the row is then
                // written like any other, from column 0, where nothing precedes it.
                if parked {
                    // Only a wide char wraps from here, and leaves its colours in the spacer.
                    let mut wide = c.clone();
                    wide.c = '\u{3000}';
                    wide.extra = None;
                    wide.set_underline_color(c.underline_color());
                    wide.set_hyperlink(c.hyperlink());
                    self.put_cell(&wide);
                    set_pen(&mut self.out, &mut self.pen, &Pen::default_pen());
                    self.out.extend_from_slice(b"\x1b[1G\x1b[K");
                } else {
                    self.put_cell(&Cell::default());
                }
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
                self.parked = true;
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
            if !first_after_wrap && joined_next(row, i).is_some() {
                // Separate clusters side by side that would join into one if they were written
                // left to right. Write the run right to left, so that each one's left neighbour
                // is still blank.
                let mut run = vec![i];
                let mut last = i;
                while let Some(n) = joined_next(row, last) {
                    run.push(n);
                    last = n;
                }
                let end = cluster_end(row, last);
                let tight = run.iter().any(|&j| j + 1 < cols && squeezed(&row[j]));
                if tight && (end < cols || last + 1 == cols) {
                    // One of them has to be shifted into place, so all are, left to right.
                    for &j in &run {
                        if j + 1 == cols {
                            let _ = write!(self.out, "\x1b[{cols}G");
                            self.put_last_cell(row, j);
                        } else {
                            self.put_by_shifting(&row[j], j, cols);
                        }
                    }
                    col = usize::MAX;
                    i = end;
                    continue;
                }
                let _ = write!(self.out, "\x1b[{}G", last + 1);
                if last + 1 == cols {
                    self.put_last_cell(row, last);
                } else {
                    self.put_cell(&row[last]);
                }
                // The next row's first write must find the wrap pending in the last column.
                let keep = wrapped && end == cols;
                let (pen, link) = (self.pen.clone(), self.link.clone());
                if keep {
                    self.out.extend_from_slice(b"\x1b7");
                    self.saved_clobbered = true;
                }
                for &j in run[..run.len() - 1].iter().rev() {
                    let _ = write!(self.out, "\x1b[{}G", j + 1);
                    self.put_cell(&row[j]);
                }
                if keep {
                    self.out.extend_from_slice(b"\x1b8");
                    (self.pen, self.link) = (pen, link);
                }
                // The cells after the cursor are written: never move over them with spaces.
                col = usize::MAX;
                i = end;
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
            } else if c.extra.is_some() && i + 1 < cols && !first_after_wrap && squeezed(c) {
                self.put_by_shifting(c, i, cols);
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

    /// Write the plain cells from column `i` on, up to the first one that needs a closer look,
    /// the last column or `end`. `col`: the cursor column. Returns the column after them, and the
    /// cursor's. This is most of every snapshot; the bytes are those the general code writes.
    fn plain_cells(
        &mut self,
        row: &[Cell],
        mut i: usize,
        end: usize,
        mut col: usize,
    ) -> (usize, usize) {
        // The last column is for the general code, with whatever waits there.
        let stop = end.min(row.len().saturating_sub(1));
        while i < stop {
            let first = &row[i];
            if first.zerowidth().is_some_and(|z| !z.is_empty()) {
                break;
            }
            let attrs = first.flags & ATTR_FLAGS;
            // The cells like it, and the last one's start.
            let (mut to, mut last) = (i, i);
            while to < stop {
                let n = ascii_run(&row[to..stop], first);
                if n > 0 {
                    to += n;
                    last = to - 1;
                    continue;
                }
                let c = &row[to];
                let w = plain_width(row, to);
                if w == 0
                    || c.flags & ATTR_FLAGS != attrs
                    || c.fg != first.fg
                    || c.bg != first.bg
                    || !same_extra(c, first)
                {
                    break;
                }
                last = to;
                to += w;
            }
            // Its right neighbour must not join it.
            if to > stop || (to > i && joins_bare(row[to].c)) {
                to = last;
            }
            if to == i {
                break;
            }
            let pen = Pen::of(first);
            // Default blanks are passed over, in short gaps by writing them.
            let skip = pen.is_default() && (first.extra.is_none() || first.hyperlink().is_none());
            let mut writing = false;
            while i < to {
                let c = &row[i];
                if skip && c.c == ' ' {
                    writing = false;
                    i += 1;
                    continue;
                }
                if !writing {
                    writing = true;
                    if col != i {
                        self.move_to(col, i);
                    }
                    set_pen(&mut self.out, &mut self.pen, &pen);
                    self.set_cell_link(first);
                }
                let ascii = row[i..to]
                    .iter()
                    .take_while(|c| c.c.is_ascii() && !(skip && c.c == ' '))
                    .count();
                if ascii > 0 {
                    self.out.extend(row[i..i + ascii].iter().map(|c| c.c as u8));
                    i += ascii;
                } else {
                    let mut b = [0u8; 4];
                    self.out
                        .extend_from_slice(c.c.encode_utf8(&mut b).as_bytes());
                    i += if c.flags.contains(Flags::WIDE_CHAR) {
                        2
                    } else {
                        1
                    };
                }
                col = i;
            }
        }
        (i, col)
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
        cell.flags.contains(Flags::WIDE_CHAR) && !joins_left(row, wide_at)
    };
    ok.then_some(wide_at)
}

fn emit_charset_designation(
    out: &mut Vec<u8>,
    idx: CharsetIndex,
    cs: StandardCharset,
    national: National,
) {
    let slot = match idx {
        CharsetIndex::G0 => b'(',
        CharsetIndex::G1 => b')',
        CharsetIndex::G2 => b'*',
        CharsetIndex::G3 => b'+',
    };
    let code = match cs {
        StandardCharset::Ascii => national.designator(),
        StandardCharset::SpecialCharacterAndLineDrawing => "0",
    };
    out.extend_from_slice(&[0x1b, slot]);
    out.extend_from_slice(code.as_bytes());
}

fn emit_active_charset(out: &mut Vec<u8>, idx: CharsetIndex) {
    match idx {
        CharsetIndex::G0 => out.push(0x0f),                  // SI
        CharsetIndex::G1 => out.push(0x0e),                  // SO
        CharsetIndex::G2 => out.extend_from_slice(b"\x1bn"), // LS2
        CharsetIndex::G3 => out.extend_from_slice(b"\x1bo"), // LS3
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
    // A region of one row or none comes from margins below the screen, which alacritty clamps.
    let bot = mode.scroll_region.end.max(top + 1);
    let _ = write!(out, "\x1b[{top};{bot}r");
}

/// DECLRMM and DECSLRM. Both home the cursor.
fn emit_left_right(out: &mut Vec<u8>, xt: &crate::xterm::State) {
    if xt.lrmm {
        out.extend_from_slice(b"\x1b[?69h");
    }
    if let Some((l, r)) = xt.lr {
        let _ = write!(out, "\x1b[{};{}s", l + 1, r + 1);
    }
}

fn cursor_is_default(c: &Cursor<Cell>) -> bool {
    c.point.line.0 == 0
        && c.point.column.0 == 0
        && !c.input_needs_wrap
        && c.charsets == Charsets::default()
        && Pen::of(&c.template).is_default()
        && Emitter::cell_link(&c.template).is_none()
}

/// Emit history + screen (primary screen layout: rows flow, scrolling into history).
fn emit_flow(e: &mut Emitter, src: &mut Rows<'_>, gfx: &GfxHooks<'_>) {
    let top = src.top();
    let rows = src.bottom() + 1;
    // Without history, trailing blank screen rows need not be written.
    let mut bottom = rows - 1;
    if top == 0 {
        while bottom >= 0 && src.row(bottom).iter().all(cell_is_blank) {
            bottom -= 1;
        }
        bottom = bottom.max(0);
        // A soft-wrapped last row needs its (blank) continuation row to recreate the wrap.
        while bottom < rows - 1 && wraps(src.row(bottom)) {
            bottom += 1;
        }
    }
    let primary = gfx.primary_lines;
    let mut gfx_idx = 0;
    while gfx_idx < primary.len() && primary[gfx_idx] < top {
        gfx_idx += 1;
    }
    let mut pending = false;
    let mut l = top;
    while l <= bottom {
        let next = (l < bottom).then(|| src.row(l + 1).first().cloned());
        let row = src.row(l);
        e.row(row, pending, next.flatten().as_ref());
        pending = wraps(row);
        // Only a row below makes a row wrap.
        e.unsure |= pending && l == bottom;
        // Flush any image line that would scroll off the top of the screen when advancing to l+1
        // (long soft-wrap chains or 1-row terminals).
        if l != bottom && gfx_idx < primary.len() && (l + 1) - primary[gfx_idx] >= rows {
            let cur_screen_row = (l - top).min(rows - 1);
            let screen_top = l - cur_screen_row;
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
            e.unsure |= pending;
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
    e.flush_deferred_tab(src.grid.columns());
    // Visit any remaining image lines still on the rebuilding terminal's screen.
    let screen_origin = (bottom - (rows - 1)).max(top);
    for &p in &primary[gfx_idx..] {
        if p >= screen_origin && p < rows {
            let _ = write!(e.out, "\x1b[{};1H", p - screen_origin + 1);
            (gfx.at_line)(p, false, &mut e.out);
        }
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
        let next = (l + 1 < rows).then(|| &grid[Line(l + 1)][Column(0)]);
        e.row(row, pending, next);
        pending = wraps(row);
        e.unsure |= pending && l + 1 == rows;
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

/// `origin`: DECOM is on, and CUP counts from this row and column.
fn emit_cursor_state(
    e: &mut Emitter,
    grid: &Grid<Cell>,
    cursor: &Cursor<Cell>,
    national: [National; 4],
    origin: Option<(usize, usize)>,
    region: &std::ops::Range<usize>,
) -> bool {
    let origin_start = origin.map(|o| o.0);
    let left = origin.map_or(0, |o| o.1);
    let p = cursor.point;
    let cols = grid.columns();
    let rows = grid.screen_lines();
    let tpl = &cursor.template;
    e.unsure |= cursor.input_needs_wrap
        || !(0..rows as i32).contains(&p.line.0)
        || p.column.0 >= cols
        || p.column.0 < left
        || origin_start.is_some_and(|_| !region.contains(&(p.line.0.max(0) as usize)));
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
        let _ = write!(
            e.out,
            "\x1b[{k_row};{}H",
            (wide_at + 1).saturating_sub(left)
        );
        e.put_last_cell(row, wide_at);
        let step: &[u8] = if steps > 0 { b"\x1bM" } else { b"\n" };
        for _ in 0..steps.unsigned_abs() {
            e.out.extend_from_slice(step);
        }
        // The row keeps its WRAPLINE: no WRAPLINE fix-up is needed by the caller.
        set_pen(&mut e.out, &mut e.pen, &Pen::of(tpl));
        e.set_link(Emitter::cell_link(tpl));
        e.set_charsets(cursor.charsets, national);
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
            let col = (wide_at + 1).saturating_sub(left);
            let _ = write!(e.out, "\x1b[{cup_row};{col}H");
            e.put_last_cell(row, wide_at);
            done = true;
        }
    }
    if !done {
        let col = (p.column.0 + 1).saturating_sub(left);
        let _ = write!(e.out, "\x1b[{cup_row};{col}H");
    }
    set_pen(&mut e.out, &mut e.pen, &Pen::of(tpl));
    e.set_link(Emitter::cell_link(tpl));
    e.set_charsets(cursor.charsets, national);
    done
}

/// Restore `cursor` when `ORIGIN` mode is active and `cursor.point.line` lies outside
/// `scroll_region` (on the same side as `saved_cursor`). `CUP` would clamp to the region, so
/// recall `saved_cursor` and step vertically with `LF`/`RI` and horizontally with `CR`/`CUF`.
fn emit_cursor_outside_region(
    e: &mut Emitter,
    grid: &Grid<Cell>,
    cursor: &Cursor<Cell>,
    xt: &crate::xterm::State,
    screen: usize,
) {
    e.unsure = true;
    let saved = &grid.saved_cursor;
    let saved_line = saved.point.line.0.max(0) as usize;
    let cur_line = cursor.point.line.0.max(0) as usize;
    e.out.extend_from_slice(b"\x1b8");
    e.pen = Pen::of(&saved.template);
    e.link = Emitter::cell_link(&saved.template);
    e.charsets = saved.charsets;
    e.national = xt.saved_national[screen];
    e.active_charset = xt.saved_gl[screen];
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
    e.set_charsets(cursor.charsets, xt.national);
}

/// `xt`, of `screen`: DECSC also saved DECOM and the charset in GL (xterm; `xterm.rs`).
/// The replay's region is still the full screen here, so with DECOM on CUP stays absolute.
fn emit_saved_cursor(
    e: &mut Emitter,
    grid: &Grid<Cell>,
    saved: &Cursor<Cell>,
    xt: &crate::xterm::State,
    screen: usize,
) {
    let (saved_origin, saved_gl) = (xt.saved_origin[screen], xt.saved_gl[screen]);
    let national = xt.saved_national[screen];
    if cursor_is_default(saved)
        && !e.saved_clobbered
        && !saved_origin
        && saved_gl == CharsetIndex::G0
        && national == <[National; 4]>::default()
    {
        return;
    }
    e.saved_clobbered = false;
    let full = 0..grid.screen_lines();
    if saved_origin {
        e.out.extend_from_slice(b"\x1b[?6h");
    }
    let origin = saved_origin.then_some((0, 0));
    let rewrote_wrap = emit_cursor_state(e, grid, saved, national, origin, &full);
    e.set_active_charset(saved_gl);
    e.out.extend_from_slice(b"\x1b7");
    // Rewriting row[last] to set input_needs_wrap clears WRAPLINE; restore it if the row wrapped.
    if rewrote_wrap {
        let p = saved.point;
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
    // Last: it homes the cursor.
    if saved_origin {
        e.out.extend_from_slice(b"\x1b[?6l");
    }
}

/// The kitty keyboard stack of the active screen: every entry, for the pops to come.
fn emit_keyboard(out: &mut Vec<u8>, stack: &[u8]) {
    for flags in stack {
        let _ = write!(out, "\x1b[>{flags}u");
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
    set(m.contains(TermMode::UTF8_MOUSE), "1005");
    set(m.contains(TermMode::SGR_MOUSE), "1006");
    set(m.contains(TermMode::URGENCY_HINTS), "1042");
    // On by default in alacritty, like the bell's urgency hint above.
    if !m.contains(TermMode::URGENCY_HINTS) {
        out.extend_from_slice(b"\x1b[?1042l");
    }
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
    if mok != 0 {
        let _ = write!(out, "\x1b[>4;{mok}m");
    }
}

/// What [`snapshot`] wrote.
pub(crate) struct Output {
    pub bytes: Vec<u8>,
    /// Where the image data at the start is.
    pub images: std::ops::Range<usize>,
    /// Where [`GfxHooks::trailer`] starts.
    pub trailer: usize,
    /// Some of it may not come back exactly.
    pub unsure: bool,
}

/// Output that rebuilds `term` with the compressed scrollback rows (`cold.rs`) above the grid's.
pub(crate) fn snapshot(
    term: &mut Term<Listener>,
    title: &str,
    mok: u8,
    mode: &ModeState,
    gfx: &GfxHooks<'_>,
    cold: &Cold,
    lines: usize,
) -> Output {
    let mut e = Emitter {
        out: Vec::with_capacity(4096),
        pen: Pen::default_pen(),
        link: None,
        charsets: Charsets::default(),
        national: Default::default(),
        active_charset: CharsetIndex::G0,
        deferred_tab: false,
        carry: None,
        parked: false,
        saved_clobbered: false,
        rows: term.screen_lines(),
        unsure: false,
    };
    let xt = &mode.xt;
    let alt = term.mode().contains(TermMode::ALT_SCREEN);
    if !alt && !xt.kbd[1].is_empty() {
        // The alternate screen keeps its keyboard stack while it is not shown.
        e.out.extend_from_slice(b"\x1b[?47h");
        emit_keyboard(&mut e.out, &xt.kbd[1]);
        e.out.extend_from_slice(b"\x1b[?47l");
    }
    // DECSC on the screen that is not shown, or by a program that has not restored it.
    e.unsure |= xt.alt_decsc && !alt;
    e.unsure |= alt && (xt.saved_origin[0] || xt.saved_gl[0] != CharsetIndex::G0);
    e.unsure |= !alt && (xt.saved_origin[1] || xt.saved_gl[1] != CharsetIndex::G0);
    let national = |s: usize| xt.saved_national[s] != <[National; 4]>::default();
    e.unsure |= national(usize::from(!alt));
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
    let mut shown = "";
    for (t, save) in mode
        .titles
        .iter()
        .map(|t| (&t[..], true))
        .chain([(title, false)])
    {
        if t != shown {
            let clean: String = t.chars().filter(|c| !c.is_control()).collect();
            let _ = write!(e.out, "\x1b]2;{clean}\x1b\\");
            shown = t;
        }
        if save {
            e.out.extend_from_slice(b"\x1b[22;0t");
        }
    }
    let images = e.out.len()..e.out.len() + gfx.prelude.len();
    e.out.extend_from_slice(gfx.prelude);
    emit_tabs(&mut e.out, mode);
    if alt {
        // Peek at the primary screen: swap, read, swap back and restore the alt grid.
        let alt_grid = term.grid().clone();
        let selection = term.selection.take();
        term.swap_alt();
        emit_flow(&mut e, &mut Rows::new(term, Some(cold)).last(lines), gfx);
        if let Some(saved) = &xt.alt_saved {
            // Entered with mode 47: the primary screen keeps what DECSC saved there.
            emit_saved_cursor(&mut e, term.grid(), saved, xt, 0);
        }
        // 1049h saves the primary cursor (point, wrap, pen, charsets) into primary.saved_cursor.
        let full = 0..term.screen_lines();
        let national = match xt.alt_saved {
            Some(_) => xt.national,
            None => xt.saved_national[0],
        };
        emit_cursor_state(
            &mut e,
            term.grid(),
            &term.grid().cursor,
            national,
            None,
            &full,
        );
        term.swap_alt();
        *term.grid_mut() = alt_grid;
        term.selection = selection;
        emit_keyboard(&mut e.out, &xt.kbd[0]);
        e.out.extend_from_slice(match &xt.alt_saved {
            Some(_) => b"\x1b[?47h",
            None => b"\x1b[?1049h",
        });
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
        emit_flow(&mut e, &mut Rows::new(term, Some(cold)).last(lines), gfx);
    }
    let saved_origin = xt.saved_origin[usize::from(alt)];
    let saved_gl = xt.saved_gl[usize::from(alt)];
    let saved = &term.grid().saved_cursor;
    emit_saved_cursor(&mut e, term.grid(), saved, xt, usize::from(alt));
    emit_scroll_region(&mut e.out, mode);
    emit_left_right(&mut e.out, xt);
    let origin = term.mode().contains(TermMode::ORIGIN);
    if origin {
        // CUP cannot reach the columns right of the margin.
        e.unsure |= xt
            .lr
            .is_some_and(|(_, r)| term.grid().cursor.point.column.0 > usize::from(r));
        e.out.extend_from_slice(b"\x1b[?6h");
        let cur_line = term.grid().cursor.point.line.0.max(0) as usize;
        let saved_line = term.grid().saved_cursor.point.line.0.max(0) as usize;
        let same_side = (cur_line < mode.scroll_region.start
            && saved_line < mode.scroll_region.start)
            || (cur_line >= mode.scroll_region.end && saved_line >= mode.scroll_region.end);
        // ESC 8 restores DECOM too, so it only helps when DECSC saved it on.
        if !mode.scroll_region.contains(&cur_line) && same_side && saved_origin {
            emit_cursor_outside_region(
                &mut e,
                term.grid(),
                &term.grid().cursor,
                xt,
                usize::from(alt),
            );
        } else {
            emit_cursor_state(
                &mut e,
                term.grid(),
                &term.grid().cursor,
                xt.national,
                Some((
                    mode.scroll_region.start,
                    xt.lr.map_or(0, |(l, _)| usize::from(l)),
                )),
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
        e.national = xt.saved_national[usize::from(alt)];
        e.active_charset = saved_gl;
        set_pen(&mut e.out, &mut e.pen, &Pen::of(&cur.template));
        e.set_link(Emitter::cell_link(&cur.template));
        e.set_charsets(cur.charsets, xt.national);
    } else {
        emit_cursor_state(
            &mut e,
            term.grid(),
            &term.grid().cursor,
            xt.national,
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
    emit_keyboard(&mut e.out, &xt.kbd[usize::from(alt)]);
    // SGR-pixel mouse (DEC 1016, xterm.rs): not a TermMode bit, so emit_modes can't see it.
    if mode.xt.sgr_pixels {
        e.out.extend_from_slice(b"\x1b[?1016h");
    }
    for (on, n) in [(xt.nrc, 42), (xt.rev_wrap, 45), (xt.rev_wrap_ext, 1045)] {
        if on {
            let _ = write!(e.out, "\x1b[?{n}h");
        }
    }
    if xt.iso {
        // SPA, and EPA unless the pen is protected.
        e.out.extend_from_slice(b"\x1bV");
        if !term.grid().cursor.template.flags.contains(PROTECTED) {
            e.out.extend_from_slice(b"\x1bW");
        }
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
    let trailer = e.out.len();
    e.out.extend_from_slice(gfx.trailer);
    Output {
        bytes: e.out,
        images,
        trailer,
        unsure: e.unsure,
    }
}

#[cfg(test)]
#[path = "snapshot_tests.rs"]
mod snapshot_tests;
