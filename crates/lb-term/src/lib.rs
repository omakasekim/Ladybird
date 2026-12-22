//! lb-term: one terminal emulator for the Ladybird server and GUI (see docs/ARCHITECTURE.md).
//!
//! [`Terminal`] wraps `alacritty_terminal` and adds what a multiplexer needs on top of it:
//! - events for title, cwd (OSC 7), notifications (OSC 9 / 777), clipboard writes (OSC 52), bell,
//!   shell-integration command blocks (OSC 133) and the Ladybird status protocol (OSC 7711);
//! - [`Terminal::snapshot`]: bytes that rebuild the same screen and scrollback in a fresh terminal;
//! - plain-text capture;
//! - cheap read access for the GUI renderer (rows of cells, cursor, damage, selection, modes,
//!   regex search), plus direct access to the alacritty `Term` via [`Terminal::term`];
//! - input encoders (keys incl. the kitty protocol, mouse, paste, focus) in [`input`];
//! - link detection in [`links`];
//! - [`status::StatusTracker`]: working / waiting / done heuristics and agent detection.
//!
//! Only the server should send [`TermEvent::Reply`] bytes back to the PTY. A GUI-side mirror
//! terminal calls `set_replies(false)` (or ignores them), or the program sees every answer twice.

mod counting;
mod fast;
mod grapheme;
pub mod graphics;
pub mod input;
pub mod links;
mod modestate;
mod osc;
pub mod palette;
pub mod process;
pub mod search;
mod snapshot;
pub mod status;
mod vt;

use std::sync::{Arc, Mutex};
use std::time::Instant;

pub use alacritty_terminal;
use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Cell;
use alacritty_terminal::term::{Config, Term, TermDamage};
use alacritty_terminal::vte::ansi::{self, CursorShape as VteCursorShape, NamedColor, Rgb};
use lb_proto::model::StatusState;
use serde::{Deserialize, Serialize};
use vt::Processor;

pub use alacritty_terminal::term::TermMode;
pub use alacritty_terminal::term::cell::Flags as CellFlags;
pub use osc::{clean_text, shell_join, shell_split};

/// Something the emulator saw that the host should act on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TermEvent {
    /// OSC 0 / OSC 2 window title.
    Title(String),
    /// Program reset the title (back to the pane's default).
    ResetTitle,
    /// OSC 7 working directory (decoded path).
    Cwd(String),
    /// BEL outside an escape sequence.
    Bell,
    /// OSC 9 (body only) or OSC 777 `notify` notification.
    Notify { title: String, body: String },
    /// OSC 9;4 progress (ConEmu): state 0 = clear, 1 = normal, 2 = error, 3 = indeterminate, 4 = paused.
    Progress { state: u8, value: u8 },
    /// OSC 52 clipboard write (already base64-decoded). Reads are never answered.
    ClipboardSet(String),
    /// OSC 7711 `status=`.
    Status {
        state: StatusState,
        reason: Option<String>,
    },
    /// OSC 7711 `resume=`; empty = cleared.
    Resume(Vec<String>),
    /// OSC 7711 `label=`; empty = cleared.
    Label(String),
    /// OSC 133 C: a command started running (block id).
    CommandStart { block: u64 },
    /// OSC 133 D: the command finished.
    CommandEnd { block: u64, exit_code: Option<i32> },
    /// Reply the program asked for (DA, DSR, colour queries, kitty `CSI ? u`…).
    /// Server: write to the PTY. GUI mirror terminals: ignore.
    Reply(Vec<u8>),
}

/// A shell-integration command block (OSC 133). Lines are absolute (see
/// [`Terminal::abs_line_to_viewport`]): they keep their value while output scrolls.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Block {
    pub id: u64,
    /// Line of the prompt (133;A).
    pub prompt_line: i64,
    /// Line where the command text starts (133;B).
    pub cmd_line: i64,
    /// First output line (133;C).
    pub output_start: i64,
    /// Last output line (inclusive), set at 133;D.
    pub output_end: Option<i64>,
    pub exit_code: Option<i32>,
    /// Command text typed after the prompt, when known.
    pub command: Option<String>,
    /// The typed command started with a space (HISTCONTROL=ignorespace style opt-out: the
    /// server's command history does not record it).
    #[serde(default)]
    pub space_prefixed: bool,
}

