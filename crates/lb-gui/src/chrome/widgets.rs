//! Immediate-mode widgets on `Painter` + `Input`. Persistent bits (text, caret, list selection)
//! live in small structs owned by the chrome; drawing functions take them by `&mut`.

use super::style::*;
use super::text::Measurer;
use crate::theme::{Resolved, luminance, mix, with_alpha};
use crate::ui::{Icon, Input, Key, Painter, Rect, Rgba, Weight};

// ---------------------------------------------------------------------------------------------
// Text input

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edit {
    None,
    Changed,
    Submit,
    Cancel,
}

/// Width of the caret in a text field.
const CARET_W: f32 = 1.5;

/// Single-line text field state. `caret` and `anchor` are byte offsets on char boundaries;
/// the selection is the range between them.
#[derive(Clone, Debug, Default)]
pub struct TextInput {
    pub text: String,
    pub caret: usize,
    pub anchor: usize,
    scroll_x: f32,
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl TextInput {
    pub fn with_text(s: &str) -> Self {
        let mut t = TextInput::default();
        t.set(s);
        t
    }

    /// Replaces the text and selects all of it (rename fields start this way).
    pub fn set(&mut self, s: &str) {
        self.text.clear();
        self.text.push_str(s);
        self.anchor = 0;
        self.caret = self.text.len();
        self.scroll_x = 0.0;
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.caret = 0;
        self.anchor = 0;
        self.scroll_x = 0.0;
    }

    /// Caret to the start, nothing selected (a field at rest shows the start of its text).
    pub fn move_home(&mut self) {
        self.caret = 0;
        self.anchor = 0;
        self.scroll_x = 0.0;
    }

    pub fn selection(&self) -> (usize, usize) {
        (self.caret.min(self.anchor), self.caret.max(self.anchor))
    }

    pub fn has_selection(&self) -> bool {
        self.caret != self.anchor
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.caret = self.text.len();
    }

    fn prev_boundary(&self, i: usize) -> usize {
        self.text[..i]
            .char_indices()
            .next_back()
            .map_or(0, |(b, _)| b)
    }

    fn next_boundary(&self, i: usize) -> usize {
        self.text[i..]
            .chars()
            .next()
            .map_or(self.text.len(), |c| i + c.len_utf8())
    }

    fn word_left(&self, i: usize) -> usize {
        let mut pos = i;
        let mut it = self.text[..i].char_indices().rev().peekable();
        while let Some(&(b, c)) = it.peek() {
            if is_word(c) {
                break;
            }
            pos = b;
            it.next();
        }
        while let Some(&(b, c)) = it.peek() {
            if !is_word(c) {
                break;
            }
            pos = b;
            it.next();
        }
        pos
    }

    fn word_right(&self, i: usize) -> usize {
        let mut pos = i;
        let mut it = self.text[i..].char_indices().peekable();
        while let Some(&(b, c)) = it.peek() {
            if is_word(c) {
                break;
            }
            pos = i + b + c.len_utf8();
            it.next();
        }
        while let Some(&(b, c)) = it.peek() {
            if !is_word(c) {
                break;
            }
            pos = i + b + c.len_utf8();
            it.next();
        }
        pos
    }

    fn delete_selection(&mut self) -> bool {
        if !self.has_selection() {
            return false;
        }
        let (a, b) = self.selection();
        self.delete_range(a, b)
    }

    fn delete_range(&mut self, a: usize, b: usize) -> bool {
        if a == b {
            return false;
        }
        self.text.replace_range(a..b, "");
        self.caret = a;
        self.anchor = a;
        true
    }

    /// Inserts at the caret, replacing the selection. Single line: newlines and other control
    /// characters are dropped, tabs become spaces.
    pub fn insert(&mut self, s: &str) -> bool {
        let mut any = self.delete_selection();
        for c in s.chars() {
            let c = if c == '\t' { ' ' } else { c };
            if c.is_control() {
                continue;
            }
            self.text.insert(self.caret, c);
            self.caret += c.len_utf8();
            any = true;
        }
        self.anchor = self.caret;
        any
    }

    fn move_to(&mut self, pos: usize, extend: bool) {
        self.caret = pos;
        if !extend {
            self.anchor = pos;
        }
    }

    /// Applies keys and typed text from `input`. Up/Down/PageUp/PageDown/Tab are left to the
    /// caller (lists).
    pub fn handle(&mut self, input: &Input) -> Edit {
        let mut out = Edit::None;
        let m = input.mods;
        let word = m.alt || m.ctrl;
        let line = m.cmd;
        for k in &input.keys {
            let changed = match k {
                Key::Enter => return Edit::Submit,
                Key::Escape => return Edit::Cancel,
                Key::Backspace => {
                    if self.delete_selection() {
                        true
                    } else if line {
                        self.delete_range(0, self.caret)
                    } else if word {
                        let w = self.word_left(self.caret);
                        self.delete_range(w, self.caret)
                    } else {
                        let p = self.prev_boundary(self.caret);
                        self.delete_range(p, self.caret)
                    }
                }
                Key::Delete => {
                    if self.delete_selection() {
                        true
                    } else if word {
                        let w = self.word_right(self.caret);
                        self.delete_range(self.caret, w)
                    } else {
                        let n = self.next_boundary(self.caret);
                        self.delete_range(self.caret, n)
                    }
                }
                Key::Left => {
                    let pos = if self.has_selection() && !m.shift && !line && !word {
                        self.selection().0
                    } else if line {
                        0
                    } else if word {
                        self.word_left(self.caret)
                    } else {
                        self.prev_boundary(self.caret)
                    };
                    self.move_to(pos, m.shift);
                    false
                }
                Key::Right => {
                    let pos = if self.has_selection() && !m.shift && !line && !word {
                        self.selection().1
                    } else if line {
                        self.text.len()
                    } else if word {
                        self.word_right(self.caret)
                    } else {
                        self.next_boundary(self.caret)
                    };
                    self.move_to(pos, m.shift);
                    false
                }
                Key::Home => {
                    self.move_to(0, m.shift);
                    false
                }
                Key::End => {
                    self.move_to(self.text.len(), m.shift);
                    false
                }
                Key::Char(c) if m.cmd || m.ctrl => match c.to_ascii_lowercase() {
                    'a' if m.cmd => {
                        self.select_all();
                        false
                    }
                    'a' => {
                        self.move_to(0, false);
                        false
                    }
                    'e' => {
                        self.move_to(self.text.len(), false);
                        false
                    }
                    'w' if m.ctrl => {
                        let w = self.word_left(self.caret);
                        self.delete_selection() || self.delete_range(w, self.caret)
                    }
                    'u' if m.ctrl => self.delete_selection() || self.delete_range(0, self.caret),
                    'k' if m.ctrl => self.delete_range(self.caret, self.text.len()),
                    _ => false,
                },
                _ => false,
            };
            if changed {
                out = Edit::Changed;
            }
        }
        if !input.text.is_empty() && self.insert(&input.text) {
            out = Edit::Changed;
        }
        out
    }

    /// Byte offset nearest to x (relative to the text origin). Only runs on clicks/drags.
    fn offset_at(&self, p: &mut dyn Painter, m: &mut Measurer, x: f32, size: f32) -> usize {
        let mut best = (0usize, f32::MAX);
        let ends = self
            .text
            .char_indices()
            .map(|(b, _)| b)
            .chain(std::iter::once(self.text.len()));
        for b in ends {
            let w = m.width(p, &self.text[..b], size, Weight::Regular);
            let d = (w - x).abs();
            if d < best.1 {
                best = (b, d);
            }
        }
        best.0
    }

    /// Draws the field inside `r` (no box; callers draw the container). Handles mouse
    /// placement of the caret and drag selection. Returns true if clicked.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        p: &mut dyn Painter,
        m: &mut Measurer,
        input: &Input,
        r: Rect,
        t: &Resolved,
        placeholder: &str,
        focused: bool,
        size: f32,
    ) -> bool {
        let lh = m.line_h(p, size, Weight::Regular);
        let ty = r.center_v(lh);
        let hovered = r.contains(input.mouse);
        let clicked = hovered && input.clicked;
        if hovered && (input.clicked || input.down) && !self.text.is_empty() {
            let x = input.mouse.0 - r.x + self.scroll_x;
            let off = self.offset_at(p, m, x, size);
            if input.double {
                self.select_all();
            } else if input.clicked {
                self.caret = off;
                self.anchor = off;
            } else {
                self.caret = off;
            }
        }

        let caret_x = m.width(p, &self.text[..self.caret], size, Weight::Regular);
        let pad = 2.0;
        if caret_x - self.scroll_x > r.w - pad {
            self.scroll_x = caret_x - r.w + pad;
        } else if caret_x < self.scroll_x {
            self.scroll_x = caret_x;
        }
        let ox = r.x - self.scroll_x;

        p.push_clip(r);
        let composing = focused && !input.preedit.is_empty();
        if self.text.is_empty() && !composing {
            // Clear of the caret.
            let x = r.x + CARET_W + 1.0;
            p.text(x, ty, placeholder, size, Weight::Regular, t.text_faint);
        } else if composing {
            // Draw text before the caret, the preedit (underlined), then the rest, so the
            // composition never overlaps committed text.
            let (head, tail) = self.text.split_at(self.caret);
            let mut x = ox;
            if !head.is_empty() {
                p.text(x, ty, head, size, Weight::Regular, t.text);
                x += caret_x;
            }
            let w = m.width(p, &input.preedit, size, Weight::Regular);
            p.text(x, ty, &input.preedit, size, Weight::Regular, t.text);
            p.rect(Rect::new(x, ty + lh - 1.0, w, 1.0), 0.0, t.text_muted);
            p.rect(Rect::new((x + w).round(), ty, CARET_W, lh), 0.0, t.accent);
            if !tail.is_empty() {
                p.text(x + w, ty, tail, size, Weight::Regular, t.text);
            }
        } else {
            if self.has_selection() && focused {
                let (a, b) = self.selection();
                let xa = m.width(p, &self.text[..a], size, Weight::Regular);
                let xb = m.width(p, &self.text[..b], size, Weight::Regular);
                p.rect(
                    Rect::new(ox + xa, ty, xb - xa, lh),
                    2.0,
                    with_alpha(t.accent, 0.28),
                );
            }
            p.text(ox, ty, &self.text, size, Weight::Regular, t.text);
        }
        if focused && !composing {
            p.rect(
                Rect::new((ox + caret_x).round(), ty, CARET_W, lh),
                0.0,
                t.accent,
            );
        }
        p.pop_clip();
        if focused {
            m.caret = Some(Rect::new((ox + caret_x).round(), ty, CARET_W, lh));
        }
        clicked
    }
}

