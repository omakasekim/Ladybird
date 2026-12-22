//! Regex search over the whole scrollback, incremental so it never blocks a frame.
//!
//! ```ignore
//! let mut s = Search::new("error\\[E\\d+\\]", None)?;
//! while !s.step(&term, 2000) { /* yield to the event loop, redraw the count */ }
//! let (i, n) = (s.nearest(term.cursor_abs_line(), false), s.count());
//! ```
//! Positions are absolute lines (see [`Terminal::viewport_to_abs`]), so they stay valid while
//! output arrives. After the content changes a lot, start a new `Search`.

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Direction, Line, Point};
use alacritty_terminal::term::search::{RegexIter, RegexSearch};

use alacritty_terminal::event::VoidListener;
use alacritty_terminal::term::cell::Cell;
use alacritty_terminal::term::{Config, Term, TermMode};

use crate::Terminal;

/// Escape `s` so [`Search::new`] matches it literally (the GUI's plain-text search fallback).
///
/// ```
/// use lb_term::search::escape;
/// assert_eq!(escape("a.b*c"), "a\\.b\\*c");
/// assert_eq!(escape("[x] #1 ~ok"), "\\[x\\] \\#1 \\~ok");
/// ```
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        if "\\.+*?()|[]{}^$#&-~".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// One match: inclusive start and end cells, `(absolute line, column)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SearchMatch {
    pub start: (i64, usize),
    pub end: (i64, usize),
}

pub struct Search {
    regex: RegexSearch,
    matches: Vec<SearchMatch>,
    sorted: bool,
    /// Next grid line (exclusive upper bound, absolute) still to scan, going upwards.
    next_abs: Option<i64>,
    done: bool,
    /// Stop collecting after this many matches (count shows "N+").
    pub limit: usize,
    /// Only lines at or after this absolute line (search within one command block).
    floor: Option<i64>,
    /// Cold scrollback rows (cold.rs) are searched in a scratch grid decoded per chunk.
    scratch: Option<Term<VoidListener>>,
    cold_rows: Vec<Vec<Cell>>,
}

/// Cold rows searched per step (plus up to 64 rows to finish a wrapped line).
const COLD_CHUNK: usize = 512;
const WRAP_MAX: usize = 64;

impl Search {
    /// `case_sensitive`: `None` = smart case (case-insensitive unless the pattern has capitals).
    pub fn new(pattern: &str, case_sensitive: Option<bool>) -> Result<Search, String> {
        let pat = match case_sensitive {
            Some(true) => format!("(?-i){pattern}"),
            Some(false) => format!("(?i){pattern}"),
            None => pattern.to_owned(),
        };
        let regex = RegexSearch::new(&pat).map_err(|e| e.to_string())?;
        Ok(Search {
            regex,
            matches: Vec::new(),
            sorted: true,
            next_abs: None,
            done: pattern.is_empty(),
            limit: 100_000,
            floor: None,
            scratch: None,
            cold_rows: Vec::new(),
        })
    }

    /// Search only absolute lines `start..=end` (one command block's output). Call before the
    /// first [`step`](Self::step).
    pub fn within(mut self, start: i64, end: i64) -> Search {
        self.floor = Some(start);
        self.next_abs = Some(end.saturating_add(1));
        if end < start {
            self.done = true;
        }
        self
    }

    pub fn is_done(&self) -> bool {
        self.done
    }

