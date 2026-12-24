//! The diff area: monospace code on tinted rows, line numbers, changed words, sideways
//! scrolling and the rows between hunks.

use super::diff::{FileDiff, LineKind};
use super::lex::Tok;
use super::rows::TAB;
use super::{Mode, ReviewView, Row};
use crate::chrome::Ctx;
use crate::chrome::style::*;
use crate::chrome::widgets::hit;
use crate::i18n::{self, K};
use crate::render::mono;
use crate::theme::contrast::{MIN_TEXT, over};
use crate::theme::{Resolved, contrast, mix, with_alpha};
use crate::ui::{Icon, Rect, Rgba, Weight};
use std::fmt::Write as _;
use std::ops::Range;

pub const ROW_H: f32 = 18.0;
pub const TITLE_H: f32 = 28.0;
pub(super) const DIFF_FONT: f32 = FONT_SM;
const NUM_FONT: f32 = FONT_XS;
/// Width of the `+` / `−` column.
const MARK_W: f32 = 14.0;
/// Code columns each side needs before the diff goes side by side by itself.
pub(super) const SPLIT_COLS: f32 = 70.0;
/// Width of the strip that shows a line goes on past the edge.
const EDGE_W: f32 = 9.0;

pub(super) fn add_color(t: &Resolved) -> Rgba {
    t.ansi[2]
}
pub(super) fn del_color(t: &Resolved) -> Rgba {
    t.ansi[1]
}

const TOKS: [Tok; 9] = [
    Tok::Plain,
    Tok::Keyword,
    Tok::Type,
    Tok::Func,
    Tok::String,
    Tok::Comment,
    Tok::Number,
    Tok::Attr,
    Tok::Key,
];

/// The theme's colour for a token, before it is checked against a row.
fn tok_color(t: &Resolved, k: Tok) -> Rgba {
    match k {
        Tok::Plain => t.text,
        Tok::Keyword => t.ansi[5],
        Tok::Type => t.ansi[6],
        Tok::Func | Tok::Key => t.ansi[4],
        Tok::String => t.ansi[3],
        Tok::Comment => t.text_faint,
        Tok::Number => mix(t.ansi[1], t.ansi[3], 0.5),
        Tok::Attr => mix(t.ansi[5], t.ansi[4], 0.5),
    }
}

/// `c`, moved toward `text` only as far as it takes to read on every one of `on`.
pub(super) fn readable_on(c: Rgba, on: &[Rgba], text: Rgba) -> Rgba {
    (0..=10)
        .map(|i| mix(c, text, i as f32 / 10.0))
        .find(|&m| on.iter().all(|&bg| contrast(m, bg) >= MIN_TEXT))
        .unwrap_or(text)
}

/// Colours of one kind of row.
#[derive(Clone, Copy, Debug)]
pub(super) struct Side {
    /// Opaque row colour.
    pub row: Rgba,
    /// Behind the words that differ.
    pub strong: Rgba,
    pub gutter: Rgba,
    pub number: Rgba,
    pub marker: Rgba,
    toks: [Rgba; TOKS.len()],
}

impl Side {
    fn new(t: &Resolved, tint: Option<Rgba>) -> Side {
        let on = |a: f32| match tint {
            Some(c) => Rgba(over(with_alpha(c, a).0, t.surface.0)),
            None => t.surface,
        };
        let (row, strong, gutter) = (on(0.13), on(0.38), on(0.22));
        Side {
            row,
            strong,
            gutter,
            number: readable_on(t.text_faint, &[gutter], t.text),
            marker: readable_on(tint.unwrap_or(t.text), &[gutter], t.text),
            toks: TOKS.map(|k| readable_on(tok_color(t, k), &[row, strong], t.text)),
        }
    }

    pub fn tok(&self, k: Tok) -> Rgba {
        TOKS.iter()
            .position(|t| *t == k)
            .map_or(self.toks[0], |i| self.toks[i])
    }
}

/// Every colour of the diff area, worked out once per theme.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Palette {
    key: (Rgba, Rgba, Rgba, [Rgba; 16]),
    pub(super) ctx: Side,
    pub(super) add: Side,
    pub(super) del: Side,
    /// Hunk headers: background, position, section.
    head: (Rgba, Rgba, Rgba),
}

