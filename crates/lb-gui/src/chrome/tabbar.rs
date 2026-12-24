//! The tab bar: lives in the (transparent) macOS title bar. Tabs of the focused session with a
//! status dot, close on hover, `+`, drag to reorder, double-click to rename. On the right: the
//! key-mode pill (when the status bar is off) and the "needs you" badge that opens Activity.

use super::data;
use super::style::*;
use super::widgets::{self, Edit, TextInput, hit, state_fill};
use super::{ChromeLayout, Ctx};
use crate::i18n::{self, K};
use crate::model::ServerView;
use crate::model::{Intent, Overlay};
use crate::theme::{mix, with_alpha};
use crate::ui::{Icon, Input, Painter, Rect, Rgba, Weight};
use lb_proto::model::Session;
use lb_proto::model::StatusState;
use serde_json::json;

const DRAG_SLOP: f32 = 4.0;
const TOOLTIP_DELAY: f64 = 0.6;
const PULSE_PERIOD: f64 = 1.6;
const GAP: f32 = 4.0;
/// Overflowing tabs keep this width and the strip scrolls (wide enough for "build 12" plus
/// the dot and close button).
const TAB_MIN_W: f32 = 120.0;
const FADE_STEPS: usize = 6;
const FADE_STRIP_W: f32 = 4.0;
const FADE_W: f32 = FADE_STEPS as f32 * FADE_STRIP_W;
const EDGE_SCROLL_ZONE: f32 = 32.0;
const EDGE_SCROLL_SPEED: f32 = 360.0;

#[derive(Debug)]
struct Drag {
    server: String,
    tab: String,
    from: usize,
    press_x: f32,
    grab_dx: f32,
    last_time: f64,
    active: bool,
}

#[derive(Debug)]
struct Rename {
    server: String,
    tab: String,
    field: TextInput,
}

#[derive(Default)]
pub struct TabBar {
    drag: Option<Drag>,
    rename: Option<Rename>,
    /// A move we sent that the server has not reflected yet: (tab id, index, sent at).
    pending: Option<(String, usize, f64)>,
    hover: Option<(usize, f64)>,
    /// Horizontal scroll offset of the tab strip in logical px (>= 0).
    scroll: f32,
    /// Accumulated fractional wheel / edge-drag scroll delta (snapped to `GRID`).
    scroll_acc: f32,
    /// Last active tab id observed (reused buffer; scrolled into view when it changes).
    last_active: String,
    /// Last session id observed (reused buffer; resets scroll when switching sessions).
    last_session: String,
    /// Slot rects, reused per frame.
    rects: Vec<Rect>,
    /// Display order (indices into the session's tabs), reused per frame.
    order: Vec<usize>,
    /// Interactive regions from the last frame (everything else is window-drag area).
    pub hot: Vec<Rect>,
    scratch: String,
}

pub fn pulse(time: f64) -> f32 {
    (0.5 + 0.5 * (time * std::f64::consts::TAU / PULSE_PERIOD).sin()) as f32
}

/// The tabs share the strip. When they do not fit, the next one shows less than half of itself:
/// enough to say that there are more, and never only a sliver.
fn tab_w(avail: f32, n: usize) -> f32 {
    const PEEK: f32 = 0.4;
    let n = n as f32;
    let even = (avail - GAP * (n - 1.0)) / n;
    if even >= TAB_MIN_W {
        return even.min(TAB_MAX_W).floor();
    }
    let whole = ((avail - TAB_MIN_W * PEEK) / (TAB_MIN_W + GAP))
        .floor()
        .max(1.0);
    ((avail - GAP * whole) / (whole + PEEK))
        .clamp(TAB_MIN_W, TAB_MAX_W)
        .floor()
}

fn slot_at(x: f32, left: f32, tw: f32, n: usize) -> usize {
    (((x - left) + (tw + GAP) * 0.5) / (tw + GAP))
        .floor()
        .clamp(0.0, n.saturating_sub(1) as f32) as usize
}

