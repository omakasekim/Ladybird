//! Sidebar (hidden by default, `sidebar.toggle`): what needs you first, then every session with its
//! tabs and panes. Click any row to go there.
//!
//! Every level has its text in one column, and the sign of a row stands under the text of the level
//! above it. A row without a sign has nothing to tell.

use super::Ctx;
use super::agents::{self, Badge};
use super::data::{self, At};
use super::style::*;
use super::tip::Hint;
use super::widgets::{self, hit, state_fill};
use crate::i18n::{self, K};
use crate::model::{AppState, Focus, Intent, ServerView};
use crate::ui::{Icon, Rect, Weight};
use lb_proto::model::{Pane, StatusState};

const ROW: f32 = 28.0;
const ROW2: f32 = 40.0;
const HEAD: f32 = 28.0;
/// Space around the rows, and inside a row before a session's name and after everything.
const PAD: f32 = 8.0;
/// From one level's text to that of the next: session, tab, pane of a split tab.
const STEP: f32 = 16.0;

#[derive(Default)]
pub struct Sidebar {
    scroll: f32,
    content_h: f32,
    scratch: String,
}

/// Row drawing cursor (content coordinates, scrolled).
struct Cur {
    area: Rect,
    y: f32,
}

impl Cur {
    fn next(&mut self, h: f32) -> Option<Rect> {
        let r = Rect::new(self.area.x + PAD, self.y, self.area.w - 2.0 * PAD, h);
        self.y += h;
        (r.bottom() > self.area.y && r.y < self.area.bottom()).then_some(r)
    }
}

/// One row of a group or of the tree.
struct Row<'a> {
    /// 0 a session, 1 a tab or a pane in a group, 2 a pane of a split tab.
    level: usize,
    /// The state its sign shows, and whether an agent has it.
    sign: Option<(StatusState, bool)>,
    title: &'a str,
    /// Second line, on a row of two lines.
    detail: String,
    badge: Option<Badge>,
    /// It needs the user, has the focus, or holds what has it.
    strong: bool,
    chosen: bool,
}

/// The pane after the focused one in [`data::needing`], going around: whoever waits for an answer, and
/// after those the failures that nobody has seen. `None` when nothing needs the user.
pub fn next_needing(state: &AppState) -> Option<Focus> {
    let list = data::needing(state);
    let here = state
        .focus
        .as_ref()
        .and_then(|f| list.iter().position(|a| a.is(f)));
    let i = here.map_or(0, |i| (i + 1) % list.len());
    list.get(i).map(At::focus)
}

