//! What the window shows when there is no pane to show: no session left, the server still
//! starting, or no server at all. And, once ever, a small card in the first window that names
//! the few things worth knowing. Every row is a button and shows its key.

use super::Ctx;
use super::data;
use super::style::*;
use super::widgets::{self, hit};
use crate::i18n::{self, K};
use crate::model::{AppState, Conn, Intent};
use crate::ui::{Icon, Rect, Weight};
use serde_json::Value;

const COL_W: f32 = 320.0;
const ROW: f32 = 32.0;
const CARD_W: f32 = 304.0;
const CARD_PAD: f32 = 16.0;
/// Starting takes a moment: only say so when it takes longer.
const QUIET: f64 = 0.4;

/// The first window's tips: (what it does, action).
const TIPS: &[(K, &str)] = &[
    (K::EmTipPalette, "palette.open"),
    (K::EmTipSplit, "split.right"),
    (K::EmTipSessions, "session.picker"),
    (K::EmTipSettings, "settings.open"),
];

/// Offered when nothing is open.
const START: &[(K, &str)] = &[
    (K::ActNewSession, "session.new"),
    (K::ActLayouts, "layouts.open"),
    (K::ActDomainTab, "domain.pick"),
    (K::EmTipPalette, "palette.open"),
];

#[derive(Default)]
pub struct EmptyView {
    /// Show the first-run card.
    pub welcome: bool,
    /// Copy mode or quick select shows its keys in the same corner: the card waits.
    pub hold: bool,
    /// When the window became empty.
    since: Option<f64>,
    rect: Option<Rect>,
    why: Reason,
}

/// The server error, cleaned and wrapped for one width.
#[derive(Default)]
struct Reason {
    raw: String,
    width: u32,
    text: String,
    lines: Vec<(usize, usize)>,
}

/// The state of a window with no pane.
#[derive(Debug, PartialEq)]
enum Why<'a> {
    Starting,
    NoServer(&'a str),
    NoSessions,
}

fn why(st: &AppState) -> Why<'_> {
    if st.servers.values().any(|s| s.conn == Conn::Online) {
        return Why::NoSessions;
    }
    match data::servers(st).next().map(|s| &s.conn) {
        Some(Conn::Offline(m)) => Why::NoServer(m),
        Some(_) => Why::Starting,
        None => Why::NoServer(""),
    }
}

impl EmptyView {
    /// The card or the buttons, for mouse capture.
    pub fn rect(&self) -> Option<Rect> {
        self.rect
    }

    pub fn draw(&mut self, cx: &mut Ctx, ws: Rect) {
        self.rect = None;
        if cx.state.focus.is_some() {
            self.since = None;
            if self.welcome && !self.hold {
                self.draw_card(cx, ws);
            }
            return;
        }
        let now = cx.input.time;
        let since = *self.since.get_or_insert(now);
        match why(cx.state) {
            Why::Starting if now - since < QUIET => {
                cx.want_redraw_in((QUIET - (now - since)) as f32 + 0.01);
            }
            Why::Starting => {
                let y = ws.y + ws.h * 0.5 - 10.0;
                centred(cx, ws, y, i18n::t(K::EmStarting), Weight::Regular);
            }
            Why::NoServer(m) => self.draw_no_server(cx, ws, m),
            Why::NoSessions => {
                let h = 32.0 + START.len() as f32 * ROW;
                let mut y = (ws.y + ((ws.h - h) * 0.42).max(8.0)).round();
                centred(cx, ws, y, i18n::t(K::EmNoSessions), Weight::Medium);
                y += 32.0;
                let w = COL_W.min(ws.w - 32.0);
                let col = Rect::new((ws.x + (ws.w - w) * 0.5).round(), y, w, h - 32.0);
                self.rect = Some(col);
                rows(cx, col, START);
            }
        }
    }

