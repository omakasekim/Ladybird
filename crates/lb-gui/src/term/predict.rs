//! Predictive local echo: on a slow link, what you type shows at once, in a visibly unconfirmed
//! style, until the server's own output replaces it.
//!
//! The terminal is never touched. A prediction is a few cells drawn over the pane, and it always
//! goes away: confirmed (the terminal shows the same), contradicted (it shows something else), or
//! timed out ([`Predict::deadline`]). So the screen ends up exactly as it would without this
//! module, whatever the server sends.
//!
//! There is no acknowledgement of keys in the protocol, so confirmation compares states. Every
//! typed character is an event that says where the cursor will be and which cell it fills. When
//! output arrives, the terminal is either where it was (nothing yet), where one of the events
//! leaves it (everything up to that one is confirmed), or somewhere else (all predictions go).
//!
//! Fast typing on a slow link never pauses long enough to start from a settled screen. So after a
//! surprise, or keys with unknown effect, further characters are followed without knowing where
//! they go (*floating*), and get their place once the text left of the cursor is what was typed.
//!
//! What keeps it from showing something it should not:
//!
//! - *Trust* is earned per run of typing. Enter, any control key and any surprise start a new
//!   run, whose characters stay hidden until the server has echoed one. A password prompt echoes
//!   nothing (or `*`), so nothing typed there is ever shown. Lines that read like a password
//!   prompt are left alone altogether.
//! - Full-screen programs (alternate screen) must echo several characters in a row, and three
//!   wrong guesses on screen end it until the program is left.
//! - Nothing is guessed at the last column (wrapping), for characters that combine with their
//!   neighbours, for right-to-left text, or in front of existing text unless the program has
//!   been seen to overwrite there (an autosuggestion) rather than insert.
//! - Arrow keys, completion and the like are not predicted.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use lb_term::alacritty_terminal::term::cell::Cell;
use lb_term::palette::Palette;
use lb_term::{CellFlags, Terminal};
use unicode_width::UnicodeWidthChar;

use crate::render::Inst;
use crate::render::glyphs::GlyphCache;
use crate::render::text::{CellMetrics, Style};

/// Latency from which `auto` predicts, and below which it stops again.
const ON_MS: f32 = 40.0;
const OFF_MS: f32 = 25.0;
/// An echo may take this much longer than the link without the link being to blame (a prompt
/// that redraws, a frame).
const ECHO_SLACK_MS: f32 = 100.0;
/// Output may be seen half-way (a prompt being redrawn): how long a surprise may last.
const GRACE: Duration = Duration::from_millis(50);
/// Trust runs out when nothing was typed for this long: who knows what reads the keys by now.
const STALE: Duration = Duration::from_secs(5);
const MAX_PENDING: usize = 64;
/// Longer input is a paste, not typing.
const MAX_TEXT: usize = 64;
/// Characters that must stand left of the cursor to place floating events, and how many are
/// compared at most.
const ANCHOR: usize = 3;
const ANCHOR_MAX: usize = 8;
/// Echoes in a row before predictions show, on the normal and on the alternate screen.
const TRUST_MAIN: u32 = 1;
const TRUST_ALT: u32 = 4;
const ALT_MISSES: u32 = 3;

/// Setting `predictive_echo`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Mode {
    /// On remote panes, while the link is slow.
    #[default]
    Auto,
    Always,
    Never,
}

impl Mode {
    pub fn from_setting(s: Option<&str>) -> Mode {
        match s {
            Some("always") => Mode::Always,
            Some("never") => Mode::Never,
            _ => Mode::Auto,
        }
    }
}

/// What is known about the way to the pane's server.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Link {
    /// This machine.
    #[default]
    Local,
    /// Remote; round trip in ms once measured.
    Remote(Option<f32>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pos {
    line: i64,
    col: usize,
}

/// One predicted key.
#[derive(Clone, Copy, Debug)]
struct Event {
    at: Instant,
    /// First cell it changes, and how many.
    col: usize,
    width: usize,
    /// The character written there; `None` erases.
    ch: Option<char>,
    /// Cursor column afterwards.
    after: usize,
    /// There was text at or right of the cursor; the character it covered.
    mid: Option<char>,
    /// From an earlier run, and on screen when that ended.
    shown: bool,
    /// From an earlier run at all.
    old: bool,
}

/// Predictions to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    /// Viewport row.
    pub row: usize,
    /// (column, width, character; `None`: blank)
    pub cells: Vec<(usize, usize, Option<char>)>,
    /// Predicted cursor column.
    pub cursor: usize,
}

