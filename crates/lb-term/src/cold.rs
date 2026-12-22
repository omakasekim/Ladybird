//! Compressed cold scrollback (footprint agent).
//!
//! alacritty keeps every history row as `cols` full cells (24 bytes each), so 10k lines of a
//! 160-column pane cost ~40 MB on each side (server and GUI). With cold scrollback alacritty's
//! own history is only [`HOT_LINES`] rows; rows about to be recycled from its full ring are
//! first packed into a compact byte encoding and LZ4-compressed in blocks of [`BATCH_ROWS`].
//! Blocks are decompressed on access: scrolling into them (the viewport's cold rows are decoded
//! into a small cache), search, text and snapshots.
//!
//! Archiving is O(1) on the parse thread: when a line feed at a full scrollback is about to
//! recycle the oldest hot row, `counting.rs` swaps that row out of alacritty's ring for a spare
//! one (`Cold::take_row`). Batches of [`BATCH_ROWS`] moved rows wait, uncompressed but readable,
//! until the terminal has had no new cold rows for [`QUIET`]; then one process-wide compressor
//! thread encodes and compresses them. During a flood most rows scroll out of the scrollback
//! before that and are never encoded, so feed speed is the hot speed, and memory during a
//! flood is at most what it was without cold scrollback.
//!
//! Row encoding: cells up to the last non-default one, each as its UTF-8 char; a cell whose
//! attributes or extras differ from the previous cell is preceded by `0xFF, mask` and the new
//! values (0xFF never occurs in UTF-8). Cold rows keep the width they had when archived; they
//! are padded or cut to the current width when read (they are not reflowed on resize).
//!
//! Known limits: a mouse selection cannot extend into cold rows (it is clamped to the hot top);
//! `select_all` covers the hot rows only. Search, text, block output and snapshots cover all.

use std::collections::VecDeque;
use std::sync::mpsc;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use alacritty_terminal::grid::{Dimensions, Row};
use alacritty_terminal::index::Line;
use alacritty_terminal::term::Term;
use alacritty_terminal::term::cell::{Cell, Flags, Hyperlink};
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};
use parking_lot::{Condvar, Mutex};

/// alacritty's history limit while cold scrollback is on.
pub(crate) const HOT_LINES: usize = 1024;
/// Rows per compressed block (also the archiving batch).
pub(crate) const BATCH_ROWS: usize = 128;
/// Rows are compressed once a terminal has had no new cold rows for this long.
const QUIET: Duration = Duration::from_millis(150);
/// Spare rows kept per terminal store.
const MAX_SPARES: usize = 2 * BATCH_ROWS;
/// Archive when a line feed comes this close to recycling an unsaved row.
pub(crate) const SAFETY: usize = 64;

const ESC: u8 = 0xFF;
const M_FG: u8 = 1;
const M_BG: u8 = 2;
const M_FLAGS: u8 = 4;
const M_EXTRA: u8 = 8;
/// The cell has no extra (after one that had).
const M_NO_EXTRA: u8 = 16;

/// Is cold scrollback on? Off by default: it cuts history memory ~4x but costs ~20-25% of
/// flood feed speed (see docs/agents/footprint-v4.md). `LB_COLD=1` turns it on.
pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("LB_COLD").is_ok_and(|v| v == "1"))
}

struct Block {
    first: i64,
    rows: u32,
    raw_len: u32,
    data: Box<[u8]>,
}

/// A batch of rows moved out of the grid, not compressed yet.
struct Batch {
    first: i64,
    rows: Vec<Row<Cell>>,
}

/// Compressed blocks and uncompressed batches of one terminal, shared with the compressor.
#[derive(Default)]
struct Store {
    blocks: VecDeque<Block>,
    raw: VecDeque<Batch>,
    /// Batches the compressor took and has not stored yet.
    inflight: usize,
    /// Rows before this line were trimmed or cleared.
    drop_before: i64,
    /// Emptied rows for reuse in the grid (the scroll that brings one in resets it).
    spares: Vec<Row<Cell>>,
    /// Compressed bytes held.
    bytes: usize,
    /// When rows last arrived (compression waits for [`QUIET`] after it).
    touched: Option<Instant>,
    /// Registered with the compressor thread.
    queued: bool,
}

impl Store {
    fn give_spares(&mut self, rows: Vec<Row<Cell>>) {
        let room = MAX_SPARES.saturating_sub(self.spares.len());
        self.spares.extend(rows.into_iter().take(room));
    }

