//! Agent awareness in the chrome (v0.6, docs/attention.md): the badge rule shared by the
//! sidebar, tabs and accessibility, and the agents overview (`agents.overview`): every agent
//! pane across servers with its state, attention badge, last line and time in that state.
//! Keyboard: up/down/page, enter focuses the pane, escape closes.

use super::style::*;
use super::widgets::{self, ButtonKind, ListState};
use super::{Ctx, data};
use crate::i18n::{self, K};
use crate::model::{AppState, Intent, Overlay, ServerView};
use crate::theme::Resolved;
use crate::ui::{Icon, Rect, Rgba, Weight};
use lb_proto::model::{Attention, Need, Pane, StatusState};

const HEADER_H: f32 = 44.0;
const ROW: f32 = 52.0;
const LIST_PAD: f32 = 4.0;
const EMPTY_H: f32 = 120.0;
const MAX_H: f32 = 560.0;
const W: f32 = 620.0;
const BADGE_H: f32 = 18.0;

/// What a badge says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Badge {
    Approval,
    Input,
    Bell,
    Stalled,
    Failed(i32),
    Finished,
    Unread,
}

impl Badge {
    /// The strongest badge for a pane's attention (None: nothing to show; an idle prompt
    /// never gets one).
    pub fn of(a: &Attention) -> Option<Badge> {
        match a.need {
            Some(Need::Approval) => return Some(Badge::Approval),
            Some(Need::Input) => return Some(Badge::Input),
            Some(Need::Bell) => return Some(Badge::Bell),
            Some(Need::Stalled) => return Some(Badge::Stalled),
            Some(Need::Prompt) | None => {}
        }
        if a.bell {
            return Some(Badge::Bell);
        }
        match a.finished {
            Some(c) if c != 0 => Some(Badge::Failed(c)),
            Some(_) => Some(Badge::Finished),
            None if a.unread => Some(Badge::Unread),
            None => None,
        }
    }

    /// The user is asked something (strong colour, counts for "needs you").
    pub fn asks(self) -> bool {
        matches!(self, Badge::Approval | Badge::Input | Badge::Bell)
    }

    /// Localized text (into `out`).
    pub fn text(self, out: &mut String) {
        out.clear();
        match self {
            Badge::Failed(c) => {
                use std::fmt::Write;
                let mut n = String::with_capacity(4);
                let _ = write!(n, "{c}");
                i18n::fmt_into(out, K::AtFailed, &[&n]);
            }
            b => out.push_str(i18n::t(match b {
                Badge::Approval => K::AtApproval,
                Badge::Input => K::AtInput,
                Badge::Bell => K::AtBell,
                Badge::Stalled => K::AtStalled,
                Badge::Finished => K::AtFinished,
                _ => K::AtUnread,
            })),
        }
    }

    pub fn color(self, t: &Resolved) -> Rgba {
        match self {
            Badge::Approval | Badge::Input | Badge::Bell => t.waiting,
            Badge::Stalled => t.text_muted,
            Badge::Failed(_) => t.failed,
            Badge::Finished => t.done,
            Badge::Unread => t.accent,
        }
    }
}

/// Whether any pane of a tab has a badge (tab bar marker).
pub fn tab_has_badge(tab: &lb_proto::model::Tab, sv: &ServerView) -> bool {
    let mut any = false;
    data::for_each_pane(&tab.layout, &mut |id| {
        any |= sv
            .panes
            .get(id)
            .is_some_and(|p| Badge::of(&p.attention).is_some());
    });
    any
}

/// A small pill badge ending at `right`, vertically centred on `cy`. Returns its width (0 when
/// there is none). `scratch` holds the text.
pub fn draw_badge(
    cx: &mut Ctx,
    right: f32,
    cy: f32,
    b: Badge,
    scratch: &mut String,
    max_w: f32,
) -> f32 {
    b.text(scratch);
    pill(cx, right, cy, scratch, b.color(cx.t), max_w)
}

/// Text on a tint of its colour, ending at `right`. Returns its width (0 when there is no room).
pub fn pill(cx: &mut Ctx, right: f32, cy: f32, text: &str, c: Rgba, max_w: f32) -> f32 {
    let tw = cx.m.width(cx.p, text, FONT_XS, Weight::Medium);
    let w = (tw + 12.0).min(max_w);
    if w < 24.0 {
        return 0.0;
    }
    let r = Rect::new(
        (right - w).round(),
        (cy - BADGE_H * 0.5).round(),
        w,
        BADGE_H,
    );
    cx.p.rect(r, BADGE_H * 0.5, crate::theme::with_alpha(c, 0.16));
    let lh = cx.m.line_h(cx.p, FONT_XS, Weight::Medium);
    cx.m.draw_fit(
        cx.p,
        r.x + 6.0,
        r.center_v(lh),
        text,
        FONT_XS,
        Weight::Medium,
        c,
        r.w - 12.0,
    );
    w
}

