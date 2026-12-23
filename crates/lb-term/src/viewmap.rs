//! View-only folds for the GUI (collapsed command-block output).
//!
//! A fold hides a range of absolute lines behind one summary row. Nothing in the terminal
//! changes: the grid, scrollback, snapshot, search and selection text stay as they are. Only the
//! viewport accessors ([`Terminal::row`], [`Terminal::cursor`], [`Terminal::viewport_to_abs`],
//! [`Terminal::abs_line_to_viewport`], [`Terminal::selection_rect`], mouse points) read through
//! the row map, so the renderer, hit testing and highlights follow the folded view for free.
//!
//! Anchoring: while the view follows the output (scrolled to the bottom) the last line stays at
//! the bottom and folds pull older lines in from above. Scrolled back, the top line stays put
//! and folds pull later lines up, so `block.prev` keeps its prompt at the top. Scrolling into
//! the middle of a fold jumps over it in the scroll direction.
//!
//! Without folds, or when no fold touches the viewport, there is no map and every accessor
//! takes its plain path (one `Option` check).

use crate::Terminal;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::TermMode;

/// One row of a folded viewport.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewRow {
    /// Absolute line shown on this row; for a fold row, its first hidden line.
    pub abs: i64,
    /// A fold summary row standing for this many hidden lines (0 = a plain line).
    pub hidden: u32,
}

