//! The exact part of a snapshot: what no byte stream can say.
//!
//! A snapshot is terminal output that rebuilds the screen, so any terminal can show it. A few
//! states cannot be reached by output that starts from an empty screen: half of a wide
//! character left in the last column, a soft wrap on the last row of the screen, a pending wrap
//! on a row that already wrapped, a cursor saved on the inactive screen. `snapshot.rs` writes
//! the closest thing and says that it was not sure. [`snapshot`](Terminal::snapshot) then
//! replays the bytes into a scratch terminal, compares the two ([`diff`]) and puts what differs
//! in front, as a private OSC that everything else ignores:
//!
//! `ESC ] 7711 ; snap=1 ; <length of the output that follows> ; <base64> ESC \`
//!
//! [`SnapshotReader`] applies it after exactly that much output. Only a reader that was handed
//! a snapshot looks for it, and only at its first byte, so a program cannot send one.
//!
//! The web client reads the output alone. Some of what it misses shows only when a program makes use
//! of it, like a mode that XTSAVE saved. The output then ends in `ESC ] 7711 ; has=<letters> ESC \`
//! ([`Patch::hidden`]), and the client asks for a new snapshot when such a use comes. [`OLDER`] among
//! the letters says that older lines were left out (`Terminal::snapshot_last`).

use alacritty_terminal::grid::{Cursor, Dimensions, Grid};
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::Cell;
use alacritty_terminal::vte::ansi::{CharsetIndex, StandardCharset};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;

use crate::charset::National;
use crate::cold::{decode_row, encode_row, get_len, put_len};
use crate::compact::{Rows, on_primary};
use crate::graphics::Placement;
use crate::modestate::Beyond;
use crate::xterm::SLOTS;
use crate::{TermEvent, Terminal};

/// Start of the exact part.
const HEAD: &[u8] = b"\x1b]7711;snap=1;";
/// Start of the letters for the web client (`lb-web/src/gfx.rs`).
const HIDDEN: &[u8] = b"\x1b]7711;has=";
/// The letter for older lines.
const OLDER: char = 'h';
/// Largest exact part accepted, unpacked.
const MAX_RAW: usize = 64 << 20;
/// Cells it may hold (24 bytes each in memory).
const MAX_CELLS: usize = 16 << 20;
/// Bound of image positions, far above any scrollback.
const LINES: i64 = 1 << 30;

/// Same content for every reader (`extra` may be allocated and empty).
pub(crate) fn cell_eq(a: &Cell, b: &Cell) -> bool {
    a.c == b.c
        && a.flags == b.flags
        && a.fg == b.fg
        && a.bg == b.bg
        && ((a.extra.is_none() && b.extra.is_none())
            || (a.zerowidth().unwrap_or(&[]) == b.zerowidth().unwrap_or(&[])
                && a.underline_color() == b.underline_color()
                && link_eq(a, b)))
}

/// Nothing in the cell's extra part: a cleared cluster leaves an empty list of zero-width chars.
#[inline]
pub(crate) fn no_extra(c: &Cell) -> bool {
    c.extra.is_none()
        || (c.zerowidth().is_none_or(<[char]>::is_empty)
            && c.underline_color().is_none()
            && c.hyperlink().is_none())
}

/// Links sent without an id get one from a counter shared by all terminals of the process:
/// two terminals fed the same output number them differently.
pub(crate) fn own_link_id(id: &str) -> bool {
    id.ends_with("_alacritty")
}

fn link_eq(a: &Cell, b: &Cell) -> bool {
    let own = own_link_id;
    match (a.hyperlink(), b.hyperlink()) {
        (Some(a), Some(b)) => a == b || (a.uri() == b.uri() && own(a.id()) && own(b.id())),
        (None, None) => true,
        _ => false,
    }
}

/// [`cell_eq`] for whole rows.
pub fn row_eq(a: &[Cell], b: &[Cell]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| cell_eq(a, b))
}

fn cursor_eq(a: &Cursor<Cell>, b: &Cursor<Cell>) -> bool {
    a.point == b.point
        && a.input_needs_wrap == b.input_needs_wrap
        && a.charsets == b.charsets
        && cell_eq(&a.template, &b.template)
}

/// Cursors of the two screens, as far as they matter later.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot {
    /// The active screen's.
    Cursor,
    /// The active screen's saved cursor.
    Saved,
    /// The primary screen's, while the alternate one is active (its saved cursor is the same).
    Primary,
    /// The alternate screen's saved cursor, while the primary one is active.
    AltSaved,
    /// The primary screen's saved cursor from before `CSI ? 47 h` (`xterm.rs`).
    Before47,
}

const CURSORS: [Slot; 5] = [
    Slot::Cursor,
    Slot::Saved,
    Slot::Primary,
    Slot::AltSaved,
    Slot::Before47,
];

/// A screen row by its number.
type KeptRow = (usize, Vec<Cell>);

