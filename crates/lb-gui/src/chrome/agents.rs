//! Agent awareness in the chrome (v0.6, docs/attention.md): the badge rule shared by the
//! sidebar, tabs and accessibility, and the agents overview (`agents.overview`): every agent
//! pane across servers with its state, attention badge, last line and time in that state.
//! Keyboard: up/down/page, enter focuses the pane, escape closes.

use super::style::*;
use super::widgets::{self, ButtonKind, ListState};
use super::{Ctx, data};
use crate::i18n::{self, K};
use crate::model::{AppState, Intent, Overlay, ServerView};
use crate::theme::{TINT, with_alpha};
use crate::ui::{Icon, Rect, Weight};
use lb_proto::model::{Attention, Need, Pane, StatusState};
use std::borrow::Cow;

const HEADER_H: f32 = 44.0;
const ROW: f32 = 52.0;
const LIST_PAD: f32 = 4.0;
const MAX_H: f32 = 560.0;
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

    /// The state whose colours it has.
    pub fn state(self) -> StatusState {
        match self {
            Badge::Approval | Badge::Input | Badge::Bell => StatusState::Waiting,
            Badge::Stalled => StatusState::Working,
            Badge::Failed(_) => StatusState::Failed,
            Badge::Finished | Badge::Unread => StatusState::Done,
        }
    }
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
    pill(cx, right, cy, scratch, b.state(), max_w)
}

/// Text on a tint of a state's colour, ending at `right`. Returns its width (0 when there is no
/// room).
pub fn pill(cx: &mut Ctx, right: f32, cy: f32, text: &str, s: StatusState, max_w: f32) -> f32 {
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
    cx.p.rect(r, BADGE_H * 0.5, with_alpha(cx.t.status(s), TINT));
    let lh = cx.m.line_h(cx.p, FONT_XS, Weight::Medium);
    cx.m.draw_fit(
        cx.p,
        r.x + 6.0,
        r.center_v(lh),
        text,
        FONT_XS,
        Weight::Medium,
        cx.t.ink(s),
        r.w - 12.0,
    );
    w
}

/// One overview row: (server id, pane id).
pub type RowKey = (String, String);

/// Agent panes in overview order: what waits for the user, what failed, what has finished, what works, and
/// the rest, each as the sidebar has them.
pub fn rows(state: &AppState) -> Vec<RowKey> {
    let mut v: Vec<data::At> = data::panes(state)
        .into_iter()
        .filter(|a| a.pane.agent.is_some())
        .collect();
    v.sort_by_key(|a| match data::state(a.pane) {
        StatusState::Waiting => 0,
        StatusState::Failed => 1,
        StatusState::Done => 2,
        StatusState::Working => 3,
        StatusState::Idle => 4,
    });
    v.iter()
        .map(|a| (a.sv.id.clone(), a.pane.id.clone()))
        .collect()
}

fn lookup<'a>(state: &'a AppState, k: &RowKey) -> Option<(&'a ServerView, &'a Pane)> {
    let sv = state.servers.get(&k.0)?;
    Some((sv, sv.panes.get(&k.1)?))
}

/// What the state of a pane is about, where that says more than its badge: the question, or why it failed.
pub fn said(p: &Pane) -> Option<Cow<'_, str>> {
    let why = i18n::reason(p.status.reason.as_deref()?.trim());
    let mut badge = String::new();
    if let Some(b) = Badge::of(&p.attention) {
        b.text(&mut badge);
    }
    (!why.is_empty() && why != badge).then_some(why)
}

/// The line under a row's title: the last line `attention.list` reported, else what its state is about,
/// else the folder it works in.
pub fn detail(state: &AppState, k: &RowKey, p: &Pane) -> String {
    let line = state.agent_lines.get(k).map(|l| i18n::reason(l.trim()));
    if let Some(s) = line.filter(|l| !l.is_empty()).or_else(|| said(p)) {
        return s.into_owned();
    }
    let sv = state.servers.get(&k.0);
    sv.map_or_else(String::new, |sv| data::short_path(sv, &p.cwd))
}

