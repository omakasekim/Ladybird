//! Drawing and input of the review overlay (immediate mode, like the rest of the chrome).

use super::diff::{FileDiff, LineKind, Status};
use super::lex::Tok;
use super::{Confirm, Mode, ReviewView, Row};
use crate::chrome::Ctx;
use crate::chrome::style::*;
use crate::chrome::widgets::{self, ButtonKind, Edit, hit};
use crate::i18n::{self, K};
use crate::model::Overlay;
use crate::theme::{Resolved, mix, with_alpha};
use crate::ui::{Icon, Key, Rect, Rgba, Weight};
use std::fmt::Write as _;

pub const HEADER_H: f32 = 44.0;
pub const STRIP_H: f32 = 30.0;
pub const FOOTER_H: f32 = 26.0;
pub const FILE_ROW_H: f32 = 24.0;
pub const ROW_H: f32 = 18.0;
const DIFF_FONT: f32 = FONT_SM;

fn add_color(t: &Resolved) -> Rgba {
    t.ansi[2]
}
fn del_color(t: &Resolved) -> Rgba {
    t.ansi[1]
}

fn tok_color(t: &Resolved, k: Tok) -> Rgba {
    match k {
        Tok::Plain => t.text,
        Tok::Keyword => mix(t.ansi[5], t.text, 0.15),
        Tok::String => mix(t.ansi[3], t.text, 0.3),
        Tok::Comment => t.text_faint,
        Tok::Number => mix(t.ansi[6], t.text, 0.2),
    }
}

fn status_color(t: &Resolved, s: Status) -> Rgba {
    match s {
        Status::Added => add_color(t),
        Status::Deleted => del_color(t),
        Status::Renamed | Status::Copied => t.ansi[4],
        Status::Modified => t.ansi[3],
    }
}

/// Status word (accessibility, tooltips).
pub fn status_word(s: Status) -> &'static str {
    i18n::t(match s {
        Status::Added => K::RvAdded,
        Status::Deleted => K::RvDeleted,
        Status::Modified => K::RvModified,
        Status::Renamed => K::RvRenamed,
        Status::Copied => K::RvCopied,
    })
}

/// Tabs to 4 spaces for drawing (spans are byte ranges into the original text).
fn draw_code(
    cx: &mut Ctx,
    x: f32,
    y: f32,
    text: &str,
    spans: &[(usize, usize, Tok)],
    color_override: Option<Rgba>,
) {
    let mut x = x;
    let mut buf = String::new();
    let t = cx.t;
    let whole = [(0, text.len(), Tok::Plain)];
    let spans = if spans.is_empty() { &whole[..] } else { spans };
    for &(s, e, k) in spans {
        let Some(part) = text.get(s..e) else { continue };
        buf.clear();
        if part.contains('\t') {
            buf.push_str(&part.replace('\t', "    "));
        } else {
            buf.push_str(part);
        }
        let c = color_override.unwrap_or_else(|| tok_color(t, k));
        x += cx.p.text(x, y, &buf, DIFF_FONT, Weight::Regular, c);
    }
}

impl ReviewView {
    /// Draws the overlay over `area` (the workspace) and handles its input.
    pub fn draw(&mut self, cx: &mut Ctx, area: Rect, opened: bool) {
        let _ = opened;
        self.poll();
        let panel = area.inset(GRID * 2.0, GRID * 2.0);
        self.panel = panel;
        widgets::panel(cx.p, panel, cx.t);
        let inner = panel.inset(GRID * 3.0, GRID * 2.0);
        let (header, rest) = inner.take_top(HEADER_H);
        let (footer, rest) = rest.take_bottom(FOOTER_H);
        let (strip, body) = if self.worktrees.len() > 1 {
            rest.take_top(STRIP_H)
        } else {
            (Rect::default(), rest)
        };
        self.header(cx, header);
        if self.worktrees.len() > 1 {
            self.strip(cx, strip);
        }
        let list_w = (body.w * 0.3).clamp(180.0, 340.0);
        let (list, diff) = body.take_left(list_w);
        cx.p.rect(
            Rect::new(list.right(), list.y, HAIRLINE, list.h),
            0.0,
            cx.t.hairline,
        );
        self.file_list(cx, list.inset(0.0, GRID));
        self.diff_area(
            cx,
            Rect::new(diff.x + GRID * 2.0, diff.y, diff.w - GRID * 2.0, diff.h),
        );
        self.footer(cx, footer);
        // Dialogs on top; input goes to them only.
        match self.mode.clone() {
            Mode::Compose => self.compose_dialog(cx, panel),
            Mode::Confirm(c) => self.confirm_dialog(cx, panel, &c),
            Mode::Browse => self.keys(cx),
            Mode::Busy => {}
        }
        if self.listing || self.diff_loading || self.mode == Mode::Busy {
            // The worker wakes us; this is a fallback for a missed wake.
            cx.want_redraw_in(0.25);
        }
    }