impl Palette {
    pub fn new(t: &Resolved) -> Palette {
        let head = Rgba(over(with_alpha(t.ansi[4], 0.10).0, t.surface.0));
        Palette {
            key: Self::key(t),
            ctx: Side::new(t, None),
            add: Side::new(t, Some(add_color(t))),
            del: Side::new(t, Some(del_color(t))),
            head: (
                head,
                readable_on(t.text_muted, &[head], t.text),
                readable_on(t.accent, &[head], t.text),
            ),
        }
    }

    fn key(t: &Resolved) -> (Rgba, Rgba, Rgba, [Rgba; 16]) {
        (t.surface, t.text, t.text_faint, t.ansi)
    }

    pub fn fits(&self, t: &Resolved) -> bool {
        self.key == Self::key(t)
    }

    fn side(&self, k: LineKind) -> &Side {
        match k {
            LineKind::Add => &self.add,
            LineKind::Del => &self.del,
            LineKind::Context | LineKind::NoNewline => &self.ctx,
        }
    }
}

/// Walks the visible columns of a line: `(bytes, column, cells)` per cluster; a tab is one
/// cluster as wide as its stop.
struct Cols<'a> {
    text: &'a str,
    pos: usize,
    col: usize,
}

impl<'a> Cols<'a> {
    /// From the cluster that covers column `from`.
    fn new(text: &'a str, from: usize) -> Cols<'a> {
        let mut c = Cols {
            text,
            pos: 0,
            col: 0,
        };
        if text.is_ascii() && !text.contains('\t') {
            c.pos = from.min(text.len());
            c.col = c.pos;
            return c;
        }
        while c.col < from {
            let (pos, col) = (c.pos, c.col);
            let Some((_, at, cells)) = c.next() else {
                break;
            };
            if at + cells > from {
                (c.pos, c.col) = (pos, col);
                break;
            }
        }
        c
    }
}

impl Iterator for Cols<'_> {
    type Item = (Range<usize>, usize, usize);

    fn next(&mut self) -> Option<Self::Item> {
        let rest = &self.text[self.pos..];
        let (len, cells) = if rest.starts_with('\t') {
            (1, TAB - self.col % TAB)
        } else {
            let c = mono::clusters(rest).next()?;
            (c.text.len(), c.cells)
        };
        let out = (self.pos..self.pos + len, self.col, cells);
        self.pos += len;
        self.col += cells;
        Some(out)
    }
}

/// What of a line is in view.
#[derive(Default, Debug, PartialEq)]
struct View {
    /// (column, bytes, token) of each piece of text to draw.
    runs: Vec<(usize, Range<usize>, Tok)>,
    /// Columns behind which a change is marked.
    marks: Vec<Range<usize>>,
    /// Text is hidden before / after the view, all of it or a part of a character.
    left: bool,
    right: bool,
}

/// Columns `from..from + width` of a line, of which the first `whole` are entirely in view.
fn view_of(
    text: &str,
    spans: &[super::lex::Span],
    changed: &[Range<usize>],
    from: usize,
    width: usize,
    whole: usize,
) -> View {
    let mut v = View::default();
    let end = from + width;
    let (mut si, mut ci) = (0, 0);
    let it = Cols::new(text, from);
    v.left = from > 0 && !text[..it.pos].trim().is_empty();
    // Whether the last cluster can be drawn together with the next one.
    let mut open = false;
    for (r, col, cells) in it {
        if col >= end {
            v.right |= !text[r.start..].trim().is_empty();
            break;
        }
        v.right |= col + cells > from + whole && !text[r.clone()].trim().is_empty();
        while spans.get(si).is_some_and(|s| s.1 <= r.start) {
            si += 1;
        }
        while changed.get(ci).is_some_and(|c| c.end <= r.start) {
            ci += 1;
        }
        if changed.get(ci).is_some_and(|c| c.start <= r.start) {
            match v.marks.last_mut() {
                Some(m) if m.end == col => m.end = col + cells,
                _ => v.marks.push(col..col + cells),
            }
        }
        if text[r.clone()].starts_with('\t') {
            open = false;
            continue;
        }
        let tok = spans.get(si).map_or(Tok::Plain, |s| s.2);
        match v.runs.last_mut() {
            Some(l) if open && l.2 == tok => l.1.end = r.end,
            _ => v.runs.push((col, r, tok)),
        }
        open = true;
    }
    v
}