/// Our alacritty event listener. Events are rare, so an uncontended mutex is fine and keeps
/// `Terminal: Send`.
#[derive(Clone, Default)]
pub struct Listener {
    queue: Arc<Mutex<Vec<Event>>>,
}

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        match event {
            Event::MouseCursorDirty | Event::CursorBlinkingChange | Event::Wakeup => {}
            e => {
                if let Ok(mut q) = self.queue.lock() {
                    q.push(e);
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Size {
    cols: usize,
    rows: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

/// A cell colour as stored in the grid. Resolve it with [`palette::Palette`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Color {
    /// Default foreground.
    Fg,
    /// Default background.
    Bg,
    /// 256-colour palette index (0..16 are the theme's ANSI colours).
    Indexed(u8),
    Rgb(u8, u8, u8),
}

impl Color {
    #[inline]
    pub fn from_vte(c: ansi::Color) -> Color {
        match c {
            ansi::Color::Spec(Rgb { r, g, b }) => Color::Rgb(r, g, b),
            ansi::Color::Indexed(i) => Color::Indexed(i),
            ansi::Color::Named(n) => {
                let i = n as usize;
                if i < 16 {
                    return Color::Indexed(i as u8);
                }
                match n {
                    NamedColor::Background => Color::Bg,
                    NamedColor::DimBlack => Color::Indexed(0),
                    NamedColor::DimRed => Color::Indexed(1),
                    NamedColor::DimGreen => Color::Indexed(2),
                    NamedColor::DimYellow => Color::Indexed(3),
                    NamedColor::DimBlue => Color::Indexed(4),
                    NamedColor::DimMagenta => Color::Indexed(5),
                    NamedColor::DimCyan => Color::Indexed(6),
                    NamedColor::DimWhite => Color::Indexed(7),
                    _ => Color::Fg,
                }
            }
        }
    }
}

/// One cell, ready for the renderer. Copy, no allocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellView {
    pub c: char,
    pub fg: Color,
    pub bg: Color,
    /// BOLD ITALIC UNDERLINE DOUBLE_UNDERLINE UNDERCURL DOTTED_UNDERLINE DASHED_UNDERLINE
    /// STRIKEOUT INVERSE DIM HIDDEN WIDE_CHAR WIDE_CHAR_SPACER LEADING_WIDE_CHAR_SPACER WRAPLINE.
    pub flags: CellFlags,
    /// Underline colour (SGR 58), if set.
    pub underline: Option<Color>,
    /// The cell carries zero-width combining marks or a hyperlink; see [`Terminal::cell_extra`].
    pub has_extra: bool,
}

impl CellView {
    #[inline]
    pub fn from_cell(cell: &Cell) -> CellView {
        CellView {
            c: cell.c,
            fg: Color::from_vte(cell.fg),
            bg: Color::from_vte(cell.bg),
            flags: cell.flags,
            underline: if cell.extra.is_some() {
                cell.underline_color().map(Color::from_vte)
            } else {
                None
            },
            has_extra: cell.extra.is_some(),
        }
    }

    /// Wide-char spacer cells are drawn by the cell to their left.
    #[inline]
    pub fn is_spacer(&self) -> bool {
        self.flags
            .intersects(CellFlags::WIDE_CHAR_SPACER | CellFlags::LEADING_WIDE_CHAR_SPACER)
    }
}

/// Zero-width characters and hyperlink of one cell.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CellExtra {
    pub zerowidth: Vec<char>,
    /// OSC 8 hyperlink: (id, uri).
    pub hyperlink: Option<(String, String)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorShape {
    Block,
    Underline,
    Beam,
    HollowBlock,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    pub col: usize,
    /// Viewport row (0 = top of what is displayed). `None` when scrolled out of view.
    pub row: Option<usize>,
    pub shape: CursorShape,
    pub blinking: bool,
    /// DECTCEM (ESC[?25l hides it).
    pub visible: bool,
}

/// Which viewport rows changed since the last [`Terminal::reset_damage`].
pub enum Damage<'a> {
    /// Everything (resize, scroll, alt-screen switch, …).
    Full,
    /// Only these rows (and column ranges).
    Partial(DamageIter<'a>),
}

/// `(row, left_col, right_col)` inclusive, for each damaged viewport row.
pub struct DamageIter<'a>(alacritty_terminal::term::TermDamageIterator<'a>);

impl Iterator for DamageIter<'_> {
    type Item = (usize, usize, usize);
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        self.0.next().map(|d| (d.line, d.left, d.right))
    }
}

/// Selection kinds (click, double-click word, triple-click line, alt-drag block).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionKind {
    Simple,
    Semantic,
    Lines,
    Block,
}

/// Selected region in viewport coordinates, for drawing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelectionRect {
    /// (row, col) of start and end. Rows may be negative / beyond the viewport when the selection
    /// extends out of view.
    pub start: (i32, usize),
    pub end: (i32, usize),
    pub block: bool,
}

impl SelectionRect {
    /// Is the viewport cell (row, col) selected?
    #[inline]
    pub fn contains(&self, row: usize, col: usize) -> bool {
        let r = row as i32;
        if r < self.start.0 || r > self.end.0 {
            return false;
        }
        if self.block {
            return col >= self.start.1.min(self.end.1) && col <= self.start.1.max(self.end.1);
        }
        (r != self.start.0 || col >= self.start.1) && (r != self.end.0 || col <= self.end.1)
    }
}

/// Terminal modes the GUI needs for input encoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Modes {
    pub app_cursor: bool,
    pub app_keypad: bool,
    pub bracketed_paste: bool,
    pub focus_events: bool,
    pub alt_screen: bool,
    pub alternate_scroll: bool,
    /// Any mouse reporting on.
    pub mouse: bool,
    pub mouse_motion: bool,
    pub mouse_drag: bool,
    pub sgr_mouse: bool,
    pub line_wrap: bool,
    /// Kitty keyboard flags (1 disambiguate, 2 event types, 4 alternate keys,
    /// 8 all keys as escapes, 16 associated text).
    pub kitty_flags: u8,
    /// xterm modifyOtherKeys level (0, 1, 2), set by `CSI > 4 ; n m`.
    pub modify_other_keys: u8,
}