    fn keys(&mut self, cx: &mut Ctx) {
        if !cx.keys {
            return;
        }
        let input = cx.input;
        let n = self.files().len();
        for k in &input.keys {
            match k {
                Key::Escape => cx.close(Overlay::Review),
                Key::Down => self.select_file(self.file + 1),
                Key::Up => self.select_file(self.file.saturating_sub(1)),
                Key::Enter => self.toggle_expand(),
                Key::PageDown => self.scroll_by(self.page as isize),
                Key::PageUp => self.scroll_by(-(self.page as isize)),
                Key::Home => self.scroll = 0,
                Key::End => self.scroll_by(isize::MAX / 2),
                Key::Tab if input.mods.shift => self.cycle_worktree(-1),
                Key::Tab => self.cycle_worktree(1),
                _ => {}
            }
        }
        if input.mods.cmd || input.mods.ctrl {
            return;
        }
        for c in input.text.chars() {
            match c {
                'j' => self.select_file(self.file + 1),
                'k' => self.select_file(self.file.saturating_sub(1)),
                'n' => self.step_hunk(true),
                'p' => self.step_hunk(false),
                's' | 'v' => {
                    self.split = !self.split;
                    self.scroll = 0;
                }
                ' ' => self.scroll_by(self.page as isize),
                'g' => self.scroll = 0,
                'G' => self.scroll_by(isize::MAX / 2),
                ']' => self.cycle_worktree(1),
                '[' => self.cycle_worktree(-1),
                'a' => self.ask(Confirm::Approve),
                'd' => self.ask(Confirm::Discard),
                'r' => self.compose(),
                'R' => self.reload(),
                'q' => cx.close(Overlay::Review),
                _ => {}
            }
        }
        let _ = n;
    }

    fn cycle_worktree(&mut self, d: isize) {
        let n = self.worktrees.len();
        if n < 2 {
            return;
        }
        let i = (self.wt as isize + d).rem_euclid(n as isize) as usize;
        self.select_worktree(i);
    }

    pub(crate) fn scroll_by(&mut self, d: isize) {
        let len = self.rows().len();
        let max = len.saturating_sub(self.page.max(1));
        let v = (self.scroll as isize)
            .saturating_add(d)
            .clamp(0, max as isize);
        self.scroll = v as usize;
    }