/// Differences between a terminal and what its snapshot's output rebuilds.
#[derive(Default)]
pub(crate) struct Patch {
    cols: usize,
    rows: usize,
    /// Primary history rows, when the count differs.
    history: Option<usize>,
    /// (alternate screen, grid line, cells).
    lines: Vec<(bool, i32, Vec<Cell>)>,
    cursors: Vec<(Slot, Option<Cursor<Cell>>)>,
    /// `saved_origin`, `saved_gl` (`xterm.rs`).
    saved: Option<([bool; 2], [CharsetIndex; 2])>,
    /// The character REP repeats.
    repeat: Option<char>,
    /// Images whose top row is not a line of the snapshot (it left the scrollback) and those
    /// placed relative to them. Lines count from the top of the screen.
    images: Vec<Placement>,
    /// Kitty image numbers (`I=`): (image id, number), oldest first.
    numbers: Vec<(u32, u32)>,
    /// `saved_national`, `wrapped` and `saved_modes` (`xterm.rs`). A reader of an older version
    /// stops before these.
    national: Option<[[National; 4]; 2]>,
    wrapped: Vec<usize>,
    modes: Vec<(u16, bool)>,
    /// Tab stops right of the screen (`modestate.rs`), and the rows of `alt_kept` (`xterm.rs`) that
    /// are not blank. A reader of 0.9 stops before these.
    tabs: Option<Beyond>,
    kept: Vec<KeptRow>,
}

impl Patch {
    fn is_empty(&self) -> bool {
        self.history.is_none()
            && self.lines.is_empty()
            && self.cursors.is_empty()
            && self.saved.is_none()
            && self.repeat.is_none()
            && self.images.is_empty()
            && self.numbers.is_empty()
            && self.national.is_none()
            && self.wrapped.is_empty()
            && self.modes.is_empty()
            && self.tabs.is_none()
            && self.kept.is_empty()
    }

    /// What is in here that only shows later, by letter (`lb-web/src/ext.rs`, `hidden`). `alt`: the
    /// alternate screen is the active one.
    fn hidden(&self, alt: bool) -> String {
        let cursors = self.cursors.iter().any(|(slot, _)| *slot != Slot::Cursor);
        [
            ('m', !self.modes.is_empty()),
            ('n', self.national.is_some()),
            ('w', !self.wrapped.is_empty()),
            ('k', !self.kept.is_empty()),
            ('c', cursors || self.saved.is_some()),
            ('l', self.lines.iter().any(|line| line.0 != alt)),
        ]
        .iter()
        .filter_map(|&(letter, is)| is.then_some(letter))
        .collect()
    }

    fn encode(&self) -> Vec<u8> {
        let mut o = Vec::new();
        put_len(&mut o, self.cols);
        put_len(&mut o, self.rows);
        put_len(&mut o, self.history.map_or(0, |h| h + 1));
        put_len(&mut o, self.lines.len());
        for (alt, line, cells) in &self.lines {
            o.push(u8::from(*alt));
            put_line(&mut o, *line);
            encode_row(cells, &mut o);
        }
        put_len(&mut o, self.cursors.len());
        for (slot, c) in &self.cursors {
            o.push(CURSORS.iter().position(|s| s == slot).unwrap_or(0) as u8);
            let Some(c) = c else {
                o.push(0);
                continue;
            };
            o.push(1 | u8::from(c.input_needs_wrap) << 1);
            put_line(&mut o, c.point.line.0);
            put_len(&mut o, c.point.column.0);
            let sets = SLOTS.iter().enumerate().fold(0, |m, (i, &s)| {
                m | u8::from(c.charsets[s] != StandardCharset::Ascii) << i
            });
            o.push(sets);
            encode_row(std::slice::from_ref(&c.template), &mut o);
        }
        match self.saved {
            Some((origin, gl)) => {
                o.push(1 | u8::from(origin[0]) << 1 | u8::from(origin[1]) << 2);
                o.push(gl[0] as u8 | (gl[1] as u8) << 4);
            }
            None => o.push(0),
        }
        put_len(&mut o, self.repeat.map_or(0, |c| c as usize));
        put_len(&mut o, self.images.len());
        for p in &self.images {
            o.push(u8::from(p.alt) | u8::from(p.parent.is_some()) << 1);
            put_line(&mut o, p.line.clamp(-LINES, LINES) as i32);
            let (of, of_id) = p.parent.unwrap_or_default();
            for n in [
                p.image_id,
                p.id,
                u32::from(p.col),
                u32::from(p.cols),
                u32::from(p.rows),
            ]
            .into_iter()
            .chain(p.src)
            .chain([u32::from(p.offset.0), u32::from(p.offset.1), of, of_id])
            {
                put_len(&mut o, n as usize);
            }
            for n in [p.z, p.rel.0, p.rel.1] {
                put_line(&mut o, n);
            }
        }
        put_len(&mut o, self.numbers.len());
        for (id, number) in &self.numbers {
            put_len(&mut o, *id as usize);
            put_len(&mut o, *number as usize);
        }
        put_len(&mut o, usize::from(self.national.is_some()));
        for set in self.national.iter().flatten().flatten() {
            put_len(&mut o, *set as usize);
        }
        put_len(&mut o, self.wrapped.len());
        for y in &self.wrapped {
            put_len(&mut o, *y);
        }
        put_len(&mut o, self.modes.len());
        for (mode, on) in &self.modes {
            put_len(&mut o, usize::from(*mode) << 1 | usize::from(*on));
        }
        match &self.tabs {
            Some(t) => {
                put_len(&mut o, 1 + usize::from(t.cleared));
                put_len(&mut o, t.known.len());
                put_len(&mut o, t.known.iter().filter(|s| **s).count());
                for (i, _) in t.known.iter().enumerate().filter(|(_, s)| **s) {
                    put_len(&mut o, i);
                }
            }
            None => put_len(&mut o, 0),
        }
        put_len(&mut o, self.kept.len());
        for (line, cells) in &self.kept {
            put_len(&mut o, *line);
            encode_row(cells, &mut o);
        }
        o
    }