#[derive(Debug, Default)]
pub struct Predict {
    mode: Mode,
    link: Link,
    /// Smoothed time from a key to its echo on screen.
    echo_ms: Option<f32>,
    /// `auto` finds the link slow (with hysteresis).
    slow: bool,
    events: VecDeque<Event>,
    /// The cursor before the first event; with none, where the last run left it.
    base: Option<Pos>,
    /// Echoes seen in this run.
    trust: u32,
    last_typed: Option<Instant>,
    /// Widths of the characters of this run left of the predicted cursor (what Backspace erases).
    typed: Vec<usize>,
    /// Keys whose effect is unknown were sent after the pending events: wait those out.
    blind: bool,
    /// When a key was last sent whose effect is not among `events`: until its echo is in, the
    /// cursor on screen is not where the next key acts.
    loose: Option<Instant>,
    /// The events have no place yet (their columns mean nothing).
    floating: bool,
    surprise: Option<Instant>,
    /// Typing in front of text replaces it here (seen, not assumed).
    overwrites: bool,
    size: (u16, u16),
    alt: bool,
    alt_misses: u32,
}

impl Predict {
    pub fn configure(&mut self, mode: Mode, link: Link) {
        if self.mode == mode && self.link == link {
            return;
        }
        self.mode = mode;
        self.link = link;
        self.judge();
        if !self.watching() {
            self.forget();
        }
    }

    /// Whether keys are followed at all (`auto` learns the echo time before it shows anything).
    fn watching(&self) -> bool {
        match self.mode {
            Mode::Never => false,
            Mode::Always => true,
            Mode::Auto => self.link != Link::Local,
        }
    }

    fn judge(&mut self) {
        let echo = self.echo_ms.unwrap_or(0.0);
        let ms = match self.link {
            Link::Local => 0.0,
            Link::Remote(None) => echo,
            Link::Remote(Some(rtt)) => rtt.max(echo - ECHO_SLACK_MS),
        };
        self.slow = ms >= if self.slow { OFF_MS } else { ON_MS };
    }

    /// How long an echo may take before a prediction is given up.
    fn patience(&self) -> Duration {
        let rtt = match self.link {
            Link::Remote(Some(r)) => r,
            _ => 0.0,
        };
        let ms = 3.0 * rtt.max(self.echo_ms.unwrap_or(0.0)) + 250.0;
        Duration::from_millis(ms.clamp(400.0, 3000.0) as u64)
    }

    /// How long after a key its echo may be on the way.
    fn flight(&self) -> Duration {
        let rtt = match self.link {
            Link::Remote(Some(r)) => r,
            _ => 0.0,
        };
        let ms = 1.25 * rtt.max(self.echo_ms.unwrap_or(0.0)) + 30.0;
        Duration::from_millis(ms.min(3000.0) as u64)
    }

    /// Drop every prediction and start over.
    pub fn forget(&mut self) {
        self.events.clear();
        self.base = None;
        self.trust = 0;
        self.typed.clear();
        self.blind = false;
        self.floating = false;
        self.surprise = None;
        self.loose = self.last_typed;
    }

    /// The terminal went another way. Only a guess that showed counts against a full-screen
    /// program: keys that are commands (vim's normal mode) never get that far. Characters that
    /// may still be echoed float from here.
    fn miss(&mut self, now: Instant) {
        if self.alt && self.trusted() {
            self.alt_misses += 1;
        }
        let patience = self.patience();
        let mut rest = std::mem::take(&mut self.events);
        if let Some(i) = rest.iter().rposition(|e| e.ch.is_none() || e.old) {
            rest.drain(..=i);
        }
        rest.retain(|e| now.saturating_duration_since(e.at) < patience);
        self.forget();
        self.floating = !rest.is_empty();
        self.events = rest;
    }

