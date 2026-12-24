//! Copy mode: a keyboard cursor over a pane's scrollback, with vi keys (default) or emacs keys
//! (setting `copy_mode_keys`). The key tables users read are in `lb_config::keyboard`.
//!
//! - Positions are absolute lines ([`lb_term::Terminal::viewport_to_abs`]) plus a column, so
//!   the cursor and the selection anchor stay on the same text while output keeps arriving.
//! - Motions walk the cells as text: a wide (Hangul, CJK) character is one step, its spacer
//!   cell is never a stop, and a soft-wrapped line is one line for `0 ^ $`, words, `f t`, `%`.
//!   `j k` move by screen row.
//! - Selection is the terminal's own (alacritty) selection, so the pane draws it and `copy`
//!   (cmd+c) works on it as usual.
//! - [`draw`] paints the cursor box and the status pill through the chrome `Painter`.

use lb_term::Terminal;
use lb_term::alacritty_terminal::grid::Dimensions;
use lb_term::alacritty_terminal::index::{Column, Line, Point, Side};
use lb_term::alacritty_terminal::selection::{Selection, SelectionType};
use lb_term::alacritty_terminal::term::cell::{Cell, Flags};
use lb_term::search::Search;
use unicode_width::UnicodeWidthChar;

use crate::i18n::{self, K};
use crate::theme::Resolved;
use crate::ui::{Painter, Rect, Weight};

/// Upper bound on cells one motion may walk (a word motion over 100k blank lines stays quick).
const MAX_STEPS: usize = 2_000_000;
/// Upper bound on rows of one soft-wrapped line.
const MAX_WRAP_ROWS: i64 = 10_000;

/// A cell in scrollback space: absolute line, column.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Pos {
    pub abs: i64,
    pub col: usize,
}