    fn header(&mut self, cx: &mut Ctx, r: Rect) {
        let t = cx.t;
        let lh = cx.m.line_h(cx.p, FONT_LG, Weight::Bold);
        let y = r.center_v(lh);
        let mut x = r.x;
        let title = i18n::t(K::RvTitle);
        let title_w = cx.m.width(cx.p, title, FONT_LG, Weight::Bold);
        // Buttons, right to left.
        let bh = 28.0;
        let by = r.center_v(bh);
        let mut right = r.right();
        let close = Rect::new(right - bh, by, bh, bh);
        if widgets::icon_button(cx.p, cx.input, close, Icon::Close, t.text_muted, t) && cx.keys {
            cx.close(Overlay::Review);
        }
        right -= bh + GRID * 2.0;
        let have = self.current().is_some() && self.mode == Mode::Browse;
        let view_label = i18n::t(if self.split { K::RvUnified } else { K::RvSplit });
        let buttons: [(K, &str, ButtonKind); 4] = [
            (K::RvApprove, i18n::t(K::RvApprove), ButtonKind::Primary),
            (K::RvRequest, i18n::t(K::RvRequest), ButtonKind::Secondary),
            (K::RvDiscard, i18n::t(K::RvDiscard), ButtonKind::Secondary),
            (K::RvSplit, view_label, ButtonKind::Ghost),
        ];
        // A narrow window keeps the buttons that fit, most important first (every action
        // also has its key in the footer), then the title if there is room: nothing overlaps.
        let widths: Vec<f32> = buttons
            .iter()
            .map(|(_, label, _)| cx.m.width(cx.p, label, FONT, Weight::Medium) + 24.0)
            .collect();
        let need = |n: usize| -> f32 { widths[..n].iter().map(|w| w + GRID * 2.0).sum() };
        let fits = |n: usize, lead: f32| r.x + lead + need(n) <= right;
        let with_title = title_w + GRID * 3.0;
        let mut shown = buttons.len();
        while shown > 0 && !fits(shown, with_title) {
            shown -= 1;
        }
        let mut show_title = true;
        if shown == 0 {
            // Not even Approve next to the title: the buttons win.
            while shown < buttons.len() && fits(shown + 1, 0.0) {
                shown += 1;
            }
            show_title = shown == 0 && fits(0, with_title);
        }
        if show_title {
            x += cx.p.text(x, y, title, FONT_LG, Weight::Bold, t.text);
        }
        let mut clicked = None;
        for ((k, label, kind), w) in buttons[..shown].iter().zip(&widths).rev() {
            let w = *w;
            let br = Rect::new(right - w, by, w, bh);
            right -= w + GRID * 2.0;
            if widgets::button(cx.p, cx.m, cx.input, br, label, *kind, t) && cx.keys {
                clicked = Some(*k);
            }
        }
        match clicked {
            Some(K::RvApprove) if have => self.ask(Confirm::Approve),
            Some(K::RvDiscard) if have => self.ask(Confirm::Discard),
            Some(K::RvRequest) if have => self.compose(),
            Some(K::RvSplit) => {
                self.split = !self.split;
                self.scroll = 0;
            }
            _ => {}
        }
        // Worktree title and stats between the title and the buttons.
        let Some(w) = self.current() else {
            return;
        };
        x += GRID * 3.0;
        let mut s = String::new();
        let _ = write!(s, "{}  {} → {}", w.title(), w.branch, w.into);
        let room = right - x - GRID * 2.0;
        let lh2 = cx.m.line_h(cx.p, FONT, Weight::Medium);
        let used = cx.m.draw_fit(
            cx.p,
            x,
            r.center_v(lh2),
            &s,
            FONT,
            Weight::Medium,
            t.text,
            room,
        );
        s.clear();
        stats_text(&mut s, w.files, w.insertions, w.deletions, w.ahead, w.dirty);
        let lh3 = cx.m.line_h(cx.p, FONT_SM, Weight::Regular);
        cx.m.draw_fit(
            cx.p,
            x + used + GRID * 3.0,
            r.center_v(lh3),
            &s,
            FONT_SM,
            Weight::Regular,
            t.text_muted,
            room - used - GRID * 3.0,
        );
    }

    fn strip(&mut self, cx: &mut Ctx, r: Rect) {
        let t = cx.t;
        let mut x = r.x;
        let mut pick = None;
        for (i, w) in self.worktrees.iter().enumerate() {
            let label = w.title();
            let tw = cx.m.width(cx.p, label, FONT_SM, Weight::Medium);
            let cw = tw + 20.0;
            if x + cw > r.right() {
                break;
            }
            let c = Rect::new(x, r.center_v(22.0), cw, 22.0);
            let h = hit(cx.input, c);
            let sel = i == self.wt;
            if sel {
                cx.p.rect(c, RADIUS_SM, t.selected);
            } else if h.hover {
                cx.p.rect(c, RADIUS_SM, t.hover);
            }
            let lh = cx.m.line_h(cx.p, FONT_SM, Weight::Medium);
            cx.p.text(
                c.x + 10.0,
                c.center_v(lh),
                label,
                FONT_SM,
                Weight::Medium,
                if sel { t.text } else { t.text_muted },
            );
            if h.clicked && cx.keys && self.mode == Mode::Browse {
                pick = Some(i);
            }
            x += cw + GRID;
        }
        if let Some(i) = pick {
            self.select_worktree(i);
        }
    }