    /// Drop everything before `drop_before`.
    fn cut(&mut self) {
        let c = self.drop_before;
        while let Some(b) = self.blocks.front() {
            if b.first + i64::from(b.rows) > c {
                break;
            }
            self.bytes -= b.data.len();
            self.blocks.pop_front();
        }
        while let Some(b) = self.raw.front() {
            if b.first + b.rows.len() as i64 > c {
                break;
            }
            if let Some(b) = self.raw.pop_front() {
                self.give_spares(b.rows);
            }
        }
    }
}

struct Shared {
    store: Mutex<Store>,
    done: Condvar,
}

impl Shared {
    /// Compress every waiting batch (any thread).
    fn compress(&self, enc: &mut Vec<u8>) {
        let batches: Vec<Batch> = {
            let mut st = self.store.lock();
            st.inflight += st.raw.len();
            st.raw.drain(..).collect()
        };
        if batches.is_empty() {
            return;
        }
        let n = batches.len();
        let mut made = Vec::with_capacity(n);
        let mut emptied = Vec::new();
        for b in batches {
            enc.clear();
            for r in &b.rows {
                encode_row(&r[..], enc);
            }
            made.push(Block {
                first: b.first,
                rows: b.rows.len() as u32,
                raw_len: enc.len() as u32,
                data: lz4_flex::block::compress(enc).into_boxed_slice(),
            });
            emptied.extend(b.rows);
        }
        let mut st = self.store.lock();
        st.inflight -= n;
        for b in made {
            if b.first + i64::from(b.rows) <= st.drop_before {
                continue;
            }
            st.bytes += b.data.len();
            let at = st.blocks.partition_point(|x| x.first < b.first);
            st.blocks.insert(at, b);
        }
        drop(st);
        // Freed, not kept as spares: output has paused, and spares are only worth their memory
        // during a flood (trimmed rows refill them then).
        drop(emptied);
        self.done.notify_all();
    }
}

/// The process-wide compressor thread, started on first use. It compresses a terminal's
/// batches once no rows have arrived for [`QUIET`] (during a flood, rows mostly scroll out of
/// the scrollback before that, so they are never compressed at all). With nothing waiting it
/// blocks on its channel: no wakeups while idle. `None` if it could not be started.
fn compressor() -> Option<&'static Mutex<mpsc::Sender<Arc<Shared>>>> {
    static TX: OnceLock<Option<Mutex<mpsc::Sender<Arc<Shared>>>>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Arc<Shared>>();
        std::thread::Builder::new()
            .name("lb-cold".into())
            .spawn(move || compressor_loop(&rx))
            .ok()
            .map(|_| Mutex::new(tx))
    })
    .as_ref()
}

fn compressor_loop(rx: &mpsc::Receiver<Arc<Shared>>) {
    let mut pending: Vec<Arc<Shared>> = Vec::new();
    let mut enc = Vec::new();
    loop {
        let now = Instant::now();
        let mut next: Option<Instant> = None;
        pending.retain(|sh| {
            if Arc::strong_count(sh) == 1 {
                return false; // the terminal is gone
            }
            let due = sh.store.lock().touched.map_or(now, |t| t + QUIET);
            if due <= now {
                sh.compress(&mut enc);
            }
            let mut st = sh.store.lock();
            if st.raw.is_empty() {
                st.queued = false;
                return false;
            }
            let due = st.touched.map_or(now, |t| t + QUIET).max(now);
            next = Some(next.map_or(due, |n| n.min(due)));
            true
        });
        let got = match next {
            None => rx.recv().ok(),
            Some(d) => match rx.recv_timeout(d.saturating_duration_since(Instant::now())) {
                Ok(sh) => Some(sh),
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => None,
            },
        };
        match got {
            Some(sh) => {
                if !pending.iter().any(|p| Arc::ptr_eq(p, &sh)) {
                    pending.push(sh);
                }
            }
            None => return,
        }
    }
}

