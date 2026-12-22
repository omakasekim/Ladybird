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

use crate::Terminal;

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
            matches: Vec::new(),
            sorted: true,
            next_abs: None,
            done: pattern.is_empty(),
            limit: 100_000,
        })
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
        let first_line = -(grid.history_size() as i32);
        let last_line = grid.screen_lines() as i32 - 1;
        let upto_abs = self.next_abs.unwrap_or(top_abs + i64::from(last_line) + 1);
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
        if start_line <= first_line {
            self.done = true;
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
