//! The rows of the selected file: what is on each line of the diff area, and the per-line work
//! (syntax colours, changed words) that is done only for lines that come into view.

use super::diff::{FileDiff, Hunk, LineKind};
use super::intra;
use super::lex::{self, Span, State};
use super::{ReviewView, Row};
use crate::render::mono;
use std::ops::Range;

/// Lines a file shows before "N more lines: enter to expand".
pub const COLLAPSED_LINES: usize = 400;

/// Tab stops of the diff, in columns.
pub const TAB: usize = 4;

/// No counterpart.
const NONE: u32 = u32::MAX;

/// Columns a line takes, tabs included.
pub fn columns(s: &str) -> usize {
    if !s.contains('\t') {
        return mono::cells(s);
    }
    let mut col = 0;
    for part in s.split_inclusive('\t') {
        let (text, tab) = match part.strip_suffix('\t') {
            Some(t) => (t, true),
            None => (part, false),
        };
        col += mono::cells(text);
        if tab {
            col += TAB - col % TAB;
        }
    }
    col
}

/// A place in a file that survives rebuilding the rows (other view, more context): a line by
/// its number, and how far below the top of the view it was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Anchor {
    old: Option<u32>,
    new: Option<u32>,
    below: usize,
}

/// The changed parts of a line, as byte ranges.
type Parts = Box<[Range<usize>]>;

/// Rows of one file and what has been worked out about its lines so far.
#[derive(Default)]
pub(crate) struct Rows {
    pub rows: Vec<Row>,
    /// Row of each hunk header.
    pub hunks: Vec<usize>,
    /// Where `n` / `p` stop: every group of changed lines.
    pub stops: Vec<usize>,
    /// The longest line, in columns.
    pub cols: usize,
    /// Per hunk and line: the line of the same hunk it is a new or old version of.
    mates: Vec<Vec<u32>>,
    /// Per hunk: the lines coloured so far, and the lexer state after them.
    lexed: Vec<Lexed>,
    /// Per hunk and line: the changed parts, once looked at.
    changed: Vec<Vec<Option<Parts>>>,
}

#[derive(Default)]
struct Lexed {
    spans: Vec<Box<[Span]>>,
    old: State,
    new: State,
}

/// A run of deletions, then additions, each with its `\ No newline` note.
struct Run {
    dels: Range<usize>,
    del_note: Option<usize>,
    adds: Range<usize>,
    add_note: Option<usize>,
    end: usize,
}

fn run_at(h: &Hunk, start: usize) -> Run {
    let kind = |i: usize| h.lines.get(i).map(|l| l.kind);
    let mut i = start;
    while kind(i) == Some(LineKind::Del) {
        i += 1;
    }
    let dels = start..i;
    let mut del_note = None;
    if !dels.is_empty() && kind(i) == Some(LineKind::NoNewline) {
        del_note = Some(i);
        i += 1;
    }
    let from = i;
    while kind(i) == Some(LineKind::Add) {
        i += 1;
    }
    let adds = from..i;
    let mut add_note = None;
    if !adds.is_empty() && kind(i) == Some(LineKind::NoNewline) {
        add_note = Some(i);
        i += 1;
    }
    Run {
        dels,
        del_note,
        adds,
        add_note,
        end: i,
    }
}