impl Pos {
    pub fn new(abs: i64, col: usize) -> Pos {
        Pos { abs, col }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeySet {
    Vi,
    Emacs,
}

impl KeySet {
    /// From the `copy_mode_keys` setting (anything unknown is vi).
    pub fn from_setting(s: Option<&str>) -> KeySet {
        match s {
            Some(s) if s.eq_ignore_ascii_case("emacs") => KeySet::Emacs,
            _ => KeySet::Vi,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Visual {
    Char,
    Line,
    Block,
}

/// One key, as copy mode sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// A printable character as typed (shift applied: `G`, `$`, `%`).
    Char(char),
    Escape,
    Enter,
    Backspace,
    Tab,
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    Home,
    End,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Input {
    pub key: Key,
    pub ctrl: bool,
    pub alt: bool,
}

impl Input {
    pub fn key(key: Key) -> Input {
        Input {
            key,
            ctrl: false,
            alt: false,
        }
    }
    pub fn ch(c: char) -> Input {
        Input::key(Key::Char(c))
    }
}

#[cfg(test)]
impl Input {
    pub fn ctrl(c: char) -> Input {
        Input {
            key: Key::Char(c),
            ctrl: true,
            alt: false,
        }
    }
    pub fn alt(c: char) -> Input {
        Input {
            key: Key::Char(c),
            ctrl: false,
            alt: true,
        }
    }
}

/// What the app should do after a key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Not a copy-mode key; nothing changed.
    Ignored,
    /// State changed: redraw.
    Redraw,
    /// Put this on the clipboard and leave copy mode.
    Copy(String),
    /// Leave copy mode.
    Exit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FindKind {
    /// `f`: onto the char, forward.
    To,
    /// `t`: just before it, forward.
    Till,
    /// `F`
    BackTo,
    /// `T`
    BackTill,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pending {
    None,
    /// vi `g` (waiting for the second `g`).
    G,
    Find(FindKind),
    /// vi `[` or `]`.
    Bracket(char),
    /// emacs `ctrl+x`.
    CtrlX,
}

/// What a key means, after the key set's own parsing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cmd {
    Left,
    Right,
    Up,
    Down,
    WordFwd(bool),
    WordBack(bool),
    WordEnd(bool),
    LineStart,
    FirstNonBlank,
    LineEnd,
    Top,
    Bottom,
    HalfUp,
    HalfDown,
    PageUp,
    PageDown,
    ViewTop,
    ViewMiddle,
    ViewBottom,
    ViewCycle,
    Find(FindKind, char),
    RepeatFind(bool),
    Bracket,
    SearchPrompt(bool),
    SearchAgain(bool),
    PromptPrev,
    PromptNext,
    Visual(Visual),
    Swap,
    Yank,
    Escape,
    Quit,
}

/// The `/` or `?` prompt being typed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prompt {
    pub forward: bool,
    pub text: String,
    /// What an input method is composing, shown after the text.
    pub preedit: String,
}

/// A transient message in the pill ("Pattern not found").
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Note {
    NotFound(String),
    NoPrompts,
    BadPattern,
}

pub struct CopyMode {
    pub keys: KeySet,
    pub cursor: Pos,
    /// Column `j`/`k` try to keep.
    want_col: usize,
    /// Selection kind and its fixed end.
    pub visual: Option<(Visual, Pos)>,
    pending: Pending,
    count: u32,
    pub prompt: Option<Prompt>,
    last_search: Option<(String, bool)>,
    /// Cached search: pattern, the content stamp it ran on, the search.
    search: Option<(String, (i64, i64), Search)>,
    last_find: Option<(FindKind, char)>,
    pub note: Option<Note>,
    /// emacs `alt+r` position: 0 middle, 1 top, 2 bottom.
    cycle: u8,
    /// The last command went to the first line.
    at_top: bool,
}

/// Read-only view of the grid in scrollback space.
struct Grid<'a> {
    t: &'a Terminal,
    /// Absolute line of grid line 0 (top of the live screen).
    top: i64,
    first: i64,
    last: i64,
    cols: usize,
    /// Oldest hot (grid) line; older ones are cold scrollback, decoded on access.
    hot_first: i64,
    /// Decoded cold lines around the last cold access: (first abs line, rows).
    cold: std::cell::RefCell<(i64, Vec<Vec<Cell>>)>,
}

/// Cold lines decoded around an access (footprint: lb-term cold scrollback).
const COLD_WINDOW: i64 = 128;

impl<'a> Grid<'a> {
    fn new(t: &'a Terminal) -> Grid<'a> {
        let grid = t.term().grid();
        // Grid line 0 from the cursor: independent of scrolling, folds and the cold view.
        let top = t.cursor_abs_line() - i64::from(grid.cursor.point.line.0);
        // Hot history is read from the grid; cold lines (`Terminal::cold_lines`) are decoded.
        let hot_first = top - grid.history_size() as i64;
        let first = t.first_abs_line().min(hot_first);
        Grid {
            t,
            top,
            first,
            last: top + grid.screen_lines() as i64 - 1,
            cols: grid.columns(),
            hot_first,
            cold: std::cell::RefCell::new((0, Vec::new())),
        }
    }

    fn row(&self, abs: i64) -> std::borrow::Cow<'a, [Cell]> {
        let abs = abs.clamp(self.first, self.last);
        if abs >= self.hot_first {
            return std::borrow::Cow::Borrowed(
                &self.t.term().grid()[Line((abs - self.top) as i32)][..],
            );
        }
        let mut c = self.cold.borrow_mut();
        let hit = abs >= c.0 && abs < c.0 + c.1.len() as i64;
        if !hit {
            let from = (abs - COLD_WINDOW).max(self.first);
            *c = (from, self.t.cold_lines(from, abs + COLD_WINDOW));
        }
        let i = (abs - c.0) as usize;
        std::borrow::Cow::Owned(c.1.get(i).cloned().unwrap_or_default())
    }

    fn cell(&self, p: Pos) -> Option<Cell> {
        self.row(p.abs).get(p.col).cloned()
    }

    fn flags(&self, p: Pos) -> Flags {
        self.cell(p).map_or(Flags::empty(), |c| c.flags)
    }

    fn is_spacer(&self, p: Pos) -> bool {
        self.flags(p)
            .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
    }

    fn is_wide(&self, p: Pos) -> bool {
        self.flags(p).contains(Flags::WIDE_CHAR)
    }

    fn ch(&self, p: Pos) -> char {
        match self.cell(p) {
            Some(c) if !self.is_spacer(p) && c.c != '\0' => c.c,
            _ => ' ',
        }
    }

    fn wraps(&self, abs: i64) -> bool {
        abs < self.last
            && self
                .row(abs)
                .last()
                .is_some_and(|c| c.flags.contains(Flags::WRAPLINE))
    }

    fn clamp(&self, p: Pos) -> Pos {
        let abs = p.abs.clamp(self.first, self.last);
        let col = p.col.min(self.cols.saturating_sub(1));
        self.snap(Pos::new(abs, col))
    }

    /// Off a spacer: onto the wide char it belongs to (or left of a leading spacer).
    fn snap(&self, mut p: Pos) -> Pos {
        while p.col > 0 && self.is_spacer(p) {
            p.col -= 1;
        }
        p
    }

    /// The next text cell, and whether a hard line break lies between.
    fn next(&self, p: Pos) -> Option<(Pos, bool)> {
        let mut c = p.col + 1;
        while c < self.cols && self.is_spacer(Pos::new(p.abs, c)) {
            c += 1;
        }
        if c < self.cols {
            return Some((Pos::new(p.abs, c), false));
        }
        if p.abs >= self.last {
            return None;
        }
        let hard = !self.wraps(p.abs);
        let mut n = Pos::new(p.abs + 1, 0);
        while n.col + 1 < self.cols && self.is_spacer(n) {
            n.col += 1;
        }
        Some((n, hard))
    }

    /// The previous text cell, and whether a hard line break lies between.
    fn prev(&self, p: Pos) -> Option<(Pos, bool)> {
        let mut c = p.col;
        while c > 0 {
            c -= 1;
            if !self.is_spacer(Pos::new(p.abs, c)) {
                return Some((Pos::new(p.abs, c), false));
            }
        }
        if p.abs <= self.first {
            return None;
        }
        let abs = p.abs - 1;
        let hard = !self.wraps(abs);
        let n = self.snap(Pos::new(abs, self.cols.saturating_sub(1)));
        Some((n, hard))
    }

    fn line_start(&self, abs: i64) -> i64 {
        let mut a = abs;
        while a > self.first && abs - a < MAX_WRAP_ROWS && self.wraps(a - 1) {
            a -= 1;
        }
        a
    }

    fn line_end(&self, abs: i64) -> i64 {
        let mut a = abs;
        while a < self.last && a - abs < MAX_WRAP_ROWS && self.wraps(a) {
            a += 1;
        }
        a
    }

    /// Last non-blank cell of the logical line holding `abs` (its start when blank).
    fn line_last_char(&self, abs: i64) -> Pos {
        let (s, e) = (self.line_start(abs), self.line_end(abs));
        let mut a = e;
        loop {
            let row = self.row(a);
            for c in (0..row.len().min(self.cols)).rev() {
                let p = Pos::new(a, c);
                if self.ch(p) != ' ' {
                    return p;
                }
            }
            if a <= s {
                return Pos::new(s, 0);
            }
            a -= 1;
        }
    }

    fn first_non_blank(&self, abs: i64) -> Pos {
        let start = Pos::new(self.line_start(abs), 0);
        let mut p = start;
        for _ in 0..MAX_STEPS {
            if self.ch(p) != ' ' {
                return p;
            }
            match self.next(p) {
                Some((n, false)) => p = n,
                _ => break,
            }
        }
        start
    }
}

/// Word class: 0 blank, 1 word (letters, digits, `_`), 2 punctuation, 3 wide letters
/// (Hangul, CJK: a run of them is its own word, as in vim). WORDs (`big`) are any non-blank.
fn class(c: char, big: bool) -> u8 {
    if c == ' ' || c == '\t' || c == '\0' {
        0
    } else if big {
        1
    } else if c.is_alphanumeric() || c == '_' {
        if c.width().unwrap_or(1) > 1 { 3 } else { 1 }
    } else {
        2
    }
}

fn word_fwd(g: &Grid, p: Pos, big: bool) -> Pos {
    let mut cur = p;
    let c0 = class(g.ch(cur), big);
    let mut steps = 0;
    if c0 != 0 {
        loop {
            steps += 1;
            match g.next(cur) {
                None => return cur,
                Some((n, hard)) => {
                    cur = n;
                    if hard || class(g.ch(n), big) != c0 || steps > MAX_STEPS {
                        break;
                    }
                }
            }
        }
    }
    while class(g.ch(cur), big) == 0 && steps < MAX_STEPS {
        steps += 1;
        match g.next(cur) {
            None => return cur,
            Some((n, _)) => cur = n,
        }
    }
    cur
}

fn word_end(g: &Grid, p: Pos, big: bool) -> Pos {
    let Some((mut cur, _)) = g.next(p) else {
        return p;
    };
    let mut steps = 0;
    while class(g.ch(cur), big) == 0 && steps < MAX_STEPS {
        steps += 1;
        match g.next(cur) {
            None => return cur,
            Some((n, _)) => cur = n,
        }
    }
    let c = class(g.ch(cur), big);
    while steps < MAX_STEPS {
        steps += 1;
        match g.next(cur) {
            Some((n, false)) if class(g.ch(n), big) == c => cur = n,
            _ => break,
        }
    }
    cur
}

fn word_back(g: &Grid, p: Pos, big: bool) -> Pos {
    let Some((mut cur, _)) = g.prev(p) else {
        return p;
    };
    let mut steps = 0;
    while class(g.ch(cur), big) == 0 && steps < MAX_STEPS {
        steps += 1;
        match g.prev(cur) {
            None => return cur,
            Some((n, _)) => cur = n,
        }
    }
    let c = class(g.ch(cur), big);
    while steps < MAX_STEPS {
        steps += 1;
        match g.prev(cur) {
            Some((n, false)) if class(g.ch(n), big) == c => cur = n,
            _ => break,
        }
    }
    cur
}

/// `f t F T` within the logical line.
fn find_char(g: &Grid, p: Pos, kind: FindKind, target: char, repeat: bool) -> Option<Pos> {
    let fwd = matches!(kind, FindKind::To | FindKind::Till);
    let step = |q: Pos| if fwd { g.next(q) } else { g.prev(q) };
    let mut cur = p;
    // Repeating `t`/`T` from just before a match would find the same one again.
    if repeat && matches!(kind, FindKind::Till | FindKind::BackTill) {
        match step(cur) {
            Some((n, false)) => cur = n,
            _ => return None,
        }
    }
    for _ in 0..MAX_STEPS {
        let (n, hard) = step(cur)?;
        if hard {
            return None;
        }
        if g.ch(n) == target {
            return Some(match kind {
                FindKind::To | FindKind::BackTo => n,
                FindKind::Till | FindKind::BackTill => cur,
            });
        }
        cur = n;
    }
    None
}

fn bracket_pair(c: char) -> Option<(char, char, bool)> {
    Some(match c {
        '(' => ('(', ')', true),
        '[' => ('[', ']', true),
        '{' => ('{', '}', true),
        ')' => ('(', ')', false),
        ']' => ('[', ']', false),
        '}' => ('{', '}', false),
        _ => return None,
    })
}

/// `%`: the bracket at or after the cursor on its line, then its partner.
fn match_bracket(g: &Grid, p: Pos) -> Option<Pos> {
    let mut at = p;
    let mut steps = 0;
    while bracket_pair(g.ch(at)).is_none() {
        steps += 1;
        match g.next(at) {
            Some((n, false)) if steps < MAX_STEPS => at = n,
            _ => return None,
        }
    }
    let (open, close, forward) = bracket_pair(g.ch(at))?;
    let mut depth = 0usize;
    let mut cur = at;
    for _ in 0..MAX_STEPS {
        let c = g.ch(cur);
        if c == open {
            if forward {
                depth += 1;
            } else {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(cur);
                }
            }
        } else if c == close {
            if forward {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(cur);
                }
            } else {
                depth += 1;
            }
        }
        cur = if forward {
            g.next(cur)?.0
        } else {
            g.prev(cur)?.0
        };
    }
    None
}

impl CopyMode {
    /// Starts at the terminal cursor (or the bottom of the view when it is scrolled away).
    /// Clears any mouse selection.
    pub fn new(t: &mut Terminal, keys: KeySet) -> CopyMode {
        t.selection_clear();
        let c = t.cursor();
        let at = match c.row {
            Some(r) => Pos::new(t.viewport_to_abs(r), c.col),
            None => Pos::new(t.viewport_to_abs(usize::from(t.rows()) - 1), 0),
        };
        let g = Grid::new(t);
        let cursor = g.clamp(at);
        CopyMode {
            keys,
            cursor,
            want_col: cursor.col,
            visual: None,
            pending: Pending::None,
            count: 0,
            prompt: None,
            last_search: None,
            search: None,
            last_find: None,
            note: None,
            cycle: 0,
            at_top: false,
        }
    }

