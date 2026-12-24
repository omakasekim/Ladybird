//! Activity popover: a quiet, newest-first list of things that happened in panes
//! (agents waiting, commands failing). Anchored top-right under the tab bar.

use super::style::*;
use super::widgets::{self, ButtonKind, ListState};
use super::{ChromeLayout, Ctx, data};
use crate::i18n::{self, K};
use crate::model::{Intent, Overlay};
use crate::ui::{Rect, Weight};

const HEADER_H: f32 = 40.0;
const ROW: f32 = 52.0;
const LIST_PAD: f32 = 4.0;
const EMPTY_H: f32 = 120.0;
const MAX_H: f32 = 520.0;
const UNREAD_D: f32 = 6.0;
const BTN_H: f32 = 28.0;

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
        let len = cx.state.activity.len();

        // Geometry.
        let max_h = MAX_H.min(cx.window.h - 80.0).max(HEADER_H + HAIRLINE + ROW);
        let visible =
            (((max_h - HEADER_H - HAIRLINE - 2.0 * LIST_PAD) / ROW).floor() as usize).max(1);
        let shown = len.min(visible);
        let h = if len == 0 {
            EMPTY_H
        } else {
            HEADER_H + HAIRLINE + 2.0 * LIST_PAD + shown as f32 * ROW
        };
        let panel = Rect::new(
            l.tabbar.right() - ACTIVITY_W - 8.0,
            l.tabbar.bottom() + 4.0,
            ACTIVITY_W,
            h,
        )
        .snap();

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
            let bw = ((tw + 24.0) / GRID).ceil() * GRID;
            let b = Rect::new(header.right() - 8.0 - bw, header.center_v(BTN_H), bw, BTN_H);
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
            let lh = cx.m.line_h(cx.p, FONT, Weight::Regular);
            let w =
                cx.m.width(cx.p, i18n::t(K::NoActivity), FONT, Weight::Regular);
            cx.p.text(
                (body.x + (body.w - w) * 0.5).round(),
                body.center_v(lh),
                i18n::t(K::NoActivity),
                FONT,
                Weight::Regular,
                cx.t.text_faint,
            );
        } else {
            let list = body.inset(0.0, LIST_PAD);
            let clicked = self.draw_rows(cx, list, visible);
            if clicked.is_some() {
                activate = clicked;
            }
        }

        if let Some(i) = activate {
            if let Some(item) = cx.state.activity.get(i)
                && let Some(pane) = item.pane.as_deref()
                && let Some(sv) = cx.state.servers.get(&item.server)
                && let Some(f) = data::focus_pane(sv, pane)
            {
                cx.out.push(Intent::Focus(f));
            }
            cx.close(Overlay::Activity);
        } else if cx.input.clicked && !panel.contains(cx.input.mouse) {
            cx.close(Overlay::Activity);
        }
    }

    /// Draws the visible rows inside `list` (clipped). Returns the index of a clicked row.
    fn draw_rows(&mut self, cx: &mut Ctx, list: Rect, visible: usize) -> Option<usize> {
        let state = cx.state;
        let t = cx.t;
        let mut clicked = None;
        let title_lh = cx.m.line_h(cx.p, FONT, Weight::Medium);
        let body_lh = cx.m.line_h(cx.p, FONT_SM, Weight::Regular);
        let time_lh = cx.m.line_h(cx.p, FONT_XS, Weight::Regular);
        let gap = 2.0;
        let mouse_in = list.contains(cx.input.mouse);

        cx.p.push_clip(list);
        for (n, item) in state
            .activity
            .iter()
            .enumerate()
            .skip(self.list.top)
            .take(visible)
        {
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
            let dot_c = item
                .status
                .as_ref()
                .map_or(t.text_faint, |s| t.status(s.state));
            widgets::dot(
                cx.p,
                row.x + 16.0 + DOT * 0.5,
                top + title_lh * 0.5,
                DOT,
                dot_c,
                None,
            );

            let mut right = row.right() - 16.0;
            if !item.read {
                widgets::dot(
                    cx.p,
                    right - UNREAD_D * 0.5,
                    top + title_lh * 0.5,
                    UNREAD_D,
                    t.accent,
                    None,
                );
                right -= UNREAD_D + 8.0;
            }
            data::ago(state.now, item.at, &mut self.scratch);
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

            let text_x = row.x + 32.0;
            let weight = if item.read {
                Weight::Regular
            } else {
                Weight::Medium
            };
            cx.m.draw_fit(
                cx.p,
                text_x,
                top,
                &item.title,
                FONT,
                weight,
                t.text,
                time_x - 12.0 - text_x,
            );
            cx.m.draw_fit(
                cx.p,
                text_x,
                (top + title_lh + gap).round(),
                &item.body,
                FONT_SM,
                Weight::Regular,
                t.text_muted,
                right - text_x,
            );
            if let Some(p) = item.progress {
                // A slim bar along the bottom of the row: track, then the done part.
                let track = Rect::new(text_x, row.bottom() - 6.0, row.right() - 16.0 - text_x, 2.0);
                cx.p.rect(track, 1.0, t.hairline);
                let w = (track.w * p.clamp(0.0, 1.0)).round();
                if w > 0.0 {
                    cx.p.rect(Rect::new(track.x, track.y, w, track.h), 1.0, t.accent);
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
    use crate::model::{AppState, Focus, Intent, Overlay};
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
                    Op::Rect(r, _, c) if r.h == 2.0 && *c == t.accent => Some(*r),
                    _ => None,
                })
                .collect()
        };
        let mut v = ActivityView::default();
        let (rec, _) = run(&mut v, &st, &Input::default(), true);
        assert!(bars(&rec).is_empty(), "no bar without progress");
        st.activity[0].progress = Some(0.25);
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
        st.activity[0].progress = None;
        let (rec, _) = run(&mut v, &st, &Input::default(), false);
        assert!(bars(&rec).is_empty());
    }

    #[test]
    fn draws_titles_times_and_mark_all() {
        let st = fixture();
        let mut v = ActivityView::default();
        let (rec, out) = run(&mut v, &st, &Input::default(), true);
        assert!(out.is_empty(), "{out:?}");
        assert!(rec.has_text("Activity"));
        assert!(rec.has_text(i18n::t(K::MarkAllRead)));
        assert!(rec.has_text("claude is waiting"));
        assert!(rec.has_text("cargo test failed"));
        assert!(rec.has_text("Do you want to apply this edit?"));
        assert!(rec.has_text("1m"));
        assert!(rec.has_text("17m"));
        assert_eq!(rec.count_shadows(), 1, "panel is the only shadow");
        // Unread title is Medium, read title Regular.
        let weight_of = |s: &str| {
            rec.ops.iter().find_map(|o| match o {
                Op::Text(_, _, t, _, w, _) if t == s => Some(*w),
                _ => None,
            })
        };
        assert_eq!(weight_of("claude is waiting"), Some(Weight::Medium));
        assert_eq!(weight_of("cargo test failed"), Some(Weight::Regular));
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
        let (x, y) = rec.text_pos("claude is waiting").unwrap_or_default();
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
        let mut v = ActivityView::default();
        let (rec, out) = run(&mut v, &st, &Input::default(), true);
        assert!(out.is_empty());
        assert!(rec.has_text(i18n::t(K::NoActivity)));
        assert!(!rec.has_text(i18n::t(K::MarkAllRead)));
        let shadow_h = rec.ops.iter().find_map(|o| match o {
            Op::Shadow(r, ..) => Some(r.h),
            _ => None,
        });
        assert_eq!(shadow_h, Some(EMPTY_H));
    }

    #[test]
    fn wheel_scrolls_long_lists_and_clips_balance() {
        let mut st = fixture();
        let base = st.activity[1].clone();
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
        assert!(!rec.has_text("claude is waiting"));
    }
}
