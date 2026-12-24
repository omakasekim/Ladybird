//! Compressed cold scrollback.
//!
//! alacritty keeps every history row as `cols` full cells (24 bytes each): 10,000 lines cost
//! ~20 MB at 80 columns and ~40 MB at 160. Most of them are never looked at again, so the
//! oldest rows of a pane that has gone quiet are packed into a compact byte encoding and
//! LZ4-compressed in blocks of [`BLOCK_ROWS`] (80x smaller for coloured build output).
//!
//! The parser knows nothing about this: rows always go into alacritty's ring, whose limit stays
//! the whole scrollback, so feeding costs the same with compression on or off. The owner of a
//! terminal calls [`crate::Terminal::compact_step`] from an idle-time hook; each call *freezes*
//! a bounded slice of the oldest rows. Anything that needs real rows *thaws* them first
//! (newest block first): scrolling above the rows still in the grid, a column resize (which
//! reflows the whole history), growing the screen, selections and folds. A thawed grid is cell
//! for cell the grid that was never frozen. Readers that only look (text, snapshots, search,
//! copy mode) decode blocks on the fly and leave them frozen.
//!
//! Invariants: the blocks hold the lines directly above the grid's oldest row, all at the
//! current width; blocks plus grid history never exceed the scrollback limit (the oldest frozen
//! rows are trimmed as new output arrives).
//!
//! Row encoding: a cell count, then the cells up to the last non-default one, each as its UTF-8
//! char; a cell whose attributes or extras differ from the previous cell is preceded by
//! `0xFF, mask` and the new values (0xFF never occurs in UTF-8). Snapshots use the same
//! encoding for the rows a byte stream cannot rebuild (exact.rs).

use std::collections::VecDeque;
use std::ops::Range;

use alacritty_terminal::term::cell::{Cell, Flags, Hyperlink};
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};

/// Rows per compressed block, also the smallest number of rows worth freezing.
pub(crate) const BLOCK_ROWS: usize = 256;
/// History rows a compacted terminal keeps in the grid: a few pages of scrolling.
pub(crate) const KEEP_ROWS: usize = 128;
/// Spare rows left in alacritty's ring by a compaction, so the next lines of output do not
/// have to allocate (alacritty grows its ring by 1000 rows at a time).
pub(crate) const SPARE_ROWS: usize = 128;

const ESC: u8 = 0xFF;
const M_FG: u8 = 1;
const M_BG: u8 = 2;
const M_FLAGS: u8 = 4;
const M_EXTRA: u8 = 8;
/// The cell has no extra (after one that had).
const M_NO_EXTRA: u8 = 16;

struct Block {
    rows: usize,
    raw_len: usize,
    /// The last row soft-wraps into the next line.
    wraps: bool,
    data: Box<[u8]>,
}

impl Block {
    fn raw(&self) -> Vec<u8> {
        let mut raw = vec![0; self.raw_len];
        // Written by `push` in this process; on an error the rows read as blank.
        if lz4_flex::block::decompress_into(&self.data, &mut raw).is_err() {
            raw.clear();
        }
        raw
    }
}

/// A block that is being filled.
#[derive(Default)]
pub(crate) struct Filling {
    enc: Vec<u8>,
    rows: usize,
    wraps: bool,
}

impl Filling {
    pub fn row(&mut self, r: &[Cell]) {
        if self.rows == 0 {
            self.enc.reserve(BLOCK_ROWS * 64);
        }
        encode_row(r, &mut self.enc);
        self.wraps = r.last().is_some_and(|c| c.flags.contains(Flags::WRAPLINE));
        self.rows += 1;
    }

    fn block(self) -> Option<Block> {
        (self.rows > 0).then(|| Block {
            rows: self.rows,
            raw_len: self.enc.len(),
            wraps: self.wraps,
            data: lz4_flex::block::compress(&self.enc).into_boxed_slice(),
        })
    }
}

/// The frozen rows of one terminal's primary screen, oldest first.
#[derive(Default)]
pub(crate) struct Cold {
    blocks: VecDeque<Block>,
    /// Rows of the front block already trimmed.
    skip: usize,
    /// Rows stored (without the skipped ones).
    rows: usize,
}

impl Cold {
    /// Rows stored.
    #[inline]
    pub fn len(&self) -> usize {
        self.rows
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.rows == 0
    }

