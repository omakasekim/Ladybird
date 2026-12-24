//! "Explain last failure" (`ai.explain`): a small overlay with a local model's streamed answer
//! about the focused pane's last failed command (docs/SECURITY.md "Local AI").
//!
//! - Shown only when the LOCAL server's config has `ai.enabled = true` (the palette row is
//!   hidden otherwise; `state.config` only ever holds the local server's config).
//! - The answer is untrusted text: it arrives cleaned of control characters (lb_ai::clean) and
//!   is drawn as plain wrapped lines. The only markup read is code: `inline` spans and fenced
//!   blocks are set in the terminal font (rich.rs).
//! - "Copy suggested command" pastes one line into the focused pane and never runs it: no CR or
//!   LF, no control characters ([`paste_text`]).
//! - Esc closes the overlay and cancels the request.

use super::Ctx;
use super::rich::{self, Rich};
use super::style::*;
use super::text::Measurer;
use super::widgets::{self, ButtonKind};
use crate::i18n::{self, K};
use crate::model::{AiView, AppState, Intent, sanitize_command};
use crate::ui::{Key, Painter, Rect, Weight};

/// The action name (lb-config `BUILTIN_ACTIONS`, palette-only).
pub const ACTION: &str = "ai.explain";

const W: f32 = SETTINGS_W;
const WIN_MARGIN_X: f32 = 48.0;
const MIN_TOP: f32 = 64.0;
/// Below the panel in a window that is too low for the whole answer.
const LOW: f32 = 12.0;
const PAD: f32 = 20.0;
const GAP: f32 = 8.0;
const BOX_PAD: f32 = 12.0;
const MIN_LINES: usize = 3;
const MAX_LINES: usize = 16;
const BTN_H: f32 = 32.0;
const BTN_MIN_W: f32 = 88.0;
const BTN_TEXT_PAD: f32 = 16.0;
/// Tabs in the answer are drawn as this many spaces.
const TAB: &str = "    ";

/// Whether `ai.explain` is offered: the local config's `ai.enabled` is literally true.
pub fn enabled(st: &AppState) -> bool {
    st.config
        .as_ref()
        .is_some_and(|c| lb_ai::AiConfig::from_settings(&c.settings).enabled)
}

/// What "Copy suggested command" types: one line, no CR/LF, no control characters, no bidi
/// overrides, tabs as spaces (a tab would trigger shell completion). Never ends in a newline,
/// so pasting can never run it.
pub fn paste_text(cmd: &str) -> String {
    let s = sanitize_command(&lb_ai::clean(cmd));
    let s: String = s
        .chars()
        .map(|c| if c == '\t' { ' ' } else { c })
        .filter(|c| !c.is_control())
        .collect();
    s.trim().to_owned()
}

/// An error made one line (newlines and tabs to spaces, controls removed).
pub fn one_line(s: &str) -> String {
    let s = lb_ai::clean(s);
    let mut out = String::with_capacity(s.len());
    for w in s.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(w);
    }
    out
}

/// Persistent widget state of the overlay.
#[derive(Default)]
pub struct AiPanel {
    /// Px from the top of the wrapped answer.
    scroll: f32,
    /// Scrolled to the end: keep the newest line in view while the answer streams in. An answer
    /// starts at its top and stays there, so that nothing moves under the reader's eyes.
    follow: bool,
    generation: Option<u64>,
    /// (generation, text length, width bits) the wrap below was computed for.
    wrap_key: (u64, usize, u32),
    /// The answer with tabs expanded and code markers dropped.
    display: String,
    /// The code in `display`, and which of it is fenced blocks.
    code: rich::Code,
    fenced: Vec<bool>,
    /// Byte ranges of `display`, one per drawn line.
    lines: Vec<(usize, usize)>,
}

impl AiPanel {
    /// The wrapped lines (tests).
    #[cfg(test)]
    pub fn lines(&self) -> Vec<&str> {
        self.lines
            .iter()
            .map(|&(a, b)| &self.display[a..b])
            .collect()
    }