    /// Whether it needs the lines that a pane on another computer does not have here yet.
    pub fn wants_all(&self) -> bool {
        self.at_top || self.prompt.is_some() || self.last_search.is_some()
    }

    /// There are more lines above the first one now, and all numbers have become higher by `moved`.
    pub fn more_above(&mut self, t: &mut Terminal, moved: i64) {
        self.cursor.abs += moved;
        if let Some((_, fixed)) = &mut self.visual {
            fixed.abs += moved;
        }
        if self.at_top {
            let g = Grid::new(t);
            self.cursor = g.first_non_blank(g.first);
            self.want_col = self.cursor.col;
        }
        self.sync(t);
    }

    /// Feed one key. The terminal is locked by the caller for the duration.
    pub fn key(&mut self, t: &mut Terminal, inp: Input) -> Outcome {
        self.note = None;
        if self.prompt.is_some() {
            return self.prompt_key(t, inp);
        }
        let before = (self.pending, self.count);
        let cmd = match self.keys {
            KeySet::Vi => self.vi(inp),
            KeySet::Emacs => self.emacs(inp),
        };
        let Some(cmd) = cmd else {
            let now = (self.pending, self.count);
            return if now != before || now != (Pending::None, 0) {
                Outcome::Redraw
            } else {
                Outcome::Ignored
            };
        };
        let n = self.count.max(1);
        let had_count = self.count != 0;
        self.count = 0;
        self.at_top = cmd == Cmd::Top && !had_count;
        let out = self.run(t, cmd, n, had_count);
        if out == Outcome::Redraw {
            self.sync(t);
        }
        out
    }