/// Sizes that depend on the file and the font.
#[derive(Clone, Copy)]
struct Metrics {
    /// One cell of the code font.
    cell: f32,
    num_cell: f32,
    /// Digits of the biggest line number.
    digits: usize,
    /// Text line heights.
    line: f32,
    num_line: f32,
}

impl Metrics {
    fn num_w(&self) -> f32 {
        (self.digits as f32 * self.num_cell).ceil() + 12.0
    }

    fn gutter_w(&self, split: bool) -> f32 {
        self.num_w() * if split { 1.0 } else { 2.0 } + MARK_W
    }

    fn new(cx: &mut Ctx, f: Option<&FileDiff>) -> Metrics {
        let max = f
            .into_iter()
            .flat_map(|f| f.hunks.last())
            .map(|h| {
                let end = |a: u32, n: u32| a.saturating_add(n);
                end(h.old_start, h.old_len).max(end(h.new_start, h.new_len))
            })
            .max()
            .unwrap_or(1);
        Metrics {
            cell: cx.m.width(cx.p, "0", DIFF_FONT, Weight::Mono).max(1.0),
            num_cell: cx.m.width(cx.p, "0", NUM_FONT, Weight::Mono).max(1.0),
            digits: (max.max(1).ilog10() as usize + 1).max(3),
            line: cx.m.line_h(cx.p, DIFF_FONT, Weight::Mono),
            num_line: cx.m.line_h(cx.p, NUM_FONT, Weight::Mono),
        }
    }
}

impl ReviewView {
    fn metrics(&self, cx: &mut Ctx) -> Metrics {
        Metrics::new(cx, self.diff.as_ref().and_then(|d| d.files.get(self.file)))
    }

    /// Side by side when each side has room for ordinary code; the reader's own choice wins.
    pub(super) fn choose_view(&mut self, cx: &mut Ctx, r: Rect) {
        let m = self.metrics(cx);
        let auto = (r.w - GRID) * 0.5 - m.gutter_w(true) >= SPLIT_COLS * m.cell;
        let split = self.layout.unwrap_or(auto);
        if split != self.split {
            self.keeping_place(|v| v.split = split);
        }
    }

    pub(super) fn diff_area(&mut self, cx: &mut Ctx, r: Rect) {
        if self.files().is_empty() {
            return;
        }
        let (title, body) = r.take_top(TITLE_H);
        let m = self.metrics(cx);
        let split = self.split;
        let half = (body.w - GRID) * 0.5;
        let code_w = if split { half } else { body.w } - m.gutter_w(split) - GRID;
        self.page_cols = (code_w / m.cell).floor().max(1.0) as usize;
        self.page = ((body.h / ROW_H).floor() as usize).max(1);
        if body.contains(cx.input.mouse) && cx.keys {
            if cx.input.scroll != 0.0 {
                self.scroll_pixels(wheel_px(cx.input.scroll), ROW_H);
            }
            if cx.input.scroll_x != 0.0 {
                self.wheel_x -= cx.input.scroll_x / m.cell;
                let d = self.wheel_x.trunc();
                self.wheel_x -= d;
                self.scroll_columns(d as isize);
            }
        }
        let len = self.rows().len();
        self.scroll = self.scroll.min(len.saturating_sub(1));
        self.scroll_columns(0);
        if !self.palette.as_ref().is_some_and(|p| p.fits(cx.t)) {
            self.palette = Some(Palette::new(cx.t));
        }
        let visible = self.scroll..len.min(self.scroll + self.page + 2);
        if let Some(f) = self.diff.as_ref().and_then(|d| d.files.get(self.file)) {
            self.cache.prepare(f, visible.clone());
        }
        let clicked = self.draw_file(cx, title, body, visible, &m);
        match clicked {
            Some(RowAct::Context) => self.more_context(false),
            Some(RowAct::Expand) => self.toggle_expand(),
            None => {}
        }
    }

