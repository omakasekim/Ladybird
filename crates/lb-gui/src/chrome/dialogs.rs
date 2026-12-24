//! Small modal dialogs.

use super::Ctx;
use super::style::*;
use super::text::Measurer;
use super::widgets::{self, ButtonKind};
use crate::i18n::{self, K};
use crate::model::{Confirm, Intent, PasteConfirm};
use crate::ui::{Key, Painter, Rect, Weight};
use std::fmt::Write as _;

const DIALOG_MAX_W: f32 = 440.0;
const WIN_MARGIN_X: f32 = 48.0;
const MIN_TOP: f32 = 64.0;
const PAD: f32 = 24.0;
const TITLE_BODY_GAP: f32 = 8.0;
const BODY_PREVIEW_GAP: f32 = 16.0;
const PREVIEW_PAD: f32 = 12.0;
const PREVIEW_MAX_LINES: usize = 3;
const PREVIEW_BTN_GAP: f32 = 20.0;
const BTN_H: f32 = 32.0;
const BTN_W: f32 = 88.0;
const BTN_GAP: f32 = 8.0;

/// Formats a byte count using 1024-based units and one decimal place for KB/MB.
/// Appends to `out` without clearing it.
pub fn human_size(bytes: usize, out: &mut String) {
    const KIB: usize = 1024;
    const MIB: usize = 1024 * 1024;
    if bytes < KIB {
        i18n::fmt_into(out, K::Bytes, &[&bytes.to_string()]);
    } else if bytes < MIB {
        let _ = write!(out, "{:.1} KB", bytes as f64 / KIB as f64);
    } else {
        let _ = write!(out, "{:.1} MB", bytes as f64 / MIB as f64);
    }
}

fn ceil_grid(v: f32) -> f32 {
    (v / GRID).ceil() * GRID
}

/// Byte length of the longest char-boundary prefix of `s` fitting in `max_w`.
/// Always consumes at least one character when `s` is non-empty so wrapping terminates.
fn fit_prefix_bytes(
    p: &mut dyn Painter,
    m: &mut Measurer,
    s: &str,
    size: f32,
    weight: Weight,
    max_w: f32,
) -> usize {
    if s.is_empty() || m.width(p, s, size, weight) <= max_w {
        return s.len();
    }
    let n_chars = s.char_indices().count();
    let byte_at = |idx: usize| s.char_indices().nth(idx).map_or(s.len(), |(b, _)| b);
    let mut lo = 0usize;
    let mut hi = n_chars;
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let b = byte_at(mid);
        if m.width(p, &s[..b], size, weight) <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    byte_at(lo.max(1))
}

