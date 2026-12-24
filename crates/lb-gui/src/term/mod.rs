//! One attached pane: its client-side terminal (lb_term), cached per-row instances, cursor,
//! selection, search highlights and preedit.

pub mod blocks_ui;
pub mod copymode;
pub mod cursor_anim;
pub mod far;
pub mod hints;
pub mod keys;
pub mod open;
pub mod pane_term;
pub mod predict;
pub mod scroll;
pub mod shape_row;
pub mod underline;

use std::time::{Duration, Instant};

use lb_term::alacritty_terminal::grid::Dimensions;
use lb_term::palette::Palette;
use lb_term::search::Search;
use lb_term::{CellFlags, CursorShape, Damage, SelectionRect, Terminal};

pub use pane_term::PaneTerm;

use crate::render::glyphs::GlyphCache;
use crate::render::text::{CellMetrics, Style};
use crate::render::{Batch, Inst, K_BORDER, NO_CLIP};
use crate::ui::Rect;

pub const SCROLLBACK: usize = 10_000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewStyle {
    pub selection: [f32; 4],
    pub search_match: [f32; 4],
    pub search_current: [f32; 4],
    pub cursor: [f32; 4],
    pub cursor_text: [f32; 4],
    pub link: [f32; 4],
    pub failed: [f32; 4],
    pub pad_x: f32,
    pub pad_y: f32,
}

pub fn rgb(c: [u8; 3]) -> [f32; 4] {
    [
        c[0] as f32 / 255.0,
        c[1] as f32 / 255.0,
        c[2] as f32 / 255.0,
        1.0,
    ]
}

/// Adds a row's instances to a batch, `dy` px further down.
fn push_row(out: &mut Vec<Inst>, row: &[Inst], dy: f32) {
    let from = out.len();
    out.extend_from_slice(row);
    if dy != 0.0 {
        out[from..].iter_mut().for_each(|i| i.rect[1] += dy);
    }
}

/// Runs `f` with the view one line further up, if there is a line. The view ends up where it
/// was and no row counts as changed by this (call it with the damage already taken).
fn one_line_up(t: &mut Terminal, f: impl FnOnce(&mut Terminal)) {
    let offset = t.display_offset();
    t.scroll(1);
    if t.display_offset() == offset + 1 {
        f(t);
        t.scroll(-1);
    }
    t.reset_damage();
}

pub struct SearchState {
    pub search: Search,
    pub current: Option<usize>,
    /// The pane printed something since the search began.
    stale: bool,
    /// What the lines were like when it began (None: they were all replaced).
    seen: Option<Seen>,
    /// It searches what is new; the current match stays where it is (its place, if there is one).
    renewing: Option<Option<(i64, usize)>>,
    /// The place of the current match while lines further up are searched.
    stays: Option<(i64, usize)>,
    renewed: Instant,
}

/// What tells whether the lines above the screen are still those that were searched.
#[derive(Clone, Copy, PartialEq)]
struct Seen {
    cols: u16,
    alt: bool,
    clears: u64,
    /// The first line of the screen. Those above do not change any more.
    screen: i64,
}

impl Seen {
    fn of(t: &Terminal) -> Seen {
        Seen {
            cols: t.cols(),
            alt: t.mode().contains(lb_term::TermMode::ALT_SCREEN),
            clears: t.times_cleared(),
            screen: t.hot_first_line() + Dimensions::history_size(t.term().grid()) as i64,
        }
    }
}

/// New output is searched at most this often.
const RENEW_EVERY: Duration = Duration::from_millis(100);

impl SearchState {
    /// A search that is about to begin on `t`.
    pub fn new(search: Search, t: &Terminal) -> SearchState {
        SearchState {
            search,
            current: None,
            stale: false,
            seen: Some(Seen::of(t)),
            renewing: None,
            stays: None,
            renewed: Instant::now(),
        }
    }

    /// The pane printed something, or (`all`) got new lines altogether.
    pub fn touch(&mut self, all: bool) {
        self.stale = true;
        if all {
            self.seen = None;
        }
    }

    /// When the finished search has to go on because of new output.
    pub fn due(&self) -> Option<Instant> {
        (self.stale && self.search.is_done()).then(|| self.renewed + RENEW_EVERY)
    }

    /// Goes on with what is new.
    pub fn renew(&mut self, t: &Terminal, now: Instant) {
        let current = self.current.take();
        let at = self.place(current);
        let is = Seen::of(t);
        let same = |s: &Seen| {
            is.screen >= s.screen
                && Seen {
                    screen: is.screen,
                    ..*s
                } == is
        };
        let from = self.seen.filter(same).map(|s| s.screen);
        self.search.refresh(t, from);
        self.renewing = Some(at);
        self.seen = Some(is);
        self.stale = false;
        self.renewed = now;
    }

    /// There are more lines above line `below` now, which was the first one: goes on with these.
    pub fn more_above(&mut self, t: &Terminal, below: i64) {
        if self.search.is_done() {
            self.stays = self.place(self.current);
        }
        self.search.more_above(t, below);
    }

    fn place(&mut self, i: Option<usize>) -> Option<(i64, usize)> {
        Some(self.search.matches().get(i?)?.start)
    }

    /// The match at a place, or the last one before it.
    fn at(&mut self, place: Option<(i64, usize)>) -> Option<usize> {
        let place = place?;
        let after = self.search.matches().partition_point(|m| m.start <= place);
        (self.search.count() > 0).then(|| after.saturating_sub(1))
    }

    /// Searches about `lines` more lines. Returns true when the search is through.
    pub fn step(&mut self, t: &Terminal, lines: usize) -> bool {
        let done = self.search.step(t, lines);
        if self.stays.is_some() {
            self.current = self.at(self.stays);
        }
        done
    }

    /// The search is through. A new one shows its newest match; one that only went on leaves the view
    /// alone, and its current match stays the current one.
    pub fn finish(&mut self, t: &mut Terminal) {
        let stays = self.stays.take();
        if let Some(place) = self.renewing.take() {
            self.current = self.at(place);
        } else if stays.is_none() {
            self.start(t);
        }
    }