// ---------------------------------------------------------------------------------------------
// List

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ListState {
    pub selected: usize,
    /// First visible row.
    pub top: usize,
    /// Accumulated fractional wheel scroll (rows).
    scroll_acc: f32,
}

impl ListState {
    pub fn reset(&mut self) {
        *self = ListState::default();
    }

    /// Arrow/page/tab/ctrl+n/p navigation. Returns true if Enter was pressed on a non-empty list.
    pub fn handle_keys(&mut self, input: &Input, len: usize, visible: usize) -> bool {
        if len == 0 {
            self.selected = 0;
            self.top = 0;
            return false;
        }
        let up = |s: usize| s.checked_sub(1).unwrap_or(len - 1);
        let down = |s: usize| (s + 1) % len;
        let mut enter = false;
        for k in &input.keys {
            match k {
                Key::Up => self.selected = up(self.selected),
                Key::Down => self.selected = down(self.selected),
                Key::Tab if input.mods.shift => self.selected = up(self.selected),
                Key::Tab => self.selected = down(self.selected),
                Key::PageUp => self.selected = self.selected.saturating_sub(visible.max(1)),
                Key::PageDown => self.selected = (self.selected + visible.max(1)).min(len - 1),
                Key::Char('p') if input.mods.ctrl => self.selected = up(self.selected),
                Key::Char('n') if input.mods.ctrl => self.selected = down(self.selected),
                Key::Enter => enter = true,
                _ => {}
            }
        }
        self.clamp(len, visible);
        enter
    }