    fn vi(&mut self, inp: Input) -> Option<Cmd> {
        let Input { key, ctrl, alt } = inp;
        if alt {
            return None;
        }
        let pend = std::mem::replace(&mut self.pending, Pending::None);
        match (pend, key) {
            (Pending::G, Key::Char('g')) => return Some(Cmd::Top),
            (Pending::Find(k), Key::Char(c)) if !ctrl => return Some(Cmd::Find(k, c)),
            (Pending::Bracket('['), Key::Char('[')) => return Some(Cmd::PromptPrev),
            (Pending::Bracket(']'), Key::Char(']')) => return Some(Cmd::PromptNext),
            (Pending::None, _) => {}
            // Any other key cancels the prefix (and a count with it).
            _ => {
                self.count = 0;
                return None;
            }
        }
        if ctrl {
            return match key {
                Key::Char('u') => Some(Cmd::HalfUp),
                Key::Char('d') => Some(Cmd::HalfDown),
                Key::Char('b') => Some(Cmd::PageUp),
                Key::Char('f') => Some(Cmd::PageDown),
                Key::Char('v') => Some(Cmd::Visual(Visual::Block)),
                Key::Char('c') => Some(Cmd::Quit),
                Key::Char('e') => Some(Cmd::Down),
                Key::Char('y') => Some(Cmd::Up),
                _ => None,
            };
        }
        let c = match key {
            Key::Char(c) => c,
            Key::Left => return Some(Cmd::Left),
            Key::Right => return Some(Cmd::Right),
            Key::Up => return Some(Cmd::Up),
            Key::Down => return Some(Cmd::Down),
            Key::PageUp => return Some(Cmd::PageUp),
            Key::PageDown => return Some(Cmd::PageDown),
            Key::Home => return Some(Cmd::LineStart),
            Key::End => return Some(Cmd::LineEnd),
            Key::Enter => return Some(Cmd::Yank),
            Key::Escape => return Some(Cmd::Escape),
            Key::Backspace => return Some(Cmd::Left),
            Key::Tab => return None,
        };
        if c.is_ascii_digit() && (c != '0' || self.count != 0) {
            let d = c as u32 - '0' as u32;
            self.count = (self.count * 10 + d).min(99_999);
            return None;
        }
        Some(match c {
            'h' => Cmd::Left,
            'l' | ' ' => Cmd::Right,
            'j' => Cmd::Down,
            'k' => Cmd::Up,
            'w' => Cmd::WordFwd(false),
            'W' => Cmd::WordFwd(true),
            'b' => Cmd::WordBack(false),
            'B' => Cmd::WordBack(true),
            'e' => Cmd::WordEnd(false),
            'E' => Cmd::WordEnd(true),
            '0' => Cmd::LineStart,
            '^' => Cmd::FirstNonBlank,
            '$' => Cmd::LineEnd,
            'G' => Cmd::Bottom,
            'H' => Cmd::ViewTop,
            'M' => Cmd::ViewMiddle,
            'L' => Cmd::ViewBottom,
            '%' => Cmd::Bracket,
            ';' => Cmd::RepeatFind(false),
            ',' => Cmd::RepeatFind(true),
            '/' => Cmd::SearchPrompt(true),
            '?' => Cmd::SearchPrompt(false),
            'n' => Cmd::SearchAgain(false),
            'N' => Cmd::SearchAgain(true),
            'v' => Cmd::Visual(Visual::Char),
            'V' => Cmd::Visual(Visual::Line),
            'o' | 'O' => Cmd::Swap,
            'y' | 'Y' => Cmd::Yank,
            'q' => Cmd::Quit,
            'g' => {
                self.pending = Pending::G;
                return None;
            }
            'f' | 't' | 'F' | 'T' => {
                self.pending = Pending::Find(match c {
                    'f' => FindKind::To,
                    't' => FindKind::Till,
                    'F' => FindKind::BackTo,
                    _ => FindKind::BackTill,
                });
                return None;
            }
            '[' | ']' => {
                self.pending = Pending::Bracket(c);
                return None;
            }
            _ => return None,
        })
    }