    fn draw_no_server(&mut self, cx: &mut Ctx, ws: Rect, reason: &str) {
        let t = cx.t;
        let w = 440.0_f32.min(ws.w - 32.0).max(80.0);
        if self.why.raw != reason || self.why.width != w as u32 {
            let text: String = reason
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect();
            self.why = Reason {
                raw: reason.to_owned(),
                width: w as u32,
                lines: cx.m.wrap(cx.p, &text, FONT_SM, Weight::Mono, w - 24.0, 4),
                text,
            };
        }
        let Reason { text, lines, .. } = &self.why;
        let box_h = if lines.is_empty() {
            0.0
        } else {
            lines.len() as f32 * 16.0 + 16.0 + 12.0
        };
        let h = 24.0 + 24.0 + box_h + 32.0;
        let mut y = (ws.y + ((ws.h - h) * 0.42).max(8.0)).round();
        centred(cx, ws, y, i18n::t(K::EmNoServer), Weight::Medium);
        y += 24.0;
        centred(cx, ws, y, i18n::t(K::EmRetrying), Weight::Regular);
        y += 28.0;
        let x = (ws.x + (ws.w - w) * 0.5).round();
        if !lines.is_empty() {
            let r = Rect::new(x, y, w, box_h - 12.0);
            cx.p.rect(r, RADIUS_SM, t.surface2);
            cx.p.border(r, RADIUS_SM, HAIRLINE, t.hairline);
            for (i, (a, b)) in lines.iter().enumerate() {
                cx.m.draw_fit(
                    cx.p,
                    r.x + 12.0,
                    r.y + 8.0 + i as f32 * 16.0,
                    &text[*a..*b],
                    FONT_SM,
                    Weight::Mono,
                    t.text_muted,
                    w - 24.0,
                );
            }
            y += box_h;
        }
        let label = i18n::t(K::EmOpenLog);
        let bw = (cx.m.width(cx.p, label, FONT, Weight::Medium) + 24.0).round();
        let b = Rect::new((ws.x + (ws.w - bw) * 0.5).round(), y, bw, ROW);
        self.rect = Some(b);
        let kind = widgets::ButtonKind::Secondary;
        if widgets::button(cx.p, cx.m, cx.input, b, label, kind, t) {
            cx.out.push(Intent::Action {
                name: "server.log".into(),
                args: Value::Null,
            });
        }
    }

    /// The first-run card, bottom right. Gone for good with its close button.
    fn draw_card(&mut self, cx: &mut Ctx, ws: Rect) {
        let t = cx.t;
        let note = i18n::t(K::EmTipKeep);
        let inner = CARD_W - 2.0 * CARD_PAD;
        let lines = cx.m.wrap(cx.p, note, FONT_SM, Weight::Regular, inner, 2);
        let h = 44.0 + TIPS.len() as f32 * ROW + 8.0 + lines.len() as f32 * 16.0 + 12.0;
        // Never in the way of a small window.
        if ws.w < CARD_W * 1.5 || ws.h < h * 1.5 {
            return;
        }
        let r = Rect::new(
            ws.right() - 16.0 - CARD_W,
            ws.bottom() - 16.0 - h,
            CARD_W,
            h,
        )
        .snap();
        self.rect = Some(r);
        widgets::panel(cx.p, r, t);
        let lh = cx.m.line_h(cx.p, FONT, Weight::Medium);
        let head = Rect::new(r.x + CARD_PAD, r.y + 8.0, inner, 28.0);
        cx.p.text(
            head.x,
            head.center_v(lh),
            i18n::t(K::EmWelcome),
            FONT,
            Weight::Medium,
            t.text,
        );
        let x = Rect::new(r.right() - 8.0 - 28.0, head.y, 28.0, 28.0);
        if widgets::icon_button(cx.p, cx.input, x, Icon::Close, t.text_muted, t) {
            self.welcome = false;
            cx.out.push(Intent::Redraw);
        }
        let col = Rect::new(r.x + 4.0, r.y + 40.0, r.w - 8.0, TIPS.len() as f32 * ROW);
        rows(cx, col, TIPS);
        let mut y = col.bottom() + 8.0;
        for (a, b) in lines {
            cx.m.draw_fit(
                cx.p,
                r.x + CARD_PAD,
                y,
                &note[a..b],
                FONT_SM,
                Weight::Regular,
                t.text_muted,
                inner,
            );
            y += 16.0;
        }
    }
}

fn centred(cx: &mut Ctx, ws: Rect, y: f32, s: &str, weight: Weight) {
    let color = if weight == Weight::Medium {
        cx.t.text
    } else {
        cx.t.text_muted
    };
    let max = (ws.w - 32.0).max(0.0);
    let w = cx.m.width(cx.p, s, FONT, weight).min(max);
    let x = (ws.x + (ws.w - w) * 0.5).round();
    cx.m.draw_fit(cx.p, x, y, s, FONT, weight, color, max);
}

/// Action rows: what it does, and its key.
fn rows(cx: &mut Ctx, col: Rect, list: &[(K, &str)]) {
    let t = cx.t;
    let lh = cx.m.line_h(cx.p, FONT, Weight::Regular);
    let mut keys = String::new();
    for (i, (k, action)) in list.iter().enumerate() {
        let r = Rect::new(col.x, col.y + i as f32 * ROW, col.w, ROW);
        let h = hit(cx.input, r);
        if let Some(f) = widgets::state_fill(t, h) {
            cx.p.rect(r, RADIUS_SM, f);
        }
        keys.clear();
        if let Some(b) = data::binding_for(cx.state, action, &Value::Null) {
            data::format_keys(b, &mut keys);
        }
        let kw = widgets::key_hint(cx.p, cx.m, r.right() - 12.0, r.y + ROW * 0.5, &keys, t);
        cx.m.draw_fit(
            cx.p,
            r.x + 12.0,
            r.center_v(lh),
            i18n::t(*k),
            FONT,
            Weight::Regular,
            t.text_muted,
            r.w - 36.0 - kw,
        );
        if h.clicked {
            cx.out.push(Intent::Action {
                name: (*action).into(),
                args: Value::Null,
            });
        }
    }
}