impl Rows {
    pub fn build(f: &FileDiff, split: bool, expanded: bool) -> Rows {
        let mut out = Rows::default();
        if f.binary {
            out.rows.push(Row::Binary);
            return out;
        }
        if f.hunks.is_empty() && f.cut_lines == 0 {
            out.rows.push(Row::NoText);
            return out;
        }
        let total = f.line_count();
        let mut budget = if expanded {
            usize::MAX
        } else {
            COLLAPSED_LINES
        };
        let mut shown = 0;
        for (hi, h) in f.hunks.iter().enumerate() {
            out.lexed.push(Lexed::default());
            out.changed.push(vec![None; h.lines.len()]);
            out.mates.push(vec![NONE; h.lines.len()]);
            if budget == 0 {
                continue;
            }
            let header = out.rows.len();
            out.hunks.push(header);
            out.rows.push(Row::Hunk(hi));
            let mut first = true;
            let mut i = 0;
            while i < h.lines.len() && budget > 0 {
                if h.lines[i].kind == LineKind::Context || h.lines[i].kind == LineKind::NoNewline {
                    out.rows.push(if split {
                        Row::Pair(Some((hi, i)), Some((hi, i)))
                    } else {
                        Row::Line(hi, i)
                    });
                    shown += 1;
                    budget -= 1;
                    i += 1;
                    continue;
                }
                out.stop(header, first);
                first = false;
                let (n, whole) = out.run(hi, h, i, split, budget);
                shown += n;
                budget = if whole { budget - n } else { 0 };
                i += n;
            }
        }
        for h in &f.hunks {
            for l in &h.lines {
                out.cols = out.cols.max(columns(&l.text));
            }
        }
        if shown < total {
            out.rows.push(Row::More(total - shown));
        }
        if f.cut_lines > 0 {
            out.rows.push(Row::Cut(f.cut_lines));
        }
        out
    }

    /// The next row starts a group of changes: a place for `n` / `p`. The first group of a hunk
    /// is shown from the header when that is close.
    fn stop(&mut self, header: usize, first: bool) {
        let at = self.rows.len();
        let s = if first && at - header <= 8 {
            header
        } else {
            at.saturating_sub(3).max(header)
        };
        if self.stops.last().is_none_or(|&l| s > l) {
            self.stops.push(s);
        }
    }

    /// Adds the rows of the run that starts at line `i`, at most `budget` lines of it. Returns
    /// how many lines that were and whether it was the whole run.
    fn run(&mut self, hi: usize, h: &Hunk, i: usize, split: bool, budget: usize) -> (usize, bool) {
        let r = run_at(h, i);
        let text = |k: usize| h.lines[k].text.as_str();
        let dels: Vec<&str> = r.dels.clone().map(text).collect();
        let adds: Vec<&str> = r.adds.clone().map(text).collect();
        let pairs = intra::align(&dels, &adds);
        for p in &pairs {
            if let (true, Some(d), Some(a)) = (p.similar, p.del, p.add) {
                let (d, a) = (r.dels.start + d, r.adds.start + a);
                self.mates[hi][d] = a as u32;
                self.mates[hi][a] = d as u32;
            }
        }
        let n = (r.end - i).min(budget);
        if !split {
            self.rows.extend((i..i + n).map(|k| Row::Line(hi, k)));
            return (n, n == r.end - i);
        }
        let mut used = 0;
        let notes =
            (r.del_note.is_some() || r.add_note.is_some()).then_some((r.del_note, r.add_note));
        let sides = pairs
            .iter()
            .map(|p| {
                (
                    p.del.map(|d| r.dels.start + d),
                    p.add.map(|a| r.adds.start + a),
                )
            })
            .chain(notes);
        for (a, b) in sides {
            let lines = usize::from(a.is_some()) + usize::from(b.is_some());
            if used + lines > budget {
                // Half a pair would read as a pure deletion.
                return (used, false);
            }
            used += lines;
            self.rows
                .push(Row::Pair(a.map(|k| (hi, k)), b.map(|k| (hi, k))));
        }
        (used, true)
    }

    /// Works out colours and changed words of the lines in `rows` (the visible ones). A hunk is
    /// coloured from its start, once, because comments and strings run over lines.
    pub fn prepare(&mut self, f: &FileDiff, rows: Range<usize>) {
        let lang = lex::lang_for(f.path());
        for k in rows {
            let lines = match self.rows.get(k) {
                Some(&Row::Line(h, l)) => [Some((h, l)), None],
                Some(&Row::Pair(a, b)) => [a, b],
                _ => continue,
            };
            for (h, l) in lines.into_iter().flatten() {
                let hunk = &f.hunks[h];
                if let Some(lang) = lang {
                    self.lexed[h].reach(lang, hunk, l);
                }
                self.compare(hunk, h, l);
            }
        }
    }

