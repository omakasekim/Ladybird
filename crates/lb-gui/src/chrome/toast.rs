//! Notices at the bottom of the window, one at a time: a load error of init.lua / settings.lua
//! (`settings.config_error`) with "Config reloaded" once it is fixed, "Closed … Undo" after a
//! close, short results ("Saved layout …"), and, for as long as it lasts, a lost connection to
//! the server of the pane in view. A click hides a notice. It floats, so it gets the overlay
//! shadow; nothing animates, it just appears and goes.

use super::Ctx;
use super::data;
use super::settings::pin_mismatch;
use super::style::*;
use super::widgets::{self, hit};
use crate::i18n::{self, K};
use crate::model::{AppState, Conn, Intent};
use crate::ui::{Rect, Weight};
use lb_proto::model::StatusState;
use serde_json::Value;

pub const ERROR_SECS: f64 = 8.0;
pub const OK_SECS: f64 = 1.5;
pub const NOTE_SECS: f64 = 4.0;
/// A dropped connection is often back at once: say so only when it is not.
const LOST_AFTER: f64 = 0.8;
const MAX_W: f32 = 480.0;
const PAD: f32 = 12.0;
const LINE: f32 = 18.0;
const PILL_H: f32 = 40.0;

#[derive(Clone, Debug, PartialEq)]
enum Shown {
    Error(String),
    Reloaded,
    Note(String),
    /// Something was closed and can come back for this many seconds.
    Undo(String, f64),
}

#[derive(Default)]
pub struct Toast {
    /// The error text seen on the last frame (None = config fine). `None` before the first
    /// config arrives, so a startup error also shows.
    last: Option<Option<String>>,
    /// What is up, and since when (None: the next frame starts the clock).
    shown: Option<(Shown, Option<f64>)>,
    /// Wrapped message lines (rebuilt only when the error changes).
    lines: Vec<String>,
    /// The server in view went away: its id and when.
    lost: Option<(String, f64)>,
    /// It is there, but with another certificate.
    lost_moved: bool,
    /// The width the advice was wrapped for.
    lost_width: f32,
    /// The last frame said that it is away.
    lost_said: bool,
    /// What a screen reader has to be told (the app takes it after the frame).
    pub say: Option<String>,
    /// Where the notice was drawn last (mouse capture).
    rect: Option<Rect>,
    /// The card of the first window (empty.rs): the notice stands beside it.
    pub card: Option<Rect>,
}

pub fn config_error(state: &AppState) -> Option<&str> {
    state
        .config
        .as_ref()
        .and_then(|c| c.settings.get("config_error"))
        .and_then(|v| v.as_str())
}

impl Toast {
    /// "Closed …" with an Undo button, for as long as the server can undo it.
    pub fn undo(&mut self, msg: String, secs: f64) {
        self.lines.clear();
        self.shown = Some((Shown::Undo(msg, secs), None));
    }

    pub fn note(&mut self, msg: String) {
        self.lines.clear();
        self.shown = Some((Shown::Note(msg), None));
    }

    pub fn hide(&mut self) {
        self.shown = None;
    }

    /// "Closed … Undo" is up.
    pub fn undoable(&self) -> bool {
        matches!(self.shown, Some((Shown::Undo(..), _)))
    }