impl EmptyView {
    /// For the accessibility tree: what the empty window (or the card) says, and its buttons
    /// as (label, action).
    pub fn a11y_view(&self, st: &AppState) -> Option<(String, Vec<(&'static str, &'static str)>)> {
        let list = |l: &[(K, &'static str)]| l.iter().map(|(k, a)| (i18n::t(*k), *a)).collect();
        if st.focus.is_some() {
            self.rect.filter(|_| self.welcome)?;
            let mut actions: Vec<_> = list(TIPS);
            actions.push((i18n::t(K::Dismiss), "welcome.close"));
            let text = format!("{}. {}", i18n::t(K::EmWelcome), i18n::t(K::EmTipKeep));
            return Some((text, actions));
        }
        Some(match why(st) {
            Why::Starting => (i18n::t(K::EmStarting).into(), Vec::new()),
            Why::NoServer(m) => (
                format!("{}. {m}", i18n::t(K::EmNoServer)),
                vec![(i18n::t(K::EmOpenLog), "server.log")],
            ),
            Why::NoSessions => (i18n::t(K::EmNoSessions).into(), list(START)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chrome::Chrome;
    use crate::chrome::testing::{Recorder, fixture};
    use crate::ui::Input;

    fn frame(ch: &mut Chrome, st: &AppState, input: &Input) -> (Recorder, Vec<Intent>) {
        let mut p = Recorder::default();
        let l = ch.layout(Rect::new(0.0, 0.0, 1000.0, 700.0), st);
        let out = ch.draw(&mut p, input, st, &l);
        (p, out)
    }

    fn at(time: f64) -> Input {
        Input {
            time,
            ..Default::default()
        }
    }

    fn empty() -> AppState {
        let mut st = fixture();
        st.focus = None;
        st.servers.remove("build");
        st.servers.get_mut("local").unwrap().sessions.clear();
        st
    }

    #[test]
    fn an_empty_window_offers_what_to_do_next() {
        let st = empty();
        let mut ch = Chrome::default();
        let (p, _) = frame(&mut ch, &st, &at(0.0));
        assert!(p.has_text("No open sessions"));
        let pos = p.text_pos("New session").unwrap();
        assert!(ch.wants_mouse(pos, &st));
        let click = Input {
            mouse: (pos.0 + 2.0, pos.1 + 2.0),
            clicked: true,
            ..at(0.1)
        };
        let (_, out) = frame(&mut ch, &st, &click);
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::Action { name, .. } if name == "session.new")),
            "{out:?}"
        );
    }

    #[test]
    fn a_missing_server_says_why_and_a_starting_one_does_not_flash() {
        let mut st = empty();
        let mut ch = Chrome::default();
        st.servers.get_mut("local").unwrap().conn = Conn::Connecting;
        let (p, _) = frame(&mut ch, &st, &at(0.0));
        assert!(!p.has_text("Starting"));
        let (p, _) = frame(&mut ch, &st, &at(1.0));
        assert!(p.has_text("Starting"));
        st.servers.get_mut("local").unwrap().conn =
            Conn::Offline("cannot start ladybirdd: No such file".into());
        let (p, _) = frame(&mut ch, &st, &at(1.1));
        assert!(p.has_text("not running") && p.has_text("No such file"));
        let (p, _) = frame(&mut ch, &st, &at(1.2));
        assert_eq!(p.measures, 0, "still while nothing changes");
        assert!(p.has_text("Open the server log"));
    }

    #[test]
    fn the_first_window_shows_its_card_until_dismissed() {
        let st = fixture();
        let mut ch = Chrome::default();
        let (p, _) = frame(&mut ch, &st, &at(0.0));
        assert!(!p.has_text("Good to know"), "never by default");
        ch.empty.welcome = true;
        let (p, _) = frame(&mut ch, &st, &at(0.1));
        assert!(p.has_text("Good to know") && p.has_text("Split this pane"));
        ch.empty.hold = true;
        let (p, _) = frame(&mut ch, &st, &at(0.1));
        assert!(!p.has_text("Good to know") && ch.empty.rect().is_none());
        ch.empty.hold = false;
        let (p, _) = frame(&mut ch, &st, &at(0.1));
        assert!(p.has_text("Good to know"));
        let r = ch.empty.rect().unwrap();
        let click = Input {
            mouse: (r.right() - 20.0, r.y + 20.0),
            clicked: true,
            ..at(0.2)
        };
        frame(&mut ch, &st, &click);
        let (p, _) = frame(&mut ch, &st, &at(0.3));
        assert!(!p.has_text("Good to know"));
    }
}
