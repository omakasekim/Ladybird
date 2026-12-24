//! Floating scrollback search field anchored to the top-right of the focused pane.

use super::Ctx;
use super::style::*;
use super::text::Measurer;
use super::tip::Hint;
use super::widgets::{Edit, TextInput, hit, icon_button, state_fill};
use crate::i18n::{self, K};
use crate::model::{Intent, SearchView};
use crate::theme::Resolved;
use crate::ui::{Icon, Input, Key, Painter, Rect, Rgba, Weight};
use lb_proto::model::StatusState;
use std::io::{Cursor, Write};

const MAX_W: f32 = 360.0;
const FIELD_H: f32 = 32.0;
const MARGIN: f32 = 8.0;
const PAD: f32 = 8.0;
const GAP: f32 = 8.0;
const BTN: f32 = 24.0;
const BTN_GAP: f32 = 4.0;
/// The text is never narrower than this.
const MIN_INPUT: f32 = 60.0;
/// Kept for the count when it is decided which buttons fit.
const COUNT_W: f32 = 64.0;
const SHADOW_BLUR: f32 = 12.0;

#[derive(Default)]
pub struct SearchField {
    input: TextInput,
    regex: bool,
    case: bool,
    focused: bool,
    /// Drawn at least once (the very first draw counts as opening).
    seen: bool,
}