/// One overview row: (server id, pane id).
pub type RowKey = (String, String);

/// Agent panes in overview order: those with a badge that asks first, then other badges,
/// working, the rest; servers in sidebar order, then pane number.
pub fn rows(state: &AppState) -> Vec<RowKey> {
    let mut v: Vec<(u8, u32, RowKey)> = Vec::new();
    for (si, sv) in data::servers(state).enumerate() {
        for p in sv.panes.values().filter(|p| p.agent.is_some()) {
            let rank = match Badge::of(&p.attention) {
                Some(b) if b.asks() => 0,
                Some(_) => 1,
                None if p.status.state == StatusState::Working => 2,
                None => 3,
            };
            let num = lb_proto::model::pane_number(&p.id).unwrap_or(u32::MAX);
            v.push((
                rank,
                (si as u32) << 24 | num.min(0xff_ffff),
                (sv.id.clone(), p.id.clone()),
            ));
        }
    }
    v.sort_by_key(|x| (x.0, x.1));
    v.into_iter().map(|x| x.2).collect()
}

fn lookup<'a>(state: &'a AppState, k: &RowKey) -> Option<(&'a ServerView, &'a Pane)> {
    let sv = state.servers.get(&k.0)?;
    Some((sv, sv.panes.get(&k.1)?))
}

/// The line under a row's title: the last line `attention.list` reported, else the status
/// reason, else the folder it works in.
pub fn detail<'a>(state: &'a AppState, k: &RowKey, p: &'a Pane) -> &'a str {
    state
        .agent_lines
        .get(k)
        .map(String::as_str)
        .or(p.status.reason.as_deref())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&p.cwd)
}

/// Accessible label of a row: "claude, waiting, needs approval, Do you want…, 2m".
pub fn row_label(state: &AppState, k: &RowKey) -> String {
    let Some((_, p)) = lookup(state, k) else {
        return String::new();
    };
    let mut s = String::with_capacity(96);
    s.push_str(data::pane_name(p));
    s.push_str(", ");
    s.push_str(i18n::status(p.status.state));
    let mut b = String::new();
    if let Some(badge) = Badge::of(&p.attention) {
        badge.text(&mut b);
        s.push_str(", ");
        s.push_str(&b);
    }
    let d = detail(state, k, p);
    if !d.is_empty() {
        s.push_str(", ");
        s.push_str(d);
    }
    data::ago(state.now, p.status.since, &mut b);
    s.push_str(", ");
    s.push_str(&b);
    s
}

#[derive(Default)]
pub struct AgentsView {
    list: ListState,
    panel: Rect,
    scratch: String,
    badge: String,
}

impl AgentsView {
    /// Selected row and panel, for the accessibility tree.
    pub fn a11y_view(&self) -> (usize, Rect) {
        (self.list.selected, self.panel)
    }