    /// `None` for anything malformed or out of range.
    fn decode(b: &[u8]) -> Option<Patch> {
        let pos = &mut 0;
        let mut p = Patch {
            cols: get_len(b, pos),
            rows: get_len(b, pos),
            ..Patch::default()
        };
        if !(1..=usize::from(u16::MAX)).contains(&p.cols)
            || !(1..=usize::from(u16::MAX)).contains(&p.rows)
        {
            return None;
        }
        p.history = get_len(b, pos).checked_sub(1);
        let mut link = None;
        for _ in 0..get_len(b, pos) {
            let alt = get_byte(b, pos)? != 0;
            let line = get_line(b, pos);
            b.get(*pos)?;
            if (p.lines.len() + 1) * p.cols > MAX_CELLS {
                return None;
            }
            let mut cells = Vec::with_capacity(p.cols);
            *pos = decode_row(b, *pos, p.cols, Some(&mut cells), &mut link);
            p.lines.push((alt, line, cells));
        }
        for _ in 0..get_len(b, pos) {
            let slot = *CURSORS.get(usize::from(get_byte(b, pos)?))?;
            let flags = get_byte(b, pos)?;
            if flags == 0 {
                p.cursors.push((slot, None));
                continue;
            }
            let mut c = Cursor::<Cell> {
                input_needs_wrap: flags & 2 != 0,
                ..Cursor::default()
            };
            let line = get_line(b, pos).clamp(0, p.rows as i32 - 1);
            c.point = Point::new(Line(line), Column(get_len(b, pos).min(p.cols - 1)));
            let sets = get_byte(b, pos)?;
            for (i, &s) in SLOTS.iter().enumerate() {
                if sets >> i & 1 != 0 {
                    c.charsets[s] = StandardCharset::SpecialCharacterAndLineDrawing;
                }
            }
            let mut cells = Vec::with_capacity(1);
            *pos = decode_row(b, *pos, 1, Some(&mut cells), &mut link);
            c.template = cells.pop()?;
            p.cursors.push((slot, Some(c)));
        }
        let saved = get_byte(b, pos)?;
        if saved != 0 {
            let gl = get_byte(b, pos)?;
            let slot = |n: u8| SLOTS[usize::from(n & 3)];
            p.saved = Some(([saved & 2 != 0, saved & 4 != 0], [slot(gl), slot(gl >> 4)]));
        }
        p.repeat = u32::try_from(get_len(b, pos))
            .ok()
            .and_then(char::from_u32)
            .filter(|&c| !c.is_control() || c == '\x7f');
        for _ in 0..get_len(b, pos) {
            let flags = get_byte(b, pos)?;
            let line = i64::from(get_line(b, pos)).clamp(-LINES, LINES);
            let mut n = [0u32; 13];
            for v in &mut n {
                *v = u32::try_from(get_len(b, pos)).ok()?;
            }
            let small = |n: u32| u16::try_from(n).ok();
            let (z, rel) = (get_line(b, pos), (get_line(b, pos), get_line(b, pos)));
            p.images.push(Placement {
                image_id: n[0],
                id: n[1],
                line,
                col: small(n[2])?,
                alt: flags & 1 != 0,
                cols: small(n[3])?,
                rows: small(n[4])?,
                src: [n[5], n[6], n[7], n[8]],
                offset: (small(n[9])?, small(n[10])?),
                z,
                virtual_: false,
                parent: (flags & 2 != 0).then_some((n[11], n[12])),
                rel,
            });
        }
        for _ in 0..get_len(b, pos) {
            b.get(*pos)?;
            let mut n = || u32::try_from(get_len(b, pos)).ok();
            p.numbers.push((n()?, n()?));
        }
        // Nothing more from an older version: every length is then 0.
        if get_len(b, pos) != 0 {
            let mut sets = [[National::None; 4]; 2];
            for set in sets.iter_mut().flatten() {
                *set = National::from_number(u8::try_from(get_len(b, pos)).ok()?);
            }
            p.national = Some(sets);
        }
        for _ in 0..get_len(b, pos) {
            b.get(*pos)?;
            p.wrapped.push(get_len(b, pos));
        }
        for _ in 0..get_len(b, pos) {
            b.get(*pos)?;
            let n = get_len(b, pos);
            p.modes.push((u16::try_from(n >> 1).ok()?, n & 1 != 0));
        }
        let tabs = get_len(b, pos);
        if tabs != 0 {
            let n = get_len(b, pos);
            if n > usize::from(u16::MAX) {
                return None;
            }
            let mut known = vec![false; n];
            for _ in 0..get_len(b, pos) {
                *known.get_mut(get_len(b, pos))? = true;
            }
            p.tabs = Some(Beyond {
                known,
                cleared: tabs == 2,
            });
        }
        for _ in 0..get_len(b, pos) {
            let line = get_len(b, pos);
            b.get(*pos)?;
            if line >= p.rows || (p.lines.len() + p.kept.len() + 1) * p.cols > MAX_CELLS {
                return None;
            }
            let mut cells = Vec::with_capacity(p.cols);
            *pos = decode_row(b, *pos, p.cols, Some(&mut cells), &mut link);
            p.kept.push((line, cells));
        }
        Some(p)
    }