/// Horizontally clips `r` to `strip`, returning `None` if there is no overlap.
fn clip_x(r: Rect, strip: Rect) -> Option<Rect> {
    let x0 = r.x.max(strip.x);
    let x1 = r.right().min(strip.right());
    (x1 > x0).then(|| Rect::new(x0, r.y, x1 - x0, r.h))
}

/// Normalized edge auto-scroll direction (-1..=1) while dragging near the strip edges.
fn edge_scroll_dir(mx: f32, strip: Rect) -> f32 {
    if mx < strip.x + EDGE_SCROLL_ZONE {
        -((strip.x + EDGE_SCROLL_ZONE - mx) / EDGE_SCROLL_ZONE).clamp(0.0, 1.0)
    } else if mx > strip.right() - EDGE_SCROLL_ZONE {
        ((mx - (strip.right() - EDGE_SCROLL_ZONE)) / EDGE_SCROLL_ZONE).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// What the strip shares with each tab while drawing it.
struct TabRow<'a> {
    sv: &'a ServerView,
    session: &'a Session,
    strip: Rect,
    tw: f32,
    /// Index (into the session's tabs) of the tab being dragged.
    dragged: Option<usize>,
    active: Option<&'a str>,
}

/// Collected across the tabs of one frame.
#[derive(Default)]
struct TabAcc {
    any_working: bool,
    hovered_now: Option<usize>,
    /// (tab id, new title); an empty tab id means cancelled.
    finish_rename: Option<(String, String)>,
}

/// Approximates a horizontal edge fade from `bg` to transparent using 6 strips of 4 px.
fn draw_edge_fade(p: &mut dyn Painter, x: f32, y: f32, h: f32, bg: Rgba, from_left: bool) {
    for i in 0..FADE_STEPS {
        let sx = x + i as f32 * FADE_STRIP_W;
        let dist = if from_left { i } else { FADE_STEPS - 1 - i };
        let alpha = (FADE_STEPS - dist) as f32 / FADE_STEPS as f32;
        p.rect(
            Rect::new(sx, y, FADE_STRIP_W, h),
            0.0,
            with_alpha(bg, alpha),
        );
    }
}

impl TabBar {
    /// Rect of tab `ti` (index into the session's tabs) on the last frame, logical px.
    pub fn tab_rect(&self, ti: usize) -> Option<Rect> {
        let pos = self.order.iter().position(|&o| o == ti)?;
        self.rects.get(pos).copied()
    }

    pub fn editing(&self) -> bool {
        self.rename.is_some()
    }

    /// Rename the focused tab in place (`tab.rename`), like a double click on it.
    pub fn start_rename(&mut self, st: &crate::model::AppState, f: &crate::model::Focus) {
        let Some(sv) = st.servers.get(&f.server) else {
            return;
        };
        let tab = sv
            .sessions
            .iter()
            .flat_map(|s| &s.tabs)
            .find(|t| t.id == f.tab);
        if let Some(tab) = tab {
            let mut field = TextInput::with_text(data::tab_title(tab, sv));
            field.select_all();
            self.rename = Some(Rename {
                server: sv.id.clone(),
                tab: tab.id.clone(),
                field,
            });
            self.drag = None;
        }
    }

    /// True over empty tab-bar space, where the core may start a native window drag.
    pub fn is_drag_region(&self, l: &ChromeLayout, pos: (f32, f32)) -> bool {
        l.tabbar.contains(pos)
            && pos.0 >= l.tabbar.x + l.titlebar_inset
            && !self.hot.iter().any(|r| r.contains(pos))
    }

    pub fn draw(&mut self, cx: &mut Ctx, l: &ChromeLayout) {
        let t = cx.t;
        let input = cx.input;
        let bar = l.tabbar;
        cx.p.rect(bar, 0.0, t.chrome_bg);
        cx.p.rect(
            Rect::new(bar.x, bar.bottom() - HAIRLINE, bar.w, HAIRLINE),
            0.0,
            t.hairline,
        );
        self.hot.clear();

        // Right cluster, laid out right to left.
        let cy = bar.y + bar.h * 0.5;
        let mut right = self.draw_badge(cx, bar.right() - 8.0, cy) - 4.0;
        if !cx.state.status_bar
            && let Some(mode) = cx.state.mode.as_deref()
        {
            right = draw_mode_pill(cx, right, cy, mode) - 8.0;
        }

        let left = bar.x + l.titlebar_inset.max(8.0);
        let plus_w = 28.0;
        let tabs_right = right - plus_w - GAP;

        let Some((sv, session)) = data::focused_session(cx.state) else {
            self.scroll = 0.0;
            self.scroll_acc = 0.0;
            self.last_active.clear();
            self.last_session.clear();
            let r = Rect::new(left, cy - 14.0, plus_w, 28.0);
            self.hot.push(r);
            self.rects.clear();
            if widgets::icon_button(cx.p, input, r, Icon::Plus, t.text_muted, t) {
                cx.out.push(Intent::Action {
                    name: "session.new".into(),
                    args: json!({}),
                });
            }
            return;
        };
        let n = session.tabs.len();

        let avail = (tabs_right - left).max(0.0);
        let strip = Rect::new(left, bar.y, avail, bar.h);
        let tw = if n == 0 { 0.0 } else { tab_w(avail, n) };
        let content_w = if n == 0 {
            0.0
        } else {
            n as f32 * tw + (n as f32 - 1.0) * GAP
        };
        let max_scroll = (content_w - avail).max(0.0);

        let active = cx.state.focus.as_ref().map(|f| f.tab.as_str());
        self.arrange(input, session, strip, tw, max_scroll, active);

        let mut dragged = None;
        if let Some(d) = self.drag.as_ref().filter(|d| d.active)
            && let Some(from) = session.tabs.iter().position(|t| t.id == d.tab)
        {
            dragged = Some(from);
            let slot = slot_at(input.mouse.0 - d.grab_dx + self.scroll, left, tw, n);
            self.order.clear();
            self.order.extend((0..n).filter(|&i| i != from));
            self.order.insert(slot.min(self.order.len()), from);
        }

        let content_left = (left - self.scroll).round();
        let tab_y = bar.y + ((bar.h - TAB_H) * 0.5).floor();
        self.rects.clear();
        for i in 0..n {
            self.rects.push(Rect::new(
                content_left + i as f32 * (tw + GAP),
                tab_y,
                tw,
                TAB_H,
            ));
        }

        let mut acc = TabAcc::default();
        let row = TabRow {
            sv,
            session,
            strip,
            tw,
            dragged,
            active,
        };
        cx.p.push_clip(strip);
        for pos in 0..self.order.len() {
            self.draw_tab(cx, &row, pos, &mut acc);
        }

        let fade_h = (bar.h - HAIRLINE).max(0.0);
        if self.scroll > 0.0 {
            draw_edge_fade(cx.p, strip.x, bar.y, fade_h, t.chrome_bg, true);
        }
        if self.scroll < max_scroll {
            draw_edge_fade(
                cx.p,
                strip.right() - FADE_W,
                bar.y,
                fade_h,
                t.chrome_bg,
                false,
            );
        }
        cx.p.pop_clip();

        self.finish_press(cx, session, strip, left, tw, acc.finish_rename);
        if self.drag.as_ref().is_some_and(|d| d.active) {
            cx.want_redraw_in(0.0);
        }

        // "+" right after the last tab (pinned at the strip's right edge when overflowing).
        let after = if n == 0 {
            left
        } else {
            (left + content_w + GAP).min(strip.right() + GAP)
        };
        let plus = Rect::new(after, cy - 14.0, plus_w, 28.0);
        self.hot.push(plus);
        if widgets::icon_button(cx.p, input, plus, Icon::Plus, t.text_muted, t) {
            cx.out.push(Intent::Action {
                name: "tab.new".into(),
                args: json!({}),
            });
        }

        if acc.any_working {
            cx.want_redraw_in(0.1);
        }

        self.draw_hover_tooltip(cx, sv, session, strip, acc.hovered_now);
    }

    /// Display order (an in-flight move), scroll (session switch, wheel, edge auto-scroll while
    /// dragging, the active tab into view) and its clamp, before anything is drawn.
    fn arrange(
        &mut self,
        input: &Input,
        session: &Session,
        strip: Rect,
        tw: f32,
        max_scroll: f32,
        active: Option<&str>,
    ) {
        let n = session.tabs.len();
        let avail = strip.w;
        // Display order: the server's order, adjusted by an in-flight move or an active drag.
        self.order.clear();
        self.order.extend(0..n);
        if let Some((id, to, at)) = &self.pending {
            match session.tabs.iter().position(|t| &t.id == id) {
                Some(from) if from != *to && input.time - at < 1.0 => {
                    let v = self.order.remove(from);
                    self.order.insert((*to).min(n - 1), v);
                }
                _ => self.pending = None,
            }
        }

        // Reset scroll when switching sessions.
        if self.last_session != session.id {
            self.scroll = 0.0;
            self.scroll_acc = 0.0;
            self.last_session.clear();
            self.last_session.push_str(&session.id);
            self.last_active.clear();
        }

        // Horizontal scroll via mouse wheel over the strip, snapped to the 4 px grid.
        if max_scroll > 0.0 && input.scroll != 0.0 && strip.contains(input.mouse) {
            self.scroll_acc += wheel_px(input.scroll);
            let steps = (self.scroll_acc / GRID).trunc();
            if steps != 0.0 {
                self.scroll_acc -= steps * GRID;
                self.scroll += steps * GRID;
            }
        }

        if let Some(d) = &mut self.drag {
            if !d.active && input.down && (input.mouse.0 - d.press_x).abs() > DRAG_SLOP {
                d.active = true;
            }
            if d.active && input.down && max_scroll > 0.0 {
                let dt = (input.time - d.last_time).clamp(0.0, 0.05) as f32;
                let dir = edge_scroll_dir(input.mouse.0, strip);
                if dir != 0.0 && dt > 0.0 {
                    self.scroll_acc += dir * EDGE_SCROLL_SPEED * dt;
                    let steps = (self.scroll_acc / GRID).trunc();
                    if steps != 0.0 {
                        self.scroll_acc -= steps * GRID;
                        self.scroll += steps * GRID;
                    }
                }
            }
            d.last_time = input.time;
        }

        // Scroll the newly active tab fully into view when focus changes.
        if let Some(active_id) = active {
            if self.last_active != active_id {
                if let Some(pos) = session
                    .tabs
                    .iter()
                    .position(|t| t.id == active_id)
                    .and_then(|ti| self.order.iter().position(|&o| o == ti))
                {
                    let tab_left = pos as f32 * (tw + GAP);
                    let tab_right = tab_left + tw;
                    if tab_left < self.scroll {
                        self.scroll = tab_left;
                    } else if tab_right > self.scroll + avail {
                        self.scroll = (tab_right - avail).ceil().min(tab_left);
                    }
                }
                self.last_active.clear();
                self.last_active.push_str(active_id);
            }
        } else {
            self.last_active.clear();
        }

        let clamped = self.scroll.clamp(0.0, max_scroll);
        if clamped != self.scroll {
            self.scroll = clamped;
            self.scroll_acc = 0.0;
        }
    }

    /// One tab of the strip (index `pos` in display order).
    fn draw_tab(&mut self, cx: &mut Ctx, row: &TabRow, pos: usize, acc: &mut TabAcc) {
        let t = cx.t;
        let input = cx.input;
        let ti = self.order[pos];
        let tab = &row.session.tabs[ti];
        let mut r = self.rects[pos];
        let is_dragged = row.dragged == Some(ti);
        if is_dragged && let Some(d) = &self.drag {
            r.x = (input.mouse.0 - d.grab_dx)
                .clamp(row.strip.x, (row.strip.right() - row.tw).max(row.strip.x));
        }
        let editing_this = self
            .rename
            .as_ref()
            .is_some_and(|e| e.tab == tab.id && e.server == row.sv.id);
        let Some(vis_r) = clip_x(r, row.strip) else {
            // Keep rename keyboard handling alive even if the renamed tab is scrolled out.
            if editing_this
                && cx.keys
                && let Some(e) = &mut self.rename
            {
                match e.field.handle(input) {
                    Edit::Submit => {
                        acc.finish_rename = Some((tab.id.clone(), e.field.text.clone()))
                    }
                    Edit::Cancel => acc.finish_rename = Some((String::new(), String::new())),
                    _ => {}
                }
            }
            return;
        };
        self.hot.push(vis_r);
        let is_active = row.active == Some(tab.id.as_str());
        let h = hit(input, vis_r);
        let free = self.drag.as_ref().is_none_or(|d| !d.active);
        if h.hover && free {
            acc.hovered_now = Some(ti);
        }

        if is_active || is_dragged {
            cx.p.rect(r, RADIUS_SM, t.bg);
            cx.p.border(r, RADIUS_SM, HAIRLINE, t.hairline);
        } else if free && let Some(f) = state_fill(t, h) {
            cx.p.rect(r, RADIUS_SM, f);
        }

        let st = data::tab_status(tab, row.sv);
        let mut x = r.x + 12.0;
        if st != StatusState::Idle {
            let moving = st == StatusState::Working && !cx.state.reduce_motion;
            let pv = moving.then(|| pulse(input.time));
            acc.any_working |= moving;
            widgets::dot(cx.p, x + DOT * 0.5, r.y + r.h * 0.5, DOT, t.status(st), pv);
            x += DOT + 8.0;
        }

        // [attention] a small accent mark on background tabs with news (agents.rs badge rule).
        if !is_active && super::agents::tab_has_badge(tab, row.sv) {
            // Where the close button appears under the pointer.
            if !h.hover {
                widgets::dot(cx.p, r.right() - 16.0, r.y + r.h * 0.5, 5.0, t.accent, None);
            }
        }

        let close_r = Rect::new(r.right() - 24.0, r.y + 6.0, 16.0, 16.0);

        if editing_this {
            let field_r = Rect::new(x - 4.0, r.y + 4.0, r.right() - x, r.h - 8.0);
            cx.p.rect(field_r, 4.0, t.surface2);
            cx.p.border(field_r, 4.0, HAIRLINE, t.focus_ring);
            if let Some(e) = &mut self.rename {
                if cx.keys {
                    match e.field.handle(input) {
                        Edit::Submit => {
                            acc.finish_rename = Some((tab.id.clone(), e.field.text.clone()))
                        }
                        Edit::Cancel => acc.finish_rename = Some((String::new(), String::new())),
                        _ => {}
                    }
                }
                e.field.draw(
                    cx.p,
                    cx.m,
                    input,
                    field_r.inset(4.0, 0.0),
                    t,
                    i18n::t(K::TabName),
                    true,
                    FONT_SM,
                );
            }
        } else {
            let title = data::tab_title(tab, row.sv);
            let lh = cx.m.line_h(cx.p, FONT_SM, Weight::Medium);
            let (color, weight) = if is_active {
                (t.text, Weight::Medium)
            } else {
                (t.text_muted, Weight::Regular)
            };
            cx.m.draw_fit(
                cx.p,
                x,
                r.center_v(lh),
                title,
                FONT_SM,
                weight,
                color,
                close_r.x - x - 2.0,
            );
            if h.hover
                && free
                && widgets::icon_button_sized(
                    cx.p,
                    input,
                    close_r,
                    Icon::Close,
                    t.text_muted,
                    10.0,
                    t,
                )
            {
                cx.out.push(Intent::Action {
                    name: "tab.close".into(),
                    args: json!({ "server": row.sv.id, "tab": tab.id }),
                });
                return;
            }
        }

        // Press: focus and arm a drag. Double press: rename inline.
        if h.clicked && !editing_this && !close_r.contains(input.mouse) {
            if input.double {
                self.rename = Some(Rename {
                    server: row.sv.id.clone(),
                    tab: tab.id.clone(),
                    field: TextInput::with_text(data::tab_title(tab, row.sv)),
                });
                self.drag = None;
            } else {
                if !is_active && let Some(f) = data::focus_tab(row.sv, row.session, tab) {
                    cx.out.push(Intent::Focus(f));
                }
                self.drag = Some(Drag {
                    server: row.sv.id.clone(),
                    tab: tab.id.clone(),
                    from: ti,
                    press_x: input.mouse.0,
                    grab_dx: input.mouse.0 - r.x,
                    last_time: input.time,
                    active: false,
                });
            }
        }
    }

    /// End of frame: commit the inline rename on a press elsewhere (or its Enter/Escape), and
    /// drop a drag (`tab.move`).
    fn finish_press(
        &mut self,
        cx: &mut Ctx,
        session: &Session,
        strip: Rect,
        left: f32,
        tw: f32,
        mut finish_rename: Option<(String, String)>,
    ) {
        let input = cx.input;
        let n = session.tabs.len();
        // A press anywhere else commits the inline rename.
        if finish_rename.is_none()
            && input.clicked
            && let Some(e) = &self.rename
        {
            let pos = session
                .tabs
                .iter()
                .position(|t| t.id == e.tab)
                .and_then(|i| self.order.iter().position(|&o| o == i));
            if !pos.is_some_and(|p| {
                clip_x(self.rects[p], strip).is_some_and(|vr| vr.contains(input.mouse))
            }) {
                finish_rename = Some((e.tab.clone(), e.field.text.clone()));
            }
        }
        if let Some((tab, title)) = finish_rename
            && let Some(e) = self.rename.take()
            && !tab.is_empty()
        {
            let title = title.trim();
            let same = session
                .tabs
                .iter()
                .find(|x| x.id == tab)
                .is_some_and(|x| x.title == title);
            if !same {
                cx.out.push(Intent::Call {
                    server: e.server,
                    method: "tab.rename".into(),
                    params: json!({ "tab": tab, "title": title }),
                });
            }
        }

        // Drop / end of press.
        if !input.down
            && !input.clicked
            && let Some(d) = self.drag.take()
            && d.active
        {
            let to = slot_at(input.mouse.0 - d.grab_dx + self.scroll, left, tw, n);
            if to != d.from {
                cx.out.push(Intent::Call {
                    server: d.server,
                    method: "tab.move".into(),
                    params: json!({ "tab": d.tab, "index": to }),
                });
                self.pending = Some((d.tab, to, input.time));
            }
        }
    }

    /// Tooltip with `repo · branch` (+ dirty dot) after a short hover.
    fn draw_hover_tooltip(
        &mut self,
        cx: &mut Ctx,
        sv: &ServerView,
        session: &Session,
        strip: Rect,
        hovered_now: Option<usize>,
    ) {
        let input = cx.input;
        match (hovered_now, self.hover) {
            (Some(i), Some((j, _))) if i == j => {}
            (Some(i), _) => self.hover = Some((i, input.time)),
            (None, _) => self.hover = None,
        }
        if let Some((ti, since)) = self.hover
            && self.rename.is_none()
        {
            let waited = input.time - since;
            let git = session.tabs[ti]
                .active_pane
                .as_deref()
                .and_then(|id| sv.panes.get(id))
                .and_then(|p| p.git.as_ref());
            if let Some(g) = git {
                if waited < TOOLTIP_DELAY {
                    cx.want_redraw_in((TOOLTIP_DELAY - waited) as f32 + 0.01);
                } else if let Some(pos) = self.order.iter().position(|&o| o == ti) {
                    self.scratch.clear();
                    self.scratch.push_str(&g.repo);
                    if let Some(b) = &g.branch {
                        self.scratch.push_str(" · ");
                        self.scratch.push_str(b);
                    }
                    let anchor = clip_x(self.rects[pos], strip).unwrap_or(self.rects[pos]);
                    let s = std::mem::take(&mut self.scratch);
                    draw_tooltip(cx, anchor, &s, g.dirty);
                    self.scratch = s;
                }
            }
        }
    }

    /// The needs-you badge (or a quiet bell when nothing needs you). Returns its left edge.
    fn draw_badge(&mut self, cx: &mut Ctx, right: f32, cy: f32) -> f32 {
        let t = cx.t;
        let count = data::needs_you_count(cx.state);
        let toggle = Intent::SetOverlay {
            which: Overlay::Activity,
            open: !cx.state.overlays.activity,
        };
        if count == 0 {
            let r = Rect::new(right - 28.0, cy - 14.0, 28.0, 28.0);
            self.hot.push(r);
            if widgets::icon_button(cx.p, cx.input, r, Icon::Bell, t.text_faint, t) {
                cx.out.push(toggle);
            }
            return r.x;
        }
        use std::fmt::Write;
        self.scratch.clear();
        let _ = write!(self.scratch, "{count}");
        let (tw, lh) = cx.m.measure(cx.p, &self.scratch, FONT_XS, Weight::Bold);
        let w = (8.0 + 12.0 + 4.0 + tw + 8.0).round();
        let r = Rect::new(right - w, cy - 11.0, w, 22.0);
        self.hot.push(r);
        let h = hit(cx.input, r);
        let fill = if h.pressed {
            mix(t.accent, t.text, 0.15)
        } else if h.hover {
            mix(t.accent, t.accent_text, 0.1)
        } else {
            t.accent
        };
        cx.p.rect(r, r.h * 0.5, fill);
        cx.p.icon(
            Rect::new(r.x + 8.0, cy - 6.0, 12.0, 12.0),
            Icon::Bell,
            t.accent_text,
        );
        cx.p.text(
            r.x + 24.0,
            r.center_v(lh),
            &self.scratch,
            FONT_XS,
            Weight::Bold,
            t.accent_text,
        );
        if h.clicked {
            cx.out.push(toggle);
        }
        r.x
    }
}

fn draw_mode_pill(cx: &mut Ctx, right: f32, cy: f32, mode: &str) -> f32 {
    let t = cx.t;
    let (w, lh) = cx.m.measure(cx.p, mode, FONT_XS, Weight::Medium);
    let bw = (w + 16.0).round();
    let r = Rect::new((right - bw).round(), cy - 10.0, bw, 20.0);
    cx.p.rect(r, 10.0, t.selected);
    cx.p.border(r, 10.0, HAIRLINE, t.hairline);
    cx.p.text(
        r.x + 8.0,
        r.center_v(lh),
        mode,
        FONT_XS,
        Weight::Medium,
        t.text,
    );
    r.x
}

fn draw_tooltip(cx: &mut Ctx, anchor: Rect, text: &str, dirty: bool) {
    let t = cx.t;
    let (w, lh) = cx.m.measure(cx.p, text, FONT_SM, Weight::Regular);
    let extra = if dirty { DOT + 8.0 } else { 0.0 };
    let r = Rect::new(
        anchor.x.max(cx.window.x + 4.0),
        anchor.bottom() + 8.0,
        (w + 20.0 + extra).round(),
        24.0,
    );
    cx.p.shadow(r, RADIUS_SM, 12.0, t.shadow);
    cx.p.rect(r, RADIUS_SM, t.surface);
    cx.p.border(r, RADIUS_SM, HAIRLINE, t.hairline);
    cx.p.text(
        r.x + 10.0,
        r.center_v(lh),
        text,
        FONT_SM,
        Weight::Regular,
        t.text_muted,
    );
    if dirty {
        widgets::dot(
            cx.p,
            r.x + 10.0 + w + 8.0 + DOT * 0.5,
            r.y + r.h * 0.5,
            DOT,
            t.waiting,
            None,
        );
    }
}

#[cfg(test)]
#[path = "tabbar_tests.rs"]
mod tests;