    fn rich(&self) -> Rich<'_> {
        Rich {
            text: &self.display,
            code: &self.code,
            size: FONT,
            weight: Weight::Regular,
        }
    }

    fn rewrap(&mut self, p: &mut dyn Painter, m: &mut Measurer, v: &AiView, max_w: f32) {
        let key = (v.generation, v.text.len(), max_w.to_bits());
        if key == self.wrap_key && !self.lines.is_empty() {
            return;
        }
        self.wrap_key = key;
        (self.display, self.code, self.fenced) = rich::split_code(&v.text.replace('\t', TAB));
        self.lines = self.rich().wrap(p, m, max_w);
    }

    pub fn draw(&mut self, cx: &mut Ctx, v: &AiView) {
        if self.generation != Some(v.generation) {
            self.generation = Some(v.generation);
            self.scroll = 0.0;
            self.follow = false;
            self.lines.clear();
        }
        if cx.escape() {
            cx.out.push(Intent::AiClose);
        }

        let w = W.min(cx.window.w - WIN_MARGIN_X).max(0.0);
        let inner_w = (w - PAD * 2.0).max(0.0);
        let text_w = (inner_w - BOX_PAD * 2.0).max(0.0);
        self.rewrap(cx.p, cx.m, v, text_w);

        let title_lh = cx.m.line_h(cx.p, FONT_LG, Weight::Medium);
        let sm_lh = cx.m.line_h(cx.p, FONT_SM, Weight::Regular);
        let lh = cx.m.line_h(cx.p, FONT, Weight::Regular).ceil();
        let title_h = ceil_grid(title_lh);
        let sm_h = ceil_grid(sm_lh);

        let waiting = v.text.is_empty() && v.busy;
        // Everything but the answer.
        let mut h = PAD + title_h + GAP + GAP * 2.0 + BTN_H + PAD;
        if v.command.is_some() {
            h += sm_h;
        }
        if v.error.is_some() {
            h += GAP + sm_h;
        }
        if v.suggested.is_some() {
            h += GAP + sm_h;
        }
        let n_lines = if waiting { 1 } else { self.lines.len() };
        // Low windows get fewer lines; the rest scrolls.
        let top = MIN_TOP.min(cx.window.h * 0.1);
        let room = cx.window.h - top - LOW - h - BOX_PAD * 2.0;
        let room = (room / lh).floor().max(1.0) as usize;
        let visible = n_lines.clamp(MIN_LINES, MAX_LINES).min(room);
        // Nothing was answered: only the error, not an empty box above it.
        let bare = v.error.is_some() && v.text.is_empty() && !v.busy;
        let box_h = if bare {
            -GAP
        } else {
            BOX_PAD * 2.0 + visible as f32 * lh
        };
        h += box_h;

        let x = cx.window.x + (cx.window.w - w) * 0.5;
        let y = cx.window.y + ((cx.window.h - h) / 3.0).max(top);
        let panel = Rect::new(x, y, w, h).snap();
        widgets::panel(cx.p, panel, cx.t);
        let inner = panel.inset(PAD, PAD);
        let mut cy = inner.y;

        // Title.
        let ty = cy + ((title_h - title_lh) * 0.5).round();
        cx.m.draw_fit(
            cx.p,
            inner.x,
            ty,
            i18n::t(K::ActAiExplain),
            FONT_LG,
            Weight::Medium,
            cx.t.text,
            inner.w,
        );
        cy += title_h;
        // The failed command, as the server reported it.
        if let Some(c) = &v.command {
            let line = format!("$ {}", one_line(c));
            let ty = cy + ((sm_h - sm_lh) * 0.5).round();
            cx.m.draw_fit(
                cx.p,
                inner.x,
                ty,
                &line,
                FONT_SM,
                Weight::Mono,
                cx.t.text_muted,
                inner.w,
            );
            cy += sm_h;
        }
        cy += GAP;

        // The answer: plain text, wrapped, scrollable.
        let body = Rect::new(inner.x, cy, inner.w, box_h.max(0.0));
        if !bare {
            cx.p.rect(body, RADIUS_SM, cx.t.surface2);
            cx.p.border(body, RADIUS_SM, HAIRLINE, cx.t.hairline);
        }
        let text_r = if bare {
            Rect::new(body.x, body.y, body.w, 0.0)
        } else {
            body.inset(BOX_PAD, BOX_PAD)
        };
        let content_h = self.lines.len() as f32 * lh;
        let max_scroll = (content_h - text_r.h).max(0.0);
        let mut delta = 0.0;
        if body.contains(cx.input.mouse) && cx.input.scroll != 0.0 {
            delta += wheel_px(cx.input.scroll);
        }
        if cx.keys {
            for k in &cx.input.keys {
                delta += match k {
                    Key::Up => -lh,
                    Key::Down => lh,
                    Key::PageUp => -(text_r.h - lh).max(lh),
                    Key::PageDown => (text_r.h - lh).max(lh),
                    Key::Home => -1e9,
                    Key::End => 1e9,
                    _ => 0.0,
                };
            }
        }
        if delta != 0.0 {
            self.scroll = (self.scroll + delta).clamp(0.0, max_scroll);
            self.follow = max_scroll > 0.0 && self.scroll >= max_scroll - 0.5;
        } else if self.follow {
            self.scroll = max_scroll;
        }
        self.scroll = self.scroll.clamp(0.0, max_scroll);
        // Up to the box: the line that goes on under the edge says that there is more.
        let seen = body.inset(BOX_PAD - 4.0, HAIRLINE);
        cx.p.push_clip(seen);
        if waiting {
            cx.p.text(
                text_r.x,
                text_r.y,
                i18n::t(K::AiThinking),
                FONT,
                Weight::Regular,
                cx.t.text_muted,
            );
        } else {
            let first = ((self.scroll - BOX_PAD) / lh).floor().max(0.0) as usize;
            for (i, &(a, b)) in self.lines.iter().enumerate().skip(first) {
                let ly = text_r.y - self.scroll + i as f32 * lh;
                if ly > seen.bottom() {
                    break;
                }
                if a < b {
                    let at = (text_r.x, ly.round());
                    let tint = Some((cx.t.hover, self.fenced.as_slice()));
                    self.rich().draw(cx.p, cx.m, at, (a, b), cx.t.text, tint);
                }
            }
        }
        cx.p.pop_clip();
        if self.scroll > 0.5 {
            widgets::edge_fade(cx.p, seen, false, cx.t.surface2);
        }
        if self.scroll < max_scroll - 0.5 {
            widgets::edge_fade(cx.p, seen, true, cx.t.surface2);
        }
        cy += box_h;

        if let Some(e) = &v.error {
            cy += GAP;
            let ty = cy + ((sm_h - sm_lh) * 0.5).round();
            cx.m.draw_fit(
                cx.p,
                inner.x,
                ty,
                &one_line(e),
                FONT_SM,
                Weight::Regular,
                cx.t.failed,
                inner.w,
            );
            cy += sm_h;
        }
        if let Some(s) = &v.suggested {
            cy += GAP;
            let ty = cy + ((sm_h - sm_lh) * 0.5).round();
            let line = format!("$ {}", paste_text(s));
            cx.m.draw_fit(
                cx.p,
                inner.x,
                ty,
                &line,
                FONT_SM,
                Weight::Mono,
                cx.t.text,
                inner.w,
            );
            cy += sm_h;
        }
        cy += GAP * 2.0;

        // Buttons, right-aligned: [Close] [Copy suggested command].
        let row = Rect::new(inner.x, cy, inner.w, BTN_H);
        let bw = |cx: &mut Ctx, label: &str| {
            ceil_grid(cx.m.width(cx.p, label, FONT, Weight::Medium) + BTN_TEXT_PAD * 2.0)
                .max(BTN_MIN_W)
        };
        let mut rest = row;
        if let Some(s) = &v.suggested {
            let label = i18n::t(K::AiCopyCommand);
            let (r, rr) = rest.take_right(bw(cx, label));
            rest = rr.take_right(GAP).1;
            if widgets::button(cx.p, cx.m, cx.input, r, label, ButtonKind::Primary, cx.t) {
                let text = paste_text(s);
                if !text.is_empty() {
                    cx.out.push(Intent::AiPasteCommand { text });
                }
            }
        }
        let label = i18n::t(K::AiClose);
        let (r, rr) = rest.take_right(bw(cx, label));
        rest = rr.take_right(GAP).1;
        let kind = if v.suggested.is_some() {
            ButtonKind::Secondary
        } else {
            ButtonKind::Primary
        };
        if widgets::button(cx.p, cx.m, cx.input, r, label, kind, cx.t) {
            cx.out.push(Intent::AiClose);
        }
        if v.suggested.is_some() {
            let xs_lh = cx.m.line_h(cx.p, FONT_XS, Weight::Regular);
            let hint = i18n::t(K::AiPasteHint);
            // Whole or not at all: half of it says the opposite.
            if cx.m.width(cx.p, hint, FONT_XS, Weight::Regular) <= rest.w {
                cx.p.text(
                    rest.x,
                    rest.center_v(xs_lh),
                    hint,
                    FONT_XS,
                    Weight::Regular,
                    cx.t.text_muted,
                );
            }
        }
    }
}

