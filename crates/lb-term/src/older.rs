//! Scrollback in parts, for a client at the end of a slow link.
//!
//! Such a client starts with the newest lines ([`Terminal::snapshot_last`]) and gets the older ones
//! when somebody looks for them: [`Terminal::snapshot_lines`] is output that rebuilds a range of
//! lines in a terminal of one row, and [`Terminal::put_above`] takes them from there and puts them
//! above the lines of the terminal on screen, with their images.
//!
//! A client that comes back (its connection broke, or it did not look at the pane for a while) still
//! has a terminal with nearly all of the lines. It says so with a [`Held`]: how many, and checksums of
//! them in pieces. [`Terminal::find_held`] looks which of them this terminal has too, so that only the
//! others are sent, and [`Terminal::take_held`] moves them from the client's old terminal to its new
//! one.
//!
//! Line numbers alone would not do. Both terminals count the lines the same way until the width
//! changes: every line is wrapped anew then, and how many rows that makes depends on how many lines
//! there are. A server that was restarted counts from zero. So a number is only where to look first,
//! and what counts is that the checksums are the same.

use std::ops::Range;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::cell::Cell;
use alacritty_terminal::vte::ansi::{Color, Rgb};
use serde::{Deserialize, Serialize};

use crate::cold::{BLOCK_ROWS, Cold, Filling, is_default};
use crate::compact::{Rows, on_primary};
use crate::graphics::Budget;
use crate::{Block, Terminal};

/// Lines in the first two pieces a [`Held`] is made of. Every next one is twice as large, up to
/// [`LARGEST`]: close to the screen it is worth to know exactly what changed.
const SMALLEST: usize = 64;
const LARGEST: usize = 1024;
/// The most lines a [`Held`] speaks of, and the most that are searched for them.
const FAR: usize = 256 * 1024;
/// Lines of a [`Place`].
const PLACE: usize = 64;

/// Lines of history that a client still has ([`Terminal::held`]).
///
/// The checksums are 16 hexadecimal digits each, the newest lines first: pieces of 64, 64, 128, 256,
/// 512 lines, then of 1024 each; the last piece is what is left.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Held {
    pub cols: u16,
    /// The number of the line below the newest one, as far as the client knows.
    pub end: i64,
    pub lines: usize,
    pub sums: String,
}

/// Which lines of a [`Held`] are here as well ([`Terminal::find_held`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Same {
    /// The numbers here of the first of them and of the line below the last.
    pub first: i64,
    pub end: i64,
    /// How many of the client's newest lines are not among them.
    pub skip: usize,
}

impl Same {
    /// What the number of a client's line has to become higher by to be the one it has here; `end`
    /// is the [`Held::end`] it said.
    pub fn moved(&self, end: i64) -> i64 {
        self.end - (end - self.skip as i64)
    }
}

/// The oldest lines a client has, for asking what is above them ([`Terminal::place`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    pub cols: u16,
    /// The number of the first of them, as far as the client knows.
    pub line: i64,
    /// How far above the screen that is.
    pub above: i64,
    pub lines: usize,
    /// A checksum of them, as in [`Held`].
    pub sum: String,
}

#[inline(always)]
pub(crate) fn mix(h: u64, x: u64) -> u64 {
    let h = (h ^ x).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    h ^ (h >> 32)
}

fn color(c: Color) -> u64 {
    match c {
        Color::Named(n) => n as u64,
        Color::Indexed(i) => 1 << 24 | u64::from(i),
        Color::Spec(Rgb { r, g, b }) => {
            2 << 24 | u64::from(r) << 16 | u64::from(g) << 8 | u64::from(b)
        }
    }
}

/// A checksum of what a row shows. Rows that are the same for every reader (`exact::cell_eq`) have
/// the same. It is part of the protocol: [`Held`] and [`Place`] speak of these.
fn row_sum(row: &[Cell]) -> u64 {
    let used = row.len() - row.iter().rev().take_while(|c| is_default(c)).count();
    let mut h = used as u64;
    for c in &row[..used] {
        h = mix(
            h,
            u64::from(u32::from(c.c)) | u64::from(c.flags.bits()) << 32,
        );
        h = mix(h, color(c.fg) | color(c.bg) << 32);
        if crate::exact::no_extra(c) {
            continue;
        }
        for z in c.zerowidth().unwrap_or(&[]) {
            h = mix(h, u64::from(u32::from(*z)) | 1 << 62);
        }
        if let Some(u) = c.underline_color() {
            h = mix(h, color(u) | 2 << 62);
        }
        if let Some(l) = c.hyperlink() {
            // An id the terminal made up is another one in every terminal.
            let id = Some(l.id()).filter(|id| !crate::exact::own_link_id(id));
            for part in [id.unwrap_or_default(), l.uri()] {
                h = mix(h, part.len() as u64 | 3 << 62);
                for b in part.as_bytes().chunks(8) {
                    let mut x = [0; 8];
                    x[..b.len()].copy_from_slice(b);
                    h = mix(h, u64::from_le_bytes(x));
                }
            }
        }
    }
    h
}