    /// Mouse wheel scrolling (in rows; positive = down). Does not move the selection.
    pub fn scroll(&mut self, rows: f32, len: usize, visible: usize) {
        self.scroll_acc += rows;
        let whole = self.scroll_acc.trunc();
        self.scroll_acc -= whole;
        let max_top = len.saturating_sub(visible);
        self.top = (self.top as f32 + whole).clamp(0.0, max_top as f32) as usize;
    }

    /// Keeps `selected` in range and visible.
    pub fn clamp(&mut self, len: usize, visible: usize) {
        if len == 0 {
            self.selected = 0;
            self.top = 0;
            return;
        }
        self.selected = self.selected.min(len - 1);
        let visible = visible.max(1);
        if self.selected < self.top {
            self.top = self.selected;
        } else if self.selected >= self.top + visible {
            self.top = self.selected + 1 - visible;
        }
        self.top = self.top.min(len.saturating_sub(visible));
    }
}

// ---------------------------------------------------------------------------------------------
// Buttons, toggles, small things

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonKind {
    /// Accent fill. At most one per surface.
    Primary,
    /// Hairline outline.
    Secondary,
    /// Text only, hover tint.
    Ghost,
}

/// Interaction state of a rect this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hit {
    pub hover: bool,
    pub pressed: bool,
    pub clicked: bool,
}

