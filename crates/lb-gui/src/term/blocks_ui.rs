//! Command blocks in the GUI (OSC 133): keyboard navigation, the target of block actions, the
//! text block actions copy or send, view-only folds, and the quiet decorations drawn over a
//! pane (gutter marks, the sticky header, fold rows).
//!
//! Everything here works on a locked [`lb_term::Terminal`] plus this pane's [`PaneBlocks`],
//! and draws through [`crate::ui::Painter`], so it is unit-tested on a real terminal fed with
//! OSC 133 and drawn offscreen with the recording or PNG painter. The app glue (actions, the
//! block menu, send to agent, pager, status) is in `app/blocks.rs`.
//!
//! Decorations, all off the hot path (computed once per frame from the visible blocks only):
//! - a thin gutter mark per block in the left padding: failed blocks always (red), finished
//!   and running ones only with `block_marks = "all"`; the keyboard-selected block in the
//!   foreground colour (selection is neutral);
//! - a sticky header over the top row with the command whose prompt scrolled away, its
//!   status and run time (`block_header = "auto"`: while scrolled back or while it runs);
//! - one summary row per folded output ("1,204 lines hidden").

use lb_term::{Block, Terminal};

use crate::i18n::{self, K};
use crate::theme::{Resolved, with_alpha};
use crate::ui::{Painter, Rect, Rgba, Weight};

/// `block_marks`: which blocks get a gutter mark.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Marks {
    /// Failed blocks only (the default: quiet unless something broke).
    #[default]
    Failed,
    /// Every finished or running block, coloured by exit status.
    All,
    /// None (the keyboard-selected block is still marked).
    Off,
}

/// `block_header`: when the sticky header shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Header {
    /// While scrolled back, or while the command runs, once its prompt left the top.
    #[default]
    Auto,
    /// Whenever the prompt of the block at the top has scrolled away.
    Always,
    Off,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    pub marks: Marks,
    pub header: Header,
}

impl Settings {
    /// From the config's `settings` object (`block_marks`, `block_header`); unknown values
    /// fall back to the defaults.
    pub fn from_settings(s: Option<&serde_json::Value>) -> Settings {
        let get = |k: &str| s.and_then(|s| s.get(k)).and_then(|v| v.as_str());
        Settings {
            marks: match get("block_marks") {
                Some("all") => Marks::All,
                Some("off") => Marks::Off,
                _ => Marks::Failed,
            },
            header: match get("block_header") {
                Some("always") => Header::Always,
                Some("off") => Header::Off,
                _ => Header::Auto,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkKind {
    Ok,
    Failed,
    Running,
    /// The block keyboard actions apply to (after block.prev / block.next).
    Selected,
}

/// A gutter mark over display rows `row0..=row1`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mark {
    pub row0: usize,
    pub row1: usize,
    pub kind: MarkKind,
}

/// The sticky header's content.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HeaderInfo {
    pub id: u64,
    pub command: String,
    pub exit: Option<i32>,
    pub running: bool,
    pub duration_ms: Option<u64>,
}

/// What to draw over one pane this frame (display rows; geometry is applied when drawing).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Deco {
    pub marks: Vec<Mark>,
    pub header: Option<HeaderInfo>,
    /// Fold summary rows: (display row, hidden lines).
    pub folds: Vec<(usize, u32)>,
    /// The mark of the line above the first row, seen while the rows scroll by pixels, and
    /// whether its block goes on below.
    pub above: Option<(MarkKind, bool)>,
    /// Something shown counts time (a running block in the header): redraw once a second.
    pub ticking: bool,
}

impl Deco {
    pub fn is_empty(&self) -> bool {
        self.marks.is_empty()
            && self.header.is_none()
            && self.folds.is_empty()
            && self.above.is_none()
    }

