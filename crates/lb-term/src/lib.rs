//! lb-term: one terminal emulator for the Ladybird server and GUI (see docs/ARCHITECTURE.md).
//!
//! [`Terminal`] wraps `alacritty_terminal` and adds what a multiplexer needs on top of it:
//! - events for title, cwd (OSC 7), notifications (OSC 9 / 777), clipboard writes (OSC 52), bell,
//!   shell-integration command blocks (OSC 133) and what a program says of itself (OSC 7501 and Ladybird's
//!   own OSC 7711);
//! - [`Terminal::snapshot`]: bytes that rebuild the same screen and scrollback in a fresh terminal;
//! - plain-text capture;
//! - cheap read access for the GUI renderer (rows of cells, cursor, damage, selection, modes,
//!   regex search), plus direct access to the alacritty `Term` via [`Terminal::term`];
//! - input encoders (keys incl. the kitty protocol, mouse, paste, focus) in [`input`];
//! - link detection in [`links`];
//! - [`status::StatusTracker`]: working / waiting / done heuristics and agent detection;
//! - [`question`]: is there a question on the screen, and its choices.
//!
//! Only the server should send [`TermEvent::Reply`] bytes back to the PTY. A GUI-side mirror
//! terminal calls `set_replies(false)` (or ignores them), or the program sees every answer twice.

pub mod bidi;
mod carry;
mod charset;
mod cold;
mod compact;
pub mod compose;
mod counting;
mod emoji;
mod exact;
mod fast;
mod grapheme;
pub mod graphics;
pub mod input;
pub mod links;
mod margins;
mod modestate;
mod needles;
mod older;
mod osc;
pub mod palette;
pub mod process;
pub mod question;
mod rect;
mod reflow;
pub mod report;
pub mod search;
mod snapshot;
pub mod status;
mod viewmap;
mod vt;
mod xterm;

#[doc(hidden)]
pub use xterm::{cut_by_sync, fork_semantics};

use std::sync::{Arc, Mutex};
use std::time::Instant;

pub use alacritty_terminal;
use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::{Config, Term, TermDamage};
use alacritty_terminal::vte::ansi::{self, CursorShape as VteCursorShape, NamedColor, Rgb};
use lb_proto::model::StatusState;
use serde::{Deserialize, Serialize};
use vt::Processor;

pub use alacritty_terminal::term::TermMode;
pub use alacritty_terminal::term::cell::Flags as CellFlags;
pub use carry::Carry;
pub use exact::SnapshotReader;
#[doc(hidden)]
pub use exact::row_eq as same_cells;
pub use older::{Held, Place, Same};
pub use osc::{clean_text, shell_join, shell_split};
pub use viewmap::ViewRow;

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
    /// OSC 7501: the program reports what it, or a part of it, is doing.
    Report(report::Report),
    /// OSC 7501 `state=clear`: a record of these is gone, with all below it. Empty = all of them; a full reset of
    /// the terminal (RIS) does that too.
    ReportCleared(String),
    /// OSC 7711 `resume=`; empty = cleared.
    Resume(Vec<String>),
    /// OSC 7711 `label=`; empty = cleared.
    Label(String),
    /// OSC 133 A: a shell shows its prompt.
    Prompt,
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
    /// Wall clock (Unix ms) when the command started (133;C), as seen by this terminal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_ms: Option<u64>,
    /// Wall clock (Unix ms) when it finished (133;D).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_ms: Option<u64>,
}

impl Block {
    /// The command is running: it has output (133;C) but no end (133;D) yet.
    pub fn running(&self) -> bool {
        self.output_start >= 0 && self.output_end.is_none()
    }

    /// Run time in ms: finished blocks from start to end, running ones up to `now_ms`.
    pub fn duration_ms(&self, now_ms: u64) -> Option<u64> {
        let s = self.started_ms?;
        let e = match self.ended_ms {
            Some(e) => e,
            None if self.running() => now_ms,
            None => return None,
        };
        Some(e.saturating_sub(s))
    }

    fn move_by(&mut self, by: i64) {
        self.prompt_line += by;
        self.cmd_line += by;
        if self.output_start >= 0 {
            self.output_start += by;
        }
        self.output_end = self.output_end.map(|e| e + by);
    }
}

/// Wall clock in Unix ms (block timing).
pub fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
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

/// A line offset as a grid line number (out-of-range values clamp; readers clamp to what is
/// stored).
fn grid_line(l: i64) -> i32 {
    l.clamp(i64::from(i32::MIN / 2), i64::from(i32::MAX / 2)) as i32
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
    /// SGR-pixel mouse reports (DECSET 1016): SGR format with pixel coordinates; see
    /// [`input::encode_mouse_px`].
    pub sgr_pixels: bool,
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
            sgr_pixels: false,
            line_wrap: m.contains(TermMode::LINE_WRAP),
            kitty_flags: kitty,
            modify_other_keys,
        }
    }
}