pub fn hit(input: &Input, r: Rect) -> Hit {
    let hover = r.contains(input.mouse);
    Hit {
        hover,
        pressed: hover && input.down,
        clicked: hover && input.clicked,
    }
}

/// Hover / pressed background for a neutral control.
pub fn state_fill(t: &Resolved, h: Hit) -> Option<Rgba> {
    if h.pressed {
        Some(t.pressed)
    } else if h.hover {
        Some(t.hover)
    } else {
        None
    }
}

/// The accent under words, with the pointer on it or not. It moves away from the words, so that they
/// read in every state.
pub fn accent_fill(t: &Resolved, h: Hit) -> Rgba {
    let away = if luminance(t.accent_text) > 0.5 {
        Rgba([0.0, 0.0, 0.0, 1.0])
    } else {
        Rgba([1.0, 1.0, 1.0, 1.0])
    };
    let by = match (h.pressed, h.hover) {
        (true, _) => 0.2,
        (_, true) => 0.1,
        _ => 0.0,
    };
    mix(t.accent_fill, away, by)
}

pub fn button(
    p: &mut dyn Painter,
    m: &mut Measurer,
    input: &Input,
    r: Rect,
    label: &str,
    kind: ButtonKind,
    t: &Resolved,
) -> bool {
    let h = hit(input, r);
    match kind {
        ButtonKind::Primary => {
            p.rect(r, RADIUS_SM, accent_fill(t, h));
        }
        ButtonKind::Secondary => {
            p.rect(r, RADIUS_SM, t.surface2);
            if let Some(f) = state_fill(t, h) {
                p.rect(r, RADIUS_SM, f);
            }
            p.border(r, RADIUS_SM, HAIRLINE, t.hairline);
        }
        ButtonKind::Ghost => {
            if let Some(f) = state_fill(t, h) {
                p.rect(r, RADIUS_SM, f);
            }
        }
    }
    let color = match kind {
        ButtonKind::Primary => t.accent_text,
        _ => t.text,
    };
    let (w, lh) = m.measure(p, label, FONT, Weight::Medium);
    p.text(
        (r.x + (r.w - w) * 0.5).round(),
        r.center_v(lh),
        label,
        FONT,
        Weight::Medium,
        color,
    );
    h.clicked
}

/// Square icon button (close, plus, gear). Returns clicked.
pub fn icon_button(
    p: &mut dyn Painter,
    input: &Input,
    r: Rect,
    icon: Icon,
    color: Rgba,
    t: &Resolved,
) -> bool {
    icon_button_sized(p, input, r, icon, color, ICON, t)
}

/// `icon_button` with an explicit glyph size.
pub fn icon_button_sized(
    p: &mut dyn Painter,
    input: &Input,
    r: Rect,
    icon: Icon,
    color: Rgba,
    size: f32,
    t: &Resolved,
) -> bool {
    let h = hit(input, r);
    if let Some(f) = state_fill(t, h) {
        p.rect(r, RADIUS_SM, f);
    }
    let s = size;
    p.icon(
        Rect::new(
            (r.x + (r.w - s) * 0.5).round(),
            (r.y + (r.h - s) * 0.5).round(),
            s,
            s,
        ),
        icon,
        color,
    );
    h.clicked
}

/// Switch (e.g. 28x16). Returns true when clicked (the caller flips the value).
pub fn toggle(p: &mut dyn Painter, input: &Input, r: Rect, on: bool, t: &Resolved) -> bool {
    let h = hit(input, r);
    // On is the colour of the text, as in a ticked box: a red switch would look like a warning.
    let track = match (on, h.hover) {
        (true, false) => t.text,
        (true, true) => mix(t.text, t.surface, 0.15),
        (false, true) => t.pressed,
        (false, false) => t.selected,
    };
    p.rect(r, r.h * 0.5, track);
    if !on {
        p.border(r, r.h * 0.5, HAIRLINE, t.text_faint);
    }
    let k = r.h - 4.0;
    let kx = if on { r.x + r.w - k - 2.0 } else { r.x + 2.0 };
    p.rect(
        Rect::new(kx, r.y + 2.0, k, k),
        k * 0.5,
        if on { t.surface } else { t.text_muted },
    );
    h.clicked
}