    pub fn rect(&self) -> Option<Rect> {
        self.rect
    }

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
        match cur {
            Some(e) => {
                self.say = Some(format!("{}: {e}", i18n::t(K::ConfigError)));
                self.lines.clear();
                self.shown = Some((Shown::Error(e), Some(now)));
            }
            // An undo in reach matters more than the confirmation.
            None if was_error && !matches!(self.shown, Some((Shown::Undo(..), _))) => {
                self.say = Some(i18n::t(K::ConfigReloaded).into());
                self.lines.clear();
                self.shown = Some((Shown::Reloaded, Some(now)));
            }
            None => {}
        }
    }

    /// Seconds the toast stays up, or `None` when hidden. Starts the clock of a new one.
    fn remaining(&mut self, now: f64) -> Option<f64> {
        let (what, since) = self.shown.as_mut()?;
        let total = match what {
            Shown::Error(_) => ERROR_SECS,
            Shown::Reloaded => OK_SECS,
            Shown::Note(_) => NOTE_SECS,
            Shown::Undo(_, s) => *s,
        };
        let left = *since.get_or_insert(now) + total - now;
        (left > 0.0).then_some(left)
    }

    pub fn draw(&mut self, cx: &mut Ctx, bottom: f32) {
        let now = cx.input.time;
        // A press on a notice hides it (the one with a button decides itself, below).
        let was = self.rect.take();
        if self.shown.is_some() && !self.undoable() && was.is_some_and(|r| hit(cx.input, r).clicked)
        {
            self.shown = None;
            cx.out.push(Intent::Redraw);
        }
        self.observe(config_error(cx.state), cx.state.config.is_some(), now);
        let Some(left) = self.remaining(now) else {
            self.shown = None;
            self.draw_lost(cx, bottom, now);
            return;
        };
        let Some((what, _)) = self.shown.clone() else {
            return;
        };
        cx.want_redraw_in(left as f32);
        match what {
            Shown::Note(msg) => self.draw_pill(cx, bottom, &msg, false),
            Shown::Undo(msg, _) => self.draw_pill(cx, bottom, &msg, true),
            // The settings panel shows it already, with a way to fix it.
            Shown::Error(_) if cx.state.overlays.settings => {}
            Shown::Error(msg) => {
                if self.lines.is_empty() {
                    let w = card_w(cx) - 2.0 * PAD;
                    self.lines = wrap(cx, &msg, w, 2);
                }
                let title = i18n::t(K::ConfigError);
                self.draw_card(cx, bottom, title, cx.t.ink(StatusState::Failed));
            }
            Shown::Reloaded => {
                self.lines.clear();
                let title = i18n::t(K::ConfigReloaded);
                self.draw_card(cx, bottom, title, cx.t.text);
            }
        }
    }

    /// The panes in view keep their last content while their server is away. Without a word
    /// that looks like a hang, so say it, until it is back.
    fn draw_lost(&mut self, cx: &mut Ctx, bottom: f32, now: f64) {
        let st = cx.state;
        let was = self.lost_said;
        self.lost_said = false;
        let away = st
            .focus
            .as_ref()
            .and_then(|f| st.servers.get(&f.server))
            .filter(|sv| sv.conn != Conn::Online);
        let Some(sv) = away else {
            self.lost = None;
            return;
        };
        let since = match &self.lost {
            Some((id, at)) if *id == sv.id => *at,
            _ => {
                self.lines.clear();
                self.lost_moved = false;
                self.lost = Some((sv.id.clone(), now));
                now
            }
        };
        if now - since < LOST_AFTER {
            cx.want_redraw_in((LOST_AFTER - (now - since)) as f32 + 0.01);
            return;
        }
        let title = if data::is_local(sv) {
            i18n::t(K::ConnLostLocal).to_owned()
        } else {
            i18n::f(K::ConnLost, &[&sv.name])
        };
        self.lost_said = true;
        if !was {
            self.say = Some(title.clone());
        }
        // What to do. The reason itself is technical: Settings, under Servers, has it.
        let moved = matches!(&sv.conn, Conn::Offline(m) if pin_mismatch(m).is_some());
        // Between two attempts the last answer still holds.
        let moved = moved || (self.lost_moved && sv.conn == Conn::Connecting);
        let width = card_w(cx) - 2.0 * PAD;
        if self.lines.is_empty() || moved != self.lost_moved || width != self.lost_width {
            self.lost_moved = moved;
            self.lost_width = width;
            let text = if moved {
                i18n::t(K::ConnLostCert).to_owned()
            } else if data::is_local(sv) {
                i18n::t(K::ConnLostLocalDo).to_owned()
            } else {
                i18n::f(K::ConnLostDo, &[&sv.name])
            };
            self.lines = wrap(cx, &text, width, 3);
        }
        self.draw_card(cx, bottom, &title, cx.t.ink(StatusState::Waiting));
    }

    /// One line, as wide as it needs, with "Undo" when it can be undone.
    fn draw_pill(&mut self, cx: &mut Ctx, bottom: f32, msg: &str, undo: bool) {
        let t = cx.t;
        let max = card_w(cx);
        let label = i18n::t(K::Undo);
        let mut keys = String::new();
        if undo && let Some(k) = data::binding_for(cx.state, "close.undo", &Value::Null) {
            data::format_keys(k, &mut keys);
        }
        let bw = if undo {
            (cx.m.width(cx.p, label, FONT, Weight::Medium) + 20.0).round()
        } else {
            0.0
        };
        // `key_hint` pads its label by 6 on both sides.
        let kw = if keys.is_empty() {
            0.0
        } else {
            (cx.m.width(cx.p, &keys, FONT_XS, Weight::Medium) + 12.0).round()
        };
        let extra = if undo { bw + kw + 12.0 } else { 0.0 };
        let tw = cx.m.width(cx.p, msg, FONT, Weight::Regular);
        let w = (tw + 2.0 * PAD + extra + 4.0).min(max);
        let r = self.place(cx, bottom, w, PILL_H);
        let lh = cx.m.line_h(cx.p, FONT, Weight::Regular);
        cx.m.draw_fit(
            cx.p,
            r.x + PAD,
            r.center_v(lh),
            msg,
            FONT,
            Weight::Regular,
            t.text,
            r.w - 2.0 * PAD - extra,
        );
        if undo {
            let mut right = r.right() - 8.0;
            if kw > 0.0 {
                let w = widgets::key_hint(cx.p, cx.m, right, r.y + r.h * 0.5, &keys, t);
                right -= w + 4.0;
            }
            let b = Rect::new(right - bw, r.center_v(28.0), bw, 28.0);
            let kind = widgets::ButtonKind::Secondary;
            if widgets::button(cx.p, cx.m, cx.input, b, label, kind, t) {
                cx.out.push(Intent::Action {
                    name: "close.undo".into(),
                    args: Value::Null,
                });
                return;
            }
        }
        if undo && hit(cx.input, r).clicked {
            self.shown = None;
            cx.out.push(Intent::Redraw);
        }
    }

    /// A title and a few lines.
    fn draw_card(&mut self, cx: &mut Ctx, bottom: f32, title: &str, color: crate::ui::Rgba) {
        let t = cx.t;
        let w = card_w(cx);
        let text_w = w - 2.0 * PAD;
        let h = (2.0 * PAD - 4.0 + LINE * (1 + self.lines.len()) as f32).round();
        let r = self.place(cx, bottom, w, h);
        let x = r.x + PAD;
        let mut y = r.y + PAD - 2.0;
        cx.m.draw_fit(cx.p, x, y, title, FONT, Weight::Medium, color, text_w);
        for line in &self.lines {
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
    }

    /// The panel, centred above `bottom`.
    fn place(&mut self, cx: &mut Ctx, bottom: f32, w: f32, h: f32) -> Rect {
        let t = cx.t;
        let mut x = cx.window.x + (cx.window.w - w) / 2.0;
        // Without room beside it the card gives way (`EmptyView::notice`).
        let beside = self.card.map(|c| c.x - PAD - w);
        if let Some(left) = beside.filter(|l| *l >= cx.window.x + PAD) {
            x = x.min(left);
        }
        let r = Rect::new(x.round(), (bottom - PAD - h).round(), w.round(), h);
        cx.p.shadow(r, RADIUS, SHADOW_BLUR, t.shadow);
        cx.p.rect(r, RADIUS, t.surface);
        cx.p.border(r, RADIUS, HAIRLINE, t.hairline);
        self.rect = Some(r);
        r
    }
}