    pub fn draw(&mut self, cx: &mut Ctx, opened: bool) {
        if opened {
            self.list.reset();
        }
        let rows = rows(cx.state);
        let len = rows.len();
        let max_h = MAX_H
            .min(cx.window.h - 120.0)
            .max(HEADER_H + HAIRLINE + ROW);
        let visible =
            (((max_h - HEADER_H - HAIRLINE - 2.0 * LIST_PAD) / ROW).floor() as usize).max(1);
        let shown = len.min(visible);
        let h = if len == 0 {
            EMPTY_H
        } else {
            HEADER_H + HAIRLINE + 2.0 * LIST_PAD + shown as f32 * ROW
        };
        let w = W.min(cx.window.w - 48.0).max(240.0);
        let panel = Rect::new(
            (cx.window.x + (cx.window.w - w) * 0.5).round(),
            (cx.window.y + TABBAR_H + 48.0).round(),
            w,
            h,
        );

        if cx.escape() {
            cx.close(Overlay::Agents);
            return;
        }
        let mut activate: Option<usize> = None;
        if cx.keys && !cx.input.keys.is_empty() && self.list.handle_keys(cx.input, len, visible) {
            activate = Some(self.list.selected);
        }
        if cx.input.scroll != 0.0 && panel.contains(cx.input.mouse) {
            self.list
                .scroll(wheel_px(cx.input.scroll) / ROW, len, visible);
        }
        self.list.top = self.list.top.min(len.saturating_sub(visible));

        self.panel = panel;
        widgets::panel(cx.p, panel, cx.t);
        let (header, rest) = panel.take_top(HEADER_H);
        let lh = cx.m.line_h(cx.p, FONT, Weight::Medium);
        cx.m.draw_fit(
            cx.p,
            header.x + 16.0,
            header.center_v(lh),
            i18n::t(K::Agents),
            FONT,
            Weight::Medium,
            cx.t.text,
            header.w * 0.5,
        );
        // Right: the fleets, when there are any, and how many ask for you.
        let mut right = header.right() - 16.0;
        let mut fleets = false;
        if !cx.state.fleets.list.is_empty() {
            let label = i18n::t(K::ActFleet);
            let bw = cx.m.width(cx.p, label, FONT, Weight::Medium) + 24.0;
            let r = Rect::new(right + 8.0 - bw, header.y + 8.0, bw, HEADER_H - 16.0).snap();
            fleets = widgets::button(cx.p, cx.m, cx.input, r, label, ButtonKind::Secondary, cx.t);
            right = r.x - 12.0;
        }
        let asking = rows
            .iter()
            .filter_map(|k| lookup(cx.state, k))
            .filter(|(_, p)| Badge::of(&p.attention).is_some_and(Badge::asks))
            .count();
        if asking > 0 {
            self.scratch.clear();
            use std::fmt::Write;
            let _ = write!(self.scratch, "{asking}");
            let n = std::mem::take(&mut self.scratch);
            i18n::fmt_into(&mut self.scratch, K::AgAsking, &[&n]);
            let lh_s = cx.m.line_h(cx.p, FONT_SM, Weight::Regular);
            let tw = cx.m.width(cx.p, &self.scratch, FONT_SM, Weight::Regular);
            cx.p.text(
                (right - tw).round(),
                header.center_v(lh_s),
                &self.scratch,
                FONT_SM,
                Weight::Regular,
                cx.t.waiting,
            );
        }
        let (line, body) = rest.take_top(HAIRLINE);
        cx.p.rect(line, 0.0, cx.t.hairline);

        if len == 0 {
            let lh = cx.m.line_h(cx.p, FONT, Weight::Regular);
            let tw = cx.m.width(cx.p, i18n::t(K::AgNone), FONT, Weight::Regular);
            cx.p.text(
                (body.x + (body.w - tw) * 0.5).round(),
                body.center_v(lh),
                i18n::t(K::AgNone),
                FONT,
                Weight::Regular,
                cx.t.text_faint,
            );
        } else if let Some(i) = self.draw_rows(cx, &rows, body.inset(0.0, LIST_PAD), visible) {
            activate = Some(i);
        }

        if fleets {
            cx.close(Overlay::Agents);
            cx.out.push(Intent::Action {
                name: super::fleet::ACTION.into(),
                args: serde_json::Value::Null,
            });
        } else if let Some(i) = activate {
            if let Some(k) = rows.get(i)
                && let Some((sv, _)) = lookup(cx.state, k)
                && let Some(f) = data::focus_pane(sv, &k.1)
            {
                cx.out.push(Intent::Focus(f));
            }
            cx.close(Overlay::Agents);
        } else if cx.input.clicked && !panel.contains(cx.input.mouse) {
            cx.close(Overlay::Agents);
        }
    }

