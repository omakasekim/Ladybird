//! Hint-mode label style. The core positions labels (one per link or path on screen) and
//! calls `draw_hint` for each.

use crate::theme::Resolved;
use crate::ui::{Painter, Rect, Weight};

pub const HINT_SIZE: f32 = 11.0;

/// Draws a small accent pill with `label` (1–2 letters) whose top-left is at (x, y).
/// `typed` is how many leading letters the user already typed; they are dimmed.
/// Returns the pill rect.
#[cfg_attr(not(test), allow(dead_code))]
pub fn draw_hint(p: &mut dyn Painter, x: f32, y: f32, label: &str, t: &Resolved) -> Rect {
    draw_hint_typed(p, x, y, label, 0, t)
}

pub fn draw_hint_typed(
    p: &mut dyn Painter,
    x: f32,
    y: f32,
    label: &str,
    typed: usize,
    t: &Resolved,
) -> Rect {
    let (w, h) = p.measure(label, HINT_SIZE, Weight::Bold);
    let r = Rect::new(
        x.round(),
        y.round(),
        (w + 8.0).round().max(16.0),
        (h + 2.0).round(),
    );
    p.shadow(r, 4.0, 6.0, t.shadow);
    p.rect(r, 4.0, t.hint_bg);
    let tx = r.x + ((r.w - w) * 0.5).round();
    let ty = r.y + 1.0;
    if typed == 0 {
        p.text(tx, ty, label, HINT_SIZE, Weight::Bold, t.hint_text);
    } else {
        let split = label
            .char_indices()
            .nth(typed)
            .map_or(label.len(), |(b, _)| b);
        let (done, rest) = label.split_at(split);
        let dim = crate::theme::with_alpha(t.hint_text, 0.55);
        let dx = p.text(tx, ty, done, HINT_SIZE, Weight::Bold, dim);
        p.text(tx + dx, ty, rest, HINT_SIZE, Weight::Bold, t.hint_text);
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chrome::testing::Recorder;

    #[test]
    fn pill_with_label() {
        let t = Resolved::default();
        let mut p = Recorder::default();
        let r = draw_hint(&mut p, 10.2, 20.7, "ab", &t);
        assert_eq!((r.x, r.y), (10.0, 21.0));
        assert!(r.w >= 16.0);
        assert_eq!(p.texts(), vec!["ab"]);
        let mut p = Recorder::default();
        draw_hint_typed(&mut p, 0.0, 0.0, "ab", 1, &t);
        assert_eq!(p.texts(), vec!["a", "b"]);
    }
}