/// The cold store of one terminal (primary screen only).
pub(crate) struct Cold {
    /// Max cold rows kept (0 = cold scrollback off).
    pub limit: usize,
    /// Archive when the evicted-line counter (abs line of the oldest hot row) plus the rows
    /// about to scroll reaches this (u64::MAX when off).
    pub archive_at: u64,
    /// alacritty's history limit.
    pub max_hot: usize,
    shared: Arc<Shared>,
    /// (first line, rows) of every batch handed to the store, oldest first.
    segs: VecDeque<(i64, usize)>,
    /// Rows being collected (not in the store yet).
    local: Vec<Row<Cell>>,
    local_first: i64,
    /// Spare rows for `take_row`.
    spares: Vec<Row<Cell>>,
    /// Rows stored (segs + local).
    rows: usize,
    /// Bumped on every change (view caches compare it).
    pub version: u64,
    /// Viewport scrolled into cold rows: absolute line shown at viewport row 0.
    pub anchor: Option<i64>,
}

impl Cold {
    /// `scrollback`: the terminal's total history limit. Cold is used when it is big enough.
    pub fn new(scrollback: usize, on: bool) -> Cold {
        let on = on && scrollback >= HOT_LINES + 8 * BATCH_ROWS;
        Cold {
            // Batches are dropped whole: keep the total within half a batch of `scrollback`.
            limit: if on {
                scrollback - HOT_LINES + BATCH_ROWS / 2
            } else {
                0
            },
            archive_at: if on { 0 } else { u64::MAX },
            max_hot: if on { HOT_LINES } else { scrollback },
            shared: Arc::new(Shared {
                store: Mutex::new(Store::default()),
                done: Condvar::new(),
            }),
            segs: VecDeque::new(),
            local: Vec::new(),
            local_first: 0,
            spares: Vec::new(),
            rows: 0,
            version: 0,
            anchor: None,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.rows == 0
    }

    /// Oldest stored absolute line (meaningless when empty).
    pub fn first_abs(&self) -> i64 {
        self.segs.front().map_or(self.local_first, |s| s.0)
    }

    /// Absolute line after the newest stored row.
    pub fn end_abs(&self) -> i64 {
        if !self.local.is_empty() {
            self.local_first + self.local.len() as i64
        } else {
            self.segs
                .back()
                .map_or(self.local_first, |s| s.0 + s.1 as i64)
        }
    }

    /// Bytes held (compressed blocks, rows not compressed yet, spare rows), for reports.
    pub fn heap_bytes(&self) -> usize {
        let row = |r: &Row<Cell>| r.len() * std::mem::size_of::<Cell>();
        let st = self.shared.store.lock();
        st.bytes
            + st.spares.iter().map(row).sum::<usize>()
            + st.raw.iter().flat_map(|b| &b.rows).map(row).sum::<usize>()
            + self.local.iter().map(row).sum::<usize>()
            + self.spares.iter().map(row).sum::<usize>()
    }

    /// Compress everything now, on this thread (tests, reports).
    pub fn compact(&mut self) {
        self.flush();
        self.shared.compress(&mut Vec::new());
        self.spares.clear();
        let mut st = self.shared.store.lock();
        st.spares = Vec::new();
    }

    pub fn clear(&mut self) {
        let end = self.end_abs();
        self.flush();
        {
            let mut st = self.shared.store.lock();
            st.drop_before = st.drop_before.max(end);
            st.cut();
        }
        self.segs.clear();
        self.rows = 0;
        self.local_first = end;
        self.anchor = None;
        self.version += 1;
        if self.limit > 0 {
            self.archive_at = 0;
        }
    }

    /// Hand the collected rows to the store (and the store to the compressor).
    fn flush(&mut self) {
        if self.local.is_empty() {
            return;
        }
        let rows = std::mem::replace(&mut self.local, Vec::with_capacity(BATCH_ROWS));
        let first = self.local_first;
        let n = rows.len();
        self.segs.push_back((first, n));
        self.local_first = first + n as i64;
        let register = {
            let mut st = self.shared.store.lock();
            st.raw.push_back(Batch { first, rows });
            st.touched = Some(Instant::now());
            if self.spares.len() < BATCH_ROWS && !st.spares.is_empty() {
                let at = st.spares.len().saturating_sub(BATCH_ROWS);
                // pop() then yields the rows in the order they left the grid (measured
                // faster: the same order as alacritty's own ring).
                self.spares.extend(st.spares.drain(at..).rev());
            }
            !std::mem::replace(&mut st.queued, true)
        };
        if register && !self.wake() {
            self.shared.store.lock().queued = false;
            self.shared.compress(&mut Vec::new());
        }
        self.trim();
    }

    /// Hand this terminal to the compressor thread.
    fn wake(&mut self) -> bool {
        compressor().is_some_and(|tx| tx.lock().send(self.shared.clone()).is_ok())
    }

    fn push_raw(&mut self, abs: i64, row: Row<Cell>) {
        if !self.local.is_empty() && abs != self.end_abs() {
            self.flush();
        }
        if self.local.is_empty() {
            self.local_first = abs;
        }
        self.local.push(row);
        self.rows += 1;
        self.version += 1;
        if self.local.len() >= BATCH_ROWS {
            self.flush();
        }
    }

    /// Save a copy of `row` (absolute line `abs`).
    pub fn push_row(&mut self, abs: i64, row: &[Cell]) {
        self.push_raw(abs, Row::from_vec(row.to_vec(), row.len()));
    }

    /// Take the grid row of absolute line `abs` (about to be recycled) without copying it: a
    /// spare row of the same width goes into the grid in its place (the scroll resets it).
    #[inline]
    pub fn take_row(&mut self, abs: i64, row: &mut Row<Cell>) {
        let cols = row.len();
        let mut spare = loop {
            match self.spares.pop() {
                Some(s) if s.len() == cols => break s,
                Some(_) => {}
                None => break Row::new(cols),
            }
        };
        std::mem::swap(row, &mut spare);
        self.push_raw(abs, spare);
    }

    /// Drop the oldest batches beyond the limit.
    pub fn trim(&mut self) {
        let mut cut = None;
        while self.rows > self.limit {
            match self.segs.pop_front() {
                Some((first, n)) => {
                    self.rows -= n;
                    cut = Some(first + n as i64);
                }
                None => {
                    // Only collected rows are left (a limit below one batch).
                    self.local.clear();
                    self.rows = 0;
                    cut = Some(self.local_first);
                }
            }
            self.version += 1;
        }
        if let Some(c) = cut {
            let mut st = self.shared.store.lock();
            st.drop_before = st.drop_before.max(c);
            st.cut();
        }
    }

    /// Call `f(abs, cells)` for every stored row in `from..to` (absolute, `to` exclusive),
    /// oldest first, cells padded or cut to `cols`. Lines in gaps are skipped.
    pub fn rows(&self, from: i64, to: i64, cols: usize, mut f: impl FnMut(i64, &[Cell])) {
        if self.rows == 0 || from >= to {
            return;
        }
        let from = from.max(self.first_abs());
        let mut cells: Vec<Cell> = Vec::with_capacity(cols);
        let mut raw = Vec::new();
        {
            let mut st = self.shared.store.lock();
            while st.inflight > 0 {
                self.shared.done.wait(&mut st);
            }
            // Blocks are older than the waiting batches.
            for b in &st.blocks {
                let end = b.first + i64::from(b.rows);
                if end <= from || b.first >= to {
                    continue;
                }
                raw.clear();
                raw.resize(b.raw_len as usize, 0);
                if lz4_flex::block::decompress_into(&b.data, &mut raw).is_err() {
                    continue;
                }
                let mut pos = 0;
                let mut link: Option<Hyperlink> = None;
                for abs in b.first..end.min(to) {
                    let want = abs >= from;
                    pos = decode_row(&raw, pos, cols, want.then_some(&mut cells), &mut link);
                    if want {
                        f(abs, &cells);
                    }
                }
            }
            for b in &st.raw {
                visit_rows(b.first, &b.rows, from, to, cols, &mut cells, &mut f);
            }
        }
        visit_rows(
            self.local_first,
            &self.local,
            from,
            to,
            cols,
            &mut cells,
            &mut f,
        );
    }

    /// Decode rows `from..to` into `out` (one Vec per line, blank rows for gaps).
    pub fn decode_range(&self, from: i64, to: i64, cols: usize, out: &mut Vec<Vec<Cell>>) {
        out.clear();
        let n = (to - from).max(0) as usize;
        out.resize_with(n, || vec![Cell::default(); cols]);
        self.rows(from, to, cols, |abs, cells| {
            let i = (abs - from) as usize;
            out[i].clear();
            out[i].extend_from_slice(cells);
        });
    }
}

fn visit_rows(
    first: i64,
    rows: &[Row<Cell>],
    from: i64,
    to: i64,
    cols: usize,
    cells: &mut Vec<Cell>,
    f: &mut impl FnMut(i64, &[Cell]),
) {
    for (i, r) in rows.iter().enumerate() {
        let abs = first + i as i64;
        if abs >= from && abs < to {
            fit(&r[..], cols, cells);
            f(abs, cells);
        }
    }
}

/// `row` padded or cut to `cols` cells, like a decoded row.
fn fit(row: &[Cell], cols: usize, out: &mut Vec<Cell>) {
    out.clear();
    out.extend_from_slice(&row[..row.len().min(cols)]);
    let wrap = row
        .last()
        .is_some_and(|c| c.flags.contains(Flags::WRAPLINE));
    if row.len() > cols {
        if let Some(last) = out.last_mut()
            && last.flags.contains(Flags::WIDE_CHAR)
        {
            last.flags.remove(Flags::WIDE_CHAR);
            last.c = ' ';
        }
    } else if wrap && let Some(last) = out.last_mut() {
        last.flags.remove(Flags::WRAPLINE);
    }
    out.resize(cols, Cell::default());
    if wrap && let Some(last) = out.last_mut() {
        last.flags.insert(Flags::WRAPLINE);
    }
}

/// Save hot history rows to `cold` so that every row up to absolute line `upto` (exclusive)
/// is archived, plus the rest of the block. `evicted` is the absolute line of the oldest hot
/// row. Rows already recycled (a gap) are skipped.
pub(crate) fn archive<T>(term: &Term<T>, evicted: u64, cold: &mut Cold, upto: u64) {
    let grid = term.grid();
    let hist = grid.history_size() as i64;
    let hot_first = evicted as i64;
    let top = hot_first + hist; // abs line of screen row 0
    let mut abs = if cold.is_empty() {
        hot_first
    } else {
        cold.end_abs().max(hot_first)
    };
    let end = (upto as i64).max(abs + BATCH_ROWS as i64).min(top);
    while abs < end {
        cold.push_row(abs, &grid[Line((abs - top) as i32)][..]);
        abs += 1;
    }
    cold.trim();
    cold.archive_at = (abs as u64).saturating_sub(SAFETY as u64);
}

// ---- row encoding ----------------------------------------------------------------------

fn put_color(out: &mut Vec<u8>, c: Color) {
    match c {
        Color::Named(n) => {
            out.push(0);
            out.extend_from_slice(&(n as u16).to_le_bytes());
        }
        Color::Spec(Rgb { r, g, b }) => out.extend_from_slice(&[1, r, g, b]),
        Color::Indexed(i) => out.extend_from_slice(&[2, i]),
    }
}

fn named(n: u16) -> NamedColor {
    use NamedColor::*;
    const LOW: [NamedColor; 16] = [
        Black,
        Red,
        Green,
        Yellow,
        Blue,
        Magenta,
        Cyan,
        White,
        BrightBlack,
        BrightRed,
        BrightGreen,
        BrightYellow,
        BrightBlue,
        BrightMagenta,
        BrightCyan,
        BrightWhite,
    ];
    const HIGH: [NamedColor; 16] = [
        Foreground,
        Background,
        Cursor,
        DimBlack,
        DimRed,
        DimGreen,
        DimYellow,
        DimBlue,
        DimMagenta,
        DimCyan,
        DimWhite,
        BrightForeground,
        DimForeground,
        Foreground,
        Foreground,
        Foreground,
    ];
    match n {
        0..=15 => LOW[n as usize],
        256..=268 => HIGH[(n - 256) as usize],
        _ => Foreground,
    }
}

fn get_color(b: &[u8], pos: &mut usize) -> Color {
    let kind = b.get(*pos).copied().unwrap_or(0);
    *pos += 1;
    match kind {
        1 => {
            let c = Color::Spec(Rgb {
                r: b.get(*pos).copied().unwrap_or(0),
                g: b.get(*pos + 1).copied().unwrap_or(0),
                b: b.get(*pos + 2).copied().unwrap_or(0),
            });
            *pos += 3;
            c
        }
        2 => {
            let c = Color::Indexed(b.get(*pos).copied().unwrap_or(0));
            *pos += 1;
            c
        }
        _ => {
            let n = u16::from_le_bytes([
                b.get(*pos).copied().unwrap_or(0),
                b.get(*pos + 1).copied().unwrap_or(0),
            ]);
            *pos += 2;
            Color::Named(named(n))
        }
    }
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    let n = s.len().min(u16::MAX as usize);
    out.extend_from_slice(&(n as u16).to_le_bytes());
    out.extend_from_slice(&s.as_bytes()[..n]);
}

fn get_str<'a>(b: &'a [u8], pos: &mut usize) -> &'a str {
    let n = u16::from_le_bytes([
        b.get(*pos).copied().unwrap_or(0),
        b.get(*pos + 1).copied().unwrap_or(0),
    ]) as usize;
    *pos += 2;
    let end = (*pos + n).min(b.len());
    let s = std::str::from_utf8(&b[(*pos).min(end)..end]).unwrap_or("");
    *pos = end;
    s
}