fn card_w(cx: &Ctx) -> f32 {
    MAX_W.min(cx.window.w - 4.0 * PAD).max(120.0)
}

/// `msg` in at most `max_lines` lines of `width`; what does not fit in the last one is cut when it is
/// drawn (`draw_fit`).
fn wrap(cx: &mut Ctx, msg: &str, width: f32, max_lines: usize) -> Vec<String> {
    let words: Vec<&str> = msg
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|w| !w.is_empty())
        .collect();
    let text = words.join(" ");
    cx.m.wrap(cx.p, &text, FONT, Weight::Regular, width, max_lines)
        .into_iter()
        .map(|(a, b)| text[a..b].to_owned())
        .collect()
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
    fn a_close_can_be_undone_from_the_notice_while_it_lasts() {
        let st = with_error(None);
        let mut ch = Chrome::default();
        frame(&mut ch, &st, 0.0, None);
        ch.toast.undo("Closed server".into(), 5.0);
        let (p, _) = frame(&mut ch, &st, 10.0, None);
        assert!(p.has_text("Closed server"));
        let (x, y) = p.text_pos("Undo").unwrap();
        // The notice takes the click, not the pane under it.
        assert!(ch.wants_mouse((x + 2.0, y + 2.0), &st));
        let (_, out) = frame(&mut ch, &st, 11.0, Some((x + 2.0, y + 2.0)));
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::Action { name, .. } if name == "close.undo")),
            "{out:?}"
        );
        let (p, _) = frame(&mut ch, &st, 15.1, None);
        assert!(!p.has_text("Closed server"), "the time is over");
        assert!(!ch.wants_mouse((x + 2.0, y + 2.0), &st));
    }

    #[test]
    fn a_lost_connection_is_said_until_it_is_back() {
        let mut st = with_error(None);
        let mut ch = Chrome::default();
        frame(&mut ch, &st, 0.0, None);
        let conn = |st: &mut AppState, c: Conn| st.servers.get_mut("local").unwrap().conn = c;
        conn(
            &mut st,
            Conn::Offline("server closed the connection".into()),
        );
        // A blip says nothing.
        let (p, out) = frame(&mut ch, &st, 1.0, None);
        assert!(!p.has_text("stopped"));
        assert!(out.iter().any(|i| matches!(i, Intent::RedrawIn(_))));
        let (p, _) = frame(&mut ch, &st, 2.0, None);
        assert!(p.has_text("server stopped") && p.has_text("starting it again"));
        assert!(!p.has_text("closed the connection"), "no technical reason");
        let said = ch.toast.say.take();
        assert_eq!(said.as_deref(), Some("The Ladybird server stopped"));
        conn(&mut st, Conn::Connecting);
        let (p, _) = frame(&mut ch, &st, 60.0, None);
        assert!(p.has_text("server stopped"), "for as long as it lasts");
        assert_eq!(ch.toast.say, None, "announced once");
        conn(&mut st, Conn::Online);
        let (p, _) = frame(&mut ch, &st, 61.0, None);
        assert!(!p.has_text("server stopped"));
    }

    /// Another computer: which one, and what to do; a changed certificate needs something else.
    #[test]
    fn a_lost_computer_is_named_and_the_advice_fits() {
        let mut st = with_error(None);
        let f = crate::model::Focus {
            server: "build".into(),
            session: "s9".into(),
            tab: "t9".into(),
            pane: "p1".into(),
        };
        st.focus = Some(f);
        let conn = |st: &mut AppState, c: Conn| st.servers.get_mut("build").unwrap().conn = c;
        let sock = "/Users/me/.ladybird/ladybird.sock: No such file or directory (os error 2)";
        conn(&mut st, Conn::Offline(sock.into()));
        let mut ch = Chrome::default();
        frame(&mut ch, &st, 0.0, None);
        let (p, _) = frame(&mut ch, &st, 2.0, None);
        assert!(
            p.has_text("Connection to build-box lost") && p.has_text("keeps trying to reconnect")
        );
        assert!(!p.has_text(".sock") && !p.has_text("os error"));
        let pin = "the certificate of build:7711 does NOT match; lb known forget build:7711";
        conn(&mut st, Conn::Offline(pin.into()));
        let (p, _) = frame(&mut ch, &st, 3.0, None);
        assert!(p.has_text("certificate has changed") && !p.has_text("network"));
        conn(&mut st, Conn::Connecting);
        let (p, _) = frame(&mut ch, &st, 4.0, None);
        assert!(
            p.has_text("certificate has changed"),
            "no flicker between attempts"
        );
    }

    /// At no width of the window does the advice end with one lonely word.
    #[test]
    fn the_advice_has_even_lines() {
        let far = |why: &str| {
            let mut st = with_error(None);
            st.focus = Some(crate::model::Focus {
                server: "build".into(),
                session: "s9".into(),
                tab: "t9".into(),
                pane: "p1".into(),
            });
            st.servers.get_mut("build").unwrap().conn = Conn::Offline(why.into());
            st
        };
        let mut here = with_error(None);
        here.servers.get_mut("local").unwrap().conn = Conn::Offline("closed".into());
        let states = [
            here,
            far("No route to host (os error 65)"),
            far("the certificate of build:7711 does NOT match; lb known forget build:7711"),
        ];
        let prev = i18n::current();
        for locale in [i18n::Locale::En, i18n::Locale::Ko] {
            i18n::set(locale);
            for (n, st) in states.iter().enumerate() {
                for w in (360..=1200).step_by(20) {
                    let mut ch = Chrome::default();
                    let win = Rect::new(0.0, 0.0, w as f32, 800.0);
                    let mut p = Recorder::default();
                    for time in [0.0, 2.0] {
                        p = Recorder::default();
                        let l = ch.layout(win, st);
                        let input = Input {
                            time,
                            mouse: (-1.0, -1.0),
                            ..Default::default()
                        };
                        ch.draw(&mut p, &input, st, &l);
                    }
                    // The card is drawn last: its border, the title, then the lines.
                    let at = p.ops.iter().rposition(|o| matches!(o, Op::Border(..)));
                    let said: Vec<&str> = p.ops[at.unwrap()..]
                        .iter()
                        .filter_map(|o| match o {
                            Op::Text(_, _, s, ..) => Some(s.as_str()),
                            _ => None,
                        })
                        .collect();
                    let room = ch.toast.rect.unwrap().w - 2.0 * PAD;
                    let lines = &said[1..];
                    assert!(!lines.is_empty(), "{n} at {w}: {said:?}");
                    assert!(
                        lines.iter().all(|s| !s.ends_with('…')),
                        "{n} at {w}: {said:?}"
                    );
                    let last = text_w(lines[lines.len() - 1], FONT);
                    assert!(
                        lines.len() == 1 || last >= room / 3.0,
                        "{n} at {w}: {lines:?}"
                    );
                }
            }
        }
        i18n::set(prev);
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