    fn emacs(&mut self, inp: Input) -> Option<Cmd> {
        let Input { key, ctrl, alt } = inp;
        let pend = std::mem::replace(&mut self.pending, Pending::None);
        if pend == Pending::CtrlX {
            return (ctrl && key == Key::Char('x')).then_some(Cmd::Swap);
        }
        if ctrl && alt {
            return match key {
                Key::Char(' ') | Key::Char('@') => Some(Cmd::Visual(Visual::Block)),
                _ => None,
            };
        }
        if ctrl {
            return match key {
                Key::Char('f') => Some(Cmd::Right),
                Key::Char('b') => Some(Cmd::Left),
                Key::Char('n') => Some(Cmd::Down),
                Key::Char('p') => Some(Cmd::Up),
                Key::Char('a') => Some(Cmd::LineStart),
                Key::Char('e') => Some(Cmd::LineEnd),
                Key::Char('v') => Some(Cmd::PageDown),
                Key::Char('s') => Some(Cmd::SearchPrompt(true)),
                Key::Char('r') => Some(Cmd::SearchPrompt(false)),
                Key::Char(' ') | Key::Char('@') => Some(Cmd::Visual(Visual::Char)),
                Key::Char('g') => Some(Cmd::Escape),
                Key::Char('c') => Some(Cmd::Quit),
                Key::Char('x') => {
                    self.pending = Pending::CtrlX;
                    None
                }
                _ => None,
            };
        }
        if alt {
            return match key {
                Key::Char('f') => Some(Cmd::WordFwd(false)),
                Key::Char('b') => Some(Cmd::WordBack(false)),
                Key::Char('m') => Some(Cmd::FirstNonBlank),
                Key::Char('<') => Some(Cmd::Top),
                Key::Char('>') => Some(Cmd::Bottom),
                Key::Char('v') => Some(Cmd::PageUp),
                Key::Char('r') => Some(Cmd::ViewCycle),
                Key::Char('w') => Some(Cmd::Yank),
                Key::Char('{') => Some(Cmd::PromptPrev),
                Key::Char('}') => Some(Cmd::PromptNext),
                _ => None,
            };
        }
        match key {
            Key::Left => Some(Cmd::Left),
            Key::Right => Some(Cmd::Right),
            Key::Up => Some(Cmd::Up),
            Key::Down => Some(Cmd::Down),
            Key::PageUp => Some(Cmd::PageUp),
            Key::PageDown => Some(Cmd::PageDown),
            Key::Home => Some(Cmd::LineStart),
            Key::End => Some(Cmd::LineEnd),
            Key::Enter => Some(Cmd::Yank),
            Key::Escape | Key::Char('q') => Some(Cmd::Quit),
            _ => None,
        }
    }

    fn prompt_key(&mut self, t: &mut Terminal, inp: Input) -> Outcome {
        let Some(p) = self.prompt.as_mut() else {
            return Outcome::Ignored;
        };
        let emacs_again = self.keys == KeySet::Emacs
            && inp.ctrl
            && matches!(inp.key, Key::Char('s') | Key::Char('r'));
        match inp.key {
            Key::Escape => self.prompt = None,
            Key::Char('g') | Key::Char('c') if inp.ctrl => self.prompt = None,
            Key::Backspace => {
                if p.text.pop().is_none() {
                    self.prompt = None;
                }
            }
            Key::Enter => {
                let Some(p) = self.prompt.take() else {
                    return Outcome::Redraw;
                };
                let text = if p.text.is_empty() {
                    match &self.last_search {
                        Some((s, _)) => s.clone(),
                        None => return Outcome::Redraw,
                    }
                } else {
                    p.text
                };
                self.last_search = Some((text.clone(), p.forward));
                self.search_jump(t, &text, p.forward);
                self.sync(t);
            }
            _ if emacs_again => {
                let forward = inp.key == Key::Char('s');
                let Some(p) = self.prompt.take() else {
                    return Outcome::Redraw;
                };
                let text = if p.text.is_empty() {
                    self.last_search
                        .as_ref()
                        .map(|s| s.0.clone())
                        .unwrap_or_default()
                } else {
                    p.text
                };
                if !text.is_empty() {
                    self.last_search = Some((text.clone(), forward));
                    self.search_jump(t, &text, forward);
                    self.sync(t);
                }
            }
            Key::Char(c)
                if !inp.ctrl && !inp.alt && !c.is_control() && p.text.chars().count() < 256 =>
            {
                p.text.push(c);
            }
            _ => {}
        }
        Outcome::Redraw
    }

    /// The next key is text: a part of the search, or the character that `f` looks for.
    pub fn takes_text(&self) -> bool {
        self.prompt.is_some() || matches!(self.pending, Pending::Find(_))
    }