fn ceil_grid(v: f32) -> f32 {
    (v / GRID).ceil() * GRID
}

/// Word-wraps `text` to `max_w`: byte ranges, one per line. Newlines always break; leading
/// indentation is kept; a word wider than a line is split between characters. The spaces at a
/// wrap point stay out of the ranges. `width` measures a byte range (fonts may be mixed, see
/// rich.rs).
pub fn wrap_with(
    text: &str,
    max_w: f32,
    width: &mut dyn FnMut(usize, usize) -> f32,
) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut base = 0;
    for para in text.split('\n') {
        let bytes = para.as_bytes();
        let lead = para.len() - para.trim_start_matches(' ').len();
        let mut start = base;
        let mut end = base + lead;
        let mut w = if lead > 0 { width(base, end) } else { 0.0 };
        let mut has = false;
        let mut i = lead;
        while i < para.len() {
            let ws = i;
            while i < para.len() && bytes[i] != b' ' {
                i += para[i..].chars().next().map_or(1, char::len_utf8);
            }
            let we = i;
            while i < para.len() && bytes[i] == b' ' {
                i += 1;
            }
            let word = &para[ws..we];
            let ww = if ws < we {
                width(base + ws, base + we)
            } else {
                0.0
            };
            let mut gap = if base + ws > end {
                width(end, base + ws)
            } else {
                0.0
            };
            if has && w + gap + ww > max_w {
                out.push((start, end));
                start = base + ws;
                w = 0.0;
                gap = 0.0;
            }
            if w + gap + ww > max_w {
                // Too wide even on its own line: split between characters.
                let mut seg_w = w + gap;
                for (ci, c) in word.char_indices() {
                    let at = base + ws + ci;
                    let cw = width(at, at + c.len_utf8());
                    if seg_w + cw > max_w && at > start {
                        out.push((start, at));
                        start = at;
                        seg_w = 0.0;
                    }
                    seg_w += cw;
                }
                w = seg_w;
            } else {
                w += gap + ww;
            }
            end = base + we;
            has = true;
        }
        out.push((start, end.max(start)));
        base += para.len() + 1;
    }
    out
}

#[cfg(test)]
mod tests;