    /// Start a new run: trust is earned again.
    fn new_run(&mut self) {
        if self.floating {
            self.events.clear();
            self.floating = false;
        }
        let shown = self.trusted();
        let overwrites = self.overwrites;
        for e in self.events.iter_mut().filter(|e| !e.old) {
            e.old = true;
            e.shown = shown && (e.mid.is_none() || overwrites);
        }
        self.trust = 0;
        self.typed.clear();
        self.blind = !self.events.is_empty();
    }

    /// Input whose effect is not predicted went to the pane: a new run starts after it.
    pub fn barrier(&mut self, now: Instant) {
        self.new_run();
        self.loose = Some(now);
    }

    fn trusted(&self) -> bool {
        if self.alt {
            self.trust >= TRUST_ALT && self.alt_misses < ALT_MISSES
        } else {
            self.trust >= TRUST_MAIN
        }
    }

    /// `bytes` (one key press or an IME commit) go to the pane now; `t` is its terminal.
    pub fn input(&mut self, t: &Terminal, bytes: &[u8], now: Instant) {
        if !self.watching() || bytes.is_empty() {
            return;
        }
        self.update(t, now);
        if self.surprise.is_some() {
            self.miss(now);
        }
        if self
            .last_typed
            .is_some_and(|l| now.saturating_duration_since(l) > STALE)
        {
            self.new_run();
        }
        if matches!(bytes, [0x7f] | [0x08]) {
            self.erase(t, now);
        } else {
            match std::str::from_utf8(bytes) {
                Ok(s) if s.len() <= MAX_TEXT && s.chars().all(predictable) => {
                    for ch in s.chars() {
                        self.typed_char(t, ch, now);
                    }
                }
                _ => self.barrier(now),
            }
        }
        self.last_typed = Some(now);
    }

    /// Where the next key acts, or `None` when that is not known (blind or floating).
    fn next_pos(&mut self, t: &Terminal, now: Instant) -> Option<Pos> {
        if let Some(e) = self.events.back() {
            let line = self.base.filter(|_| !self.blind && !self.floating)?.line;
            return Some(Pos { line, col: e.after });
        }
        self.blind = false;
        let flight = self.flight();
        self.loose = self
            .loose
            .filter(|l| now.saturating_duration_since(*l) < flight);
        if self.loose.is_some() {
            self.floating = true;
            self.base = None;
            return None;
        }
        let real = cursor(t);
        if self.base != Some(real) {
            // Something was printed since: a new prompt, maybe one for a password.
            self.trust = 0;
            self.typed.clear();
            self.base = Some(real);
        }
        Some(real)
    }

    fn typed_char(&mut self, t: &Terminal, ch: char, now: Instant) {
        let width = ch.width().unwrap_or(0);
        let Some(p) = self.next_pos(t, now) else {
            if self.blind {
                self.loose = Some(now);
            } else if on_secret_line(t) {
                self.barrier(now);
            } else {
                if self.events.len() >= MAX_PENDING {
                    self.events.pop_front();
                }
                self.events.push_back(Event {
                    at: now,
                    col: 0,
                    width,
                    ch: Some(ch),
                    after: 0,
                    mid: None,
                    shown: false,
                    old: false,
                });
            }
            return;
        };
        let cells = t.line_cells(p.line);
        let line: &[_] = cells.as_deref().unwrap_or(&[]);
        if self.events.len() >= MAX_PENDING
            || p.col + width >= usize::from(t.cols())
            || asks_secret(line.iter().take(p.col).map(|c| c.c))
        {
            self.barrier(now);
            return;
        }
        let mid = self
            .text_after(line, p.col)
            .then(|| line.get(p.col).map_or(' ', |c| c.c));
        self.events.push_back(Event {
            at: now,
            col: p.col,
            width,
            ch: Some(ch),
            after: p.col + width,
            mid,
            shown: false,
            old: false,
        });
        self.typed.push(width);
    }

    /// Whether the line has text from `col` on, once the pending events are through.
    fn text_after(&self, line: &[Cell], col: usize) -> bool {
        line.iter().enumerate().skip(col).any(|(i, c)| {
            let pending = self
                .events
                .iter()
                .rev()
                .find(|e| (e.col..e.col + e.width).contains(&i));
            !blank(match pending {
                Some(e) => e.ch.unwrap_or(' '),
                None => c.c,
            })
        })
    }

