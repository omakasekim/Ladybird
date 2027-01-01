//! Memory of an idle terminal: freezing old scrollback rows (cold.rs), thawing them when they
//! are needed as rows again, and giving back alacritty's spare rows.
//!
//! Nothing here runs while output is parsed. See cold.rs for the design.

use alacritty_terminal::grid::{Dimensions, Grid};
use alacritty_terminal::index::Line;
use alacritty_terminal::term::cell::Cell;
use alacritty_terminal::term::{Term, TermMode};

use crate::cold::{BLOCK_ROWS, Cold, KEEP_ROWS, Reader, SPARE_ROWS};
use crate::{Listener, Terminal};

/// Rows thawed at a time when scrolling up (alacritty allocates history rows by the thousand).
const THAW_ROWS: usize = 1000;

/// What is known about the row buffers of alacritty's two grids.
#[derive(Default)]
pub(crate) struct Slack {
    /// Rows (history and screen) the primary ring had room for after the last trim. More rows
    /// than that means the ring grew since; 0 forces the next trim.
    ring: usize,
    /// The alternate grid may hold spare rows (a resize adds up to 1000).
    alt: bool,
}

impl Slack {
    pub fn new(rows: usize) -> Slack {
        Slack {
            ring: rows,
            alt: false,
        }
    }

    /// The buffers were reallocated or shrunk: look at them again when idle.
    pub fn changed(&mut self) {
        self.ring = 0;
    }

    pub fn resized(&mut self) {
        self.ring = 0;
        self.alt = true;
    }
}

/// Run `f` with the primary screen active. On the alternate screen that takes two swaps:
/// alacritty clears the alternate grid when it is entered, so it is set aside meanwhile. The
/// primary screen's saved cursor becomes its cursor, which is what entering the alternate
/// screen made it already.
pub(crate) fn on_primary<R>(
    term: &mut Term<Listener>,
    f: impl FnOnce(&mut Term<Listener>) -> R,
) -> R {
    if !term.mode().contains(TermMode::ALT_SCREEN) {
        return f(term);
    }
    let alt = std::mem::replace(term.grid_mut(), Grid::new(1, 1, 0));
    let selection = term.selection.take();
    term.swap_alt();
    let r = f(term);
    term.swap_alt();
    *term.grid_mut() = alt;
    term.selection = selection;
    r
}

/// After a change of the column count. alacritty clears a recycled row only as far as it was
/// written to and takes the cells after that for equal, but widened and rewrapped rows do not
/// keep to it: colours of old lines showed up in new ones. Marked as written to the end, every row
/// is cleared in full the next time.
pub(crate) fn mark_written(term: &mut Term<Listener>) {
    if term.mode().contains(TermMode::ALT_SCREEN) {
        mark(term.grid_mut());
        on_primary(term, |t| mark(t.grid_mut()));
    } else {
        mark(term.grid_mut());
        on_alternate_grid(term, mark);
    }
}

/// [`mark_written`] for one grid.
pub(crate) fn mark(grid: &mut Grid<Cell>) {
    for l in -(grid.history_size() as i32)..grid.screen_lines() as i32 {
        let _ = &mut grid[Line(l)][..];
    }
}

/// Run `f` on the inactive alternate grid (the primary screen is active).
fn on_alternate_grid(term: &mut Term<Listener>, f: impl FnOnce(&mut Grid<Cell>)) {
    // Entering the alternate screen overwrites the primary's saved cursor and selection.
    let saved = term.grid().saved_cursor.clone();
    let selection = term.selection.take();
    term.swap_alt();
    f(term.grid_mut());
    term.swap_alt();
    term.grid_mut().saved_cursor = saved;
    term.selection = selection;
}