    /// Text typed into the prompt from an input method (Hangul): appended as is.
    pub fn prompt_text(&mut self, s: &str) -> bool {
        let Some(p) = self.prompt.as_mut() else {
            return false;
        };
        for c in s.chars().filter(|c| !c.is_control()) {
            if p.text.chars().count() < 256 {
                p.text.push(c);
            }
        }
        true
    }

    fn run(&mut self, t: &mut Terminal, cmd: Cmd, n: u32, had_count: bool) -> Outcome {
        let g = Grid::new(t);
        let cur = g.clamp(self.cursor);
        let rows = i64::from(t.rows());
        let mut keep_col = false;
        let mut scroll_by = 0i64;
        let new = match cmd {
            Cmd::Left => {
                let mut p = cur;
                for _ in 0..n {
                    if p.col == 0 {
                        break;
                    }
                    p = g.snap(Pos::new(p.abs, p.col - 1));
                }
                p
            }
            Cmd::Right => {
                let mut p = cur;
                for _ in 0..n {
                    let step = if g.is_wide(p) { 2 } else { 1 };
                    let q = Pos::new(p.abs, p.col + step);
                    if q.col >= g.cols || g.is_spacer(q) {
                        break;
                    }
                    p = q;
                }
                p
            }
            Cmd::Up | Cmd::Down => {
                keep_col = true;
                let d = if cmd == Cmd::Up {
                    -i64::from(n)
                } else {
                    i64::from(n)
                };
                g.clamp(Pos::new(cur.abs + d, self.want_col))
            }
            Cmd::WordFwd(big) => (0..n).fold(cur, |p, _| word_fwd(&g, p, big)),
            Cmd::WordBack(big) => (0..n).fold(cur, |p, _| word_back(&g, p, big)),
            Cmd::WordEnd(big) => (0..n).fold(cur, |p, _| word_end(&g, p, big)),
            Cmd::LineStart => Pos::new(g.line_start(cur.abs), 0),
            Cmd::FirstNonBlank => g.first_non_blank(cur.abs),
            Cmd::LineEnd => {
                let target = g.line_end(cur.abs) + i64::from(n) - 1;
                g.line_last_char(target.min(g.last))
            }
            Cmd::Top => {
                let abs = if had_count {
                    g.first + i64::from(n) - 1
                } else {
                    g.first
                };
                g.first_non_blank(abs.clamp(g.first, g.last))
            }
            Cmd::Bottom => {
                let abs = if had_count {
                    g.first + i64::from(n) - 1
                } else {
                    t.cursor_abs_line()
                };
                g.first_non_blank(abs.clamp(g.first, g.last))
            }
            Cmd::HalfUp | Cmd::HalfDown | Cmd::PageUp | Cmd::PageDown => {
                keep_col = true;
                let page = match cmd {
                    Cmd::HalfUp | Cmd::HalfDown => (rows / 2).max(1),
                    _ => (rows - 2).max(1),
                } * i64::from(n);
                let d = if matches!(cmd, Cmd::HalfUp | Cmd::PageUp) {
                    -page
                } else {
                    page
                };
                scroll_by = d;
                g.clamp(Pos::new(cur.abs + d, self.want_col))
            }
            Cmd::ViewTop | Cmd::ViewMiddle | Cmd::ViewBottom | Cmd::ViewCycle => {
                let which = if cmd == Cmd::ViewCycle {
                    let w =
                        [Cmd::ViewMiddle, Cmd::ViewTop, Cmd::ViewBottom][usize::from(self.cycle)];
                    self.cycle = (self.cycle + 1) % 3;
                    w
                } else {
                    cmd
                };
                // Viewport rows, so folded or cold views map right.
                let last_row = (rows - 1).max(0) as usize;
                let off = (n as usize - 1).min(last_row);
                let row = match which {
                    Cmd::ViewTop => off,
                    Cmd::ViewBottom => last_row - off,
                    _ => last_row / 2,
                };
                g.first_non_blank(t.viewport_to_abs(row).clamp(g.first, g.last))
            }
            Cmd::Find(kind, c) => {
                self.last_find = Some((kind, c));
                let mut p = cur;
                for i in 0..n {
                    match find_char(&g, p, kind, c, i > 0) {
                        Some(q) => p = q,
                        None => break,
                    }
                }
                p
            }
            Cmd::RepeatFind(rev) => {
                let Some((kind, c)) = self.last_find else {
                    return Outcome::Redraw;
                };
                let kind = if rev {
                    match kind {
                        FindKind::To => FindKind::BackTo,
                        FindKind::Till => FindKind::BackTill,
                        FindKind::BackTo => FindKind::To,
                        FindKind::BackTill => FindKind::Till,
                    }
                } else {
                    kind
                };
                let mut p = cur;
                for _ in 0..n {
                    match find_char(&g, p, kind, c, true) {
                        Some(q) => p = q,
                        None => break,
                    }
                }
                p
            }
            Cmd::Bracket => match_bracket(&g, cur).unwrap_or(cur),
            Cmd::PromptPrev | Cmd::PromptNext => {
                let blocks = t.blocks();
                if blocks.is_empty() {
                    self.note = Some(Note::NoPrompts);
                    return Outcome::Redraw;
                }
                let mut lines: Vec<i64> = blocks
                    .iter()
                    .map(|b| b.prompt_line)
                    .filter(|l| (g.first..=g.last).contains(l))
                    .collect();
                lines.sort_unstable();
                lines.dedup();
                let mut at = cur.abs;
                for _ in 0..n {
                    let next = if cmd == Cmd::PromptPrev {
                        lines.iter().rev().find(|&&l| l < at)
                    } else {
                        lines.iter().find(|&&l| l > at)
                    };
                    match next {
                        Some(&l) => at = l,
                        None => break,
                    }
                }
                Pos::new(at, 0)
            }
            Cmd::SearchPrompt(forward) => {
                self.prompt = Some(Prompt {
                    forward,
                    text: String::new(),
                    preedit: String::new(),
                });
                return Outcome::Redraw;
            }
            Cmd::SearchAgain(rev) => {
                let Some((text, fwd)) = self.last_search.clone() else {
                    return Outcome::Redraw;
                };
                for _ in 0..n {
                    if !self.search_jump(t, &text, fwd != rev) {
                        break;
                    }
                }
                return Outcome::Redraw;
            }
            Cmd::Visual(kind) => {
                self.visual = match self.visual {
                    Some((k, _)) if k == kind => None,
                    Some((_, anchor)) => Some((kind, anchor)),
                    None => Some((kind, cur)),
                };
                cur
            }
            Cmd::Swap => {
                if let Some((k, anchor)) = self.visual {
                    self.visual = Some((k, cur));
                    anchor
                } else {
                    cur
                }
            }
            Cmd::Yank => {
                let text = self.selected_text(t);
                self.leave(t);
                return Outcome::Copy(text);
            }
            Cmd::Escape => {
                if self.visual.is_some() {
                    self.visual = None;
                    cur
                } else {
                    self.leave(t);
                    return Outcome::Exit;
                }
            }
            Cmd::Quit => {
                self.leave(t);
                return Outcome::Exit;
            }
        };
        self.cursor = new;
        if !keep_col {
            self.want_col = new.col;
        }
        if scroll_by != 0 {
            // Positive scrolls up; the terminal clamps to the history.
            t.scroll((-scroll_by).clamp(-1_000_000, 1_000_000) as i32);
        }
        Outcome::Redraw
    }