/// Small rounded keycap hint like `⌘K`, right-aligned at `right`, centred on `cy`.
/// Returns its width.
pub fn key_hint(
    p: &mut dyn Painter,
    m: &mut Measurer,
    right: f32,
    cy: f32,
    label: &str,
    t: &Resolved,
) -> f32 {
    if label.is_empty() {
        return 0.0;
    }
    let (w, lh) = m.measure(p, label, FONT_XS, Weight::Medium);
    let bw = (w + 12.0).round();
    let bh = 20.0;
    let r = Rect::new((right - bw).round(), (cy - bh * 0.5).round(), bw, bh);
    p.rect(r, 5.0, t.selected);
    p.text(
        r.x + 6.0,
        r.center_v(lh),
        label,
        FONT_XS,
        Weight::Medium,
        t.text_muted,
    );
    bw
}

/// The width of such a hint.
pub fn key_hint_w(p: &mut dyn Painter, m: &mut Measurer, label: &str) -> f32 {
    if label.is_empty() {
        return 0.0;
    }
    (m.width(p, label, FONT_XS, Weight::Medium) + 12.0).round()
}

/// A status dot. `pulse` (0..1) modulates alpha for "working".
pub fn dot(p: &mut dyn Painter, cx: f32, cy: f32, d: f32, color: Rgba, pulse: Option<f32>) {
    let a = match pulse {
        Some(v) => color.0[3] * (0.35 + 0.65 * v.clamp(0.0, 1.0)),
        None => color.0[3],
    };
    p.rect(
        Rect::new((cx - d * 0.5).round(), (cy - d * 0.5).round(), d, d),
        d * 0.5,
        with_alpha(color, a),
    );
}

/// The keyboard focus ring: 2 px outside the control, so it reads on any fill.
pub fn focus_ring(p: &mut dyn Painter, r: Rect, radius: f32, t: &Resolved) {
    p.border(r.inset(-3.0, -3.0), radius + 3.0, FOCUS_W, t.focus_ring);
}

/// Fades the last 16 px of a scrolling area into the surface: there is more past this edge.
pub fn edge_fade(p: &mut dyn Painter, view: Rect, bottom: bool, color: Rgba) {
    fade(p, view, bottom, color, 8);
}

/// The same for a list that shows whole rows of two lines: only as far as the space below a row's
/// text, which stays readable.
pub fn row_fade(p: &mut dyn Painter, view: Rect, bottom: bool, color: Rgba) {
    fade(p, view, bottom, color, 3);
}

fn fade(p: &mut dyn Painter, view: Rect, bottom: bool, color: Rgba, steps: usize) {
    const STEP: f32 = 2.0;
    for i in 0..steps {
        let off = i as f32 * STEP;
        let y = if bottom {
            view.bottom() - off - STEP
        } else {
            view.y + off
        };
        let a = 1.0 - (i as f32 + 0.5) / steps as f32;
        p.rect(
            Rect::new(view.x, y, view.w, STEP),
            0.0,
            with_alpha(color, a),
        );
    }
}

/// Panel used by every overlay: shadow, surface fill, hairline. The only place shadows appear.
pub fn panel(p: &mut dyn Painter, r: Rect, t: &Resolved) {
    p.shadow(r, RADIUS_LG, SHADOW_BLUR, t.shadow);
    p.rect(r, RADIUS_LG, t.surface);
    p.border(r, RADIUS_LG, HAIRLINE, t.hairline);
}

/// Bordered input box with a text field inside. Returns clicked.
#[allow(clippy::too_many_arguments)]
pub fn input_box(
    p: &mut dyn Painter,
    m: &mut Measurer,
    input: &Input,
    r: Rect,
    field: &mut TextInput,
    t: &Resolved,
    placeholder: &str,
    focused: bool,
) -> bool {
    p.rect(r, RADIUS_SM, t.surface2);
    p.border(
        r,
        RADIUS_SM,
        if focused { FOCUS_W } else { HAIRLINE },
        if focused { t.focus_ring } else { t.hairline },
    );
    field.draw(
        p,
        m,
        input,
        r.inset(8.0, 0.0),
        t,
        placeholder,
        focused,
        FONT,
    )
}

#[cfg(test)]
#[path = "widgets_tests.rs"]
mod tests;