    fn compare(&mut self, hunk: &Hunk, h: usize, l: usize) {
        let mate = self.mates[h][l];
        if mate == NONE || self.changed[h][l].is_some() {
            return;
        }
        let mate = mate as usize;
        let (d, a) = if hunk.lines[l].kind == LineKind::Del {
            (l, mate)
        } else {
            (mate, l)
        };
        let (x, y) = intra::changes(&hunk.lines[d].text, &hunk.lines[a].text);
        self.changed[h][d] = Some(x.into());
        self.changed[h][a] = Some(y.into());
    }

    /// Colours of a prepared line (empty: draw it plain).
    pub fn spans(&self, h: usize, l: usize) -> &[Span] {
        self.lexed
            .get(h)
            .and_then(|x| x.spans.get(l))
            .map_or(&[], |s| s)
    }

    /// The parts of a prepared line that differ from its counterpart.
    pub fn changed(&self, h: usize, l: usize) -> &[Range<usize>] {
        self.changed
            .get(h)
            .and_then(|x| x.get(l))
            .and_then(Option::as_deref)
            .unwrap_or(&[])
    }

    /// Lines coloured so far (tests).
    #[cfg(test)]
    pub fn lexed_lines(&self) -> usize {
        self.lexed.iter().map(|l| l.spans.len()).sum()
    }
}

impl Lexed {
    fn reach(&mut self, lang: lex::Lang, h: &Hunk, line: usize) {
        while self.spans.len() <= line {
            let Some(l) = h.lines.get(self.spans.len()) else {
                return;
            };
            let s = match l.kind {
                LineKind::Del => lex::spans(lang, &l.text, &mut self.old),
                LineKind::Add => lex::spans(lang, &l.text, &mut self.new),
                LineKind::Context => {
                    let s = lex::spans(lang, &l.text, &mut self.new);
                    self.old = self.new;
                    s
                }
                LineKind::NoNewline => Vec::new(),
            };
            self.spans.push(s.into());
        }
    }
}

impl ReviewView {
    /// Rebuilds the rows of the selected file when the file, view, expansion or its content
    /// changed.
    pub fn rows(&mut self) -> &[Row] {
        let expanded = self.expanded.contains(&self.file);
        let key = (self.file, self.split, expanded, self.revision);
        if self.cache_key != Some(key) {
            self.cache_key = Some(key);
            self.cache = match self.diff.as_ref().and_then(|d| d.files.get(self.file)) {
                Some(f) => Rows::build(f, self.split, expanded),
                None => Rows::default(),
            };
        }
        &self.cache.rows
    }

    pub(crate) fn hunk_rows(&mut self) -> &[usize] {
        let _ = self.rows();
        &self.cache.hunks
    }

    /// Changes how the rows are laid out and keeps the reader's place.
    pub(crate) fn keeping_place(&mut self, change: impl FnOnce(&mut Self)) {
        let at = self.anchor();
        change(self);
        if let Some(a) = at {
            self.restore(a);
        }
    }

    /// The first line at or below the top of the view, preferring a changed one that is visible.
    pub(crate) fn anchor(&mut self) -> Option<Anchor> {
        let (top, page) = (self.scroll, self.page.max(1));
        let _ = self.rows();
        let f = self.diff.as_ref()?.files.get(self.file)?;
        let mut first = None;
        for (below, row) in self.cache.rows.iter().skip(top).take(page).enumerate() {
            let (h, l) = match *row {
                Row::Line(h, l) => (h, l),
                Row::Pair(a, b) => match b.or(a) {
                    Some(x) => x,
                    None => continue,
                },
                _ => continue,
            };
            let line = &f.hunks[h].lines[l];
            if line.kind == LineKind::NoNewline {
                continue;
            }
            let a = Anchor {
                old: line.old,
                new: line.new,
                below,
            };
            if line.kind != LineKind::Context {
                return Some(a);
            }
            first = first.or(Some(a));
        }
        first
    }