    /// Backspace: over what this run typed, at the end of the line. Anything else (the start of
    /// the prompt, text in the middle) is the program's business.
    fn erase(&mut self, t: &Terminal, now: Instant) {
        let Some(p) = self.next_pos(t, now) else {
            // Floating characters are matched as typed: start over.
            self.barrier(now);
            return;
        };
        let rest = t
            .line_cells(p.line)
            .is_some_and(|l| self.text_after(&l, p.col));
        let width = match self.typed.last() {
            Some(w) if (!rest || self.overwrites) && self.events.len() < MAX_PENDING => *w,
            _ => {
                self.barrier(now);
                return;
            }
        };
        self.typed.pop();
        let col = p.col.saturating_sub(width);
        self.events.push_back(Event {
            at: now,
            col,
            width,
            ch: None,
            after: col,
            mid: rest.then_some(' '),
            shown: false,
            old: false,
        });
    }

    /// Compare with the terminal: confirm, wait or roll back. Call it before drawing and before
    /// input.
    pub fn update(&mut self, t: &Terminal, now: Instant) {
        let alt = t.modes().alt_screen;
        let size = (t.cols(), t.rows());
        if alt != self.alt || size != self.size {
            self.forget();
            self.alt = alt;
            self.alt_misses = 0;
            self.size = size;
        }
        if self.floating {
            self.land(t, now);
        }
        let Some(base) = self.base else { return };
        if self.events.is_empty() {
            return;
        }
        let real = cursor(t);
        let cells = t.line_cells(base.line);
        let line: &[Cell] = cells.as_deref().unwrap_or(&[]);
        let n = self.events.len();
        let is_at = |k: usize| {
            let col = match k.checked_sub(1).and_then(|i| self.events.get(i)) {
                Some(e) => e.after,
                None => base.col,
            };
            real.line == base.line && real.col == col && self.written(k, line)
        };
        let expired = self
            .events
            .front()
            .is_some_and(|e| now.saturating_duration_since(e.at) >= self.patience());
        // The first state that fits: a later one may look the same (a character and its
        // Backspace), and its keys are then still on their way.
        let hit = (0..=n).find(|&k| is_at(k));
        // Too late for "on their way".
        let last = if expired {
            (1..=n).rev().find(|&k| is_at(k))
        } else {
            None
        };
        match (hit, last) {
            (_, Some(k)) => self.confirm(k, line, None),
            (Some(0), None) => self.surprise = None,
            (Some(k), None) => self.confirm(k, line, Some(now)),
            (None, None) => {
                let since = *self.surprise.get_or_insert(now);
                if now.saturating_duration_since(since) >= GRACE {
                    self.miss(now);
                    return;
                }
            }
        }
        if self
            .events
            .front()
            .is_some_and(|e| now.saturating_duration_since(e.at) >= self.patience())
        {
            self.miss(now);
        }
    }

    /// Give floating events their place: the text left of the cursor is the last few characters
    /// of those that arrived, and only one count of arrived characters fits.
    fn land(&mut self, t: &Terminal, now: Instant) {
        let patience = self.patience();
        while self
            .events
            .front()
            .is_some_and(|e| now.saturating_duration_since(e.at) >= patience)
        {
            self.events.pop_front();
        }
        if self.events.is_empty() {
            self.floating = false;
            self.loose = self.last_typed;
            return;
        }
        let real = cursor(t);
        let cells = t.line_cells(real.line);
        let line: &[Cell] = cells.as_deref().unwrap_or(&[]);
        let fits = |k: usize| {
            let mut col = real.col;
            self.events
                .range(k.saturating_sub(ANCHOR_MAX)..k)
                .rev()
                .all(|e| {
                    let at = col.checked_sub(e.width);
                    col = at.unwrap_or(0);
                    at.and_then(|c| line.get(c)).is_some_and(|c| {
                        Some(c.c) == e.ch
                            && c.flags.contains(CellFlags::WIDE_CHAR) == (e.width == 2)
                    })
                })
        };
        let mut all = (ANCHOR..=self.events.len()).filter(|&k| fits(k));
        let (Some(k), None) = (all.next(), all.next()) else {
            return;
        };
        if on_secret_line(t) {
            return;
        }
        let seen: Vec<Event> = self.events.drain(..k).collect();
        self.floating = false;
        self.loose = None;
        self.base = Some(real);
        self.typed = seen.iter().map(|e| e.width).collect();
        self.trust = seen
            .iter()
            .rev()
            .take(ANCHOR_MAX)
            .filter(|e| echoes(e))
            .count() as u32;
        // The rest follows the cursor, as far as it can be predicted at all.
        let cols = usize::from(t.cols());
        let mid = line.iter().skip(real.col).any(|c| !blank(c.c));
        let mut col = real.col;
        let mut keep = 0;
        for e in &mut self.events {
            if col + e.width >= cols {
                break;
            }
            e.col = col;
            col += e.width;
            e.after = col;
            e.mid = mid.then(|| line.get(e.col).map_or(' ', |c| c.c));
            self.typed.push(e.width);
            keep += 1;
        }
        if keep < self.events.len() {
            self.events.truncate(keep);
            self.barrier(now);
        }
    }