/// Accessible label of a row: "claude, waiting, needs approval, Do you want…, 2m".
pub fn row_label(state: &AppState, k: &RowKey) -> String {
    let Some((_, p)) = lookup(state, k) else {
        return String::new();
    };
    let mut s = String::with_capacity(96);
    s.push_str(data::pane_name(p));
    s.push_str(", ");
    s.push_str(data::state_word(p));
    let mut b = String::new();
    if let Some(badge) = Badge::of(&p.attention) {
        badge.text(&mut b);
        s.push_str(", ");
        s.push_str(&b);
    }
    let d = detail(state, k, p);
    if !d.is_empty() {
        s.push_str(", ");
        s.push_str(&d);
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
        let place = list_place(cx.window, PALETTE_W);
        let max_h = MAX_H.min(place.h).max(HEADER_H + HAIRLINE + ROW);
        let visible =
            (((max_h - HEADER_H - HAIRLINE - 2.0 * LIST_PAD) / ROW).floor() as usize).max(1);
        let shown = len.min(visible);
        let body_h = if len == 0 {
            EMPTY_H
        } else {
            2.0 * LIST_PAD + shown as f32 * ROW
        };
        let h = HEADER_H + HAIRLINE + body_h;
        let panel = Rect::new(place.x, place.y, place.w, h);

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
            let bw = (cx.m.width(cx.p, label, FONT, Weight::Medium) + 16.0).round();
            let y = header.center_v(HEADER_BTN_H);
            let r = Rect::new(right + 8.0 - bw, y, bw, HEADER_BTN_H);
            fleets = widgets::button(cx.p, cx.m, cx.input, r, label, ButtonKind::Ghost, cx.t);
            right = r.x - 8.0;
        }
        let asking = rows
            .iter()
            .filter_map(|k| lookup(cx.state, k))
            .filter(|(_, p)| data::needs_you(p))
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
                cx.t.ink(StatusState::Waiting),
            );
        }
        let (line, body) = rest.take_top(HAIRLINE);
        cx.p.rect(line, 0.0, cx.t.hairline);

        if len == 0 {
            super::rich::note(cx, body.inset(16.0, 0.0), i18n::t(K::AgNone));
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
            cx.p.icon(
                Rect::new(
                    row.x + 16.0,
                    (top + title_lh * 0.5 - 7.0).round(),
                    14.0,
                    14.0,
                ),
                Icon::Agent,
                t.status(data::state(p)),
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
            let strong = data::needs_you(p);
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
            let sw = data::state_word(p);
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
                &detail(state, k, p),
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
    use crate::theme::Resolved;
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
        let mut s = String::new();
        Badge::Failed(2).text(&mut s);
        assert!(s.contains('2'), "{s}");
    }

    /// The badge says "exit 101", so the line below has something else to say.
    #[test]
    fn the_line_does_not_repeat_the_badge() {
        let mut st = fixture();
        let key = |p: &str| ("local".to_string(), p.to_string());
        let line = |st: &AppState, p: &str| detail(st, &key(p), &st.servers["local"].panes[p]);
        assert_eq!(line(&st, "p1"), "Do you want to apply this edit?");
        assert_eq!(line(&st, "p4"), "~/code/ladybird");
        // Seen, there is no badge any more: now the line says how it ended.
        set(&mut st, "p4", |p| p.attention = Attention::default());
        assert_eq!(line(&st, "p4"), "exit 101");
        // An agent that asked without words of its own.
        set(&mut st, "p1", |p| {
            p.status.reason = Some("permission".into())
        });
        assert_eq!(line(&st, "p1"), "~/code/ladybird");
        // What stands on its screen comes first.
        st.agent_lines.insert(key("p1"), " Edited 3 files ".into());
        assert_eq!(line(&st, "p1"), "Edited 3 files");
    }

    /// The reason to look at an agent is the order: a question, a failure, a result, work, nothing.
    #[test]
    fn agents_stand_in_the_order_of_their_need() {
        use StatusState::*;
        let mut st = fixture();
        let sv = st.servers.get_mut("local").unwrap();
        sv.sessions[0].tabs.push(tab(
            "t9",
            "more",
            &["p10", "p11", "p12", "p13", "p14", "p15"],
        ));
        for (id, s) in [
            ("p10", Idle),
            ("p11", Working),
            ("p12", Done),
            ("p13", Failed),
            ("p14", Waiting),
            ("p15", Done),
        ] {
            sv.panes
                .insert(id.into(), pane(id, id, s, Some(Agent::Claude)));
        }
        // Seen already, so there is nothing new in it.
        sv.panes.get_mut("p15").unwrap().attention = Attention::default();
        let order: Vec<String> = rows(&st).into_iter().map(|k| k.1).collect();
        assert_eq!(
            order,
            ["p1", "p14", "p13", "p12", "p2", "p11", "p10", "p15"]
        );
        // Its line still says that it is done.
        let label = row_label(&st, &("local".into(), "p15".into()));
        assert!(label.starts_with("p15, done, ~/code/ladybird"), "{label}");
        let (rec, _) = run(&mut AgentsView::default(), &st, &Input::default(), true);
        assert!(rec.has_text("3 need you"), "{:?}", rec.texts());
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
        set(&mut st, "p1", |p| {
            p.status.state = StatusState::Working;
            p.attention = Attention::default();
        });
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
        set(&mut st, &a, |p| {
            p.status.state = StatusState::Failed;
            p.attention = Attention {
                finished: Some(3),
                ..Attention::default()
            };
        });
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
        assert!(rec.has_text("No agents. Start one in a pane: "));
        assert!(
            rec.has_text("claude") && rec.has_text("codex"),
            "{}",
            rec.dump()
        );
        i18n::set(i18n::Locale::Ko);
        let (rec, _) = run(&mut v, &st, &Input::default(), true);
        assert!(rec.has_text("에이전트가 없습니다. 패널에서 시작하세요: "));
        i18n::set(i18n::Locale::En);
    }
}
