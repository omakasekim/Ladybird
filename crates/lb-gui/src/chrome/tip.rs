//! What a control does and its key, shown when the pointer rests on it: for buttons that carry
//! only a sign (the cross that closes needs no words), and for what has no room where it stands.
//!
//! A surface says what the pointer is on while it draws ([`Ctx::explain`]). [`Tips`] waits a
//! moment and draws one tip above everything else, always inside the window.

use super::style::*;
use super::{Ctx, data};
use crate::ui::{Rect, Weight};
use serde_json::Value;

/// How long the pointer rests before the first tip.
const DELAY: f64 = 0.6;
/// Right after one was up the next comes at once: somebody reads along a row of buttons.
const WARM: f64 = 0.3;
/// Between the control and its tip.
const GAP: f32 = 6.0;
const PAD_X: f32 = 10.0;
const PAD_Y: f32 = 5.0;
const LINE: f32 = 18.0;
/// Between the words and the key.
const KEY_GAP: f32 = 16.0;
const MARGIN: f32 = 4.0;
/// A long address or folder is cut at its end.
const MAX_W: f32 = 640.0;

/// The key at the end of a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hint {
    None,
    /// The one bound to this action.
    Action(&'static str),
    /// This one, as in init.lua: it is not in the keymap (Enter in a field).
    Keys(&'static str),
}

/// One line: what it is, and its key.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub text: String,
    pub hint: Hint,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tip {
    /// The control. The tip stands below it, above it when there is no room.
    pub at: Rect,
    pub lines: Vec<Line>,
    /// Shown without waiting: the target of a link while its key is held, a mark in the margin.
    pub now: bool,
}

impl Tip {
    pub fn new(at: Rect) -> Tip {
        Tip {
            at,
            lines: Vec::new(),
            now: false,
        }
    }

    pub fn line(mut self, text: impl Into<String>, hint: Hint) -> Tip {
        let text = text.into();
        self.lines.push(Line { text, hint });
        self
    }

    /// What is under the pointer, in a pane.
    pub fn at_pointer(mouse: (f32, f32), text: &str) -> Tip {
        let at = Rect::new(mouse.0 - 8.0, mouse.1 - 10.0, 16.0, 20.0);
        let mut tip = Tip::new(at).line(text, Hint::None);
        tip.now = true;
        tip
    }
}

impl Ctx<'_> {
    /// Says what `r` does if the pointer is on it.
    pub fn explain(&mut self, r: Rect, text: &str, hint: Hint) {
        if r.contains(self.input.mouse) {
            self.tip = Some(Tip::new(r).line(text, hint));
        }
    }
}

#[derive(Default)]
pub struct Tips {
    /// The control under the pointer, and when its tip is due.
    over: Option<(Rect, f64)>,
    /// When the last tip went away.
    gone: Option<f64>,
    shown: bool,
    /// The control was used: nothing more to say until the pointer leaves it.
    used: bool,
}

impl Tips {
    fn leave(&mut self, now: f64) {
        if std::mem::take(&mut self.shown) {
            self.gone = Some(now);
        }
        self.over = None;
        self.used = false;
    }

    /// Waits for, or draws, what the surfaces of this frame left in `cx.tip`.
    pub fn draw(&mut self, cx: &mut Ctx) {
        let now = cx.input.time;
        let Some(tip) = cx.tip.take().filter(|t| !t.lines.is_empty()) else {
            return self.leave(now);
        };
        if self.over.is_none_or(|(r, _)| r != tip.at) {
            self.leave(now);
            let warm = self.gone.is_some_and(|t| now - t < WARM);
            let due = if warm { now } else { now + DELAY };
            self.over = Some((tip.at, due));
        }
        if cx.input.clicked || cx.input.right_clicked || cx.input.down {
            self.used = true;
            self.shown = false;
        }
        if self.used {
            return;
        }
        let due = self.over.map_or(now, |(_, t)| t);
        if now < due && !tip.now {
            cx.want_redraw_in((due - now) as f32 + 0.01);
            return;
        }
        self.shown = true;
        draw_tip(cx, &tip);
    }
}