impl Modes {
    fn from_mode(m: TermMode, modify_other_keys: u8) -> Modes {
        let mut kitty = 0u8;
        for (flag, bit) in [
            (TermMode::DISAMBIGUATE_ESC_CODES, 1),
            (TermMode::REPORT_EVENT_TYPES, 2),
            (TermMode::REPORT_ALTERNATE_KEYS, 4),
            (TermMode::REPORT_ALL_KEYS_AS_ESC, 8),
            (TermMode::REPORT_ASSOCIATED_TEXT, 16),
        ] {
            if m.contains(flag) {
                kitty |= bit;
            }
        }
        Modes {
            app_cursor: m.contains(TermMode::APP_CURSOR),
            app_keypad: m.contains(TermMode::APP_KEYPAD),
            bracketed_paste: m.contains(TermMode::BRACKETED_PASTE),
            focus_events: m.contains(TermMode::FOCUS_IN_OUT),
            alt_screen: m.contains(TermMode::ALT_SCREEN),
            alternate_scroll: m.contains(TermMode::ALTERNATE_SCROLL),
            mouse: m.intersects(TermMode::MOUSE_MODE),
            mouse_motion: m.contains(TermMode::MOUSE_MOTION),
            mouse_drag: m.contains(TermMode::MOUSE_DRAG),
            sgr_mouse: m.contains(TermMode::SGR_MOUSE),
            line_wrap: m.contains(TermMode::LINE_WRAP),
            kitty_flags: kitty,
            modify_other_keys,
        }
    }
}

/// Colours used to answer OSC 10/11/12/4 queries (`ESC]11;?`), so programs pick the right theme.
#[derive(Clone, Copy, Debug)]
pub struct QueryColors {
    pub fg: [u8; 3],
    pub bg: [u8; 3],
    pub cursor: [u8; 3],
    pub ansi: [[u8; 3]; 16],
}

impl Default for QueryColors {
    fn default() -> Self {
        let p = palette::Palette::default();
        let mut ansi = [[0u8; 3]; 16];
        ansi.copy_from_slice(&p.colors[..16]);
        QueryColors {
            fg: p.fg,
            bg: p.bg,
            cursor: p.cursor,
            ansi,
        }
    }
}

/// Shell-integration state (OSC 133).
#[derive(Default)]
struct Shell {
    blocks: std::collections::VecDeque<Block>,
    next_id: u64,
    /// Open block being built (between A and D).
    open: Option<Block>,
    /// Command text start (abs line, col) from 133;B.
    cmd_at: Option<(i64, usize)>,
    seen: bool,
}

/// Max blocks kept per terminal (oldest dropped).
/// Rows of command text kept per block (from the B mark).
const MAX_COMMAND_LINES: i64 = 8;
const MAX_BLOCKS: usize = 2000;

/// One pane's terminal state.
pub struct Terminal {
    term: Term<Listener>,
    parser: Processor,
    listener: Listener,
    scanner: osc::OscScanner,
    title: String,
    scrollback: usize,
    query_colors: QueryColors,
    /// Pixel size of one cell, for `CSI 14 t` replies.
    cell_px: (u16, u16),
    replies: bool,
    extra: counting::Extra,
    mode_state: modestate::ModeState,
    shell: Shell,
    marks: Vec<osc::Mark>,
    gfx: graphics::Graphics,
}

/// Largest OSC 52 clipboard write accepted (decoded bytes); bigger ones are dropped.
pub const MAX_CLIPBOARD_WRITE: usize = 1 << 20;

impl Terminal {
    /// New terminal of `cols` x `rows` with up to `scrollback_lines` of history.
    pub fn new(cols: u16, rows: u16, scrollback_lines: usize) -> Terminal {
        let listener = Listener::default();
        let config = Config {
            scrolling_history: scrollback_lines,
            kitty_keyboard: true,
            ..Config::default()
        };
        let size = Size {
            cols: usize::from(cols.max(2)),
            rows: usize::from(rows.max(1)),
        };
        let gfx_listener = listener.clone();
        Terminal {
            term: Term::new(config, &size, listener.clone()),
            parser: Processor::new(),
            listener,
            scanner: osc::OscScanner::default(),
            title: String::new(),
            scrollback: scrollback_lines,
            query_colors: QueryColors::default(),
            cell_px: (8, 16),
            replies: true,
            extra: counting::Extra {
                limit: scrollback_lines,
                graphemes: true,
                ..Default::default()
            },
            mode_state: modestate::ModeState::new(size.cols, size.rows),
            shell: Shell::default(),
            marks: Vec::new(),
            gfx: graphics::Graphics::with_listener(gfx_listener),
        }
    }

    /// Throw away all state (keeps size and settings). Used before feeding a resync snapshot.
    pub fn reset(&mut self) {
        let mut t = Terminal::new(self.cols(), self.rows(), self.scrollback);
        t.query_colors = self.query_colors;
        t.cell_px = self.cell_px;
        t.replies = self.replies;
        t.extra.graphemes = self.extra.graphemes;
        t.gfx.limits = self.gfx.limits;
        t.gfx.cell_px = self.gfx.cell_px;
        *self = t;
    }

    /// GUI mirror terminals: `set_replies(false)` so no [`TermEvent::Reply`] is produced.
    pub fn set_replies(&mut self, on: bool) {
        self.replies = on;
    }

    /// The alacritty terminal, for renderers that want `renderable_content`, the grid, etc.
    pub fn term(&self) -> &Term<Listener> {
        &self.term
    }

    pub fn term_mut(&mut self) -> &mut Term<Listener> {
        &mut self.term
    }