    fn file_list(&mut self, cx: &mut Ctx, r: Rect) {
        let t = cx.t;
        let lh = cx.m.line_h(cx.p, FONT_SM, Weight::Regular);
        let msg = if self.listing && self.worktrees.is_empty() {
            Some(i18n::t(K::RvLoading).to_string())
        } else if let Some(e) = &self.list_error {
            Some(i18n::f(K::RvFailed, &[e]))
        } else if self.worktrees.is_empty() {
            Some(i18n::t(K::RvNone).to_string())
        } else if self.diff_loading {
            Some(i18n::t(K::RvLoading).to_string())
        } else if let Some(e) = &self.diff_error {
            Some(i18n::f(K::RvFailed, &[e]))
        } else if self.files().is_empty() {
            Some(i18n::t(K::RvNoChanges).to_string())
        } else {
            None
        };
        if let Some(m) = msg {
            cx.m.draw_fit(
                cx.p,
                r.x + GRID * 2.0,
                r.y + GRID * 2.0,
                &m,
                FONT_SM,
                Weight::Regular,
                t.text_muted,
                r.w - GRID * 4.0,
            );
            return;
        }
        let visible = ((r.h / FILE_ROW_H).floor() as usize).max(1);
        self.files_page = visible;
        if r.contains(cx.input.mouse) && cx.input.scroll != 0.0 && cx.keys {
            let d = (wheel_px(cx.input.scroll) / FILE_ROW_H).round() as isize;
            let max = self.files().len().saturating_sub(visible);
            self.file_scroll = (self.file_scroll as isize + d).clamp(0, max as isize) as usize;
        }
        let n = self.files().len();
        let mut pick = None;
        cx.p.push_clip(r);
        for i in self.file_scroll..n.min(self.file_scroll + visible + 1) {
            let row = Rect::new(
                r.x,
                r.y + (i - self.file_scroll) as f32 * FILE_ROW_H,
                r.w - GRID * 2.0,
                FILE_ROW_H,
            );
            let h = hit(cx.input, row);
            if i == self.file {
                cx.p.rect(row, RADIUS_SM, t.selected);
            } else if h.hover {
                cx.p.rect(row, RADIUS_SM, t.hover);
            }
            if h.clicked && cx.keys && self.mode == Mode::Browse {
                pick = Some(i);
            }
            if let Some(f) = self.diff.as_ref().and_then(|d| d.files.get(i)) {
                file_row(cx, row, f, lh);
            }
        }
        cx.p.pop_clip();
        if let Some(i) = pick {
            self.select_file(i);
        }
    }
}

fn file_row(cx: &mut Ctx, row: Rect, f: &FileDiff, lh: f32) {
    let t = cx.t;
    let y = row.center_v(lh);
    let letter = if f.binary && f.status == Status::Modified {
        "B"
    } else {
        f.status.letter()
    };
    cx.p.text(
        row.x + 8.0,
        y,
        letter,
        FONT_SM,
        Weight::Bold,
        status_color(t, f.status),
    );
    let mut stats = String::new();
    if !f.binary && !f.hunks.is_empty() {
        let _ = write!(stats, "+{} −{}", f.adds, f.dels);
    }
    let sw = cx.m.width(cx.p, &stats, FONT_XS, Weight::Regular);
    let lhx = cx.m.line_h(cx.p, FONT_XS, Weight::Regular);
    cx.p.text(
        row.right() - 8.0 - sw,
        row.center_v(lhx),
        &stats,
        FONT_XS,
        Weight::Regular,
        t.text_muted,
    );
    let mut x = row.x + 26.0;
    if f.unsafe_path {
        cx.p.icon(
            Rect::new(x, row.center_v(ICON), ICON, ICON),
            Icon::Warn,
            del_color(t),
        );
        x += ICON + 4.0;
    }
    let name = f.display();
    cx.m.draw_fit(
        cx.p,
        x,
        y,
        &name,
        FONT_SM,
        Weight::Regular,
        t.text,
        row.right() - 16.0 - sw - x,
    );
}