/// Move the oldest `n` history rows of the active (primary) grid into `cold`. With `last`, also
/// free the rows this leaves over, except [`SPARE_ROWS`].
fn freeze(grid: &mut Grid<Cell>, cold: &mut Cold, n: usize, limit: usize, last: bool) {
    let hist = grid.history_size();
    let top = -(hist as i32);
    let mut at = 0;
    while at < n {
        let end = (at + BLOCK_ROWS).min(n);
        cold.push((at..end).map(|i| &grid[Line(top + i as i32)][..]));
        at = end;
    }
    if last {
        grid.update_history(hist - n + SPARE_ROWS.min(n));
        grid.truncate();
    }
    grid.update_history(hist - n);
    grid.update_history(limit);
}

/// Free the primary ring's spare rows, except [`SPARE_ROWS`] when it has a history.
fn trim_ring(grid: &mut Grid<Cell>, limit: usize) {
    let hist = grid.history_size();
    let spare = if hist == 0 {
        0
    } else {
        SPARE_ROWS.min(limit.saturating_sub(hist))
    };
    if spare > 0 {
        // alacritty only allocates by the thousand: grow, cut, shrink back.
        grid.update_history(hist + spare);
        grid.initialize_all();
        grid.truncate();
        grid.update_history(hist);
    } else {
        grid.truncate();
    }
    grid.update_history(limit);
}

impl Terminal {
    /// Rows of the primary screen's history still in alacritty's grid.
    fn hot_history(&self) -> usize {
        if self.term.mode().contains(TermMode::ALT_SCREEN) {
            self.extra.main_history
        } else {
            self.term.grid().history_size()
        }
    }

    /// Bytes that the history takes which is not compressed (memory decisions). A few operations.
    ///
    /// ```
    /// let mut t = lb_term::Terminal::new(80, 24, 10_000);
    /// t.feed("line\r\n".repeat(5000).as_bytes());
    /// let before = t.hot_bytes();
    /// while t.compact_step(256) {}
    /// assert!(before > 5_000_000 && t.hot_bytes() < before / 10);
    /// ```
    pub fn hot_bytes(&self) -> usize {
        self.hot_history() * self.term.columns() * size_of::<Cell>()
    }

    /// Whether the rows on screen or selected pin the history (scrolled back, folded, selected).
    fn pinned(&self) -> bool {
        self.term.selection.is_some()
            || self.view.rows.is_some()
            || self.term.grid().display_offset() > 0
    }

    /// Whether [`compact_step`](Self::compact_step) has something to do. A few comparisons.
    pub fn wants_compaction(&self) -> bool {
        if self.pinned() {
            return false;
        }
        let hot = self.hot_history();
        (self.compress && hot >= KEEP_ROWS + BLOCK_ROWS)
            || hot + self.term.screen_lines() > self.slack.ring
            || self.slack.alt
    }

    /// Give memory back while the terminal is quiet: compress up to about `max_rows` of the
    /// oldest scrollback rows and, once none are left to compress, free alacritty's spare
    /// rows. Nothing any reader sees changes. Returns true when another call would do more, so
    /// a caller can release its lock in between; 256 rows take well under a millisecond.
    ///
    /// Call it when output has paused. Rows are kept as they are while the view is scrolled
    /// back, folded or has a selection.
    ///
    /// ```
    /// let mut t = lb_term::Terminal::new(80, 24, 10_000);
    /// for i in 0..5000 {
    ///     t.feed(format!("line {i}\r\n").as_bytes());
    /// }
    /// let before = t.text(true, None);
    /// while t.compact_step(256) {}
    /// assert!(t.frozen_rows() > 4000);
    /// assert_eq!(t.text(true, None), before);
    /// ```
    pub fn compact_step(&mut self, max_rows: usize) -> bool {
        if !self.wants_compaction() {
            return false;
        }
        let hot = self.hot_history();
        let limit = self.scrollback;
        let whole_blocks = hot.saturating_sub(KEEP_ROWS) / BLOCK_ROWS;
        let blocks = if self.compress {
            whole_blocks.min((max_rows / BLOCK_ROWS).max(1))
        } else {
            0
        };
        let more = self.compress && blocks < whole_blocks;
        let alt_active = self.term.mode().contains(TermMode::ALT_SCREEN);
        let cold = &mut self.cold;
        let n = blocks * BLOCK_ROWS;
        let done = on_primary(&mut self.term, |term| {
            let grid = term.grid_mut();
            if grid.display_offset() > 0 {
                // Scrolled back when the alternate screen was entered.
                return false;
            }
            if n > 0 {
                freeze(grid, cold, n, limit, !more);
            } else {
                trim_ring(grid, limit);
            }
            true
        });
        if !done {
            return false;
        }
        self.extra.evicted += n as u64;
        if alt_active {
            self.extra.main_history -= n;
            // The active grid is the alternate one.
            self.term.grid_mut().truncate();
            self.slack.alt = false;
        }
        if more {
            return true;
        }
        self.slack.ring = hot - n + self.term.screen_lines() + SPARE_ROWS;
        if std::mem::take(&mut self.slack.alt) {
            on_alternate_grid(&mut self.term, Grid::truncate);
        }
        false
    }

