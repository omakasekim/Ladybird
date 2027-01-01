//! A zero-cost `Handler` wrapper around alacritty's `Term` that counts lines evicted from a full
//! scrollback (for absolute line numbers, used by OSC 133 blocks and search) and records the
//! xterm modifyOtherKeys level, which alacritty ignores. Every other call is forwarded as is.

use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Term, TermMode};
use alacritty_terminal::vte::ansi::{
    Attr, CharsetIndex, ClearMode, CursorShape, CursorStyle, Handler, Hyperlink, KeyboardModes,
    KeyboardModesApplyBehavior, LineClearMode, Mode, ModifyOtherKeys, NamedPrivateMode,
    PrivateMode, Rgb, ScpCharPath, ScpUpdateMode, StandardCharset, TabulationClearMode,
};

use crate::Listener;
use crate::grapheme::Joined;
use crate::modestate::ModeState;

/// Per-terminal state the wrapper maintains.
#[derive(Default, Clone, Copy, Debug)]
pub(crate) struct Extra {
    /// Lines dropped from the top of a full scrollback (primary screen).
    pub evicted: u64,
    /// History length of the primary screen, kept while the alternate screen is active.
    pub main_history: usize,
    /// modifyOtherKeys level (0..=2).
    pub modify_other_keys: u8,
    /// Scrollback limit.
    pub limit: usize,
    /// `CSI ? 4 m` query seen: reply with the level.
    pub mok_report: bool,
    /// Rightmost column the fast path wrote on the current line (a hint for how much of the
    /// next recycled scrollback row to pre-load; never affects results).
    pub line_max: usize,
    /// The primary scrollback was cleared (ED 3, RIS) during this parse.
    pub history_cleared: bool,
    /// The terminal was fully reset (RIS) during this parse.
    pub was_reset: bool,
    /// How often that happened.
    pub clears: u64,
    /// The view was scrolled back when this parse began: lines the primary screen had stored and
    /// dropped by then, and the scroll offset ([`Counting::hold_view`]).
    pub held: Option<(u64, usize)>,
    /// Grapheme clustering (on by default): emoji ZWJ sequences, VS16, skin tones and flags
    /// form one cell cluster (see `grapheme.rs`).
    pub graphemes: bool,
    /// A mark that can melt into the char before it was printed (`compose.rs`): a search has to
    /// look for such cells.
    pub marks: bool,
}

pub(crate) struct Counting<'a> {
    pub term: &'a mut Term<Listener>,
    pub extra: &'a mut Extra,
    /// Mirror of alacritty's private scroll region, tab stops and active charset.
    pub mode: &'a mut ModeState,
    /// Images (kitty graphics, sixel, iTerm2); see `graphics/`.
    pub gfx: &'a mut crate::graphics::Graphics,
}