    /// Make `t` the terminal the snapshot was taken of. Does nothing at another size: the
    /// output alone is right there, as far as it can be.
    fn apply(self, t: &mut Terminal) {
        if (self.cols, self.rows) != (t.term.columns(), t.term.screen_lines()) {
            return;
        }
        let alt = t.term.mode().contains(TermMode::ALT_SCREEN);
        if self.history.is_some() || self.lines.iter().any(|l| !l.0) {
            t.thaw(usize::MAX);
        }
        if let Some(want) = self.history {
            let limit = t.scrollback;
            let want = want.min(limit);
            let had = on_primary(&mut t.term, |term| {
                let g = term.grid_mut();
                let had = g.history_size();
                g.update_history(want);
                if want > had {
                    g.initialize_all();
                }
                g.update_history(limit);
                had
            });
            // Lines dropped keep the numbers of the lines after them; lines added are older.
            t.extra.evicted += had.saturating_sub(want) as u64;
            if alt {
                t.extra.main_history = want;
            }
            t.slack.changed();
        }
        let put = |g: &mut Grid<Cell>, line: i32, cells: &[Cell]| {
            if line < g.screen_lines() as i32
                && line >= -(g.history_size() as i32)
                && cells.len() == g.columns()
            {
                g[Line(line)][..].clone_from_slice(cells);
            }
        };
        if self.lines.iter().any(|l| l.0 != alt) {
            on_primary(&mut t.term, |term| {
                for (_, line, cells) in self.lines.iter().filter(|l| !l.0 && alt) {
                    put(term.grid_mut(), *line, cells);
                }
            });
        }
        for (_, line, cells) in self.lines.iter().filter(|l| l.0 == alt) {
            put(t.term.grid_mut(), *line, cells);
        }
        for (slot, c) in self.cursors {
            match (slot, c) {
                (Slot::Cursor, Some(c)) => t.term.grid_mut().cursor = c,
                (Slot::Saved, Some(c)) => t.term.grid_mut().saved_cursor = c,
                (Slot::Primary, Some(c)) if alt => {
                    on_primary(&mut t.term, |term| term.grid_mut().cursor = c);
                }
                (Slot::AltSaved, Some(c)) if !alt => {
                    t.mode_state.xt.alt_decsc = true;
                    on_alternate(t, |g| g.saved_cursor = c);
                }
                (Slot::Before47, c) if alt => t.mode_state.xt.alt_saved = c,
                _ => {}
            }
        }
        if let Some((origin, gl)) = self.saved {
            t.mode_state.xt.saved_origin = origin;
            t.mode_state.xt.saved_gl = gl;
        }
        if let Some(national) = self.national {
            t.mode_state.xt.saved_national = national;
        }
        if !self.wrapped.is_empty() && t.mode_state.xt.lr.is_some() {
            let mut rows = vec![false; self.rows];
            for y in self.wrapped {
                if let Some(w) = rows.get_mut(y) {
                    *w = true;
                }
            }
            t.mode_state.xt.wrapped = rows;
        }
        t.mode_state.xt.saved_modes = self.modes;
        if let Some(tabs) = self.tabs {
            t.mode_state.beyond = tabs;
            t.mode_state.trim_beyond();
        }
        if !self.kept.is_empty() && !alt {
            let mut grid = Grid::new(self.rows, self.cols, 0);
            for (line, cells) in &self.kept {
                put(&mut grid, *line as i32, cells);
            }
            t.mode_state.xt.alt_kept = Some(Box::new(grid));
        }
        if let Some(c) = self.repeat {
            t.parser.set_repeatable(c);
        }
        let top = t.top_abs();
        for mut p in self.images {
            if !p.alt {
                p.line += top;
            }
            t.gfx.restore_placement(p);
        }
        t.gfx.set_numbers(&self.numbers);
        t.view.full_damage = true;
    }
}

