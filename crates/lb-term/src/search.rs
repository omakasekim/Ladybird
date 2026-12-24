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
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::search::{RegexIter, RegexSearch};

use alacritty_terminal::event::VoidListener;
use alacritty_terminal::term::{Config, Term};

use crate::Terminal;
use crate::needles::Needles;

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
    /// Finds the lines worth the engine's time.
    needles: Needles,
    matches: Vec<SearchMatch>,
    sorted: bool,
    /// Next grid line (exclusive upper bound, absolute) still to scan, going upwards.
    next_abs: Option<i64>,
    done: bool,
    /// Stop collecting after this many matches (count shows "N+").
    pub limit: usize,
    /// Only lines at or after this absolute line (search within one command block).
    floor: Option<i64>,
    /// Compressed scrollback rows (cold.rs) are searched in a scratch grid, decoded per chunk.
    scratch: Option<Term<VoidListener>>,
}

/// Is there, at the end of this last row of a range, the blank left by a wide char that went to the
/// next row? The engine steps over it together with the two cells after it, so also over the end of
/// the range, and then goes round the whole grid without ever stopping.
pub(crate) fn ends_in_a_spacer(row: &[Cell]) -> bool {
    row[row.len().saturating_sub(2)..]
        .iter()
        .any(|c| c.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER))
}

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
            needles: Needles::new(&pat),
            matches: Vec::new(),
            sorted: true,
            next_abs: None,
            done: pattern.is_empty(),
            limit: 100_000,
            floor: None,
            scratch: None,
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
        let top_abs = t.top_abs();
        let mut rows = t.rows_view();
        let mut first_line = rows.top();
        if let Some(f) = self.floor {
            first_line =
                first_line.max((f - top_abs).clamp(i64::from(i32::MIN), 0x3fff_ffff) as i32);
        }
        let last_line = rows.bottom();
        let upto_abs = self.next_abs.unwrap_or(top_abs + i64::from(last_line) + 1);
        // Grid line just above which we stop (exclusive end).
        let end_line = (upto_abs - top_abs - 1).clamp(i64::from(i32::MIN), i64::from(last_line));
        let end_line = end_line as i32;
        if end_line < first_line {
            self.done = true;
            self.scratch = None;
            return true;
        }
        let max_lines = max_lines.clamp(1, 1 << 24) as i32;
        let mut start_line = (end_line - max_lines + 1).max(first_line);
        // Do not split a soft-wrapped logical line between chunks.
        while start_line > first_line && crate::snapshot::wraps(rows.row(start_line - 1)) {
            start_line -= 1;
        }
        let ranges = self.needles.candidates(&mut rows, start_line, end_line);
        let last_column = term.grid().last_column();
        let hot = -(term.grid().history_size() as i32);
        for (from, to) in ranges {
            if self.done {
                break;
            }
            if from >= hot && !ends_in_a_spacer(rows.row(to)) {
                let start = Point::new(Line(from), Column(0));
                let end = Point::new(Line(to), last_column);
                self.collect(term, start, end, top_abs);
                continue;
            }
            // Some of these lines are compressed, or the engine would run past the last one: search
            // a copy of them.
            let n = (to - from + 1) as usize;
            let cols = last_column.0 + 1;
            let mut scratch = self
                .scratch
                .take()
                .filter(|s| s.columns() == cols && s.screen_lines() >= n)
                .unwrap_or_else(|| {
                    let config = Config {
                        scrolling_history: 0,
                        ..Config::default()
                    };
                    let size = crate::Size { cols, rows: n };
                    Term::new(config, &size, VoidListener)
                });
            for i in 0..n {
                scratch.grid_mut()[Line(i as i32)][..].clone_from_slice(rows.row(from + i as i32));
            }
            for cell in &mut scratch.grid_mut()[Line(n as i32 - 1)][..] {
                cell.flags.remove(Flags::LEADING_WIDE_CHAR_SPACER);
            }
            let start = Point::new(Line(0), Column(0));
            let end = Point::new(Line(n as i32 - 1), last_column);
            self.collect(&scratch, start, end, top_abs + i64::from(from));
            self.scratch = Some(scratch);
        }
        self.next_abs = Some(top_abs + i64::from(start_line));
        if start_line <= first_line {
            self.done = true;
        }
        if self.done {
            self.scratch = None;
        }
        self.done
    }

    /// Add the matches between two grid points; `base` is the absolute line of grid line 0.
    fn collect<T>(&mut self, term: &Term<T>, start: Point, end: Point, base: i64) {
        for m in RegexIter::new(start, end, Direction::Right, term, &mut self.regex) {
            let (s, e) = (m.start(), m.end());
            self.matches.push(SearchMatch {
                start: (base + i64::from(s.line.0), s.column.0),
                end: (base + i64::from(e.line.0), e.column.0),
            });
            self.sorted = false;
            if self.matches.len() >= self.limit {
                self.done = true;
                break;
            }
            // The engine takes the end of a match for the start of a line.
            if self.needles.line_start {
                break;
            }
        }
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

    /// `^` is the start of every line, and only that.
    #[test]
    fn matches_at_the_start_of_lines() {
        let mut t = Terminal::new(10, 4, 100);
        t.feed(b"xx\r\nerror 1\r\nyy\r\nerrorerror and error\r\n^error\r\nerr\r\nerror");
        let find = |p: &str| {
            let mut s = Search::new(p, None).unwrap();
            s.run(&t);
            s.matches().iter().map(|m| m.start).collect::<Vec<_>>()
        };
        assert_eq!(find("^error"), [(1, 0), (3, 0), (7, 0)]);
        assert_eq!(find("^e"), [(1, 0), (3, 0), (6, 0), (7, 0)]);
        // The blanks up to the last column are part of the line.
        assert_eq!(find("^(xx|yy) +$"), [(0, 0), (2, 0)]);
    }

    /// Skipping the lines that cannot match changes no result: whole, in small steps, within a
    /// few lines, and in compressed scrollback.
    #[test]
    fn skipping_lines_loses_no_match() {
        const PARTS: [&str; 26] = [
            "ab",
            "error",
            "ERROR 42",
            "b",
            " ",
            "    ",
            "한글",
            "가",
            "漢字かな",
            "👩\u{200d}💻",
            "e\u{301}",
            "K",
            "\u{212a}",
            "\r\n",
            "\r\n",
            "\r\n",
            "\t",
            "\x08",
            "\x1b[P",
            "\x1b[2@",
            "\x1b[K",
            "\x1b[A",
            "\x1b[3G",
            "\x1b[H",
            "\x1b[?7l",
            "\x1b[?7h",
        ];
        const PATTERNS: [&str; 12] = [
            "error",
            "ERROR",
            "error|한글",
            "ok|rk",
            "b +e",
            "^ab",
            "ab$",
            "가漢",
            "ab한*",
            "or[ -]4",
            "글가|字か",
            "  e",
        ];
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut below = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        let mut found = 0;
        for case in 0..80 {
            let (cols, rows) = ([2, 3, 5, 9, 20][below(5)], [1, 2, 6][below(3)]);
            let mut t = Terminal::new(cols, rows, 60);
            let mut data = String::new();
            for _ in 0..below(150) {
                data.push_str(PARTS[below(PARTS.len())]);
            }
            t.feed(data.as_bytes());
            let (from, len) = (below(8) as i64, below(8) as i64);
            for cold in [false, true] {
                if cold {
                    t.compact();
                }
                for p in PATTERNS {
                    for step in [3, 10_000] {
                        for part in [false, true] {
                            let run = |skip: bool| {
                                let mut s = Search::new(p, None).unwrap();
                                assert!(!s.needles.finders.is_empty(), "{p}");
                                if !skip {
                                    s.needles.finders.clear();
                                }
                                if part {
                                    s = s.within(from, from + len);
                                }
                                while !s.step(&t, step) {}
                                s.matches().to_vec()
                            };
                            let all = run(false);
                            found += all.len();
                            assert_eq!(
                                run(true),
                                all,
                                "case {case} {cols}x{rows} cold {cold} step {step} part {part} \
                                 pattern {p:?} data {data:?}"
                            );
                        }
                    }
                }
            }
        }
        assert!(found > 2_000, "{found}");
    }
}