    /// Compressed bytes held.
    pub fn heap_bytes(&self) -> usize {
        self.blocks.iter().map(|b| b.data.len()).sum::<usize>()
            + self.blocks.capacity() * std::mem::size_of::<Block>()
    }

    pub fn clear(&mut self) {
        *self = Cold::default();
    }

    /// Append rows (older than everything in the grid, newer than everything stored) as one
    /// block.
    pub fn push<'a>(&mut self, rows: impl Iterator<Item = &'a [Cell]>) {
        let mut f = Filling::default();
        for r in rows {
            f.row(r);
        }
        self.add(f);
    }

    /// Append a block filled row by row.
    pub fn add(&mut self, f: Filling) {
        if let Some(b) = f.block() {
            self.rows += b.rows;
            self.blocks.push_back(b);
        }
    }

    /// Put rows that are older than all of these, and as wide, before them.
    pub fn put_front(&mut self, mut older: Cold, cols: usize) {
        if older.is_empty() {
            return;
        }
        if self.skip > 0
            && let Some(b) = self.blocks.front()
        {
            // Only the very first block can have rows that do not count.
            let mut f = Filling::default();
            self.visit(0..b.rows - self.skip, cols, |_, r| f.row(r));
            self.blocks.pop_front();
            if let Some(b) = f.block() {
                self.blocks.push_front(b);
            }
        }
        older.blocks.append(&mut self.blocks);
        older.rows += self.rows;
        *self = older;
    }

    /// Keep the oldest `n` rows only.
    pub fn truncate(&mut self, n: usize, cols: usize) {
        while self.rows > n
            && let Some(b) = self.blocks.back()
        {
            let skip = if self.blocks.len() == 1 { self.skip } else { 0 };
            let before = self.rows - (b.rows - skip);
            let mut f = Filling::default();
            if before < n {
                self.visit(before..n, cols, |_, r| f.row(r));
            }
            self.blocks.pop_back();
            self.rows = before;
            if self.blocks.is_empty() {
                self.skip = 0;
            }
            self.add(f);
        }
    }

    /// Drop the oldest `n` rows.
    pub fn trim_front(&mut self, mut n: usize) {
        if n >= self.rows {
            return self.clear();
        }
        self.rows -= n;
        while let Some(b) = self.blocks.front() {
            let left = b.rows - self.skip;
            if n < left {
                self.skip += n;
                return;
            }
            n -= left;
            self.skip = 0;
            self.blocks.pop_front();
        }
    }

    /// Whether the newest stored row soft-wraps into the grid's oldest one.
    pub fn wraps(&self) -> bool {
        self.blocks.back().is_some_and(|b| b.wraps)
    }

    /// Rows in the newest blocks that together hold at least `want` rows.
    pub fn thaw_rows(&self, want: usize) -> usize {
        let mut n = 0;
        for (i, b) in self.blocks.iter().enumerate().rev() {
            if n >= want {
                break;
            }
            n += b.rows - if i == 0 { self.skip } else { 0 };
        }
        n
    }

    /// Remove the newest `n` rows (whole blocks, as counted by [`thaw_rows`](Self::thaw_rows))
    /// and hand each to `f(index from the oldest removed row, cells)`.
    pub fn thaw(&mut self, n: usize, cols: usize, mut f: impl FnMut(usize, &[Cell])) {
        let first = self.rows - n.min(self.rows);
        self.visit(first..self.rows, cols, |i, cells| f(i - first, cells));
        let mut left = n;
        while left > 0 {
            let Some(b) = self.blocks.pop_back() else {
                break;
            };
            let skip = if self.blocks.is_empty() { self.skip } else { 0 };
            left = left.saturating_sub(b.rows - skip);
            self.rows -= b.rows - skip;
        }
        if self.blocks.is_empty() {
            self.clear();
        }
    }

    /// Call `f(index, cells)` for the stored rows in `range` (0 = oldest), oldest first. Every
    /// row has `cols` cells.
    pub fn visit(&self, range: Range<usize>, cols: usize, mut f: impl FnMut(usize, &[Cell])) {
        let mut cells: Vec<Cell> = Vec::with_capacity(cols);
        let mut link: Option<Hyperlink> = None;
        let mut at = 0;
        for (i, b) in self.blocks.iter().enumerate() {
            let skip = if i == 0 { self.skip } else { 0 };
            let n = b.rows - skip;
            if at >= range.end {
                break;
            }
            if at + n > range.start {
                let raw = b.raw();
                let mut pos = 0;
                for r in 0..b.rows {
                    let idx = (at + r).wrapping_sub(skip);
                    let want = r >= skip && range.contains(&idx);
                    pos = decode_row(&raw, pos, cols, want.then_some(&mut cells), &mut link);
                    if want {
                        f(idx, &cells);
                    }
                    if r >= skip && idx + 1 >= range.end {
                        break;
                    }
                }
            }
            at += n;
        }
    }

    /// Decoded rows of `range`.
    pub fn decode(&self, range: Range<usize>, cols: usize) -> Vec<Vec<Cell>> {
        let mut out = Vec::with_capacity(range.len());
        self.visit(range, cols, |_, cells| out.push(cells.to_vec()));
        out
    }

    /// The span of stored rows (in block units) around row `i`, for readers that cache.
    fn block_span(&self, i: usize) -> Range<usize> {
        let mut at = 0;
        for (k, b) in self.blocks.iter().enumerate() {
            let n = b.rows - if k == 0 { self.skip } else { 0 };
            if i < at + n {
                return at..at + n;
            }
            at += n;
        }
        at..at
    }
}