impl ReviewView {
    fn diff_area(&mut self, cx: &mut Ctx, r: Rect) {
        if self.files().is_empty() {
            return;
        }
        let (title, body) = r.take_top(28.0);
        let visible = ((body.h / ROW_H).floor() as usize).max(1);
        self.page = visible;
        if body.contains(cx.input.mouse) && cx.input.scroll != 0.0 && cx.keys {
            let d = (wheel_px(cx.input.scroll) / ROW_H).round() as isize;
            self.scroll_by(d);
        }
        let len = self.rows().len();
        self.scroll = self.scroll.min(len.saturating_sub(1));
        let start = self.scroll;
        let rows: Vec<Row> = self.rows()[start..len.min(start + visible + 1)].to_vec();
        let Some(file) = self.diff.as_ref().and_then(|d| d.files.get(self.file)) else {
            return;
        };
        self.file_title(cx, title, file);
        self.draw_rows(cx, body, file, &rows);
    }

    fn file_title(&self, cx: &mut Ctx, title: Rect, file: &FileDiff) {
        let t = cx.t;
        let lh = cx.m.line_h(cx.p, FONT, Weight::Medium);
        let mut s = file.display();
        if file.unsafe_path {
            s.push_str("  ⚠ ");
            s.push_str(i18n::t(K::RvUnsafePath));
        }
        if file.crlf {
            s.push_str("  CRLF");
        }
        if let (Some(a), Some(b)) = (&file.old_mode, &file.new_mode) {
            let _ = write!(s, "  {a} → {b}");
        }
        cx.m.draw_fit(
            cx.p,
            title.x,
            title.center_v(lh),
            &s,
            FONT,
            Weight::Medium,
            t.text,
            title.w,
        );
    }

    fn draw_rows(&self, cx: &mut Ctx, body: Rect, file: &FileDiff, rows: &[Row]) {
        let t = cx.t;
        let lh = cx.m.line_h(cx.p, DIFF_FONT, Weight::Regular);
        // Gutter: wide enough for the biggest line number.
        let maxno = file.hunks.last().map_or(1, |h| {
            (h.old_start + h.old_len).max(h.new_start + h.new_len)
        });
        let digits = maxno.max(1).ilog10() as usize + 1;
        let mut probe = String::new();
        for _ in 0..digits {
            probe.push('0');
        }
        let num_w = cx.m.width(cx.p, &probe, FONT_XS, Weight::Regular) + 10.0;
        cx.p.push_clip(body);
        for (i, row) in rows.iter().enumerate() {
            let y = body.y + i as f32 * ROW_H;
            let rr = Rect::new(body.x, y, body.w, ROW_H);
            let ty = rr.center_v(lh);
            match *row {
                Row::Hunk(hi) => {
                    let h = &file.hunks[hi];
                    cx.p.rect(rr, 0.0, with_alpha(t.ansi[4], 0.10));
                    let mut s = String::new();
                    let _ = write!(
                        s,
                        "@@ -{},{} +{},{} @@ {}",
                        h.old_start, h.old_len, h.new_start, h.new_len, h.section
                    );
                    cx.m.draw_fit(
                        cx.p,
                        rr.x + 6.0,
                        ty,
                        &s,
                        DIFF_FONT,
                        Weight::Regular,
                        t.text_muted,
                        rr.w - 12.0,
                    );
                }
                Row::Line(hi, li) => {
                    let l = &file.hunks[hi].lines[li];
                    let x = self.gutter(cx, rr, num_w, ty, l.old, l.new, l.kind);
                    let code = Rect::new(x, rr.y, rr.right() - x, rr.h);
                    cx.p.push_clip(code);
                    self.code_line(cx, code.x + 4.0, ty, file, hi, li);
                    cx.p.pop_clip();
                }
                Row::Pair(a, b) => {
                    let half = (rr.w - GRID) * 0.5;
                    let left = Rect::new(rr.x, rr.y, half, rr.h);
                    let right = Rect::new(rr.x + half + GRID, rr.y, half, rr.h);
                    cx.p.rect(
                        Rect::new(rr.x + half + GRID * 0.5, rr.y, HAIRLINE, rr.h),
                        0.0,
                        t.hairline,
                    );
                    for (side, cell, old) in [(a, left, true), (b, right, false)] {
                        let Some((hi, li)) = side else {
                            cx.p.rect(cell, 0.0, with_alpha(t.text_faint, 0.06));
                            continue;
                        };
                        let l = &file.hunks[hi].lines[li];
                        let kind = if l.kind == LineKind::Context {
                            LineKind::Context
                        } else {
                            l.kind
                        };
                        let no = if old { l.old } else { l.new };
                        let x = self.gutter1(cx, cell, num_w, ty, no, kind);
                        let code = Rect::new(x, cell.y, cell.right() - x, cell.h);
                        cx.p.push_clip(code);
                        self.code_line(cx, code.x + 4.0, ty, file, hi, li);
                        cx.p.pop_clip();
                    }
                }
                Row::More(n) => {
                    let s = i18n::f(K::RvMoreLines, &[&n.to_string()]);
                    cx.p.text(rr.x + 6.0, ty, &s, DIFF_FONT, Weight::Medium, t.accent);
                }
                Row::Cut(n) => {
                    let s = i18n::f(K::RvCutLines, &[&n.to_string()]);
                    cx.p.text(rr.x + 6.0, ty, &s, DIFF_FONT, Weight::Medium, t.waiting);
                }
                Row::Binary => {
                    cx.p.text(
                        rr.x + 6.0,
                        ty,
                        i18n::t(K::RvBinary),
                        DIFF_FONT,
                        Weight::Regular,
                        t.text_muted,
                    );
                }
                Row::NoText => {
                    cx.p.text(
                        rr.x + 6.0,
                        ty,
                        i18n::t(K::RvNoText),
                        DIFF_FONT,
                        Weight::Regular,
                        t.text_muted,
                    );
                }
            }
        }
        cx.p.pop_clip();
    }

