//! Sidebar (hidden by default, `sidebar.toggle`): what needs you first, then every server's
//! sessions, tabs and panes. Click any row to focus it.

use super::Ctx;
use super::data;
use super::style::*;
use super::widgets::{self, hit};
use crate::i18n::{self, K};
use crate::model::{AppState, Conn, Focus, Intent, ServerView};
use crate::theme::Resolved;
use crate::ui::{Icon, Rect, Weight};
use lb_proto::model::{Pane, StatusState};

const ROW: f32 = 28.0;
const ROW2: f32 = 40.0;
const HEAD: f32 = 28.0;

#[derive(Default)]
pub struct Sidebar {
    scroll: f32,
    content_h: f32,
    scratch: String,
    /// Attention badge text (agents.rs).
    badge: String,
}

/// Row drawing cursor (content coordinates, scrolled).
struct Cur {
    area: Rect,
    y: f32,
}

impl Cur {
    fn next(&mut self, h: f32) -> Option<Rect> {
        let r = Rect::new(self.area.x + 8.0, self.y, self.area.w - 16.0, h);
        self.y += h;
        (r.bottom() > self.area.y && r.y < self.area.bottom()).then_some(r)
    }
}

fn conn_color(t: &Resolved, c: &Conn) -> crate::ui::Rgba {
    match c {
        Conn::Online => t.done,
        Conn::Connecting => t.waiting,
        Conn::Offline(_) => t.failed,
    }
}

/// Agent panes (`agent` set, the `lb agent ls` rule) by state, across every server.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AgentCounts {
    pub working: usize,
    pub waiting: usize,
    pub done: usize,
    pub failed: usize,
    /// Every agent pane, idle ones included.
    pub total: usize,
}

impl AgentCounts {
    /// Display order: working, waiting, done, failed.
    pub fn by_state(&self) -> [(StatusState, usize); 4] {
        [
            (StatusState::Working, self.working),
            (StatusState::Waiting, self.waiting),
            (StatusState::Done, self.done),
            (StatusState::Failed, self.failed),
        ]
    }
}

pub fn agent_counts(state: &AppState) -> AgentCounts {
    let mut c = AgentCounts::default();
    for p in state
        .servers
        .values()
        .flat_map(|sv| sv.panes.values())
        .filter(|p| p.agent.is_some())
    {
        c.total += 1;
        match p.status.state {
            StatusState::Working => c.working += 1,
            StatusState::Waiting => c.waiting += 1,
            StatusState::Done => c.done += 1,
            StatusState::Failed => c.failed += 1,
            StatusState::Idle => {}
        }
    }
    c
}

/// The waiting pane (an agent, or one that `lb status` says waits) after the focused one, in sidebar order (local servers first, then
/// sessions, tabs and layout order), wrapping around. `None` when none is waiting.
pub fn next_waiting(state: &AppState) -> Option<Focus> {
    let mut list: Vec<Focus> = Vec::new();
    for sv in data::servers(state) {
        for s in &sv.sessions {
            for tab in &s.tabs {
                data::for_each_pane(&tab.layout, &mut |id| {
                    let p = sv.panes.get(id);
                    if p.is_some_and(|p| p.status.state == StatusState::Waiting) {
                        list.push(Focus {
                            server: sv.id.clone(),
                            session: s.id.clone(),
                            tab: tab.id.clone(),
                            pane: id.to_string(),
                        });
                    }
                });
            }
        }
    }
    let cur = state.focus.as_ref().and_then(|f| {
        list.iter()
            .position(|w| w.server == f.server && w.pane == f.pane)
    });
    let i = cur.map_or(0, |i| (i + 1) % list.len());
    list.into_iter().nth(i)
}

