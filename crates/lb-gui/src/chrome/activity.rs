//! Activity popover, under the badge at the top right: first what needs the user now, which is what the badge
//! counts, then what happened before, the newest first.

use super::agents::{Badge, said};
use super::style::*;
use super::widgets::{self, ButtonKind, ListState};
use super::{ChromeLayout, Ctx, data, rich};
use crate::i18n::{self, K};
use crate::model::{AppState, Focus, Intent, Overlay};
use crate::ui::{Icon, Rect, Weight};
use lb_proto::model::StatusState;
use std::borrow::Cow;

const HEADER_H: f32 = 40.0;
const ROW: f32 = 52.0;
const LIST_PAD: f32 = 4.0;
const MAX_H: f32 = 520.0;

/// One row.
pub struct Entry<'a> {
    pub title: Cow<'a, str>,
    pub body: Cow<'a, str>,
    state: Option<StatusState>,
    agent: bool,
    /// Unix seconds.
    at: u64,
    /// The user has not seen it yet.
    fresh: bool,
    /// 0..=1 while it goes on.
    progress: Option<f32>,
    /// Where it was, while that pane is there.
    pub focus: Option<Focus>,
}

/// The rows of the list, and how many of them need the user now.
pub fn entries(state: &AppState) -> (Vec<Entry<'_>>, usize) {
    let needing = data::needing(state);
    let several = state.servers.len() > 1;
    let mut list: Vec<Entry> = needing
        .iter()
        .map(|a| {
            let p = a.pane;
            let s = data::state(p);
            let waits = s == StatusState::Waiting;
            let title = if waits {
                K::NeedsYouSuffix
            } else {
                K::FailedSuffix
            };
            // The question itself where there is one; else what it is, and in which place.
            let body = said(p).filter(|_| waits).unwrap_or_else(|| {
                let mut s = String::new();
                if let Some(b) = Badge::of(&p.attention) {
                    b.text(&mut s);
                }
                let place = data::place(a.sv, p, a.session, a.tab, several);
                if !s.is_empty() && !place.is_empty() {
                    s.push_str(" · ");
                }
                Cow::Owned(s + &place)
            });
            Entry {
                title: i18n::f(title, &[data::pane_name(p)]).into(),
                body,
                state: Some(s),
                agent: p.agent.is_some(),
                at: match p.attention.since {
                    since if waits && since > 0 => since,
                    _ => p.status.since,
                },
                fresh: true,
                progress: None,
                focus: Some(a.focus()),
            }
        })
        .collect();
    let now = list.len();
    // The newest question or failure of a pane that still needs the user is the row above.
    let mut above: Vec<(&str, &str)> = needing
        .iter()
        .map(|a| (a.sv.id.as_str(), a.pane.id.as_str()))
        .collect();
    for e in &state.activity {
        let s = e.status.as_ref().map(|s| s.state);
        let told = matches!(s, Some(StatusState::Waiting | StatusState::Failed));
        let same = |(sv, p): &(&str, &str)| *sv == e.server && Some(*p) == e.pane.as_deref();
        if let Some(i) = above.iter().position(same).filter(|_| told) {
            above.swap_remove(i);
            continue;
        }
        let sv = state.servers.get(&e.server);
        let pane = e.pane.as_deref();
        list.push(Entry {
            title: e.title.as_str().into(),
            body: e.body.as_str().into(),
            state: s,
            agent: pane
                .and_then(|p| sv?.panes.get(p))
                .is_some_and(|p| p.agent.is_some()),
            at: e.at,
            fresh: !e.read,
            progress: e.progress,
            focus: pane.and_then(|p| data::focus_pane(sv?, p)),
        });
    }
    (list, now)
}

#[derive(Default)]
pub struct ActivityView {
    list: ListState,
    panel: Rect,
    /// Reused for relative times ("2m") so rows allocate nothing per frame.
    scratch: String,
}

impl ActivityView {
    /// Selected row and panel, for the accessibility tree.
    pub fn a11y_view(&self) -> (usize, Rect) {
        (self.list.selected, self.panel)
    }