    fn code_line(&self, cx: &mut Ctx, x: f32, y: f32, f: &FileDiff, hi: usize, li: usize) {
        let l = &f.hunks[hi].lines[li];
        if l.kind == LineKind::NoNewline {
            let c = cx.t.text_faint;
            cx.p.text(x, y, &l.text, DIFF_FONT, Weight::Regular, c);
            return;
        }
        draw_code(cx, x, y, &l.text, self.spans(hi, li), None);
    }

    /// Unified gutter: old and new numbers plus the +/- marker; row tint. Returns the code x.
    #[allow(clippy::too_many_arguments)]
    fn gutter(
        &self,
        cx: &mut Ctx,
        rr: Rect,
        num_w: f32,
        ty: f32,
        old: Option<u32>,
        new: Option<u32>,
        kind: LineKind,
    ) -> f32 {
        let t = cx.t;
        tint(cx, rr, kind);
        let mut s = String::new();
        let lhx = cx.m.line_h(cx.p, FONT_XS, Weight::Regular);
        let ny = rr.center_v(lhx);
        for (i, n) in [old, new].into_iter().enumerate() {
            if let Some(n) = n {
                s.clear();
                let _ = write!(s, "{n}");
                let w = cx.m.width(cx.p, &s, FONT_XS, Weight::Regular);
                let right = rr.x + num_w * (i as f32 + 1.0) - 6.0;
                cx.p.text(right - w, ny, &s, FONT_XS, Weight::Regular, t.text_faint);
            }
        }
        let x = rr.x + num_w * 2.0;
        marker(cx, x, ty, kind);
        x + 12.0
    }

    /// Split gutter: one number.
    fn gutter1(
        &self,
        cx: &mut Ctx,
        rr: Rect,
        num_w: f32,
        ty: f32,
        no: Option<u32>,
        kind: LineKind,
    ) -> f32 {
        let t = cx.t;
        tint(cx, rr, kind);
        if let Some(n) = no {
            let s = n.to_string();
            let lhx = cx.m.line_h(cx.p, FONT_XS, Weight::Regular);
            let w = cx.m.width(cx.p, &s, FONT_XS, Weight::Regular);
            cx.p.text(
                rr.x + num_w - 6.0 - w,
                rr.center_v(lhx),
                &s,
                FONT_XS,
                Weight::Regular,
                t.text_faint,
            );
        }
        marker(cx, rr.x + num_w, ty, kind);
        rr.x + num_w + 12.0
    }