/// Checksums of ranges of rows, from one of each row.
struct Sums {
    /// The number of the first row.
    first: i64,
    /// Of all rows before.
    upto: Vec<u64>,
    /// Powers of [`Sums::BASE`].
    pow: Vec<u64>,
}

impl Sums {
    const BASE: u64 = 0x5851_F42D_4C95_7F2D;

    fn new(first: i64, rows: impl Iterator<Item = u64>) -> Sums {
        let (mut upto, mut pow) = (vec![0u64], vec![1u64]);
        let (mut h, mut p) = (0u64, 1u64);
        for r in rows {
            h = h.wrapping_mul(Sums::BASE).wrapping_add(r);
            p = p.wrapping_mul(Sums::BASE);
            upto.push(h);
            pow.push(p);
        }
        Sums { first, upto, pow }
    }

    fn end(&self) -> i64 {
        self.first + self.upto.len() as i64 - 1
    }

    /// Of the `n` rows above line `end`; None when they are not all here.
    fn above(&self, end: i64, n: usize) -> Option<u64> {
        let to = usize::try_from(end.checked_sub(self.first)?).ok()?;
        let from = to.checked_sub(n)?;
        let all = *self.upto.get(to)?;
        Some(all.wrapping_sub(self.upto[from].wrapping_mul(self.pow[n])))
    }

    /// The lines `end` right below `n` rows with this sum, the last one first.
    fn ends(&self, n: usize, sum: u64) -> impl Iterator<Item = i64> + '_ {
        let ends = (self.first + n as i64..=self.end()).rev();
        ends.filter(move |&end| self.above(end, n) == Some(sum))
    }
}

/// The sizes of the pieces `lines` lines are divided into, the newest first.
fn pieces(lines: usize) -> impl Iterator<Item = usize> {
    let mut left = lines;
    let mut sizes = std::iter::once(SMALLEST).chain(std::iter::successors(Some(SMALLEST), |n| {
        Some((n * 2).min(LARGEST))
    }));
    std::iter::from_fn(move || {
        let n = sizes.next()?.min(left);
        left -= n;
        (n > 0).then_some(n)
    })
}

fn hex(digits: &[u8]) -> Option<u64> {
    if digits.len() != 16 || !digits.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    u64::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()
}

impl Held {
    /// The checksums; None when there are not as many as there should be.
    fn sums(&self) -> Option<Vec<u64>> {
        let (digits, rest) = self.sums.as_bytes().as_chunks::<16>();
        if !rest.is_empty() || self.lines > FAR || digits.len() != pieces(self.lines).count() {
            return None;
        }
        digits.iter().map(|d| hex(d)).collect()
    }
}

/// The pieces of a [`Held`] that `sums` has right above line `end`: the newest ones that follow one
/// another.
fn compare(sums: &Sums, end: i64, sizes: &[usize], held: &[u64]) -> Option<Same> {
    let mut at = end;
    let mut same: Option<Same> = None;
    for (&n, &sum) in sizes.iter().zip(held) {
        let above = at - n as i64;
        if sums.above(at, n) == Some(sum) {
            let new = Same {
                first: above,
                end: at,
                skip: (end - at) as usize,
            };
            same.get_or_insert(new).first = above;
        } else if same.is_some() {
            break;
        }
        at = above;
    }
    same
}