    pub fn renewing(&self) -> bool {
        self.renewing.is_some()
    }

    /// The newest match down to the bottom of the view becomes the current one, and is shown.
    pub fn start(&mut self, t: &mut Terminal) {
        let below = t.viewport_to_abs(usize::from(t.rows()));
        self.current = self.search.nearest_from((below, 0), false);
        if let Some(m) = self.current.and_then(|i| self.search.matches().get(i)) {
            crate::app::find_all::center(t, m.start.0);
        }
    }
}

pub struct PaneView {
    #[allow(dead_code)] // identity, handy in traces and debugging
    pub server: String,
    pub id: String,
    pub num: u32,
    /// The terminal, shared with this pane's parse thread when one runs (see pane_term.rs).
    pub term: PaneTerm,
    pub batch: Batch,
    rows: Vec<Vec<Inst>>,
    row_dirty: Vec<bool>,
    all_dirty: bool,
    overlay_start: usize,
    /// Physical px.
    pub rect: Rect,
    pub palette: Palette,
    base_palette: Palette,
    last_sel: Option<SelectionRect>,
    last_gen: u64,
    last_cell: Option<CellMetrics>,
    last_style: Option<ViewStyle>,
    last_rect: Rect,
    pub scroll_acc: f32,
    /// Smooth scrolling (setting `smooth_scroll`, term/scroll.rs).
    pub scroll: scroll::Glide,
    /// Physical px the rows are pushed down by while they scroll, under one line. The line
    /// above the first row shows in the gap.
    pub shift: f32,
    /// The shift the batch was built with, and the instances of the line in the gap.
    last_shift: f32,
    peek: Vec<Inst>,
    pub search: Option<SearchState>,
    /// Added to a line number of the server's terminal it gives the same line here.
    pub line_delta: i64,
    /// The lines that are not here, for a pane on another computer (far.rs, app/lines.rs).
    pub rest: far::Rest,
    /// Nothing comes for it at the moment: it shows what the pane was.
    pub stale: bool,
    /// What the pane is now, while somebody reads in what it was.
    pub next: Option<Box<far::Next>>,
    /// How much came for it lately.
    pub traffic: far::Traffic,
    /// It started anew in the middle of a connection, without its command blocks: to be asked for.
    pub blocks_missing: bool,
    /// The lines here were wrapped anew since the server was told which ones they are.
    pub rewrapped: bool,
    search_rows: Vec<(usize, usize, usize)>,
    current_row: Option<(usize, usize, usize)>,
    pub preedit: String,
    /// Hovered link cells (row, start_col, end_col) for the hover underline.
    pub hover: Option<(usize, usize, usize)>,
    last_hover: Option<(usize, usize, usize)>,
    pub sync_started: Option<Instant>,
    scratch: Vec<Inst>,
    /// Damaged rows of this frame (kept: no allocation per frame).
    damaged: Vec<usize>,
    /// Ligature scratch: the row's chars and the ligatures found (column, ligature).
    lig_chars: Vec<char>,
    ligs: Vec<(usize, crate::render::text::Ligature)>,
    /// Draw programming ligatures (setting `font.ligatures`, off by default).
    ligatures: bool,
    /// Reorder right-to-left text for display (setting `text.bidi`, "implicit" by default).
    bidi: bool,
    /// The bidi setting and the program's bidi modes the rows were built with.
    last_bidi: (bool, lb_term::bidi::BidiMode),
    /// Display order of each viewport row as last built (None = logical order).
    layouts: Vec<Option<lb_term::bidi::RowLayout>>,
    /// Complex-script spans scratch (shape_row.rs).
    spans: Vec<shape_row::Span>,
    /// Smooth cursor glide (setting `cursor_smooth`); `None` when off.
    cursor_anim: Option<cursor_anim::CursorAnim>,
    pub has_snapshot: bool,
    /// Palette overrides may have changed (OSC 4/10/11).
    pub palette_dirty: bool,
    /// Predictive echo (term/predict.rs), and what of it the last frame drew.
    pub predict: predict::Predict,
    pub predicted: Option<predict::Shown>,
    /// Command-block UI state: keyboard pick, folds, decorations (term/blocks_ui.rs).
    pub blocks: blocks_ui::PaneBlocks,
    /// Image quads: where they start in `batch.insts`, and the image atlas generation their
    /// texel rects belong to (`None`: no image quads). See [`images_stale`](Self::images_stale).
    img_start: usize,
    img_atlas_gen: Option<u64>,
}

impl PaneView {
    /// A view with the default history (tests; the app passes the setting).
    #[cfg(test)]
    pub fn new(server: &str, id: &str, cols: u16, rows: u16, palette: Palette) -> PaneView {
        PaneView::with_scrollback(server, id, (cols, rows), palette, SCROLLBACK)
    }

    /// A view that keeps `lines` of history (setting `scrollback_lines`).
    pub fn with_scrollback(
        server: &str,
        id: &str,
        (cols, rows): (u16, u16),
        palette: Palette,
        lines: usize,
    ) -> PaneView {
        let mut term = Terminal::new(cols.max(1), rows.max(1), lines);
        term.set_replies(false);
        PaneView {
            server: server.to_string(),
            id: id.to_string(),
            num: lb_proto::model::pane_number(id).unwrap_or(0),
            term: PaneTerm::new(term),
            batch: Batch::default(),
            rows: Vec::new(),
            row_dirty: Vec::new(),
            all_dirty: true,
            overlay_start: 0,
            img_start: 0,
            img_atlas_gen: None,
            rect: Rect::default(),
            base_palette: palette.clone(),
            palette,
            last_sel: None,
            last_gen: u64::MAX,
            last_cell: None,
            last_style: None,
            last_rect: Rect::default(),
            scroll_acc: 0.0,
            scroll: scroll::Glide::default(),
            shift: 0.0,
            last_shift: 0.0,
            peek: Vec::new(),
            search: None,
            line_delta: 0,
            rest: far::Rest::default(),
            stale: false,
            next: None,
            traffic: far::Traffic::default(),
            blocks_missing: false,
            rewrapped: false,
            search_rows: Vec::new(),
            current_row: None,
            preedit: String::new(),
            hover: None,
            last_hover: None,
            sync_started: None,
            scratch: Vec::new(),
            damaged: Vec::new(),
            lig_chars: Vec::new(),
            ligs: Vec::new(),
            ligatures: false,
            bidi: true,
            last_bidi: (true, lb_term::bidi::BidiMode::default()),
            layouts: Vec::new(),
            spans: Vec::new(),
            cursor_anim: None,
            has_snapshot: false,
            palette_dirty: false,
            predict: predict::Predict::default(),
            predicted: None,
            blocks: blocks_ui::PaneBlocks::default(),
        }
    }