impl SearchField {
    /// `opened`: the search was not shown on the previous frame (the chrome tracks this).
    pub fn draw(&mut self, cx: &mut Ctx, sv: &SearchView, pane: Rect, opened: bool) {
        if opened || !self.seen {
            self.seen = true;
            self.focused = true;
            self.input.select_all();
            self.regex = sv.regex;
            self.case = sv.case;
        }

        let r = field_rect(pane);

        if cx.input.clicked {
            self.focused = r.contains(cx.input.mouse);
        }

        let mut query_changed = false;
        if self.focused && cx.keys {
            match self.input.handle(cx.input) {
                Edit::Changed => query_changed = true,
                Edit::Submit => {
                    // It starts at the newest match: on to the older ones.
                    let step = if cx.input.mods.shift { 1 } else { -1 };
                    cx.out.push(Intent::SearchStep(step));
                }
                Edit::Cancel => cx.out.push(Intent::SearchClose),
                Edit::None => {}
            }
            for k in &cx.input.keys {
                match k {
                    Key::Up => cx.out.push(Intent::SearchStep(-1)),
                    Key::Down => cx.out.push(Intent::SearchStep(1)),
                    _ => {}
                }
            }
        }

        let border = if self.focused {
            cx.t.focus_ring
        } else {
            cx.t.hairline
        };
        cx.p.shadow(r, RADIUS, SHADOW_BLUR, cx.t.shadow);
        cx.p.rect(r, RADIUS, cx.t.surface);
        cx.p.border(r, RADIUS, HAIRLINE, border);

        cx.p.push_clip(r);

        let inner = r.inset(PAD, 0.0);
        let (icon_slot, rest) = inner.take_left(ICON);
        let (_, rest) = rest.take_left(GAP);

        let mut count_buf = [0u8; 48];
        let (count_str, count_color) = if sv.error.is_some() {
            (i18n::t(K::InvalidRegex), cx.t.ink(StatusState::Failed))
        } else if sv.busy {
            ("…", cx.t.text_muted)
        } else if sv.total > 0 {
            (
                fmt_ratio(&mut count_buf, sv.current, sv.total),
                cx.t.text_muted,
            )
        } else if !self.input.text.is_empty() {
            (i18n::t(K::NoResults), cx.t.text_muted)
        } else {
            ("", cx.t.text_muted)
        };

        let (cw, clh) = cx.m.measure(cx.p, count_str, FONT_XS, Weight::Regular);
        let all = i18n::t(K::FindAllShort);
        let all_w = (cx.m.width(cx.p, all, FONT_XS, Weight::Medium) + 12.0).max(BTN);
        // A small pane keeps room for the text. Enter and the arrow keys step without the arrows,
        // and `search.open` again finds in all panes without its button.
        // By the width alone: no button moves when the count changes.
        let mut room = rest.w - (BTN + GAP) - MIN_INPUT;
        let count_str = if room < cw + GAP { "" } else { count_str };
        room -= COUNT_W;
        let mut fits = |w: f32| {
            let ok = room >= w;
            room = if ok { room - w } else { 0.0 };
            ok
        };
        let toggles = fits(2.0 * (BTN + BTN_GAP));
        let has_all = !sv.scoped && fits(all_w + BTN_GAP);
        let arrows = fits(2.0 * (BTN + BTN_GAP));

        let mut rest = rest;
        let mut slot = |w: f32| {
            let (s, left) = rest.take_right(w);
            rest = left.take_right(BTN_GAP).1;
            Rect::new(s.x, r.center_v(BTN), w, BTN)
        };
        let close_r = slot(BTN);
        let arrows = arrows.then(|| (slot(BTN), slot(BTN)));
        let toggles = toggles.then(|| (slot(BTN), slot(BTN)));
        let all_r = has_all.then(|| slot(all_w));
        let (_, rest) = rest.take_right(GAP - BTN_GAP);

        let (input_r, count_draw) = if !count_str.is_empty() {
            let (count_r, rest) = rest.take_right(cw);
            let (_, input_r) = rest.take_right(GAP);
            (input_r, Some((count_r, clh)))
        } else {
            (rest, None)
        };

        cx.p.icon(
            Rect::new(icon_slot.x, r.center_v(ICON), ICON, ICON),
            Icon::Search,
            cx.t.text_faint,
        );

        self.input.draw(
            cx.p,
            cx.m,
            cx.input,
            input_r,
            cx.t,
            i18n::t(if sv.scoped { K::FindInBlock } else { K::Find }),
            self.focused,
            FONT_SM,
        );

        if let Some((count_r, clh)) = count_draw
            && count_r.w > 0.0
        {
            cx.p.text(
                count_r.x.round(),
                r.center_v(clh),
                count_str,
                FONT_XS,
                Weight::Regular,
                count_color,
            );
        }

        if let Some(r) = all_r {
            cx.explain(r, i18n::t(K::ActFindAll), Hint::Action("search.open"));
        }
        if let Some(r) = all_r
            && text_toggle(cx.p, cx.m, cx.input, r, all, false, cx.t)
        {
            cx.out.push(Intent::Action {
                name: "search.all".into(),
                args: serde_json::json!({}),
            });
        }
        if let Some((case_r, regex_r)) = toggles {
            explain_toggles(cx, regex_r, case_r);
            if text_toggle(cx.p, cx.m, cx.input, regex_r, ".*", self.regex, cx.t) {
                self.regex = !self.regex;
                query_changed = true;
            }
            if text_toggle(cx.p, cx.m, cx.input, case_r, "Aa", self.case, cx.t) {
                self.case = !self.case;
                query_changed = true;
            }
        }
        if let Some((next_r, prev_r)) = arrows {
            cx.explain(prev_r, i18n::t(K::FindPrev), Hint::Keys("enter"));
            cx.explain(next_r, i18n::t(K::FindNext), Hint::Keys("shift+enter"));
            if text_button(cx.p, cx.m, cx.input, prev_r, "↑", cx.t.text_muted, cx.t) {
                cx.out.push(Intent::SearchStep(-1));
            }
            if text_button(cx.p, cx.m, cx.input, next_r, "↓", cx.t.text_muted, cx.t) {
                cx.out.push(Intent::SearchStep(1));
            }
        }
        if icon_button(cx.p, cx.input, close_r, Icon::Close, cx.t.text_muted, cx.t) {
            cx.out.push(Intent::SearchClose);
        }

        cx.p.pop_clip();

        if query_changed {
            cx.out.push(Intent::Search {
                query: self.input.text.clone(),
                regex: self.regex,
                case: self.case,
            });
        }
    }

    pub fn focused(&self) -> bool {
        self.focused
    }

    /// The text (kept while the field is closed), regex, case.
    pub fn query(&self) -> (String, bool, bool) {
        (self.input.text.clone(), self.regex, self.case)
    }

    /// Takes the keyboard, with this text selected.
    pub fn start(&mut self, query: &str) {
        self.input.set(query);
        self.input.select_all();
        self.focused = true;
    }
}

pub fn field_rect(pane: Rect) -> Rect {
    let w = (pane.w - 2.0 * MARGIN).clamp(0.0, MAX_W);
    Rect::new(pane.right() - MARGIN - w, pane.y + MARGIN, w, FIELD_H).snap()
}

