//! The tab bar: lives in the (transparent) macOS title bar. Tabs of the focused session with a
//! status dot, close on hover, `+`, drag to reorder, double-click to rename. On the right: the
//! key-mode pill (when the status bar is off) and the "needs you" badge that opens Activity.

use super::data;
use super::style::*;
use super::widgets::{self, Edit, TextInput, hit, state_fill};
use super::{ChromeLayout, Ctx};
use crate::i18n::{self, K};
use crate::model::{Intent, Overlay};
use crate::theme::{mix, with_alpha};
use crate::ui::{Icon, Painter, Rect, Rgba, Weight};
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
        let tw = if n == 0 {
            0.0
        } else {
            ((avail - GAP * (n as f32 - 1.0)) / n as f32)
                .clamp(TAB_MIN_W, TAB_MAX_W)
                .floor()
        };
        let content_w = if n == 0 {
            0.0
        } else {
            n as f32 * tw + (n as f32 - 1.0) * GAP
        };
        let max_scroll = (content_w - avail).max(0.0);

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
        let active = cx.state.focus.as_ref().map(|f| f.tab.as_str());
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

        let mut any_working = false;
        let mut hovered_now = None;
        // (tab id, new title); an empty tab id means cancelled.
        let mut finish_rename: Option<(String, String)> = None;

        cx.p.push_clip(strip);
        for pos in 0..self.order.len() {
            let ti = self.order[pos];
            let tab = &session.tabs[ti];
            let mut r = self.rects[pos];
            let is_dragged = dragged == Some(ti);
            if is_dragged && let Some(d) = &self.drag {
                r.x = (input.mouse.0 - d.grab_dx).clamp(strip.x, (strip.right() - tw).max(strip.x));
            }
            let editing_this = self
                .rename
                .as_ref()
                .is_some_and(|e| e.tab == tab.id && e.server == sv.id);
            let Some(vis_r) = clip_x(r, strip) else {
                // Keep rename keyboard handling alive even if the renamed tab is scrolled out.
                if editing_this
                    && cx.keys
                    && let Some(e) = &mut self.rename
                {
                    match e.field.handle(input) {
                        Edit::Submit => {
                            finish_rename = Some((tab.id.clone(), e.field.text.clone()))
                        }
                        Edit::Cancel => finish_rename = Some((String::new(), String::new())),
                        _ => {}
                    }
                }
                continue;
            };
            self.hot.push(vis_r);
            let is_active = active == Some(tab.id.as_str());
            let h = hit(input, vis_r);
            let free = self.drag.as_ref().is_none_or(|d| !d.active);
            if h.hover && free {
                hovered_now = Some(ti);
            }

            if is_active || is_dragged {
                cx.p.rect(r, RADIUS_SM, t.bg);
                cx.p.border(r, RADIUS_SM, HAIRLINE, t.hairline);
            } else if free && let Some(f) = state_fill(t, h) {
                cx.p.rect(r, RADIUS_SM, f);
            }

            let st = data::tab_status(tab, sv);
            let mut x = r.x + 12.0;
            if st != StatusState::Idle {
                let pv = (st == StatusState::Working).then(|| pulse(input.time));
                any_working |= st == StatusState::Working;
                widgets::dot(cx.p, x + DOT * 0.5, r.y + r.h * 0.5, DOT, t.status(st), pv);
                x += DOT + 8.0;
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
                                finish_rename = Some((tab.id.clone(), e.field.text.clone()))
                            }
                            Edit::Cancel => finish_rename = Some((String::new(), String::new())),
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
                let title = data::tab_title(tab, sv);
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
                    cx.out.push(Intent::Call {
                        server: sv.id.clone(),
                        method: "tab.close".into(),
                        params: json!({ "tab": tab.id }),
                    });
                    continue;
                }
            }

            // Press: focus and arm a drag. Double press: rename inline.
            if h.clicked && !editing_this && !close_r.contains(input.mouse) {
                if input.double {
                    self.rename = Some(Rename {
                        server: sv.id.clone(),
                        tab: tab.id.clone(),
                        field: TextInput::with_text(data::tab_title(tab, sv)),
                    });
                    self.drag = None;
                } else {
                    if !is_active && let Some(f) = data::focus_tab(sv, session, tab) {
                        cx.out.push(Intent::Focus(f));
                    }
                    self.drag = Some(Drag {
                        server: sv.id.clone(),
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

        if any_working {
            cx.want_redraw_in(0.1);
        }

        // Tooltip with `repo · branch` (+ dirty dot) after a short hover.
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
mod tests {
    use super::*;
    use crate::chrome::testing::*;
    use crate::chrome::text::Measurer;
    use crate::chrome::{self, Ctx};
    use crate::model::AppState;
    use crate::theme::Resolved;
    use crate::ui::{Input, Key};

    struct H {
        bar: TabBar,
        m: Measurer,
        t: Resolved,
        l: ChromeLayout,
        window: Rect,
    }

    impl H {
        fn new(st: &AppState) -> H {
            Self::new_sized(st, 1000.0, 700.0)
        }
        fn new_sized(st: &AppState, w: f32, h: f32) -> H {
            let window = Rect::new(0.0, 0.0, w, h);
            H {
                bar: TabBar::default(),
                m: Measurer::default(),
                t: Resolved::default(),
                l: chrome::layout(window, st),
                window,
            }
        }
        fn frame(&mut self, st: &AppState, input: &Input) -> (Recorder, Vec<Intent>) {
            let mut p = Recorder::default();
            let mut out = Vec::new();
            let mut cx = Ctx {
                p: &mut p,
                m: &mut self.m,
                input,
                state: st,
                t: &self.t,
                out: &mut out,
                keys: true,
                window: self.window,
                redraw_in: None,
            };
            self.bar.draw(&mut cx, &self.l);
            if let Some(s) = cx.redraw_in {
                out.push(Intent::RedrawIn(s));
            }
            (p, out)
        }
        fn tab_center(&self, i: usize) -> (f32, f32) {
            let r = self.bar.rects[i];
            (r.x + r.w * 0.5 - 20.0, r.y + r.h * 0.5)
        }
    }

    fn press(at: (f32, f32)) -> Input {
        Input {
            mouse: at,
            clicked: true,
            down: true,
            ..Default::default()
        }
    }
    fn at(mouse: (f32, f32)) -> Input {
        Input {
            mouse,
            ..Default::default()
        }
    }

    #[test]
    fn draws_tabs_dots_and_badge() {
        let st = fixture();
        let mut h = H::new(&st);
        let (p, out) = h.frame(&st, &Input::default());
        assert_eq!(
            p.texts()[0],
            "2",
            "needs-you count (p1 waiting + p4 failed)"
        );
        for t in ["agents", "server", "tests"] {
            assert!(p.has_text(t), "{t}");
        }
        assert!(p.icons().contains(&Icon::Plus));
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::RedrawIn(s) if *s >= 0.1)),
            "working tab: slow pulse frames, not a busy loop"
        );
        assert!(h.bar.rects[0].x >= h.l.titlebar_inset);
        assert_eq!(p.count_shadows(), 0);
        assert_eq!(p.clip_depth, 0);
    }

    #[test]
    fn click_focuses_tab_and_plus_creates() {
        let st = fixture();
        let mut h = H::new(&st);
        h.frame(&st, &Input::default());
        let (_, out) = h.frame(&st, &press(h.tab_center(1)));
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::Focus(f) if f.tab == "t2" && f.pane == "p3"))
        );
        h.frame(
            &st,
            &Input {
                released: true,
                ..at(h.tab_center(1))
            },
        );
        let plus = h.bar.hot[h.bar.hot.len() - 1];
        let (_, out) = h.frame(&st, &press((plus.x + 10.0, plus.y + 10.0)));
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::Action { name, .. } if name == "tab.new"))
        );
    }

    #[test]
    fn close_on_hover_only() {
        let st = fixture();
        let mut h = H::new(&st);
        h.frame(&st, &Input::default());
        let r = h.bar.rects[2];
        let (p, _) = h.frame(&st, &at((r.x + 20.0, r.y + 10.0)));
        assert!(p.icons().contains(&Icon::Close));
        let (_, out) = h.frame(&st, &press((r.right() - 14.0, r.y + 14.0)));
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::Call { method, params, .. }
            if method == "tab.close" && params["tab"] == "t3"))
        );
        assert!(
            !out.iter().any(|i| matches!(i, Intent::Focus(_))),
            "close does not focus"
        );
        let (p, _) = h.frame(&st, &at((5.0, 600.0)));
        assert!(!p.icons().contains(&Icon::Close));
    }

    #[test]
    fn drag_reorders_with_tab_move() {
        let st = fixture();
        let mut h = H::new(&st);
        h.frame(&st, &Input::default());
        h.frame(&st, &press(h.tab_center(0)));
        let target = h.tab_center(2);
        let (_, out) = h.frame(
            &st,
            &Input {
                down: true,
                ..at(target)
            },
        );
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::RedrawIn(s) if *s == 0.0))
        );
        let (_, out) = h.frame(
            &st,
            &Input {
                released: true,
                ..at(target)
            },
        );
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::Call { method, params, .. }
                if method == "tab.move" && params["tab"] == "t1" && params["index"] == 2)),
            "{out:?}"
        );
        let (p, _) = h.frame(&st, &Input::default());
        let tx = |s: &str| p.text_pos(s).unwrap().0;
        assert!(
            tx("agents") > tx("tests"),
            "pending order holds until the server catches up"
        );
    }

    #[test]
    fn small_jitter_is_not_a_drag() {
        let st = fixture();
        let mut h = H::new(&st);
        h.frame(&st, &Input::default());
        let c = h.tab_center(1);
        h.frame(&st, &press(c));
        let (_, out) = h.frame(
            &st,
            &Input {
                released: true,
                ..at((c.0 + 2.0, c.1))
            },
        );
        assert!(
            !out.iter()
                .any(|i| matches!(i, Intent::Call { method, .. } if method == "tab.move"))
        );
    }

    #[test]
    fn double_click_renames_inline() {
        let st = fixture();
        let mut h = H::new(&st);
        h.frame(&st, &Input::default());
        let c = h.tab_center(1);
        h.frame(
            &st,
            &Input {
                double: true,
                ..press(c)
            },
        );
        assert!(h.bar.editing());
        h.frame(
            &st,
            &Input {
                text: "api".into(),
                ..Default::default()
            },
        );
        let (p, _) = h.frame(&st, &Input::default());
        assert!(p.has_text("api"));
        let (_, out) = h.frame(
            &st,
            &Input {
                keys: vec![Key::Enter],
                ..Default::default()
            },
        );
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::Call { method, params, .. }
            if method == "tab.rename" && params["tab"] == "t2" && params["title"] == "api"))
        );
        assert!(!h.bar.editing());
    }

    #[test]
    fn rename_escape_cancels_and_click_away_commits() {
        let st = fixture();
        let mut h = H::new(&st);
        h.frame(&st, &Input::default());
        h.frame(
            &st,
            &Input {
                double: true,
                ..press(h.tab_center(0))
            },
        );
        h.frame(
            &st,
            &Input {
                text: "zzz".into(),
                ..Default::default()
            },
        );
        let (_, out) = h.frame(
            &st,
            &Input {
                keys: vec![Key::Escape],
                ..Default::default()
            },
        );
        assert!(!out.iter().any(|i| matches!(i, Intent::Call { .. })));
        assert!(!h.bar.editing());

        h.frame(
            &st,
            &Input {
                double: true,
                ..press(h.tab_center(0))
            },
        );
        h.frame(
            &st,
            &Input {
                text: "agents2".into(),
                ..Default::default()
            },
        );
        let (_, out) = h.frame(&st, &press((500.0, 400.0)));
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::Call { method, params, .. }
            if method == "tab.rename" && params["title"] == "agents2"))
        );
    }

    #[test]
    fn badge_opens_activity_and_mode_pill() {
        let mut st = fixture();
        st.mode = Some("resize".into());
        let mut h = H::new(&st);
        let (p, _) = h.frame(&st, &Input::default());
        assert!(p.has_text("resize"));
        let badge = h.bar.hot[0];
        let (_, out) = h.frame(&st, &press((badge.x + 5.0, badge.y + 5.0)));
        assert!(out.iter().any(|i| matches!(
            i,
            Intent::SetOverlay {
                which: Overlay::Activity,
                open: true
            }
        )));
        st.status_bar = true;
        let (p, _) = h.frame(&st, &Input::default());
        assert!(
            !p.has_text("resize"),
            "the status bar shows the mode instead"
        );
    }

    #[test]
    fn tooltip_after_delay_shows_git() {
        let st = fixture();
        let mut h = H::new(&st);
        h.frame(&st, &Input::default());
        let c = h.tab_center(1);
        let (p, out) = h.frame(&st, &Input { time: 1.0, ..at(c) });
        assert!(!p.has_text("ladybird · main"));
        assert!(out.iter().any(|i| matches!(i, Intent::RedrawIn(_))));
        let (p, _) = h.frame(&st, &Input { time: 1.7, ..at(c) });
        assert!(p.has_text("ladybird · main"));
        assert!(p.has_text("server"), "the tab title itself stays clean");
    }

    #[test]
    fn drag_region_excludes_tabs_and_traffic_lights() {
        let st = fixture();
        let mut h = H::new(&st);
        h.frame(&st, &Input::default());
        assert!(!h.bar.is_drag_region(&h.l, h.tab_center(0)));
        assert!(h.bar.is_drag_region(&h.l, (800.0, 18.0)));
        if h.l.titlebar_inset > 0.0 {
            assert!(!h.bar.is_drag_region(&h.l, (20.0, 18.0)));
        }
    }

    #[test]
    fn many_tabs_shrink_to_a_minimum() {
        let mut st = fixture();
        if let Some(sv) = st.servers.get_mut("local") {
            for i in 0..30 {
                sv.sessions[0]
                    .tabs
                    .push(tab(&format!("x{i}"), "a long tab title here", &["p5"]));
            }
        }
        let mut h = H::new(&st);
        let (p, _) = h.frame(&st, &Input::default());
        assert!(h.bar.rects.iter().all(|r| r.w >= 56.0));
        assert_eq!(p.clip_depth, 0);
    }

    fn many_tabs_state(count: usize, active_idx: usize) -> AppState {
        let mut st = fixture();
        let sv = st.servers.get_mut("local").unwrap();
        sv.sessions[0].tabs.clear();
        for i in 0..count {
            let id = format!("t{i}");
            let title = format!("tab-{i:02}");
            sv.sessions[0].tabs.push(tab(&id, &title, &["p5"]));
        }
        let active_id = format!("t{active_idx}");
        sv.sessions[0].active_tab = Some(active_id.clone());
        st.focus.as_mut().unwrap().tab = active_id;
        st
    }

    fn strip_clip(p: &Recorder) -> Rect {
        p.ops
            .iter()
            .find_map(|o| match o {
                Op::PushClip(r) => Some(*r),
                _ => None,
            })
            .expect("tab strip push_clip")
    }

    fn fade_rects(p: &Recorder, bg: Rgba, x_start: f32, x_end: f32) -> Vec<(Rect, f32)> {
        p.ops
            .iter()
            .filter_map(|o| match o {
                Op::Rect(r, rad, c)
                    if *rad == 0.0
                        && (r.w - FADE_STRIP_W).abs() < 0.01
                        && r.x >= x_start - 0.01
                        && r.right() <= x_end + 0.01
                        && (c.0[0] - bg.0[0]).abs() < 1e-4
                        && (c.0[1] - bg.0[1]).abs() < 1e-4
                        && (c.0[2] - bg.0[2]).abs() < 1e-4 =>
                {
                    Some((*r, c.0[3]))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn overflow_clips_scrolls_active_into_view_and_fades_left() {
        let st = many_tabs_state(30, 25);
        let mut h = H::new_sized(&st, 900.0, 600.0);
        let (p, _) = h.frame(&st, &Input::default());
        assert_eq!(p.clip_depth, 0);
        assert!(h.bar.rects.iter().all(|r| r.w >= TAB_MIN_W));
        assert!(h.bar.scroll > 0.0);

        let strip = strip_clip(&p);
        assert!(strip.x >= h.l.titlebar_inset);

        // Active tab 25 is fully inside the visible strip.
        let r25 = h.bar.rects[25];
        assert!(
            r25.x >= strip.x && r25.right() <= strip.right(),
            "active tab {r25:?} must fit inside strip {strip:?}"
        );

        // Every tab text drawn is strictly inside the PushClip(strip)..PopClip scope,
        // and no completely off-screen tab emits text.
        let mut in_clip = false;
        for op in &p.ops {
            match op {
                Op::PushClip(r) if *r == strip => in_clip = true,
                Op::PopClip => in_clip = false,
                Op::Text(_, _, s, ..) if s.starts_with("tab-") => {
                    assert!(in_clip, "tab text {s:?} drawn outside strip clip");
                    let idx: usize = s.trim_start_matches("tab-").parse().unwrap();
                    let tr = h.bar.rects[idx];
                    assert!(
                        tr.right() > strip.x && tr.x < strip.right(),
                        "off-screen tab {s:?} ({tr:?}) should not be drawn outside {strip:?}"
                    );
                }
                _ => {}
            }
        }
        assert!(p.has_text("tab-25"));
        assert!(!p.has_text("tab-00"));

        // Left edge fade appears with 6 strips of 4 px and decreasing alpha.
        let left_fade = fade_rects(&p, h.t.chrome_bg, strip.x, strip.x + FADE_W);
        assert_eq!(left_fade.len(), FADE_STEPS, "{left_fade:?}");
        for w in left_fade.windows(2) {
            assert!(w[0].1 > w[1].1, "left fade alpha must decrease inward");
        }
        // Tabs 26..29 are still to the right, so right fade also appears.
        let right_fade = fade_rects(&p, h.t.chrome_bg, strip.right() - FADE_W, strip.right());
        assert_eq!(right_fade.len(), FADE_STEPS, "{right_fade:?}");
        for w in right_fade.windows(2) {
            assert!(w[0].1 < w[1].1, "right fade alpha must increase outward");
        }

        // "+" button stays visible pinned right after the strip.
        let plus = *h.bar.hot.last().unwrap();
        assert_eq!(plus.x, strip.right() + GAP);
        assert!(plus.right() <= 900.0);
        assert!(p.icons().contains(&Icon::Plus));
    }

    #[test]
    fn three_tabs_have_no_fade_and_no_scroll() {
        let st = fixture();
        let mut h = H::new_sized(&st, 900.0, 600.0);
        let (p, _) = h.frame(&st, &Input::default());
        assert_eq!(h.bar.scroll, 0.0);
        let strip = strip_clip(&p);
        assert!(fade_rects(&p, h.t.chrome_bg, strip.x, strip.x + FADE_W).is_empty());
        assert!(fade_rects(&p, h.t.chrome_bg, strip.right() - FADE_W, strip.right()).is_empty());
    }

    #[test]
    fn wheel_scroll_shifts_visible_tabs_on_grid_and_click_focuses_right_tab() {
        let st = many_tabs_state(30, 0);
        let mut h = H::new_sized(&st, 900.0, 600.0);
        let (p0, _) = h.frame(&st, &Input::default());
        let strip = strip_clip(&p0);
        assert!(p0.has_text("tab-00"));
        assert!(!p0.has_text("tab-12"));
        assert!(fade_rects(&p0, h.t.chrome_bg, strip.x, strip.x + FADE_W).is_empty());
        assert_eq!(
            fade_rects(&p0, h.t.chrome_bg, strip.right() - FADE_W, strip.right()).len(),
            FADE_STEPS
        );

        // Scroll right by 1002 px -> snapped to 1000 px (multiple of GRID = 4).
        let (p1, _) = h.frame(
            &st,
            &Input {
                mouse: (strip.x + 100.0, strip.y + 16.0),
                scroll: -1002.0,
                ..Default::default()
            },
        );
        assert_eq!(h.bar.scroll, 1000.0);
        assert_eq!(h.bar.scroll % GRID, 0.0);
        assert!(!p1.has_text("tab-00"));
        assert!(p1.has_text("tab-12"));

        // Click a visible tab after scrolling -> emits Focus for tab 12.
        let r12 = h.bar.rects[12];
        assert!(r12.x >= strip.x && r12.right() <= strip.right());
        let (_, out) = h.frame(&st, &press((r12.x + 20.0, r12.y + 14.0)));
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::Focus(f) if f.tab == "t12")),
            "{out:?}"
        );
        h.frame(
            &st,
            &Input {
                released: true,
                ..at((r12.x + 20.0, r12.y + 14.0))
            },
        );

        // Active tab didn't change from t0 while scrolling, so scroll persists across frames.
        let _ = h.frame(&st, &Input::default());
        assert_eq!(h.bar.scroll, 1000.0);

        // Overscrolling clamps to [0, max_scroll].
        let _ = h.frame(
            &st,
            &Input {
                mouse: (strip.x + 100.0, strip.y + 16.0),
                scroll: -99999.0,
                ..Default::default()
            },
        );
        let max_scroll = h.bar.scroll;
        assert!(max_scroll > 1000.0);
        let (pend, _) = h.frame(&st, &Input::default());
        assert!(fade_rects(&pend, h.t.chrome_bg, strip.right() - FADE_W, strip.right()).is_empty());
        assert_eq!(
            fade_rects(&pend, h.t.chrome_bg, strip.x, strip.x + FADE_W).len(),
            FADE_STEPS
        );

        let _ = h.frame(
            &st,
            &Input {
                mouse: (strip.x + 100.0, strip.y + 16.0),
                scroll: 99999.0,
                ..Default::default()
            },
        );
        assert_eq!(h.bar.scroll, 0.0);
    }

    #[test]
    fn active_tab_change_scrolls_into_view() {
        let mut st = many_tabs_state(30, 0);
        let mut h = H::new_sized(&st, 900.0, 600.0);
        let (p0, _) = h.frame(&st, &Input::default());
        let strip = strip_clip(&p0);
        assert_eq!(h.bar.scroll, 0.0);

        st.focus.as_mut().unwrap().tab = "t28".into();
        let _ = h.frame(&st, &Input::default());
        let r28 = h.bar.rects[28];
        assert!(r28.x >= strip.x && r28.right() <= strip.right());

        st.focus.as_mut().unwrap().tab = "t2".into();
        let _ = h.frame(&st, &Input::default());
        let r2 = h.bar.rects[2];
        assert!(r2.x >= strip.x && r2.right() <= strip.right());
    }

    #[test]
    fn drag_near_edge_auto_scrolls() {
        let st = many_tabs_state(30, 0);
        let mut h = H::new_sized(&st, 900.0, 600.0);
        let (p0, _) = h.frame(&st, &Input::default());
        let strip = strip_clip(&p0);
        let start = h.tab_center(1);
        h.frame(
            &st,
            &Input {
                time: 1.0,
                ..press(start)
            },
        );

        // Drag to the right edge zone over multiple frames.
        let edge_x = strip.right() - 4.0;
        let mut saw_redraw = false;
        for step in 1..=6 {
            let (_, out) = h.frame(
                &st,
                &Input {
                    down: true,
                    time: 1.0 + step as f64 * 0.05,
                    ..at((edge_x, start.1))
                },
            );
            saw_redraw |= out
                .iter()
                .any(|i| matches!(i, Intent::RedrawIn(s) if *s == 0.0));
        }
        assert!(saw_redraw, "active drag requests immediate redraw");
        assert!(h.bar.scroll > 0.0, "dragging near right edge auto-scrolls");
    }

    #[test]
    fn clipped_tab_outside_strip_ignores_clicks() {
        let st = many_tabs_state(30, 25);
        let mut h = H::new_sized(&st, 900.0, 600.0);
        let (p, _) = h.frame(&st, &Input::default());
        let mut strip = strip_clip(&p);
        // Scroll until a tab is partially clipped off the left edge (r.x < strip.x < r.right()).
        let mut found = None;
        for _ in 0..40 {
            found = h
                .bar
                .rects
                .iter()
                .position(|r| r.x < strip.x && r.right() > strip.x + 4.0);
            if found.is_some() {
                break;
            }
            h.bar.scroll -= 12.0;
            let (p, _) = h.frame(&st, &Input::default());
            strip = strip_clip(&p);
        }
        let clipped_idx = found.expect("expected a partially clipped tab on left edge");
        let r = h.bar.rects[clipped_idx];
        let outside_x = r.x.max(0.0) + 1.0;
        assert!(outside_x < strip.x);
        let (_, out) = h.frame(&st, &press((outside_x, r.y + r.h * 0.5)));
        assert!(
            !out.iter().any(|i| matches!(i, Intent::Focus(_))),
            "click outside strip over clipped tab must not focus"
        );
    }
}