    fn draw_file(
        &self,
        cx: &mut Ctx,
        title: Rect,
        body: Rect,
        visible: Range<usize>,
        m: &Metrics,
    ) -> Option<RowAct> {
        let file = self.diff.as_ref()?.files.get(self.file)?;
        let pal = self.palette.as_ref()?;
        self.file_title(cx, title, file);
        let mut act = None;
        cx.p.push_clip(body);
        for (i, k) in visible.enumerate() {
            let y = body.y + i as f32 * ROW_H - self.scroll_px.round();
            let rr = Rect::new(body.x, y, body.w, ROW_H);
            let ty = rr.center_v(m.line);
            match self.cache.rows[k] {
                Row::Hunk(hi) => act = act.or(self.hunk_row(cx, rr, body, ty, file, hi, pal)),
                Row::Line(hi, li) => {
                    let l = &file.hunks[hi].lines[li];
                    let nums = [l.old, l.new];
                    self.line(cx, rr, ty, &nums, file, (hi, li), pal, m);
                }
                Row::Pair(a, b) => {
                    let half = ((rr.w - GRID) * 0.5).floor();
                    let left = Rect::new(rr.x, rr.y, half, rr.h);
                    let right = Rect::new(rr.x + half + GRID, rr.y, half, rr.h);
                    for (at, cell, old) in [(a, left, true), (b, right, false)] {
                        let Some((hi, li)) = at else {
                            cx.p.rect(cell, 0.0, with_alpha(cx.t.text_faint, 0.08));
                            continue;
                        };
                        let l = &file.hunks[hi].lines[li];
                        let no = [if old { l.old } else { l.new }];
                        self.line(cx, cell, ty, &no, file, (hi, li), pal, m);
                    }
                }
                Row::More(n) => {
                    let h = hit(cx.input, rr);
                    if h.hover {
                        cx.p.rect(rr, 0.0, cx.t.hover);
                    }
                    if h.clicked && body.contains(cx.input.mouse) && self.takes_input(cx) {
                        act = Some(RowAct::Expand);
                    }
                    let s = i18n::f(K::RvMoreLines, &[&n.to_string()]);
                    let c = readable_on(cx.t.accent, &[cx.t.surface], cx.t.text);
                    note(cx, rr, ty, &s, Weight::Medium, c);
                }
                Row::Cut(n) => {
                    let s = i18n::f(K::RvCutLines, &[&n.to_string()]);
                    let c = readable_on(cx.t.waiting, &[cx.t.surface], cx.t.text);
                    note(cx, rr, ty, &s, Weight::Medium, c);
                }
                Row::Binary | Row::NoText => {
                    let k = if file.binary {
                        K::RvBinary
                    } else {
                        K::RvNoText
                    };
                    let c = cx.t.text_muted;
                    note(cx, rr, ty, i18n::t(k), Weight::Regular, c);
                }
            }
        }
        self.thumb(cx, body);
        cx.p.pop_clip();
        act
    }

    fn takes_input(&self, cx: &Ctx) -> bool {
        cx.keys && self.mode == Mode::Browse
    }

    /// Where the view is in a file longer than it.
    fn thumb(&self, cx: &mut Ctx, body: Rect) {
        let len = self.cache.rows.len();
        if len <= self.page {
            return;
        }
        let h = (body.h * self.page as f32 / len as f32).max(24.0);
        let at = (self.scroll as f32 / (len - self.page) as f32).min(1.0);
        let r = Rect::new(body.right() - 4.0, body.y + (body.h - h) * at, 3.0, h);
        cx.p.rect(r, 1.5, with_alpha(cx.t.text_muted, 0.45));
    }