    /// Turn ligatures on or off (rebuilds every row when it changes).
    pub fn set_ligatures(&mut self, on: bool) {
        if self.ligatures != on {
            self.ligatures = on;
            self.all_dirty = true;
        }
    }

    /// Turn bidi reordering on or off (setting `text.bidi`; rebuilds every row on change).
    pub fn set_bidi(&mut self, on: bool) {
        self.bidi = on;
    }

    /// Display order of viewport row `row` as last drawn (None = logical order).
    pub fn row_layout(&self, row: usize) -> Option<&lb_term::bidi::RowLayout> {
        self.layouts.get(row).and_then(Option::as_ref)
    }

    /// Turn the smooth cursor on or off.
    pub fn set_cursor_smooth(&mut self, on: bool) {
        if on != self.cursor_anim.is_some() {
            self.cursor_anim = on.then(cursor_anim::CursorAnim::default);
        }
    }

    /// The cursor is gliding: draw another frame soon.
    pub fn cursor_animating(&self) -> bool {
        self.cursor_anim
            .is_some_and(|a| a.animating_at(Instant::now()))
    }

    /// Smooth scrolling for this frame, before the rows are built: moves the terminal by the
    /// whole lines due and keeps the rest in `shift`. `still` puts the rows on a whole line now
    /// (copy mode, quick select), as does folded output. Returns when the next frame is due;
    /// `None` at rest.
    pub fn glide(
        &mut self,
        t: &mut Terminal,
        cell_h: f32,
        still: bool,
        now: Instant,
        refresh: Duration,
    ) -> Option<Instant> {
        if still || !self.scrolls_by_pixels() {
            self.scroll.stop();
        }
        if self.scroll.at_rest() {
            self.shift = 0.0;
            return None;
        }
        let view = scroll::View {
            top: t.viewport_to_abs(0),
            offset: t.display_offset(),
            history: t.history_size(),
        };
        let lines = self.scroll.step(view, cell_h, now);
        if lines != 0 {
            t.scroll(lines);
        }
        self.scroll.moved(t.viewport_to_abs(0), t.display_offset());
        self.shift = self.scroll.shift();
        self.scroll.wake(now, refresh)
    }

    /// With folded output the view jumps over what is hidden, by whole lines.
    pub fn scrolls_by_pixels(&self) -> bool {
        self.blocks.folded.is_empty()
    }

    pub fn set_palette(&mut self, p: Palette) {
        self.base_palette = p;
        self.palette = self.base_palette.with_overrides(&self.term.lock());
        self.all_dirty = true;
    }

    /// Re-apply the program's palette overrides (OSC 4/10/11); `t` is this pane's locked
    /// terminal.
    fn refresh_palette(&mut self, t: &Terminal) {
        let p = self.base_palette.with_overrides(t);
        if p != self.palette {
            self.palette = p;
            self.all_dirty = true;
        }
        self.palette_dirty = false;
    }

    pub fn invalidate(&mut self) {
        self.all_dirty = true;
    }

    pub fn grid_size(&self) -> (u16, u16) {
        let t = self.term.lock();
        (t.cols(), t.rows())
    }

    /// Resize the local terminal. Returns true when the grid changed.
    pub fn resize(&mut self, cols: u16, rows: u16) -> bool {
        if (cols, rows) == self.grid_size() || cols == 0 || rows == 0 {
            return false;
        }
        let fits = {
            let mut t = self.term.lock();
            self.rewrapped |= cols != t.cols();
            t.resize_mirror(cols, rows) || !self.rest.missing()
        };
        let fits_next = self
            .next
            .as_mut()
            .is_none_or(|n| n.term.resize_mirror(cols, rows) || !n.more());
        if !fits || !fits_next {
            // It would need lines that are not here: only the server knows what is on the screen.
            self.cut_off();
        }
        if let Some(s) = &mut self.search {
            s.touch(false);
        }
        self.all_dirty = true;
        true
    }

    /// Viewport cell under a physical-px point, clamped to the grid; plus whether the point is in
    /// the right half of the cell.
    pub fn cell_at(
        &self,
        p: (f32, f32),
        cell: &CellMetrics,
        st: &ViewStyle,
    ) -> (usize, usize, bool) {
        let x = (p.0 - self.rect.x - st.pad_x).max(0.0);
        let y = (p.1 - self.rect.y - st.pad_y - self.shift).max(0.0);
        let (cols, rows) = self.grid_size();
        let vis = ((x / cell.w) as usize).min(cols.saturating_sub(1) as usize);
        let row = ((y / cell.h) as usize).min(rows.saturating_sub(1) as usize);
        let mut right = (x / cell.w).fract() >= 0.5;
        // Bidi: the point is over a visual column; selection and mouse reports use the
        // logical cell drawn there. In a right-to-left cell the visual right half is the
        // logical start of the cell.
        let col = match self.row_layout(row) {
            Some(l) => {
                if l.is_rtl(l.logical(vis)) {
                    right = !right;
                }
                l.logical(vis)
            }
            None => vis,
        };
        (row, col, right)
    }