fn get_byte(b: &[u8], pos: &mut usize) -> Option<u8> {
    let v = b.get(*pos).copied();
    *pos += 1;
    v
}

fn put_line(o: &mut Vec<u8>, l: i32) {
    put_len(o, ((l << 1) ^ (l >> 31)) as u32 as usize);
}

fn get_line(b: &[u8], pos: &mut usize) -> i32 {
    let v = get_len(b, pos) as u32;
    (v >> 1) as i32 ^ -((v & 1) as i32)
}

/// Reach the alternate grid while the primary screen is active. Its cells are lost, as they
/// are whenever that screen is entered; the primary screen keeps its state.
pub(crate) fn on_alternate<R>(t: &mut Terminal, f: impl FnOnce(&mut Grid<Cell>) -> R) -> R {
    let term = &mut t.term;
    let saved = term.grid().saved_cursor.clone();
    let selection = term.selection.take();
    term.swap_alt();
    let r = f(term.grid_mut());
    term.swap_alt();
    term.grid_mut().saved_cursor = saved;
    term.selection = selection;
    r
}

/// Compare the rows of the active screens of `a` and `b`; `lines` gets those of `a` that differ.
fn diff_rows(a: &mut Rows<'_>, b: &mut Rows<'_>, alt: bool, p: &mut Patch) {
    if a.top() != b.top() {
        p.history = Some(-a.top() as usize);
    }
    let blank = vec![Cell::default(); a.grid.columns()];
    for l in a.top()..=a.bottom() {
        let row = a.row(l);
        let other = if l >= b.top() { b.row(l) } else { &blank[..] };
        if !row_eq(row, other) {
            p.lines.push((alt, l, row.to_vec()));
        }
    }
}

/// One cursor of two terminals; `None` where there is none.
type CursorPair = (Slot, Option<Cursor<Cell>>, Option<Cursor<Cell>>);

