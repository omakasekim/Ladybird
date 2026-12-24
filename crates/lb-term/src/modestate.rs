//! State that `alacritty_terminal::Term` keeps private, mirrored via `Counting`.
//!
//! Tracks the active scrolling region (DECSTBM), horizontal tab stops (HTS/TBC) and active
//! graphic character set index (SI/SO), matching `alacritty_terminal` 0.26.0 semantics.

use std::ops::Range;

use alacritty_terminal::vte::ansi::{CharsetIndex, TabulationClearMode};

const INITIAL_TABSTOPS: usize = 8;

/// Mirror of alacritty's private `scroll_region`, `tabs` and `active_charset`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ModeState {
    /// Active scroll region in 0-based screen row coordinates, exclusive end.
    pub scroll_region: Range<usize>,
    /// Horizontal tab stops, one bool per column.
    pub tabs: Vec<bool>,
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

    /// Match `Term::resize`: only updates tabs when `cols` changes (new columns get default
    /// every-8 stops); always resets `scroll_region` to `0..rows`.
    pub fn resize(&mut self, cols: usize, rows: usize) {
        if self.cols == cols && self.rows == rows {
            return;
        }
        if self.cols != cols {
            let mut idx = self.tabs.len();
            self.tabs.resize_with(cols, || {
                let is_stop = idx.is_multiple_of(INITIAL_TABSTOPS);
                idx += 1;
                is_stop
            });
            self.cols = cols;
        }
        self.rows = rows;
        self.scroll_region = 0..rows;
        // The left and right margins go too; DECLRMM stays on.
        self.xt.lr = None;
        self.xt.wrapped = Vec::new();
        self.xt.update();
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