    /// [`compact_step`](Self::compact_step) until nothing is left to do.
    pub fn compact(&mut self) {
        while self.compact_step(usize::MAX) {}
    }

    /// Whether [`compact_step`](Self::compact_step) compresses old rows (on by default). Off
    /// also turns the rows compressed so far back into plain ones.
    pub fn set_compression(&mut self, on: bool) {
        self.compress = on;
        if !on {
            self.thaw(usize::MAX);
        }
    }

    /// See [`set_compression`](Self::set_compression).
    pub fn compression(&self) -> bool {
        self.compress
    }

    /// Scrollback rows held compressed.
    pub fn frozen_rows(&self) -> usize {
        self.cold.len()
    }

    /// Bytes the compressed rows take (memory reports).
    pub fn frozen_bytes(&self) -> usize {
        self.cold.heap_bytes()
    }

    /// Compress history rows until the oldest `n` of them are, or all.
    pub(crate) fn freeze_first(&mut self, n: usize) {
        let n = n.saturating_sub(self.cold.len()).min(self.hot_history());
        if n == 0 {
            return;
        }
        let limit = self.scrollback;
        let cold = &mut self.cold;
        on_primary(&mut self.term, |t| {
            freeze(t.grid_mut(), cold, n, limit, false);
        });
        self.extra.evicted += n as u64;
        if self.term.mode().contains(TermMode::ALT_SCREEN) {
            self.extra.main_history -= n;
        }
        self.slack.changed();
    }

    /// Turn at least `want` of the newest frozen rows (or all there are) back into grid rows.
    pub(crate) fn thaw(&mut self, want: usize) {
        let n = self.cold.thaw_rows(want);
        if n == 0 {
            return;
        }
        let cols = self.term.columns();
        let limit = self.scrollback;
        let cold = &mut self.cold;
        on_primary(&mut self.term, |term| {
            let grid = term.grid_mut();
            let hist = grid.history_size();
            grid.update_history(hist + n);
            grid.initialize_all();
            let top = -((hist + n) as i32);
            cold.thaw(n, cols, |i, cells| {
                grid[Line(top + i as i32)][..].clone_from_slice(cells);
            });
            grid.update_history(limit);
        });
        self.extra.evicted -= n as u64;
        if self.term.mode().contains(TermMode::ALT_SCREEN) {
            self.extra.main_history += n;
        }
        self.slack.changed();
    }

    /// Make at least `rows` history rows available in the grid, for scrolling.
    pub(crate) fn thaw_to(&mut self, rows: usize) {
        let hot = self.hot_history();
        if rows > hot && !self.cold.is_empty() {
            self.thaw((rows - hot).max(THAW_ROWS));
        }
    }