#[inline(always)]
fn is_default(c: &Cell) -> bool {
    c.c == ' '
        && c.flags.is_empty()
        && c.extra.is_none()
        && matches!(c.bg, Color::Named(NamedColor::Background))
        && matches!(c.fg, Color::Named(NamedColor::Foreground))
}

/// Encode one row: u16 cell count, then the cells.
pub(crate) fn encode_row(row: &[Cell], out: &mut Vec<u8>) {
    // Trailing default cells are not stored.
    let mut n = row.len();
    while n > 0 && is_default(&row[n - 1]) {
        n -= 1;
    }
    out.reserve(n + 2);
    out.extend_from_slice(&(n as u16).to_le_bytes());
    let mut pfg = Color::Named(NamedColor::Foreground);
    let mut pbg = Color::Named(NamedColor::Background);
    let mut pflags = Flags::empty();
    let mut pextra: Option<&std::sync::Arc<alacritty_terminal::term::cell::CellExtra>> = None;
    let row = &row[..n];
    let mut i = 0;
    while i < n {
        // Hot loop: a run of cells with the same pen, no extras, ASCII: one byte each.
        if pextra.is_none() {
            let start = i;
            let default_pen = pflags.is_empty()
                && matches!(pfg, Color::Named(NamedColor::Foreground))
                && matches!(pbg, Color::Named(NamedColor::Background));
            if default_pen {
                // The common case, with constant patterns (single compares).
                while i < n {
                    let c = &row[i];
                    if !(c.c.is_ascii()
                        && c.extra.is_none()
                        && c.flags.is_empty()
                        && matches!(c.fg, Color::Named(NamedColor::Foreground))
                        && matches!(c.bg, Color::Named(NamedColor::Background)))
                    {
                        break;
                    }
                    i += 1;
                }
            }
            while i < n {
                let c = &row[i];
                if !(c.c.is_ascii()
                    && c.extra.is_none()
                    && c.flags == pflags
                    && c.fg == pfg
                    && c.bg == pbg)
                {
                    break;
                }
                i += 1;
            }
            if i > start {
                out.extend(row[start..i].iter().map(|c| c.c as u8));
                if i == n {
                    break;
                }
            }
        }
        let c = &row[i];
        i += 1;
        let mut mask = 0;
        if c.fg != pfg {
            mask |= M_FG;
        }
        if c.bg != pbg {
            mask |= M_BG;
        }
        if c.flags != pflags {
            mask |= M_FLAGS;
        }
        let same_extra = match (&c.extra, pextra) {
            (None, None) => true,
            (Some(x), Some(y)) => std::sync::Arc::ptr_eq(x, y) || **x == **y,
            _ => false,
        };
        if !same_extra {
            mask |= if c.extra.is_some() {
                M_EXTRA
            } else {
                M_NO_EXTRA
            };
        }
        if mask != 0 {
            out.push(ESC);
            out.push(mask);
            if mask & M_FG != 0 {
                put_color(out, c.fg);
            }
            if mask & M_BG != 0 {
                put_color(out, c.bg);
            }
            if mask & M_FLAGS != 0 {
                out.extend_from_slice(&c.flags.bits().to_le_bytes());
            }
            if mask & M_EXTRA != 0 {
                let z = c.zerowidth().unwrap_or(&[]);
                let zn = z.len().min(255);
                out.push(zn as u8);
                for ch in &z[..zn] {
                    let mut b = [0; 4];
                    out.extend_from_slice(ch.encode_utf8(&mut b).as_bytes());
                }
                match c.underline_color() {
                    Some(u) => {
                        out.push(1);
                        put_color(out, u);
                    }
                    None => out.push(0),
                }
                match c.hyperlink() {
                    Some(h) => {
                        out.push(1);
                        put_str(out, h.id());
                        put_str(out, h.uri());
                    }
                    None => out.push(0),
                }
            }
            pfg = c.fg;
            pbg = c.bg;
            pflags = c.flags;
            pextra = c.extra.as_ref();
        }
        if c.c.is_ascii() {
            out.push(c.c as u8);
        } else {
            let mut b = [0; 4];
            out.extend_from_slice(c.c.encode_utf8(&mut b).as_bytes());
        }
    }
}