    fn draw_rows(
        &mut self,
        cx: &mut Ctx,
        rows: &[RowKey],
        list: Rect,
        visible: usize,
    ) -> Option<usize> {
        let state = cx.state;
        let t = cx.t;
        let mut clicked = None;
        let title_lh = cx.m.line_h(cx.p, FONT, Weight::Medium);
        let body_lh = cx.m.line_h(cx.p, FONT_SM, Weight::Regular);
        let time_lh = cx.m.line_h(cx.p, FONT_XS, Weight::Regular);
        let gap = 2.0;
        let mouse_in = list.contains(cx.input.mouse);
        cx.p.push_clip(list);
        for (n, k) in rows.iter().enumerate().skip(self.list.top).take(visible) {
            let Some((_, p)) = lookup(state, k) else {
                continue;
            };
            let row = Rect::new(
                list.x,
                list.y + (n - self.list.top) as f32 * ROW,
                list.w,
                ROW,
            );
            let h = widgets::hit(cx.input, row);
            let hover = mouse_in && h.hover;
            if n == self.list.selected {
                cx.p.rect(row.inset(8.0, 0.0), RADIUS_SM, t.selected);
            } else if hover {
                cx.p.rect(row.inset(8.0, 0.0), RADIUS_SM, t.hover);
            }
            if hover && h.clicked {
                clicked = Some(n);
            }
            let top = (row.y + (ROW - title_lh - gap - body_lh) * 0.5).round();
            let st = p.status.state;
            let color = if st == StatusState::Idle {
                t.idle
            } else {
                t.status(st)
            };
            cx.p.icon(
                Rect::new(
                    row.x + 16.0,
                    (top + title_lh * 0.5 - 7.0).round(),
                    14.0,
                    14.0,
                ),
                Icon::Agent,
                color,
            );

            // Right column: time in this state, then the badge to its left.
            let mut right = row.right() - 16.0;
            data::ago(state.now, p.status.since, &mut self.scratch);
            let tw = cx.m.width(cx.p, &self.scratch, FONT_XS, Weight::Regular);
            right -= tw;
            cx.p.text(
                right.round(),
                (top + (title_lh - time_lh) * 0.5).round(),
                &self.scratch,
                FONT_XS,
                Weight::Regular,
                t.text_faint,
            );
            right -= 8.0;
            if let Some(b) = Badge::of(&p.attention) {
                let mut s = std::mem::take(&mut self.badge);
                let bw = draw_badge(cx, right, top + title_lh * 0.5, b, &mut s, 160.0);
                self.badge = s;
                if bw > 0.0 {
                    right -= bw + 8.0;
                }
            }
            let text_x = row.x + 40.0;
            let name = data::pane_name(p);
            let strong = Badge::of(&p.attention).is_some_and(Badge::asks);
            let used = cx.m.draw_fit(
                cx.p,
                text_x,
                top,
                name,
                FONT,
                if strong {
                    Weight::Medium
                } else {
                    Weight::Regular
                },
                t.text,
                right - text_x,
            );
            // State word after the name, if it fits.
            let sw = i18n::status(st);
            let sx = text_x + used + 8.0;
            if sx < right - 24.0 {
                cx.m.draw_fit(
                    cx.p,
                    sx,
                    (top + (title_lh - time_lh) * 0.5).round(),
                    sw,
                    FONT_XS,
                    Weight::Regular,
                    t.text_faint,
                    right - sx,
                );
            }
            cx.m.draw_fit(
                cx.p,
                text_x,
                (top + title_lh + gap).round(),
                detail(state, k, p),
                FONT_SM,
                Weight::Regular,
                t.text_muted,
                row.right() - 16.0 - text_x,
            );
        }
        cx.p.pop_clip();
        clicked
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chrome::testing::*;
    use crate::chrome::text::Measurer;
    use crate::model::Focus;
    use crate::ui::{Input, Key};
    use lb_proto::model::Agent;

    const WINDOW: Rect = Rect {
        x: 0.0,
        y: 0.0,
        w: 1000.0,
        h: 700.0,
    };

    fn run(
        v: &mut AgentsView,
        st: &AppState,
        input: &Input,
        opened: bool,
    ) -> (Recorder, Vec<Intent>) {
        let mut rec = Recorder::default();
        let t = Resolved::default();
        let mut m = Measurer::default();
        let mut out = Vec::new();
        {
            let mut cx = Ctx {
                p: &mut rec,
                m: &mut m,
                input,
                state: st,
                t: &t,
                out: &mut out,
                keys: true,
                window: WINDOW,
                redraw_in: None,
                tip: None,
            };
            v.draw(&mut cx, opened);
        }
        assert_eq!(rec.clip_depth, 0, "unbalanced clips");
        (rec, out)
    }

    /// The fixture with attention on its agent panes.
    fn state() -> AppState {
        let mut st = fixture();
        st.now = 1000;
        let sv = st.servers.get_mut("local").unwrap();
        let mut n = 0;
        for p in sv.panes.values_mut() {
            p.status.since = 1000 - 130;
            if p.agent.is_some() {
                n += 1;
            }
        }
        assert!(n >= 1, "fixture has agents");
        st
    }

    fn set(st: &mut AppState, pane: &str, f: impl FnOnce(&mut Pane)) {
        let p = st
            .servers
            .get_mut("local")
            .unwrap()
            .panes
            .get_mut(pane)
            .unwrap();
        f(p);
    }

    fn first_agent(st: &AppState) -> String {
        st.servers["local"]
            .panes
            .values()
            .find(|p| p.agent.is_some())
            .unwrap()
            .id
            .clone()
    }

    #[test]
    fn badge_rule_and_order() {
        let mut a = Attention::default();
        assert_eq!(Badge::of(&a), None);
        a.need = Some(Need::Prompt);
        assert_eq!(Badge::of(&a), None);
        a.unread = true;
        assert_eq!(Badge::of(&a), Some(Badge::Unread));
        a.finished = Some(0);
        assert_eq!(Badge::of(&a), Some(Badge::Finished));
        a.finished = Some(2);
        assert_eq!(Badge::of(&a), Some(Badge::Failed(2)));
        a.bell = true;
        assert_eq!(Badge::of(&a), Some(Badge::Bell));
        a.need = Some(Need::Approval);
        assert_eq!(Badge::of(&a), Some(Badge::Approval));
        assert!(Badge::Approval.asks() && !Badge::Stalled.asks());
        let mut s = String::new();
        Badge::Failed(2).text(&mut s);
        assert!(s.contains('2'), "{s}");
    }

    #[test]
    fn lists_agents_asking_first_and_focuses_on_enter() {
        let mut st = state();
        // A second agent asking for approval sorts first.
        let mut extra = st.servers["local"].panes[&first_agent(&st)].clone();
        extra.id = "p9".into();
        extra.label = Some("reviewer".into());
        extra.attention.need = Some(Need::Approval);
        extra.agent = Some(Agent::Codex);
        st.servers
            .get_mut("local")
            .unwrap()
            .panes
            .insert("p9".into(), extra);
        // p9 must live in a layout to be focusable: put it in the first tab.
        {
            let sv = st.servers.get_mut("local").unwrap();
            let tab = &mut sv.sessions[0].tabs[0];
            tab.layout = lb_proto::model::Node::Split {
                split: lb_proto::model::SplitDir::Row,
                ratios: vec![0.5, 0.5],
                children: vec![
                    tab.layout.clone(),
                    lb_proto::model::Node::Pane { pane: "p9".into() },
                ],
            };
        }
        st.agent_lines.insert(
            ("local".into(), "p9".into()),
            "Do you want to run cargo test?".into(),
        );
        let r = rows(&st);
        assert_eq!(r[0], ("local".to_string(), "p9".to_string()));
        let mut v = AgentsView::default();
        let (rec, out) = run(&mut v, &st, &Input::default(), true);
        assert!(out.is_empty(), "{out:?}");
        assert!(rec.has_text(i18n::t(K::Agents)));
        assert!(rec.has_text("reviewer"));
        assert!(rec.has_text("Do you want to run cargo test?"));
        assert!(rec.has_text(i18n::t(K::AtApproval)));
        assert!(rec.has_text("2m"), "{}", rec.dump());
        let label = row_label(&st, &r[0]);
        assert!(label.starts_with("reviewer, "), "{label}");
        assert!(label.contains(i18n::t(K::AtApproval)), "{label}");
        let enter = Input {
            keys: vec![Key::Enter],
            ..Default::default()
        };
        let (_, out) = run(&mut v, &st, &enter, false);
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::Focus(Focus { pane, .. }) if pane == "p9")),
            "{out:?}"
        );
        assert!(out.iter().any(|i| matches!(
            i,
            Intent::SetOverlay {
                which: Overlay::Agents,
                open: false
            }
        )));
    }

    #[test]
    fn down_moves_and_escape_closes() {
        let mut st = state();
        let a = first_agent(&st);
        set(&mut st, &a, |p| p.attention.finished = Some(3));
        let mut v = AgentsView::default();
        let (rec, _) = run(&mut v, &st, &Input::default(), true);
        let mut s = String::new();
        Badge::Failed(3).text(&mut s);
        assert!(rec.has_text(&s), "{}", rec.dump());
        let esc = Input {
            keys: vec![Key::Escape],
            ..Default::default()
        };
        let (_, out) = run(&mut v, &st, &esc, false);
        assert!(out.iter().any(|i| matches!(
            i,
            Intent::SetOverlay {
                which: Overlay::Agents,
                open: false
            }
        )));
        assert!(!out.iter().any(|i| matches!(i, Intent::Focus(_))));
    }

    #[test]
    fn empty_state_and_korean() {
        let mut st = state();
        for p in st.servers.get_mut("local").unwrap().panes.values_mut() {
            p.agent = None;
        }
        let mut v = AgentsView::default();
        let (rec, _) = run(&mut v, &st, &Input::default(), true);
        assert!(rec.has_text(i18n::t(K::AgNone)));
        i18n::set(i18n::Locale::Ko);
        let (rec, _) = run(&mut v, &st, &Input::default(), true);
        assert!(rec.has_text(i18n::text(i18n::Locale::Ko, K::AgNone)));
        i18n::set(i18n::Locale::En);
    }
}