    /// Jump to the next (`forward`) or previous match of `pattern`. False when there is none.
    fn search_jump(&mut self, t: &Terminal, pattern: &str, forward: bool) -> bool {
        let stamp = (t.first_abs_line(), t.cursor_abs_line());
        let fresh = !matches!(&self.search, Some((p, s, _)) if p == pattern && *s == stamp);
        if fresh {
            // A regex first; text that is not one is searched for literally.
            let s = Search::new(pattern, None)
                .or_else(|_| Search::new(&lb_term::search::escape(pattern), None));
            let Ok(mut s) = s else {
                self.note = Some(Note::BadPattern);
                return false;
            };
            s.run(t);
            self.search = Some((pattern.to_owned(), stamp, s));
        }
        let Some((_, _, s)) = self.search.as_mut() else {
            return false;
        };
        let at = (self.cursor.abs, self.cursor.col);
        let Some(i) = s.nearest_from(at, forward) else {
            self.note = Some(Note::NotFound(pattern.to_owned()));
            return false;
        };
        let m = s.matches()[i];
        let g = Grid::new(t);
        self.cursor = g.clamp(Pos::new(m.start.0, m.start.1));
        self.want_col = self.cursor.col;
        true
    }

    /// Selection text, or the cursor's (logical) line without a selection.
    pub fn selected_text(&self, t: &Terminal) -> String {
        if let Some((kind, _)) = self.visual
            && let Some(mut s) = t.selection_text()
        {
            // Whole lines without the final newline: pasted at a prompt, nothing runs.
            if kind == Visual::Line && s.ends_with('\n') {
                s.pop();
            }
            return s;
        }
        let g = Grid::new(t);
        let abs = g.clamp(self.cursor).abs;
        t.text_abs(g.line_start(abs), g.line_end(abs))
    }

    /// Leaving: drop the selection and go back to the live screen.
    pub fn leave(&mut self, t: &mut Terminal) {
        self.visual = None;
        self.prompt = None;
        t.selection_clear();
        t.scroll_to_bottom();
    }

    /// Clamp the cursor to what is still stored, mirror the selection into the terminal and
    /// scroll so the cursor is in view.
    pub fn sync(&mut self, t: &mut Terminal) {
        let g = Grid::new(t);
        self.cursor = g.clamp(self.cursor);
        let sel = self.visual.map(|(kind, anchor)| {
            let anchor = g.clamp(anchor);
            let point = |p: Pos| Point::new(Line((p.abs - g.top) as i32), Column(p.col));
            // The far end of a wide character is its spacer cell.
            let wide_end = |p: Pos| {
                if g.is_wide(p) && p.col + 1 < g.cols {
                    Pos::new(p.abs, p.col + 1)
                } else {
                    p
                }
            };
            match kind {
                Visual::Char => {
                    let (lo, hi) = if anchor <= self.cursor {
                        (anchor, self.cursor)
                    } else {
                        (self.cursor, anchor)
                    };
                    let mut s = Selection::new(SelectionType::Simple, point(lo), Side::Left);
                    s.update(point(wide_end(hi)), Side::Right);
                    s
                }
                Visual::Line => {
                    let mut s = Selection::new(SelectionType::Lines, point(anchor), Side::Left);
                    s.update(point(self.cursor), Side::Right);
                    s
                }
                Visual::Block => {
                    let (top, bottom) = (
                        anchor.abs.min(self.cursor.abs),
                        anchor.abs.max(self.cursor.abs),
                    );
                    let (l, r) = if anchor.col <= self.cursor.col {
                        (anchor, self.cursor)
                    } else {
                        (self.cursor, anchor)
                    };
                    let right = wide_end(r).col;
                    let mut s = Selection::new(
                        SelectionType::Block,
                        point(Pos::new(top, l.col)),
                        Side::Left,
                    );
                    s.update(point(Pos::new(bottom, right)), Side::Right);
                    s
                }
            }
        });
        if let Some((k, a)) = self.visual {
            self.visual = Some((k, g.clamp(a)));
        }
        let rows = usize::from(t.rows());
        let cursor = self.cursor;
        if let Some((_, a)) = self.visual {
            // A selection works on grid rows: decompress the ones it covers.
            t.ensure_line(a.abs.min(cursor.abs));
        }
        t.term_mut().selection = sel;
        if t.abs_line_to_viewport(cursor.abs).is_none() {
            if cursor.abs < t.viewport_to_abs(0) {
                t.scroll_to_abs_line(cursor.abs);
            } else {
                t.scroll_to_abs_line(cursor.abs - rows as i64 + 1);
            }
        }
    }