    fn file_title(&self, cx: &mut Ctx, title: Rect, file: &FileDiff) {
        let t = cx.t;
        // Which file this is, for when the list is hidden.
        let mut s = String::new();
        let _ = write!(s, "{}/{}", self.file + 1, self.files().len());
        let w = cx.m.width(cx.p, &s, FONT_XS, Weight::Mono);
        let lh = cx.m.line_h(cx.p, FONT_XS, Weight::Mono);
        let x = title.right() - w - GRID;
        cx.p.text(
            x,
            title.center_v(lh),
            &s,
            FONT_XS,
            Weight::Mono,
            t.text_muted,
        );
        let mut room = x - title.x - GRID * 2.0;
        // Notes after the path.
        s.clear();
        if file.crlf {
            s.push_str("  CRLF");
        }
        if let (Some(a), Some(b)) = (&file.old_mode, &file.new_mode) {
            let _ = write!(s, "  {a} → {b}");
        }
        let cell = cx.m.width(cx.p, "0", FONT, Weight::MonoBold).max(1.0);
        let small = cx.m.width(cx.p, "0", FONT_SM, Weight::Mono).max(1.0);
        let warn = file.unsafe_path.then(|| i18n::t(K::RvUnsafePath));
        let notes = mono::cells(&s) as f32 * small;
        let path = fit_path(&file.display(), ((room - notes).max(0.0) / cell) as usize);
        let lh = cx.m.line_h(cx.p, FONT, Weight::MonoBold);
        let used = cx.p.text(
            title.x,
            title.center_v(lh),
            &path,
            FONT,
            Weight::MonoBold,
            t.text,
        );
        room -= used;
        let mut x = title.x + used;
        let lh = cx.m.line_h(cx.p, FONT_SM, Weight::Mono);
        let y = title.center_v(lh);
        if !s.is_empty() {
            let w =
                cx.m.draw_fit(cx.p, x, y, &s, FONT_SM, Weight::Mono, t.text_muted, room);
            x += w;
            room -= w;
        }
        if let Some(w) = warn {
            x += GRID * 2.0;
            let c = readable_on(del_color(t), &[t.surface], t.text);
            cx.p.icon(
                Rect::new(x, title.center_v(ICON), ICON, ICON),
                Icon::Warn,
                c,
            );
            x += ICON + GRID;
            let room = room - ICON - GRID * 3.0;
            cx.m.draw_fit(cx.p, x, y, w, FONT_SM, Weight::Medium, c, room);
        }
    }

    /// `@@ -a,b +c,d @@ section`, with how many lines are hidden above; a click shows more.
    #[allow(clippy::too_many_arguments)]
    fn hunk_row(
        &self,
        cx: &mut Ctx,
        rr: Rect,
        body: Rect,
        ty: f32,
        file: &FileDiff,
        hi: usize,
        pal: &Palette,
    ) -> Option<RowAct> {
        let (bg, muted, accent) = pal.head;
        cx.p.rect(rr, 0.0, bg);
        let h = &file.hunks[hi];
        let mut act = None;
        let mut room = rr.w - 12.0;
        if file.has_context() {
            let over = hit(cx.input, rr).hover && body.contains(cx.input.mouse);
            if over && cx.input.clicked && self.takes_input(cx) {
                act = Some(RowAct::Context);
            }
            let start = hi
                .checked_sub(1)
                .and_then(|p| file.hunks.get(p))
                .map_or(1, |p| p.new_start.saturating_add(p.new_len));
            let hidden = h.new_start.saturating_sub(start);
            let s = if self.context_loading == Some(self.file) {
                i18n::t(K::RvLoading).to_string()
            } else if hidden > 0 {
                i18n::f(K::RvHidden, &[&hidden.to_string()])
            } else {
                String::new()
            };
            let w = cx.m.width(cx.p, &s, FONT_XS, Weight::Medium);
            if !s.is_empty() && w < room * 0.5 {
                let lh = cx.m.line_h(cx.p, FONT_XS, Weight::Medium);
                let c = if over { accent } else { muted };
                cx.p.text(
                    rr.right() - w - 10.0,
                    rr.center_v(lh),
                    &s,
                    FONT_XS,
                    Weight::Medium,
                    c,
                );
                room -= w + 16.0;
            }
        }
        let mut s = String::new();
        let _ = write!(
            s,
            "@@ -{},{} +{},{} @@ {}",
            h.old_start, h.old_len, h.new_start, h.new_len, h.section
        );
        let s = s.trim_end();
        cx.m.draw_fit(
            cx.p,
            rr.x + 6.0,
            ty,
            s,
            DIFF_FONT,
            Weight::Mono,
            muted,
            room,
        );
        act
    }