/// What to change in `b` to make it `a`: rows (`lines` of history at most), cursors and what DECSC
/// saved. Both have the same size and the same screen active.
pub(crate) fn diff(a: &mut Terminal, b: &mut Terminal, lines: usize) -> Patch {
    let mut p = Patch {
        cols: a.term.columns(),
        rows: a.term.screen_lines(),
        ..Patch::default()
    };
    let alt = a.term.mode().contains(TermMode::ALT_SCREEN);
    let mut cursors: Vec<CursorPair> = Vec::new();
    {
        let (cold_a, cold_b) = (&a.cold, &b.cold);
        let term_b = &mut b.term;
        on_primary(&mut a.term, |ta| {
            on_primary(term_b, |tb| {
                let mut ra = Rows::new(ta, Some(cold_a)).last(lines);
                let mut rb = Rows::new(tb, Some(cold_b)).last(lines);
                diff_rows(&mut ra, &mut rb, false, &mut p);
                if alt {
                    let of = |r: &Rows<'_>| Some(r.grid.cursor.clone());
                    cursors.push((Slot::Primary, of(&ra), of(&rb)));
                }
            });
        });
    }
    if alt {
        let (mut ra, mut rb) = (Rows::new(&a.term, None), Rows::new(&b.term, None));
        diff_rows(&mut ra, &mut rb, true, &mut p);
        cursors.push((
            Slot::Before47,
            a.mode_state.xt.alt_saved.clone(),
            b.mode_state.xt.alt_saved.clone(),
        ));
    } else if a.mode_state.xt.alt_decsc || b.mode_state.xt.alt_decsc {
        let of = |t: &mut Terminal| Some(on_alternate(t, |g| g.saved_cursor.clone()));
        cursors.push((Slot::AltSaved, of(a), of(b)));
    }
    let (ga, gb) = (a.term.grid(), b.term.grid());
    cursors.push((
        Slot::Saved,
        Some(ga.saved_cursor.clone()),
        Some(gb.saved_cursor.clone()),
    ));
    cursors.push((
        Slot::Cursor,
        Some(ga.cursor.clone()),
        Some(gb.cursor.clone()),
    ));
    for (slot, a, b) in cursors {
        let same = match (&a, &b) {
            (Some(a), Some(b)) => cursor_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !same {
            p.cursors.push((slot, a));
        }
    }
    let saved = |t: &Terminal| (t.mode_state.xt.saved_origin, t.mode_state.xt.saved_gl);
    if saved(a) != saved(b) {
        p.saved = Some(saved(a));
    }
    if a.mode_state.xt.saved_national != b.mode_state.xt.saved_national {
        p.national = Some(a.mode_state.xt.saved_national);
    }
    p
}

/// Screen rows that wrapped at the right margin.
fn wrapped_rows(t: &Terminal) -> Vec<usize> {
    let w = t.mode_state.xt.wrapped.iter().enumerate();
    w.filter_map(|(y, w)| w.then_some(y)).collect()
}

/// The rows of the alternate screen that mode 47 comes back to, without the blank ones.
fn kept_rows(t: &Terminal) -> Vec<KeptRow> {
    let Some(g) = &t.mode_state.xt.alt_kept else {
        return Vec::new();
    };
    let blank = Cell::default();
    (0..g.screen_lines())
        .map(|l| (l, &g[Line(l as i32)][..]))
        .filter(|(_, row)| !row.iter().all(|c| cell_eq(c, &blank)))
        .map(|(l, row)| (l, row.to_vec()))
        .collect()
}

/// The exact part for `output` (the bytes that rebuild `t` with `lines` lines of history, of which
/// there are `len`), empty when they do it all, and what to put at the end of `output`. `drawing`: the
/// ranges of `output` without image data, enough to rebuild the text. `check`: `snapshot.rs` wrote
/// something it was not sure of.
pub(crate) fn header(
    t: &mut Terminal,
    lines: usize,
    drawing: &[&[u8]],
    len: usize,
    check: bool,
) -> (Vec<u8>, Vec<u8>) {
    let mut p = Patch {
        cols: t.term.columns(),
        rows: t.term.screen_lines(),
        ..Patch::default()
    };
    if check {
        let mut scratch = Terminal::new(t.cols(), t.rows(), t.scrollback);
        scratch.set_replies(false);
        scratch.extra.graphemes = t.extra.graphemes;
        for part in drawing {
            for piece in part.chunks(256 << 10) {
                scratch.advance(piece);
                scratch.compact();
            }
        }
        let same_screen = |t: &Terminal| t.term.mode().contains(TermMode::ALT_SCREEN);
        if same_screen(&scratch) == same_screen(t) {
            p = diff(t, &mut scratch, lines);
            // The newest lines matter most.
            let over = p.lines.len().saturating_sub(MAX_CELLS / p.cols);
            p.lines.drain(..over);
        }
    }
    p.repeat = t.parser.repeatable();
    let (stored, top) = (t.first_stored_line(), t.top_abs());
    let first = stored.max(top.saturating_sub_unsigned(lines as u64));
    p.images = t.gfx.unanchored(first, top, p.rows);
    p.numbers = t.gfx.numbers();
    p.wrapped = wrapped_rows(t);
    p.modes = t.mode_state.xt.saved_modes.clone();
    // Tab stops other than the default are sent after a TBC 3 (`emit_tabs`).
    let sent = Beyond {
        known: Vec::new(),
        cleared: !t.mode_state.has_default_tabs(),
    };
    p.tabs = (t.mode_state.beyond != sent).then(|| t.mode_state.beyond.clone());
    p.kept = kept_rows(t);
    let mut end = Vec::new();
    let mut hidden = p.hidden(t.term.mode().contains(TermMode::ALT_SCREEN));
    if first > stored {
        hidden.push(OLDER);
    }
    if !hidden.is_empty() {
        end.extend_from_slice(HIDDEN);
        end.extend_from_slice(hidden.as_bytes());
        end.extend_from_slice(b"\x1b\\");
    }
    if p.is_empty() {
        return (Vec::new(), end);
    }
    let len = len + end.len();
    let mut raw = p.encode();
    while raw.len() > MAX_RAW && !p.lines.is_empty() {
        p.lines.drain(..p.lines.len().div_ceil(2));
        raw = p.encode();
    }
    let packed = lz4_flex::block::compress_prepend_size(&raw);
    let mut out = HEAD.to_vec();
    out.extend_from_slice(format!("{len};").as_bytes());
    out.extend_from_slice(B64.encode(packed).as_bytes());
    out.extend_from_slice(b"\x1b\\");
    (out, end)
}

/// Split a snapshot with an exact part into that part, the length of the output it covers and
/// the output.
fn split(bytes: &[u8]) -> Option<(Patch, usize, &[u8])> {
    let rest = bytes.strip_prefix(HEAD)?;
    let end = memchr::memchr(0x1b, rest)?;
    let output = rest[end..].strip_prefix(b"\x1b\\")?;
    let (len, data) = rest[..end].split_at(memchr::memchr(b';', &rest[..end])?);
    let len: usize = std::str::from_utf8(len).ok()?.parse().ok()?;
    let packed = B64.decode(&data[1..]).ok()?;
    let (size, packed) = lz4_flex::block::uncompressed_size(&packed).ok()?;
    if size > MAX_RAW || len > output.len() {
        return None;
    }
    let raw = lz4_flex::block::decompress(packed, size).ok()?;
    Some((Patch::decode(&raw)?, len, output))
}

/// Feeds a snapshot to a terminal, in pieces if the caller wants to release a lock in between.
///
/// ```
/// use lb_term::{SnapshotReader, Terminal};
/// let mut a = Terminal::new(20, 3, 100);
/// a.feed(b"one\r\ntwo");
/// let snapshot = a.snapshot();
/// let mut b = Terminal::new(20, 3, 100);
/// let mut r = SnapshotReader::new(&snapshot);
/// let mut events = Vec::new();
/// while r.step(&mut b, 4096, &mut events) {}
/// assert_eq!(b.text(true, None), a.text(true, None));
/// ```
pub struct SnapshotReader<'a> {
    rest: &'a [u8],
    /// The exact part, and the output left before it applies.
    patch: Option<(Patch, usize)>,
    /// The number its first line is to have.
    first: Option<i64>,
}

