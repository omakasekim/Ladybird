//! The tab bar: lives in the (transparent) macOS title bar. Tabs of the focused session with a
//! status dot, close on hover, `+`, drag to reorder, double-click to rename. On the right: the
//! key-mode pill (when the status bar is off) and the "needs you" badge that opens Activity.

use super::data;
use super::style::*;
use super::widgets::{self, Edit, TextInput, hit, state_fill};
use super::{ChromeLayout, Ctx};
use crate::model::{Intent, Overlay};
use crate::theme::mix;
use crate::ui::{Icon, Rect, Weight};
use lb_proto::model::StatusState;
use serde_json::json;

const DRAG_SLOP: f32 = 4.0;
const TOOLTIP_DELAY: f64 = 0.6;
const PULSE_PERIOD: f64 = 1.6;
const GAP: f32 = 4.0;

#[derive(Debug)]
struct Drag {
    server: String,
    tab: String,
    from: usize,
    press_x: f32,
    grab_dx: f32,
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

impl TabBar {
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
        let tw = if n == 0 {
            0.0
        } else {
            ((avail - GAP * (n as f32 - 1.0)) / n as f32)
                .clamp(56.0, TAB_MAX_W)
                .floor()
        };
        self.rects.clear();
        for i in 0..n {
            self.rects.push(Rect::new(
                left + i as f32 * (tw + GAP),
                bar.y + ((bar.h - TAB_H) * 0.5).floor(),
                tw,
                TAB_H,
            ));
        }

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
        if let Some(d) = &mut self.drag
            && !d.active
            && input.down
            && (input.mouse.0 - d.press_x).abs() > DRAG_SLOP
        {
            d.active = true;
        }
        let mut dragged = None;
        if let Some(d) = self.drag.as_ref().filter(|d| d.active)
            && let Some(from) = session.tabs.iter().position(|t| t.id == d.tab)
        {
            dragged = Some(from);
            let slot = slot_at(input.mouse.0 - d.grab_dx, left, tw, n);
            self.order.clear();
            self.order.extend((0..n).filter(|&i| i != from));
            self.order.insert(slot.min(self.order.len()), from);
        }

        let active = cx.state.focus.as_ref().map(|f| f.tab.as_str());
        let mut any_working = false;
        let mut hovered_now = None;
        // (tab id, new title); an empty tab id means cancelled.
        let mut finish_rename: Option<(String, String)> = None;

        for pos in 0..self.order.len() {
            let ti = self.order[pos];
            let tab = &session.tabs[ti];
            let mut r = self.rects[pos];
            let is_dragged = dragged == Some(ti);
            if is_dragged && let Some(d) = &self.drag {
                r.x = (input.mouse.0 - d.grab_dx).clamp(left, (tabs_right - tw).max(left));
            }
            self.hot.push(r);
            let is_active = active == Some(tab.id.as_str());
            let h = hit(input, r);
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
            let editing_this = self
                .rename
                .as_ref()
                .is_some_and(|e| e.tab == tab.id && e.server == sv.id);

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
                        "Tab name",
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
                        active: false,
                    });
                }
            }
        }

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
            if !pos.is_some_and(|p| self.rects[p].contains(input.mouse)) {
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
            let to = slot_at(input.mouse.0 - d.grab_dx, left, tw, n);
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

        // "+" right after the last tab.
        let after = self
            .rects
            .last()
            .map_or(left, |r| r.right() + GAP)
            .min(tabs_right + GAP);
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
                    let s = std::mem::take(&mut self.scratch);
                    draw_tooltip(cx, self.rects[pos], &s, g.dirty);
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
    }

    impl H {
        fn new(st: &AppState) -> H {
            H {
                bar: TabBar::default(),
                m: Measurer::default(),
                t: Resolved::default(),
                l: chrome::layout(Rect::new(0.0, 0.0, 1000.0, 700.0), st),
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
                window: Rect::new(0.0, 0.0, 1000.0, 700.0),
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
}