    /// Scrolls so the anchored line, or the one nearest to it, is where it was.
    pub(crate) fn restore(&mut self, a: Anchor) {
        let _ = self.rows();
        let Some(f) = self.diff.as_ref().and_then(|d| d.files.get(self.file)) else {
            return;
        };
        let far = |(h, l): (usize, usize)| {
            let l = &f.hunks[h].lines[l];
            match a.new {
                Some(n) => l.new.map(|v| v.abs_diff(n)),
                None => l.old.zip(a.old).map(|(v, o)| v.abs_diff(o)),
            }
        };
        let nearest = self
            .cache
            .rows
            .iter()
            .enumerate()
            .filter_map(|(i, r)| {
                let d = match *r {
                    Row::Line(h, l) => far((h, l)),
                    Row::Pair(x, y) => [x, y].into_iter().flatten().filter_map(far).min(),
                    _ => None,
                };
                d.map(|d| (d, i))
            })
            .min();
        if let Some((_, r)) = nearest {
            self.scroll = r.saturating_sub(a.below);
        }
    }

    /// n / p: the next or previous group of changes, moving on to the neighbouring file at
    /// either end.
    pub fn step_hunk(&mut self, forward: bool) {
        let cur = self.scroll;
        self.scroll_px = 0.0;
        let _ = self.rows();
        let stops = &self.cache.stops;
        if forward {
            if let Some(&r) = stops.iter().find(|&&r| r > cur) {
                self.scroll = r;
            } else if self.file + 1 < self.files().len() {
                self.select_file(self.file + 1);
            }
        } else if let Some(&r) = stops.iter().rev().find(|&&r| r < cur) {
            self.scroll = r;
        } else if self.file > 0 {
            self.select_file(self.file - 1);
            let _ = self.rows();
            self.scroll = self.cache.stops.last().copied().unwrap_or(0);
        }
    }

    /// The hunk the view is at (the last hunk header at or above the top row), rebuilding the
    /// rows first. Tests only: drawing uses [`Self::cached_hunk`].
    #[cfg(test)]
    pub fn current_hunk(&mut self) -> Option<usize> {
        let _ = self.rows();
        self.cached_hunk()
    }

    /// The hunk the view is at (the last hunk header at or above the top row), from the rows
    /// built last frame (no rebuild; `&self`).
    pub fn cached_hunk(&self) -> Option<usize> {
        let hr = &self.cache.hunks;
        if hr.is_empty() {
            return None;
        }
        Some(hr.iter().rposition(|&r| r <= self.scroll).unwrap_or(0))
    }

    /// Moves the view by `d` rows. A jump to a change near the end of the file may have put
    /// the top further down than plain scrolling goes; that place is kept until scrolling up.
    pub(crate) fn scroll_by(&mut self, d: isize) {
        let len = self.rows().len();
        let max = len.saturating_sub(self.page.max(1)).max(self.scroll) as isize;
        self.scroll = (self.scroll as isize).saturating_add(d).clamp(0, max) as usize;
        self.scroll_px = 0.0;
    }

    /// Wheel: moves by pixels, so a slow swipe is not lost to rounding.
    pub(crate) fn scroll_pixels(&mut self, px: f32, row_h: f32) {
        let at = self.scroll_px + px;
        let rows = (at / row_h).floor();
        self.scroll_by(rows as isize);
        let last = self.rows().len().saturating_sub(self.page.max(1));
        // No partial row past either end.
        let blocked = (rows < 0.0 && self.scroll == 0 && at < 0.0) || self.scroll >= last;
        self.scroll_px = if blocked { 0.0 } else { at - rows * row_h };
    }

    /// Moves sideways by `d` columns; the longest line stays reachable to its end.
    pub(crate) fn scroll_columns(&mut self, d: isize) {
        let _ = self.rows();
        let max = (self.cache.cols + 1).saturating_sub(self.page_cols.max(1));
        self.hscroll = (self.hscroll as isize)
            .saturating_add(d)
            .clamp(0, max as isize) as usize;
    }
}

#[cfg(test)]
mod tests {
    use super::super::diff::{Limits, parse};
    use super::*;