    pub fn draw(&mut self, cx: &mut Ctx, l: &ChromeLayout, opened: bool) {
        if opened {
            self.list.reset();
        }
        let (entries, now) = entries(cx.state);
        let len = entries.len();

        // Geometry.
        let max_h = MAX_H.min(cx.window.h - 80.0).max(HEADER_H + HAIRLINE + ROW);
        let visible =
            (((max_h - HEADER_H - HAIRLINE - 2.0 * LIST_PAD) / ROW).floor() as usize).max(1);
        let shown = len.min(visible);
        let body_h = if len == 0 {
            EMPTY_H
        } else {
            2.0 * LIST_PAD + shown as f32 * ROW
        };
        let h = HEADER_H + HAIRLINE + body_h;
        let w = ACTIVITY_W.min(l.tabbar.w - 16.0);
        let panel = Rect::new(l.tabbar.right() - w - 8.0, l.tabbar.bottom() + 4.0, w, h).snap();

        // Keyboard and wheel first, so this frame draws the new state.
        if cx.escape() {
            cx.close(Overlay::Activity);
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

        // Header.
        let (header, rest) = panel.take_top(HEADER_H);
        let lh = cx.m.line_h(cx.p, FONT, Weight::Medium);
        let unread = cx.state.activity.iter().any(|a| !a.read);
        let mut title_max = header.w - 32.0;
        if unread {
            let tw =
                cx.m.width(cx.p, i18n::t(K::MarkAllRead), FONT, Weight::Medium);
            // Its words end where the times below them end.
            let bw = (tw + 16.0).round();
            let y = header.center_v(HEADER_BTN_H);
            let b = Rect::new(header.right() - 8.0 - bw, y, bw, HEADER_BTN_H);
            title_max = b.x - header.x - 24.0;
            if widgets::button(
                cx.p,
                cx.m,
                cx.input,
                b,
                i18n::t(K::MarkAllRead),
                ButtonKind::Ghost,
                cx.t,
            ) {
                cx.out.push(Intent::MarkActivityRead);
            }
        }
        cx.m.draw_fit(
            cx.p,
            header.x + 16.0,
            header.center_v(lh),
            i18n::t(K::Activity),
            FONT,
            Weight::Medium,
            cx.t.text,
            title_max,
        );
        let (line, body) = rest.take_top(HAIRLINE);
        cx.p.rect(line, 0.0, cx.t.hairline);

        if len == 0 {
            rich::note(cx, body.inset(16.0, 0.0), i18n::t(K::NoActivity));
        } else {
            let list = body.inset(0.0, LIST_PAD);
            let clicked = self.draw_rows(cx, &entries, now, list, visible);
            if clicked.is_some() {
                activate = clicked;
            }
        }

        if let Some(i) = activate {
            if let Some(f) = entries.into_iter().nth(i).and_then(|e| e.focus) {
                cx.out.push(Intent::Focus(f));
            }
            cx.close(Overlay::Activity);
        } else if cx.input.clicked && !panel.contains(cx.input.mouse) {
            cx.close(Overlay::Activity);
        }
    }

    /// Draws the visible rows inside `list` (clipped): `now` of them need the user. Returns the index of
    /// a clicked row.
    fn draw_rows(
        &mut self,
        cx: &mut Ctx,
        entries: &[Entry],
        now: usize,
        list: Rect,
        visible: usize,
    ) -> Option<usize> {
        let t = cx.t;
        let mut clicked = None;
        let title_lh = cx.m.line_h(cx.p, FONT, Weight::Medium);
        let body_lh = cx.m.line_h(cx.p, FONT_SM, Weight::Regular);
        let time_lh = cx.m.line_h(cx.p, FONT_XS, Weight::Regular);
        let gap = 2.0;
        let mouse_in = list.contains(cx.input.mouse);

        cx.p.push_clip(list);
        for (n, e) in entries.iter().enumerate().skip(self.list.top).take(visible) {
            let row = Rect::new(
                list.x,
                list.y + (n - self.list.top) as f32 * ROW,
                list.w,
                ROW,
            );
            if n == now && n > self.list.top {
                let line = Rect::new(row.x + 16.0, row.y, row.w - 32.0, HAIRLINE);
                cx.p.rect(line, 0.0, t.hairline);
            }
            let h = widgets::hit(cx.input, row);
            let hover = mouse_in && h.hover;
            let r = row.inset(8.0, 1.0);
            if n == self.list.selected {
                cx.p.rect(r, RADIUS_SM, t.selected);
            } else if hover {
                cx.p.rect(r, RADIUS_SM, t.hover);
            }
            if hover && h.clicked {
                clicked = Some(n);
            }

            let top = (row.y + (ROW - title_lh - gap - body_lh) * 0.5).round();
            let mid = top + title_lh * 0.5;
            let sign = e.state.map_or(t.idle, |s| t.status(s));
            if e.agent {
                let at = Rect::new(row.x + 16.0, (mid - 7.0).round(), 14.0, 14.0);
                cx.p.icon(at, Icon::Agent, sign);
            } else {
                widgets::dot(cx.p, row.x + 23.0, mid, DOT, sign, None);
            }

            let right = row.right() - 16.0;
            data::ago(cx.state.now, e.at, &mut self.scratch);
            let tw = cx.m.width(cx.p, &self.scratch, FONT_XS, Weight::Regular);
            let time_x = (right - tw).round();
            cx.p.text(
                time_x,
                (top + (title_lh - time_lh) * 0.5).round(),
                &self.scratch,
                FONT_XS,
                Weight::Regular,
                t.text_faint,
            );

            let text_x = row.x + 40.0;
            let (weight, color) = if e.fresh {
                (Weight::Medium, t.text)
            } else {
                (Weight::Regular, t.text_muted)
            };
            cx.m.draw_fit(
                cx.p,
                text_x,
                top,
                &e.title,
                FONT,
                weight,
                color,
                time_x - 12.0 - text_x,
            );
            cx.m.draw_fit(
                cx.p,
                text_x,
                (top + title_lh + gap).round(),
                &e.body,
                FONT_SM,
                Weight::Regular,
                t.text_muted,
                right - text_x,
            );
            if let Some(p) = e.progress {
                // A slim bar along the bottom of the row: track, then the done part.
                let track = Rect::new(text_x, row.bottom() - 6.0, right - text_x, 2.0);
                cx.p.rect(track, 1.0, t.hairline);
                let w = (track.w * p.clamp(0.0, 1.0)).round();
                if w > 0.0 {
                    cx.p.rect(Rect::new(track.x, track.y, w, track.h), 1.0, t.text_muted);
                }
            }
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
    use crate::chrome::{self, Ctx};
    use crate::theme::Resolved;
    use crate::ui::{Input, Key};

    const WINDOW: Rect = Rect {
        x: 0.0,
        y: 0.0,
        w: 1000.0,
        h: 700.0,
    };

    fn run(
        view: &mut ActivityView,
        st: &AppState,
        input: &Input,
        opened: bool,
    ) -> (Recorder, Vec<Intent>) {
        let mut rec = Recorder::default();
        let t = Resolved::default();
        let mut m = Measurer::default();
        let mut out = Vec::new();
        let l = chrome::layout(WINDOW, st);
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
            view.draw(&mut cx, &l, opened);
        }
        assert_eq!(rec.clip_depth, 0, "unbalanced clips");
        (rec, out)
    }

    fn panel_rect(st: &AppState) -> Rect {
        let l = chrome::layout(WINDOW, st);
        Rect::new(
            l.tabbar.right() - ACTIVITY_W - 8.0,
            l.tabbar.bottom() + 4.0,
            ACTIVITY_W,
            100.0,
        )
    }

    fn click(at: (f32, f32)) -> Input {
        Input {
            mouse: at,
            clicked: true,
            down: true,
            ..Default::default()
        }
    }

    fn closed(out: &[Intent]) -> bool {
        out.iter().any(|i| {
            matches!(
                i,
                Intent::SetOverlay {
                    which: Overlay::Activity,
                    open: false
                }
            )
        })
    }

    #[test]
    fn upload_row_draws_a_slim_progress_bar() {
        let mut st = fixture();
        let t = Resolved::default();
        let bars = |rec: &Recorder| -> Vec<Rect> {
            rec.ops
                .iter()
                .filter_map(|o| match o {
                    Op::Rect(r, _, c) if r.h == 2.0 && *c == t.text_muted => Some(*r),
                    _ => None,
                })
                .collect()
        };
        let mut v = ActivityView::default();
        let (rec, _) = run(&mut v, &st, &Input::default(), true);
        assert!(bars(&rec).is_empty(), "no bar without progress");
        st.activity[2].progress = Some(0.25);
        let (rec, _) = run(&mut v, &st, &Input::default(), false);
        let b = bars(&rec);
        assert_eq!(b.len(), 1, "{}", rec.dump());
        let track = rec
            .ops
            .iter()
            .find_map(|o| match o {
                Op::Rect(r, _, c) if r.h == 2.0 && *c == t.hairline => Some(*r),
                _ => None,
            })
            .expect("track");
        assert!((b[0].w - (track.w * 0.25).round()).abs() < 0.01);
        assert_eq!(b[0].x, track.x);
        // Done: no bar.
        st.activity[2].progress = None;
        let (rec, _) = run(&mut v, &st, &Input::default(), false);
        assert!(bars(&rec).is_empty());
    }

    /// The badge says "2", and these are the two; what happened before stands below.
    #[test]
    fn what_needs_the_user_comes_first_and_only_once() {
        let mut st = fixture();
        let (list, now) = entries(&st);
        let titles = |l: &[Entry]| l.iter().map(|e| e.title.to_string()).collect::<Vec<_>>();
        assert_eq!(now, data::needs_you_count(&st));
        assert_eq!(
            titles(&list),
            [
                "claude needs you",
                "cargo test failed",
                "Upload rows.csv",
                "build-box disconnected"
            ]
        );
        assert_eq!(list[0].body, "Do you want to apply this edit?");
        assert_eq!(
            list[1].body,
            "exit 101 · ladybird · tests · main · this Mac"
        );
        // Also in a window that has just started and saw nothing happen.
        st.activity.clear();
        assert_eq!(entries(&st).0.len(), now);
        // Answered and seen: they are history, as they were noted.
        let mut st = fixture();
        for p in st.servers.get_mut("local").unwrap().panes.values_mut() {
            p.status.state = StatusState::Idle;
            p.attention = Default::default();
        }
        let (list, now) = entries(&st);
        assert_eq!(now, 0);
        assert_eq!(
            titles(&list)[..3],
            ["claude is waiting", "cargo test failed", "Upload rows.csv"]
        );
    }

    /// A question of a running command has no text of its own to show.
    #[test]
    fn a_prompt_for_input_says_what_it_is_and_where() {
        let mut st = fixture();
        let p = st.servers.get_mut("local").unwrap().panes.get_mut("p3");
        p.unwrap().attention.need = Some(lb_proto::model::Need::Input);
        let (list, _) = entries(&st);
        let e = list
            .iter()
            .find(|e| e.title == "cargo run needs you")
            .unwrap();
        assert!(
            e.body.starts_with("asks for input · ladybird"),
            "{}",
            e.body
        );
        assert_eq!(e.focus.as_ref().map(|f| f.pane.as_str()), Some("p3"));
    }

    /// The list hangs under the badge, and a small window has all of it.
    #[test]
    fn it_stays_inside_a_narrow_window() {
        let st = fixture();
        let window = Rect::new(0.0, 0.0, 340.0, 400.0);
        let l = chrome::layout(window, &st);
        let (mut rec, t, mut m) = (
            Recorder::default(),
            Resolved::default(),
            Measurer::default(),
        );
        let (input, mut out) = (Input::default(), Vec::new());
        let mut cx = Ctx {
            p: &mut rec,
            m: &mut m,
            input: &input,
            state: &st,
            t: &t,
            out: &mut out,
            keys: true,
            window,
            redraw_in: None,
            tip: None,
        };
        let mut v = ActivityView::default();
        v.draw(&mut cx, &l, true);
        let (_, panel) = v.a11y_view();
        assert!(panel.x >= 8.0 && panel.right() <= 332.0, "{panel:?}");
    }

    #[test]
    fn draws_titles_times_and_mark_all() {
        let st = fixture();
        let mut v = ActivityView::default();
        let (rec, out) = run(&mut v, &st, &Input::default(), true);
        assert!(out.is_empty(), "{out:?}");
        assert!(rec.has_text("Activity"));
        assert!(rec.has_text(i18n::t(K::MarkAllRead)));
        assert!(rec.has_text("2h"), "{:?}", rec.texts());
        assert_eq!(rec.count_shadows(), 1, "panel is the only shadow");
        // Title and rows start on one line; the button's words and the times end on one.
        let (_, panel) = v.a11y_view();
        let end = |s: &str| {
            rec.ops.iter().find_map(|o| match o {
                Op::Text(x, _, t, size, ..) if t == s => Some(x + text_w(t, *size)),
                _ => None,
            })
        };
        let right = panel.right() - 16.0;
        for s in [i18n::t(K::MarkAllRead), "2h"] {
            let e = end(s).unwrap_or_default();
            assert!(
                (e - right).abs() <= 1.0,
                "{s:?} ends at {e}, not at {right}"
            );
        }
        // What was seen steps back, in weight and in colour.
        let t = Resolved::default();
        let look = |s: &str| {
            rec.ops.iter().find_map(|o| match o {
                Op::Text(_, _, t, _, w, c) if t == s => Some((*w, *c)),
                _ => None,
            })
        };
        let fresh = Some((Weight::Medium, t.text));
        assert_eq!(look("claude needs you"), fresh);
        assert_eq!(look("Upload rows.csv"), fresh);
        let seen = Some((Weight::Regular, t.text_muted));
        assert_eq!(look("build-box disconnected"), seen);
    }

    #[test]
    fn no_mark_all_when_everything_read() {
        let mut st = fixture();
        for a in &mut st.activity {
            a.read = true;
        }
        let mut v = ActivityView::default();
        let (rec, _) = run(&mut v, &st, &Input::default(), true);
        assert!(!rec.has_text(i18n::t(K::MarkAllRead)));
    }

    #[test]
    fn clicking_first_row_focuses_pane_and_closes() {
        let st = fixture();
        let mut v = ActivityView::default();
        let (rec, _) = run(&mut v, &st, &Input::default(), true);
        let (x, y) = rec.text_pos("claude needs you").unwrap_or_default();
        let (_, out) = run(&mut v, &st, &click((x + 4.0, y + 4.0)), false);
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::Focus(f) if *f == Focus {
                    server: "local".into(),
                    session: "s1".into(),
                    tab: "t1".into(),
                    pane: "p1".into(),
                })),
            "{out:?}"
        );
        assert!(closed(&out));
    }

    #[test]
    fn enter_activates_selected_row() {
        let st = fixture();
        let mut v = ActivityView::default();
        let input = Input {
            keys: vec![Key::Down, Key::Enter],
            ..Default::default()
        };
        let (_, out) = run(&mut v, &st, &input, true);
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::Focus(f) if f.pane == "p4" && f.tab == "t3")),
            "{out:?}"
        );
        assert!(closed(&out));
    }

    #[test]
    fn escape_closes() {
        let st = fixture();
        let mut v = ActivityView::default();
        let input = Input {
            keys: vec![Key::Escape],
            ..Default::default()
        };
        let (_, out) = run(&mut v, &st, &input, true);
        assert!(closed(&out));
        assert!(!out.iter().any(|i| matches!(i, Intent::Focus(_))));
    }

    #[test]
    fn click_outside_closes() {
        let st = fixture();
        let mut v = ActivityView::default();
        let (_, out) = run(&mut v, &st, &click((40.0, 600.0)), true);
        assert!(closed(&out));
        assert!(!out.iter().any(|i| matches!(i, Intent::Focus(_))));
    }

    #[test]
    fn click_inside_header_does_not_close() {
        let st = fixture();
        let mut v = ActivityView::default();
        let p = panel_rect(&st);
        let (_, out) = run(&mut v, &st, &click((p.x + 20.0, p.y + 20.0)), true);
        assert!(out.is_empty(), "{out:?}");
    }

    #[test]
    fn mark_all_read_click() {
        let st = fixture();
        let mut v = ActivityView::default();
        let (rec, _) = run(&mut v, &st, &Input::default(), true);
        let (x, y) = rec.text_pos(i18n::t(K::MarkAllRead)).unwrap_or_default();
        let (_, out) = run(&mut v, &st, &click((x + 4.0, y + 4.0)), false);
        assert!(
            out.iter().any(|i| matches!(i, Intent::MarkActivityRead)),
            "{out:?}"
        );
        assert!(!closed(&out));
    }

    #[test]
    fn empty_state() {
        let mut st = fixture();
        st.activity.clear();
        st.servers.clear();
        let mut v = ActivityView::default();
        let (rec, out) = run(&mut v, &st, &Input::default(), true);
        assert!(out.is_empty());
        assert!(rec.has_text(i18n::t(K::NoActivity)));
        assert!(!rec.has_text(i18n::t(K::MarkAllRead)));
        let panel = rec.ops.iter().find_map(|o| match o {
            Op::Shadow(r, ..) => Some(*r),
            _ => None,
        });
        let panel = panel.expect("the panel");
        assert_eq!(panel.h, HEADER_H + HAIRLINE + EMPTY_H);
        // One column with the title, as in every other list.
        let x = |k| rec.text_pos(i18n::t(k)).map(|at| at.0);
        assert_eq!(x(K::NoActivity), Some(panel.x + 16.0));
        assert_eq!(x(K::NoActivity), x(K::Activity));
    }

    #[test]
    fn wheel_scrolls_long_lists_and_clips_balance() {
        let mut st = fixture();
        let base = st.activity[3].clone();
        for i in 0..40 {
            let mut a = base.clone();
            a.title = format!("item {i}");
            st.activity.push(a);
        }
        let mut v = ActivityView::default();
        let (rec, _) = run(&mut v, &st, &Input::default(), true);
        assert!(!rec.has_text("item 39"));
        let p = panel_rect(&st);
        let input = Input {
            mouse: (p.x + 100.0, p.y + 100.0),
            scroll: -ROW * 100.0,
            ..Default::default()
        };
        let (rec, out) = run(&mut v, &st, &input, false);
        assert!(out.is_empty());
        assert!(rec.has_text("item 39"));
        assert!(!rec.has_text("claude needs you"));
    }
}