    /// Pixel position (0-based, physical px) of a point inside the pane's text area, clamped to
    /// the grid: the coordinates of SGR-pixel mouse reports (DECSET 1016).
    pub fn pixel_at(&self, p: (f32, f32), cell: &CellMetrics, st: &ViewStyle) -> (u32, u32) {
        let (cols, rows) = self.grid_size();
        let max_x = (f32::from(cols) * cell.w - 1.0).max(0.0);
        let max_y = (f32::from(rows) * cell.h - 1.0).max(0.0);
        let x = (p.0 - self.rect.x - st.pad_x).clamp(0.0, max_x);
        let y = (p.1 - self.rect.y - st.pad_y - self.shift).clamp(0.0, max_y);
        (x as u32, y as u32)
    }

    /// Should this pane's frame be held back (DEC 2026 synchronized update in progress)?
    /// `in_sync_update` is read by the caller, under its lock.
    pub fn holding_sync(&mut self, in_sync_update: bool, now: Instant) -> bool {
        if in_sync_update {
            let s = *self.sync_started.get_or_insert(now);
            return now.duration_since(s).as_millis() < 150;
        }
        self.sync_started = None;
        false
    }

    fn mark_row(&mut self, r: usize) {
        if let Some(d) = self.row_dirty.get_mut(r) {
            *d = true;
        }
    }

    fn update_search_rows(&mut self, t: &Terminal) {
        let mut rows = std::mem::take(&mut self.search_rows);
        let before = rows.clone();
        let cur = self.search_in_view(t, &mut rows);
        if rows != before || cur != self.current_row {
            let mut touched: Vec<usize> = before.iter().chain(rows.iter()).map(|t| t.0).collect();
            touched.extend([self.current_row, cur].into_iter().flatten().map(|t| t.0));
            for r in touched {
                self.mark_row(r);
            }
        }
        self.search_rows = rows;
        self.current_row = cur;
    }

    /// The search matches on the rows `t` shows; returns the current one.
    fn search_in_view(
        &mut self,
        t: &Terminal,
        rows: &mut Vec<(usize, usize, usize)>,
    ) -> Option<(usize, usize, usize)> {
        let mut cur = None;
        if let Some(s) = &mut self.search {
            s.search.visible(t, rows);
            if let Some(m) = s.current.and_then(|i| s.search.matches().get(i).copied()) {
                let top = t.viewport_to_abs(0);
                if m.start.0 >= top && m.start.0 < top + t.rows() as i64 {
                    let r = (m.start.0 - top) as usize;
                    let e = if m.end.0 == m.start.0 {
                        m.end.1
                    } else {
                        t.cols() as usize - 1
                    };
                    cur = Some((r, m.start.1, e));
                }
            }
        } else {
            rows.clear();
        }
        cur
    }

    /// Builds the line above the first row, which shows in the gap while the rows scroll.
    fn build_peek(
        &mut self,
        t: &mut Terminal,
        glyphs: &mut GlyphCache,
        cell: &CellMetrics,
        st: &ViewStyle,
    ) {
        let mut row = std::mem::take(&mut self.peek);
        row.clear();
        if self.shift > 0.0 {
            // Row 0 is another line in there: its highlights are looked up, not taken over.
            let layout = self.layouts.first_mut().and_then(Option::take);
            let hover = self.hover.take();
            let rows = std::mem::take(&mut self.search_rows);
            let current = self.current_row.take();
            one_line_up(t, |t| {
                let mut found = Vec::new();
                self.current_row = self.search_in_view(t, &mut found);
                self.search_rows = found;
                let sel = t.selection_rect();
                self.build_row(t, 0, &mut row, glyphs, cell, st, sel.as_ref());
            });
            if let Some(l) = self.layouts.first_mut() {
                *l = layout;
            }
            self.hover = hover;
            self.search_rows = rows;
            self.current_row = current;
        }
        self.peek = row;
    }