/// "ladybird · main", with a star after a branch that has uncommitted changes, as git's own prompt
/// has it.
pub fn repo_line(p: &Pane) -> String {
    let Some(g) = &p.git else {
        return String::new();
    };
    let mut s = g.repo.clone();
    if let Some(b) = &g.branch {
        s.push_str(" · ");
        s.push_str(b);
    }
    if g.dirty {
        s.push('*');
    }
    s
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
            y: inner.y + PAD - self.scroll,
        };
        let state = cx.state;
        let all = data::panes(state);
        let mut chosen = self.groups(cx, &mut cur, &all);

        let servers: Vec<&ServerView> = data::servers(state).collect();
        for sv in &servers {
            if let Some(r) = cur.next(HEAD) {
                // Between several servers their names are the headings.
                if servers.len() > 1 {
                    self.header(cx, r, &sv.name, &sv.link_text());
                } else {
                    self.header(cx, r, i18n::t(K::Sessions), "");
                }
            }
            chosen = self.sessions(cx, &mut cur, sv).or(chosen);
        }
        cx.p.pop_clip();
        self.content_h = cur.y + self.scroll - inner.y + PAD;

        if let Some(f) = chosen {
            cx.out.push(Intent::Focus(f));
        }
    }

    /// What needs the user, and the agents that work or have finished. A shell's sign in the tree below says
    /// as much; listing it here too would only push the tree down.
    fn groups(&mut self, cx: &mut Ctx, cur: &mut Cur, all: &[At]) -> Option<Focus> {
        if all.iter().any(|a| a.pane.agent.is_some())
            && let Some(r) = cur.next(HEAD)
        {
            self.agents_line(cx, r);
        }
        let agents = |s| {
            let is = move |a: &&At| {
                let p = a.pane;
                p.agent.is_some() && data::sign(a.sv, p) == s && !data::needs_you(p)
            };
            all.iter().filter(is).copied().collect::<Vec<At>>()
        };
        let several = cx.state.servers.len() > 1;
        let mut chosen = None;
        for (label, list) in [
            (K::NeedsYou, data::needing(cx.state)),
            (K::Working, agents(StatusState::Working)),
            (K::Done, agents(StatusState::Done)),
        ] {
            if list.is_empty() {
                continue;
            }
            if let Some(r) = cur.next(HEAD) {
                if label == K::NeedsYou {
                    next_on_click(cx, r);
                }
                self.header(cx, r, i18n::t(label), &list.len().to_string());
            }
            for a in list {
                let Some(r) = cur.next(ROW2) else { continue };
                let p = a.pane;
                // The badge says why; whoever looks at the pane sees it there.
                let here = cx.state.focus.as_ref().is_some_and(|f| a.is(f));
                let row = Row {
                    level: 1,
                    sign: Some((data::sign(a.sv, p), p.agent.is_some())),
                    title: data::pane_name(p),
                    detail: data::place(a.sv, p, a.session, a.tab, several),
                    badge: Badge::of(&p.attention).filter(|_| !here),
                    strong: label == K::NeedsYou,
                    chosen: false,
                };
                if self.row(cx, r, &row) {
                    chosen = Some(a.focus());
                }
            }
            cur.y += PAD;
        }
        chosen
    }

    /// A server's sessions with their tabs, and the panes of a tab that is split.
    fn sessions(&mut self, cx: &mut Ctx, cur: &mut Cur, sv: &ServerView) -> Option<Focus> {
        let focus = cx.state.focus.as_ref().filter(|f| f.server == sv.id);
        let mut chosen = None;
        for s in &sv.sessions {
            if let Some(r) = cur.next(ROW) {
                let row = Row {
                    level: 0,
                    sign: None,
                    title: &s.name,
                    detail: String::new(),
                    badge: None,
                    strong: focus.is_some_and(|f| f.session == s.id),
                    chosen: false,
                };
                if self.row(cx, r, &row) {
                    chosen = data::focus_session(sv, s);
                }
            }
            for tab in &s.tabs {
                let split = data::pane_count(&tab.layout) > 1;
                let main = tab.active_pane.as_deref().and_then(|id| sv.panes.get(id));
                let repo = main.map(repo_line).unwrap_or_default();
                if let Some(r) = cur.next(if repo.is_empty() { ROW } else { ROW2 }) {
                    let here = focus.is_some_and(|f| f.tab == tab.id);
                    let agent = !split && main.is_some_and(|p| p.agent.is_some());
                    let row = Row {
                        level: 1,
                        sign: Some((data::tab_state(tab, sv), agent)),
                        title: data::tab_title(tab, sv),
                        detail: repo.clone(),
                        badge: None,
                        strong: here,
                        chosen: here && !split,
                    };
                    if self.row(cx, r, &row) {
                        chosen = data::focus_tab(sv, s, tab);
                    }
                }
                if !split {
                    continue;
                }
                let mut ids = Vec::new();
                data::for_each_pane(&tab.layout, &mut |id| ids.push(id));
                for p in ids.into_iter().filter_map(|id| sv.panes.get(id)) {
                    // Only what differs from the line of the tab.
                    let detail = Some(repo_line(p))
                        .filter(|l| *l != repo)
                        .unwrap_or_default();
                    let Some(r) = cur.next(if detail.is_empty() { ROW } else { ROW2 }) else {
                        continue;
                    };
                    let here = focus.is_some_and(|f| f.pane == p.id);
                    let row = Row {
                        level: 2,
                        sign: Some((data::sign(sv, p), p.agent.is_some())),
                        title: data::pane_name(p),
                        detail,
                        badge: None,
                        strong: here,
                        chosen: here,
                    };
                    if self.row(cx, r, &row) {
                        chosen = data::focus_pane(sv, &p.id);
                    }
                }
            }
            cur.y += GRID;
        }
        chosen
    }

    /// A quiet heading, with a word or a number at its right end.
    fn header(&mut self, cx: &mut Ctx, r: Rect, label: &str, right: &str) {
        let t = cx.t;
        let lh = cx.m.line_h(cx.p, FONT_XS, Weight::Medium);
        let y = r.center_v(lh) + 2.0;
        let end = r.right() - PAD;
        let w = cx.m.width(cx.p, right, FONT_XS, Weight::Medium);
        if !right.is_empty() {
            cx.p.text(end - w, y, right, FONT_XS, Weight::Medium, t.text_faint);
        }
        let x = r.x + PAD;
        cx.m.draw_fit(
            cx.p,
            x,
            y,
            label,
            FONT_XS,
            Weight::Medium,
            t.text_faint,
            end - w - PAD - x,
        );
    }

    /// "Agents", and at the right what there is to see of them: the overview and their changes.
    fn agents_line(&mut self, cx: &mut Ctx, r: Rect) {
        let mut right = r.right();
        for (label, action) in [
            (K::RvTitle, "review.open"),
            (K::AgOverview, "agents.overview"),
        ] {
            let label = i18n::t(label);
            let (w, lh) = cx.m.measure(cx.p, label, FONT_XS, Weight::Medium);
            let w = (w + 2.0 * PAD).round();
            let b = Rect::new(right - w, r.center_v(20.0), w, 20.0);
            let h = hit(cx.input, b);
            if let Some(f) = state_fill(cx.t, h) {
                cx.p.rect(b, RADIUS_SM, f);
            }
            cx.p.text(
                b.x + PAD,
                b.center_v(lh),
                label,
                FONT_XS,
                Weight::Medium,
                cx.t.text_muted,
            );
            cx.explain(
                b,
                i18n::action(action).unwrap_or(label),
                Hint::Action(action),
            );
            if h.clicked {
                cx.out.push(Intent::Action {
                    name: action.into(),
                    args: serde_json::Value::Null,
                });
            }
            right = b.x;
        }
        let lh = cx.m.line_h(cx.p, FONT_XS, Weight::Medium);
        let x = r.x + PAD;
        cx.m.draw_fit(
            cx.p,
            x,
            r.center_v(lh),
            i18n::t(K::Agents),
            FONT_XS,
            Weight::Medium,
            cx.t.text_faint,
            right - x,
        );
    }

    /// Returns true when clicked.
    fn row(&mut self, cx: &mut Ctx, r: Rect, row: &Row) -> bool {
        let t = cx.t;
        let h = hit(cx.input, r);
        if row.chosen {
            cx.p.rect(r, RADIUS_SM, t.selected);
        } else if h.hover {
            cx.p.rect(r, RADIUS_SM, t.hover);
        }
        let lh = cx.m.line_h(cx.p, FONT_SM, Weight::Regular);
        let two = r.h >= ROW2;
        let y = if two {
            (r.y + 5.0).round()
        } else {
            r.center_v(lh)
        };
        let mid = y + lh * 0.5;
        let x = r.x + PAD + STEP * row.level as f32;
        let sign_x = x - STEP + GRID;
        match row.sign {
            Some((s, true)) => {
                let at = Rect::new(sign_x - 7.0, (mid - 7.0).round(), 14.0, 14.0);
                cx.p.icon(at, Icon::Agent, t.status(s));
            }
            Some((s, false)) if s != StatusState::Idle => {
                widgets::dot(cx.p, sign_x, mid, DOT, t.status(s), None);
            }
            _ => {}
        }
        let mut right = r.right() - PAD;
        if let Some(b) = row.badge {
            let mut s = std::mem::take(&mut self.scratch);
            let w = agents::draw_badge(cx, right, mid, b, &mut s, r.w * 0.45);
            self.scratch = s;
            if w > 0.0 {
                right -= w + PAD;
            }
        }
        // A session is a heading of its own, also while another one has the focus.
        let weight = if row.strong || row.level == 0 {
            Weight::Medium
        } else {
            Weight::Regular
        };
        let color = if row.strong { t.text } else { t.text_muted };
        cx.m.draw_fit(cx.p, x, y, row.title, FONT_SM, weight, color, right - x);
        if two {
            cx.m.draw_fit(
                cx.p,
                x,
                y + lh + 1.0,
                &row.detail,
                FONT_XS,
                Weight::Regular,
                t.text_faint,
                r.right() - PAD - x,
            );
        }
        h.clicked
    }
}