impl<'a> SnapshotReader<'a> {
    pub fn new(snapshot: &'a [u8]) -> SnapshotReader<'a> {
        let (rest, patch) = match split(snapshot) {
            Some((patch, len, output)) => (output, Some((patch, len))),
            None => (snapshot, None),
        };
        SnapshotReader {
            rest,
            patch,
            first: None,
        }
    }

    /// The first line gets the number `first`, as in the terminal the snapshot was taken of
    /// ([`Terminal::snapshot_first`]).
    pub fn at(mut self, first: i64) -> SnapshotReader<'a> {
        self.first = Some(first);
        self
    }

    /// Feed about `max` more bytes; events go to `out`. Returns whether there is more to feed.
    pub fn step(&mut self, t: &mut Terminal, max: usize, out: &mut Vec<TermEvent>) -> bool {
        let max = max.max(1);
        let n = match &mut self.patch {
            Some((_, left)) => {
                let n = max.min(*left);
                *left -= n;
                n
            }
            None => max.min(self.rest.len()),
        };
        let (now, rest) = self.rest.split_at(n);
        self.rest = rest;
        if self.patch.is_none()
            && let Some(first) = self.first.take()
        {
            t.set_top_line(t.top_line() + first);
        }
        if !now.is_empty() {
            t.feed_into(now, out);
        }
        if let Some((p, _)) = self.patch.take_if(|(_, left)| *left == 0) {
            let before = t.first_stored_line();
            p.apply(t);
            if let Some(first) = self.first.take() {
                // Lines that only this output makes, and which are gone again, have no number.
                let extra = t.first_stored_line() - before;
                t.set_top_line(t.top_line() - extra + first);
            }
        }
        !self.rest.is_empty() || self.patch.is_some()
    }
}

impl Terminal {
    /// Feed a [`snapshot`](Self::snapshot) (and any output appended to it) to a new or reset
    /// terminal of the same size: it is then in exactly the state of the terminal the
    /// snapshot was taken of. Feeding it as plain output ([`feed`](Self::feed)) comes as close
    /// as output can.
    pub fn feed_snapshot(&mut self, snapshot: &[u8]) -> Vec<TermEvent> {
        self.feed_snapshot_at(snapshot, 0)
    }

    /// The same, and the lines get the numbers they have there: `first` is that of the first one
    /// ([`snapshot_first`](Self::snapshot_first)).
    ///
    /// ```
    /// use lb_term::Terminal;
    /// let mut a = Terminal::new(20, 2, 100);
    /// a.feed(b"one\r\ntwo\r\nthree\r\nfour");
    /// let mut b = Terminal::new(20, 2, 100);
    /// b.feed_snapshot_at(&a.snapshot_last(1), a.snapshot_first(1));
    /// assert_eq!((b.first_abs_line(), b.top_line()), (1, a.top_line()));
    /// ```
    pub fn feed_snapshot_at(&mut self, snapshot: &[u8], first: i64) -> Vec<TermEvent> {
        let mut out = Vec::new();
        let mut r = SnapshotReader::new(snapshot).at(first);
        while r.step(self, usize::MAX, &mut out) {}
        out
    }