impl Counting<'_> {
    /// Whether one more line at the cursor scrolls the screen and drops the oldest line of a
    /// full scrollback: the cursor is on the last row of a scroll region that starts at the top
    /// of the primary screen (alacritty feeds the history from such a region, full screen or not).
    #[inline(always)]
    fn at_full_bottom(&self) -> bool {
        let g = self.term.grid();
        let r = &self.mode.scroll_region;
        g.cursor.point.line.0 + 1 == r.end as i32
            && r.start == 0
            && self.extra.limit > 0
            && g.history_size() >= self.extra.limit
            && !self.term.mode().contains(TermMode::ALT_SCREEN)
    }

    #[inline(always)]
    fn after_lf(&mut self, evicts: bool) {
        if evicts {
            self.extra.evicted += 1;
            self.warm_next_recycled_row();
        }
        self.extra.line_max = 0;
    }

    /// Before a call that moves `n` rows of the primary screen into the scrollback: count the
    /// oldest lines it drops.
    #[inline]
    fn count_pushed(&mut self, n: usize) {
        if self.extra.limit > 0 && !self.term.mode().contains(TermMode::ALT_SCREEN) {
            let hist = self.term.grid().history_size();
            self.extra.evicted += (hist + n).saturating_sub(self.extra.limit) as u64;
        }
    }

    /// Rows ED 2 moves into the scrollback: up to the last one with content.
    fn used_rows(&self) -> usize {
        let g = self.term.grid();
        (0..g.screen_lines())
            .rev()
            .find(|&l| !g[Line(l as i32)].is_clear())
            .map_or(0, |l| l + 1)
    }

    /// ED 2 on a blank primary screen without history. alacritty (`Grid::clear_viewport`) moves a
    /// row into the scrollback there, but none when there is history: the result would depend on
    /// how many older lines this terminal has, or has packed.
    fn clear_blank(&mut self) -> bool {
        let g = self.term.grid();
        if g.history_size() > 0
            || self.term.mode().contains(TermMode::ALT_SCREEN)
            || self.used_rows() > 0
        {
            return false;
        }
        self.term.grid_mut().reset_region(..);
        self.term.selection = None;
        // For the damage.
        self.term.clear_screen(ClearMode::Below);
        true
    }

    /// With a full scrollback, the next scroll recycles the oldest history row and clears it.
    /// That row was last touched a whole scrollback ago, so it is cold in cache and the clear
    /// stalls on memory. Read one cell per cache line of it now, so those loads overlap with
    /// writing the next line. Only up to twice as far as the line just finished reached (rows
    /// in a flood have similar lengths; 2x measured best), so short lines do not pay for a
    /// full-width row, plus the last cell. Plain loads beat PRFM hints here (measured).
    /// Read-only.
    #[inline]
    fn warm_next_recycled_row(&self) {
        let g = self.term.grid();
        if g.history_size() < self.extra.limit {
            return;
        }
        let row = &g[Line(-(g.history_size() as i32))];
        let len = row.len();
        let end = (self.extra.line_max * 2 + 8).min(len);
        // `Row::reset` also reads the last cell (to compare its background with the template).
        let mut acc = row[Column(len - 1)].c as u32;
        let mut c = 0;
        while c < end {
            acc ^= row[Column(c)].c as u32;
            c += 5;
        }
        std::hint::black_box(acc);
    }

    /// Whether printing `c` with the cursor in the last column, or with a wrap pending, wraps to
    /// the next line first.
    #[inline]
    fn wraps_before(&self, c: char) -> bool {
        let needs_wrap = self.term.grid().cursor.input_needs_wrap;
        self.term.mode().contains(TermMode::LINE_WRAP)
            && match crate::fast::char_width(c) {
                Some(0) | None => false,
                Some(2) => true,
                Some(_) => needs_wrap,
            }
    }

    /// A wide character that does not fit into row `line` leaves a marked blank at its end. alacritty takes
    /// the mark away again when the character then goes over another wide one, as in every line that a
    /// shell writes anew, and the blank becomes a part of the text: in a copy, and when the width changes.
    #[inline]
    fn keep_spacer(&mut self, line: Line) {
        let g = self.term.grid_mut();
        if g.cursor.point.line == line + 1 {
            let last = g.last_column();
            g[line][last].flags.insert(Flags::LEADING_WIDE_CHAR_SPACER);
        }
    }

    #[inline]
    pub(crate) fn sync_history(&mut self) {
        if !self.term.mode().contains(TermMode::ALT_SCREEN) {
            self.extra.main_history = self.term.grid().history_size();
        }
    }

    /// Before parsing: note where a scrolled-back view is.
    #[inline]
    pub(crate) fn begin(&mut self) {
        let g = self.term.grid();
        let offset = g.display_offset();
        self.extra.held =
            (offset > 0).then(|| (self.extra.evicted + g.history_size() as u64, offset));
    }

    /// After parsing (or before the screens are switched): a scrolled-back view keeps showing
    /// the same lines. alacritty moves it along with the history, but also when a region below
    /// the top of the screen scrolls, which adds nothing to the history: the view drifted, in the
    /// end past the oldest line, and reading it panicked.
    #[inline]
    pub(crate) fn end(&mut self) {
        self.sync_history();
        if let Some((lines, offset)) = self.extra.held.take() {
            self.hold_view(lines, offset);
        }
    }

    #[cold]
    fn hold_view(&mut self, lines: u64, offset: usize) {
        let g = self.term.grid_mut();
        let hist = g.history_size();
        let added = (self.extra.evicted + hist as u64).saturating_sub(lines) as usize;
        let want = (offset + added).min(hist);
        let now = g.display_offset();
        // 0: scrolled down by the program (ED 3, RIS).
        if now != want && now > 0 {
            g.scroll_display(Scroll::Delta(want as i32 - now as i32));
        }
    }
}