/// Splits `text` into up to `PREVIEW_MAX_LINES` slices wrapped to `max_w` at char boundaries.
/// The last line retains the remainder of the current segment so `draw_fit` can ellipsize it.
fn wrap_lines<'a>(
    p: &mut dyn Painter,
    m: &mut Measurer,
    text: &'a str,
    size: f32,
    weight: Weight,
    max_w: f32,
) -> ([&'a str; PREVIEW_MAX_LINES], usize) {
    let mut lines = [""; PREVIEW_MAX_LINES];
    if text.is_empty() || max_w <= 0.0 {
        return (lines, 0);
    }
    let mut count = 0usize;
    let mut pos = 0usize;
    while pos < text.len() && count < PREVIEW_MAX_LINES {
        let rem = &text[pos..];
        let nl = rem.find('\n');
        let seg_len = nl.unwrap_or(rem.len());
        let seg = &rem[..seg_len];

        if count + 1 == PREVIEW_MAX_LINES {
            lines[count] = seg;
            count += 1;
            break;
        }

        let take = fit_prefix_bytes(p, m, seg, size, weight, max_w);
        lines[count] = &seg[..take];
        count += 1;

        if take < seg.len() {
            pos += take;
        } else if nl.is_some() {
            pos += seg_len + 1;
        } else {
            pos = text.len();
        }
    }
    (lines, count)
}

/// The two buttons of a dialog: which one has the keyboard. Tab and the arrows move, Enter and
/// Space press it, Esc cancels.
#[derive(Clone, Copy, Debug, Default)]
pub struct Buttons {
    /// The keyboard is on the button that goes ahead.
    pub yes: bool,
    /// Moved with the keyboard: show where it is.
    ring: bool,
}

impl Buttons {
    /// Starting on Cancel is shown: the other button is the coloured one.
    pub fn new(yes: bool) -> Buttons {
        Buttons { yes, ring: !yes }
    }

    fn keys(&mut self, cx: &Ctx) -> Option<bool> {
        if !cx.keys {
            return None;
        }
        for k in &cx.input.keys {
            match k {
                Key::Escape => return Some(false),
                Key::Enter => return Some(self.yes),
                Key::Tab => self.yes = !self.yes,
                Key::Left => self.yes = false,
                Key::Right => self.yes = true,
                _ => continue,
            }
            self.ring = true;
        }
        (cx.input.text == " ").then_some(self.yes)
    }

    /// Cancel, then the button that goes ahead, at the right end of `row`.
    fn draw(&self, cx: &mut Ctx, row: Rect, yes: &str) -> Option<bool> {
        let t = cx.t;
        let mut width = |s: &str| {
            let w = cx.m.width(cx.p, s, FONT, Weight::Medium);
            (w + 28.0).round().max(BTN_W)
        };
        let (yw, nw) = (width(yes), width(i18n::t(K::Cancel)));
        let (yes_r, rest) = row.take_right(yw);
        let (_, rest) = rest.take_right(BTN_GAP);
        let (no_r, _) = rest.take_right(nw);
        let mut out = None;
        for (r, label, kind, on) in [
            (no_r, i18n::t(K::Cancel), ButtonKind::Secondary, false),
            (yes_r, yes, ButtonKind::Primary, true),
        ] {
            if widgets::button(cx.p, cx.m, cx.input, r, label, kind, t) {
                out = Some(on);
            }
            if self.ring && self.yes == on {
                widgets::focus_ring(cx.p, r, RADIUS_SM, t);
            }
        }
        out
    }
}

/// A yes/no question (`AppState::confirm`).
pub fn confirm(cx: &mut Ctx, c: &Confirm, b: &mut Buttons) {
    let mut answer = b.keys(cx);
    let w = DIALOG_MAX_W.min(cx.window.w - WIN_MARGIN_X).max(0.0);
    let inner_w = (w - PAD * 2.0).max(0.0);
    let title =
        cx.m.wrap(cx.p, &c.title, FONT_LG, Weight::Medium, inner_w, 2);
    let body = cx.m.wrap(cx.p, &c.body, FONT, Weight::Regular, inner_w, 4);
    let h = PAD
        + title.len() as f32 * 20.0
        + TITLE_BODY_GAP
        + body.len() as f32 * 20.0
        + PREVIEW_BTN_GAP
        + BTN_H
        + PAD;
    let x = cx.window.x + (cx.window.w - w) * 0.5;
    let top = MIN_TOP.min((cx.window.h - h).max(0.0) * 0.5);
    let y = cx.window.y + ((cx.window.h - h) / 3.0).max(top);
    let panel = Rect::new(x, y, w, h).snap();
    widgets::panel(cx.p, panel, cx.t);
    let inner = panel.inset(PAD, PAD);
    let mut y = inner.y;
    for (a, e) in title {
        let s = &c.title[a..e];
        cx.m.draw_fit(
            cx.p,
            inner.x,
            y,
            s,
            FONT_LG,
            Weight::Medium,
            cx.t.text,
            inner_w,
        );
        y += 20.0;
    }
    y += TITLE_BODY_GAP;
    for (a, e) in body {
        let s = &c.body[a..e];
        cx.m.draw_fit(
            cx.p,
            inner.x,
            y,
            s,
            FONT,
            Weight::Regular,
            cx.t.text_muted,
            inner_w,
        );
        y += 20.0;
    }
    let row = Rect::new(inner.x, inner.bottom() - BTN_H, inner.w, BTN_H);
    let clicked = b.draw(cx, row, &c.yes);
    if answer.is_none() {
        answer = clicked;
    }
    if answer.is_none() && cx.input.clicked && !panel.contains(cx.input.mouse) {
        answer = Some(false);
    }
    if let Some(yes) = answer {
        cx.out.push(Intent::Confirm(yes));
    }
}

/// Centred confirmation modal for large pastes.
/// Caller draws the scrim and routes full input/keys to `cx`.
pub fn paste_confirm(cx: &mut Ctx, pc: &PasteConfirm, b: &mut Buttons) {
    let mut decision = b.keys(cx);

    let w = DIALOG_MAX_W.min(cx.window.w - WIN_MARGIN_X).max(0.0);
    let inner_w = (w - PAD * 2.0).max(0.0);
    let preview_text_w = (inner_w - PREVIEW_PAD * 2.0).max(0.0);

    let title_lh = cx.m.line_h(cx.p, FONT_LG, Weight::Medium);
    let body_lh = cx.m.line_h(cx.p, FONT_SM, Weight::Regular);
    let title_h = ceil_grid(title_lh);
    let body_h = ceil_grid(body_lh);
    let preview_line_h = ceil_grid(body_lh);

    let (lines, line_count) = wrap_lines(
        cx.p,
        cx.m,
        &pc.preview,
        FONT_SM,
        Weight::Mono,
        preview_text_w,
    );
    let preview_h = PREVIEW_PAD * 2.0 + (line_count.max(1) as f32) * preview_line_h;

    let h = PAD
        + title_h
        + TITLE_BODY_GAP
        + body_h
        + BODY_PREVIEW_GAP
        + preview_h
        + PREVIEW_BTN_GAP
        + BTN_H
        + PAD;
    let x = cx.window.x + (cx.window.w - w) * 0.5;
    let y = cx.window.y + ((cx.window.h - h) / 3.0).max(MIN_TOP);
    let panel_rect = Rect::new(x, y, w, h).snap();

    widgets::panel(cx.p, panel_rect, cx.t);

    let inner = panel_rect.inset(PAD, PAD);
    let mut cy = inner.y;

    // Title: "Paste 12.4 MB?"
    let mut size = String::with_capacity(16);
    human_size(pc.bytes, &mut size);
    let mut title = String::with_capacity(32);
    i18n::fmt_into(&mut title, K::PasteTitle, &[&size]);
    let title_y = cy + ((title_h - title_lh) * 0.5).round();
    cx.m.draw_fit(
        cx.p,
        inner.x,
        title_y,
        &title,
        FONT_LG,
        Weight::Medium,
        cx.t.text,
        inner.w,
    );
    cy += title_h + TITLE_BODY_GAP;

    // Body line.
    let body_y = cy + ((body_h - body_lh) * 0.5).round();
    cx.m.draw_fit(
        cx.p,
        inner.x,
        body_y,
        i18n::t(K::PasteBody),
        FONT_SM,
        Weight::Regular,
        cx.t.text_muted,
        inner.w,
    );
    cy += body_h + BODY_PREVIEW_GAP;

    // Preview box.
    let preview_rect = Rect::new(inner.x, cy, inner.w, preview_h);
    cx.p.rect(preview_rect, RADIUS_SM, cx.t.surface2);
    cx.p.border(preview_rect, RADIUS_SM, HAIRLINE, cx.t.hairline);

    let preview_inner = preview_rect.inset(PREVIEW_PAD, PREVIEW_PAD);
    cx.p.push_clip(preview_inner);
    let mut ly = preview_inner.y;
    for (i, line) in lines[..line_count].iter().enumerate() {
        let ty = ly + ((preview_line_h - body_lh) * 0.5).round();
        if i + 1 == PREVIEW_MAX_LINES {
            cx.m.draw_fit(
                cx.p,
                preview_inner.x,
                ty,
                line,
                FONT_SM,
                Weight::Mono,
                cx.t.text_muted,
                preview_inner.w,
            );
        } else {
            cx.p.text(
                preview_inner.x,
                ty,
                line,
                FONT_SM,
                Weight::Mono,
                cx.t.text_muted,
            );
        }
        ly += preview_line_h;
    }
    cx.p.pop_clip();
    cy += preview_h + PREVIEW_BTN_GAP;

    // Right-aligned button row: "Cancel" then "Paste".
    let row = Rect::new(inner.x, cy, inner.w, BTN_H);
    let clicked = b.draw(cx, row, i18n::t(K::Paste));
    if decision.is_none() {
        decision = clicked;
    }
    if decision.is_none() && cx.input.clicked && !panel_rect.contains(cx.input.mouse) {
        decision = Some(false);
    }

    if let Some(accepted) = decision {
        cx.out.push(Intent::PasteConfirm(accepted));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chrome::testing::{Op, Recorder, fixture};
    use crate::theme::Resolved;
    use crate::ui::Input;

    fn run(pc: &PasteConfirm, input: &Input, keys: bool) -> (Recorder, Vec<Intent>) {
        let t = Resolved::default();
        let mut m = Measurer::default();
        let mut out = Vec::new();
        let st = fixture();
        let mut rec = Recorder::default();
        {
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
            paste_confirm(&mut cx, pc, &mut Buttons::new(true));
        }
        (rec, out)
    }

    fn sample_pc() -> PasteConfirm {
        PasteConfirm {
            bytes: 13_000_000,
            preview: "hello world".into(),
        }
    }

    fn fmt(bytes: usize) -> String {
        let mut s = String::new();
        human_size(bytes, &mut s);
        s
    }

    #[test]
    fn human_size_formats_expected_units() {
        assert_eq!(fmt(0), "0 bytes");
        assert_eq!(fmt(1023), "1023 bytes");
        assert_eq!(fmt(1536), "1.5 KB");
        assert_eq!(fmt(13_000_000), "12.4 MB");

        // Appends rather than clearing.
        let mut title = String::from("Paste ");
        human_size(13_000_000, &mut title);
        title.push('?');
        assert_eq!(title, "Paste 12.4 MB?");
    }

    #[test]
    fn draws_title_shadow_and_balanced_clips() {
        let pc = sample_pc();
        let (rec, out) = run(&pc, &Input::default(), true);
        assert!(out.is_empty());
        assert!(rec.has_text("Paste 12.4 MB?"), "texts: {:?}", rec.texts());
        assert!(rec.has_text(i18n::t(K::PasteBody)));
        assert!(rec.has_text("Cancel"));
        assert!(rec.has_text("Paste"));
        assert_eq!(rec.count_shadows(), 1);
        assert_eq!(rec.clip_depth, 0);
    }

    #[test]
    fn preview_wraps_to_at_most_three_lines_and_ellipsizes() {
        let pc = PasteConfirm {
            bytes: 2048,
            preview: "x".repeat(400),
        };
        let (rec, _) = run(&pc, &Input::default(), true);
        let preview_lines: Vec<&str> = rec
            .texts()
            .into_iter()
            .filter(|s| s.starts_with('x'))
            .collect();
        assert_eq!(preview_lines.len(), 3, "lines: {preview_lines:?}");
        assert!(
            preview_lines[2].ends_with('…'),
            "last line not ellipsized: {:?}",
            preview_lines[2]
        );
        assert_eq!(rec.count_shadows(), 1);
        assert_eq!(rec.clip_depth, 0);
    }

    #[test]
    fn preview_multibyte_utf8_wraps_safely() {
        let pc = PasteConfirm {
            bytes: 5000,
            preview: "가나다라마바사아자차카타파하".repeat(15),
        };
        let (rec, _) = run(&pc, &Input::default(), true);
        let preview_lines: Vec<&str> = rec
            .texts()
            .into_iter()
            .filter(|s| s.starts_with('가') || s.contains('나'))
            .collect();
        assert!(preview_lines.len() <= 3, "lines: {preview_lines:?}");
        assert!(!preview_lines.is_empty());
        assert!(preview_lines.last().unwrap().ends_with('…'));
        assert_eq!(rec.clip_depth, 0);
    }

    #[test]
    fn enter_and_escape_emit_decisions() {
        let pc = sample_pc();

        let enter = Input {
            keys: vec![Key::Enter],
            ..Default::default()
        };
        let (rec, out) = run(&pc, &enter, true);
        assert!(
            matches!(out.as_slice(), [Intent::PasteConfirm(true)]),
            "{out:?}"
        );
        assert_eq!(rec.count_shadows(), 1);
        assert_eq!(rec.clip_depth, 0);

        let esc = Input {
            keys: vec![Key::Escape],
            ..Default::default()
        };
        let (rec, out) = run(&pc, &esc, true);
        assert!(
            matches!(out.as_slice(), [Intent::PasteConfirm(false)]),
            "{out:?}"
        );
        assert_eq!(rec.count_shadows(), 1);
        assert_eq!(rec.clip_depth, 0);

        // Ignored when keys == false.
        let (_, out) = run(&pc, &enter, false);
        assert!(out.is_empty());
        let (_, out) = run(&pc, &esc, false);
        assert!(out.is_empty());
    }

    #[test]
    fn paste_and_cancel_clicks_emit_decisions() {
        let pc = sample_pc();
        let (base, _) = run(&pc, &Input::default(), true);
        let paste_pos = base.text_pos("Paste").unwrap();
        let cancel_pos = base.text_pos("Cancel").unwrap();

        let click_paste = Input {
            mouse: (paste_pos.0 + 4.0, paste_pos.1 + 4.0),
            clicked: true,
            down: true,
            ..Default::default()
        };
        let (rec, out) = run(&pc, &click_paste, true);
        assert!(
            matches!(out.as_slice(), [Intent::PasteConfirm(true)]),
            "{out:?}"
        );
        assert_eq!(rec.clip_depth, 0);

        let click_cancel = Input {
            mouse: (cancel_pos.0 + 4.0, cancel_pos.1 + 4.0),
            clicked: true,
            down: true,
            ..Default::default()
        };
        let (rec, out) = run(&pc, &click_cancel, true);
        assert!(
            matches!(out.as_slice(), [Intent::PasteConfirm(false)]),
            "{out:?}"
        );
        assert_eq!(rec.clip_depth, 0);
    }

    #[test]
    fn outside_press_cancels_and_inside_non_button_press_does_nothing() {
        let pc = sample_pc();
        let (base, _) = run(&pc, &Input::default(), true);
        let panel = base
            .ops
            .iter()
            .find_map(|op| match op {
                Op::Shadow(r, ..) => Some(*r),
                _ => None,
            })
            .unwrap();

        let outside = Input {
            mouse: (panel.x - 10.0, panel.y - 10.0),
            clicked: true,
            down: true,
            ..Default::default()
        };
        let (rec, out) = run(&pc, &outside, true);
        assert!(
            matches!(out.as_slice(), [Intent::PasteConfirm(false)]),
            "{out:?}"
        );
        assert_eq!(rec.count_shadows(), 1);
        assert_eq!(rec.clip_depth, 0);

        let inside = Input {
            mouse: (panel.x + 24.0, panel.y + 24.0),
            clicked: true,
            down: true,
            ..Default::default()
        };
        let (rec, out) = run(&pc, &inside, true);
        assert!(out.is_empty(), "{out:?}");
        assert_eq!(rec.count_shadows(), 1);
        assert_eq!(rec.clip_depth, 0);
    }

    #[test]
    fn a_question_starts_on_the_safe_button_and_moves_with_tab() {
        let c = Confirm {
            title: "Close server?".into(),
            body: "It is still working.".into(),
            yes: "Close".into(),
            danger: true,
        };
        let t = Resolved::default();
        let mut m = Measurer::default();
        let st = fixture();
        let mut b = Buttons::new(!c.danger);
        let mut frame = |input: &Input| {
            let mut rec = Recorder::default();
            let mut out = Vec::new();
            let mut cx = Ctx {
                p: &mut rec,
                m: &mut m,
                input,
                state: &st,
                t: &t,
                out: &mut out,
                keys: true,
                window: Rect::new(0., 0., 440., 300.),
                redraw_in: None,
                tip: None,
            };
            confirm(&mut cx, &c, &mut b);
            (rec, out)
        };
        let key = |k: Key| Input {
            keys: vec![k],
            ..Default::default()
        };
        let (rec, out) = frame(&Input::default());
        assert!(rec.has_text("Close server?") && rec.has_text("Close") && out.is_empty());
        let (_, out) = frame(&key(Key::Enter));
        assert_eq!(out, [Intent::Confirm(false)], "Enter alone loses nothing");
        frame(&key(Key::Tab));
        let (_, out) = frame(&key(Key::Enter));
        assert_eq!(out, [Intent::Confirm(true)]);
        frame(&key(Key::Left));
        let (_, out) = frame(&Input {
            text: " ".into(),
            ..Default::default()
        });
        assert_eq!(out, [Intent::Confirm(false)]);
        let (_, out) = frame(&key(Key::Escape));
        assert_eq!(out, [Intent::Confirm(false)]);
    }

    #[test]
    fn emits_at_most_one_intent_per_frame() {
        let pc = sample_pc();
        let (base, _) = run(&pc, &Input::default(), true);
        let cancel_pos = base.text_pos("Cancel").unwrap();
        let both = Input {
            mouse: (cancel_pos.0 + 4.0, cancel_pos.1 + 4.0),
            clicked: true,
            down: true,
            keys: vec![Key::Enter, Key::Escape],
            ..Default::default()
        };
        let (_, out) = run(&pc, &both, true);
        assert_eq!(out.len(), 1, "{out:?}");
    }
}