    /// Scan about `max_lines` more lines (newest first). Returns true when the whole scrollback
    /// has been searched.
    pub fn step(&mut self, t: &Terminal, max_lines: usize) -> bool {
        if self.done {
            return true;
        }
        let term = t.term();
        let grid = term.grid();
        let top_abs = t.top_abs();
        let mut first_line = -(grid.history_size() as i32);
        if let Some(f) = self.floor {
            first_line =
                first_line.max((f - top_abs).clamp(i64::from(i32::MIN), 0x3fff_ffff) as i32);
        }
        let last_line = grid.screen_lines() as i32 - 1;
        let upto_abs = self.next_abs.unwrap_or(top_abs + i64::from(last_line) + 1);
        let hot_first = top_abs - grid.history_size() as i64;
        if upto_abs <= hot_first && !t.term().mode().contains(TermMode::ALT_SCREEN) {
            return self.step_cold(t, upto_abs, max_lines);
        }
        // Grid line just above which we stop (exclusive end).
        let end_line = (upto_abs - top_abs - 1).min(i64::from(last_line)) as i32;
        if end_line < first_line {
            self.done = true;
            return true;
        }
        let mut start_line = (end_line - max_lines.max(1) as i32 + 1).max(first_line);
        // Do not split a soft-wrapped logical line between chunks.
        while start_line > first_line
            && grid[Line(start_line - 1)][..]
                .last()
                .is_some_and(|c| c.flags.contains(crate::CellFlags::WRAPLINE))
        {
            start_line -= 1;
        }
        let start = Point::new(Line(start_line), Column(0));
        let end = Point::new(Line(end_line), grid.last_column());
        for m in RegexIter::new(start, end, Direction::Right, term, &mut self.regex) {
            let (s, e) = (m.start(), m.end());
            self.matches.push(SearchMatch {
                start: (top_abs + i64::from(s.line.0), s.column.0),
                end: (top_abs + i64::from(e.line.0), e.column.0),
            });
            self.sorted = false;
            if self.matches.len() >= self.limit {
                self.done = true;
                break;
            }
        }
        self.next_abs = Some(top_abs + i64::from(start_line));
        if start_line <= first_line && !self.done {
            // Hot rows done; cold rows (if any, and above the floor) come next.
            self.done = t.term().mode().contains(TermMode::ALT_SCREEN)
                || self.cold_floor(t).is_none_or(|lo| lo >= hot_first);
        }
        self.done
    }

    /// Oldest cold line this search covers.
    fn cold_floor(&self, t: &Terminal) -> Option<i64> {
        if t.cold.is_empty() {
            return None;
        }
        Some(t.cold.first_abs().max(self.floor.unwrap_or(i64::MIN)))
    }

    /// One chunk of cold rows ending before `upto` (absolute, exclusive).
    fn step_cold(&mut self, t: &Terminal, upto: i64, max_lines: usize) -> bool {
        let Some(lo) = self.cold_floor(t) else {
            self.done = true;
            return true;
        };
        let upto = upto.min(t.hot_first_abs());
        if upto <= lo {
            self.done = true;
            self.scratch = None;
            return true;
        }
        let n = max_lines.clamp(1, COLD_CHUNK) as i64;
        let from = (upto - n).max(lo);
        let ext = (from - WRAP_MAX as i64).max(lo);
        let cols = usize::from(t.cols());
        t.cold.decode_range(ext, upto, cols, &mut self.cold_rows);
        // Do not split a soft-wrapped logical line between chunks.
        let mut i = (from - ext) as usize;
        while i > 0
            && self.cold_rows[i - 1]
                .last()
                .is_some_and(|c| c.flags.contains(crate::CellFlags::WRAPLINE))
        {
            i -= 1;
        }
        let from = ext + i as i64;
        let rows = &self.cold_rows[i..];
        let want = COLD_CHUNK + WRAP_MAX;
        let fits = self
            .scratch
            .as_ref()
            .is_some_and(|s| s.columns() == cols && s.screen_lines() == want);
        if !fits {
            let config = Config {
                scrolling_history: 0,
                ..Config::default()
            };
            self.scratch = Some(Term::new(
                config,
                &crate::Size { cols, rows: want },
                VoidListener,
            ));
        }
        if let Some(scratch) = self.scratch.as_mut() {
            let grid = scratch.grid_mut();
            for (r, cells) in rows.iter().enumerate() {
                let row = &mut grid[Line(r as i32)];
                for (c, cell) in cells.iter().enumerate().take(cols) {
                    row[Column(c)] = cell.clone();
                }
            }
        }
        if let Some(scratch) = self.scratch.as_ref()
            && !rows.is_empty()
        {
            let start = Point::new(Line(0), Column(0));
            let end = Point::new(Line(rows.len() as i32 - 1), Column(cols - 1));
            for m in RegexIter::new(start, end, Direction::Right, scratch, &mut self.regex) {
                let (s, e) = (m.start(), m.end());
                self.matches.push(SearchMatch {
                    start: (from + i64::from(s.line.0), s.column.0),
                    end: (from + i64::from(e.line.0), e.column.0),
                });
                self.sorted = false;
                if self.matches.len() >= self.limit {
                    self.done = true;
                    break;
                }
            }
        }
        self.next_abs = Some(from);
        if from <= lo || self.done {
            self.done = true;
            self.scratch = None;
            self.cold_rows = Vec::new();
        }
        self.done
    }

    /// Run to completion (tests, CLI).
    pub fn run(&mut self, t: &Terminal) {
        while !self.step(t, 10_000) {}
    }