    /// Parse PTY output. Returns the events it produced (usually none; no allocation then).
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<TermEvent> {
        let mut out = Vec::new();
        self.feed_into(bytes, &mut out);
        out
    }

    /// Like [`feed`](Self::feed) but appends to a reusable buffer.
    pub fn feed_into(&mut self, bytes: &[u8], out: &mut Vec<TermEvent>) {
        let mut marks = std::mem::take(&mut self.marks);
        marks.clear();
        self.scanner.scan(bytes, out, &mut marks);
        if marks.is_empty() {
            self.advance(bytes);
        } else {
            // Split the parse at OSC 133 markers so each sees the cursor where it was printed.
            let mut start = 0;
            for &mark in &marks {
                let end = mark.offset.min(bytes.len());
                if end > start {
                    self.advance(&bytes[start..end]);
                    start = end;
                }
                self.on_mark(mark.kind, out);
            }
            if start < bytes.len() {
                self.advance(&bytes[start..]);
            }
        }
        self.marks = marks;
        self.after_graphics();
        if std::mem::take(&mut self.extra.mok_report) && self.replies {
            out.push(TermEvent::Reply(
                format!("\x1b[>4;{}m", self.extra.modify_other_keys).into_bytes(),
            ));
        }
        self.drain_events(out);
    }

    /// Graphics pruning after a parse. Free when no image was ever sent.
    #[inline]
    fn after_graphics(&mut self) {
        if !self.gfx.placements().is_empty() {
            let alt = self.term.mode().contains(TermMode::ALT_SCREEN);
            let first = self.first_abs_line();
            self.gfx.prune(first, alt);
        }
    }

    /// Images and placements (kitty graphics, sixel, iTerm2).
    pub fn graphics(&self) -> &graphics::Graphics {
        &self.gfx
    }