    fn clear(&mut self) {
        self.marks.clear();
        self.header = None;
        self.folds.clear();
        self.above = None;
        self.ticking = false;
    }
}

/// Per-pane block state kept by the GUI (the blocks themselves live in the terminal).
#[derive(Clone, Debug, Default)]
pub struct PaneBlocks {
    /// The block picked by block.prev / block.next / a click in the a11y tree.
    pub selected: Option<u64>,
    /// The open block when `selected` was picked: a new prompt clears the pick.
    selected_at: Option<u64>,
    /// Folded blocks (view-only).
    pub folded: Vec<u64>,
    /// `block.search`: the search is limited to these absolute lines.
    pub search_scope: Option<(i64, i64)>,
    /// Decorations of the last frame.
    pub deco: Deco,
    /// Scratch for fold ranges (no allocation per frame).
    ranges: Vec<(i64, i64)>,
}

/// What is picked and folded, by the lines of the prompts: the ids are others in another terminal.
#[derive(Debug, Default)]
pub struct Marked {
    pub selected: Option<i64>,
    folded: Vec<i64>,
}

/// Last line of a block: its output end, or the cursor line while it is open.
pub fn block_end(t: &Terminal, b: &Block) -> i64 {
    b.output_end
        .unwrap_or_else(|| t.cursor_abs_line())
        .max(b.prompt_line)
}

/// Finished blocks with a command, or the running one: what navigation stops at. An open
/// block that is just a prompt waiting for input is skipped.
fn is_command(b: &Block) -> bool {
    b.output_start >= 0
}

/// The block after (`next`) or before the absolute line `from`, by prompt line.
pub fn neighbour(t: &Terminal, from: i64, next: bool) -> Option<&Block> {
    if next {
        t.blocks_iter()
            .filter(|b| is_command(b))
            .find(|b| b.prompt_line > from)
    } else {
        t.blocks_iter()
            .rev()
            .filter(|b| is_command(b))
            .find(|b| b.prompt_line < from)
    }
}

/// The last finished block (what "copy last output" copies).
pub fn last_finished(t: &Terminal) -> Option<&Block> {
    t.blocks_iter().rev().find(|b| b.output_end.is_some())
}

/// The block containing the absolute line.
pub fn block_at(t: &Terminal, line: i64) -> Option<&Block> {
    t.blocks_iter()
        .rev()
        .find(|b| b.prompt_line <= line && line <= block_end(t, b))
}

impl PaneBlocks {
    /// The selected block, if it still exists and no new prompt appeared since it was picked.
    pub fn selected<'t>(&self, t: &'t Terminal) -> Option<&'t Block> {
        let id = self.selected?;
        t.block(id)
    }

    /// The block block actions apply to: the keyboard pick, else the block holding the text
    /// selection, else the last finished one.
    pub fn target<'t>(&self, t: &'t Terminal) -> Option<&'t Block> {
        self.selected(t)
            .or_else(|| {
                let (a, _) = t.selection_abs_lines()?;
                block_at(t, a).filter(|b| is_command(b))
            })
            .or_else(|| last_finished(t))
    }

    pub fn marked(&self, t: &Terminal) -> Marked {
        let line = |id: &u64| t.block(*id).map(|b| b.prompt_line);
        Marked {
            selected: self.selected.as_ref().and_then(line),
            folded: self.folded.iter().filter_map(line).collect(),
        }
    }

    /// The same blocks in `t`, where their lines have numbers that are `by` higher.
    pub fn mark_again(&mut self, t: &Terminal, marked: &Marked, by: i64) {
        let ids = |lines: &[i64]| -> Vec<u64> {
            let marked = |b: &&Block| lines.contains(&(b.prompt_line - by));
            t.blocks_iter().filter(marked).map(|b| b.id).collect()
        };
        let selected = marked.selected.map(|l| ids(&[l]));
        self.pick(t, selected.and_then(|ids| ids.first().copied()));
        self.folded = ids(&marked.folded);
        self.search_scope = self.search_scope.map(|(a, b)| (a + by, b + by));
    }

    fn pick(&mut self, t: &Terminal, id: Option<u64>) {
        self.selected = id;
        self.selected_at = t.blocks_iter().next_back().map(|b| b.id);
    }

    /// block.prev / block.next: select the previous / next command and scroll its prompt to
    /// the top. Without a pick it starts from the bottom (the newest command first). Past the
    /// newest one, block.next clears the pick and follows the output again. Returns the pick.
    pub fn jump(&mut self, t: &mut Terminal, next: bool) -> Option<u64> {
        let from = match self.selected(t) {
            Some(b) => b.prompt_line,
            // Scrolled back by hand: from what is at the top.
            None if t.display_offset() > 0 => t.viewport_to_abs(0),
            None if next => {
                t.scroll_to_bottom();
                return None;
            }
            None => {
                t.cursor_abs_line()
                    .max(t.viewport_to_abs(usize::from(t.rows()) - 1))
                    + 1
            }
        };
        match neighbour(t, from, next).map(|b| (b.id, b.prompt_line)) {
            Some((id, line)) => {
                self.pick(t, Some(id));
                t.scroll_to_abs_line(line);
                Some(id)
            }
            None if next => {
                self.selected = None;
                t.scroll_to_bottom();
                None
            }
            // Already at the oldest: keep it.
            None => self.selected,
        }
    }

    /// Select a block by id and scroll its prompt to the top (a11y, the header).
    pub fn goto(&mut self, t: &mut Terminal, id: u64) -> bool {
        let Some(line) = t.block(id).map(|b| b.prompt_line) else {
            return false;
        };
        self.pick(t, Some(id));
        t.scroll_to_abs_line(line);
        true
    }

    /// Fold or unfold a block's output (view-only). Running blocks cannot fold (their end
    /// moves). Returns the new state: Some(true) folded, Some(false) unfolded, None if it
    /// cannot fold.
    pub fn toggle_fold(&mut self, t: &Terminal, id: u64) -> Option<bool> {
        if let Some(i) = self.folded.iter().position(|f| *f == id) {
            self.folded.remove(i);
            return Some(false);
        }
        let b = t.block(id)?;
        let end = b.output_end?;
        if b.output_start < 0 || end < b.output_start {
            return None;
        }
        self.folded.push(id);
        Some(true)
    }

    pub fn is_folded(&self, id: u64) -> bool {
        self.folded.contains(&id)
    }

    /// Before building the pane's rows for a frame: drop a stale pick, apply folds (the
    /// terminal's view map), then work out the decorations. `now_ms` is the wall clock.
    pub fn prepare(&mut self, t: &mut Terminal, s: &Settings, now_ms: u64) {
        if self.selected.is_some() {
            let open = t.blocks_iter().next_back().map(|b| b.id);
            if open != self.selected_at || self.selected(t).is_none() {
                self.selected = None;
            }
        }
        if !self.folded.is_empty() || t.view_rows().is_some() {
            self.ranges.clear();
            self.folded.retain(|id| t.block(*id).is_some());
            for id in &self.folded {
                if let Some(b) = t.block(*id)
                    && let Some(e) = b.output_end
                    && e >= b.output_start
                    && b.output_start >= 0
                {
                    self.ranges.push((b.output_start, e));
                }
            }
            t.set_folds(&self.ranges);
        }
        self.decorate(t, s, now_ms);
    }

    fn decorate(&mut self, t: &Terminal, s: &Settings, now_ms: u64) {
        let d = &mut self.deco;
        let had_header = d.header.take();
        d.clear();
        if let Some(v) = t.view_rows() {
            for (row, r) in v.iter().enumerate() {
                if r.hidden > 0 {
                    d.folds.push((row, r.hidden));
                }
            }
        }
        if !t.has_shell_integration() {
            return;
        }
        let rows = usize::from(t.rows());
        if rows == 0 {
            return;
        }
        let top = t.viewport_to_abs(0);
        let bottom = t.viewport_to_abs(rows - 1);
        let selected = self.selected;
        for b in t.blocks_iter().rev() {
            let end = block_end(t, b);
            // One line more than is shown: it slides in when the rows scroll by pixels.
            if end < top - 1 {
                break;
            }
            if b.prompt_line > bottom || !is_command(b) {
                continue;
            }
            let kind = if Some(b.id) == selected {
                MarkKind::Selected
            } else if b.exit_code.is_some_and(|c| c != 0) {
                MarkKind::Failed
            } else if b.running() {
                MarkKind::Running
            } else {
                MarkKind::Ok
            };
            let show = matches!(
                (kind, s.marks),
                (MarkKind::Selected, _)
                    | (MarkKind::Failed, Marks::Failed | Marks::All)
                    | (_, Marks::All)
            );
            if show && b.prompt_line < top {
                d.above = Some((kind, end >= top));
            }
            if show
                && end >= top
                && let (Some(r0), Some(r1)) = (
                    t.abs_line_to_viewport(b.prompt_line.max(top)),
                    t.abs_line_to_viewport(end.min(bottom)),
                )
            {
                d.marks.push(Mark {
                    row0: r0,
                    row1: r1.max(r0),
                    kind,
                });
            }
        }
        d.marks.reverse();
        // Sticky header: the block holding the top line, when its prompt is above it.
        if s.header == Header::Off {
            return;
        }
        let scrolled = t.display_offset() > 0;
        let Some(b) = block_at(t, top).filter(|b| b.prompt_line < top && is_command(b)) else {
            return;
        };
        let want = match s.header {
            Header::Always => true,
            Header::Auto => scrolled || b.running(),
            Header::Off => false,
        };
        let Some(cmd) = b.command.as_deref().filter(|c| !c.is_empty()) else {
            return;
        };
        if !want {
            return;
        }
        let mut h = had_header.unwrap_or_default();
        if h.command != cmd {
            h.command.clear();
            h.command.push_str(cmd);
        }
        h.id = b.id;
        h.exit = b.exit_code;
        h.running = b.running();
        h.duration_ms = b.duration_ms(now_ms);
        d.ticking = h.running;
        d.header = Some(h);
    }
}

