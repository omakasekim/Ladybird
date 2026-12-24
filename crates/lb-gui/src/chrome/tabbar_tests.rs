use super::*;
use crate::chrome::testing::*;
use crate::chrome::text::Measurer;
use crate::chrome::{self, Ctx};
use crate::model::AppState;
use crate::theme::Resolved;
use crate::ui::{Input, Key};

struct H {
    tip: Option<Tip>,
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
            tip: None,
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
            tip: None,
        };
        self.bar.draw(&mut cx, &self.l);
        self.tip = cx.tip.take();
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
    assert!(out.iter().any(|i| matches!(i, Intent::Action { name, args }
            if name == "tab.close" && args["tab"] == "t3" && args["server"] == "local")));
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

/// Lines of the tip the bar leaves for the pointer at `pos`.
fn tip_at(h: &mut H, st: &AppState, pos: (f32, f32)) -> Vec<String> {
    h.frame(st, &at(pos));
    let tip = h.tip.take();
    tip.map_or_else(Vec::new, |t| t.lines.into_iter().map(|l| l.text).collect())
}

#[test]
fn a_tab_says_what_it_has_no_room_for() {
    let mut st = fixture();
    let mut h = H::new(&st);
    let (p, _) = h.frame(&st, &Input::default());
    assert!(
        p.has_text("server") && !p.has_text("ladybird"),
        "the tab itself stays clean"
    );
    let c = h.tab_center(1);
    let git = "ladybird · main · uncommitted changes";
    assert_eq!(tip_at(&mut h, &st, c), ["cargo run · working", git]);

    // Nothing runs, nothing changed; then the title does not fit.
    let sv = st.servers.get_mut("local").unwrap();
    let id = sv.sessions[0].tabs[1].active_pane.clone().unwrap();
    let pane = sv.panes.get_mut(&id).unwrap();
    pane.status.state = StatusState::Idle;
    pane.git.as_mut().unwrap().dirty = false;
    assert_eq!(tip_at(&mut h, &st, c), ["ladybird · main"]);
    let long = "a title that is much longer than any tab could ever show in full";
    let sv = st.servers.get_mut("local").unwrap();
    sv.sessions[0].tabs[1].title = long.into();
    assert_eq!(tip_at(&mut h, &st, c), [long, "ladybird · main"]);
    // Not while the pointer is on the cross that closes it, and not beside the tabs.
    let r = h.bar.rects[1];
    assert!(tip_at(&mut h, &st, (r.right() - 16.0, r.y + 14.0)).is_empty());
    assert!(tip_at(&mut h, &st, (800.0, 18.0)).is_empty());
}

#[test]
fn the_badge_names_both_keys_while_an_agent_waits() {
    let mut st = fixture();
    let mut h = H::new(&st);
    let on = (h.l.tabbar.right() - 20.0, 18.0);
    let (all, next) = (i18n::t(K::ActActivity), i18n::t(K::ActNextAgent));
    assert_eq!(tip_at(&mut h, &st, on), [all, next]);
    for sv in st.servers.values_mut() {
        for p in sv.panes.values_mut() {
            p.status.state = StatusState::Idle;
            p.attention = Default::default();
        }
    }
    assert_eq!(tip_at(&mut h, &st, on), [all]);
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

/// Tabs that do not fit show that there are more by a good part of the next one, not a sliver.
#[test]
fn the_tab_that_is_cut_can_be_read() {
    for n in [2, 3, 5, 30] {
        for avail in (150..1200).step_by(7).map(|a| a as f32) {
            let w = tab_w(avail, n);
            assert!((TAB_MIN_W..=TAB_MAX_W).contains(&w));
            if n as f32 * (w + GAP) - GAP <= avail || avail < TAB_MIN_W * 1.4 + GAP {
                continue;
            }
            let shown = avail % (w + GAP);
            assert!(
                shown > 40.0 && shown < w * 0.75,
                "{n} tabs in {avail}: {shown} of {w}"
            );
        }
    }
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
    // Click a tab that is whole after scrolling -> emits Focus for it.
    let inside = |r: &Rect| r.x >= strip.x && r.right() <= strip.right();
    let i = h.bar.rects.iter().rposition(inside).unwrap();
    assert!(i > 8 && p1.has_text(&format!("tab-{i:02}")));
    let r = h.bar.rects[i];
    let id = format!("t{i}");
    let (_, out) = h.frame(&st, &press((r.x + 20.0, r.y + 14.0)));
    assert!(
        out.iter()
            .any(|i| matches!(i, Intent::Focus(f) if f.tab == id)),
        "{out:?}"
    );
    h.frame(
        &st,
        &Input {
            released: true,
            ..at((r.x + 20.0, r.y + 14.0))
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