    fn footer(&mut self, cx: &mut Ctx, r: Rect) {
        let t = cx.t;
        let lh = cx.m.line_h(cx.p, FONT_XS, Weight::Regular);
        let y = r.center_v(lh);
        let mut x = r.x;
        if let Some((m, err)) = &self.message {
            let c = if *err { t.failed } else { t.done };
            x +=
                cx.m.draw_fit(cx.p, x, y, m, FONT_XS, Weight::Medium, c, r.w * 0.5) + GRID * 4.0;
        } else if self.mode == Mode::Busy {
            x += cx.p.text(
                x,
                y,
                i18n::t(K::RvWorking),
                FONT_XS,
                Weight::Medium,
                t.working,
            ) + GRID * 4.0;
        }
        if let Some(d) = &self.diff
            && d.is_truncated()
        {
            let s = match &d.truncated {
                Some(n) => i18n::f(K::RvTruncated, &[n]),
                None => i18n::f(K::RvCutLines, &[&d.cut_lines.to_string()]),
            };
            x += cx.m.draw_fit(
                cx.p,
                x,
                y,
                &s,
                FONT_XS,
                Weight::Medium,
                t.waiting,
                r.w * 0.4,
            ) + GRID * 4.0;
        }
        cx.m.draw_fit(
            cx.p,
            x,
            y,
            i18n::t(K::RvKeys),
            FONT_XS,
            Weight::Regular,
            t.text_faint,
            r.right() - x,
        );
    }

    fn dialog_rect(panel: Rect, h: f32) -> Rect {
        let w = 460.0f32.min(panel.w - 32.0);
        Rect::new(
            (panel.x + (panel.w - w) * 0.5).round(),
            (panel.y + panel.h * 0.3).round(),
            w,
            h,
        )
    }

    fn confirm_dialog(&mut self, cx: &mut Ctx, panel: Rect, c: &Confirm) {
        let t = cx.t;
        cx.p.rect(panel, RADIUS_LG, t.scrim);
        let d = Self::dialog_rect(panel, 150.0);
        cx.p.rect(d, RADIUS_LG, t.surface);
        cx.p.border(d, RADIUS_LG, HAIRLINE, t.hairline);
        let (title, body) = self.confirm_text(c);
        let lh = cx.m.line_h(cx.p, FONT_LG, Weight::Bold);
        cx.m.draw_fit(
            cx.p,
            d.x + 20.0,
            d.y + 18.0,
            &title,
            FONT_LG,
            Weight::Bold,
            t.text,
            d.w - 40.0,
        );
        cx.m.draw_fit(
            cx.p,
            d.x + 20.0,
            d.y + 22.0 + lh,
            &body,
            FONT_SM,
            Weight::Regular,
            t.text_muted,
            d.w - 40.0,
        );
        let bh = 30.0;
        let ok_label = i18n::t(match c {
            Confirm::Approve => K::RvApprove,
            Confirm::Discard => K::RvDiscard,
            Confirm::Send { .. } => K::Send,
        });
        let ok_w = cx.m.width(cx.p, ok_label, FONT, Weight::Medium) + 28.0;
        let ok = Rect::new(d.right() - 20.0 - ok_w, d.bottom() - 16.0 - bh, ok_w, bh);
        let cancel_w = cx.m.width(cx.p, i18n::t(K::Cancel), FONT, Weight::Medium) + 28.0;
        let cancel = Rect::new(ok.x - GRID * 2.0 - cancel_w, ok.y, cancel_w, bh);
        let yes = widgets::button(cx.p, cx.m, cx.input, ok, ok_label, ButtonKind::Primary, t);
        let no = widgets::button(
            cx.p,
            cx.m,
            cx.input,
            cancel,
            i18n::t(K::Cancel),
            ButtonKind::Secondary,
            t,
        );
        if !cx.keys {
            return;
        }
        let typed_yes = !cx.input.mods.cmd && !cx.input.mods.ctrl && cx.input.text == "y";
        let typed_no = !cx.input.mods.cmd && !cx.input.mods.ctrl && cx.input.text == "n";
        if no || typed_no || cx.input.keys.contains(&Key::Escape) {
            self.cancel();
        } else if yes || typed_yes || cx.input.keys.contains(&Key::Enter) {
            self.confirm(cx.out);
        }
    }

