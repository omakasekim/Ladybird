//! In-process PTY-like driver for `lb_term::Terminal`.
//!
//! [`Vt::w`] is the program writing to the PTY; every [`TermEvent::Reply`] the terminal produces
//! is appended to an input buffer, which [`Vt::read`] hands back to the program, exactly what a
//! server pane does with the PTY master. Coordinates are 1-based (x = column, y = row), like the
//! escape sequences and like esctest.

use lb_term::alacritty_terminal::grid::Dimensions;
use lb_term::{CellFlags, CellView, Color, TermEvent, Terminal};

pub struct Vt {
    pub t: Terminal,
    /// Bytes the terminal wrote back (what the program would read from the PTY).
    input: Vec<u8>,
    /// Non-reply events since the last [`Vt::events`].
    events: Vec<TermEvent>,
}

impl Default for Vt {
    fn default() -> Self {
        Vt::new()
    }
}

impl Vt {
    /// 80x24 with 1000 lines of scrollback (esctest's default geometry).
    pub fn new() -> Vt {
        Vt::sized(80, 24)
    }

    pub fn sized(cols: u16, rows: u16) -> Vt {
        Vt {
            t: Terminal::new(cols, rows, 1000),
            input: Vec::new(),
            events: Vec::new(),
        }
    }

    /// The program writes `bytes` to the terminal.
    pub fn w(&mut self, bytes: impl AsRef<[u8]>) -> &mut Vt {
        let mut out = Vec::new();
        self.t.feed_into(bytes.as_ref(), &mut out);
        self.collect(out);
        self
    }

    fn collect(&mut self, out: Vec<TermEvent>) {
        for e in out {
            match e {
                TermEvent::Reply(r) => self.input.extend_from_slice(&r),
                e => self.events.push(e),
            }
        }
    }

    /// End a pending synchronized update now (as the 150 ms timeout would).
    pub fn flush_sync(&mut self) {
        let out = self.t.flush_sync();
        self.collect(out);
    }

    /// Everything the terminal has answered since the last read.
    pub fn read(&mut self) -> String {
        let s = String::from_utf8_lossy(&self.input).into_owned();
        self.input.clear();
        s
    }

    /// Discard pending answers, write `q`, return the answer.
    pub fn query(&mut self, q: impl AsRef<[u8]>) -> String {
        self.input.clear();
        self.w(q);
        self.read()
    }

    /// Non-reply events (title, bell, clipboard...) since the last call.
    pub fn events(&mut self) -> Vec<TermEvent> {
        std::mem::take(&mut self.events)
    }

    pub fn cols(&self) -> usize {
        self.t.term().columns()
    }

    pub fn rows(&self) -> usize {
        self.t.term().screen_lines()
    }

    /// Cursor position from the grid, 1-based, absolute (ignores DECOM).
    pub fn cursor(&self) -> (usize, usize) {
        let p = self.t.term().grid().cursor.point;
        (p.column.0 + 1, (p.line.0 + 1) as usize)
    }

    /// Cursor position as the program sees it: `CSI 6 n` round trip, parsed.
    pub fn cpr(&mut self) -> (usize, usize) {
        let r = self.query("\x1b[6n");
        parse_cpr(&r).unwrap_or_else(|| panic!("bad CPR reply {r:?}"))
    }

    /// Wrap pending (the cursor sits past the last column's glyph, DECAWM "last column flag").
    pub fn pending_wrap(&self) -> bool {
        self.t.term().grid().cursor.input_needs_wrap
    }

    /// Assert the cursor via the grid and via CPR (when DECOM is off they agree).
    #[track_caller]
    pub fn assert_cursor(&mut self, x: usize, y: usize) {
        let g = self.cursor();
        assert_eq!(g, (x, y), "cursor (x, y) from grid\n{}", self.dump());
        if !self.t.mode().contains(lb_term::TermMode::ORIGIN) {
            let c = self.cpr();
            assert_eq!(c, (x, y), "cursor (x, y) from CPR\n{}", self.dump());
        }
    }

    /// The cell at (x, y).
    pub fn cell(&self, x: usize, y: usize) -> CellView {
        self.t
            .row(y - 1)
            .nth(x - 1)
            .unwrap_or_else(|| panic!("no cell at ({x}, {y})"))
    }

    /// Character at (x, y); `'\0'` for the spacer half of a wide char.
    pub fn ch(&self, x: usize, y: usize) -> char {
        let c = self.cell(x, y);
        if c.flags.contains(CellFlags::WIDE_CHAR_SPACER) {
            '\0'
        } else {
            c.c
        }
    }

    /// Zero-width chars stacked on (x, y).
    pub fn zw(&self, x: usize, y: usize) -> Vec<char> {
        self.t
            .cell_extra(y - 1, x - 1)
            .map(|e| e.zerowidth)
            .unwrap_or_default()
    }