    /// Rebuild the rows that changed plus the overlay (cursor, preedit, block marks). The app
    /// uses [`build_with`](Self::build_with); this locks by itself (tests, benches).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn build(
        &mut self,
        glyphs: &mut GlyphCache,
        st: &ViewStyle,
        focused: bool,
        cursor_on: bool,
        failed_lines: &[i64],
    ) {
        // One lock for the whole build: the damaged rows are read under it. The parse thread
        // waits at most this long (the build of the damaged rows only).
        let shared = self.term.clone_handle();
        let mut t = shared.lock();
        self.build_locked(&mut t, glyphs, st, focused, cursor_on, failed_lines);
    }

    /// [`build`](Self::build) with this pane's terminal already locked by the caller
    /// (`self.term.clone_handle().try_lock_for(..)`), so a frame can skip a pane whose parse
    /// thread holds the lock instead of waiting for it.
    pub fn build_with(
        &mut self,
        t: &mut Terminal,
        glyphs: &mut GlyphCache,
        st: &ViewStyle,
        focused: bool,
        cursor_on: bool,
        failed_lines: &[i64],
    ) {
        self.build_locked(t, glyphs, st, focused, cursor_on, failed_lines);
    }

    /// Whether this pane's image quads point into an image atlas that was cleared since they
    /// were built (another pane filled it later in the frame, or this pane was skipped this
    /// frame): drawing them would show other images' texels. Rebuild with
    /// [`rebuild_images_with`](Self::rebuild_images_with) or drop them with
    /// [`drop_images`](Self::drop_images).
    pub fn images_stale(&self, atlas_generation: u64) -> bool {
        self.img_atlas_gen.is_some_and(|g| g != atlas_generation)
    }

    /// Replace this pane's image quads (the rest of the batch stays).
    pub fn rebuild_images_with(
        &mut self,
        t: &mut Terminal,
        atlas: &mut crate::render::image::ImageAtlas,
        cell: &CellMetrics,
        st: &ViewStyle,
    ) {
        self.drop_images();
        self.build_images_locked(t, atlas, cell, st);
    }

    /// Remove this pane's image quads (better no image than a wrong one).
    pub fn drop_images(&mut self) {
        if self.img_atlas_gen.take().is_some() {
            let start = self.img_start.min(self.batch.insts.len());
            self.batch.insts.truncate(start);
            self.batch.mark(start);
        }
    }

    /// [`build_images`](Self::build_images) with the terminal locked by the caller.
    pub fn build_images_with(
        &mut self,
        t: &mut Terminal,
        atlas: &mut crate::render::image::ImageAtlas,
        cell: &CellMetrics,
        st: &ViewStyle,
    ) {
        self.build_images_locked(t, atlas, cell, st);
    }

    fn build_locked(
        &mut self,
        t: &mut Terminal,
        glyphs: &mut GlyphCache,
        st: &ViewStyle,
        focused: bool,
        cursor_on: bool,
        failed_lines: &[i64],
    ) {
        let cell = glyphs.fonts.cell;
        let nrows = t.rows() as usize;
        if self.palette_dirty {
            self.refresh_palette(t);
        }
        if self.last_gen != glyphs.generation
            || self.last_cell != Some(cell)
            || self.last_style != Some(*st)
            || self.last_rect != self.rect
        {
            self.all_dirty = true;
            self.last_gen = glyphs.generation;
            self.last_cell = Some(cell);
            self.last_style = Some(*st);
            self.last_rect = self.rect;
        }
        if self.rows.len() != nrows {
            self.rows.resize_with(nrows, Vec::new);
            self.all_dirty = true;
        }
        self.layouts.resize(nrows, None);
        let bidi = (self.bidi, t.bidi_mode());
        if bidi != self.last_bidi {
            self.last_bidi = bidi;
            self.all_dirty = true;
        }
        self.row_dirty.resize(nrows, false);
        let mut damaged = std::mem::take(&mut self.damaged);
        damaged.clear();
        match t.damage() {
            Damage::Full => self.all_dirty = true,
            Damage::Partial(it) => damaged.extend(it.map(|d| d.0)),
        }
        for &r in &damaged {
            self.mark_row(r);
        }
        self.damaged = damaged;
        t.reset_damage();
        let sel = t.selection_rect();
        if sel != self.last_sel {
            for s in [self.last_sel, sel].into_iter().flatten() {
                let a = s.start.0.max(0) as usize;
                let b = (s.end.0 + 1).max(0) as usize;
                for d in self.row_dirty.iter_mut().take(b.min(nrows)).skip(a) {
                    *d = true;
                }
            }
            self.last_sel = sel;
        }
        if self.hover != self.last_hover {
            for h in [self.hover, self.last_hover].into_iter().flatten() {
                self.mark_row(h.0);
            }
            self.last_hover = self.hover;
        }
        self.update_search_rows(t);
        if self.all_dirty {
            self.row_dirty.iter_mut().for_each(|d| *d = true);
        }
        let gen_before = glyphs.generation;
        let bg = rgb(self.palette.bg);
        // Scrolling by pixels: every row moves, though few of them change.
        let shift = self.shift;
        let moving = shift != 0.0 || self.last_shift != 0.0;
        self.last_shift = shift;
        if moving {
            self.build_peek(t, glyphs, &cell, st);
        }
        let dirty = self.row_dirty.iter().position(|d| *d);
        if let Some(first) = dirty.or(moving.then_some(nrows)) {
            for r in first..nrows {
                if self.row_dirty[r] {
                    let mut v = std::mem::take(&mut self.rows[r]);
                    self.build_row(t, r, &mut v, glyphs, &cell, st, sel.as_ref());
                    self.rows[r] = v;
                    self.row_dirty[r] = false;
                }
            }
            let offset = if self.all_dirty || moving || self.batch.insts.is_empty() {
                self.batch.insts.clear();
                // Instance 0 is the pane background.
                self.batch.insts.push(Inst::fill(
                    self.rect.x,
                    self.rect.y,
                    self.rect.w,
                    self.rect.h,
                    bg,
                ));
                push_row(&mut self.batch.insts, &self.peek, shift - cell.h);
                for r in 0..first {
                    push_row(&mut self.batch.insts, &self.rows[r], shift);
                }
                0
            } else {
                let off = 1 + self.rows[..first].iter().map(Vec::len).sum::<usize>();
                self.batch.insts.truncate(off);
                off
            };
            for r in first..nrows {
                push_row(&mut self.batch.insts, &self.rows[r], shift);
            }
            self.batch.mark(offset);
            self.overlay_start = self.batch.insts.len();
            self.all_dirty = false;
        } else {
            self.batch.insts.truncate(self.overlay_start);
            self.batch.mark(self.overlay_start);
        }
        // The atlas was reset while building (rare): rebuild everything with fresh entries.
        if glyphs.generation != gen_before {
            self.all_dirty = true;
            self.last_gen = glyphs.generation;
            return self.build_locked(t, glyphs, st, focused, cursor_on, failed_lines);
        }
        self.build_overlay(t, glyphs, &cell, st, focused, cursor_on, failed_lines);
        self.batch.scissor = Some([
            self.rect.x.max(0.0) as u32,
            self.rect.y.max(0.0) as u32,
            self.rect.w.max(0.0) as u32,
            self.rect.h.max(0.0) as u32,
        ]);
        // Rows on the move come and go at the edges of the text area, not in the padding.
        self.batch.clip = (shift != 0.0).then(|| {
            let y = (self.rect.y + st.pad_y).max(0.0);
            let area = [
                self.rect.x.max(0.0) as u32,
                y as u32,
                self.rect.w.max(0.0) as u32,
                (nrows as f32 * cell.h)
                    .min(self.rect.y + self.rect.h - y)
                    .max(0.0) as u32,
            ];
            (1, area)
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn build_row(
        &mut self,
        t: &Terminal,
        r: usize,
        out: &mut Vec<Inst>,
        glyphs: &mut GlyphCache,
        cell: &CellMetrics,
        st: &ViewStyle,
        sel: Option<&SelectionRect>,
    ) {
        out.clear();
        let mut fg_insts = std::mem::take(&mut self.scratch);
        fg_insts.clear();
        let x0 = self.rect.x + st.pad_x;
        let y = self.rect.y + st.pad_y + r as f32 * cell.h;
        let default_bg = self.palette.bg;
        let mut run: Option<(usize, [f32; 4])> = None;
        let flush = |run: &mut Option<(usize, [f32; 4])>, end: usize, out: &mut Vec<Inst>| {
            if let Some((s, c)) = run.take()
                && end > s
            {
                out.push(Inst::fill(
                    x0 + s as f32 * cell.w,
                    y,
                    (end - s) as f32 * cell.w,
                    cell.h,
                    c,
                ));
            }
        };
        let hover = self.hover.filter(|h| h.0 == r);
        let ncols = t.cols() as usize;
        let mut last_bg: Option<[f32; 4]> = None;
        // Bidi (lb_term::bidi): cells are visited in visual order; `c_col` stays logical.
        let raw = t.row_cells(r);
        let layout = if self.bidi { t.row_layout(r) } else { None };
        let mut ligs = std::mem::take(&mut self.ligs);
        ligs.clear();
        if self.ligatures && layout.is_none() {
            self.find_ligatures(t, r, ncols, glyphs, &mut ligs);
        }
        let mut lig_i = 0;
        let mut lig_skip_to = 0;
        let mut spans = std::mem::take(&mut self.spans);
        shape_row::complex_spans(raw, layout.as_ref(), &self.palette, glyphs, &mut spans);
        let mut span_i = 0;
        let mut span_skip_to = 0;
        // Selected glyphs keep their colour unless it would not read on the selection.
        let mut sel_text = sel.map(|_| {
            crate::theme::contrast::SelText::new(
                rgb(self.palette.fg),
                st.selection,
                rgb(default_bg),
            )
        });
        for v_col in 0..raw.len().min(ncols) {
            let c_col = layout.as_ref().map_or(v_col, |l| l.logical(v_col));
            let cv = lb_term::CellView::from_cell(&raw[c_col]);
            let mut bg;
            let mut fgf;
            if cv.is_spacer() {
                // The spacer half of a wide char shares its background.
                bg = last_bg;
                fgf = [0.0; 4];
            } else {
                let (fg, bgc) = self.palette.cell_colors(&cv);
                bg = if bgc == default_bg {
                    None
                } else {
                    Some(rgb(bgc))
                };
                fgf = rgb(fg);
            }
            if sel.is_some_and(|s| s.contains(r, c_col)) {
                bg = Some(st.selection);
                if let Some(t) = &mut sel_text {
                    fgf = t.color(fgf);
                }
            }
            if self
                .search_rows
                .iter()
                .any(|&(sr, a, b)| sr == r && c_col >= a && c_col <= b)
            {
                let cur = self
                    .current_row
                    .is_some_and(|(cr, a, b)| cr == r && c_col >= a && c_col <= b);
                bg = Some(if cur {
                    st.search_current
                } else {
                    st.search_match
                });
            }
            last_bg = bg;
            match (run, bg) {
                (Some((_, rc)), Some(b)) if rc == b => {}
                (_, b) => {
                    flush(&mut run, v_col, out);
                    if let Some(b) = b {
                        run = Some((v_col, b));
                    }
                }
            }
            if cv.is_spacer() {
                continue;
            }
            let wide = cv.flags.contains(CellFlags::WIDE_CHAR);
            let x = x0 + v_col as f32 * cell.w;
            let style = Style {
                bold: cv.flags.contains(CellFlags::BOLD),
                italic: cv.flags.contains(CellFlags::ITALIC),
            };
            // Glyphs pushed for this cell learn its background (render: linear-light text).
            let glyphs_from = fg_insts.len();
            // A ligature starting here replaces the glyphs of the cells it covers.
            while lig_i < ligs.len() && ligs[lig_i].0 < c_col {
                lig_i += 1;
            }
            if lig_i < ligs.len() && ligs[lig_i].0 == c_col {
                let lg = &ligs[lig_i].1;
                if let Some(e) = glyphs.ligature(lg.face, lg.glyph, style, lg.cells as u32) {
                    fg_insts.push(Inst::glyph(x, y + cell.baseline, &e, fgf));
                    lig_skip_to = c_col + lg.cells;
                }
            }
            // A shaped complex-script cluster starting here covers its cells (shape_row.rs).
            while span_i < spans.len() && spans[span_i].vis < v_col {
                span_i += 1;
            }
            if span_i < spans.len() && spans[span_i].vis == v_col {
                let sp = spans[span_i];
                fg_insts.push(Inst::glyph(x, y + cell.baseline, &sp.entry, fgf));
                span_skip_to = v_col + sp.cells;
            }
            let covered = c_col < lig_skip_to || v_col < span_skip_to;
            // Mirrored glyphs ("(" for ")") in right-to-left runs.
            let ch = layout
                .as_ref()
                .map_or(cv.c, |l| l.display_char(c_col, cv.c));
            // U+10EEEE: a kitty unicode placeholder; the image is drawn there instead.
            if !covered
                && cv.c != ' '
                && cv.c != '\0'
                && cv.c != lb_term::graphics::placeholder::PLACEHOLDER
                && !cv.flags.contains(CellFlags::HIDDEN)
            {
                if cv.has_extra {
                    if let Some(extra) = t.cell_extra(r, c_col)
                        && !extra.zerowidth.is_empty()
                    {
                        if let Some(e) = glyphs.cluster(ch, &extra.zerowidth, style, wide) {
                            fg_insts.push(Inst::glyph(x, y + cell.baseline, &e, fgf));
                        }
                    } else if let Some(e) = glyphs.cell(ch, style, wide) {
                        fg_insts.push(Inst::glyph(x, y + cell.baseline, &e, fgf));
                    }
                } else if let Some(e) = glyphs.cell(ch, style, wide) {
                    fg_insts.push(Inst::glyph(x, y + cell.baseline, &e, fgf));
                }
            }
            if fg_insts.len() > glyphs_from {
                let packed = crate::render::color::pack_cell_bg(bg, rgb(default_bg));
                for g in &mut fg_insts[glyphs_from..] {
                    g.p[3] = packed;
                }
            }
            // Decorations.
            let w = if wide { cell.w * 2.0 } else { cell.w };
            let ul = cv
                .underline
                .map(|c| rgb(self.palette.resolve(c, true)))
                .unwrap_or(fgf);
            let t = cell.underline_thick;
            let f = cv.flags;
            let cells = if wide { 2 } else { 1 };
            let hovered = hover.is_some_and(|(_, a, b)| c_col >= a && c_col <= b);
            if !underline::push(&mut fg_insts, f, (x, y), cells, cell, ul) && hovered {
                fg_insts.push(Inst::fill(x, y + cell.underline_pos, w, t, st.link));
            }
            if f.contains(CellFlags::STRIKEOUT) {
                fg_insts.push(Inst::fill(x, y + cell.strike_pos, w, t, fgf));
            }
        }
        flush(&mut run, ncols, out);
        out.extend_from_slice(&fg_insts);
        self.scratch = fg_insts;
        self.ligs = ligs;
        self.spans = spans;
        if let Some(slot) = self.layouts.get_mut(r) {
            *slot = layout;
        }
    }

    /// Ligatures on row `r`: shapes maximal runs of plain ASCII cells that share a style and
    /// colour, never across the cursor cell (the cursor redraws its own cell). Shaping is
    /// cached in `Fonts`, and rows are only rebuilt when they change.
    fn find_ligatures(
        &mut self,
        t: &Terminal,
        r: usize,
        ncols: usize,
        glyphs: &mut GlyphCache,
        out: &mut Vec<(usize, crate::render::text::Ligature)>,
    ) {
        let cur = t.cursor();
        let cursor_col = (cur.row == Some(r)).then_some(cur.col);
        let mut chars = std::mem::take(&mut self.lig_chars);
        let mut run_start = 0;
        let mut run_key: Option<(Style, [u8; 3])> = None;
        chars.clear();
        let mut flush_run = |chars: &mut Vec<char>,
                             start: usize,
                             key: Option<(Style, [u8; 3])>,
                             out: &mut Vec<_>| {
            if let Some((style, _)) = key
                && chars.len() >= 2
            {
                for l in glyphs.fonts.ligature_runs(chars, style) {
                    out.push((start + l.start, l));
                }
            }
            chars.clear();
        };
        for (col, cv) in t.row(r).enumerate().take(ncols) {
            let plain = cv.c.is_ascii_graphic()
                && !cv.is_spacer()
                && !cv.has_extra
                && !cv
                    .flags
                    .intersects(CellFlags::WIDE_CHAR | CellFlags::HIDDEN)
                && cursor_col != Some(col);
            let key = plain.then(|| {
                let (fg, _) = self.palette.cell_colors(&cv);
                (
                    Style {
                        bold: cv.flags.contains(CellFlags::BOLD),
                        italic: cv.flags.contains(CellFlags::ITALIC),
                    },
                    fg,
                )
            });
            if key != run_key || key.is_none() {
                flush_run(&mut chars, run_start, run_key, out);
                run_start = col;
                run_key = key;
            }
            if key.is_some() {
                chars.push(cv.c);
            }
        }
        flush_run(&mut chars, run_start, run_key, out);
        self.lig_chars = chars;
    }

    /// Terminal images (kitty graphics, sixel, iTerm2; docs/graphics.md). Call after
    /// [`build`](Self::build): appends to the per-frame overlay part of the batch. Images with
    /// z >= 0 are drawn over the text. Images with z < 0 are drawn first and the rows they
    /// cover are drawn again on top, so text (and non-default cell backgrounds) stay above them.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn build_images(
        &mut self,
        atlas: &mut crate::render::image::ImageAtlas,
        cell: &CellMetrics,
        st: &ViewStyle,
    ) {
        let shared = self.term.clone_handle();
        let mut t = shared.lock();
        self.build_images_locked(&mut t, atlas, cell, st);
    }

    fn build_images_locked(
        &mut self,
        t: &mut Terminal,
        atlas: &mut crate::render::image::ImageAtlas,
        cell: &CellMetrics,
        st: &ViewStyle,
    ) {
        use crate::render::image::{CellSpace, Layer, push_images};
        self.img_start = self.batch.insts.len();
        self.img_atlas_gen = None;
        if t.graphics().is_empty() {
            return;
        }
        let space = CellSpace {
            x: self.rect.x + st.pad_x,
            y: self.rect.y + st.pad_y + self.shift,
            cw: cell.w,
            ch: cell.h,
            clip: [
                self.rect.x,
                self.rect.y,
                self.rect.x + self.rect.w,
                self.rect.y + self.rect.h,
            ],
            first_row: false,
        };
        // While scrolling, also the images whose last row is the line sliding in.
        let peek = (self.shift > 0.0).then_some(CellSpace {
            y: space.y - cell.h,
            first_row: true,
            ..space
        });
        let num = self.num;
        let push = |atlas: &mut _, t: &mut Terminal, layer, out: &mut Vec<Inst>| {
            if let Some(space) = &peek {
                one_line_up(t, |t| push_images(atlas, t, num, space, layer, out));
            }
            push_images(atlas, t, num, &space, layer, out);
        };
        for _ in 0..2 {
            let gen_before = atlas.generation;
            let start = self.batch.insts.len();
            let mut below = Vec::new();
            push(atlas, t, Layer::Below, &mut below);
            if !below.is_empty() {
                let above_top = below.iter().any(|i| i.rect[1] < space.y);
                let nrows = self.rows.len() as f32;
                let mut covered = vec![false; self.rows.len()];
                for i in &below {
                    let r0 = ((i.rect[1] - space.y) / cell.h).floor().max(0.0);
                    let r1 = ((i.rect[1] + i.rect[3] - space.y) / cell.h)
                        .ceil()
                        .min(nrows);
                    let (r0, r1) = (r0 as usize, (r1 as usize).max(r0 as usize));
                    covered[r0..r1].iter_mut().for_each(|c| *c = true);
                }
                self.batch.insts.extend_from_slice(&below);
                if above_top {
                    push_row(&mut self.batch.insts, &self.peek, self.shift - cell.h);
                }
                for (r, c) in covered.iter().enumerate() {
                    if *c {
                        push_row(&mut self.batch.insts, &self.rows[r], self.shift);
                    }
                }
            }
            push(atlas, t, Layer::Above, &mut self.batch.insts);
            if atlas.generation == gen_before {
                if self.batch.insts.len() > self.img_start {
                    self.img_atlas_gen = Some(atlas.generation);
                }
                return;
            }
            // The atlas was reset while placing: every entry is new, place again.
            self.batch.insts.truncate(start);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build_overlay(
        &mut self,
        t: &Terminal,
        glyphs: &mut GlyphCache,
        cell: &CellMetrics,
        st: &ViewStyle,
        focused: bool,
        cursor_on: bool,
        failed_lines: &[i64],
    ) {
        let top_y = self.rect.y + st.pad_y + self.shift;
        // Bidi: the cursor stays on its logical cell, drawn where that cell is shown.
        let mut cur = t.cursor();
        // Predicted echo (term/predict.rs): drawn over the rows, the cursor after it.
        self.predicted = self.predict.shown(t);
        if let Some(p) = &self.predicted {
            (cur.row, cur.col) = (Some(p.row), p.cursor);
            let at = (self.rect.x + st.pad_x, top_y);
            predict::draw(p, &mut self.batch.insts, glyphs, cell, at, &self.palette);
        }
        let vis_col = cur
            .row
            .and_then(|row| self.row_layout(row))
            .map_or(cur.col, |l| l.visual(cur.col));
        let out = &mut self.batch.insts;
        // Failed command blocks: a thin mark in the left padding.
        if !failed_lines.is_empty() {
            let top = t.viewport_to_abs(0);
            let rows = t.rows() as i64;
            let w = (st.pad_x * 0.3).clamp(1.0, 4.0);
            for &l in failed_lines {
                if l >= top && l < top + rows {
                    let y = top_y + (l - top) as f32 * cell.h;
                    out.push(Inst::fill(
                        self.rect.x + (st.pad_x - w) / 2.0,
                        y,
                        w,
                        cell.h,
                        st.failed,
                    ));
                }
            }
        }
        let Some(row) = cur.row else { return };
        let mut cx = self.rect.x + st.pad_x + vis_col as f32 * cell.w;
        let mut cy = top_y + row as f32 * cell.h;
        // IME preedit: drawn at the cursor, underlined, caret after it.
        if !self.preedit.is_empty() {
            if let Some(a) = &mut self.cursor_anim {
                a.reset();
            }
            let bg = rgb(self.palette.bg);
            let fg = rgb(self.palette.fg);
            let mut x = cx;
            let mut items = Vec::new();
            for ch in self.preedit.chars() {
                let wd = unicode_width::UnicodeWidthChar::width(ch)
                    .unwrap_or(1)
                    .max(1);
                items.push((ch, x, wd));
                x += wd as f32 * cell.w;
            }
            out.push(Inst::fill(cx, cy, x - cx, cell.h, bg));
            for (ch, gx, wd) in items {
                if let Some(e) = glyphs.cell(
                    ch,
                    Style {
                        bold: false,
                        italic: false,
                    },
                    wd == 2,
                ) {
                    out.push(Inst::glyph(gx, cy + cell.baseline, &e, fg));
                }
            }
            out.push(Inst::fill(
                cx,
                cy + cell.h - cell.underline_thick,
                x - cx,
                cell.underline_thick,
                fg,
            ));
            out.push(Inst::fill(
                x,
                cy,
                (cell.underline_thick * 2.0).max(2.0),
                cell.h,
                st.cursor,
            ));
            return;
        }
        if !cur.visible || (focused && !cursor_on) {
            return;
        }
        // Smooth cursor: draw at the glide position (its own text only once it lands).
        let mut gliding = false;
        if let Some(a) = &mut self.cursor_anim {
            let (c, r) = a.update((vis_col, row), Instant::now());
            cx = self.rect.x + st.pad_x + c * cell.w;
            cy = top_y + r * cell.h;
            gliding = a.animating();
        }
        let thick = (cell.underline_thick * 2.0).max(2.0);
        let cv = t.row(row).nth(cur.col);
        let wide = cv.is_some_and(|c| c.flags.contains(CellFlags::WIDE_CHAR));
        let w = if wide { cell.w * 2.0 } else { cell.w };
        let shape = if focused {
            cur.shape
        } else {
            CursorShape::HollowBlock
        };
        // A program-set cursor colour (OSC 12) wins over the theme.
        let color = if self.palette.cursor != self.base_palette.cursor {
            rgb(self.palette.cursor)
        } else {
            st.cursor
        };
        match shape {
            CursorShape::Block => {
                out.push(Inst::fill(cx, cy, w, cell.h, color));
                if let Some(cv) = cv
                    && !gliding
                    && cv.c != ' '
                    && cv.c != '\0'
                {
                    let style = Style {
                        bold: cv.flags.contains(CellFlags::BOLD),
                        italic: cv.flags.contains(CellFlags::ITALIC),
                    };
                    // The whole cluster: an accent or an emoji sequence stays whole under the
                    // cursor.
                    let extra = cv.has_extra.then(|| t.cell_extra(row, cur.col)).flatten();
                    let e = match &extra {
                        Some(x) if !x.zerowidth.is_empty() => {
                            glyphs.cluster(cv.c, &x.zerowidth, style, wide)
                        }
                        _ => glyphs.cell(cv.c, style, wide),
                    };
                    if let Some(e) = e {
                        let mut g = Inst::glyph(cx, cy + cell.baseline, &e, st.cursor_text);
                        g.p[3] =
                            crate::render::color::pack_cell_bg(Some(color), rgb(self.palette.bg));
                        out.push(g);
                    }
                }
            }
            CursorShape::Beam => out.push(Inst::fill(cx, cy, thick, cell.h, color)),
            CursorShape::Underline => {
                out.push(Inst::fill(cx, cy + cell.h - thick, w, thick, color))
            }
            CursorShape::HollowBlock => {
                let b = cell.underline_thick.max(1.0);
                out.push(Inst {
                    rect: [cx, cy, w, cell.h],
                    uv: [0.0; 4],
                    color,
                    p: [0.0, b, K_BORDER, 0.0],
                    clip: NO_CLIP,
                });
            }
        }
    }
}