    /// Title and body of the confirmation for `c`.
    pub fn confirm_text(&self, c: &Confirm) -> (String, String) {
        let Some(w) = self.current() else {
            return (String::new(), String::new());
        };
        match c {
            Confirm::Approve => {
                let title = i18n::f(K::RvConfirmMerge, &[&w.branch, &w.into]);
                let mut body = i18n::f(
                    K::RvConfirmMergeBody,
                    &[&w.ahead.to_string(), &w.files.to_string()],
                );
                if w.dirty > 0 {
                    body.push(' ');
                    body.push_str(&i18n::f(K::RvConfirmCommit, &[&w.dirty.to_string()]));
                }
                (title, body)
            }
            Confirm::Discard => (
                i18n::f(K::RvConfirmDiscard, &[w.title()]),
                i18n::f(
                    K::RvConfirmDiscardBody,
                    &[&w.branch, &w.ahead.to_string(), &w.dirty.to_string()],
                ),
            ),
            Confirm::Send { text, .. } => {
                (i18n::f(K::RvConfirmSend, &[w.title()]), format!("“{text}”"))
            }
        }
    }

    fn compose_dialog(&mut self, cx: &mut Ctx, panel: Rect) {
        let t = cx.t;
        cx.p.rect(panel, RADIUS_LG, t.scrim);
        let d = Self::dialog_rect(panel, 130.0);
        cx.p.rect(d, RADIUS_LG, t.surface);
        cx.p.border(d, RADIUS_LG, HAIRLINE, t.hairline);
        let who = self
            .current()
            .map(|w| w.title().to_string())
            .unwrap_or_default();
        cx.m.draw_fit(
            cx.p,
            d.x + 20.0,
            d.y + 18.0,
            &i18n::f(K::RvComposeTitle, &[&who]),
            FONT_LG,
            Weight::Bold,
            t.text,
            d.w - 40.0,
        );
        let field = Rect::new(d.x + 20.0, d.y + 52.0, d.w - 40.0, 32.0);
        let ed = if cx.keys {
            self.compose.handle(cx.input)
        } else {
            Edit::None
        };
        widgets::input_box(
            cx.p,
            cx.m,
            cx.input,
            field,
            &mut self.compose,
            t,
            i18n::t(K::RvComposePlaceholder),
            true,
        );
        let lh = cx.m.line_h(cx.p, FONT_XS, Weight::Regular);
        cx.p.text(
            d.x + 20.0,
            field.bottom() + 12.0 + (16.0 - lh) * 0.5,
            i18n::t(K::RvComposeHint),
            FONT_XS,
            Weight::Regular,
            t.text_faint,
        );
        match ed {
            Edit::Submit => self.submit_compose(cx.state),
            Edit::Cancel => self.cancel(),
            _ => {}
        }
    }
}

fn tint(cx: &mut Ctx, rr: Rect, kind: LineKind) {
    let t = cx.t;
    match kind {
        LineKind::Add => cx.p.rect(rr, 0.0, with_alpha(add_color(t), 0.14)),
        LineKind::Del => cx.p.rect(rr, 0.0, with_alpha(del_color(t), 0.14)),
        _ => {}
    }
}

fn marker(cx: &mut Ctx, x: f32, y: f32, kind: LineKind) {
    let t = cx.t;
    let (m, c) = match kind {
        LineKind::Add => ("+", add_color(t)),
        LineKind::Del => ("−", del_color(t)),
        _ => return,
    };
    cx.p.text(x, y, m, DIFF_FONT, Weight::Bold, c);
}

/// "3 files +10 −2 · 2 commits · 1 uncommitted"
pub fn stats_text(s: &mut String, files: u64, ins: u64, del: u64, ahead: u64, dirty: u64) {
    i18n::fmt_into(
        s,
        K::RvStats,
        &[&files.to_string(), &ins.to_string(), &del.to_string()],
    );
    if ahead > 0 {
        s.push_str(" · ");
        i18n::fmt_into(s, K::RvAhead, &[&ahead.to_string()]);
    }
    if dirty > 0 {
        s.push_str(" · ");
        i18n::fmt_into(s, K::RvDirty, &[&dirty.to_string()]);
    }
}