impl Handler for Counting<'_> {
    #[inline(always)]
    fn input(&mut self, c: char) {
        self.extra.marks |= crate::compose::may_join(c);
        if self.mode.xt.single_shift.is_some() {
            return crate::xterm::shifted_input(self, c);
        }
        if self.mode.xt.special {
            return crate::xterm::special_input(self, c);
        }
        if !self.mode.xt.irm_busy && self.term.mode().contains(TermMode::INSERT) {
            return crate::xterm::insert_input(self, c);
        }
        // A char in the last column of the last row may wrap and scroll a full scrollback, and so
        // does one with a wrap pending elsewhere (a wider screen moves the cursor to column 0).
        let g = self.term.grid();
        let at = g.cursor.point;
        let pending = g.cursor.input_needs_wrap;
        let may_wrap = pending || at.column.0 + 1 >= g.columns();
        let full = may_wrap && self.at_full_bottom();
        if self.extra.graphemes {
            // Widening a cluster in the last column wraps it to the next line.
            match crate::grapheme::join(self.term, c, None) {
                Joined::No => {}
                // Only margins make a cluster `Carried`.
                Joined::InPlace | Joined::Carried(_) => return,
                Joined::Wrapped => {
                    self.extra.evicted += u64::from(full);
                    return;
                }
            }
        }
        if full && self.wraps_before(c) {
            self.term.input(c);
            self.extra.evicted += 1;
            // Autowrap scrolled the screen: pre-load the next recycled row, as after LF.
            self.warm_next_recycled_row();
        } else {
            self.term.input(c);
            if may_wrap && !pending {
                self.keep_spacer(at.line);
            }
        }
    }

    #[inline(always)]
    fn linefeed(&mut self) {
        if self.mode.xt.lr.is_some() {
            return crate::margins::index(self);
        }
        let b = self.at_full_bottom();
        self.term.linefeed();
        self.after_lf(b);
    }

    #[inline(always)]
    fn newline(&mut self) {
        if self.mode.xt.lr.is_some() {
            crate::margins::index(self);
            if self.term.mode().contains(TermMode::LINE_FEED_NEW_LINE) {
                crate::margins::carriage_return(self);
            }
            return;
        }
        let b = self.at_full_bottom();
        self.term.newline();
        self.after_lf(b);
    }

    #[inline(always)]
    fn scroll_up(&mut self, n: usize) {
        if self.mode.xt.lr.is_some() {
            return crate::margins::scroll(self, n, true);
        }
        let r = &self.mode.scroll_region;
        if r.start == 0 {
            self.count_pushed(n.min(r.end));
        }
        self.term.scroll_up(n);
    }

    #[inline(always)]
    fn set_modify_other_keys(&mut self, mode: ModifyOtherKeys) {
        self.extra.modify_other_keys = match mode {
            ModifyOtherKeys::Reset => 0,
            ModifyOtherKeys::EnableExceptWellDefined => 1,
            ModifyOtherKeys::EnableAll => 2,
        };
        self.term.set_modify_other_keys(mode);
    }

    #[inline(always)]
    fn report_modify_other_keys(&mut self) {
        self.extra.mok_report = true;
    }

    #[inline(always)]
    fn set_title(&mut self, a0: Option<String>) {
        self.mode.title = a0
            .as_deref()
            .map(|t| crate::osc::clean_text(t).trim().to_owned())
            .unwrap_or_default();
        self.term.set_title(a0)
    }
    #[inline(always)]
    fn set_cursor_style(&mut self, a0: Option<CursorStyle>) {
        self.term.set_cursor_style(a0)
    }
    #[inline(always)]
    fn set_cursor_shape(&mut self, a0: CursorShape) {
        self.term.set_cursor_shape(a0)
    }
    #[inline(always)]
    fn goto(&mut self, a0: i32, a1: usize) {
        crate::xterm::goto(self, a0, a1)
    }
    #[inline(always)]
    fn goto_line(&mut self, a0: i32) {
        crate::xterm::goto_line(self, a0)
    }
    #[inline(always)]
    fn goto_col(&mut self, a0: usize) {
        crate::xterm::goto_col(self, a0)
    }
    #[inline(always)]
    fn insert_blank(&mut self, a0: usize) {
        crate::xterm::insert_blank(self, a0)
    }
    #[inline(always)]
    fn move_up(&mut self, a0: usize) {
        crate::xterm::vertical(self, true, a0, false)
    }
    #[inline(always)]
    fn move_down(&mut self, a0: usize) {
        crate::xterm::vertical(self, false, a0, false)
    }
    #[inline(always)]
    fn identify_terminal(&mut self, a0: Option<char>) {
        // DA1: advertise sixel (4) on top of VT220 (62) and ANSI colour (22), so sixel tools
        // (chafa, img2sixel, lsix...) use it. Queued in order with every other reply.
        if a0.is_none() {
            self.gfx.reply("\x1b[?62;4;22c".to_owned());
            return;
        }
        self.term.identify_terminal(a0)
    }
    #[inline(always)]
    fn device_status(&mut self, a0: usize) {
        if !crate::xterm::device_status(self, a0) {
            self.term.device_status(a0)
        }
    }
    #[inline(always)]
    fn move_forward(&mut self, a0: usize) {
        if self.mode.xt.lr.is_some() {
            return crate::margins::forward(self, a0);
        }
        self.term.move_forward(a0)
    }
    #[inline(always)]
    fn move_backward(&mut self, a0: usize) {
        if self.mode.xt.moves_back_specially() {
            return crate::margins::backward(self, a0);
        }
        self.term.move_backward(a0)
    }
    #[inline(always)]
    fn move_down_and_cr(&mut self, a0: usize) {
        crate::xterm::vertical(self, false, a0, true)
    }
    #[inline(always)]
    fn move_up_and_cr(&mut self, a0: usize) {
        crate::xterm::vertical(self, true, a0, true)
    }
    #[inline(always)]
    fn put_tab(&mut self, a0: u16) {
        crate::xterm::put_tab(self, a0)
    }
    #[inline(always)]
    fn backspace(&mut self) {
        if self.mode.xt.moves_back_specially() {
            return crate::margins::backward(self, 1);
        }
        self.term.backspace()
    }
    #[inline(always)]
    fn carriage_return(&mut self) {
        if self.mode.xt.lr.is_some() {
            return crate::margins::carriage_return(self);
        }
        self.term.carriage_return()
    }
    #[inline(always)]
    fn bell(&mut self) {
        self.term.bell()
    }
    #[inline(always)]
    fn substitute(&mut self) {
        self.term.substitute()
    }
    #[inline(always)]
    fn set_horizontal_tabstop(&mut self) {
        self.mode.set_tab(self.term.grid().cursor.point.column.0);
        self.term.set_horizontal_tabstop()
    }
    #[inline(always)]
    fn scroll_down(&mut self, a0: usize) {
        if self.mode.xt.lr.is_some() {
            return crate::margins::scroll(self, a0, false);
        }
        self.term.scroll_down(a0)
    }
    #[inline(always)]
    fn insert_blank_lines(&mut self, a0: usize) {
        if self.mode.xt.lr.is_some() {
            return crate::margins::shift_lines(self, a0, true);
        }
        self.term.insert_blank_lines(a0);
        crate::xterm::to_left_margin(self)
    }
    #[inline(always)]
    fn delete_lines(&mut self, a0: usize) {
        if self.mode.xt.lr.is_some() {
            return crate::margins::shift_lines(self, a0, false);
        }
        // DL on the first row of a region at the top of the screen feeds the history.
        let r = &self.mode.scroll_region;
        if r.start == 0 && r.end > 0 && self.term.grid().cursor.point.line.0 == 0 {
            self.count_pushed(a0.min(r.end));
        }
        self.term.delete_lines(a0);
        crate::xterm::to_left_margin(self)
    }
    #[inline(always)]
    fn erase_chars(&mut self, a0: usize) {
        crate::xterm::erase_chars(self, a0)
    }
    #[inline(always)]
    fn delete_chars(&mut self, a0: usize) {
        crate::xterm::delete_chars(self, a0)
    }
    #[inline(always)]
    fn move_backward_tabs(&mut self, a0: u16) {
        crate::xterm::backward_tabs(self, a0)
    }
    #[inline(always)]
    fn move_forward_tabs(&mut self, a0: u16) {
        crate::xterm::forward_tabs(self, a0)
    }
    #[inline(always)]
    fn save_cursor_position(&mut self) {
        crate::xterm::save_cursor(self)
    }
    #[inline(always)]
    fn restore_cursor_position(&mut self) {
        crate::xterm::restore_cursor(self)
    }
    #[inline(always)]
    fn clear_line(&mut self, a0: LineClearMode) {
        crate::xterm::clear_line(self, a0)
    }
    #[inline(always)]
    fn clear_screen(&mut self, a0: ClearMode) {
        if crate::rect::guarded(self)
            && !matches!(a0, ClearMode::Saved)
            && crate::rect::any_protected(self)
        {
            crate::graphics::on_clear_screen(self, &a0);
            return crate::rect::erase_display(self, a0);
        }
        if !matches!(a0, ClearMode::Saved) {
            let rows = self.term.screen_lines();
            let y = self.term.grid().cursor.point.line.0.max(0) as usize;
            let rows = match a0 {
                ClearMode::Above => 0..y,
                ClearMode::Below => y..rows,
                _ => 0..rows,
            };
            crate::margins::forget_wrapped(self, rows);
        }
        // Before the lines are counted: images are found by line number.
        crate::graphics::on_clear_screen(self, &a0);
        if matches!(a0, ClearMode::All) && self.clear_blank() {
            return;
        }
        // ED 3 drops the scrollback. Count those lines as evicted so absolute line numbers
        // (blocks, search) keep their meaning; blocks in them are dropped by the caller.
        if matches!(a0, ClearMode::Saved) && !self.term.mode().contains(TermMode::ALT_SCREEN) {
            self.extra.evicted += self.term.grid().history_size() as u64;
            self.extra.history_cleared = true;
        } else if matches!(a0, ClearMode::All)
            && self.term.grid().history_size() + self.term.screen_lines() > self.extra.limit
        {
            // ED 2 on the primary screen pushes the screen into history.
            self.count_pushed(self.used_rows());
        }
        let (above, below) = (
            matches!(a0, ClearMode::Above),
            matches!(a0, ClearMode::Below),
        );
        if above || below {
            crate::xterm::clear_screen_split(self, above);
        }
        self.term.clear_screen(a0);
        if above {
            crate::xterm::clear_above_fix(self);
        } else if below {
            // ED 0 starting on a spacer must not leave half a wide char.
            crate::xterm::repair_wide(self);
        }
    }
    #[inline(always)]
    fn clear_tabs(&mut self, a0: TabulationClearMode) {
        self.mode
            .clear_tabs(&a0, self.term.grid().cursor.point.column.0);
        self.term.clear_tabs(a0)
    }
    #[inline(always)]
    fn set_tabs(&mut self, a0: u16) {
        crate::xterm::set_tabs(self, a0)
    }
    #[inline(always)]
    fn reset_state(&mut self) {
        // RIS drops the scrollback, like ED 3 (the alternate screen is left by it).
        self.sync_history();
        self.extra.evicted += self.extra.main_history as u64;
        self.extra.main_history = 0;
        self.extra.history_cleared = true;
        self.extra.was_reset = true;
        self.gfx.reset();
        self.mode.reset();
        self.term.reset_state();
        // xterm's RIS also drops OSC 4/10/11/12 colours and modifyOtherKeys; alacritty kept them.
        for i in 0..alacritty_terminal::term::color::COUNT {
            self.term.reset_color(i);
        }
        self.extra.modify_other_keys = 0
    }
    #[inline(always)]
    fn reverse_index(&mut self) {
        if self.mode.xt.lr.is_some() {
            return crate::margins::reverse_index(self);
        }
        self.term.reverse_index()
    }
    #[inline(always)]
    fn terminal_attribute(&mut self, a0: Attr) {
        if matches!(a0, Attr::Reset) {
            // SGR 0 leaves DECSCA and SPA alone.
            let keep = self.term.grid().cursor.template.flags & crate::rect::PROTECTED;
            self.term.terminal_attribute(a0);
            self.term.grid_mut().cursor.template.flags |= keep;
            return;
        }
        self.term.terminal_attribute(crate::xterm::attr(a0))
    }
    #[inline(always)]
    fn set_mode(&mut self, a0: Mode) {
        if crate::xterm::ansi_mode(self, &a0, true) {
            return;
        }
        self.term.set_mode(a0)
    }
    #[inline(always)]
    fn unset_mode(&mut self, a0: Mode) {
        if crate::xterm::ansi_mode(self, &a0, false) {
            return;
        }
        self.term.unset_mode(a0)
    }
    #[inline(always)]
    fn report_mode(&mut self, a0: Mode) {
        match crate::xterm::report_ansi_mode(self, &a0) {
            Some(ps) => self.gfx.reply(format!("\x1b[{};{ps}$y", a0.raw())),
            None => self.term.report_mode(a0),
        }
    }
    #[inline(always)]
    fn set_private_mode(&mut self, a0: PrivateMode) {
        // May switch to the alternate screen: note the primary history and view first.
        self.end();
        if !crate::xterm::private_mode(self, &a0, true) {
            if matches!(a0, PrivateMode::Named(NamedPrivateMode::ColumnMode)) {
                self.mode.set_scrolling_region(1, None);
            }
            self.term.set_private_mode(a0);
        }
        self.begin();
    }
    #[inline(always)]
    fn unset_private_mode(&mut self, a0: PrivateMode) {
        self.end();
        if !crate::xterm::private_mode(self, &a0, false) {
            if matches!(a0, PrivateMode::Named(NamedPrivateMode::ColumnMode)) {
                self.mode.set_scrolling_region(1, None);
            }
            self.term.unset_private_mode(a0);
        }
        self.begin();
    }
    #[inline(always)]
    fn report_private_mode(&mut self, a0: PrivateMode) {
        match crate::xterm::report_private_mode(self, &a0) {
            Some(ps) => self.gfx.reply(format!("\x1b[?{};{ps}$y", a0.raw())),
            None => self.term.report_private_mode(a0),
        }
    }
    #[inline(always)]
    fn set_scrolling_region(&mut self, a0: usize, a1: Option<usize>) {
        self.mode.set_scrolling_region(a0, a1);
        self.term.set_scrolling_region(a0, a1);
        // It homed the cursor, to the left margin in DECOM.
        if self.mode.xt.lr.is_some() && a0 < a1.unwrap_or(self.term.screen_lines()) {
            crate::margins::home(self);
        }
    }
    #[inline(always)]
    fn set_keypad_application_mode(&mut self) {
        self.term.set_keypad_application_mode()
    }
    #[inline(always)]
    fn unset_keypad_application_mode(&mut self) {
        self.term.unset_keypad_application_mode()
    }
    #[inline(always)]
    fn set_active_charset(&mut self, a0: CharsetIndex) {
        self.mode.active_charset = a0;
        self.term.set_active_charset(a0)
    }
    #[inline(always)]
    fn configure_charset(&mut self, a0: CharsetIndex, a1: StandardCharset) {
        if self.mode.xt.national[a0 as usize] != Default::default() {
            self.mode.xt.national[a0 as usize] = Default::default();
            self.mode.xt.update();
        }
        self.term.configure_charset(a0, a1)
    }
    #[inline(always)]
    fn set_color(&mut self, a0: usize, a1: Rgb) {
        self.term.set_color(a0, a1)
    }
    #[inline(always)]
    fn dynamic_color_sequence(&mut self, a0: String, a1: usize, a2: &str) {
        self.term.dynamic_color_sequence(a0, a1, a2)
    }
    #[inline(always)]
    fn reset_color(&mut self, a0: usize) {
        self.term.reset_color(a0)
    }
    #[inline(always)]
    fn clipboard_store(&mut self, a0: u8, a1: &[u8]) {
        self.term.clipboard_store(a0, a1)
    }
    #[inline(always)]
    fn clipboard_load(&mut self, a0: u8, a1: &str) {
        self.term.clipboard_load(a0, a1)
    }
    #[inline(always)]
    fn decaln(&mut self) {
        self.term.decaln();
        // DEC STD 070: DECALN also resets the margins and homes the cursor.
        crate::margins::set_margins(self, None);
        self.set_scrolling_region(1, None)
    }
    #[inline(always)]
    fn push_title(&mut self) {
        self.mode.push_title();
    }
    #[inline(always)]
    fn pop_title(&mut self) {
        if let Some(t) = self.mode.titles.pop() {
            self.set_title((!t.is_empty()).then_some(t));
        }
    }
    #[inline(always)]
    fn text_area_size_pixels(&mut self) {
        self.term.text_area_size_pixels()
    }
    #[inline(always)]
    fn text_area_size_chars(&mut self) {
        self.term.text_area_size_chars()
    }
    #[inline(always)]
    fn set_hyperlink(&mut self, a0: Option<Hyperlink>) {
        self.term.set_hyperlink(a0)
    }
    #[inline(always)]
    fn report_keyboard_mode(&mut self) {
        self.term.report_keyboard_mode()
    }
    #[inline(always)]
    fn push_keyboard_mode(&mut self, a0: KeyboardModes) {
        crate::xterm::kbd_push(self, a0)
    }
    #[inline(always)]
    fn pop_keyboard_modes(&mut self, a0: u16) {
        crate::xterm::kbd_pop(self, a0)
    }
    #[inline(always)]
    fn set_keyboard_mode(&mut self, a0: KeyboardModes, a1: KeyboardModesApplyBehavior) {
        crate::xterm::kbd_set(self, a0, a1)
    }
    #[inline(always)]
    fn set_scp(&mut self, a0: ScpCharPath, a1: ScpUpdateMode) {
        crate::xterm::set_scp(self, a0);
        self.term.set_scp(a0, a1)
    }
}