/// Colours used to answer OSC 10/11/12/4 queries (`ESC]11;?`), so programs pick the right theme.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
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
    /// View-only folds (GUI): the viewport row map, see viewmap.rs.
    view: viewmap::ViewState,
    /// Compressed scrollback rows, older than the grid's (cold.rs, compact.rs).
    cold: cold::Cold,
    /// Compress old rows when idle ([`Terminal::compact_step`]).
    compress: bool,
    slack: compact::Slack,
    /// The width changed while the first line was the oldest here: if it began further up, where
    /// this terminal has nothing, it is wrapped in another way than in a terminal with all of it.
    rewrapped: bool,
}

/// Largest OSC 52 clipboard write accepted (decoded bytes); bigger ones are dropped.
pub const MAX_CLIPBOARD_WRITE: usize = 1 << 20;

impl Terminal {
    /// New terminal of `cols` x `rows` with up to `scrollback_lines` of history.
    ///
    /// ```
    /// let mut t = lb_term::Terminal::new(20, 3, 100);
    /// t.feed(b"one\r\ntwo\r\nthree\r\nfour");
    /// assert_eq!(t.text(false, None), "two\nthree\nfour"); // the screen
    /// assert_eq!(t.text(true, None), "one\ntwo\nthree\nfour"); // with scrollback
    /// assert_eq!(t.text(true, Some(1)), "four");
    /// ```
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
            view: viewmap::ViewState::default(),
            cold: cold::Cold::default(),
            compress: true,
            slack: compact::Slack::new(size.rows),
            rewrapped: false,
        }
    }

    /// Throw away all state (keeps size and settings). Used before feeding a resync snapshot.
    pub fn reset(&mut self) {
        let mut t = Terminal::new(self.cols(), self.rows(), self.scrollback);
        t.compress = self.compress;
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
    ///
    /// ```
    /// use lb_term::{TermEvent, Terminal};
    /// let mut t = Terminal::new(80, 24, 0);
    /// assert!(t.feed(b"plain output").is_empty());
    /// let ev = t.feed(b"\x1b]2;build\x07\x07");
    /// assert_eq!(ev, vec![TermEvent::Title("build".into()), TermEvent::Bell]);
    /// ```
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
        let mut said = std::mem::take(&mut self.scanner.said);
        if marks.is_empty() && said.is_empty() {
            self.advance(bytes);
        } else {
            // Split the parse at OSC 133 markers so each sees the cursor where it was printed, and at OSC 7501:
            // what a program says counts after the start of its command, and until a reset.
            let mut start = 0;
            let mut up_to = |t: &mut Self, offset: usize| {
                let end = offset.min(bytes.len());
                if end > start {
                    t.advance(&bytes[start..end]);
                    start = end;
                }
            };
            let mut reports = said.drain(..).peekable();
            for &mark in &marks {
                while let Some((at, what)) = reports.next_if(|(at, _)| *at <= mark.offset) {
                    up_to(self, at);
                    self.on_said(what, out);
                }
                up_to(self, mark.offset);
                self.on_reset(out);
                self.on_mark(mark.kind, out);
            }
            for (at, what) in reports {
                up_to(self, at);
                self.on_said(what, out);
            }
            up_to(self, bytes.len());
        }
        self.marks = marks;
        // Its memory is used again. Most programs never say anything.
        self.scanner.said = said;
        self.after_graphics();
        if std::mem::take(&mut self.extra.mok_report) && self.replies {
            out.push(TermEvent::Reply(
                format!("\x1b[>4;{}m", self.extra.modify_other_keys).into_bytes(),
            ));
        }
        self.drain_events(out);
    }

    /// A program said something with OSC 7501.
    fn on_said(&mut self, said: report::Said, out: &mut Vec<TermEvent>) {
        self.on_reset(out);
        match said {
            report::Said::Report(r) => out.push(TermEvent::Report(r)),
            report::Said::Clear(id) => out.push(TermEvent::ReportCleared(id)),
            report::Said::Question if self.replies => {
                out.push(TermEvent::Reply(report::ANSWER.to_vec()));
            }
            report::Said::Question => {}
        }
    }

    /// A full reset takes away what programs said of themselves.
    #[inline]
    fn on_reset(&mut self, out: &mut Vec<TermEvent>) {
        if std::mem::take(&mut self.extra.was_reset) {
            out.push(TermEvent::ReportCleared(String::new()));
        }
    }

    /// Graphics pruning after a parse. Free when no image was ever sent.
    #[inline]
    fn after_graphics(&mut self) {
        if !self.gfx.is_empty() {
            self.gfx.drain_mail();
        }
        if !self.gfx.placements().is_empty() {
            let alt = self.term.mode().contains(TermMode::ALT_SCREEN);
            self.gfx.prune(self.first_stored_line(), alt);
        }
    }

    /// Images and placements (kitty graphics, sixel, iTerm2).
    pub fn graphics(&self) -> &graphics::Graphics {
        &self.gfx
    }

    /// Advance image animations to `now_ms` (the caller's monotonic clock, in ms). With
    /// `visible_only`, only images shown in the viewport (placements and unicode placeholders)
    /// move; hidden ones resume from where they were when shown again. Returns when the next
    /// frame is due, or `None` when nothing animates (no wakeup needed). Free without
    /// animated images.
    pub fn animate(&mut self, now_ms: u64, visible_only: bool) -> Option<u64> {
        if !self.gfx.is_empty() {
            self.gfx.drain_mail();
        }
        if !self.gfx.any_animating() {
            return None;
        }
        if !visible_only {
            return self.gfx.animate(None, now_ms);
        }
        let mut ids: Vec<u32> = self.visible_images().iter().map(|v| v.image.id).collect();
        let virt_anim = self
            .gfx
            .placements()
            .iter()
            .any(|p| p.virtual_ && self.gfx.image(p.image_id).is_some_and(|i| i.animating()));
        if virt_anim {
            for r in 0..self.rows() as usize {
                ids.extend(self.placeholder_cells(r).iter().map(|c| c.image_id));
            }
        }
        ids.sort_unstable();
        ids.dedup();
        self.gfx.animate(Some(&ids), now_ms)
    }

    /// Hold every animation where it is (window unfocused, animations off): they resume from
    /// the frame shown, without catching up, on the next [`animate`](Self::animate).
    pub fn pause_animations(&mut self) {
        if self.gfx.any_animating() {
            self.gfx.animate(Some(&[]), 0);
        }
    }

    /// Use another image budget than the process-wide one (tests, embedders).
    pub fn set_graphics_budget(&mut self, b: graphics::Budget) {
        self.gfx.set_budget(b);
    }

    /// Image placements visible in the viewport, lowest z first.
    pub fn visible_images(&self) -> Vec<graphics::VisiblePlacement<'_>> {
        if self.view.rows.is_some() {
            // Folded view (GUI): rows no longer map 1:1 to lines; images wait for the unfold.
            return Vec::new();
        }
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
        h.begin();
        self.parser.advance(&mut h, bytes);
        h.end();
        self.after_parse();
    }

    /// History bookkeeping after a parse.
    #[inline]
    fn after_parse(&mut self) {
        if std::mem::take(&mut self.extra.history_cleared) {
            self.extra.clears += 1;
            self.cold.clear();
            self.slack.changed();
            self.rewrapped = false;
            self.drop_cleared_blocks();
        }
        self.trim_frozen();
    }

    /// Differential-test reference: parse with *upstream* vte (`parser`) instead of the fork,
    /// through the same handler (so the xterm fixes in `xterm.rs` apply), with no OSC
    /// pre-scan and no bulk-print fast path. Equal to [`feed_into`](Self::feed_into) for every
    /// input where [`fork_semantics`] is false and no DCS/APC/OSC 1337 graphics or OSC 133
    /// marks are involved.
    #[doc(hidden)]
    pub fn feed_upstream(
        &mut self,
        parser: &mut alacritty_terminal::vte::ansi::Processor,
        bytes: &[u8],
        out: &mut Vec<TermEvent>,
    ) {
        let mut h = counting::Counting {
            term: &mut self.term,
            extra: &mut self.extra,
            mode: &mut self.mode_state,
            gfx: &mut self.gfx,
        };
        h.begin();
        parser.advance(&mut h, bytes);
        h.end();
        self.after_parse();
        self.drain_events(out);
    }

    /// Forget finished command blocks whose lines are gone (cleared scrollback).
    fn drop_cleared_blocks(&mut self) {
        let first = self.first_stored_line();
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
        self.on_reset(out);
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
        h.begin();
        self.parser.stop_sync(&mut h);
        h.end();
        self.after_parse();
        self.after_graphics();
        self.drain_events(&mut out);
        out
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        let size = Size {
            cols: usize::from(cols.max(2)),
            rows: usize::from(rows.max(1)),
        };
        let (old_cols, old_rows) = (self.term.columns(), self.term.screen_lines());
        if (size.cols, size.rows) != (old_cols, old_rows) {
            // Rows that reflow or move onto the screen must be in the grid.
            if size.cols != old_cols {
                self.thaw(usize::MAX);
            } else if size.rows > old_rows {
                self.thaw_to(size.rows - old_rows);
            }
            if size.rows < old_rows && self.extra.limit > 0 {
                // A shorter screen pushes the rows above the cursor into the history.
                let (hist, cur) = compact::on_primary(&mut self.term, |t| {
                    let g = t.grid();
                    (g.history_size(), g.cursor.point.line.0.max(0) as usize)
                });
                let pushed = (cur + 1).saturating_sub(size.rows);
                self.extra.evicted += (hist + pushed).saturating_sub(self.extra.limit) as u64;
            }
            let cursor = (size.cols != old_cols)
                .then(|| compact::on_primary(&mut self.term, |t| reflow::mark(t.grid_mut())));
            self.term.resize(size);
            if let Some(mark) = cursor {
                compact::on_primary(&mut self.term, |t| reflow::unmark(t.grid_mut(), mark));
                compact::mark_written(&mut self.term);
                self.rewrapped = true;
            }
            // Also while the alternate screen is up: its history changed all the same.
            self.extra.main_history =
                compact::on_primary(&mut self.term, |t| t.grid().history_size());
            self.trim_frozen();
            self.slack.resized();
        }
        self.mode_state.resize(size.cols, size.rows);
        self.tell_tab_stops(old_cols);
        if let Some(kept) = &mut self.mode_state.xt.alt_kept {
            kept.resize(false, size.rows, size.cols);
            kept.truncate();
            compact::mark(kept);
        }
        self.view.clear();
    }

    /// Give alacritty the tab stops of the columns from `from` on, where it has just put defaults.
    fn tell_tab_stops(&mut self, from: usize) {
        use alacritty_terminal::index::Column;
        use alacritty_terminal::vte::ansi::{Handler, TabulationClearMode};
        let tabs = &self.mode_state.tabs;
        if (from..tabs.len()).all(|i| tabs[i] == i.is_multiple_of(8)) {
            return;
        }
        let at = self.term.grid().cursor.point.column;
        for (i, stop) in tabs.iter().enumerate().skip(from) {
            self.term.grid_mut().cursor.point.column = Column(i);
            if *stop {
                self.term.set_horizontal_tabstop();
            } else {
                self.term.clear_tabs(TabulationClearMode::Current);
            }
        }
        self.term.grid_mut().cursor.point.column = at;
    }

    pub fn cols(&self) -> u16 {
        self.term.columns() as u16
    }

    pub fn rows(&self) -> u16 {
        self.term.screen_lines() as u16
    }

    /// Lines of scrollback currently stored (none on the alternate screen).
    pub fn history_size(&self) -> usize {
        self.term.history_size() + self.frozen_above()
    }

    /// Frozen lines above the active grid.
    #[inline]
    fn frozen_above(&self) -> usize {
        if self.term.mode().contains(TermMode::ALT_SCREEN) {
            0
        } else {
            self.cold.len()
        }
    }

    pub fn scrollback_limit(&self) -> usize {
        self.scrollback
    }

    /// Last title set by the program (empty when none or reset).
    pub fn title(&self) -> &str {
        &self.title
    }

    /// A shell with OSC 133 has begun to draw its prompt, and no command runs since then.
    pub fn at_prompt(&self) -> bool {
        self.shell.open.as_ref().is_some_and(|b| b.output_start < 0)
    }

    /// A shell with OSC 133 has drawn its prompt and waits for a command line.
    pub fn at_command_line(&self) -> bool {
        self.shell.cmd_at.is_some() && self.at_prompt()
    }

    /// The same, and the cursor is still where the command line begins: nothing stands on it. Not true for a
    /// shell that says where it begins before it has drawn its prompt (fish).
    pub fn command_line_is_empty(&self) -> bool {
        let cursor = (
            self.cursor_abs_line(),
            self.term.grid().cursor.point.column.0,
        );
        self.at_command_line() && self.shell.cmd_at == Some(cursor)
    }

    pub fn modes(&self) -> Modes {
        Modes {
            sgr_pixels: self.mode_state.xt.sgr_pixels,
            ..Modes::from_mode(*self.term.mode(), self.extra.modify_other_keys)
        }
    }

    /// Bidi state set by the application: BDSM, SCP, DECSET 2500/2501 ([`bidi`]).
    pub fn bidi_mode(&self) -> bidi::BidiMode {
        self.mode_state.xt.bidi
    }

    /// Display order of viewport row `row` under the application's bidi modes, or `None` when
    /// it displays in logical order (explicit mode, or no right-to-left text; see [`bidi`]).
    pub fn row_layout(&self, row: usize) -> Option<bidi::RowLayout> {
        bidi::layout_row(self.row_cells(row), &self.mode_state.xt.bidi)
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
        if let Some(v) = &self.view.rows {
            // Folded view: fold rows and lines past the end read as empty.
            return match v.get(row) {
                Some(r) if r.hidden == 0 => match self.abs_to_grid_line(r.abs) {
                    Some(l) => &grid[Line(l)][..],
                    None => &[],
                },
                _ => &[],
            };
        }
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
        let row = match &self.view.rows {
            Some(v) => {
                let abs = self.cursor_abs_line();
                v.iter().position(|r| r.hidden == 0 && r.abs == abs)
            }
            None if row >= 0 && (row as usize) < grid.screen_lines() => Some(row as usize),
            None => None,
        };
        Cursor {
            col,
            row,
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
        let full = std::mem::take(&mut self.view.full_damage);
        let mapped = self.view.rows.is_some();
        match self.term.damage() {
            TermDamage::Full => Damage::Full,
            _ if full => Damage::Full,
            TermDamage::Partial(mut it) if mapped => {
                // A damaged line may sit on any row of a folded view.
                if it.next().is_some() {
                    Damage::Full
                } else {
                    Damage::Partial(DamageIter(it))
                }
            }
            TermDamage::Partial(it) => Damage::Partial(DamageIter(it)),
        }
    }

    pub fn reset_damage(&mut self) {
        self.view.full_damage = false;
        self.term.reset_damage();
    }

    // ---- scrolling ----------------------------------------------------------------------

    /// Lines scrolled up into history (0 = at the bottom).
    pub fn display_offset(&self) -> usize {
        self.term.grid().display_offset()
    }

    /// Scroll the view: positive = up (towards history).
    pub fn scroll(&mut self, lines: i32) {
        let want = self.display_offset() as i64 + i64::from(lines);
        self.set_display_offset(want);
    }

    pub fn scroll_page(&mut self, up: bool) {
        let page = i32::from(self.rows());
        self.scroll(if up { page } else { -page });
    }

    pub fn scroll_to_bottom(&mut self) {
        self.set_display_offset(0);
    }

    pub fn scroll_to_top(&mut self) {
        self.set_display_offset(i64::MAX);
    }

    /// Scroll so the absolute line is at the top of the viewport (block.prev / block.next).
    pub fn scroll_to_abs_line(&mut self, abs: i64) {
        let top = self.top_abs(); // abs line of screen row 0
        self.set_display_offset((top - abs).max(0));
    }

    /// Total scroll position, clamped to the history. Frozen rows it reaches are thawed.
    fn set_display_offset(&mut self, want: i64) {
        let want = want.clamp(0, self.history_size() as i64);
        if want > self.term.grid().history_size() as i64 {
            self.thaw_to(want as usize);
        }
        let cur = self.term.grid().display_offset() as i64;
        self.term.scroll_display(Scroll::Delta((want - cur) as i32));
    }

    /// Cells of any stored absolute line: lines in the grid are borrowed, compressed ones
    /// decoded. `None` when the line is not stored. For many compressed lines,
    /// [`cold_lines`](Self::cold_lines) decodes a range in one pass.
    pub fn line_cells(&self, abs: i64) -> Option<std::borrow::Cow<'_, [Cell]>> {
        if let Some(l) = self.abs_to_grid_line(abs) {
            return Some(std::borrow::Cow::Borrowed(&self.term.grid()[Line(l)][..]));
        }
        let mut v = self.cold_lines(abs, abs + 1);
        v.pop().map(std::borrow::Cow::Owned)
    }

    /// Decoded compressed lines `from..to` (absolute, exclusive, clamped to the compressed
    /// range), one Vec of `cols` cells per line.
    pub fn cold_lines(&self, from: i64, to: i64) -> Vec<Vec<Cell>> {
        if self.frozen_above() == 0 {
            return Vec::new();
        }
        let first = self.first_abs_line();
        let from = (from - first).max(0) as usize;
        let to = (to - first).clamp(0, self.cold.len() as i64) as usize;
        if from >= to {
            return Vec::new();
        }
        self.cold.decode(from..to, self.term.columns())
    }

    /// Oldest absolute line in alacritty's grid (lines before it are compressed).
    pub fn hot_first_line(&self) -> i64 {
        self.top_abs() - self.term.grid().history_size() as i64
    }

    /// How often the scrollback was cleared (ED 3, RIS, [`clear_history`](Self::clear_history)).
    pub fn times_cleared(&self) -> u64 {
        self.extra.clears
    }

    /// Clear the screen and scrollback (like ⌘K).
    pub fn clear_history(&mut self) {
        // ESC[2J pushes the screen into the scrollback, so clear the scrollback after it.
        self.advance(b"\x1b[H\x1b[2J\x1b[3J");
        self.shell.blocks.clear();
        self.view.clear();
    }

    // ---- absolute lines and blocks ------------------------------------------------------

    /// Absolute line of viewport row `row`.
    pub fn viewport_to_abs(&self, row: usize) -> i64 {
        if let Some(r) = self.view.rows.as_ref().and_then(|v| v.get(row)) {
            return r.abs;
        }
        self.top_abs() + row as i64 - self.display_offset() as i64
    }

    /// Viewport row of an absolute line, if visible.
    pub fn abs_line_to_viewport(&self, abs: i64) -> Option<usize> {
        if let Some(v) = &self.view.rows {
            return self.view_row_of(v, abs);
        }
        let row = abs - self.top_abs() + self.display_offset() as i64;
        (row >= 0 && row < i64::from(self.rows())).then_some(row as usize)
    }

    /// Absolute line of the cursor.
    pub fn cursor_abs_line(&self) -> i64 {
        self.top_abs() + i64::from(self.term.grid().cursor.point.line.0)
    }

    /// Oldest absolute line of the active screen still stored (on the alternate screen, which
    /// has no scrollback, its first row).
    pub fn first_abs_line(&self) -> i64 {
        self.top_abs() - self.history_size() as i64
    }

    /// Oldest absolute line of the primary screen still stored, whichever screen is active.
    pub fn first_stored_line(&self) -> i64 {
        self.extra.evicted as i64 - self.cold.len() as i64
    }

    /// Lines of scrollback stored for the primary screen, whichever screen is active.
    pub fn primary_history(&self) -> usize {
        (self.top_abs() - self.first_stored_line()) as usize
    }

    /// Command blocks, oldest first (OSC 133). Includes the open block, if any.
    ///
    /// ```
    /// let mut t = lb_term::Terminal::new(40, 10, 100);
    /// t.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07false\r\n\x1b]133;C\x07\x1b]133;D;1\x07");
    /// let b = t.blocks();
    /// assert_eq!(b.len(), 1);
    /// assert_eq!(b[0].exit_code, Some(1));
    /// ```
    pub fn blocks(&self) -> Vec<Block> {
        let first = self.first_stored_line();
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

    /// Like [`blocks`](Self::blocks) without cloning: finished blocks oldest first, then the
    /// open one (per-frame use in the GUI).
    pub fn blocks_iter(&self) -> impl DoubleEndedIterator<Item = &Block> + '_ {
        let first = self.first_stored_line();
        self.shell
            .blocks
            .iter()
            .filter(move |b| b.output_end.unwrap_or(i64::MAX) >= first)
            .chain(self.shell.open.iter())
    }

    /// Adopt blocks another terminal saw (the server's, when a client starts from a snapshot, which
    /// carries no OSC 133 marks). `delta` moves their lines into this terminal's line space. Blocks
    /// that begin where one seen here does are left out, and so are those that begin below the
    /// screen: this terminal has yet to see them. The source's open block becomes the open one when
    /// it is the newest, so its 133;D lands. Returns how many were taken.
    pub fn import_blocks(&mut self, blocks: &[Block], delta: i64) -> usize {
        let first = self.first_stored_line();
        let bottom = self.top_abs() + self.term.screen_lines() as i64;
        let below = self
            .shell
            .open
            .as_ref()
            .map_or(bottom, |b| b.prompt_line.min(bottom));
        let here: std::collections::HashSet<i64> =
            self.shell.blocks.iter().map(|b| b.prompt_line).collect();
        let mut take: Vec<Block> = Vec::new();
        for b in blocks {
            let mut b = b.clone();
            b.move_by(delta);
            let gone = b.output_end.is_some_and(|e| e < first);
            if !gone && b.prompt_line < below && !here.contains(&b.prompt_line) {
                take.push(b);
            }
        }
        take.sort_by_key(|b| b.prompt_line);
        let last = here.iter().max();
        let open = take.pop_if(|b| {
            b.output_end.is_none()
                && self.shell.open.is_none()
                && last.is_none_or(|l| *l < b.prompt_line)
        });
        // Unfinished in the source and not the last one: dropped (no end line to draw).
        take.retain(|b| b.output_end.is_some());
        let room = MAX_BLOCKS.saturating_sub(self.shell.blocks.len());
        take.drain(..take.len().saturating_sub(room));
        for b in take.iter_mut() {
            b.id = self.shell.next_id;
            self.shell.next_id += 1;
        }
        let n = take.len() + usize::from(open.is_some());
        let mut take = take.into_iter().peekable();
        for b in std::mem::take(&mut self.shell.blocks) {
            while let Some(t) = take.next_if(|t| t.prompt_line < b.prompt_line) {
                self.shell.blocks.push_back(t);
            }
            self.shell.blocks.push_back(b);
        }
        self.shell.blocks.extend(take);
        if let Some(mut b) = open {
            b.id = self.shell.next_id;
            self.shell.next_id += 1;
            self.shell.open = Some(b);
        }
        if n > 0 {
            self.shell.seen = true;
        }
        n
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
        let next = snapshot::for_each_line(
            &mut self.rows_view(),
            grid_line(start.saturating_sub(top)),
            grid_line(end.saturating_sub(top)),
            top,
            f,
        );
        i64::from(next) + top
    }

    /// Text of absolute lines `start..=end`, soft-wraps joined.
    pub fn text_abs(&self, start: i64, end: i64) -> String {
        let top = self.top_abs();
        snapshot::text_lines(
            &mut self.rows_view(),
            grid_line(start.saturating_sub(top)),
            grid_line(end.saturating_sub(top)),
        )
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
                    started_ms: None,
                    ended_ms: None,
                });
                self.shell.cmd_at = None;
                out.push(TermEvent::Prompt);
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
                    // A command line spans a few rows at most; cap it so a missing or late C
                    // never turns into a scan of the whole output.
                    let last = line.clamp(l, l + MAX_COMMAND_LINES - 1);
                    let mut t = self.text_abs(l, last);
                    // Drop the prompt part on the first line.
                    let skip: usize = t.char_indices().nth(c).map(|(i, _)| i).unwrap_or(t.len());
                    t.replace_range(..skip, "");
                    (t.starts_with([' ', '\t']), t.trim().to_owned())
                });
                if let Some(b) = self.shell.open.as_mut() {
                    b.output_start = if col == 0 { line } else { line + 1 };
                    b.space_prefixed = command.as_ref().is_some_and(|c| c.0);
                    b.command = command.map(|c| c.1).filter(|c| !c.is_empty());
                    b.started_ms = Some(unix_ms());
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
                    b.ended_ms = Some(unix_ms());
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

    /// The grid point under a viewport cell.
    fn point(&mut self, row: usize, col: usize) -> Point {
        let on = self.view.rows.as_ref().filter(|v| !v.is_empty());
        let on = on.map(|v| v[row.min(v.len() - 1)]);
        if let Some(r) = on.filter(|r| r.hidden > 0) {
            // A fold is drawn without the lines in it: they may still be compressed.
            self.thaw_to((self.top_abs() - r.abs).max(0) as usize);
        }
        let grid = self.term.grid();
        let col = col.min(grid.columns().saturating_sub(1));
        if let Some(r) = on {
            let hist = grid.history_size() as i64;
            let line = (r.abs - self.top_abs()).clamp(-hist, grid.screen_lines() as i64 - 1);
            return Point::new(Line(line as i32), Column(col));
        }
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
        let p = self.settle(ty, p);
        self.term.selection = Some(Selection::new(
            ty,
            p,
            if right_half { Side::Right } else { Side::Left },
        ));
    }

    pub fn selection_update(&mut self, row: usize, col: usize, right_half: bool) {
        let mut p = self.point(row, col);
        if let Some(ty) = self.term.selection.as_ref().map(|s| s.ty) {
            p = self.settle(ty, p);
        }
        if let Some(sel) = self.term.selection.as_mut() {
            sel.update(p, if right_half { Side::Right } else { Side::Left });
        }
    }

    /// A selection of type `ty` is about to have an end at `p` (a grid point on screen): thaw
    /// what it can grow to. Line selections follow soft wraps upwards; a word selection on a
    /// bracket looks for its partner in the whole scrollback. Grid lines count from the
    /// screen, so `p` stays valid.
    fn settle(&mut self, ty: SelectionType, p: Point) -> Point {
        if self.cold.is_empty() {
            return p;
        }
        match ty {
            SelectionType::Simple | SelectionType::Block => {}
            SelectionType::Lines => self.ensure_line(self.top_abs() + i64::from(p.line.0)),
            SelectionType::Semantic => self.thaw(usize::MAX),
        }
        p
    }

    pub fn selection_clear(&mut self) {
        self.term.selection = None;
    }

    /// Select whole absolute lines `a..=b` (a command block's output). Returns false when
    /// none of them are stored any more.
    pub fn select_abs_lines(&mut self, a: i64, b: i64) -> bool {
        let first = self.first_abs_line();
        let last = self.top_abs() + i64::from(self.rows()) - 1;
        let (a, b) = (a.max(first), b.min(last));
        if a > b {
            return false;
        }
        self.ensure_line(a);
        let top = self.top_abs();
        let mut sel = Selection::new(
            SelectionType::Simple,
            Point::new(Line((a - top) as i32), Column(0)),
            Side::Left,
        );
        sel.update(
            Point::new(Line((b - top) as i32), self.term.last_column()),
            Side::Right,
        );
        self.term.selection = Some(sel);
        true
    }

    /// Select everything (history + screen).
    pub fn select_all(&mut self) {
        if !self.term.mode().contains(TermMode::ALT_SCREEN) {
            self.thaw(usize::MAX);
        }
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
        let ty = self.term.selection.as_ref()?.ty;
        let r = self.selection_range()?;
        let mut text = if ty == SelectionType::Block {
            let lines: Vec<String> = (r.start.line.0..=r.end.line.0)
                .map(|l| {
                    let at = |c| Point::new(Line(l), c);
                    let t = self.bounds_text(at(r.start.column), at(r.end.column));
                    t.trim_end().to_owned()
                })
                .collect();
            lines.join("\n")
        } else {
            self.bounds_text(r.start, r.end)
        };
        if ty == SelectionType::Lines {
            text.push('\n');
        }
        (!text.is_empty()).then_some(text)
    }

    /// Text from `start` to `end`, both included. A wide char that wrapped left a blank cell in
    /// the last column; when `end` is that cell the wide char belongs to the text. alacritty then
    /// adds a character of the line above instead of the one below, at the top of the scrollback
    /// even one that is no longer stored.
    fn bounds_text(&self, start: Point, end: Point) -> String {
        let grid = self.term.grid();
        let last = self.term.last_column();
        let spacer = grid[end.line][last]
            .flags
            .contains(Flags::LEADING_WIDE_CHAR_SPACER);
        if end.column < last || !spacer || last.0 == 0 {
            return self.term.bounds_to_string(start, end);
        }
        let before = Point::new(end.line, last - 1);
        let mut text = self.term.bounds_to_string(start, before);
        if end.line.0 + 1 < grid.screen_lines() as i32 {
            let wide = &grid[end.line + 1i32][Column(0)];
            text.push(wide.c);
            text.extend(wide.zerowidth().into_iter().flatten());
        }
        text
    }

    /// The selected cells. alacritty gets a block selection wrong that starts and ends in the
    /// same column, dragged upwards from the left half to the right half: the range comes out
    /// inverted, past the last column even, and reading its text panicked.
    fn selection_range(&self) -> Option<alacritty_terminal::selection::SelectionRange> {
        let mut r = self.term.selection.as_ref()?.to_range(&self.term)?;
        if r.is_block && r.start.column > r.end.column {
            r.start.column -= 1;
            r.end.column = r.start.column;
        }
        Some(r)
    }

    /// Absolute lines covered by the selection (for "selection with file:line context").
    pub fn selection_abs_lines(&self) -> Option<(i64, i64)> {
        let range = self.selection_range()?;
        let top = self.top_abs();
        Some((
            top + i64::from(range.start.line.0),
            top + i64::from(range.end.line.0),
        ))
    }

    /// Current selection in viewport coordinates, for drawing.
    pub fn selection_rect(&self) -> Option<SelectionRect> {
        let range = self.selection_range()?;
        if let Some(v) = &self.view.rows {
            // Folded view: the display rows of the first and last selected lines.
            let top = self.top_abs();
            let (a, b) = (
                top + i64::from(range.start.line.0),
                top + i64::from(range.end.line.0),
            );
            let s = v
                .iter()
                .position(|r| r.abs + i64::from(r.hidden.max(1)) > a)?;
            let e = v.iter().rposition(|r| r.abs <= b)?;
            if e < s {
                return None;
            }
            let sc = if v[s].hidden == 0 && v[s].abs == a {
                range.start.column.0
            } else {
                0
            };
            let ec = if v[e].hidden == 0 && v[e].abs == b {
                range.end.column.0
            } else {
                usize::from(self.cols()).saturating_sub(1)
            };
            return Some(SelectionRect {
                start: (s as i32, sc),
                end: (e as i32, ec),
                block: range.is_block,
            });
        }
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
        snapshot::text(&mut self.rows_view(), scrollback, lines)
    }

    /// The last `n` non-empty-trailing rows of the screen as text (used by the status
    /// heuristics). Reuses `out`'s allocations.
    pub fn screen_tail(&self, n: usize, out: &mut Vec<String>) {
        snapshot::screen_tail(&self.term, n, out);
    }

    /// Bytes that rebuild scrollback, screen, cursor, pen, title and modes when fed to a fresh
    /// `Terminal::new(cols, rows, scrollback)` of the same size. Needs `&mut` only to peek at
    /// the primary screen while the alternate screen is active; visible state is unchanged.
    ///
    /// ```
    /// use lb_term::Terminal;
    /// let mut a = Terminal::new(20, 3, 100);
    /// a.feed(b"one\r\ntwo\r\nthree\r\n\x1b[31mfour");
    /// let mut b = Terminal::new(20, 3, 100);
    /// b.feed(&a.snapshot());
    /// assert_eq!(b.text(true, None), a.text(true, None));
    /// ```
    ///
    /// The few states output cannot rebuild are described by a private OSC in front (exact.rs),
    /// which [`feed_snapshot`](Self::feed_snapshot) applies and everything else ignores. An
    /// open synchronized update, and an escape sequence or image transfer cut short, come last,
    /// so the output that follows completes them.
    pub fn snapshot(&mut self) -> Vec<u8> {
        self.snapshot_last(usize::MAX)
    }

    /// A [`snapshot`](Self::snapshot) with the newest `lines` lines of scrollback only, for a
    /// client that would take too long for all of them. There are more when an image on the screen
    /// begins further up. The web client is told when older ones were left out.
    ///
    /// ```
    /// use lb_term::Terminal;
    /// let mut a = Terminal::new(20, 2, 100);
    /// a.feed(b"one\r\ntwo\r\nthree\r\nfour");
    /// let mut b = Terminal::new(20, 2, 100);
    /// b.feed_snapshot(&a.snapshot_last(1));
    /// assert_eq!(b.text(true, None), "two\nthree\nfour");
    /// ```
    pub fn snapshot_last(&mut self, lines: usize) -> Vec<u8> {
        self.snapshot_within(lines, usize::MAX)
    }

    /// The same with at most `pictures` bytes of images, the ones used last, for a client that does
    /// not take more at once. Where the others were, there is nothing.
    pub fn snapshot_within(&mut self, lines: usize, pictures: usize) -> Vec<u8> {
        let (first, top) = (self.snapshot_first(lines), self.top_abs());
        let lines = (top - first) as usize;
        // Images: transmitted first, placements re-created at their lines, virtual ones last.
        let mut prelude = Vec::new();
        let mut trailer = Vec::new();
        let (primary, alt): (Vec<i32>, Vec<i32>) = if self.gfx.is_empty() {
            (Vec::new(), Vec::new())
        } else {
            self.gfx.snapshot_images(first, pictures, &mut prelude);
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
        self.gfx.snapshot_modes(&mut prelude);
        self.gfx.snapshot_unfinished(&mut trailer);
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
        let o = snapshot::snapshot(
            &mut self.term,
            &self.title,
            self.extra.modify_other_keys,
            &self.mode_state,
            &hooks,
            &self.cold,
            lines,
        );
        let drawing = [
            &o.bytes[..o.images.start],
            &o.bytes[o.images.end..o.trailer],
        ];
        let (head, end) = exact::header(self, lines, &drawing, o.bytes.len(), o.unsure);
        let mut out = match head.is_empty() {
            true => o.bytes,
            false => [head, o.bytes].concat(),
        };
        out.extend_from_slice(&end);
        match self.mode_state.xt.single_shift {
            Some(alacritty_terminal::vte::ansi::CharsetIndex::G2) => {
                out.extend_from_slice(b"\x1bN")
            }
            Some(_) => out.extend_from_slice(b"\x1bO"),
            None => {}
        }
        self.unfinished(&mut out);
        out
    }
}

#[cfg(test)]
mod bidi_tests;
#[cfg(test)]
mod cold_tests;
#[cfg(test)]
mod fast_tests;
#[cfg(test)]
mod term_tests;
#[cfg(test)]
mod tests;