    /// Whether the cells written by the first `k` events are on the line.
    fn written(&self, k: usize, line: &[Cell]) -> bool {
        (0..k).all(|i| {
            let e = &self.events[i];
            let Some(ch) = e.ch else { return true };
            let later = |l: &Event| l.col < e.col + e.width && e.col < l.col + l.width;
            self.events.range(i + 1..k).any(later)
                || line.get(e.col).is_some_and(|c| {
                    c.c == ch && c.flags.contains(CellFlags::WIDE_CHAR) == (e.width == 2)
                })
        })
    }

    fn confirm(&mut self, k: usize, line: &[Cell], now: Option<Instant>) {
        self.surprise = None;
        let mut last = None;
        for _ in 0..k {
            let Some(e) = self.events.pop_front() else {
                break;
            };
            if !e.old && echoes(&e) {
                self.trust = self.trust.saturating_add(1);
            }
            last = Some(e);
        }
        let Some(e) = last else { return };
        if let Some(b) = &mut self.base {
            b.col = e.after;
        }
        if self.events.is_empty() {
            self.blind = false;
        }
        // Did the text that was there move right (insert) or go (overwrite)?
        if let (Some(under), Some(_)) = (e.mid, e.ch)
            && !blank(under)
        {
            self.overwrites = line.get(e.after).is_none_or(|c| c.c != under);
        }
        if let Some(now) = now {
            let ms = now.saturating_duration_since(e.at).as_secs_f32() * 1000.0;
            self.echo_ms = Some(self.echo_ms.map_or(ms, |s| s + (ms - s) * 0.25));
            self.judge();
        }
    }

    /// What to draw over the pane now.
    pub fn shown(&self, t: &Terminal) -> Option<Shown> {
        let on = match self.mode {
            Mode::Always => true,
            Mode::Auto => self.slow && self.link != Link::Local,
            Mode::Never => false,
        };
        let base = self.base?;
        if !on || self.floating || self.events.is_empty() || t.display_offset() != 0 {
            return None;
        }
        let row = t.abs_line_to_viewport(base.line)?;
        if t.row_layout(row).is_some() {
            return None;
        }
        let trusted = self.trusted();
        let mut cells: Vec<(usize, usize, Option<char>)> = Vec::new();
        let mut cur = None;
        for e in &self.events {
            let show = if e.old {
                e.shown
            } else {
                trusted && (e.mid.is_none() || self.overwrites)
            };
            if !show {
                break;
            }
            cells.retain(|&(c, w, _)| c + w <= e.col || e.col + e.width <= c);
            cells.push((e.col, e.width, e.ch));
            cur = Some(e.after);
        }
        cur.map(|cursor| Shown { row, cells, cursor })
    }

    /// When [`update`](Self::update) must run again even without output.
    pub fn deadline(&self) -> Option<Instant> {
        let e = self.events.front()?.at + self.patience();
        Some(self.surprise.map_or(e, |s| e.min(s + GRACE)))
    }
}