fn fmt_ratio(buf: &mut [u8; 48], current: usize, total: usize) -> &str {
    let len = {
        let mut cur = Cursor::new(&mut buf[..]);
        if current == 0 {
            let _ = write!(cur, "–/{total}");
        } else {
            let _ = write!(cur, "{current}/{total}");
        }
        cur.position() as usize
    };
    std::str::from_utf8(&buf[..len]).unwrap_or("")
}

/// `.*` and `Aa` in words, here and in the search of all panes.
pub(super) fn explain_toggles(cx: &mut Ctx, regex: Rect, case: Rect) {
    cx.explain(regex, i18n::t(K::PhPatRegex), Hint::None);
    cx.explain(case, i18n::t(K::FindCase), Hint::None);
}

pub(super) fn text_toggle(
    p: &mut dyn Painter,
    m: &mut Measurer,
    input: &Input,
    r: Rect,
    label: &str,
    on: bool,
    t: &Resolved,
) -> bool {
    let h = hit(input, r);
    if on {
        p.rect(r, RADIUS_SM, t.selected);
    }
    if let Some(f) = state_fill(t, h) {
        p.rect(r, RADIUS_SM, f);
    }
    let color = if on { t.text } else { t.text_faint };
    let (w, lh) = m.measure(p, label, FONT_XS, Weight::Medium);
    p.text(
        (r.x + (r.w - w) * 0.5).round(),
        r.center_v(lh),
        label,
        FONT_XS,
        Weight::Medium,
        color,
    );
    h.clicked
}