fn draw_tip(cx: &mut Ctx, tip: &Tip) {
    let t = cx.t;
    let max = MAX_W.min(cx.window.w - 2.0 * (MARGIN + PAD_X)).max(40.0);
    // The keys stand under each other at the right edge.
    let mut keys = vec![String::new(); tip.lines.len()];
    let (mut text_w, mut key_w) = (0.0_f32, 0.0_f32);
    for (l, k) in tip.lines.iter().zip(&mut keys) {
        let keys = match l.hint {
            Hint::None => None,
            Hint::Action(a) => data::binding_for(cx.state, a, &Value::Null),
            Hint::Keys(k) => Some(k),
        };
        if let Some(b) = keys {
            data::format_keys(b, k);
            key_w = key_w.max(cx.m.width(cx.p, k, FONT_XS, Weight::Medium));
        }
        text_w = text_w.max(cx.m.width(cx.p, &l.text, FONT_SM, Weight::Regular));
    }
    let keys_w = if key_w > 0.0 { KEY_GAP + key_w } else { 0.0 };
    let text_w = text_w.min(max - keys_w);
    let w = (text_w + keys_w + 2.0 * PAD_X).ceil();
    let h = tip.lines.len() as f32 * LINE + 2.0 * PAD_Y;
    let win = cx.window;
    let x = tip.at.x + (tip.at.w - w) * 0.5;
    let x = x.min(win.right() - MARGIN - w).max(win.x + MARGIN);
    let below = tip.at.bottom() + GAP;
    let y = if below + h <= win.bottom() - MARGIN {
        below
    } else {
        (tip.at.y - GAP - h).max(win.y + MARGIN)
    };
    let r = Rect::new(x, y, w, h).snap();
    cx.p.shadow(r, RADIUS_SM, 12.0, t.shadow);
    cx.p.rect(r, RADIUS_SM, t.surface);
    cx.p.border(r, RADIUS_SM, HAIRLINE, t.hairline);
    let lh = cx.m.line_h(cx.p, FONT_SM, Weight::Regular);
    let kh = cx.m.line_h(cx.p, FONT_XS, Weight::Medium);
    for (i, (l, k)) in tip.lines.iter().zip(&keys).enumerate() {
        let row = Rect::new(r.x + PAD_X, r.y + PAD_Y + i as f32 * LINE, w, LINE);
        let y = row.center_v(lh);
        let (size, weight) = (FONT_SM, Weight::Regular);
        cx.m.draw_fit(cx.p, row.x, y, &l.text, size, weight, t.text, text_w + 1.0);
        if !k.is_empty() {
            let kw = cx.m.width(cx.p, k, FONT_XS, Weight::Medium);
            let x = (r.right() - PAD_X - kw).round();
            let y = row.center_v(kh);
            cx.p.text(x, y, k, FONT_XS, Weight::Medium, t.text_muted);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chrome::Chrome;
    use crate::chrome::testing::{Op, Recorder, fixture};
    use crate::model::AppState;
    use crate::ui::Input;

    const W: Rect = Rect::new(0.0, 0.0, 1000.0, 700.0);

    /// One frame with the pointer at `mouse`; what was drawn, and when the next frame is due.
    fn frame(ch: &mut Chrome, st: &AppState, input: Input) -> (Recorder, Option<f32>) {
        let mut p = Recorder::default();
        let l = ch.layout(W, st);
        let out = ch.draw(&mut p, &input, st, &l);
        let due = out.iter().find_map(|i| match i {
            crate::model::Intent::RedrawIn(s) => Some(*s),
            _ => None,
        });
        (p, due)
    }

    fn at(mouse: (f32, f32), time: f64) -> Input {
        Input {
            mouse,
            time,
            ..Default::default()
        }
    }

    /// Middle of the `+` behind the last tab.
    fn plus(ch: &mut Chrome, st: &AppState) -> (f32, f32) {
        let (p, _) = frame(ch, st, at((-1.0, -1.0), 0.0));
        let icon = p.ops.iter().find_map(|o| match o {
            Op::Icon(r, crate::ui::Icon::Plus, _) => Some(*r),
            _ => None,
        });
        let r = icon.expect("a plus");
        (r.x + r.w * 0.5, r.y + r.h * 0.5)
    }

    #[test]
    fn a_button_without_a_word_says_what_it_does_and_its_key() {
        let mut st = fixture();
        let keys = &mut st.config.as_mut().unwrap().keymap;
        keys.push(lb_proto::Binding {
            keys: "cmd+t".into(),
            action: "tab.new".into(),
            args: Value::Null,
        });
        let mut ch = Chrome::default();
        let pos = plus(&mut ch, &st);
        let (p, due) = frame(&mut ch, &st, at(pos, 1.0));
        assert!(!p.has_text("New tab"), "not at once");
        assert!(due.is_some_and(|s| s < 0.7), "{due:?}");
        let (p, _) = frame(&mut ch, &st, at(pos, 1.7));
        assert!(p.has_text("New tab"), "{:?}", p.texts());
        let key = if cfg!(target_os = "macos") {
            "\u{2318}T"
        } else {
            "Super+T"
        };
        assert!(p.has_text(key), "{:?}", p.texts());
        // Used: nothing more until the pointer has left.
        let click = Input {
            clicked: true,
            down: true,
            ..at(pos, 1.8)
        };
        assert!(!frame(&mut ch, &st, click).0.has_text("New tab"));
        assert!(!frame(&mut ch, &st, at(pos, 3.0)).0.has_text("New tab"));
        frame(&mut ch, &st, at((500.0, 400.0), 3.1));
        frame(&mut ch, &st, at(pos, 4.0));
        assert!(frame(&mut ch, &st, at(pos, 4.7)).0.has_text("New tab"));
        // The next control explains itself without the wait.
        let bell = (1000.0 - 8.0 - 14.0, 18.0);
        assert!(frame(&mut ch, &st, at(bell, 4.8)).0.has_text("Activity"));
    }

    #[test]
    fn the_signs_of_the_find_field_are_explained() {
        let mut st = fixture();
        st.search = Some(crate::model::SearchView {
            total: 3,
            ..Default::default()
        });
        let mut ch = Chrome::default();
        let (p, _) = frame(&mut ch, &st, at((-1.0, -1.0), 0.0));
        for (i, (sign, says)) in [
            (".*", "Regular expression"),
            ("Aa", "Match case"),
            ("↑", "Previous match"),
            ("↓", "Next match"),
            ("All", "Find in all panes"),
        ]
        .into_iter()
        .enumerate()
        {
            let (x, y) = p.text_pos(sign).expect(sign);
            let time = 10.0 * (i + 1) as f64;
            frame(&mut ch, &st, at((x + 2.0, y + 4.0), time));
            let (q, _) = frame(&mut ch, &st, at((x + 2.0, y + 4.0), time + 1.0));
            assert!(q.has_text(says), "{sign}: {:?}", q.texts());
        }
    }

    #[test]
    fn it_stays_in_the_window_and_leaves_the_control_free() {
        let st = fixture();
        let t = crate::theme::Resolved::default();
        let long = "/a/very/long/path/that/does/not/fit/in/a/small/window/".repeat(4);
        for (win, at) in [
            (W, Rect::new(980.0, 4.0, 18.0, 20.0)),
            (W, Rect::new(2.0, 680.0, 18.0, 18.0)),
            (
                Rect::new(0.0, 0.0, 240.0, 120.0),
                Rect::new(110.0, 90.0, 20.0, 20.0),
            ),
        ] {
            let mut rec = Recorder::default();
            let mut m = crate::chrome::text::Measurer::default();
            let mut out = Vec::new();
            let input = Input::default();
            let mut cx = Ctx {
                p: &mut rec,
                m: &mut m,
                input: &input,
                state: &st,
                t: &t,
                out: &mut out,
                keys: true,
                window: win,
                redraw_in: None,
                tip: Some(Tip {
                    now: true,
                    ..Tip::new(at)
                        .line(long.clone(), Hint::None)
                        .line("Split right", Hint::Action("split.right"))
                }),
            };
            Tips::default().draw(&mut cx);
            let r = rec.ops.iter().find_map(|o| match o {
                Op::Border(r, ..) => Some(*r),
                _ => None,
            });
            let r = r.expect("a tip");
            assert!(r.x >= win.x && r.right() <= win.right(), "{r:?} in {win:?}");
            assert!(
                r.y >= win.y && r.bottom() <= win.bottom(),
                "{r:?} in {win:?}"
            );
            assert!(
                r.bottom() <= at.y || r.y >= at.bottom(),
                "{r:?} over {at:?}"
            );
            for o in &rec.ops {
                if let Op::Text(x, _, s, size, ..) = o {
                    let end = x + crate::chrome::testing::text_w(s, *size);
                    assert!(end <= r.right() + 0.5, "{s:?} ends at {end}, {r:?}");
                }
            }
        }
    }
}