    /// One side of a line: number column(s), marker, code.
    #[allow(clippy::too_many_arguments)]
    fn line(
        &self,
        cx: &mut Ctx,
        rr: Rect,
        ty: f32,
        nums: &[Option<u32>],
        f: &FileDiff,
        (hi, li): (usize, usize),
        pal: &Palette,
        m: &Metrics,
    ) {
        let l = &f.hunks[hi].lines[li];
        let side = pal.side(l.kind);
        let gutter = Rect::new(rr.x, rr.y, m.num_w() * nums.len() as f32 + MARK_W, rr.h);
        let code = Rect::new(gutter.right(), rr.y, rr.right() - gutter.right(), rr.h);
        if matches!(l.kind, LineKind::Add | LineKind::Del) {
            cx.p.rect(gutter, 0.0, side.gutter);
            cx.p.rect(code, 0.0, side.row);
        }
        let ny = rr.center_v(m.num_line);
        let mut s = String::new();
        for (i, n) in nums.iter().enumerate() {
            if let Some(n) = n {
                s.clear();
                let _ = write!(s, "{n}");
                let right = rr.x + m.num_w() * (i as f32 + 1.0) - 6.0;
                let x = right - s.len() as f32 * m.num_cell;
                cx.p.text(x, ny, &s, NUM_FONT, Weight::Mono, side.number);
            }
        }
        let mark = match l.kind {
            LineKind::Add => "+",
            LineKind::Del => "−",
            LineKind::Context | LineKind::NoNewline => "",
        };
        if !mark.is_empty() {
            let x = gutter.right() - MARK_W + (MARK_W - m.cell) * 0.5;
            cx.p.text(x, ty, mark, DIFF_FONT, Weight::MonoBold, side.marker);
        }
        if l.kind == LineKind::NoNewline {
            let c = pal.ctx.tok(Tok::Comment);
            cx.p.push_clip(code);
            cx.p.text(code.x + GRID, ty, &l.text, DIFF_FONT, Weight::Mono, c);
            cx.p.pop_clip();
            return;
        }
        let x0 = code.x + GRID;
        // One more column than fits, for the partly visible one. Half a pixel is no part of a
        // character, only of the space around it.
        let room = code.right() - x0;
        let cols = (room / m.cell).ceil().max(1.0) as usize;
        let whole = ((room + 0.5) / m.cell).max(0.0) as usize;
        let v = view_of(
            &l.text,
            self.cache.spans(hi, li),
            self.cache.changed(hi, li),
            self.hscroll,
            cols,
            whole,
        );
        let at = |col: usize| x0 + (col as f32 - self.hscroll as f32) * m.cell;
        cx.p.push_clip(code);
        for r in &v.marks {
            let b = Rect::new(at(r.start), rr.y + 1.0, r.len() as f32 * m.cell, rr.h - 2.0);
            cx.p.rect(b, 2.0, side.strong);
        }
        for (col, bytes, tok) in &v.runs {
            let part = l.text[bytes.clone()].trim_end();
            if !part.is_empty() {
                cx.p.text(at(*col), ty, part, DIFF_FONT, Weight::Mono, side.tok(*tok));
            }
        }
        for (hidden, x, glyph) in [(v.left, code.x, "‹"), (v.right, code.right() - EDGE_W, "›")]
        {
            if hidden {
                cx.p.rect(Rect::new(x, rr.y, EDGE_W, rr.h), 0.0, side.row);
                cx.p.text(x + 1.0, ty, glyph, DIFF_FONT, Weight::MonoBold, side.number);
            }
        }
        cx.p.pop_clip();
    }
}

/// What a click on a row does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowAct {
    Context,
    Expand,
}

fn note(cx: &mut Ctx, rr: Rect, y: f32, s: &str, w: Weight, c: Rgba) {
    cx.m.draw_fit(cx.p, rr.x + 6.0, y, s, DIFF_FONT, w, c, rr.w - 12.0);
}

