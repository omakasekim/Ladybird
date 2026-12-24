//! Drawing and input of the review overlay (immediate mode, like the rest of the chrome).

use super::code::{add_color, del_color, fit_path};
use super::diff::{FileDiff, Status};
use super::{Confirm, Mode, ReviewView};
use crate::chrome::Ctx;
use crate::chrome::dialogs;
use crate::chrome::style::*;
use crate::chrome::widgets::{self, ButtonKind, Edit, hit};
use crate::i18n::{self, K};
use crate::model::{Confirm as Question, Overlay};
use crate::theme::contrast::{MIN_TEXT, over};
use crate::theme::{Resolved, readable};
use crate::ui::{Icon, Key, Rect, Rgba, Weight};
use lb_proto::model::StatusState;
use std::fmt::Write as _;

pub const HEADER_H: f32 = 44.0;
pub const STRIP_H: f32 = 30.0;
pub const FOOTER_H: f32 = 26.0;
pub const FILE_ROW_H: f32 = 24.0;
/// Below this width the file list is hidden (`f` shows it).
const LIST_MIN_W: f32 = 560.0;
/// Columns one sideways key press moves.
const H_STEP: isize = 8;
/// The colour of a file's letter, which is also read on a chosen row.
fn status_color(t: &Resolved, s: Status) -> Rgba {
    let c = match s {
        Status::Added => add_color(t),
        Status::Deleted => del_color(t),
        Status::Renamed | Status::Copied => t.ansi[4],
        Status::Modified => t.ansi[3],
    };
    let chosen = Rgba(over(t.selected.0, t.surface.0));
    readable(c, &[t.surface, chosen], t.text, MIN_TEXT)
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

impl ReviewView {
    /// Draws the overlay over `area` (the workspace) and handles its input.
    pub fn draw(&mut self, cx: &mut Ctx, area: Rect, opened: bool) {
        let _ = opened;
        self.poll();
        // The click or key that opens a question is not its answer.
        let asked = self.mode != Mode::Browse;
        if !asked {
            self.keys(cx);
        }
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
        // Until there are files, the list says why; a narrow window gives the diff all the room.
        let show = self.files().is_empty()
            || self.diff_loading
            || self.show_files.unwrap_or(body.w >= LIST_MIN_W);
        self.files_shown = show;
        let list_w = (body.w * 0.3).clamp(180.0, 340.0).min(body.w * 0.5);
        let (list, right) = body.take_left(list_w);
        let diff = if show {
            Rect::new(right.x + GRID * 2.0, right.y, right.w - GRID * 2.0, right.h)
        } else {
            body
        };
        // Before the header: its button names the other view.
        self.choose_view(cx, diff);
        self.header(cx, header);
        if self.worktrees.len() > 1 {
            self.strip(cx, strip);
        }
        if show {
            cx.p.rect(
                Rect::new(list.right(), list.y, HAIRLINE, list.h),
                0.0,
                cx.t.hairline,
            );
            self.file_list(cx, list.inset(0.0, GRID));
        }
        self.diff_area(cx, diff);
        self.footer(cx, footer);
        // Dialogs on top; input goes to them only.
        match self.mode.clone() {
            Mode::Compose if asked => self.compose_dialog(cx, panel),
            Mode::Confirm(c) if asked => self.confirm_dialog(cx, panel, &c),
            _ => {}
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
        for k in &input.keys {
            match k {
                Key::Escape => cx.close(Overlay::Review),
                Key::Down => self.select_file(self.file + 1),
                Key::Up => self.select_file(self.file.saturating_sub(1)),
                Key::Enter => self.toggle_expand(),
                Key::Left => self.scroll_columns(-H_STEP),
                Key::Right => self.scroll_columns(H_STEP),
                Key::PageDown => self.scroll_by(self.page as isize),
                Key::PageUp => self.scroll_by(-(self.page as isize)),
                Key::Home => self.jump_to_top(),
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
                's' | 'v' => self.toggle_split(),
                'h' => self.scroll_columns(-H_STEP),
                'l' => self.scroll_columns(H_STEP),
                'x' => self.more_context(false),
                'X' => self.more_context(true),
                'f' => {
                    let shown = self.files_shown;
                    self.show_files = Some(!shown);
                }
                ' ' => self.scroll_by(self.page as isize),
                'g' => self.jump_to_top(),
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
    }

    /// `s`: the other view, for as long as the overlay lives.
    pub(crate) fn toggle_split(&mut self) {
        let split = !self.split;
        self.layout = Some(split);
        self.keeping_place(|v| v.split = split);
    }

    fn cycle_worktree(&mut self, d: isize) {
        let n = self.worktrees.len();
        if n < 2 {
            return;
        }
        let i = (self.wt as isize + d).rem_euclid(n as isize) as usize;
        self.select_worktree(i);
    }

    fn header(&mut self, cx: &mut Ctx, r: Rect) {
        let t = cx.t;
        let lh = cx.m.line_h(cx.p, FONT_LG, Weight::Medium);
        let y = r.center_v(lh);
        let mut x = r.x;
        let title = i18n::t(K::RvTitle);
        let title_w = cx.m.width(cx.p, title, FONT_LG, Weight::Medium);
        // Buttons, right to left.
        let bh = HEADER_BTN_H;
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
            x += cx.p.text(x, y, title, FONT_LG, Weight::Medium, t.text);
        }
        // The main one stands at the right, as everywhere.
        let mut clicked = None;
        for ((k, label, kind), w) in buttons[..shown].iter().zip(&widths) {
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
            Some(K::RvSplit) => self.toggle_split(),
            _ => {}
        }
        // Worktree title and stats between the title and the buttons.
        let Some(w) = self.current() else {
            return;
        };
        x += GRID * 3.0;
        let mut s = String::new();
        let _ = write!(s, "{} → {}", w.branch, w.into);
        // Not on this machine: said before what may be cut.
        let on = self.remote.as_ref();
        let on = on.map_or(String::new(), |r| i18n::f(K::RvOn, &[&r.name]));
        let mut room = right - x - GRID * 2.0;
        for (text, size, weight, color) in [
            (w.title(), FONT, Weight::Medium, t.text),
            (on.as_str(), FONT_SM, Weight::Regular, t.text),
            (s.as_str(), FONT_SM, Weight::Mono, t.text_muted),
        ] {
            if text.is_empty() {
                continue;
            }
            let lh = cx.m.line_h(cx.p, size, weight);
            let y = r.center_v(lh);
            let w = cx.m.draw_fit(cx.p, x, y, text, size, weight, color, room);
            x += w + GRID * 2.0;
            room -= w + GRID * 2.0;
        }
        s.clear();
        stats_text(&mut s, w.files, w.insertions, w.deletions, w.ahead, w.dirty);
        let lh3 = cx.m.line_h(cx.p, FONT_SM, Weight::Regular);
        cx.m.draw_fit(
            cx.p,
            x,
            r.center_v(lh3),
            &s,
            FONT_SM,
            Weight::Regular,
            t.text_muted,
            room,
        );
    }

    /// The worktrees in a row, the chosen one always among them; at the end how many have no room.
    fn strip(&mut self, cx: &mut Ctx, r: Rect) {
        const COUNT_W: f32 = 40.0;
        let t = cx.t;
        let widths: Vec<f32> = self
            .worktrees
            .iter()
            .map(|w| cx.m.width(cx.p, w.title(), FONT_SM, Weight::Medium) + 20.0)
            .collect();
        let all: f32 = widths.iter().map(|w| w + GRID).sum::<f32>() - GRID;
        let room = if all <= r.w { r.w } else { r.w - COUNT_W };
        let mut first = 0;
        let upto = |first: usize| -> f32 {
            widths[first..=self.wt]
                .iter()
                .map(|w| w + GRID)
                .sum::<f32>()
                - GRID
        };
        while first < self.wt && upto(first) > room {
            first += 1;
        }
        let mut x = r.x;
        let mut pick = None;
        let mut shown = 0;
        for (i, w) in self.worktrees.iter().enumerate().skip(first) {
            // One with a very long name is cut rather than left out.
            let cw = if i == first {
                widths[i].min(room)
            } else {
                widths[i]
            };
            if x + cw > r.x + room {
                break;
            }
            shown += 1;
            let label = w.title();
            let c = Rect::new(x, r.center_v(22.0), cw, 22.0);
            let h = hit(cx.input, c);
            let sel = i == self.wt;
            if sel {
                cx.p.rect(c, RADIUS_SM, t.selected);
            } else if h.hover {
                cx.p.rect(c, RADIUS_SM, t.hover);
            }
            let lh = cx.m.line_h(cx.p, FONT_SM, Weight::Medium);
            cx.m.draw_fit(
                cx.p,
                c.x + 10.0,
                c.center_v(lh),
                label,
                FONT_SM,
                Weight::Medium,
                if sel { t.text } else { t.text_muted },
                cw - 20.0,
            );
            if h.clicked && cx.keys && self.mode == Mode::Browse {
                pick = Some(i);
            }
            x += cw + GRID;
        }
        let hidden = self.worktrees.len() - shown;
        if hidden > 0 {
            let s = format!("+{hidden}");
            let w = cx.m.width(cx.p, &s, FONT_SM, Weight::Regular);
            let lh = cx.m.line_h(cx.p, FONT_SM, Weight::Regular);
            let at = (r.right() - w, r.center_v(lh));
            cx.p.text(at.0, at.1, &s, FONT_SM, Weight::Regular, t.text_muted);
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
    // The file name matters most: a long path loses its front.
    let cell = cx.m.width(cx.p, "0", FONT_SM, Weight::Mono).max(1.0);
    let room = row.right() - 16.0 - sw - x;
    let name = fit_path(&f.display(), (room.max(0.0) / cell) as usize);
    let lh = cx.m.line_h(cx.p, FONT_SM, Weight::Mono);
    cx.p.text(x, row.center_v(lh), &name, FONT_SM, Weight::Mono, t.text);
}

/// The `key what · key what` hint line: keys in the code font, only whole hints.
fn key_hints(cx: &mut Ctx, mut x: f32, r: Rect, s: &str) {
    let t = cx.t;
    let lh = cx.m.line_h(cx.p, FONT_XS, Weight::Regular);
    let y = r.center_v(lh);
    for hint in s.split(" · ") {
        let (key, what) = hint.split_once(' ').unwrap_or(("", hint));
        let kw = cx.m.width(cx.p, key, FONT_XS, Weight::Mono);
        let w = cx.m.width(cx.p, what, FONT_XS, Weight::Regular);
        if x + kw + 5.0 + w > r.right() {
            return;
        }
        cx.p.text(x, y, key, FONT_XS, Weight::Mono, t.text_muted);
        cx.p.text(
            x + kw + 5.0,
            y,
            what,
            FONT_XS,
            Weight::Regular,
            t.text_faint,
        );
        x += kw + 5.0 + w + GRID * 3.0;
    }
}

impl ReviewView {
    fn footer(&mut self, cx: &mut Ctx, r: Rect) {
        let t = cx.t;
        let lh = cx.m.line_h(cx.p, FONT_XS, Weight::Regular);
        let y = r.center_v(lh);
        let mut x = r.x;
        if let Some((m, err)) = &self.message {
            let c = t.ink(if *err {
                StatusState::Failed
            } else {
                StatusState::Done
            });
            x +=
                cx.m.draw_fit(cx.p, x, y, m, FONT_XS, Weight::Medium, c, r.w * 0.5) + GRID * 4.0;
        } else if self.mode == Mode::Busy {
            x += cx.p.text(
                x,
                y,
                i18n::t(K::RvWorking),
                FONT_XS,
                Weight::Medium,
                t.text_muted,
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
                t.ink(StatusState::Waiting),
                r.w * 0.4,
            ) + GRID * 4.0;
        }
        key_hints(cx, x, r, i18n::t(K::RvKeys));
    }

    /// Asks like every other question, and takes `y` and `n` as well.
    fn confirm_dialog(&mut self, cx: &mut Ctx, panel: Rect, c: &Confirm) {
        cx.p.rect(panel, RADIUS_LG, cx.t.scrim);
        let (title, body) = self.confirm_text(c);
        let yes = i18n::t(match c {
            Confirm::Approve => K::RvApprove,
            Confirm::Discard => K::RvDiscard,
            Confirm::Send { .. } => K::Send,
        });
        let question = Question {
            title,
            body,
            yes: yes.to_owned(),
            danger: *c == Confirm::Discard,
        };
        let answer = dialogs::ask(cx, panel, &question, &mut self.buttons);
        if !cx.keys {
            return;
        }
        let typed = match cx.input.text.as_str() {
            _ if cx.input.mods.cmd || cx.input.mods.ctrl => None,
            "y" => Some(true),
            "n" => Some(false),
            _ => None,
        };
        match answer.or(typed) {
            Some(true) => self.confirm(cx.out),
            Some(false) => self.cancel(),
            None => {}
        }
    }

    /// Says that something happens on another machine, when it does.
    fn there(&self, mut body: String) -> String {
        if let Some(r) = &self.remote {
            body.push(' ');
            i18n::fmt_into(&mut body, K::RvThere, &[&r.name]);
        }
        body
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
                (title, self.there(body))
            }
            Confirm::Discard => (
                i18n::f(K::RvConfirmDiscard, &[w.title()]),
                self.there(i18n::f(
                    K::RvConfirmDiscardBody,
                    &[&w.branch, &w.ahead.to_string(), &w.dirty.to_string()],
                )),
            ),
            Confirm::Send { text, .. } => {
                (i18n::f(K::RvConfirmSend, &[w.title()]), format!("“{text}”"))
            }
        }
    }

    fn compose_dialog(&mut self, cx: &mut Ctx, panel: Rect) {
        const TITLE_H: f32 = 20.0;
        const FIELD_H: f32 = 32.0;
        const HINT_H: f32 = 16.0;
        const SPACE: f32 = 12.0;
        let t = cx.t;
        cx.p.rect(panel, RADIUS_LG, t.scrim);
        let h = TITLE_H + SPACE + FIELD_H + SPACE + HINT_H;
        let (_, d) = dialogs::panel(cx, panel, h);
        let who = self
            .current()
            .map(|w| w.title().to_string())
            .unwrap_or_default();
        cx.m.draw_fit(
            cx.p,
            d.x,
            d.y,
            &i18n::f(K::RvComposeTitle, &[&who]),
            FONT_LG,
            Weight::Medium,
            t.text,
            d.w,
        );
        let field = Rect::new(d.x, d.y + TITLE_H + SPACE, d.w, FIELD_H);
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
            d.x,
            (field.bottom() + SPACE + (HINT_H - lh) * 0.5).round(),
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