// ----- text for copy / send -----------------------------------------------------------------

/// The command line of a block (controls stripped), if known.
pub fn command_text(b: &Block) -> Option<String> {
    b.command
        .as_deref()
        .map(crate::model::sanitize_command)
        .filter(|c| !c.is_empty())
}

/// Command and output, as a shell transcript: `$ cmd` then the output.
pub fn transcript(t: &Terminal, b: &Block) -> String {
    let out = t.block_output(b.id).unwrap_or_default();
    let mut s = String::with_capacity(out.len() + 64);
    if let Some(c) = command_text(b) {
        s.push_str("$ ");
        s.push_str(&c);
        s.push('\n');
    }
    s.push_str(out.trim_end_matches('\n'));
    s
}

/// What "send to agent" pastes: the transcript, plus the exit status when it failed.
pub fn agent_text(t: &Terminal, b: &Block) -> String {
    let mut s = transcript(t, b);
    if let Some(c) = b.exit_code.filter(|c| *c != 0) {
        s.push('\n');
        s.push_str(&i18n::f(K::BlockExit, &[&c.to_string()]));
    }
    s
}

// ----- formatting ---------------------------------------------------------------------------

/// "0.4s", "12s", "3m 05s", "1h 02m" (localized).
pub fn fmt_duration(ms: u64) -> String {
    if ms < 10_000 {
        let tenths = (ms + 50) / 100;
        return i18n::f(K::DurS, &[&format!("{}.{}", tenths / 10, tenths % 10)]);
    }
    i18n::duration(ms / 1000)
}