fn get_char(b: &[u8], pos: &mut usize) -> char {
    let Some(&lead) = b.get(*pos) else {
        return ' ';
    };
    let len = match lead {
        0x00..=0x7F => 1,
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        _ => 4,
    };
    let end = (*pos + len).min(b.len());
    let c = std::str::from_utf8(&b[*pos..end])
        .ok()
        .and_then(|s| s.chars().next())
        .unwrap_or(' ');
    *pos = end;
    c
}

/// Decode the row at `pos`; returns the position after it. With `out`, the cells (padded or
/// cut to `cols`) replace its contents; without, the row is skipped (still parsed).
fn decode_row(
    b: &[u8],
    mut pos: usize,
    cols: usize,
    mut out: Option<&mut Vec<Cell>>,
    link: &mut Option<Hyperlink>,
) -> usize {
    let n = u16::from_le_bytes([
        b.get(pos).copied().unwrap_or(0),
        b.get(pos + 1).copied().unwrap_or(0),
    ]) as usize;
    pos += 2;
    if let Some(o) = out.as_deref_mut() {
        o.clear();
    }
    let mut cur = Cell::default();
    for _ in 0..n {
        if pos >= b.len() {
            break;
        }
        if b[pos] == ESC {
            let mask = b.get(pos + 1).copied().unwrap_or(0);
            pos += 2;
            if mask & M_FG != 0 {
                cur.fg = get_color(b, &mut pos);
            }
            if mask & M_BG != 0 {
                cur.bg = get_color(b, &mut pos);
            }
            if mask & M_FLAGS != 0 {
                let bits = u16::from_le_bytes([
                    b.get(pos).copied().unwrap_or(0),
                    b.get(pos + 1).copied().unwrap_or(0),
                ]);
                pos += 2;
                cur.flags = Flags::from_bits_truncate(bits);
            }
            if mask & M_NO_EXTRA != 0 {
                cur.extra = None;
            }
            if mask & M_EXTRA != 0 {
                let mut c = Cell::default();
                let zn = b.get(pos).copied().unwrap_or(0);
                pos += 1;
                for _ in 0..zn {
                    let z = get_char(b, &mut pos);
                    if out.is_some() {
                        c.push_zerowidth(z);
                    }
                }
                if b.get(pos).copied().unwrap_or(0) == 1 {
                    pos += 1;
                    let u = get_color(b, &mut pos);
                    c.set_underline_color(Some(u));
                } else {
                    pos += 1;
                }
                if b.get(pos).copied().unwrap_or(0) == 1 {
                    pos += 1;
                    let id = get_str(b, &mut pos);
                    let uri = get_str(b, &mut pos);
                    let h = match link.as_ref() {
                        Some(l) if l.id() == id && l.uri() == uri => l.clone(),
                        _ => {
                            let h = Hyperlink::new(Some(id), uri.to_owned());
                            *link = Some(h.clone());
                            h
                        }
                    };
                    c.set_hyperlink(Some(h));
                } else {
                    pos += 1;
                }
                cur.extra = c.extra;
            }
        }
        cur.c = get_char(b, &mut pos);
        if let Some(o) = out.as_deref_mut()
            && o.len() < cols
        {
            o.push(cur.clone());
        }
    }
    let wrap = n > 0 && cur.flags.contains(Flags::WRAPLINE);
    if let Some(o) = out {
        if wrap && let Some(last) = o.last_mut() {
            last.flags.remove(Flags::WRAPLINE);
        }
        if n > cols
            && let Some(last) = o.last_mut()
            && last.flags.contains(Flags::WIDE_CHAR)
        {
            // Cut through a wide char: its spacer is gone.
            last.flags.remove(Flags::WIDE_CHAR);
            last.c = ' ';
        }
        o.resize(cols, Cell::default());
        if wrap && let Some(last) = o.last_mut() {
            last.flags.insert(Flags::WRAPLINE);
        }
    }
    pos
}