    /// The first difference between two terminals in anything a program or a user could notice,
    /// now or after more output; `None` when there is none. With `numbers`, absolute line
    /// numbers count too. For tests; needs `&mut` to look at both screens.
    #[doc(hidden)]
    pub fn difference(&mut self, other: &mut Terminal, numbers: bool) -> Option<String> {
        let (a, b) = (self, other);
        macro_rules! same {
            ($what:literal, $t:ident => $e:expr) => {{
                let of = |$t: &Terminal| $e;
                let (x, y) = (of(a), of(b));
                if x != y {
                    return Some(format!("{}: {x:?} / {y:?}", $what));
                }
            }};
        }
        same!("size", t => (t.cols(), t.rows()));
        same!("modes", t => *t.term.mode());
        same!("title", t => t.title.clone());
        same!("saved titles", t => t.mode_state.titles.clone());
        same!("modifyOtherKeys", t => t.extra.modify_other_keys);
        same!("cursor style", t => {
            let s = t.term.cursor_style();
            (s.shape, s.blinking)
        });
        same!("colours", t => {
            let c = t.term.colors();
            (0..259).filter_map(|i| c[i].map(|c| (i, c.r, c.g, c.b))).collect::<Vec<_>>()
        });
        same!("tab stops", t => t.mode_state.tabs.clone());
        same!("tab stops right of the screen", t => t.mode_state.beyond.clone());
        same!("scroll region", t => t.mode_state.scroll_region.clone());
        same!("charset in GL", t => t.mode_state.active_charset);
        same!("SGR pixels", t => t.mode_state.xt.sgr_pixels);
        same!("bidi modes", t => t.mode_state.xt.bidi);
        same!("left and right margins", t => (t.mode_state.xt.lrmm, t.mode_state.xt.lr));
        same!("rows wrapped at a margin", t => wrapped_rows(t));
        same!("reverse wraparound", t => {
            let xt = &t.mode_state.xt;
            (xt.rev_wrap, xt.rev_wrap_ext)
        });
        same!("ISO protection", t => t.mode_state.xt.iso);
        same!("national sets", t => {
            let xt = &t.mode_state.xt;
            (xt.nrc, xt.national, xt.translate, xt.special)
        });
        same!("saved modes", t => t.mode_state.xt.saved_modes.clone());
        same!("single shift", t => t.mode_state.xt.single_shift);
        same!("keyboard stacks", t => t.mode_state.xt.kbd.clone());
        same!("sixel display", t => t.gfx.sixel_display);
        same!("unfinished input", t => {
            let mut v = Vec::new();
            t.unfinished(&mut v);
            String::from_utf8_lossy(&v).into_owned()
        });
        same!("synchronized update", t => t.in_sync_update());
        if a.parser.repeatable().is_some() && !a.in_sync_update() {
            same!("repeatable char", t => t.parser.repeatable());
        }
        same!("history", t => t.history_size());
        let (kept, other) = (kept_rows(a), kept_rows(b));
        let same_row = |(x, y): (&KeptRow, &KeptRow)| x.0 == y.0 && row_eq(&x.1, &y.1);
        if kept.len() != other.len() || !kept.iter().zip(&other).all(same_row) {
            return Some(format!(
                "alternate screen kept: {} rows / {} rows",
                kept.len(),
                other.len()
            ));
        }
        let p = diff(a, b, usize::MAX);
        if let Some((alt, line, cells)) = p.lines.first() {
            let mut why = format!("line {line} (alternate: {alt}): {}", describe(cells));
            if *alt == b.term.mode().contains(TermMode::ALT_SCREEN) {
                let mut rows = b.rows_view();
                why.push_str(" / ");
                why.push_str(&describe(rows.row(*line)));
            }
            return Some(why);
        }
        if let Some((slot, c)) = p.cursors.first() {
            return Some(format!("{slot:?} cursor should be {c:?}"));
        }
        if let Some(s) = p.saved {
            return Some(format!("saved origin and charset should be {s:?}"));
        }
        if let Some(s) = p.national {
            return Some(format!("saved national sets should be {s:?}"));
        }
        if numbers {
            same!("line numbers", t => (t.first_abs_line(), t.top_abs(), t.first_stored_line()));
            same!("display offset", t => t.display_offset());
        }
        let images = |t: &Terminal| {
            let top = if numbers { 0 } else { t.top_abs() };
            let mut v: Vec<_> = t
                .gfx
                .placements()
                .iter()
                .map(|p| {
                    (
                        p.alt,
                        if p.alt { p.line } else { p.line - top },
                        p.col,
                        p.cols,
                        p.rows,
                    )
                })
                .collect();
            v.sort_unstable();
            v
        };
        same!("image numbers", t => t.gfx.numbers());
        let (x, y) = (images(a), images(b));
        (x != y).then(|| format!("images: {x:?} / {y:?}"))
    }

    /// REP after anything but the character it repeats is undefined, and a snapshot does not
    /// keep that character: drop it, so that two terminals can be compared (tests).
    #[doc(hidden)]
    pub fn forget_stale_repeat(&mut self) {
        self.parser.forget_stale_repeat();
    }

    /// See [`Processor::unfinished`](crate::vt::ansi::Processor::unfinished).
    pub(crate) fn unfinished(&self, out: &mut Vec<u8>) {
        let xt = &self.mode_state.xt;
        let request;
        let dcs = match &xt.rqss {
            // DECRQSS: the first bytes, and their count as far as it matters.
            Some((buf, n)) => {
                let n = usize::from(*n).min(buf.len() + 1);
                let mut r = b"\x1bP$q".to_vec();
                r.extend(buf.iter().chain(b"?").take(n));
                request = r;
                Some(&request[..])
            }
            None => self.gfx.unfinished_sixel(),
        };
        self.parser.unfinished(dcs, out);
    }
}

/// Cells that are not blank, for a failing test.
fn describe(row: &[Cell]) -> String {
    row.iter()
        .enumerate()
        .filter(|(_, c)| !cell_eq(c, &Cell::default()))
        .map(|(i, c)| {
            let mut s = format!("{i}:{:?}", c.c);
            if !c.flags.is_empty() {
                s.push_str(&format!("{:?}", c.flags));
            }
            if c.fg != Cell::default().fg || c.bg != Cell::default().bg {
                s.push_str(&format!("<{:?},{:?}>", c.fg, c.bg));
            }
            if let Some(z) = c.zerowidth().filter(|z| !z.is_empty()) {
                s.push_str(&format!("+{z:?}"));
            }
            s
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
#[path = "exact_tests.rs"]
mod tests;