/// Draw `p` with the pane's text starting at `at`: the character fainter than confirmed text and
/// underlined.
pub fn draw(
    p: &Shown,
    out: &mut Vec<Inst>,
    glyphs: &mut GlyphCache,
    cell: &CellMetrics,
    at: (f32, f32),
    pal: &Palette,
) {
    let (fg, bg) = (super::rgb(pal.fg), super::rgb(pal.bg));
    let mix = |k: f32| {
        [
            bg[0] + (fg[0] - bg[0]) * k,
            bg[1] + (fg[1] - bg[1]) * k,
            bg[2] + (fg[2] - bg[2]) * k,
            1.0,
        ]
    };
    let y = at.1 + p.row as f32 * cell.h;
    for &(col, width, ch) in &p.cells {
        let (x, w) = (at.0 + col as f32 * cell.w, width as f32 * cell.w);
        out.push(Inst::fill(x, y, w, cell.h, bg));
        let Some(ch) = ch else { continue };
        let style = Style {
            bold: false,
            italic: false,
        };
        if ch != ' '
            && let Some(e) = glyphs.cell(ch, style, width == 2)
        {
            out.push(Inst::glyph(x, y + cell.baseline, &e, mix(0.7)));
        }
        let h = cell.underline_thick;
        out.push(Inst::fill(x, y + cell.h - h, w, h, mix(0.45)));
    }
}

fn cursor(t: &Terminal) -> Pos {
    Pos {
        line: t.cursor_abs_line(),
        col: t.cursor().col,
    }
}

/// Whether finding this event's character on screen says that input is echoed. A mask looks like
/// the echo of itself, and a blank like nothing at all.
fn echoes(e: &Event) -> bool {
    e.ch.is_some_and(|c| !matches!(c, '*' | '•' | '●' | ' '))
}

fn blank(c: char) -> bool {
    c == ' ' || c == '\0'
}

/// Characters that take cells of their own, left to right, whatever stands next to them.
fn predictable(c: char) -> bool {
    matches!(c.width(), Some(1 | 2))
        && !c.is_control()
        && !matches!(c,
            // Hebrew, Arabic and the other right-to-left scripts, and their presentation forms.
            '\u{0590}'..='\u{08ff}' | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{feff}'
            | '\u{10800}'..='\u{10fff}' | '\u{1e800}'..='\u{1efff}'
            // Conjoining Hangul, Indic and South-East Asian scripts (clusters).
            | '\u{1100}'..='\u{11ff}' | '\u{a960}'..='\u{a97f}' | '\u{d7b0}'..='\u{d7ff}'
            | '\u{0900}'..='\u{0eff}' | '\u{0f00}'..='\u{109f}' | '\u{1780}'..='\u{17ff}'
            // Flags and skin tones join with their neighbour.
            | '\u{1f1e6}'..='\u{1f1ff}' | '\u{1f3fb}'..='\u{1f3ff}')
}

/// [`asks_secret`] for the line the cursor is on.
fn on_secret_line(t: &Terminal) -> bool {
    let c = cursor(t);
    t.line_cells(c.line)
        .is_some_and(|l| asks_secret(l.iter().take(c.col).map(|c| c.c)))
}

/// Whether the text left of the cursor asks for a secret. Trust already keeps such input hidden;
/// this also covers a prompt that echoes the first character.
fn asks_secret(before: impl Iterator<Item = char>) -> bool {
    let s: String = before.filter(|c| *c != '\0').collect();
    let s = s.trim_end();
    if !s.ends_with([':', '：', '?']) {
        return false;
    }
    let s = s.to_lowercase();
    [
        "password",
        "passphrase",
        "passcode",
        "passwd",
        "verification code",
        "암호",
        "비밀번호",
        "パスワード",
        "密码",
        "密碼",
        "passwort",
        "mot de passe",
        "contraseña",
        "senha",
    ]
    .iter()
    .any(|w| s.contains(w))
        || s.split(|c: char| !c.is_alphanumeric())
            .any(|w| matches!(w, "pin" | "otp" | "token" | "secret" | "key"))
}

#[cfg(test)]
#[path = "predict_tests.rs"]
mod tests;

#[cfg(all(test, unix))]
#[path = "predict_ssh_tests.rs"]
mod ssh_tests;