    /// Image placements visible in the viewport, lowest z first.
    pub fn visible_images(&self) -> Vec<graphics::VisiblePlacement<'_>> {
        let alt = self.term.mode().contains(TermMode::ALT_SCREEN);
        let top = if alt {
            -(self.display_offset() as i64)
        } else {
            self.viewport_to_abs(0)
        };
        self.gfx.visible(top, self.rows(), alt)
    }

    /// Unicode-placeholder cells (kitty `U=1` images) of viewport row `row`.
    pub fn placeholder_cells(&self, row: usize) -> Vec<graphics::placeholder::PlaceholderCell> {
        let cells = self.row_cells(row);
        if !cells
            .iter()
            .any(|c| c.c == graphics::placeholder::PLACEHOLDER)
        {
            return Vec::new();
        }
        graphics::placeholder::decode_row(cells.iter().map(|c| {
            (
                c.c,
                c.zerowidth().unwrap_or(&[]),
                Color::from_vte(c.fg),
                c.underline_color().map(Color::from_vte),
            )
        }))
    }

    /// Grapheme clustering (default on): emoji ZWJ sequences, VS16, skin tones and flags join
    /// into one cell cluster.
    pub fn set_grapheme_clusters(&mut self, on: bool) {
        self.extra.graphemes = on;
    }

    /// Graphics caps (memory, size, decode time).
    pub fn set_graphics_limits(&mut self, limits: graphics::Limits) {
        self.gfx.limits = limits;
    }

    #[inline]
    fn advance(&mut self, bytes: &[u8]) {
        let mut h = counting::Counting {
            term: &mut self.term,
            extra: &mut self.extra,
            mode: &mut self.mode_state,
            gfx: &mut self.gfx,
        };
        self.parser.advance(&mut h, bytes);
        h.sync_history();
        if std::mem::take(&mut self.extra.history_cleared) {
            self.drop_cleared_blocks();
        }
    }

    /// Forget finished command blocks whose lines are gone (cleared scrollback).
    fn drop_cleared_blocks(&mut self) {
        let first = self.first_abs_line();
        self.shell
            .blocks
            .retain(|b| b.output_end.unwrap_or(i64::MAX) >= first);
    }

    /// Absolute line number of screen row 0 (primary screen).
    #[inline]
    pub(crate) fn top_abs(&self) -> i64 {
        let hist = if self.term.mode().contains(TermMode::ALT_SCREEN) {
            self.extra.main_history
        } else {
            self.term.grid().history_size()
        };
        (self.extra.evicted + hist as u64) as i64
    }

    /// Parse with the line-counting handler only (benchmarks only).
    #[doc(hidden)]
    pub fn feed_counted(&mut self, bytes: &[u8]) {
        self.advance(bytes);
    }

    /// Raw alacritty parse without our pre-scan, line counting or events (benchmarks only).
    #[doc(hidden)]
    pub fn feed_raw(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.term, bytes);
    }

    fn drain_events(&mut self, out: &mut Vec<TermEvent>) {
        let mut q = match self.listener.queue.lock() {
            Ok(q) => q,
            Err(p) => p.into_inner(),
        };
        if q.is_empty() {
            return;
        }
        let events: Vec<Event> = q.drain(..).collect();
        drop(q);
        for ev in events {
            match ev {
                Event::Title(t) => {
                    // Trimmed again after cleaning, as alacritty trims (a replayed title must match).
                    let t = osc::clean_text(&t).trim().to_owned();
                    self.title.clone_from(&t);
                    out.push(TermEvent::Title(t));
                }
                Event::ResetTitle => {
                    self.title.clear();
                    out.push(TermEvent::ResetTitle);
                }
                Event::Bell => out.push(TermEvent::Bell),
                // OSC 52 is write-only and capped (a pane must not flood every client's
                // clipboard with megabytes; docs/SECURITY.md).
                Event::ClipboardStore(_, text) if text.len() <= MAX_CLIPBOARD_WRITE => {
                    out.push(TermEvent::ClipboardSet(text))
                }
                Event::PtyWrite(s) if self.replies => out.push(TermEvent::Reply(s.into_bytes())),
                Event::ColorRequest(idx, fmt) if self.replies => {
                    let c = self.query_color(idx);
                    out.push(TermEvent::Reply(
                        fmt(Rgb {
                            r: c[0],
                            g: c[1],
                            b: c[2],
                        })
                        .into_bytes(),
                    ));
                }
                Event::TextAreaSizeRequest(fmt) if self.replies => {
                    let ws = alacritty_terminal::event::WindowSize {
                        num_lines: self.rows(),
                        num_cols: self.cols(),
                        cell_width: self.cell_px.0,
                        cell_height: self.cell_px.1,
                    };
                    out.push(TermEvent::Reply(fmt(ws).into_bytes()));
                }
                // Clipboard reads (OSC 52 ?) are refused: a program must not read the clipboard.
                _ => {}
            }
        }
    }

    fn query_color(&self, idx: usize) -> [u8; 3] {
        if let Some(c) = self.term.colors()[idx] {
            return [c.r, c.g, c.b];
        }
        let q = &self.query_colors;
        match idx {
            0..=15 => q.ansi[idx],
            16..=255 => palette::xterm_256(idx as u8),
            257 => q.bg,
            258 => q.cursor,
            _ => q.fg,
        }
    }

    /// Colours reported to programs that query them (OSC 10/11/12/4). Set from the theme.
    pub fn set_query_colors(&mut self, c: QueryColors) {
        self.query_colors = c;
    }

    /// Cell size in pixels: answers `CSI 14 t` and sizes images (kitty, sixel, iTerm2) in
    /// cells. Zero is clamped to 1. Default 8x16 until set.
    pub fn set_cell_pixels(&mut self, w: u16, h: u16) {
        let px = (w.max(1), h.max(1));
        self.cell_px = px;
        self.gfx.cell_px = px;
    }

    /// Cell size in pixels last set by [`Terminal::set_cell_pixels`] (default 8x16).
    pub fn cell_pixels(&self) -> (u16, u16) {
        self.cell_px
    }

    /// Inside a DEC 2026 synchronized update: the GUI should not present this pane yet.
    pub fn in_sync_update(&self) -> bool {
        self.parser.sync_timeout().sync_timeout().is_some()
    }

    /// Synchronized-update deadline (alacritty uses 150 ms). When it passes, call
    /// [`flush_sync`](Self::flush_sync).
    pub fn sync_deadline(&self) -> Option<Instant> {
        self.parser.sync_timeout().sync_timeout()
    }

    /// Apply bytes buffered by a synchronized update that did not end in time.
    pub fn flush_sync(&mut self) -> Vec<TermEvent> {
        let mut out = Vec::new();
        let mut h = counting::Counting {
            term: &mut self.term,
            extra: &mut self.extra,
            mode: &mut self.mode_state,
            gfx: &mut self.gfx,
        };
        self.parser.stop_sync(&mut h);
        h.sync_history();
        self.after_graphics();
        self.drain_events(&mut out);
        out
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        let size = Size {
            cols: usize::from(cols.max(2)),
            rows: usize::from(rows.max(1)),
        };
        self.term.resize(size);
        self.mode_state.resize(size.cols, size.rows);
    }

    pub fn cols(&self) -> u16 {
        self.term.columns() as u16
    }

    pub fn rows(&self) -> u16 {
        self.term.screen_lines() as u16
    }

    /// Lines of scrollback currently stored.
    pub fn history_size(&self) -> usize {
        self.term.history_size()
    }

    pub fn scrollback_limit(&self) -> usize {
        self.scrollback
    }

    /// Last title set by the program (empty when none or reset).
    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn modes(&self) -> Modes {
        Modes::from_mode(*self.term.mode(), self.extra.modify_other_keys)
    }

    /// Raw alacritty mode flags.
    pub fn mode(&self) -> TermMode {
        *self.term.mode()
    }

    // ---- reading ------------------------------------------------------------------------

    /// Cells of viewport row `row` (0 = top of the visible area, honours scrolling).
    /// Out-of-range rows give an empty iterator.
    #[inline]
    pub fn row(&self, row: usize) -> impl ExactSizeIterator<Item = CellView> + '_ {
        self.row_cells(row).iter().map(CellView::from_cell)
    }

    /// Raw alacritty cells of viewport row `row`.
    #[inline]
    pub fn row_cells(&self, row: usize) -> &[Cell] {
        let grid = self.term.grid();
        if row >= grid.screen_lines() {
            return &[];
        }
        let line = Line(row as i32 - grid.display_offset() as i32);
        &grid[line][..]
    }

    /// Zero-width marks / hyperlink for the viewport cell, when [`CellView::has_extra`] is set.
    pub fn cell_extra(&self, row: usize, col: usize) -> Option<CellExtra> {
        let cell = self.row_cells(row).get(col)?;
        cell.extra.as_ref()?;
        Some(CellExtra {
            zerowidth: cell.zerowidth().map(<[char]>::to_vec).unwrap_or_default(),
            hyperlink: cell
                .hyperlink()
                .map(|h| (h.id().to_owned(), h.uri().to_owned())),
        })
    }

    /// OSC 8 hyperlink URI under the viewport cell.
    pub fn hyperlink_at(&self, row: usize, col: usize) -> Option<String> {
        let cell = self.row_cells(row).get(col)?;
        cell.extra.as_ref()?;
        cell.hyperlink().map(|h| h.uri().to_owned())
    }

    /// Is the viewport row soft-wrapped into the next one?
    pub fn row_wraps(&self, row: usize) -> bool {
        self.row_cells(row)
            .last()
            .is_some_and(|c| c.flags.contains(CellFlags::WRAPLINE))
    }

    /// Text of one viewport row (trailing blanks trimmed). Allocates; for links and hints.
    pub fn row_text(&self, row: usize) -> String {
        let mut s = String::new();
        for c in self.row_cells(row) {
            if c.flags
                .intersects(CellFlags::WIDE_CHAR_SPACER | CellFlags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }
            s.push(c.c);
            if let Some(z) = c.zerowidth() {
                s.extend(z.iter());
            }
        }
        let t = s.trim_end().len();
        s.truncate(t);
        s
    }

    pub fn cursor(&self) -> Cursor {
        let grid = self.term.grid();
        let p = grid.cursor.point;
        let mut col = p.column.0;
        if col > 0 && grid[p].flags.contains(CellFlags::WIDE_CHAR_SPACER) {
            col -= 1;
        }
        let row = p.line.0 + grid.display_offset() as i32;
        let style = self.term.cursor_style();
        Cursor {
            col,
            row: if row >= 0 && (row as usize) < grid.screen_lines() {
                Some(row as usize)
            } else {
                None
            },
            shape: match style.shape {
                VteCursorShape::Underline => CursorShape::Underline,
                VteCursorShape::Beam => CursorShape::Beam,
                VteCursorShape::HollowBlock => CursorShape::HollowBlock,
                _ => CursorShape::Block,
            },
            blinking: style.blinking,
            visible: self.term.mode().contains(TermMode::SHOW_CURSOR),
        }
    }

    /// Colour overrides set by the program (OSC 4 / 10 / 11 / 12). Index as alacritty:
    /// 0..256 palette, 256 fg, 257 bg, 258 cursor.
    pub fn color_override(&self, index: usize) -> Option<[u8; 3]> {
        if index >= alacritty_terminal::term::color::COUNT {
            return None;
        }
        self.term.colors()[index].map(|c| [c.r, c.g, c.b])
    }

    /// Damage since the last [`reset_damage`](Self::reset_damage). Call that after drawing.
    pub fn damage(&mut self) -> Damage<'_> {
        match self.term.damage() {
            TermDamage::Full => Damage::Full,
            TermDamage::Partial(it) => Damage::Partial(DamageIter(it)),
        }
    }

    pub fn reset_damage(&mut self) {
        self.term.reset_damage();
    }

    // ---- scrolling ----------------------------------------------------------------------

    /// Lines scrolled up into history (0 = at the bottom).
    pub fn display_offset(&self) -> usize {
        self.term.grid().display_offset()
    }

    /// Scroll the view: positive = up (towards history).
    pub fn scroll(&mut self, lines: i32) {
        self.term.scroll_display(Scroll::Delta(lines));
    }

    pub fn scroll_page(&mut self, up: bool) {
        self.term
            .scroll_display(if up { Scroll::PageUp } else { Scroll::PageDown });
    }

    pub fn scroll_to_bottom(&mut self) {
        self.term.scroll_display(Scroll::Bottom);
    }

    pub fn scroll_to_top(&mut self) {
        self.term.scroll_display(Scroll::Top);
    }

    /// Scroll so the absolute line is at the top of the viewport (block.prev / block.next).
    pub fn scroll_to_abs_line(&mut self, abs: i64) {
        let top = self.top_abs(); // abs line of screen row 0
        let want = (top - abs).clamp(0, self.term.history_size() as i64);
        let cur = self.display_offset() as i64;
        self.term.scroll_display(Scroll::Delta((want - cur) as i32));
    }

    /// Clear the screen and scrollback (like ⌘K).
    pub fn clear_history(&mut self) {
        // ESC[2J pushes the screen into the scrollback, so clear the scrollback after it.
        self.advance(b"\x1b[H\x1b[2J\x1b[3J");
        self.shell.blocks.clear();
    }

    // ---- absolute lines and blocks ------------------------------------------------------

    /// Absolute line of viewport row `row`.
    pub fn viewport_to_abs(&self, row: usize) -> i64 {
        self.top_abs() + row as i64 - self.display_offset() as i64
    }

    /// Viewport row of an absolute line, if visible.
    pub fn abs_line_to_viewport(&self, abs: i64) -> Option<usize> {
        let row = abs - self.top_abs() + self.display_offset() as i64;
        (row >= 0 && row < i64::from(self.rows())).then_some(row as usize)
    }

    /// Absolute line of the cursor.
    pub fn cursor_abs_line(&self) -> i64 {
        self.top_abs() + i64::from(self.term.grid().cursor.point.line.0)
    }

    /// Oldest absolute line still stored.
    pub fn first_abs_line(&self) -> i64 {
        self.top_abs() - self.term.history_size() as i64
    }

    /// Command blocks, oldest first (OSC 133). Includes the open block, if any.
    pub fn blocks(&self) -> Vec<Block> {
        let first = self.first_abs_line();
        let mut v: Vec<Block> = self
            .shell
            .blocks
            .iter()
            .filter(|b| b.output_end.unwrap_or(i64::MAX) >= first)
            .cloned()
            .collect();
        if let Some(b) = &self.shell.open {
            v.push(b.clone());
        }
        v
    }

    /// Whether the program in this pane speaks OSC 133.
    pub fn has_shell_integration(&self) -> bool {
        self.shell.seen
    }

    /// Plain-text output of a block (`None`: unknown id or scrolled away).
    pub fn block_output(&self, id: u64) -> Option<String> {
        let b = self.shell.blocks.iter().find(|b| b.id == id).or(self
            .shell
            .open
            .as_ref()
            .filter(|b| b.id == id))?;
        let end = b.output_end.unwrap_or_else(|| self.cursor_abs_line());
        let start = b.output_start.max(self.first_abs_line());
        if end < start {
            return Some(String::new());
        }
        Some(self.text_abs(start, end))
    }

    /// A command block by id (finished or open), without cloning the list.
    pub fn block(&self, id: u64) -> Option<&Block> {
        self.shell
            .open
            .as_ref()
            .filter(|b| b.id == id)
            .or_else(|| self.shell.blocks.iter().rev().find(|b| b.id == id))
    }

    /// Logical lines (soft wraps joined, trailing blanks trimmed) starting in absolute lines
    /// `start..=end`, each with its first absolute line. A line wrapping past `end` is finished
    /// (up to 64 more rows). Returns the absolute line after the last row read, so a caller can
    /// read a big scrollback in chunks and drop the lock between them.
    pub fn for_each_line_abs(&self, start: i64, end: i64, f: impl FnMut(i64, &str)) -> i64 {
        let top = self.top_abs();
        let first = self.first_abs_line().max(start);
        let next =
            snapshot::for_each_line(&self.term, (first - top) as i32, (end - top) as i32, top, f);
        next as i64 + top
    }

    /// Text of absolute lines `start..=end`, soft-wraps joined.
    pub fn text_abs(&self, start: i64, end: i64) -> String {
        let top = self.top_abs();
        snapshot::text_lines(&self.term, (start - top) as i32, (end - top) as i32)
    }

    fn on_mark(&mut self, kind: osc::MarkKind, out: &mut Vec<TermEvent>) {
        if self.term.mode().contains(TermMode::ALT_SCREEN) {
            return;
        }
        self.shell.seen = true;
        let line = self.cursor_abs_line();
        let col = self.term.grid().cursor.point.column.0;
        match kind {
            osc::MarkKind::PromptStart => {
                // An unfinished block (no D) is closed without an exit code.
                if let Some(mut b) = self.shell.open.take() {
                    if b.output_end.is_none() && b.output_start >= 0 {
                        b.output_end = Some((line - 1).max(b.output_start));
                    }
                    self.push_block(b);
                }
                let id = self.shell.next_id;
                self.shell.next_id += 1;
                self.shell.open = Some(Block {
                    id,
                    prompt_line: line,
                    cmd_line: line,
                    output_start: -1,
                    output_end: None,
                    exit_code: None,
                    command: None,
                    space_prefixed: false,
                });
                self.shell.cmd_at = None;
            }
            osc::MarkKind::CommandStart => {
                if let Some(b) = self.shell.open.as_mut() {
                    b.cmd_line = line;
                }
                self.shell.cmd_at = Some((line, col));
            }
            osc::MarkKind::OutputStart => {
                if self.shell.open.is_none() {
                    self.on_mark(osc::MarkKind::PromptStart, out);
                }
                let command = self.shell.cmd_at.map(|(l, c)| {
                    let top = self.top_abs();
                    // A command line spans a few rows at most; cap it so a missing or late C
                    // never turns into a scan of the whole output.
                    let last = line.clamp(l, l + MAX_COMMAND_LINES - 1);
                    let mut t =
                        snapshot::text_lines(&self.term, (l - top) as i32, (last - top) as i32);
                    // Drop the prompt part on the first line.
                    let skip: usize = t.char_indices().nth(c).map(|(i, _)| i).unwrap_or(t.len());
                    t.replace_range(..skip, "");
                    (t.starts_with([' ', '\t']), t.trim().to_owned())
                });
                if let Some(b) = self.shell.open.as_mut() {
                    b.output_start = if col == 0 { line } else { line + 1 };
                    b.space_prefixed = command.as_ref().is_some_and(|c| c.0);
                    b.command = command.map(|c| c.1).filter(|c| !c.is_empty());
                    out.push(TermEvent::CommandStart { block: b.id });
                }
            }
            osc::MarkKind::CommandEnd(code) => {
                if let Some(mut b) = self.shell.open.take() {
                    if b.output_start < 0 {
                        // D without C (empty command line): not a real block.
                        return;
                    }
                    let end = if col == 0 { line - 1 } else { line };
                    b.output_end = Some(end.max(b.output_start - 1));
                    b.exit_code = code;
                    out.push(TermEvent::CommandEnd {
                        block: b.id,
                        exit_code: code,
                    });
                    self.push_block(b);
                }
            }
        }
    }

    fn push_block(&mut self, b: Block) {
        if self.shell.blocks.len() >= MAX_BLOCKS {
            self.shell.blocks.pop_front();
        }
        self.shell.blocks.push_back(b);
    }

    // ---- selection ----------------------------------------------------------------------

    fn point(&self, row: usize, col: usize) -> Point {
        let grid = self.term.grid();
        let col = col.min(grid.columns().saturating_sub(1));
        let row = row.min(grid.screen_lines().saturating_sub(1));
        Point::new(Line(row as i32 - grid.display_offset() as i32), Column(col))
    }

    /// Begin a selection at viewport (row, col). `right_half`: the pointer is on the right half
    /// of the cell.
    pub fn selection_start(
        &mut self,
        kind: SelectionKind,
        row: usize,
        col: usize,
        right_half: bool,
    ) {
        let ty = match kind {
            SelectionKind::Simple => SelectionType::Simple,
            SelectionKind::Semantic => SelectionType::Semantic,
            SelectionKind::Lines => SelectionType::Lines,
            SelectionKind::Block => SelectionType::Block,
        };
        let p = self.point(row, col);
        self.term.selection = Some(Selection::new(
            ty,
            p,
            if right_half { Side::Right } else { Side::Left },
        ));
    }

    pub fn selection_update(&mut self, row: usize, col: usize, right_half: bool) {
        let p = self.point(row, col);
        if let Some(sel) = self.term.selection.as_mut() {
            sel.update(p, if right_half { Side::Right } else { Side::Left });
        }
    }

    pub fn selection_clear(&mut self) {
        self.term.selection = None;
    }

    /// Select everything (history + screen).
    pub fn select_all(&mut self) {
        let top = self.term.topmost_line();
        let bottom = self.term.bottommost_line();
        let mut sel = Selection::new(
            SelectionType::Simple,
            Point::new(top, Column(0)),
            Side::Left,
        );
        sel.update(Point::new(bottom, self.term.last_column()), Side::Right);
        self.term.selection = Some(sel);
    }

    pub fn selection_text(&self) -> Option<String> {
        self.term.selection_to_string().filter(|s| !s.is_empty())
    }

    /// Absolute lines covered by the selection (for "selection with file:line context").
    pub fn selection_abs_lines(&self) -> Option<(i64, i64)> {
        let range = self.term.selection.as_ref()?.to_range(&self.term)?;
        let top = self.top_abs();
        Some((
            top + i64::from(range.start.line.0),
            top + i64::from(range.end.line.0),
        ))
    }

    /// Current selection in viewport coordinates, for drawing.
    pub fn selection_rect(&self) -> Option<SelectionRect> {
        let range = self.term.selection.as_ref()?.to_range(&self.term)?;
        let off = self.term.grid().display_offset() as i32;
        Some(SelectionRect {
            start: (range.start.line.0 + off, range.start.column.0),
            end: (range.end.line.0 + off, range.end.column.0),
            block: range.is_block,
        })
    }

    // ---- text and snapshot --------------------------------------------------------------

    /// Plain text. `scrollback`: include history. `lines`: keep only the last N lines.
    /// Trailing blank lines are dropped; soft-wrapped lines are joined.
    pub fn text(&self, scrollback: bool, lines: Option<usize>) -> String {
        snapshot::text(&self.term, scrollback, lines)
    }

    /// The last `n` non-empty-trailing rows of the screen as text (used by the status
    /// heuristics). Reuses `out`'s allocations.
    pub fn screen_tail(&self, n: usize, out: &mut Vec<String>) {
        snapshot::screen_tail(&self.term, n, out);
    }

    /// Bytes that rebuild scrollback, screen, cursor, pen, title and modes when fed to a fresh
    /// `Terminal::new(cols, rows, scrollback)` of the same size. Needs `&mut` only to peek at
    /// the primary screen while the alternate screen is active; visible state is unchanged.
    pub fn snapshot(&mut self) -> Vec<u8> {
        let sync = self.in_sync_update();
        // Images: transmitted first, placements re-created at their lines, virtual ones last.
        let top = self.top_abs();
        let mut prelude = Vec::new();
        let mut trailer = Vec::new();
        let (primary, alt): (Vec<i32>, Vec<i32>) = if self.gfx.is_empty() {
            (Vec::new(), Vec::new())
        } else {
            self.gfx.snapshot_images(&mut prelude);
            self.gfx.snapshot_virtual(&mut trailer);
            (
                self.gfx
                    .placement_lines(false)
                    .into_iter()
                    .filter_map(|l| i32::try_from(l - top).ok())
                    .collect(),
                self.gfx
                    .placement_lines(true)
                    .into_iter()
                    .filter_map(|l| i32::try_from(l).ok())
                    .collect(),
            )
        };
        let gfx = &self.gfx;
        let at_line = move |line: i32, alt: bool, out: &mut Vec<u8>| {
            let l = if alt {
                i64::from(line)
            } else {
                top + i64::from(line)
            };
            gfx.snapshot_placements_at(l, alt, out);
        };
        let hooks = snapshot::GfxHooks {
            prelude: &prelude,
            primary_lines: &primary,
            alt_lines: &alt,
            at_line: &at_line,
            trailer: &trailer,
        };
        snapshot::snapshot_with_mode(
            &mut self.term,
            &self.title,
            self.extra.modify_other_keys,
            sync,
            &self.mode_state,
            &hooks,
        )
    }
}

#[cfg(test)]
mod fast_tests;
#[cfg(test)]
mod term_tests;
#[cfg(test)]
mod tests;