    /// What to draw this frame: the cursor's viewport cell (if visible) and the pill text.
    pub fn view(&self, t: &Terminal) -> View {
        let g = Grid::new(t);
        let c = g.clamp(self.cursor);
        let cursor = t
            .abs_line_to_viewport(c.abs)
            .map(|row| (row, c.col, g.is_wide(c)));
        let mode = match self.visual.map(|v| v.0) {
            None => i18n::t(K::CmCopy),
            Some(Visual::Char) => i18n::t(K::CmVisual),
            Some(Visual::Line) => i18n::t(K::CmVisualLine),
            Some(Visual::Block) => i18n::t(K::CmVisualBlock),
        };
        let mut pill = String::with_capacity(48);
        pill.push_str(mode);
        if let Some(p) = &self.prompt {
            pill.push_str("  ");
            pill.push(if p.forward { '/' } else { '?' });
            pill.push_str(&p.text);
            pill.push_str(&p.preedit);
            pill.push('▏');
        } else if let Some(n) = &self.note {
            pill.push_str(" · ");
            pill.push_str(&match n {
                Note::NotFound(s) => i18n::f(K::CmNotFound, &[s]),
                Note::NoPrompts => i18n::t(K::CmNoPrompts).to_owned(),
                Note::BadPattern => i18n::t(K::InvalidRegex).to_owned(),
            });
        } else {
            let pending = match self.pending {
                Pending::None => String::new(),
                Pending::G => "g".into(),
                Pending::Find(FindKind::To) => "f".into(),
                Pending::Find(FindKind::Till) => "t".into(),
                Pending::Find(FindKind::BackTo) => "F".into(),
                Pending::Find(FindKind::BackTill) => "T".into(),
                Pending::Bracket(b) => b.to_string(),
                Pending::CtrlX => "C-x".into(),
            };
            if self.count != 0 || !pending.is_empty() {
                pill.push_str("  ");
                if self.count != 0 {
                    pill.push_str(&self.count.to_string());
                }
                pill.push_str(&pending);
            }
            let line = c.abs - g.first + 1;
            let total = g.last - g.first + 1;
            pill.push_str(&format!("  {line}/{total}"));
        }
        View { cursor, pill }
    }
}

/// One frame's copy-mode overlay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    /// Viewport (row, col, wide) of the cursor, when on screen.
    pub cursor: Option<(usize, usize, bool)>,
    pub pill: String,
}

pub const PILL_SIZE: f32 = 11.0;

/// Paints the copy-mode cursor (an accent box over its cell, two cells for a wide char) and
/// the status pill (bottom-right of the pane, top-right when the cursor is under it).
/// `pane` is the pane rect, `origin` the top-left of its cell grid, `cell` the cell size,
/// all in logical px. Returns the pill rect.
pub fn draw(
    p: &mut dyn Painter,
    pane: Rect,
    origin: (f32, f32),
    cell: (f32, f32),
    v: &View,
    t: &Resolved,
) -> Rect {
    let mut cursor_rect = None;
    if let Some((row, col, wide)) = v.cursor {
        let w = if wide { cell.0 * 2.0 } else { cell.0 };
        let r = Rect::new(
            origin.0 + col as f32 * cell.0,
            origin.1 + row as f32 * cell.1,
            w,
            cell.1,
        );
        p.rect(r, 1.0, crate::theme::with_alpha(t.accent, 0.35));
        p.border(r, 1.0, 1.5, t.accent);
        cursor_rect = Some(r);
    }
    let (tw, th) = p.measure(&v.pill, PILL_SIZE, Weight::Medium);
    let (w, h) = ((tw + 16.0).round(), (th + 6.0).round());
    let margin = 6.0;
    let x = (pane.x + pane.w - w - margin).max(pane.x);
    let mut r = Rect::new(x, pane.y + pane.h - h - margin, w, h);
    if cursor_rect.is_some_and(|c| overlaps(c, r)) {
        r.y = pane.y + margin;
    }
    p.shadow(r, h / 2.0, 6.0, t.shadow);
    p.rect(r, h / 2.0, t.surface);
    p.border(r, h / 2.0, 1.0, t.hairline);
    p.text(
        r.x + 8.0,
        r.y + 3.0,
        &v.pill,
        PILL_SIZE,
        Weight::Medium,
        t.text,
    );
    r
}

fn overlaps(a: Rect, b: Rect) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}

#[cfg(test)]
#[path = "copymode_tests.rs"]
mod tests;