impl Terminal {
    /// Checksums of rows `lines` of the primary screen and its history, clamped to those there are.
    fn sums(&mut self, lines: Range<i64>) -> Sums {
        let (stored, top) = (self.first_stored_line(), self.top_abs());
        let bottom = top + self.term.screen_lines() as i64;
        let (from, to) = (lines.start.max(stored), lines.end.min(bottom));
        let images = self.gfx.line_sums();
        let cold = &self.cold;
        on_primary(&mut self.term, |t| {
            let mut rows = Rows::new(t, Some(cold));
            let sum = |l: i64| {
                let sum = row_sum(rows.row((l - top) as i32));
                images.get(&l).map_or(sum, |i| mix(sum, *i))
            };
            Sums::new(from, (from..to).map(sum))
        })
    }

    /// All lines, as far as that is reasonable.
    fn all_sums(&mut self) -> Sums {
        let bottom = self.top_abs() + self.term.screen_lines() as i64;
        self.sums(bottom - FAR as i64..bottom)
    }

    /// The history of the primary screen in a few words, for [`find_held`](Self::find_held) of the
    /// terminal it comes from. None without any.
    pub fn held(&mut self) -> Option<Held> {
        let end = self.top_abs();
        let lines = self.primary_history().min(FAR);
        if lines == 0 {
            return None;
        }
        let sums = self.sums(end - lines as i64..end);
        let mut at = end;
        let mut text = String::new();
        for n in pieces(lines) {
            text.push_str(&format!("{:016x}", sums.above(at, n)?));
            at -= n as i64;
        }
        Some(Held {
            cols: self.cols(),
            end,
            lines,
            sums: text,
        })
    }

    /// Which of the lines somebody has are the same in the history here.
    ///
    /// ```
    /// use lb_term::Terminal;
    /// let mut a = Terminal::new(20, 2, 100);
    /// a.feed(b"one\r\ntwo\r\nthree\r\nfour");
    /// let held = a.held().unwrap(); // one and two
    /// a.feed(b"\r\nfive\r\nsix");
    /// let same = a.find_held(&held).unwrap();
    /// assert_eq!((same.first, same.end, same.skip), (0, 2, 0));
    /// ```
    pub fn find_held(&mut self, held: &Held) -> Option<Same> {
        let wanted = held.sums()?;
        if held.cols != self.cols() || wanted.is_empty() {
            return None;
        }
        let sizes: Vec<usize> = pieces(held.lines).collect();
        let sums = self.sums(held.end.checked_sub(held.lines as i64)?..held.end);
        let mut same = compare(&sums, held.end, &sizes, &wanted);
        if same.is_none() {
            // They have other numbers. Lines that are the same as others tell nothing about where
            // they are, so whatever makes the most of the rest fit is right.
            let sums = self.all_sums();
            let mut below = 0;
            for (&n, &sum) in sizes.iter().zip(&wanted).take(4) {
                same = sums
                    .ends(n, sum)
                    .take(64)
                    .filter_map(|end| compare(&sums, end + below, &sizes, &wanted))
                    .max_by_key(|s| (s.end - s.first, s.end));
                if same.is_some() {
                    break;
                }
                below += n as i64;
            }
        }
        // A screen that has grown took some of them back.
        let mut same = same?;
        let over = (same.end - self.top_abs()).max(0);
        same.end -= over;
        same.skip += over as usize;
        (same.first < same.end).then_some(same)
    }

    /// The oldest lines there are on the primary screen, for [`find_place`](Self::find_place) of the
    /// terminal they come from.
    ///
    /// After the width changed the very first ones may be the end of a line whose beginning is not
    /// here: the terminal with all of it wrapped it in another way. The place is below them then, and
    /// [`put_above`](Self::put_above) replaces them.
    pub fn place(&mut self) -> Place {
        let (stored, top) = (self.first_stored_line(), self.top_abs());
        let bottom = top + self.term.screen_lines() as i64;
        let mut first = stored;
        if self.rewrapped {
            let cold = &self.cold;
            let end = on_primary(&mut self.term, |t| {
                let mut rows = Rows::new(t, Some(cold));
                let mut wraps = |l: i64| crate::snapshot::wraps(rows.row((l - top) as i32));
                (stored..bottom - 1).take_while(|&l| wraps(l)).count()
            });
            first = (stored + end as i64 + 1).min(bottom - 1);
        }
        // Lines on the screen can change until the other terminal hears of them.
        let end = (first + PLACE as i64).min(if first < top { top } else { bottom });
        let lines = (end - first) as usize;
        let sum = self.sums(first..end).above(end, lines).unwrap_or_default();
        Place {
            cols: self.cols(),
            line: first,
            above: top - first,
            lines,
            sum: format!("{sum:016x}"),
        }
    }