    fn sort(&mut self) {
        if !self.sorted {
            self.matches.sort_unstable();
            self.matches.dedup();
            self.sorted = true;
        }
    }

    /// Matches found so far, top to bottom.
    pub fn matches(&mut self) -> &[SearchMatch] {
        self.sort();
        &self.matches
    }

    pub fn count(&self) -> usize {
        self.matches.len()
    }

    /// Index of the nearest match strictly after (`forward`) or before the absolute line/col.
    pub fn nearest_from(&mut self, at: (i64, usize), forward: bool) -> Option<usize> {
        self.sort();
        if self.matches.is_empty() {
            return None;
        }
        let i = self.matches.partition_point(|m| m.start <= at);
        Some(if forward {
            if i < self.matches.len() { i } else { 0 }
        } else {
            let j = self.matches.partition_point(|m| m.start < at);
            if j == 0 {
                self.matches.len() - 1
            } else {
                j - 1
            }
        })
    }

    /// Matches intersecting viewport rows of `t`, as `(row, start_col, end_col)` inclusive
    /// segments, for highlighting.
    pub fn visible(&mut self, t: &Terminal, out: &mut Vec<(usize, usize, usize)>) {
        out.clear();
        self.sort();
        if let Some(view) = t.view_rows() {
            // Folded view (GUI): rows are not consecutive lines.
            let cols = usize::from(t.cols());
            for (row, r) in view.iter().enumerate() {
                if r.hidden > 0 {
                    continue;
                }
                let line = r.abs;
                let from = self.matches.partition_point(|m| m.end.0 < line);
                for m in &self.matches[from..] {
                    if m.start.0 > line {
                        break;
                    }
                    let s = if line == m.start.0 { m.start.1 } else { 0 };
                    let e = if line == m.end.0 {
                        m.end.1
                    } else {
                        cols.saturating_sub(1)
                    };
                    out.push((row, s, e));
                }
            }
            return;
        }
        let top = t.viewport_to_abs(0);
        let bottom = top + i64::from(t.rows()) - 1;
        let cols = usize::from(t.cols());
        let from = self.matches.partition_point(|m| m.end.0 < top);
        for m in &self.matches[from..] {
            if m.start.0 > bottom {
                break;
            }
            for line in m.start.0.max(top)..=m.end.0.min(bottom) {
                let s = if line == m.start.0 { m.start.1 } else { 0 };
                let e = if line == m.end.0 {
                    m.end.1
                } else {
                    cols.saturating_sub(1)
                };
                out.push(((line - top) as usize, s, e));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_across_scrollback_incrementally() {
        let mut t = Terminal::new(40, 5, 10_000);
        for i in 0..3000 {
            t.feed(
                format!(
                    "line {i} {}\r\n",
                    if i % 100 == 7 { "ERROR here" } else { "ok" }
                )
                .as_bytes(),
            );
        }
        let mut s = Search::new("error", None).unwrap_or_else(|e| panic!("{e}"));
        let mut steps = 0;
        while !s.step(&t, 500) {
            steps += 1;
        }
        assert!(steps >= 5);
        assert_eq!(s.count(), 30);
        let ms = s.matches().to_vec();
        assert!(ms.windows(2).all(|w| w[0] < w[1]));
        // Text at the first match.
        let first = ms[0];
        assert_eq!(
            t.text_abs(first.start.0, first.start.0),
            "line 7 ERROR here"
        );
        // Case sensitive: no match for lowercase.
        let mut s2 = Search::new("error", Some(true)).unwrap_or_else(|e| panic!("{e}"));
        s2.run(&t);
        assert_eq!(s2.count(), 0);
        // Navigation wraps.
        let last = s.nearest_from((i64::MAX, 0), true);
        assert_eq!(last, Some(0));
        let prev = s.nearest_from((ms[3].start.0, ms[3].start.1), false);
        assert_eq!(prev, Some(2));
        assert!(Search::new("(", None).is_err());
    }

    #[test]
    fn visible_segments() {
        let mut t = Terminal::new(20, 4, 100);
        t.feed(b"abc foo\r\nfoo\r\nzzz");
        let mut s = Search::new("foo", None).unwrap_or_else(|e| panic!("{e}"));
        s.run(&t);
        let mut v = Vec::new();
        s.visible(&t, &mut v);
        assert_eq!(v, vec![(0, 4, 6), (1, 0, 2)]);
    }
}