/// "exit 1 · 2.4s", "running · 12s", "exit 0" (no time when unknown).
pub fn status_text(exit: Option<i32>, running: bool, duration_ms: Option<u64>) -> String {
    let mut s = if running {
        i18n::t(K::BlockRunning).to_owned()
    } else {
        match exit {
            Some(c) => i18n::f(K::BlockExit, &[&c.to_string()]),
            None => i18n::t(K::BlockDone).to_owned(),
        }
    };
    if let Some(d) = duration_ms {
        s.push_str(" · ");
        s.push_str(&fmt_duration(d));
    }
    s
}

/// "1,204" (thousands separators for the fold row).
pub fn group_thousands(n: u64) -> String {
    let d = n.to_string();
    let mut out = String::with_capacity(d.len() + d.len() / 3);
    for (i, c) in d.chars().enumerate() {
        if i > 0 && (d.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Tooltip for a block (gutter hover): status and run time.
pub fn tip(b: &Block, now_ms: u64) -> String {
    status_text(b.exit_code, b.running(), b.duration_ms(now_ms))
}

// ----- drawing ------------------------------------------------------------------------------

/// Where one pane sits, in logical px.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Geom {
    pub rect: Rect,
    /// Text origin inside `rect`.
    pub pad: (f32, f32),
    /// Cell size.
    pub cell: (f32, f32),
    /// How far the rows are pushed down while they scroll (`PaneView::shift`).
    pub shift: f32,
}

impl Geom {
    fn row_y(&self, row: usize) -> f32 {
        self.rect.y + self.pad.1 + self.shift + row as f32 * self.cell.1
    }
}

fn mark_color(t: &Resolved, k: MarkKind) -> Rgba {
    match k {
        MarkKind::Failed => t.gutter_failed,
        MarkKind::Ok => with_alpha(t.done, 0.55),
        MarkKind::Running => with_alpha(t.working, 0.7),
        // Selection is neutral (DESIGN.md): the foreground, so it never reads as a status.
        MarkKind::Selected => t.text,
    }
}

/// Width of a gutter mark (logical px): thin, never wider than the padding allows.
pub fn mark_width(pad_x: f32) -> f32 {
    (pad_x * 0.25).clamp(1.0, 2.0)
}

/// Draw one pane's decorations. `focused`: the pane has keyboard focus (the header is a
/// little stronger there).
pub fn draw(p: &mut dyn Painter, t: &Resolved, g: &Geom, d: &Deco, focused: bool) {
    if d.is_empty() {
        return;
    }
    let (cw, ch) = g.cell;
    // Fold rows: a faint wash across the row and a short count.
    for &(row, hidden) in &d.folds {
        let y = g.row_y(row);
        let r = Rect::new(g.rect.x + g.pad.0, y, g.rect.w - g.pad.0 * 2.0, ch);
        p.rect(r, 4.0_f32.min(ch / 2.0), t.hover);
        let label = if hidden == 1 {
            i18n::t(K::BlockHiddenOne).to_owned()
        } else {
            i18n::f(K::BlockHidden, &[&group_thousands(u64::from(hidden))])
        };
        let size = (ch * 0.72).clamp(9.0, 12.0);
        let (_, th) = p.measure(&label, size, Weight::Regular);
        p.text(
            r.x + cw,
            y + ((ch - th) / 2.0).max(0.0),
            &label,
            size,
            Weight::Regular,
            t.text_faint,
        );
    }
    // Gutter marks in the left padding, a 1 px gap between neighbours.
    let w = mark_width(g.pad.0);
    let x = g.rect.x + ((g.pad.0 - w) / 2.0).max(0.0);
    let above = d.above.filter(|_| g.shift > 0.0);
    if g.shift > 0.0 {
        // Scrolling: marks end where the rows do, not in the padding.
        let top = g.rect.y + g.pad.1;
        let rows = ((g.rect.h - g.pad.1 * 2.0) / ch).floor().max(1.0);
        p.push_clip(Rect::new(g.rect.x, top, g.rect.w, rows * ch));
    }
    let mut bar = |y0: f32, y1: f32, kind| {
        let (y0, y1) = (y0 + 1.0, y1 - 1.0);
        p.rect(
            Rect::new(x, y0, w, (y1 - y0).max(1.0)),
            w / 2.0,
            mark_color(t, kind),
        );
    };
    let line0 = g.row_y(0) - ch;
    if let Some((kind, false)) = above {
        bar(line0, g.row_y(0), kind);
    }
    for (i, m) in d.marks.iter().enumerate() {
        let joined = i == 0 && matches!(above, Some((_, true)));
        let y0 = if joined { line0 } else { g.row_y(m.row0) };
        bar(y0, g.row_y(m.row1 + 1), m.kind);
    }
    if g.shift > 0.0 {
        p.pop_clip();
    }
    if let Some(h) = &d.header {
        draw_header(p, t, g, h, focused);
    }
}

/// Height of the sticky header: the top padding plus one row.
pub fn header_height(g: &Geom) -> f32 {
    (g.pad.1 + g.cell.1).round()
}

fn draw_header(p: &mut dyn Painter, t: &Resolved, g: &Geom, h: &HeaderInfo, focused: bool) {
    let hh = header_height(g);
    let r = Rect::new(g.rect.x, g.rect.y, g.rect.w, hh);
    p.rect(r, 0.0, with_alpha(t.surface, 0.97));
    p.rect(Rect::new(r.x, r.y + hh - 1.0, r.w, 1.0), 0.0, t.hairline);
    let size = 12.0;
    let x0 = r.x + g.pad.0.max(8.0);
    let status_color = if h.running {
        t.working
    } else if h.exit.is_some_and(|c| c != 0) {
        t.failed
    } else {
        t.done
    };
    // Status dot, then the command, then (right) the status and time.
    let cy = r.y + hh / 2.0;
    p.rect(
        Rect::new(x0.round(), (cy - 3.0).round(), 6.0, 6.0),
        3.0,
        status_color,
    );
    let status = status_text(h.exit, h.running, h.duration_ms);
    let (sw, sh) = p.measure(&status, 11.0, Weight::Regular);
    let right = r.x + r.w - g.pad.0.max(8.0);
    let sx = (right - sw).round();
    p.text(
        sx,
        (cy - sh / 2.0).round(),
        &status,
        11.0,
        Weight::Regular,
        t.text_faint,
    );
    let cx = x0 + 6.0 + 8.0;
    let max_w = sx - 12.0 - cx;
    let cmd = fit(p, &h.command, size, max_w);
    let (_, th) = p.measure(&cmd, size, Weight::Regular);
    let color = if focused { t.text } else { t.text_muted };
    p.text(
        cx,
        (cy - th / 2.0).round(),
        &cmd,
        size,
        Weight::Regular,
        color,
    );
}

/// `s` cut with an ellipsis to fit `max_w` (one line; newlines become spaces).
fn fit(p: &mut dyn Painter, s: &str, size: f32, max_w: f32) -> String {
    let one: String = s
        .chars()
        .map(|c| if c == '\n' || c == '\t' { ' ' } else { c })
        .collect();
    if max_w <= 0.0 {
        return String::new();
    }
    if p.measure(&one, size, Weight::Regular).0 <= max_w {
        return one;
    }
    // Binary search on the char count.
    let chars: Vec<char> = one.chars().collect();
    let (mut lo, mut hi) = (0usize, chars.len());
    let mut buf = String::new();
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        buf.clear();
        buf.extend(&chars[..mid]);
        buf.push('…');
        if p.measure(&buf, size, Weight::Regular).0 <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    buf.clear();
    buf.extend(&chars[..lo]);
    let keep = buf.trim_end().len();
    buf.truncate(keep);
    buf.push('…');
    buf
}

/// The display row under a y position (logical px) of a pane, if it is a text row.
pub fn row_at(g: &Geom, y: f32, rows: usize) -> Option<usize> {
    let r = ((y - g.rect.y - g.pad.1 - g.shift) / g.cell.1).floor();
    (r >= 0.0 && (r as usize) < rows).then_some(r as usize)
}

/// Whether a point (logical px) is in the pane's left gutter (where marks are drawn).
pub fn in_gutter(g: &Geom, pos: (f32, f32)) -> bool {
    pos.0 >= g.rect.x
        && pos.0 < g.rect.x + g.pad.0.max(4.0)
        && pos.1 >= g.rect.y
        && pos.1 < g.rect.y + g.rect.h
}

#[cfg(test)]
#[path = "blocks_ui_tests.rs"]
mod tests;