impl Sidebar {
    pub fn draw(&mut self, cx: &mut Ctx, area: Rect) {
        let t = cx.t;
        let input = cx.input;
        cx.p.rect(area, 0.0, t.sidebar);
        cx.p.rect(
            Rect::new(area.right() - HAIRLINE, area.y, HAIRLINE, area.h),
            0.0,
            t.hairline,
        );
        if area.contains(input.mouse) && input.scroll != 0.0 {
            self.scroll += wheel_px(input.scroll);
        }
        let max = (self.content_h - area.h).max(0.0);
        self.scroll = self.scroll.clamp(0.0, max);

        let inner = Rect::new(area.x, area.y, area.w - HAIRLINE, area.h);
        cx.p.push_clip(inner);
        let mut cur = Cur {
            area: inner,
            y: inner.y + 8.0 - self.scroll,
        };
        let state = cx.state;
        let focus = state.focus.as_ref();
        let mut chosen: Option<Focus> = None;

        // Agents overview: per-state counts; a click cycles through waiting agents.
        let counts = agent_counts(state);
        if counts.total > 0 {
            if let Some(r) = cur.next(HEAD)
                && self.agents_overview(cx, r, &counts)
            {
                chosen = next_waiting(state);
            }
            cur.y += 4.0;
        }

        // Attention groups: whatever needs you, and the agents that work or are done. A shell's dot
        // in the tree below says as much; listing it here too only pushed the tree down.
        let agent = |p: &Pane, s| p.agent.is_some() && p.status.state == s;
        type Listed<'a> = &'a dyn Fn(&Pane) -> bool;
        let groups: [(K, Listed); 3] = [
            (K::NeedsYou, &|p| data::needs_you(p.status.state)),
            (K::Working, &|p| agent(p, StatusState::Working)),
            (K::Done, &|p| agent(p, StatusState::Done)),
        ];
        for (label, pred) in groups {
            let label = i18n::t(label);
            let count = cx
                .state
                .servers
                .values()
                .flat_map(|sv| sv.panes.values())
                .filter(|p| pred(p))
                .count();
            if count == 0 {
                continue;
            }
            if let Some(r) = cur.next(HEAD) {
                self.header(cx, r, label, Some(count));
            }
            for sv in data::servers(cx.state) {
                for p in sv.panes.values().filter(|p| pred(p)) {
                    if let Some(r) = cur.next(ROW2)
                        && self.pane_row(cx, r, sv, p, None, 0.0, true, false)
                    {
                        chosen = data::focus_pane(sv, &p.id);
                    }
                }
            }
            cur.y += 8.0;
        }

        // Tree.
        if let Some(r) = cur.next(HEAD) {
            self.header(cx, r, i18n::t(K::Sessions), None);
        }
        for sv in data::servers(cx.state) {
            if let Some(r) = cur.next(ROW) {
                self.server_row(cx, r, sv);
            }
            for s in &sv.sessions {
                let focused_session = focus
                    .as_ref()
                    .is_some_and(|f| f.server == sv.id && f.session == s.id);
                if let Some(r) = cur.next(ROW) {
                    let h = hit(input, r);
                    if h.hover {
                        cx.p.rect(r, RADIUS_SM, t.hover);
                    }
                    let lh = cx.m.line_h(cx.p, FONT_SM, Weight::Medium);
                    cx.m.draw_fit(
                        cx.p,
                        r.x + 12.0,
                        r.center_v(lh),
                        &s.name,
                        FONT_SM,
                        Weight::Medium,
                        if focused_session {
                            t.text
                        } else {
                            t.text_muted
                        },
                        r.w - 24.0,
                    );
                    if h.clicked {
                        chosen = data::focus_session(sv, s);
                    }
                }
                for tab in &s.tabs {
                    let active = focus
                        .as_ref()
                        .is_some_and(|f| f.server == sv.id && f.tab == tab.id);
                    let multi = data::pane_count(&tab.layout) > 1;
                    let pane = tab.active_pane.as_deref().and_then(|id| sv.panes.get(id));
                    let tab_git = pane.and_then(|p| p.git.as_ref());
                    let h_row = if tab_git.is_some() { ROW2 } else { ROW };
                    if let Some(r) = cur.next(h_row) {
                        let h = hit(input, r);
                        if active && !multi {
                            cx.p.rect(r, RADIUS_SM, t.selected);
                        } else if h.hover {
                            cx.p.rect(r, RADIUS_SM, t.hover);
                        }
                        let st = data::tab_status(tab, sv);
                        let title = data::tab_title(tab, sv);
                        let git = pane;
                        self.scratch.clear();
                        self.labelled(cx, r, 24.0, st, false, title, git, active);
                        if h.clicked {
                            chosen = data::focus_tab(sv, s, tab);
                        }
                    }
                    if multi {
                        let mut ids: [Option<&str>; 16] = [None; 16];
                        let mut k = 0;
                        data::for_each_pane(&tab.layout, &mut |id| {
                            if k < ids.len() {
                                ids[k] = Some(id);
                                k += 1;
                            }
                        });
                        for id in ids.iter().flatten() {
                            let Some(p) = sv.panes.get(*id) else { continue };
                            // Only repeat git info when it differs from the tab's.
                            let own_git = p.git.is_some() && p.git.as_ref() != tab_git;
                            let h_row = if own_git { ROW2 } else { ROW };
                            if let Some(r) = cur.next(h_row)
                                && self.pane_row(cx, r, sv, p, focus, 36.0, false, own_git)
                            {
                                chosen = data::focus_pane(sv, &p.id);
                            }
                        }
                    }
                }
            }
            cur.y += 4.0;
        }
        cx.p.pop_clip();
        self.content_h = cur.y + self.scroll - inner.y + 8.0;

        if let Some(f) = chosen {
            cx.out.push(Intent::Focus(f));
        }
    }