/// The heading of what needs the user goes to the next of them.
fn next_on_click(cx: &mut Ctx, r: Rect) {
    let h = hit(cx.input, r);
    if let Some(f) = state_fill(cx.t, h) {
        cx.p.rect(r, RADIUS_SM, f);
    }
    let next = "agents.next";
    cx.explain(r, i18n::t(K::ActNextAgent), Hint::Action(next));
    if h.clicked {
        cx.out.push(Intent::Action {
            name: next.into(),
            args: serde_json::Value::Null,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chrome::testing::*;
    use crate::chrome::text::Measurer;
    use crate::theme::Resolved;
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

    fn frame_of(st: &AppState) -> Recorder {
        frame(
            &mut Sidebar::default(),
            &mut Measurer::default(),
            st,
            &Input::default(),
        )
        .0
    }

    /// The fixture with this machine alone.
    fn alone() -> AppState {
        let mut st = fixture();
        st.servers.remove("build");
        st
    }

    fn press_on(p: &Recorder, word: &str) -> Input {
        let (_, y) = p
            .text_pos(word)
            .unwrap_or_else(|| panic!("{word}: {:?}", p.texts()));
        Input {
            mouse: (100.0, y + 4.0),
            clicked: true,
            down: true,
            ..Default::default()
        }
    }

    #[test]
    fn groups_then_tree() {
        let mut st = fixture();
        // A shell that is done has its sign in the tree and no row of its own above it.
        let p = frame_of(&st);
        assert!(!p.texts().contains(&"Done"), "{:?}", p.texts());
        let shell = st.servers.get_mut("local").unwrap().panes.get_mut("p3");
        *shell.unwrap() = pane("p3", "gemini", StatusState::Done, Some(Agent::Gemini));
        let p = frame_of(&st);
        let texts = p.texts();
        let pos = |s: &str| {
            texts
                .iter()
                .position(|t| *t == s)
                .unwrap_or_else(|| panic!("{s} in {texts:?}"))
        };
        assert!(pos("Needs you") < pos("Working"));
        assert!(pos("Working") < pos("Done"));
        // The servers are the headings of the tree when there are several.
        assert!(pos("Done") < pos("this Mac"));
        assert!(pos("this Mac") < pos("main"));
        assert!(pos("build-box") > pos("main"));
        assert!(!texts.contains(&"Sessions"));
        assert!(p.has_text("offline"), "remote server connection state");
        assert!(p.has_text("ladybird · main"), "git info");
        assert!(p.icons().contains(&Icon::Agent));
        assert_eq!(p.clip_depth, 0);
        assert_eq!(p.count_shadows(), 0);
    }

    /// With one server there is nothing to tell apart: its name and state would only be noise.
    #[test]
    fn one_server_is_not_mentioned() {
        let p = frame_of(&alone());
        assert!(p.has_text("Sessions"));
        assert!(!p.has_text("this Mac"), "{:?}", p.texts());
    }

    /// Three columns of text, and every sign under the text of the level above.
    #[test]
    fn levels_stand_in_columns() {
        let p = frame_of(&alone());
        let x = |s: &str| p.text_pos(s).map(|(x, _)| x);
        for s in [
            "Agents",
            "Needs you",
            "Working",
            "Sessions",
            "main",
            "notes",
        ] {
            assert_eq!(x(s), Some(16.0), "{s}");
        }
        for s in ["agents", "server", "tests"] {
            assert_eq!(x(s), Some(32.0), "{s}");
        }
        // The last "claude" is the pane in its split tab.
        let at = |o: &Op| match o {
            Op::Text(x, _, s, _, _, _) if s == "claude" => Some(*x),
            _ => None,
        };
        let columns: Vec<f32> = p.ops.iter().filter_map(at).collect();
        assert_eq!(columns, [32.0, 48.0]);
        for o in &p.ops {
            if let Op::Rect(r, _, _) = o
                && r.w == DOT
            {
                let left = r.x;
                assert!(left == 17.0 || left == 33.0, "a dot at {left}");
            }
        }
    }

    /// Rows without news have no sign: what is there means something.
    #[test]
    fn idle_rows_have_no_dot() {
        let mut st = alone();
        for p in st.servers.get_mut("local").unwrap().panes.values_mut() {
            p.status.state = StatusState::Idle;
            p.attention = Default::default();
            p.agent = None;
        }
        let p = frame_of(&st);
        let dots = |o: &&Op| matches!(o, Op::Rect(r, _, _) if r.w == DOT && r.h == DOT);
        assert_eq!(p.ops.iter().filter(dots).count(), 0);
        for group in ["Agents", "Needs you", "Working", "Done"] {
            assert!(!p.has_text(group), "{group}");
        }
        assert!(p.has_text("Sessions"));
    }

    #[test]
    fn uncommitted_changes_are_a_star_and_not_a_warning() {
        let mut st = alone();
        let sv = st.servers.get_mut("local").unwrap();
        for p in sv.panes.values_mut() {
            p.status.state = StatusState::Idle;
            p.attention = Default::default();
        }
        sv.panes.get_mut("p4").unwrap().git.as_mut().unwrap().dirty = true;
        let p = frame_of(&st);
        assert!(p.has_text("ladybird · main*"), "{:?}", p.texts());
        let t = Resolved::default();
        assert!(
            !p.ops
                .iter()
                .any(|o| matches!(o, Op::Rect(_, _, c) if *c == t.waiting))
        );
    }

    #[test]
    fn click_focuses_rows() {
        let st = fixture();
        let (mut sb, mut m) = (Sidebar::default(), Measurer::default());
        let (p, _) = frame(&mut sb, &mut m, &st, &Input::default());
        let (_, out) = frame(&mut sb, &mut m, &st, &press_on(&p, "tests"));
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::Focus(f) if f.tab == "t3" && f.pane == "p4")),
            "{out:?}"
        );
        // A pane in the "Needs you" group.
        let (_, out) = frame(&mut sb, &mut m, &st, &press_on(&p, "claude"));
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

    /// Everything the badge counts can be reached with one key, whoever waits first.
    #[test]
    fn next_goes_through_all_that_needs_the_user_and_around() {
        let mut st = two_waiting();
        // Focus is local p1 (waiting): next is the remote one, then the failure, then p1 again.
        let mut way = Vec::new();
        for _ in 0..3 {
            let f = next_needing(&st).unwrap();
            way.push(format!("{}/{}/{}", f.server, f.tab, f.pane));
            st.focus = Some(f);
        }
        assert_eq!(way, ["build/t2/p2", "local/t3/p4", "local/t1/p1"]);
        assert_eq!(data::needs_you_count(&st), way.len());
        // From a pane that needs nothing, and from none: the first one.
        st.focus = data::focus_pane(&st.servers["local"], "p3");
        assert_eq!(next_needing(&st).unwrap().pane, "p1");
        st.focus = None;
        assert_eq!(next_needing(&st).unwrap().pane, "p1");
        // Once the failure was seen it is out.
        let failed = st.servers.get_mut("local").unwrap().panes.get_mut("p4");
        failed.unwrap().attention = Default::default();
        st.focus = data::focus_pane(&st.servers["build"], "p2");
        assert_eq!(next_needing(&st).unwrap().pane, "p1");
        for sv in st.servers.values_mut() {
            for p in sv.panes.values_mut() {
                p.status.state = StatusState::Working;
                p.attention = Default::default();
            }
        }
        assert_eq!(next_needing(&st), None);
    }

    #[test]
    fn headings_lead_to_the_overview_the_review_and_the_next_pane() {
        let st = fixture();
        let (mut sb, mut m) = (Sidebar::default(), Measurer::default());
        let (p, out) = frame(&mut sb, &mut m, &st, &Input::default());
        assert!(out.is_empty());
        for (word, action) in [
            ("Overview", "agents.overview"),
            ("Review", "review.open"),
            ("Needs you", "agents.next"),
        ] {
            let (x, y) = p.text_pos(word).unwrap();
            let click = Input {
                mouse: (x + 4.0, y + 4.0),
                clicked: true,
                down: true,
                ..Default::default()
            };
            let (_, out) = frame(&mut sb, &mut m, &st, &click);
            assert!(
                matches!(out.as_slice(), [Intent::Action { name, .. }] if name == action),
                "{word}: {out:?}"
            );
        }
    }

    /// A question of a command needs the user as much as one of an agent, also where no agent runs.
    #[test]
    fn a_shell_that_asks_is_listed_too() {
        let mut st = alone();
        for p in st.servers.get_mut("local").unwrap().panes.values_mut() {
            p.agent = None;
            p.status.state = StatusState::Working;
            p.attention = Default::default();
        }
        assert!(!frame_of(&st).has_text("Agents"));
        let p5 = st.servers.get_mut("local").unwrap().panes.get_mut("p5");
        p5.unwrap().attention.need = Some(lb_proto::model::Need::Input);
        let p = frame_of(&st);
        assert!(p.has_text("Needs you") && p.has_text("asks for input"));
        assert!(!p.has_text("Agents"), "{:?}", p.texts());
    }

    #[test]
    fn badges_say_why_but_not_of_the_pane_in_view() {
        let mut st = fixture();
        st.focus = None;
        let sv = st.servers.get_mut("local").unwrap();
        sv.panes.get_mut("p4").unwrap().attention.finished = Some(3);
        let p = frame_of(&st);
        // Once each, in the group: the tree below repeats no words.
        for why in [i18n::t(K::AtApproval), "exit 3"] {
            assert_eq!(p.texts().iter().filter(|s| **s == why).count(), 1, "{why}");
        }
        assert_eq!(p.clip_depth, 0);
        // The focused pane shows no badge: the user is looking at it.
        st.focus = data::focus_pane(&st.servers["local"], "p4");
        let p = frame_of(&st);
        assert!(!p.has_text("exit 3"), "{:?}", p.texts());
    }
}