impl ViewRow {
    /// Whether the absolute line is drawn on (or hidden behind) this row.
    pub fn covers(&self, abs: i64) -> bool {
        abs >= self.abs && abs < self.abs + i64::from(self.hidden.max(1))
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ViewState {
    /// `Some` while a fold touches the viewport.
    pub(crate) rows: Option<Vec<ViewRow>>,
    /// The map changed since the last `reset_damage`: report full damage once.
    pub(crate) full_damage: bool,
    /// Raw anchor of the last map: (top anchored, line). Tells the scroll direction.
    last: Option<(bool, i64)>,
}

impl ViewState {
    pub(crate) fn clear(&mut self) {
        if self.rows.take().is_some() {
            self.full_damage = true;
        }
        self.last = None;
    }
}

/// Sorted, merged, non-empty fold ranges (inclusive).
fn normalize(folds: &[(i64, i64)]) -> Vec<(i64, i64)> {
    let mut v: Vec<(i64, i64)> = folds.iter().copied().filter(|(a, b)| a <= b).collect();
    v.sort_unstable();
    let mut out: Vec<(i64, i64)> = Vec::with_capacity(v.len());
    for (a, b) in v {
        match out.last_mut() {
            Some(l) if a <= l.1 + 1 => l.1 = l.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

impl Terminal {
    /// Fold these absolute line ranges (inclusive) out of the viewport, each behind one summary
    /// row. An empty list unfolds everything. Call before reading rows for a frame: the map is
    /// rebuilt from the current scroll position (it may also move the scroll position to jump
    /// over a fold). Returns true when the visible rows changed.
    pub fn set_folds(&mut self, folds: &[(i64, i64)]) -> bool {
        let before = self.view.rows.take();
        let rows = if folds.is_empty() || self.term.mode().contains(TermMode::ALT_SCREEN) {
            self.view.last = None;
            None
        } else {
            self.fold_rows(&normalize(folds))
        };
        let changed = before != rows;
        if changed {
            self.view.full_damage = true;
        }
        self.view.rows = rows;
        changed
    }

    /// The folded viewport, top to bottom, while any fold is visible.
    pub fn view_rows(&self) -> Option<&[ViewRow]> {
        self.view.rows.as_deref()
    }

    fn fold_rows(&mut self, folds: &[(i64, i64)]) -> Option<Vec<ViewRow>> {
        let rows = usize::from(self.rows());
        let first = self.first_abs_line();
        let last_line = self.top_abs() + rows as i64 - 1;
        let folds: Vec<(i64, i64)> = folds
            .iter()
            .map(|&(a, b)| (a.max(first), b.min(last_line)))
            .filter(|(a, b)| a <= b)
            .collect();
        if folds.is_empty() {
            self.view.last = None;
            return None;
        }
        let mut off = self.display_offset() as i64;
        let mut top = self.top_abs() - off;
        if off > 0 {
            // Scrolled into the middle of a fold: jump over it in the scroll direction.
            if let Some(&(a, b)) = folds.iter().find(|(a, b)| top > *a && top <= *b) {
                let down = matches!(self.view.last, Some((true, l)) if l < top);
                let want = if down { b + 1 } else { a };
                self.scroll_to_abs_line(want);
                off = self.display_offset() as i64;
                top = self.top_abs() - off;
            }
        }
        let mut out = Vec::with_capacity(rows);
        if off > 0 {
            self.view.last = Some((true, top));
            walk_down(&folds, top, last_line, rows, &mut out);
            if out.len() < rows {
                // Reached the end: follow the output again, the end at the bottom (no dead
                // scrolling through lines that would not move the view).
                self.scroll_to_bottom();
                self.view.last = Some((false, last_line));
                out.clear();
                walk_up(&folds, first, last_line, rows, &mut out);
            }
        } else {
            self.view.last = Some((false, last_line));
            walk_up(&folds, first, last_line, rows, &mut out);
        }
        if !out.iter().any(|r| r.hidden > 0) {
            return None;
        }
        // Folds pull older lines into view: they must be in the grid to be read as rows.
        if let Some(r) = out.iter().find(|r| r.hidden == 0) {
            self.thaw_to((self.top_abs() - r.abs).max(0) as usize);
        }
        Some(out)
    }

    /// Grid line of an absolute line, if it is stored.
    pub(crate) fn abs_to_grid_line(&self, abs: i64) -> Option<i32> {
        let line = abs - self.top_abs();
        let hist = self.term.grid().history_size() as i64;
        let screen = self.term.grid().screen_lines() as i64;
        (line >= -hist && line < screen).then_some(line as i32)
    }

    /// Display row of an absolute line in the folded view (its fold row when hidden).
    pub(crate) fn view_row_of(&self, rows: &[ViewRow], abs: i64) -> Option<usize> {
        rows.iter().position(|r| r.covers(abs))
    }
}

fn fold_row(a: i64, b: i64) -> ViewRow {
    ViewRow {
        abs: a,
        hidden: u32::try_from(b - a + 1).unwrap_or(u32::MAX),
    }
}

/// From `top` downwards until `rows` rows or past `last`.
fn walk_down(folds: &[(i64, i64)], top: i64, last: i64, rows: usize, out: &mut Vec<ViewRow>) {
    let mut line = top;
    let mut fi = folds.partition_point(|f| f.1 < line);
    while out.len() < rows && line <= last {
        match folds.get(fi) {
            Some(&(a, b)) if a <= line => {
                out.push(fold_row(a, b));
                line = b + 1;
                fi += 1;
            }
            _ => {
                out.push(ViewRow {
                    abs: line,
                    hidden: 0,
                });
                line += 1;
            }
        }
    }
}

/// From `last` upwards; when the stored lines run out, the view starts at `first` and the
/// rows below the end stay blank.
fn walk_up(folds: &[(i64, i64)], first: i64, last: i64, rows: usize, out: &mut Vec<ViewRow>) {
    let mut line = last;
    let mut fi = folds.partition_point(|f| f.0 <= line);
    while out.len() < rows && line >= first {
        match fi.checked_sub(1).and_then(|i| folds.get(i)) {
            Some(&(a, b)) if b >= line => {
                out.push(fold_row(a, b));
                line = a - 1;
                fi -= 1;
            }
            _ => {
                out.push(ViewRow {
                    abs: line,
                    hidden: 0,
                });
                line -= 1;
            }
        }
    }
    out.reverse();
    let mut next = last + 1;
    while out.len() < rows {
        // Past the end: rows with no stored line read as empty.
        out.push(ViewRow {
            abs: next,
            hidden: 0,
        });
        next += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn term_with(lines: usize, rows: u16) -> Terminal {
        let mut t = Terminal::new(20, rows, 1000);
        for i in 0..lines {
            t.feed(format!("l{i}\r\n").as_bytes());
        }
        t
    }

    fn texts(t: &Terminal) -> Vec<String> {
        (0..usize::from(t.rows())).map(|r| t.row_text(r)).collect()
    }

    #[test]
    fn normalize_merges_and_sorts() {
        assert_eq!(normalize(&[(5, 7), (1, 2), (3, 4), (9, 8)]), vec![(1, 7)]);
        assert_eq!(normalize(&[(10, 12), (1, 2)]), vec![(1, 2), (10, 12)]);
    }

    #[test]
    fn bottom_anchored_fold_pulls_lines_from_above() {
        // 30 lines then the cursor on an empty line 30; 5 rows: l26..l29, "".
        let mut t = term_with(30, 5);
        assert_eq!(t.row_text(0), "l26");
        assert!(t.set_folds(&[(27, 28)]));
        let rows = t.view_rows().map(<[ViewRow]>::to_vec).unwrap_or_default();
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[2], ViewRow { abs: 27, hidden: 2 });
        assert_eq!(texts(&t), vec!["l25", "l26", "", "l29", ""]);
        // The fold row reads as empty; its absolute line is the first hidden one.
        assert_eq!(t.viewport_to_abs(2), 27);
        assert_eq!(t.abs_line_to_viewport(28), Some(2));
        assert_eq!(t.abs_line_to_viewport(29), Some(3));
        // The cursor (line 30) is still on the last row.
        assert_eq!(t.cursor().row, Some(4));
        // Unfolding restores the plain viewport.
        assert!(t.set_folds(&[]));
        assert!(t.view_rows().is_none());
        assert_eq!(t.row_text(0), "l26");
    }

    #[test]
    fn folds_outside_the_view_make_no_map() {
        let mut t = term_with(30, 5);
        assert!(!t.set_folds(&[(40, 50)]));
        assert!(t.view_rows().is_none());
        // A fold far above still pulls nothing in when the view is not affected: the walk up
        // fills 5 rows before reaching it.
        assert!(!t.set_folds(&[(2, 3)]));
        assert!(t.view_rows().is_none());
    }

    #[test]
    fn top_anchored_when_scrolled_and_jumps_over_folds() {
        let mut t = term_with(60, 5);
        t.scroll_to_abs_line(10);
        assert_eq!(t.row_text(0), "l10");
        t.set_folds(&[(12, 40)]);
        assert_eq!(texts(&t), vec!["l10", "l11", "", "l41", "l42"]);
        assert_eq!(t.cursor().row, None);
        // Scrolling down into the fold jumps past it.
        t.scroll(-3); // top = 13, inside the fold
        t.set_folds(&[(12, 40)]);
        assert_eq!(t.row_text(0), "l41");
        // Scrolling up into it again lands on the fold row.
        t.scroll(5); // top = 36
        t.set_folds(&[(12, 40)]);
        assert_eq!(t.viewport_to_abs(0), 12);
        assert_eq!(t.view_rows().map(|r| r[0].hidden), Some(29));
    }

    #[test]
    fn selection_and_damage_follow_the_map() {
        let mut t = term_with(30, 5);
        t.set_folds(&[(27, 28)]);
        // Full damage once after the map changed.
        assert!(matches!(t.damage(), crate::Damage::Full));
        t.reset_damage();
        // Select the row after the fold ("l29") with the mouse.
        t.selection_start(crate::SelectionKind::Simple, 3, 0, false);
        t.selection_update(3, 2, true);
        assert_eq!(t.selection_text().as_deref(), Some("l29"));
        let r = t.selection_rect().map(|r| (r.start.0, r.end.0));
        assert_eq!(r, Some((3, 3)));
        // Selecting across the fold copies the hidden lines too (the fold is view-only).
        t.selection_start(crate::SelectionKind::Simple, 1, 0, false);
        t.selection_update(3, 2, true);
        assert_eq!(t.selection_text().as_deref(), Some("l26\nl27\nl28\nl29"));
    }

    #[test]
    fn search_within_a_range_and_on_folded_rows() {
        use crate::search::Search;
        let mut t = term_with(30, 5);
        let mut s = Search::new("l2", None)
            .unwrap_or_else(|e| panic!("{e}"))
            .within(20, 24);
        s.run(&t);
        let lines: Vec<i64> = s.matches().iter().map(|m| m.start.0).collect();
        assert_eq!(lines, vec![20, 21, 22, 23, 24]);
        let mut s = Search::new("l2", None).unwrap_or_else(|e| panic!("{e}"));
        s.run(&t);
        assert_eq!(s.count(), 11);
        t.set_folds(&[(27, 28)]);
        let mut out = Vec::new();
        s.visible(&t, &mut out);
        // Rows: l25, l26, fold, l29, "".
        let rows: Vec<usize> = out.iter().map(|o| o.0).collect();
        assert_eq!(rows, vec![0, 1, 3]);
    }

    #[test]
    fn short_history_leaves_blank_rows_at_the_bottom() {
        let mut t = term_with(4, 6);
        // l0..l3 then the cursor line; fold l1..l2.
        t.set_folds(&[(1, 2)]);
        assert_eq!(texts(&t), vec!["l0", "", "l3", "", "", ""]);
        assert_eq!(t.cursor().row, Some(3));
    }
}