    fn header(&mut self, cx: &mut Ctx, r: Rect, label: &str, count: Option<usize>) {
        let t = cx.t;
        let lh = cx.m.line_h(cx.p, FONT_XS, Weight::Medium);
        let y = r.center_v(lh) + 2.0;
        cx.p.text(r.x + 8.0, y, label, FONT_XS, Weight::Medium, t.text_faint);
        if let Some(c) = count {
            use std::fmt::Write;
            self.scratch.clear();
            let _ = write!(self.scratch, "{c}");
            let w = cx.m.width(cx.p, &self.scratch, FONT_XS, Weight::Medium);
            cx.p.text(
                r.right() - 8.0 - w,
                y,
                &self.scratch,
                FONT_XS,
                Weight::Medium,
                t.text_faint,
            );
        }
    }

    /// "Agents" label, then a coloured dot and count per non-empty state, right aligned.
    /// Returns true when clicked.
    fn agents_overview(&mut self, cx: &mut Ctx, r: Rect, c: &AgentCounts) -> bool {
        use std::fmt::Write;
        let t = cx.t;
        let h = hit(cx.input, r);
        if h.hover && c.waiting > 0 {
            cx.p.rect(r, RADIUS_SM, t.hover);
        }
        let lh = cx.m.line_h(cx.p, FONT_XS, Weight::Medium);
        let y = r.center_v(lh);
        let lw = cx.p.text(
            r.x + 8.0,
            y,
            i18n::t(K::Agents),
            FONT_XS,
            Weight::Medium,
            t.text_faint,
        );
        // [review] "Review" chip: opens the worktree review overlay (review/).
        let label = i18n::t(K::RvTitle);
        let cw = cx.m.width(cx.p, label, FONT_XS, Weight::Medium) + 12.0;
        let chip = Rect::new((r.x + 8.0 + lw + 6.0).round(), r.center_v(18.0), cw, 18.0);
        let ch = hit(cx.input, chip);
        cx.p.rect(chip, RADIUS_SM, if ch.hover { t.hover } else { t.selected });
        cx.p.text(
            chip.x + 6.0,
            chip.center_v(lh),
            label,
            FONT_XS,
            Weight::Medium,
            t.text_muted,
        );
        if ch.clicked {
            cx.out.push(Intent::Action {
                name: "review.open".into(),
                args: serde_json::json!({}),
            });
            return false;
        }
        // [attention] "Overview" chip: the agents overview (agents.rs).
        let label = i18n::t(K::AgOverview);
        let ow = cx.m.width(cx.p, label, FONT_XS, Weight::Medium) + 12.0;
        let chip = Rect::new((chip.right() + 4.0).round(), chip.y, ow, 18.0);
        let oh = hit(cx.input, chip);
        cx.p.rect(chip, RADIUS_SM, if oh.hover { t.hover } else { t.selected });
        cx.p.text(
            chip.x + 6.0,
            chip.center_v(lh),
            label,
            FONT_XS,
            Weight::Medium,
            t.text_muted,
        );
        if oh.clicked {
            cx.out.push(Intent::Action {
                name: "agents.overview".into(),
                args: serde_json::json!({}),
            });
            return false;
        }
        let mut x = r.right() - 8.0;
        for (st, n) in c.by_state().into_iter().rev() {
            if n == 0 {
                continue;
            }
            self.scratch.clear();
            let _ = write!(self.scratch, "{n}");
            let w = cx.m.width(cx.p, &self.scratch, FONT_XS, Weight::Medium);
            x -= w;
            let strong = st == StatusState::Waiting;
            cx.p.text(
                x,
                y,
                &self.scratch,
                FONT_XS,
                Weight::Medium,
                if strong { t.text } else { t.text_muted },
            );
            widgets::dot(
                cx.p,
                x - 4.0 - DOT * 0.5,
                r.y + r.h * 0.5,
                DOT,
                t.status(st),
                None,
            );
            x -= 4.0 + DOT + 10.0;
        }
        self.scratch.clear();
        h.clicked
    }