    /// Make the absolute line `abs` and everything after it available in the grid, together
    /// with the start of the soft-wrapped line it belongs to. Callers that work on
    /// [`term`](Self::term) directly (selections made by copy mode) need this for lines above
    /// [`hot_first_line`](Self::hot_first_line).
    pub fn ensure_line(&mut self, abs: i64) {
        if self.cold.is_empty() || self.term.mode().contains(TermMode::ALT_SCREEN) {
            return;
        }
        let top = self.top_abs();
        let abs = abs.clamp(self.first_abs_line(), top);
        self.thaw_to((top - abs) as usize);
        loop {
            let hist = self.term.grid().history_size() as i64;
            let mut l = (abs - top).max(-hist);
            while l > -hist && crate::snapshot::wraps(&self.term.grid()[Line(l as i32 - 1)][..]) {
                l -= 1;
            }
            if l > -hist || !self.cold.wraps() {
                return;
            }
            self.thaw(THAW_ROWS);
        }
    }

    /// After a parse: the frozen rows and the grid's history together stay within the
    /// scrollback limit.
    #[inline]
    pub(crate) fn trim_frozen(&mut self) {
        if !self.cold.is_empty() {
            let over = (self.cold.len() + self.hot_history()).saturating_sub(self.scrollback);
            if over > 0 {
                self.cold.trim_front(over);
            }
        }
    }

    /// Change the scrollback limit, keeping the newest lines.
    pub fn set_scrollback(&mut self, lines: usize) {
        if lines == self.scrollback {
            return;
        }
        let over = (self.cold.len() + self.hot_history()).saturating_sub(lines);
        let from_grid = over.saturating_sub(self.cold.len());
        self.cold.trim_front(over);
        self.extra.evicted += from_grid as u64;
        self.scrollback = lines;
        self.extra.limit = lines;
        let selection = self.term.selection.take();
        on_primary(&mut self.term, |t| t.grid_mut().update_history(lines));
        self.term.selection = selection;
        if self.term.mode().contains(TermMode::ALT_SCREEN) {
            self.extra.main_history -= from_grid;
        }
        self.slack.changed();
        self.after_graphics();
    }

    /// Rows of the active screen with the frozen ones above it.
    pub(crate) fn rows_view(&self) -> Rows<'_> {
        let cold = (!self.term.mode().contains(TermMode::ALT_SCREEN)).then_some(&self.cold);
        Rows::new(&self.term, cold)
    }
}

/// Read access to a grid with the frozen rows above it, by grid line (0 = top of the screen,
/// negative = history).
pub(crate) struct Rows<'a> {
    pub grid: &'a Grid<Cell>,
    cold: Option<Reader<'a>>,
    frozen: usize,
    /// History lines to read at most.
    most: usize,
}

impl<'a> Rows<'a> {
    pub fn new(term: &'a Term<Listener>, cold: Option<&'a Cold>) -> Rows<'a> {
        let grid = term.grid();
        Rows {
            grid,
            frozen: cold.map_or(0, Cold::len),
            cold: cold
                .filter(|c| !c.is_empty())
                .map(|c| Reader::new(c, grid.columns())),
            most: usize::MAX,
        }
    }

    /// The same with the newest `lines` lines of history only.
    pub fn last(mut self, lines: usize) -> Rows<'a> {
        self.most = lines;
        self
    }

    /// The oldest line.
    #[inline]
    pub fn top(&self) -> i32 {
        -((self.grid.history_size() + self.frozen).min(self.most) as i32)
    }

    /// The last screen line.
    #[inline]
    pub fn bottom(&self) -> i32 {
        self.grid.screen_lines() as i32 - 1
    }

    /// Cells of line `l` (`top()..=bottom()`).
    #[inline]
    pub fn row(&mut self, l: i32) -> &[Cell] {
        let above = l + self.grid.history_size() as i32;
        if above >= 0 {
            return &self.grid[Line(l)][..];
        }
        match self.cold.as_mut() {
            Some(c) => c.row((self.frozen as i32 + above).max(0) as usize),
            None => &[],
        }
    }
}