    /// A [`resize`](Self::resize) of a terminal without all the lines of the one it comes from, which
    /// gets the same size. False when their screens differ now: this one could use lines that are not
    /// here, and only another snapshot helps.
    pub fn resize_mirror(&mut self, cols: u16, rows: u16) -> bool {
        let (had, rows_before) = (self.primary_history(), self.term.screen_lines());
        self.resize(cols, rows);
        let taller = self.term.screen_lines().saturating_sub(rows_before);
        had >= taller && self.place().above > 0
    }

    /// The checksum of a [`Place`], if it can be one of this terminal.
    fn place_sum(&self, p: &Place) -> Option<u64> {
        let fits = p.cols == self.cols() && (1..=PLACE).contains(&p.lines);
        hex(p.sum.as_bytes()).filter(|_| fits)
    }

    /// Whether the lines of a [`Place`] are here and have the same numbers.
    pub fn has_place(&mut self, p: &Place) -> bool {
        let sum = self.place_sum(p);
        match p.line.checked_add(p.lines as i64) {
            Some(end) if sum.is_some() => self.sums(p.line..end).above(end, p.lines) == sum,
            _ => false,
        }
    }

    /// The number of the first line of a [`Place`] here. None when these lines are not here (any
    /// more).
    pub fn find_place(&mut self, p: &Place) -> Option<i64> {
        let sum = self.place_sum(p)?;
        if self.has_place(p) {
            return Some(p.line);
        }
        let n = p.lines;
        // Counted from the screen it is right whatever happened to the numbers, unless there is more
        // output by now, and then it is further up.
        let expected = self.top_abs().checked_sub(p.above)?;
        let sums = self.all_sums();
        sums.ends(n, sum)
            .map(|end| end - n as i64)
            .min_by_key(|l| (*l > expected, l.abs_diff(expected)))
    }

    /// Output that rebuilds history lines `lines` (clamped to those there are) in a terminal of one
    /// row: feed it with [`feed_snapshot`](Self::feed_snapshot), and all of them are in its history,
    /// for [`put_above`](Self::put_above). Images that begin in these lines come with them. Returns
    /// the number of the first line as well.
    pub fn snapshot_lines(&mut self, lines: Range<i64>) -> (Vec<u8>, i64) {
        let (stored, top) = (self.first_stored_line(), self.top_abs());
        let to = lines.end.clamp(stored, top);
        let from = lines.start.clamp(stored, to);
        let n = (to - from) as usize;
        let mut part = Terminal::new(self.cols(), 1, n);
        // Its images are the ones here: they do not count twice.
        part.set_graphics_budget(Budget::default());
        part.gfx.limits = self.gfx.limits;
        part.gfx.cell_px = self.gfx.cell_px;
        part.extra.graphemes = self.extra.graphemes;
        let cold = &self.cold;
        on_primary(&mut self.term, |t| {
            let mut rows = Rows::new(t, Some(cold));
            let mut at = from;
            while at < to {
                let end = (at + BLOCK_ROWS as i64).min(to);
                let mut block = Filling::default();
                for l in at..end {
                    block.row(rows.row((l - top) as i32));
                }
                part.cold.add(block);
                at = end;
            }
        });
        part.extra.evicted = n as u64;
        part.gfx.take_older(&self.gfx, from..to, -from);
        (part.snapshot(), from)
    }

    /// The line a [`snapshot_last`](Self::snapshot_last) with `lines` lines of history begins with:
    /// one further up when an image on the screen does.
    pub fn snapshot_first(&self, lines: usize) -> i64 {
        let (stored, top) = (self.first_stored_line(), self.top_abs());
        let first = stored.max(top.saturating_sub_unsigned(lines as u64));
        match first > stored {
            true => self.gfx.snapshot_first(first, top).max(stored),
            false => stored,
        }
    }

    /// The number of the first row of the primary screen.
    pub fn top_line(&self) -> i64 {
        self.top_abs()
    }

    /// Give the lines the numbers they have elsewhere: the first row of the primary screen becomes
    /// line `top`. No line stored gets a negative number. Returns how far they moved.
    pub fn set_top_line(&mut self, top: i64) -> i64 {
        let by = top.saturating_sub(self.top_abs());
        let by = by.max(-self.first_stored_line());
        if by != 0 {
            self.extra.evicted = self.extra.evicted.saturating_add_signed(by);
            for b in self.shell.blocks.iter_mut().chain(&mut self.shell.open) {
                b.move_by(by);
            }
            if let Some((line, _)) = &mut self.shell.cmd_at {
                *line += by;
            }
            self.gfx.move_lines(by);
            self.view.clear();
        }
        by
    }