    fn server_row(&mut self, cx: &mut Ctx, r: Rect, sv: &ServerView) {
        let t = cx.t;
        let lh = cx.m.line_h(cx.p, FONT_SM, Weight::Regular);
        cx.p.icon(
            Rect::new(r.x + 6.0, r.center_v(ICON), ICON, ICON),
            Icon::Server,
            t.text_muted,
        );
        let state = sv.link_text();
        let state = state.as_ref();
        let sw = if state.is_empty() {
            0.0
        } else {
            cx.m.width(cx.p, state, FONT_XS, Weight::Regular) + 8.0
        };
        cx.m.draw_fit(
            cx.p,
            r.x + 28.0,
            r.center_v(lh),
            &sv.name,
            FONT_SM,
            Weight::Regular,
            t.text_muted,
            r.w - 28.0 - 20.0 - sw,
        );
        let dx = r.right() - 10.0;
        widgets::dot(
            cx.p,
            dx,
            r.y + r.h * 0.5,
            DOT,
            conn_color(t, &sv.conn),
            None,
        );
        if !state.is_empty() {
            let lh = cx.m.line_h(cx.p, FONT_XS, Weight::Regular);
            cx.p.text(
                dx - 8.0 - sw + 4.0,
                r.center_v(lh),
                state,
                FONT_XS,
                Weight::Regular,
                t.text_faint,
            );
        }
    }

    /// Returns true when clicked.
    #[allow(clippy::too_many_arguments)]
    fn pane_row(
        &mut self,
        cx: &mut Ctx,
        r: Rect,
        sv: &ServerView,
        p: &Pane,
        focus: Option<&Focus>,
        indent: f32,
        with_place: bool,
        show_git: bool,
    ) -> bool {
        let t = cx.t;
        let h = hit(cx.input, r);
        let focused = focus.is_some_and(|f| f.server == sv.id && f.pane == p.id);
        if focused {
            cx.p.rect(r, RADIUS_SM, t.selected);
        } else if h.hover {
            cx.p.rect(r, RADIUS_SM, t.hover);
        }
        let name = data::pane_name(p);
        self.scratch.clear();
        if with_place {
            // Secondary line: where it lives.
            if let Some((s, tab)) = data::locate(sv, &p.id) {
                self.scratch.push_str(data::tab_title(tab, sv));
                self.scratch.push_str(" · ");
                self.scratch.push_str(&s.name);
            }
        }
        let indent = if indent == 0.0 { 12.0 } else { indent };
        // [attention] badge at the right end (not on the focused pane: you are looking at it).
        let mut r = r;
        let looking = cx
            .state
            .focus
            .as_ref()
            .is_some_and(|f| f.server == sv.id && f.pane == p.id);
        if !looking && let Some(b) = super::agents::Badge::of(&p.attention) {
            let lh = cx.m.line_h(cx.p, FONT_SM, Weight::Regular);
            let cy = if r.h >= ROW2 {
                (r.y + 5.0).round() + lh * 0.5
            } else {
                r.y + r.h * 0.5
            };
            let mut s = std::mem::take(&mut self.badge);
            let w = super::agents::draw_badge(cx, r.right() - 6.0, cy, b, &mut s, r.w * 0.45);
            self.badge = s;
            if w > 0.0 {
                r.w -= w + 4.0;
            }
        }
        self.labelled(
            cx,
            r,
            indent,
            p.status.state,
            p.agent.is_some(),
            name,
            show_git.then_some(p),
            focused,
        );
        h.clicked
    }