/// Random access to frozen rows for a mostly sequential reader: keeps the two blocks read last.
pub(crate) struct Reader<'a> {
    cold: &'a Cold,
    cols: usize,
    cache: [(Range<usize>, Vec<Vec<Cell>>); 2],
    /// Slot of `cache` used last.
    last: usize,
}

impl<'a> Reader<'a> {
    pub fn new(cold: &'a Cold, cols: usize) -> Reader<'a> {
        Reader {
            cold,
            cols,
            cache: [(0..0, Vec::new()), (0..0, Vec::new())],
            last: 0,
        }
    }

    /// Cells of stored row `i` (0 = oldest); empty when there is no such row.
    pub fn row(&mut self, i: usize) -> &[Cell] {
        if !self.cache[self.last].0.contains(&i) {
            self.last = 1 - self.last;
            if !self.cache[self.last].0.contains(&i) {
                let span = self.cold.block_span(i);
                self.cache[self.last] = (span.clone(), self.cold.decode(span, self.cols));
            }
        }
        let (span, rows) = &self.cache[self.last];
        rows.get(i.wrapping_sub(span.start)).map_or(&[], |r| &r[..])
    }
}

// ---- row encoding ----------------------------------------------------------------------

fn put_color(out: &mut Vec<u8>, c: Color) {
    match c {
        Color::Named(n) => {
            out.push(0);
            out.extend_from_slice(&(n as u16).to_le_bytes());
        }
        Color::Spec(Rgb { r, g, b }) => out.extend_from_slice(&[1, r, g, b]),
        Color::Indexed(i) => out.extend_from_slice(&[2, i]),
    }
}

fn named(n: u16) -> NamedColor {
    use NamedColor::*;
    const LOW: [NamedColor; 16] = [
        Black,
        Red,
        Green,
        Yellow,
        Blue,
        Magenta,
        Cyan,
        White,
        BrightBlack,
        BrightRed,
        BrightGreen,
        BrightYellow,
        BrightBlue,
        BrightMagenta,
        BrightCyan,
        BrightWhite,
    ];
    const HIGH: [NamedColor; 16] = [
        Foreground,
        Background,
        Cursor,
        DimBlack,
        DimRed,
        DimGreen,
        DimYellow,
        DimBlue,
        DimMagenta,
        DimCyan,
        DimWhite,
        BrightForeground,
        DimForeground,
        Foreground,
        Foreground,
        Foreground,
    ];
    match n {
        0..=15 => LOW[n as usize],
        256..=268 => HIGH[(n - 256) as usize],
        _ => Foreground,
    }
}

fn get_color(b: &[u8], pos: &mut usize) -> Color {
    let kind = b.get(*pos).copied().unwrap_or(0);
    *pos += 1;
    match kind {
        1 => {
            let c = Color::Spec(Rgb {
                r: b.get(*pos).copied().unwrap_or(0),
                g: b.get(*pos + 1).copied().unwrap_or(0),
                b: b.get(*pos + 2).copied().unwrap_or(0),
            });
            *pos += 3;
            c
        }
        2 => {
            let c = Color::Indexed(b.get(*pos).copied().unwrap_or(0));
            *pos += 1;
            c
        }
        _ => {
            let n = u16::from_le_bytes([
                b.get(*pos).copied().unwrap_or(0),
                b.get(*pos + 1).copied().unwrap_or(0),
            ]);
            *pos += 2;
            Color::Named(named(n))
        }
    }
}

/// LEB128 length.
pub(crate) fn put_len(out: &mut Vec<u8>, mut n: usize) {
    while n >= 0x80 {
        out.push(n as u8 | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

pub(crate) fn get_len(b: &[u8], pos: &mut usize) -> usize {
    let mut n = 0usize;
    let mut shift = 0;
    while let Some(&x) = b.get(*pos) {
        *pos += 1;
        if shift < usize::BITS {
            n |= usize::from(x & 0x7F) << shift;
        }
        shift += 7;
        if x & 0x80 == 0 {
            break;
        }
    }
    n
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    put_len(out, s.len());
    out.extend_from_slice(s.as_bytes());
}

fn get_str<'a>(b: &'a [u8], pos: &mut usize) -> &'a str {
    let n = get_len(b, pos);
    let end = pos.saturating_add(n).min(b.len());
    let s = std::str::from_utf8(&b[(*pos).min(end)..end]).unwrap_or("");
    *pos = end;
    s
}

#[inline(always)]
pub(crate) fn is_default(c: &Cell) -> bool {
    c.c == ' '
        && c.flags.is_empty()
        && crate::exact::no_extra(c)
        && matches!(c.bg, Color::Named(NamedColor::Background))
        && matches!(c.fg, Color::Named(NamedColor::Foreground))
}

/// Encode one row: cell count, then the cells.
pub(crate) fn encode_row(row: &[Cell], out: &mut Vec<u8>) {
    // Trailing default cells are not stored.
    let mut n = row.len();
    while n > 0 && is_default(&row[n - 1]) {
        n -= 1;
    }
    out.reserve(n + 2);
    put_len(out, n);
    let mut pfg = Color::Named(NamedColor::Foreground);
    let mut pbg = Color::Named(NamedColor::Background);
    let mut pflags = Flags::empty();
    let mut pextra: Option<&std::sync::Arc<alacritty_terminal::term::cell::CellExtra>> = None;
    let row = &row[..n];
    let mut i = 0;
    while i < n {
        // Hot loop: a run of cells with the same pen, no extras, ASCII: one byte each.
        if pextra.is_none() {
            let start = i;
            let default_pen = pflags.is_empty()
                && matches!(pfg, Color::Named(NamedColor::Foreground))
                && matches!(pbg, Color::Named(NamedColor::Background));
            if default_pen {
                // The common case, with constant patterns (single compares).
                while i < n {
                    let c = &row[i];
                    if !(c.c.is_ascii()
                        && c.extra.is_none()
                        && c.flags.is_empty()
                        && matches!(c.fg, Color::Named(NamedColor::Foreground))
                        && matches!(c.bg, Color::Named(NamedColor::Background)))
                    {
                        break;
                    }
                    i += 1;
                }
            }
            while i < n {
                let c = &row[i];
                if !(c.c.is_ascii()
                    && c.extra.is_none()
                    && c.flags == pflags
                    && c.fg == pfg
                    && c.bg == pbg)
                {
                    break;
                }
                i += 1;
            }
            if i > start {
                out.extend(row[start..i].iter().map(|c| c.c as u8));
                if i == n {
                    break;
                }
            }
        }
        let c = &row[i];
        i += 1;
        let mut mask = 0;
        if c.fg != pfg {
            mask |= M_FG;
        }
        if c.bg != pbg {
            mask |= M_BG;
        }
        if c.flags != pflags {
            mask |= M_FLAGS;
        }
        let extra = c.extra.as_ref().filter(|_| !crate::exact::no_extra(c));
        let same_extra = match (extra, pextra) {
            (None, None) => true,
            (Some(x), Some(y)) => std::sync::Arc::ptr_eq(x, y) || **x == **y,
            _ => false,
        };
        if !same_extra {
            mask |= if extra.is_some() { M_EXTRA } else { M_NO_EXTRA };
        }
        if mask != 0 {
            out.push(ESC);
            out.push(mask);
            if mask & M_FG != 0 {
                put_color(out, c.fg);
            }
            if mask & M_BG != 0 {
                put_color(out, c.bg);
            }
            if mask & M_FLAGS != 0 {
                out.extend_from_slice(&c.flags.bits().to_le_bytes());
            }
            if mask & M_EXTRA != 0 {
                let z = c.zerowidth().unwrap_or(&[]);
                put_len(out, z.len());
                for ch in z {
                    let mut b = [0; 4];
                    out.extend_from_slice(ch.encode_utf8(&mut b).as_bytes());
                }
                match c.underline_color() {
                    Some(u) => {
                        out.push(1);
                        put_color(out, u);
                    }
                    None => out.push(0),
                }
                match c.hyperlink() {
                    Some(h) => {
                        out.push(1);
                        put_str(out, h.id());
                        put_str(out, h.uri());
                    }
                    None => out.push(0),
                }
            }
            pfg = c.fg;
            pbg = c.bg;
            pflags = c.flags;
            pextra = extra;
        }
        if c.c.is_ascii() {
            out.push(c.c as u8);
        } else {
            let mut b = [0; 4];
            out.extend_from_slice(c.c.encode_utf8(&mut b).as_bytes());
        }
    }
}

fn get_char(b: &[u8], pos: &mut usize) -> char {
    let Some(&lead) = b.get(*pos) else {
        return ' ';
    };
    let len = match lead {
        0x00..=0x7F => 1,
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        _ => 4,
    };
    let end = (*pos + len).min(b.len());
    let c = std::str::from_utf8(&b[*pos..end])
        .ok()
        .and_then(|s| s.chars().next())
        .unwrap_or(' ');
    *pos = end;
    c
}

/// Decode the row at `pos`; returns the position after it. With `out`, the cells replace its
/// contents (padded with blanks to `cols`); without, the row is skipped (still parsed). Bad
/// input (an imported snapshot) gives odd cells, never a panic or more than `cols` of them.
pub(crate) fn decode_row(
    b: &[u8],
    mut pos: usize,
    cols: usize,
    mut out: Option<&mut Vec<Cell>>,
    link: &mut Option<Hyperlink>,
) -> usize {
    let n = get_len(b, &mut pos);
    if let Some(o) = out.as_deref_mut() {
        o.clear();
    }
    let mut cur = Cell::default();
    for _ in 0..n {
        if pos >= b.len() {
            break;
        }
        if b[pos] == ESC {
            let mask = b.get(pos + 1).copied().unwrap_or(0);
            pos += 2;
            if mask & M_FG != 0 {
                cur.fg = get_color(b, &mut pos);
            }
            if mask & M_BG != 0 {
                cur.bg = get_color(b, &mut pos);
            }
            if mask & M_FLAGS != 0 {
                let bits = u16::from_le_bytes([
                    b.get(pos).copied().unwrap_or(0),
                    b.get(pos + 1).copied().unwrap_or(0),
                ]);
                pos += 2;
                cur.flags = Flags::from_bits_retain(bits);
            }
            if mask & M_NO_EXTRA != 0 {
                cur.extra = None;
            }
            if mask & M_EXTRA != 0 {
                let mut c = Cell::default();
                let zn = get_len(b, &mut pos);
                for _ in 0..zn {
                    if pos >= b.len() {
                        break;
                    }
                    let z = get_char(b, &mut pos);
                    if out.is_some() {
                        c.push_zerowidth(z);
                    }
                }
                if b.get(pos).copied().unwrap_or(0) == 1 {
                    pos += 1;
                    let u = get_color(b, &mut pos);
                    c.set_underline_color(Some(u));
                } else {
                    pos += 1;
                }
                if b.get(pos).copied().unwrap_or(0) == 1 {
                    pos += 1;
                    let id = get_str(b, &mut pos);
                    let uri = get_str(b, &mut pos);
                    let h = match link.as_ref() {
                        Some(l) if l.id() == id && l.uri() == uri => l.clone(),
                        _ => {
                            let h = Hyperlink::new(Some(id), uri.to_owned());
                            *link = Some(h.clone());
                            h
                        }
                    };
                    c.set_hyperlink(Some(h));
                } else {
                    pos += 1;
                }
                cur.extra = c.extra;
            }
        }
        cur.c = match b.get(pos) {
            Some(&a) if a < 0x80 => {
                pos += 1;
                a as char
            }
            _ => get_char(b, &mut pos),
        };
        if let Some(o) = out.as_deref_mut()
            && o.len() < cols
        {
            o.push(cur.clone());
        }
    }
    if let Some(o) = out {
        o.resize(cols, Cell::default());
    }
    pos
}