/// `path` in at most `cols` columns: the front goes first, because the file name is at the end.
pub(crate) fn fit_path(path: &str, cols: usize) -> String {
    let all = mono::cells(path);
    if all <= cols {
        return path.to_string();
    }
    if cols < 2 {
        return String::new();
    }
    let (mut at, col) = mono::byte_at(path, all + 1 - cols);
    if col < all + 1 - cols {
        // A wide character straddles the cut: leave it out.
        at += mono::clusters(&path[at..])
            .next()
            .map_or(0, |c| c.text.len());
    }
    // A whole directory name reads better, when that costs little.
    if let Some(s) = path[at..].find('/').filter(|&s| s > 0 && s <= 8) {
        at += s;
    }
    format!("…{}", &path[at..])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::lex::{Lang, State, spans};

    fn themes() -> Vec<Resolved> {
        crate::theme::builtin()
            .iter()
            .map(Resolved::from_theme)
            .collect()
    }

    #[test]
    fn every_token_reads_on_every_row_of_every_theme() {
        let all = themes();
        assert!(all.len() >= 2, "a dark and a light theme");
        for t in &all {
            let p = Palette::new(t);
            for side in [&p.ctx, &p.add, &p.del] {
                for k in TOKS {
                    for bg in [side.row, side.strong] {
                        let c = contrast(side.tok(k), bg);
                        // The theme's own text colour is the limit.
                        let want = MIN_TEXT.min(contrast(t.text, bg));
                        assert!(c >= want - 0.01, "{} {k:?}: {c}", t.name);
                    }
                }
                let want = MIN_TEXT.min(contrast(t.text, side.gutter));
                assert!(contrast(side.number, side.gutter) >= want - 0.01);
                assert!(contrast(side.marker, side.gutter) >= want - 0.01);
            }
        }
    }

    #[test]
    fn a_view_starts_and_ends_at_any_column() {
        let text = "\tlet 이름 = \"x\"; // done";
        let sp = spans(Lang::Rust, text, &mut State::Normal);
        let all = super::super::rows::columns(text);
        let v = view_of(text, &sp, &[], 0, 200, 200);
        assert!(!v.left && !v.right);
        assert_eq!(v.runs[0], (4, 1..4, Tok::Keyword));
        // Pieces never overlap, and each starts where its column says, at every scroll offset.
        for from in 0..=all + 2 {
            let v = view_of(text, &sp, &[], from, 5, 5);
            let mut last = 0;
            for (col, r, _) in &v.runs {
                assert_eq!(super::super::rows::columns(&text[..r.start]), *col);
                assert!(*col >= last && *col < from + 5, "{from}: {:?}", v.runs);
                last = col + mono::cells(&text[r.clone()]);
            }
            assert_eq!(v.right, all > from + 5, "{from}");
            // With the last column only partly in view, what is in it counts as hidden too.
            let v = view_of(text, &sp, &[], from, 5, 4);
            assert_eq!(v.right, all > from + 4, "{from}");
            assert_eq!(
                v.left,
                from > 4,
                "blanks before the view are not text: {from}"
            );
        }
    }

    #[test]
    fn marks_cover_the_changed_columns() {
        let v = view_of("a\tbc 한 d", &[], &[2..4, 5..8], 0, 50, 50);
        assert_eq!(v.marks, [4..6, 7..9]);
        let v = view_of("a\tbc 한 d", &[], &[2..4, 5..8], 5, 3, 3);
        assert_eq!(v.marks, [5..6, 7..9]);
    }

    #[test]
    fn blanks_at_the_end_are_not_hidden_text() {
        // Column 3 is partly in view: a character there is cut, blanks there or behind it are not.
        for (text, cut) in [
            ("abc", false),
            ("abc;", true),
            ("abc;  ", true),
            ("abc   ", false),
        ] {
            assert_eq!(view_of(text, &[], &[], 0, 4, 3).right, cut, "{text:?}");
        }
    }

    #[test]
    fn long_paths_keep_the_file_name() {
        assert_eq!(fit_path("src/main.rs", 20), "src/main.rs");
        let s = fit_path("crates/lb-gui/src/review/code.rs", 20);
        assert!(s.starts_with('…') && s.ends_with("/review/code.rs"), "{s}");
        assert!(mono::cells(&s) <= 20);
        for n in 0..30 {
            assert!(
                mono::cells(&fit_path("문서/아주/긴/경로/메모.md", n)) <= n.max(1),
                "{n}"
            );
        }
    }
}