    /// Put history lines `lines` of `older` right above line `at`, which is the first line here or
    /// one of the first: those before it are the same ones, cut off in the middle
    /// ([`place`](Self::place)), and go. Images and finished command blocks come along; `older` loses
    /// its oldest lines. Both must be equally wide. As many lines are taken as the scrollback has
    /// room for. Returns how many lines there are more.
    ///
    /// ```
    /// use lb_term::Terminal;
    /// let mut server = Terminal::new(20, 2, 100);
    /// server.feed(b"one\r\ntwo\r\nthree\r\nfour\r\nfive");
    /// let mut client = Terminal::new(20, 2, 100);
    /// client.feed_snapshot_at(&server.snapshot_last(1), server.snapshot_first(1));
    /// assert_eq!(client.text(true, None), "three\nfour\nfive");
    ///
    /// let place = client.place();
    /// let at = server.find_place(&place).unwrap();
    /// let (output, first) = server.snapshot_lines(at - 50..at);
    /// let mut older = Terminal::new(20, 1, 100);
    /// older.feed_snapshot(&output);
    /// let end = older.top_line();
    /// assert_eq!(client.put_above(place.line, &mut older, 0..end), 2);
    /// assert_eq!(client.text(true, None), "one\ntwo\nthree\nfour\nfive");
    /// assert_eq!(client.first_abs_line(), first);
    /// ```
    pub fn put_above(&mut self, at: i64, older: &mut Terminal, lines: Range<i64>) -> usize {
        let before = self.primary_history();
        let stale = match usize::try_from(at - self.first_stored_line()) {
            Ok(n) if n <= before && older.cols() == self.cols() => n,
            _ => return 0,
        };
        let room = self.scrollback.saturating_sub(before - stale) as i64;
        let first = older.first_stored_line().max(lines.start);
        let end = lines.end.min(older.top_abs());
        let from = first.max(end - room);
        if end != lines.end || from >= end {
            return 0;
        }
        let rewrapped = older.rewrapped && from == older.first_stored_line();
        let new = older.take_history(from..end);
        let n = new.len() as i64;
        self.freeze_first(stale);
        self.cold.trim_front(stale);
        if self.first_stored_line() < n {
            // Not numbered as elsewhere: there have to be numbers for them.
            self.set_top_line(self.top_abs() + n);
        }
        let by = self.first_stored_line() - end;
        let cols = self.term.columns();
        self.cold.put_front(new, cols);
        self.rewrapped = rewrapped;
        self.gfx.take_older(&older.gfx, from..end, by);
        let older: Vec<Block> = older
            .shell
            .blocks
            .iter()
            .filter(|b| b.prompt_line < end)
            .cloned()
            .collect();
        self.import_blocks(&older, by);
        self.primary_history().saturating_sub(before)
    }

    /// After a snapshot, with the numbers of the terminal it came from
    /// ([`feed_snapshot_at`](Self::feed_snapshot_at)): take the lines above it from `old`, the terminal
    /// that said what it [`held`](Self::held) and got `same` as the answer; `end` is the
    /// [`Held::end`] it said. Returns whether they join: with lines missing in between, none are
    /// taken.
    pub fn take_held(&mut self, old: &mut Terminal, end: i64, same: &Same) -> bool {
        let at = self.first_stored_line();
        if at > same.end {
            return false;
        }
        if at > same.first {
            let by = same.moved(end);
            self.put_above(at, old, same.first - by..at - by);
        }
        true
    }

    /// History lines `lines`, all of them there, compressed. All lines up to them and the other
    /// compressed ones go as well.
    fn take_history(&mut self, lines: Range<i64>) -> Cold {
        let stored = self.first_stored_line();
        let n = (lines.end - stored) as usize;
        self.freeze_first(n);
        let mut cold = std::mem::take(&mut self.cold);
        cold.truncate(n, self.term.columns());
        cold.trim_front((lines.start - stored) as usize);
        cold
    }
}

#[cfg(test)]
#[path = "older_tests.rs"]
mod tests;