    fn file(body: &str) -> FileDiff {
        let olds = body.lines().filter(|l| !l.starts_with(['+', '\\'])).count();
        let news = body.lines().filter(|l| !l.starts_with(['-', '\\'])).count();
        let text = format!(
            "diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -1,{olds} +1,{news} @@\n{body}"
        );
        parse(&text, Limits::default()).files.remove(0)
    }

    #[test]
    fn columns_count_tabs_and_wide_characters() {
        assert_eq!(columns("abc"), 3);
        assert_eq!(columns("\tx"), 5);
        assert_eq!(columns("ab\tx"), 5);
        assert_eq!(columns("abcd\tx"), 9);
        assert_eq!(columns("한\tx"), 5);
        assert_eq!(columns("\t\t"), 8);
    }

    #[test]
    fn split_rows_face_similar_lines_and_keep_newline_notes() {
        let f = file(
            " a\n-let one = 1;\n-print(one);\n+// note about it\n+let one = 11;\n+print(one, two);\n b\n",
        );
        let r = Rows::build(&f, true, false);
        assert_eq!(
            r.rows[2..5],
            [
                Row::Pair(None, Some((0, 3))),
                Row::Pair(Some((0, 1)), Some((0, 4))),
                Row::Pair(Some((0, 2)), Some((0, 5))),
            ],
            "{:?}",
            r.rows
        );
        let f = file("-a = 1\n\\ No newline at end of file\n+a = 2\n");
        let r = Rows::build(&f, true, false);
        assert_eq!(
            r.rows[1..],
            [
                Row::Pair(Some((0, 0)), Some((0, 2))),
                Row::Pair(Some((0, 1)), None)
            ]
        );
        // Unified keeps git's order.
        let r = Rows::build(&f, false, false);
        assert_eq!(r.rows.len(), 4);
    }

    #[test]
    fn colours_and_changes_are_worked_out_on_demand() {
        let mut body = String::new();
        for i in 0..3000 {
            body.push_str(&format!("+let x{i} = {i};\n"));
        }
        let f = file(&body);
        let mut r = Rows::build(&f, false, true);
        assert_eq!(r.rows.len(), 3001);
        assert_eq!(r.lexed_lines(), 0, "nothing coloured before it is seen");
        r.prepare(&f, 0..40);
        assert_eq!(r.lexed_lines(), 39);
        assert!(!r.spans(0, 10).is_empty());
        r.prepare(&f, 0..40);
        assert_eq!(r.lexed_lines(), 39);

        let f = file("-let a = 1;\n+let a = 2;\n");
        let mut r = Rows::build(&f, false, false);
        assert!(r.changed(0, 0).is_empty());
        r.prepare(&f, 0..3);
        assert_eq!(r.changed(0, 0), std::slice::from_ref(&(8..9)));
        assert_eq!(r.changed(0, 1), std::slice::from_ref(&(8..9)));
    }

    #[test]
    fn stops_are_groups_of_changes() {
        let mut body = String::new();
        for i in 0..60 {
            if i == 2 || i == 30 || i == 31 || i == 50 {
                body.push_str(&format!("+new {i}\n"));
            } else {
                body.push_str(&format!(" line {i}\n"));
            }
        }
        let r = Rows::build(&file(&body), false, false);
        // Row 0 is the header: the first change is close to it; the others keep two lines above.
        assert_eq!(r.stops, [0, 28, 48]);
        assert_eq!(r.hunks, [0]);
    }

    #[test]
    fn collapsing_never_splits_a_pair() {
        let mut body = String::new();
        for i in 0..350 {
            body.push_str(&format!("-old {i}\n"));
        }
        for i in 0..350 {
            body.push_str(&format!("+new {i}\n"));
        }
        let f = file(&body);
        let r = Rows::build(&f, true, false);
        assert_eq!(*r.rows.last().unwrap(), Row::More(300));
        assert!(
            r.rows[1..r.rows.len() - 1]
                .iter()
                .all(|r| matches!(r, Row::Pair(Some(_), Some(_))))
        );
        assert_eq!(r.rows.len(), 1 + 200 + 1);
    }
}
