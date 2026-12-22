//! The config toast: after a hot reload, a load error of init.lua / settings.lua shows for a
//! few seconds at the bottom of the window ("Config error" plus the message, from
//! `settings.config_error`), and a short "Config reloaded" confirms the fix. A click hides it.
//! It floats, so it gets the overlay shadow; nothing animates, it just appears and goes.

use super::Ctx;
use super::style::*;
use super::widgets::hit;
use crate::i18n::{self, K};
use crate::model::{AppState, Intent};
use crate::ui::{Rect, Weight};

pub const ERROR_SECS: f64 = 8.0;
pub const OK_SECS: f64 = 1.5;
const MAX_W: f32 = 480.0;
const PAD: f32 = 12.0;
const LINE: f32 = 18.0;

#[derive(Clone, Debug, PartialEq)]
enum Shown {
    Error(String),
    Reloaded,
}

#[derive(Default)]
pub struct Toast {
    /// The error text seen on the last frame (None = config fine). `None` before the first
    /// config arrives, so a startup error also shows.
    last: Option<Option<String>>,
    shown: Option<(Shown, f64)>,
    /// Wrapped message lines (rebuilt only when the error changes).
    lines: Vec<String>,
}

pub fn config_error(state: &AppState) -> Option<&str> {
    state
        .config
        .as_ref()
        .and_then(|c| c.settings.get("config_error"))
        .and_then(|v| v.as_str())
}

impl Toast {
    /// Track the config's error state at time `now` (seconds, `Input::time`).
    fn observe(&mut self, err: Option<&str>, has_config: bool, now: f64) {
        if !has_config {
            return;
        }
        let cur = err.map(str::to_owned);
        if self.last.as_ref() == Some(&cur) {
            return;
        }
        let was_error = matches!(self.last, Some(Some(_)));
        self.last = Some(cur.clone());
        self.lines.clear();
        self.shown = match cur {
            Some(e) => Some((Shown::Error(e), now)),
            None if was_error => Some((Shown::Reloaded, now)),
            None => None,
        };
    }

    /// Seconds the toast stays up from `since`, or `None` when hidden.
    fn remaining(&self, now: f64) -> Option<f64> {
        let (what, since) = self.shown.as_ref()?;
        let total = match what {
            Shown::Error(_) => ERROR_SECS,
            Shown::Reloaded => OK_SECS,
        };
        let left = since + total - now;
        (left > 0.0).then_some(left)
    }

    pub fn draw(&mut self, cx: &mut Ctx, bottom: f32) {
        let now = cx.input.time;
        self.observe(config_error(cx.state), cx.state.config.is_some(), now);
        let Some(left) = self.remaining(now) else {
            self.shown = None;
            return;
        };
        let Some((what, _)) = self.shown.clone() else {
            return;
        };
        let t = cx.t;
        let w = MAX_W.min(cx.window.w - 2.0 * PAD * 2.0).max(120.0);
        let text_w = w - 2.0 * PAD;
        let (title, color) = match &what {
            Shown::Error(_) => (i18n::t(K::ConfigError), t.failed),
            Shown::Reloaded => (i18n::t(K::ConfigReloaded), t.text),
        };
        if let Shown::Error(msg) = &what
            && self.lines.is_empty()
        {
            self.lines = wrap(cx, msg, text_w, 2);
        }
        let n = if matches!(what, Shown::Error(_)) {
            self.lines.len()
        } else {
            0
        };
        let h = (2.0 * PAD - 4.0 + LINE * (1 + n) as f32).round();
        let r = Rect::new(
            (cx.window.x + (cx.window.w - w) / 2.0).round(),
            (bottom - 12.0 - h).round(),
            w.round(),
            h,
        );
        if hit(cx.input, r).clicked {
            self.shown = None;
            cx.out.push(Intent::Redraw);
            return;
        }
        cx.p.shadow(r, RADIUS, SHADOW_BLUR, t.shadow);
        cx.p.rect(r, RADIUS, t.surface);
        cx.p.border(r, RADIUS, HAIRLINE, t.hairline);
        let x = r.x + PAD;
        let mut y = r.y + PAD - 2.0;
        cx.p.text(x, y, title, FONT, Weight::Medium, color);
        for line in &self.lines[..n] {
            y += LINE;
            cx.m.draw_fit(
                cx.p,
                x,
                y,
                line,
                FONT,
                Weight::Regular,
                t.text_muted,
                text_w,
            );
        }
        let next = left as f32;
        cx.redraw_in = Some(cx.redraw_in.map_or(next, |s| s.min(next)));
    }
}

