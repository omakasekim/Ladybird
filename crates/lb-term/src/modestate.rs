//! State that `alacritty_terminal::Term` keeps private, mirrored via `Counting`.
//!
//! Tracks the active scrolling region (DECSTBM), horizontal tab stops (HTS/TBC) and active
//! graphic character set index (SI/SO), matching `alacritty_terminal` 0.26.0 semantics.

use std::ops::Range;

use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::vte::ansi::{CharsetIndex, TabulationClearMode};

const INITIAL_TABSTOPS: usize = 8;

/// Tab stops right of the screen.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Beyond {
    /// The columns next to the screen that were part of it before.
    pub known: Vec<bool>,
    /// The columns after those have no stops (TBC 3), and not one in every eight.
    pub cleared: bool,
}

/// Mirror of alacritty's private `scroll_region`, `tabs` and `active_charset`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ModeState {
    /// Active scroll region in 0-based screen row coordinates, exclusive end.
    pub scroll_region: Range<usize>,
    /// Horizontal tab stops, one bool per column.
    pub tabs: Vec<bool>,
    /// The stops of the columns after the last one, for when the pane gets wider again. xterm has one
    /// table for all widths too.
    pub beyond: Beyond,
    /// Active charset slot (G0..G3) invoked into GL.
    pub active_charset: CharsetIndex,
    /// xterm conformance state alacritty has no place for (`xterm.rs`).
    pub xt: crate::xterm::State,
    /// Title as last set, and the titles saved with `CSI 22 t`, newest last (cleaned like the
    /// title shown; alacritty's own stack is private).
    pub title: String,
    pub titles: Vec<String>,
    /// Current screen dimensions (cached so handlers need no extra borrow of `Term`).
    cols: usize,
    rows: usize,
}

impl ModeState {
    pub fn new(cols: usize, rows: usize) -> Self {
        Self {
            scroll_region: 0..rows,
            tabs: (0..cols).map(|i| i % INITIAL_TABSTOPS == 0).collect(),
            beyond: Beyond::default(),
            active_charset: CharsetIndex::G0,
            xt: Default::default(),
            title: String::new(),
            titles: Vec::new(),
            cols,
            rows,
        }
    }

    /// Match `Term::reset_state`: keeps current dimensions, resets region/tabs/charset.
    #[inline]
    pub fn reset(&mut self) {
        self.scroll_region = 0..self.rows;
        for (i, slot) in self.tabs.iter_mut().enumerate() {
            *slot = i % INITIAL_TABSTOPS == 0;
        }
        self.beyond = Beyond::default();
        self.active_charset = CharsetIndex::G0;
        self.xt = Default::default();
        self.titles = Vec::new();
    }

    /// Titles kept (xterm keeps 10).
    const MAX_TITLES: usize = 64;

    /// `CSI 22 t`: save the title.
    pub fn push_title(&mut self) {
        if self.titles.len() >= Self::MAX_TITLES {
            self.titles.remove(0);
        }
        self.titles.push(self.title.clone());
    }

    /// Match `Term::resize`, which resets `scroll_region` to `0..rows`. The tab stops of columns that
    /// go are kept and those of new ones looked up; `Terminal::resize` tells alacritty, which gives
    /// every new column a default.
    pub fn resize(&mut self, cols: usize, rows: usize) {
        if self.cols == cols && self.rows == rows {
            return;
        }
        if self.cols != cols {
            let mut all = std::mem::take(&mut self.tabs);
            all.append(&mut self.beyond.known);
            for i in all.len()..cols {
                all.push(!self.beyond.cleared && i.is_multiple_of(INITIAL_TABSTOPS));
            }
            self.beyond.known = all.split_off(cols);
            self.tabs = all;
            self.trim_beyond();
            self.cols = cols;
        }
        self.rows = rows;
        self.scroll_region = 0..rows;
        // The left and right margins go too; DECLRMM stays on.
        self.xt.lr = None;
        self.xt.wrapped = Vec::new();
        self.xt.update();
        if let Some(c) = &mut self.xt.alt_saved {
            // alacritty does this with the cursors it knows of.
            c.point.line = c.point.line.min(Line(rows as i32 - 1));
            c.point.column = c.point.column.min(Column(cols - 1));
        }
    }

    /// Forget what `cleared` alone says of the last columns known.
    pub fn trim_beyond(&mut self) {
        let Beyond { known, cleared } = &mut self.beyond;
        while let Some(&stop) = known.last() {
            let i = self.tabs.len() + known.len() - 1;
            if stop != (!*cleared && i.is_multiple_of(INITIAL_TABSTOPS)) {
                break;
            }
            known.pop();
        }
    }

    /// DECST8C: the default stops, in all columns.
    pub fn default_tabs(&mut self) {
        self.beyond = Beyond::default();
    }

    /// Match `Term::set_scrolling_region` (DECSTBM).
    #[inline]
    pub fn set_scrolling_region(&mut self, top: usize, bottom: Option<usize>) {
        let bottom = bottom.unwrap_or(self.rows);
        if top >= bottom {
            return;
        }
        let start = top.saturating_sub(1).min(self.rows);
        let end = bottom.min(self.rows);
        self.scroll_region = start..end;
    }

    /// Match `Term::set_horizontal_tabstop` (HTS).
    #[inline]
    pub fn set_tab(&mut self, col: usize) {
        if let Some(slot) = self.tabs.get_mut(col) {
            *slot = true;
        }
    }

    /// Match `Term::clear_tabs` (TBC).
    #[inline]
    pub fn clear_tabs(&mut self, mode: &TabulationClearMode, col: usize) {
        match mode {
            TabulationClearMode::Current => {
                if let Some(slot) = self.tabs.get_mut(col) {
                    *slot = false;
                }
            }
            TabulationClearMode::All => {
                self.tabs.fill(false);
                self.beyond = Beyond {
                    known: Vec::new(),
                    cleared: true,
                };
            }
        }
    }

    pub fn has_default_tabs(&self) -> bool {
        self.tabs
            .iter()
            .enumerate()
            .all(|(i, &set)| set == (i % INITIAL_TABSTOPS == 0))
    }

    pub fn has_default_scroll_region(&self) -> bool {
        self.scroll_region == (0..self.rows)
    }
}