    /// Row `y` exactly as wide as the screen; wide-char spacers are skipped (so the string has
    /// one char per glyph), zero-width marks are appended to their base.
    pub fn line(&self, y: usize) -> String {
        self.span(1, self.cols(), y)
    }

    fn span(&self, x1: usize, x2: usize, y: usize) -> String {
        let mut s = String::new();
        for x in x1..=x2 {
            let c = self.cell(x, y);
            if c.flags.contains(CellFlags::WIDE_CHAR_SPACER) {
                continue;
            }
            // alacritty stores '\t' in blank cells a tab moved over (for copying); a program
            // cannot observe it, so read it as the blank it is.
            s.push(if c.c == '\t' { ' ' } else { c.c });
            if c.has_extra {
                s.extend(self.zw(x, y));
            }
        }
        s
    }

    /// Rows `y1..=y2`, columns `x1..=x2` (inclusive).
    pub fn rect(&self, x1: usize, y1: usize, x2: usize, y2: usize) -> Vec<String> {
        (y1..=y2).map(|y| self.span(x1, x2, y)).collect()
    }

    /// esctest's `AssertScreenCharsInRectEqual`. Blank cells are `' '`.
    #[track_caller]
    pub fn assert_rect(&self, x1: usize, y1: usize, x2: usize, y2: usize, want: &[&str]) {
        let got = self.rect(x1, y1, x2, y2);
        let want: Vec<String> = want.iter().map(|s| s.to_string()).collect();
        assert_eq!(got, want, "rect ({x1},{y1})-({x2},{y2})\n{}", self.dump());
    }

    /// Whole screen, trailing blanks trimmed.
    pub fn screen(&self) -> Vec<String> {
        (1..=self.rows())
            .map(|y| self.line(y).trim_end().to_owned())
            .collect()
    }

    /// Assert the first rows of the screen (trailing blanks trimmed); rows not listed must be
    /// blank.
    #[track_caller]
    pub fn assert_screen(&self, want: &[&str]) {
        let got = self.screen();
        let mut w: Vec<String> = want.iter().map(|s| s.trim_end().to_owned()).collect();
        w.resize(got.len(), String::new());
        assert_eq!(got, w, "screen\n{}", self.dump());
    }

    /// Human-readable screen + cursor, for failure messages.
    pub fn dump(&self) -> String {
        let (x, y) = self.cursor();
        let mut s = format!(
            "--- {}x{} cursor ({x},{y}) wrap={} ---\n",
            self.cols(),
            self.rows(),
            self.pending_wrap()
        );
        for (i, l) in self.screen().iter().enumerate() {
            if !l.is_empty() {
                s.push_str(&format!("{:>2}|{l}\n", i + 1));
            }
        }
        s
    }

    /// DECRQM for an ANSI (`private = false`) or DEC private mode: the `Ps` of the
    /// `CSI [?] mode ; Ps $ y` reply (0 not recognized, 1 set, 2 reset, 3 permanently set,
    /// 4 permanently reset).
    #[track_caller]
    pub fn decrqm(&mut self, mode: u32, private: bool) -> u8 {
        let q = if private { "?" } else { "" };
        let r = self.query(format!("\x1b[{q}{mode}$p"));
        let prefix = format!("\x1b[{q}{mode};");
        let rest = r
            .strip_prefix(&prefix)
            .and_then(|s| s.strip_suffix("$y"))
            .unwrap_or_else(|| panic!("bad DECRQM reply {r:?} for {q}{mode}"));
        rest.parse()
            .unwrap_or_else(|_| panic!("bad DECRQM value {r:?}"))
    }

    /// Foreground of (x, y).
    pub fn fg(&self, x: usize, y: usize) -> Color {
        self.cell(x, y).fg
    }

    pub fn bg(&self, x: usize, y: usize) -> Color {
        self.cell(x, y).bg
    }

    pub fn flags(&self, x: usize, y: usize) -> CellFlags {
        self.cell(x, y).flags
    }
}

/// Parse `CSI row ; col R` into (x, y).
pub fn parse_cpr(r: &str) -> Option<(usize, usize)> {
    let body = r.strip_prefix("\x1b[")?.strip_suffix('R')?;
    let (row, col) = body.split_once(';')?;
    Some((col.parse().ok()?, row.parse().ok()?))
}

/// Every reply must be fixed-format: ESC, BEL and printable ASCII only, no CR/LF
/// (docs/SECURITY.md "Terminal replies").
pub fn reply_is_safe(r: &str) -> bool {
    r.bytes()
        .all(|b| b == 0x1b || b == 0x07 || (0x20..0x7f).contains(&b))
}