/// Word-wrap `msg` into at most `max_lines` lines of `width`; the last line is ellipsized by
/// the caller's `draw_fit` when the rest does not fit.
fn wrap(cx: &mut Ctx, msg: &str, width: f32, max_lines: usize) -> Vec<String> {
    let clean: String = msg
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut words = clean.split_whitespace().peekable();
    while let Some(word) = words.next() {
        let candidate = if cur.is_empty() {
            word.to_owned()
        } else {
            format!("{cur} {word}")
        };
        if cur.is_empty() || cx.m.width(cx.p, &candidate, FONT, Weight::Regular) <= width {
            cur = candidate;
            continue;
        }
        lines.push(std::mem::take(&mut cur));
        if lines.len() == max_lines - 1 {
            // Last line: the rest of the message, ellipsized when drawn.
            let mut rest = word.to_owned();
            for w in words.by_ref() {
                rest.push(' ');
                rest.push_str(w);
            }
            lines.push(rest);
            return lines;
        }
        cur = word.to_owned();
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::super::testing::*;
    use super::*;
    use crate::chrome::Chrome;
    use crate::ui::Input;
    use serde_json::json;

    fn with_error(err: Option<&str>) -> AppState {
        let mut st = fixture();
        let mut c = st.config.clone().unwrap_or_default();
        let mut s = c.settings.as_object().cloned().unwrap_or_default();
        s.remove("config_error");
        if let Some(e) = err {
            s.insert("config_error".into(), json!(e));
        }
        c.settings = serde_json::Value::Object(s);
        st.config = Some(c);
        st
    }

    fn frame(
        ch: &mut Chrome,
        st: &AppState,
        time: f64,
        click: Option<(f32, f32)>,
    ) -> (Recorder, Vec<Intent>) {
        let mut p = Recorder::default();
        let w = Rect::new(0.0, 0.0, 1200.0, 800.0);
        let l = ch.layout(w, st);
        let input = Input {
            time,
            mouse: click.unwrap_or((-1.0, -1.0)),
            clicked: click.is_some(),
            ..Default::default()
        };
        let out = ch.draw(&mut p, &input, st, &l);
        (p, out)
    }

    const ERR: &str = "init.lua:2: syntax error near 'is'";

    #[test]
    fn error_shows_then_hides_after_eight_seconds() {
        let mut ch = Chrome::default();
        let ok = with_error(None);
        let (p, _) = frame(&mut ch, &ok, 0.0, None);
        assert!(!p.has_text("Config"), "no toast while the config is fine");
        let bad = with_error(Some(ERR));
        let (p, out) = frame(&mut ch, &bad, 1.0, None);
        assert!(p.has_text("Config error"));
        assert!(p.has_text("syntax error"));
        // A frame is requested no later than the toast's end (the fixture's working pulse
        // may ask for an earlier one).
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::RedrawIn(s) if *s <= 8.0)),
            "{out:?}"
        );
        let (p, _) = frame(&mut ch, &bad, 8.9, None);
        assert!(p.has_text("Config error"));
        let (p, _) = frame(&mut ch, &bad, 9.1, None);
        assert!(!p.has_text("Config error"));
        assert!(
            ch.toast.shown.is_none(),
            "no more frames requested for the toast"
        );
    }

    #[test]
    fn click_hides_and_new_message_reappears_and_fix_confirms() {
        let mut ch = Chrome::default();
        let bad = with_error(Some(ERR));
        let (p, _) = frame(&mut ch, &bad, 0.0, None);
        // Click inside the toast: it sits centred above the bottom edge.
        let (x, y) = p.text_pos("Config error").unwrap();
        let (p, _) = frame(&mut ch, &bad, 0.5, Some((x + 4.0, y + 4.0)));
        assert!(!p.has_text("Config error"));
        let (p, _) = frame(&mut ch, &bad, 1.0, None);
        assert!(!p.has_text("Config error"), "same error stays dismissed");
        let bad2 = with_error(Some("init.lua:9: attempt to call a nil value"));
        let (p, _) = frame(&mut ch, &bad2, 2.0, None);
        assert!(p.has_text("attempt to call"));
        let (p, _) = frame(&mut ch, &with_error(None), 3.0, None);
        assert!(p.has_text("Config reloaded"));
        let (p, _) = frame(&mut ch, &with_error(None), 4.6, None);
        assert!(!p.has_text("Config reloaded"));
    }

    #[test]
    fn startup_error_shows_and_long_text_stays_inside() {
        let mut ch = Chrome::default();
        let long = format!("settings.lua:1: {}", "very long message ".repeat(40));
        let st = with_error(Some(&long));
        let (p, _) = frame(&mut ch, &st, 0.0, None);
        // The toast draws last: its border is the last one.
        let (at, rect) = p
            .ops
            .iter()
            .enumerate()
            .rev()
            .find_map(|(i, o)| match o {
                Op::Border(r, ..) => Some((i, *r)),
                _ => None,
            })
            .unwrap();
        let mut texts = 0;
        for o in &p.ops[at..] {
            if let Op::Text(x, y, s, size, ..) = o {
                texts += 1;
                let w = s.chars().count() as f32 * char_w(*size);
                assert!(
                    *x >= rect.x && x + w <= rect.x + rect.w + 0.5,
                    "{s} overflows"
                );
                assert!(*y >= rect.y && *y < rect.y + rect.h);
            }
        }
        assert_eq!(texts, 3, "title plus two wrapped lines");
        assert!(rect.w <= MAX_W);
    }
}