fn text_button(
    p: &mut dyn Painter,
    m: &mut Measurer,
    input: &Input,
    r: Rect,
    label: &str,
    color: Rgba,
    t: &Resolved,
) -> bool {
    let h = hit(input, r);
    if let Some(f) = state_fill(t, h) {
        p.rect(r, RADIUS_SM, f);
    }
    let (w, lh) = m.measure(p, label, FONT_SM, Weight::Regular);
    p.text(
        (r.x + (r.w - w) * 0.5).round(),
        r.center_v(lh),
        label,
        FONT_SM,
        Weight::Regular,
        color,
    );
    h.clicked
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chrome::testing::{Op, Recorder, fixture};
    use crate::ui::{Key, Mods};

    const PANE: Rect = Rect::new(100.0, 36.0, 800.0, 600.0);

    fn draw_frame(
        field: &mut SearchField,
        sv: &SearchView,
        pane: Rect,
        input: &Input,
        keys: bool,
    ) -> (Recorder, Vec<Intent>) {
        let t = Resolved::default();
        let mut m = Measurer::default();
        let mut out = Vec::new();
        let st = fixture();
        let mut rec = Recorder::default();
        let mut cx = Ctx {
            p: &mut rec,
            m: &mut m,
            input,
            state: &st,
            t: &t,
            out: &mut out,
            keys,
            window: Rect::new(0., 0., 1000., 700.),
            redraw_in: None,
            tip: None,
        };
        field.draw(&mut cx, sv, pane, false);
        assert_eq!(rec.clip_depth, 0);
        (rec, out)
    }

    fn click_at(x: f32, y: f32, time: f64) -> Input {
        Input {
            mouse: (x, y),
            clicked: true,
            down: true,
            time,
            ..Default::default()
        }
    }

    fn btn_center(rec: &Recorder, label: &str) -> (f32, f32) {
        let (x, y) = rec.text_pos(label).expect("button label drawn");
        (x + 4.0, y + 4.0)
    }

    #[test]
    fn placed_at_pane_top_right_and_focused_on_open() {
        let mut field = SearchField::default();
        let t = Resolved::default();
        let (rec, _) = draw_frame(
            &mut field,
            &SearchView::default(),
            PANE,
            &Input::default(),
            true,
        );
        assert!(field.focused());

        let expected = Rect::new(PANE.right() - 8.0 - 360.0, PANE.y + 8.0, 360.0, 32.0);
        assert!(
            matches!(rec.ops[0], Op::Shadow(r, RADIUS, 12.0, c) if r == expected && c == t.shadow)
        );
        assert!(matches!(rec.ops[1], Op::Rect(r, RADIUS, c) if r == expected && c == t.surface));
        assert!(
            matches!(rec.ops[2], Op::Border(r, RADIUS, 1.0, c) if r == expected && c == t.focus_ring)
        );
        assert!(rec.icons().contains(&Icon::Search));
        assert!(rec.icons().contains(&Icon::Close));
        assert!(rec.has_text("Find"));
        assert_eq!(rec.clip_depth, 0);

        // Narrow pane clamps width to pane.w - 16.
        let narrow = Rect::new(0.0, 0.0, 200.0, 100.0);
        let (rec, _) = draw_frame(
            &mut field,
            &SearchView::default(),
            narrow,
            &Input::default(),
            true,
        );
        let expected_narrow = Rect::new(8.0, 8.0, 184.0, 32.0);
        assert!(matches!(rec.ops[1], Op::Rect(r, RADIUS, _) if r == expected_narrow));
        assert_eq!(rec.clip_depth, 0);
    }

    #[test]
    fn typing_emits_search_with_query_and_initial_flags() {
        let mut field = SearchField::default();
        let sv = SearchView {
            regex: true,
            case: false,
            ..Default::default()
        };
        let input = Input {
            text: "needle".into(),
            time: 1.0,
            ..Default::default()
        };
        let (rec, out) = draw_frame(&mut field, &sv, PANE, &input, true);
        assert_eq!(rec.clip_depth, 0);
        assert!(out.iter().any(|i| matches!(
            i,
            Intent::Search { query, regex: true, case: false } if query == "needle"
        )));
    }

    /// Whatever the pane's width: nothing is drawn over something else, and the text has room.
    #[test]
    fn a_small_pane_drops_buttons_before_text() {
        let mut field = SearchField::default();
        field.start("needle");
        let sv = SearchView::default();
        let mut shown = Vec::new();
        for w in (180..=400).step_by(4) {
            let pane = Rect::new(0.0, 0.0, w as f32, 300.0);
            let (rec, _) = draw_frame(&mut field, &sv, pane, &Input::default(), true);
            let xs = ["needle", "No results", "All", ".*", "Aa", "↑", "↓"];
            let xs = xs.map(|t| rec.text_pos(t).map(|p| p.0));
            let there: Vec<f32> = xs.iter().flatten().copied().collect();
            assert!(there.is_sorted(), "{w}: {xs:?}");
            if let (Some(a), Some(b)) = (xs[0], xs[1]) {
                assert!(b - a >= 60.0, "{w}: the text has {}", b - a);
            }
            assert!(xs[0].is_some(), "{w}: no text");
            shown.push(there.len());
        }
        assert!(shown.is_sorted(), "{shown:?}");
        assert_eq!((shown[0], *shown.last().unwrap()), (1, 7));
    }

    #[test]
    fn enter_and_shift_enter_emit_search_step() {
        let mut field = SearchField::default();
        let sv = SearchView::default();

        let enter = Input {
            keys: vec![Key::Enter],
            time: 1.0,
            ..Default::default()
        };
        let (_, out) = draw_frame(&mut field, &sv, PANE, &enter, true);
        assert!(out.iter().any(|i| matches!(i, Intent::SearchStep(-1))));

        let shift_enter = Input {
            keys: vec![Key::Enter],
            mods: Mods {
                shift: true,
                ..Default::default()
            },
            time: 1.1,
            ..Default::default()
        };
        let (_, out) = draw_frame(&mut field, &sv, PANE, &shift_enter, true);
        assert!(out.iter().any(|i| matches!(i, Intent::SearchStep(1))));
    }

    #[test]
    fn toggles_flip_and_emit_search() {
        let mut field = SearchField::default();
        let sv = SearchView::default();
        let (rec, _) = draw_frame(
            &mut field,
            &sv,
            PANE,
            &Input {
                time: 1.0,
                ..Default::default()
            },
            true,
        );
        let (rx, ry) = btn_center(&rec, ".*");
        let (cx, cy) = btn_center(&rec, "Aa");

        let (_, out) = draw_frame(&mut field, &sv, PANE, &click_at(rx, ry, 1.1), true);
        assert!(out.iter().any(|i| matches!(
            i,
            Intent::Search { query, regex: true, case: false } if query.is_empty()
        )));

        let (_, out) = draw_frame(&mut field, &sv, PANE, &click_at(cx, cy, 1.2), true);
        assert!(out.iter().any(|i| matches!(
            i,
            Intent::Search { query, regex: true, case: true } if query.is_empty()
        )));

        // Flip regex back off.
        let (_, out) = draw_frame(&mut field, &sv, PANE, &click_at(rx, ry, 1.3), true);
        assert!(out.iter().any(|i| matches!(
            i,
            Intent::Search { query, regex: false, case: true } if query.is_empty()
        )));
    }

    #[test]
    fn prev_and_next_buttons_emit_search_step() {
        let mut field = SearchField::default();
        let sv = SearchView::default();
        let (rec, _) = draw_frame(
            &mut field,
            &sv,
            PANE,
            &Input {
                time: 1.0,
                ..Default::default()
            },
            true,
        );
        let (px, py) = btn_center(&rec, "↑");
        let (nx, ny) = btn_center(&rec, "↓");

        let (_, out) = draw_frame(&mut field, &sv, PANE, &click_at(px, py, 1.1), true);
        assert!(out.iter().any(|i| matches!(i, Intent::SearchStep(-1))));

        let (_, out) = draw_frame(&mut field, &sv, PANE, &click_at(nx, ny, 1.2), true);
        assert!(out.iter().any(|i| matches!(i, Intent::SearchStep(1))));
    }

    #[test]
    fn status_and_count_texts() {
        let mut field = SearchField::default();

        // Count text "3/41"
        let sv = SearchView {
            total: 41,
            current: 3,
            ..Default::default()
        };
        let (rec, _) = draw_frame(
            &mut field,
            &sv,
            PANE,
            &Input {
                time: 1.0,
                ..Default::default()
            },
            true,
        );
        assert!(rec.has_text("3/41"));

        // "No results" when query is non-empty, total == 0, not busy.
        let type_q = Input {
            text: "abc".into(),
            time: 1.1,
            ..Default::default()
        };
        let sv_empty = SearchView::default();
        let (rec, _) = draw_frame(&mut field, &sv_empty, PANE, &type_q, true);
        assert!(rec.has_text("No results"));

        // "…" when busy.
        let sv_busy = SearchView {
            busy: true,
            ..Default::default()
        };
        let (rec, _) = draw_frame(
            &mut field,
            &sv_busy,
            PANE,
            &Input {
                time: 1.2,
                ..Default::default()
            },
            true,
        );
        assert!(rec.has_text("…"));

        // "Invalid regex" in the colour of a failure.
        let t = Resolved::default();
        let sv_err = SearchView {
            error: Some("unclosed group".into()),
            ..Default::default()
        };
        let (rec, _) = draw_frame(
            &mut field,
            &sv_err,
            PANE,
            &Input {
                time: 1.3,
                ..Default::default()
            },
            true,
        );
        assert!(rec.ops.iter().any(|o| matches!(
            o,
            Op::Text(_, _, s, FONT_XS, _, c) if s == "Invalid regex" && *c == t.ink(StatusState::Failed)
        )));
    }

    #[test]
    fn escape_and_close_button_emit_search_close() {
        let mut field = SearchField::default();
        let sv = SearchView::default();
        let esc = Input {
            keys: vec![Key::Escape],
            time: 1.0,
            ..Default::default()
        };
        let (rec, out) = draw_frame(&mut field, &sv, PANE, &esc, true);
        assert!(out.iter().any(|i| matches!(i, Intent::SearchClose)));

        let close_icon = rec
            .ops
            .iter()
            .find_map(|o| match o {
                Op::Icon(r, Icon::Close, _) => Some(*r),
                _ => None,
            })
            .expect("close icon drawn");
        let (_, out) = draw_frame(
            &mut field,
            &sv,
            PANE,
            &click_at(close_icon.x + 2.0, close_icon.y + 2.0, 1.1),
            true,
        );
        assert!(out.iter().any(|i| matches!(i, Intent::SearchClose)));
    }

    #[test]
    fn click_outside_unfocuses_and_ignores_keys_until_refocused() {
        let mut field = SearchField::default();
        let sv = SearchView::default();
        let t = Resolved::default();

        draw_frame(
            &mut field,
            &sv,
            PANE,
            &Input {
                time: 1.0,
                ..Default::default()
            },
            true,
        );
        assert!(field.focused());

        // Click outside the field (inside the pane).
        let (rec, _) = draw_frame(&mut field, &sv, PANE, &click_at(150.0, 200.0, 1.1), true);
        assert!(!field.focused());
        assert!(matches!(rec.ops[2], Op::Border(_, RADIUS, 1.0, c) if c == t.hairline));

        // Typing and Enter are ignored while unfocused.
        let typing = Input {
            text: "ignored".into(),
            keys: vec![Key::Enter],
            time: 1.2,
            ..Default::default()
        };
        let (_, out) = draw_frame(&mut field, &sv, PANE, &typing, true);
        assert!(out.is_empty());

        // Clicking inside refocuses.
        let r = field_rect(PANE);
        draw_frame(
            &mut field,
            &sv,
            PANE,
            &click_at(r.x + 10.0, r.y + 10.0, 1.3),
            true,
        );
        assert!(field.focused());

        // Typing while focused.
        draw_frame(
            &mut field,
            &sv,
            PANE,
            &Input {
                text: "old".into(),
                time: 1.35,
                ..Default::default()
            },
            true,
        );
        // Click outside unfocuses.
        draw_frame(&mut field, &sv, PANE, &click_at(150.0, 200.0, 1.4), true);
        assert!(!field.focused());

        // When cx.keys is false, keys are ignored even while focused.
        let r = field_rect(PANE);
        draw_frame(
            &mut field,
            &sv,
            PANE,
            &click_at(r.x + 10.0, r.y + 10.0, 1.45),
            true,
        );
        assert!(field.focused());
        let (_, out) = draw_frame(
            &mut field,
            &sv,
            PANE,
            &Input {
                text: "no".into(),
                keys: vec![Key::Enter],
                time: 1.5,
                ..Default::default()
            },
            false,
        );
        assert!(out.is_empty());

        // Reopening refocuses, selects all, and re-inits regex/case.
        draw_frame(&mut field, &sv, PANE, &click_at(150.0, 200.0, 1.6), true);
        assert!(!field.focused());
        field.seen = false; // what `opened = true` from the chrome does
        let sv_reopen = SearchView {
            regex: true,
            case: true,
            ..Default::default()
        };
        let (_, out) = draw_frame(
            &mut field,
            &sv_reopen,
            PANE,
            &Input {
                text: "fresh".into(),
                time: 2.5,
                ..Default::default()
            },
            true,
        );
        assert!(field.focused());
        assert!(out.iter().any(|i| matches!(
            i,
            Intent::Search { query, regex: true, case: true } if query == "fresh"
        )));
    }

    #[test]
    fn toggle_colors_reflect_state_and_hover() {
        let mut field = SearchField::default();
        let t = Resolved::default();
        let sv = SearchView {
            regex: true,
            case: false,
            ..Default::default()
        };
        let (rec, _) = draw_frame(
            &mut field,
            &sv,
            PANE,
            &Input {
                time: 1.0,
                ..Default::default()
            },
            true,
        );
        // Active regex toggle uses t.text; inactive case toggle uses t.text_faint.
        assert!(rec.ops.iter().any(|o| matches!(
            o,
            Op::Text(_, _, s, FONT_XS, _, c) if s == ".*" && *c == t.text
        )));
        assert!(rec.ops.iter().any(|o| matches!(
            o,
            Op::Text(_, _, s, FONT_XS, _, c) if s == "Aa" && *c == t.text_faint
        )));
        assert!(rec.ops.iter().any(|o| matches!(
            o,
            Op::Rect(r, RADIUS_SM, c) if r.w == BTN && r.h == BTN && *c == t.selected
        )));

        // Hovering inactive case toggle paints t.hover.
        let (cx, cy) = btn_center(&rec, "Aa");
        let (rec, _) = draw_frame(
            &mut field,
            &sv,
            PANE,
            &Input {
                mouse: (cx, cy),
                time: 1.1,
                ..Default::default()
            },
            true,
        );
        assert!(rec.ops.iter().any(|o| matches!(
            o,
            Op::Rect(r, RADIUS_SM, c) if r.w == BTN && r.h == BTN && r.contains((cx, cy)) && *c == t.hover
        )));
    }
}