    /// Icon/dot + title, plus `repo · branch` (and a dirty dot) on a second line when the row
    /// is tall enough.
    #[allow(clippy::too_many_arguments)]
    fn labelled(
        &mut self,
        cx: &mut Ctx,
        r: Rect,
        indent: f32,
        st: StatusState,
        agent: bool,
        title: &str,
        git_of: Option<&Pane>,
        strong: bool,
    ) {
        let t = cx.t;
        let two = r.h >= ROW2;
        let lh = cx.m.line_h(cx.p, FONT_SM, Weight::Regular);
        let lh_xs = cx.m.line_h(cx.p, FONT_XS, Weight::Regular);
        let line1 = if two {
            (r.y + 5.0).round()
        } else {
            r.center_v(lh)
        };
        let icx = r.x + indent;
        let icy = line1 + lh * 0.5;
        let color = if st == StatusState::Idle {
            t.idle
        } else {
            t.status(st)
        };
        if agent {
            cx.p.icon(
                Rect::new(icx - 7.0, (icy - 7.0).round(), 14.0, 14.0),
                Icon::Agent,
                color,
            );
        } else {
            widgets::dot(cx.p, icx, icy, DOT, color, None);
        }
        let x = icx + 12.0;
        let w = r.right() - 8.0 - x;
        cx.m.draw_fit(
            cx.p,
            x,
            line1,
            title,
            FONT_SM,
            if strong {
                Weight::Medium
            } else {
                Weight::Regular
            },
            if strong { t.text } else { t.text_muted },
            w,
        );
        if !two {
            return;
        }
        let y2 = line1 + lh + 1.0;
        let git = git_of.and_then(|p| p.git.as_ref());
        if let Some(g) = git {
            self.scratch.clear();
            self.scratch.push_str(&g.repo);
            if let Some(b) = &g.branch {
                self.scratch.push_str(" · ");
                self.scratch.push_str(b);
            }
        }
        if self.scratch.is_empty() {
            return;
        }
        let s = std::mem::take(&mut self.scratch);
        let used = cx.m.draw_fit(
            cx.p,
            x,
            y2,
            &s,
            FONT_XS,
            Weight::Regular,
            t.text_faint,
            w - if git.is_some_and(|g| g.dirty) {
                12.0
            } else {
                0.0
            },
        );
        if git.is_some_and(|g| g.dirty) {
            widgets::dot(cx.p, x + used + 7.0, y2 + lh_xs * 0.5, 5.0, t.waiting, None);
        }
        self.scratch = s;
        self.scratch.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chrome::testing::*;
    use crate::chrome::text::Measurer;
    use crate::ui::Input;
    use lb_proto::model::Agent;

    fn frame(
        sb: &mut Sidebar,
        m: &mut Measurer,
        st: &AppState,
        input: &Input,
    ) -> (Recorder, Vec<Intent>) {
        let t = Resolved::default();
        let mut p = Recorder::default();
        let mut out = Vec::new();
        let mut cx = Ctx {
            p: &mut p,
            m,
            input,
            state: st,
            t: &t,
            out: &mut out,
            keys: true,
            window: Rect::new(0.0, 0.0, 1000.0, 800.0),
            redraw_in: None,
            tip: None,
        };
        sb.draw(&mut cx, Rect::new(0.0, 36.0, SIDEBAR_W, 764.0));
        (p, out)
    }

    #[test]
    fn groups_then_tree() {
        let mut st = fixture();
        let (mut sb, mut m) = (Sidebar::default(), Measurer::default());
        // A shell that is done has its dot in the tree and no row of its own above it.
        let (p, _) = frame(&mut sb, &mut m, &st, &Input::default());
        assert!(!p.texts().contains(&"Done"), "{:?}", p.texts());
        let panes = &mut st.servers.get_mut("local").unwrap().panes;
        let agent = panes.values().find_map(|p| p.agent);
        let shell = panes.values_mut().find(|p| p.agent.is_none()).unwrap();
        shell.status.state = StatusState::Done;
        shell.agent = agent;
        let (p, _) = frame(&mut sb, &mut m, &st, &Input::default());
        let texts = p.texts();
        let pos = |s: &str| {
            texts
                .iter()
                .position(|t| *t == s)
                .unwrap_or_else(|| panic!("{s} in {texts:?}"))
        };
        assert!(pos("Needs you") < pos("Working"));
        assert!(pos("Working") < pos("Done"));
        assert!(pos("Done") < pos("Sessions"));
        assert!(pos("Sessions") < pos("this Mac"));
        assert!(pos("this Mac") < pos("main"));
        assert!(pos("build-box") > pos("main"));
        assert!(p.has_text("offline"), "remote server connection state");
        assert!(p.has_text("ladybird · main"), "git info");
        assert!(p.icons().contains(&Icon::Agent));
        assert_eq!(p.clip_depth, 0);
        assert_eq!(p.count_shadows(), 0);
    }

    #[test]
    fn click_focuses_rows() {
        let st = fixture();
        let (mut sb, mut m) = (Sidebar::default(), Measurer::default());
        let (p, _) = frame(&mut sb, &mut m, &st, &Input::default());
        let (_, y) = p.text_pos("tests").unwrap();
        let input = Input {
            mouse: (100.0, y + 4.0),
            clicked: true,
            down: true,
            ..Default::default()
        };
        let (_, out) = frame(&mut sb, &mut m, &st, &input);
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::Focus(f) if f.tab == "t3" && f.pane == "p4")),
            "{out:?}"
        );
        // A pane in the "Needs you" group.
        let (_, y) = p.text_pos("claude").unwrap();
        let input = Input {
            mouse: (100.0, y + 4.0),
            clicked: true,
            down: true,
            ..Default::default()
        };
        let (_, out) = frame(&mut sb, &mut m, &st, &input);
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::Focus(f) if f.pane == "p1"))
        );
    }

    #[test]
    fn wheel_scrolls_within_bounds() {
        let mut st = fixture();
        if let Some(sv) = st.servers.get_mut("local") {
            for i in 0..60 {
                sv.sessions[1]
                    .tabs
                    .push(tab(&format!("x{i}"), "more", &["p5"]));
            }
        }
        let (mut sb, mut m) = (Sidebar::default(), Measurer::default());
        frame(&mut sb, &mut m, &st, &Input::default());
        let wheel = Input {
            mouse: (50.0, 300.0),
            scroll: -1000.0,
            ..Default::default()
        };
        frame(&mut sb, &mut m, &st, &wheel);
        assert!(sb.scroll > 0.0 && sb.scroll <= sb.content_h);
        let back = Input {
            mouse: (50.0, 300.0),
            scroll: 10_000.0,
            ..Default::default()
        };
        frame(&mut sb, &mut m, &st, &back);
        assert_eq!(sb.scroll, 0.0);
    }

    #[test]
    fn quiet_when_nothing_happens() {
        let mut st = fixture();
        for sv in st.servers.values_mut() {
            for p in sv.panes.values_mut() {
                p.status.state = StatusState::Idle;
            }
        }
        let (mut sb, mut m) = (Sidebar::default(), Measurer::default());
        let (p, _) = frame(&mut sb, &mut m, &st, &Input::default());
        assert!(!p.has_text("Needs you"));
        assert!(!p.has_text("Working"));
        assert!(p.has_text("Sessions"));
    }

    /// The fixture plus a waiting agent on the remote server.
    fn two_waiting() -> AppState {
        let mut st = fixture();
        if let Some(sv) = st.servers.get_mut("build") {
            sv.sessions[0].tabs.push(tab("t2", "review", &["p2"]));
            sv.panes.insert(
                "p2".into(),
                pane("p2", "reviewer", StatusState::Waiting, Some(Agent::Claude)),
            );
        }
        st
    }

    #[test]
    fn agent_counts_span_servers() {
        let mut st = two_waiting();
        if let Some(sv) = st.servers.get_mut("local") {
            sv.panes.insert(
                "p6".into(),
                pane("p6", "pi", StatusState::Failed, Some(Agent::Codex)),
            );
            sv.panes.insert(
                "p7".into(),
                pane("p7", "idle", StatusState::Idle, Some(Agent::Codex)),
            );
        }
        let c = agent_counts(&st);
        assert_eq!(
            c,
            AgentCounts {
                working: 1,
                waiting: 2,
                done: 0,
                failed: 1,
                total: 5,
            }
        );
        // Non-agent panes (p3 working, p4 failed, remote p1 done) are not counted.
        assert_eq!(agent_counts(&fixture()).total, 2);
    }

    #[test]
    fn next_waiting_cycles_and_wraps() {
        let mut st = two_waiting();
        // Focus is local p1 (waiting): next is the remote one.
        let f = next_waiting(&st).unwrap();
        assert_eq!(
            (f.server.as_str(), f.tab.as_str(), f.pane.as_str()),
            ("build", "t2", "p2")
        );
        st.focus = Some(f);
        // Wraps back to the local one.
        let f = next_waiting(&st).unwrap();
        assert_eq!((f.server.as_str(), f.pane.as_str()), ("local", "p1"));
        // Focus on a non-waiting pane: first waiting in order.
        st.focus = data::focus_pane(&st.servers["local"], "p3");
        assert_eq!(next_waiting(&st).unwrap().pane, "p1");
        st.focus = None;
        assert_eq!(next_waiting(&st).unwrap().pane, "p1");
        // Only one waiting and it is focused: stays on it.
        let st1 = fixture();
        assert_eq!(next_waiting(&st1).unwrap().pane, "p1");
        // Nobody waiting.
        let mut none = fixture();
        for sv in none.servers.values_mut() {
            for p in sv.panes.values_mut() {
                if p.status.state == StatusState::Waiting {
                    p.status.state = StatusState::Working;
                }
            }
        }
        assert_eq!(next_waiting(&none), None);
    }

    #[test]
    fn overview_draws_counts_and_cycles_on_click() {
        let st = two_waiting();
        let (mut sb, mut m) = (Sidebar::default(), Measurer::default());
        let (p, out) = frame(&mut sb, &mut m, &st, &Input::default());
        assert!(out.is_empty());
        let texts = p.texts();
        let first = texts.iter().position(|t| *t == "Agents").expect("overview");
        assert!(first < texts.iter().position(|t| *t == "Needs you").unwrap());
        // Drawn right to left: failed/done are zero and skipped, then waiting 2, working 1.
        // [review] then the "Review" chip, [attention] then "Overview".
        assert_eq!(
            &texts[first + 1..first + 5],
            &["Review", "Overview", "2", "1"]
        );
        let t = Resolved::default();
        let (_, y) = p.text_pos("Agents").unwrap();
        let dots_on_row = |c| {
            p.ops
                .iter()
                .any(|o| matches!(o, Op::Rect(r, _, col) if *col == c && r.y < y + 16.0 && r.y > y - 8.0 && r.w <= DOT + 0.1))
        };
        assert!(dots_on_row(t.waiting), "{}", p.dump());
        assert!(dots_on_row(t.working));
        let click = Input {
            // On the "Agents" label (the Review chip follows it).
            mouse: (20.0, y + 4.0),
            clicked: true,
            down: true,
            ..Default::default()
        };
        let (_, out) = frame(&mut sb, &mut m, &st, &click);
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::Focus(f) if f.server == "build" && f.pane == "p2")),
            "{out:?}"
        );
    }

    #[test]
    fn overview_hidden_without_agents() {
        let mut st = fixture();
        for sv in st.servers.values_mut() {
            for p in sv.panes.values_mut() {
                p.agent = None;
            }
        }
        let (mut sb, mut m) = (Sidebar::default(), Measurer::default());
        let (p, _) = frame(&mut sb, &mut m, &st, &Input::default());
        assert!(!p.has_text("Agents"));
        assert!(p.has_text("Sessions"));
    }

    #[test]
    fn attention_badges_on_pane_rows_but_not_the_focused_one() {
        let mut st = fixture();
        st.focus = None;
        let sv = st.servers.get_mut("local").unwrap();
        sv.panes.get_mut("p4").unwrap().attention.finished = Some(3);
        sv.panes.get_mut("p2").unwrap().attention.need = Some(lb_proto::model::Need::Approval);
        let (mut sb, mut m) = (Sidebar::default(), Measurer::default());
        let (p, out) = frame(&mut sb, &mut m, &st, &Input::default());
        assert!(out.is_empty());
        assert!(p.has_text(i18n::t(K::AtApproval)), "{:?}", p.texts());
        assert!(p.has_text("exit 3"), "{:?}", p.texts());
        assert_eq!(p.clip_depth, 0);
        // The focused pane shows no badge: the user is looking at it.
        st.focus = data::focus_pane(&st.servers["local"], "p4");
        let (p, _) = frame(&mut sb, &mut m, &st, &Input::default());
        assert!(!p.has_text("exit 3"), "{:?}", p.texts());
    }
}
