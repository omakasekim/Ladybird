//! What the window shows when there is no pane to show: no session left, the server still
//! starting, or no server at all. And, in the first window ever, a small card that names the few
//! things worth knowing. Every row is a button and shows its key.
//!
//! The card goes away by itself: a row leaves when its action was used, by whatever way, and the
//! card with its last row, or as soon as a program prints where it stands (app/start.rs). It
//! comes back only when somebody asks for it (`welcome.open`).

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
/// In a row: 12 px at both ends and between the words and the key.
const ROW_PAD: f32 = 36.0;
/// The card grows with its longest row, as far as `CARD_MAX`.
const CARD_W: f32 = 304.0;
const CARD_MAX: f32 = 420.0;
const CARD_PAD: f32 = 16.0;
/// Starting takes a moment: only say so when it takes longer.
const QUIET: f64 = 0.4;

/// The card's rows: what it does, and the action.
const STEPS: [(K, &str); 4] = [
    (K::EmTipPalette, "palette.open"),
    (K::EmTipSplit, "split.right"),
    (K::ActNextAgent, "agents.next"),
    (K::EmTipSettings, "settings.open"),
];

/// The row that somebody who used this action does not need any more.
fn step_of(action: &str) -> Option<usize> {
    let same = match action {
        "palette.keys" => "palette.open",
        a if a.starts_with("split.") => "split.right",
        a => a,
    };
    STEPS.iter().position(|(_, a)| *a == same)
}

/// Offered when nothing is open.
const START: &[(K, &str)] = &[
    (K::ActNewSession, "session.new"),
    (K::ActLayouts, "layouts.open"),
    (K::ActDomainTab, "domain.pick"),
    (K::EmTipPalette, "palette.open"),
];

#[derive(Default)]
pub struct EmptyView {
    /// Show the card.
    pub welcome: bool,
    /// Somebody asked for it: it stays over text until it is closed or used up.
    asked: bool,
    /// Rows whose action was used.
    used: [bool; STEPS.len()],
    /// Copy mode or quick select shows its keys in the same corner: the card waits.
    pub hold: bool,
    /// Where a notice stands: the card waits when it is in the way.
    pub notice: Option<Rect>,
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

    /// Where the card stands, if text below it makes it go.
    pub fn makes_way(&self) -> Option<Rect> {
        self.rect.filter(|_| self.welcome && !self.asked)
    }

    /// `welcome.open`: the whole card, or away with it when that is what is there.
    pub fn ask(&mut self) {
        self.asked = !(self.asked && self.welcome && self.rect.is_some());
        self.welcome = self.asked;
        self.used = Default::default();
    }

    /// An action ran: its row has done its part.
    pub fn used(&mut self, action: &str) {
        if self.welcome
            && let Some(i) = step_of(action)
        {
            self.used[i] = true;
            self.welcome = self.used.contains(&false);
        }
    }

    fn steps(&self) -> Vec<(K, &'static str)> {
        let left = STEPS.iter().zip(self.used).filter(|(_, used)| !used);
        left.map(|(s, _)| *s).collect()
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
                let y = (ws.y + ((ws.h - h) * 0.42).max(8.0)).round();
                let w = COL_W.min(ws.w - 32.0);
                let x = (ws.x + (ws.w - w) * 0.5).round();
                cx.m.draw_fit(
                    cx.p,
                    x + 12.0,
                    y,
                    i18n::t(K::EmNoSessions),
                    FONT,
                    Weight::Medium,
                    cx.t.text,
                    w - 24.0,
                );
                let col = Rect::new(x, y + 32.0, w, h - 32.0);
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

    /// The card, bottom right.
    fn draw_card(&mut self, cx: &mut Ctx, ws: Rect) {
        const HEAD: f32 = 40.0;
        const EDGE: f32 = 16.0;
        let t = cx.t;
        let steps = self.steps();
        let note = i18n::t(K::EmTipKeep);
        // All rows count, also those that have left: the card keeps its width.
        let whole = (rows_w(cx, &STEPS) + 8.0).clamp(CARD_W, CARD_MAX);
        let w = whole.min(ws.w - 2.0 * EDGE);
        let inner = w - 2.0 * CARD_PAD;
        let mut lines = cx.m.wrap(cx.p, note, FONT_SM, Weight::Regular, inner, 4);
        let body = HEAD + steps.len() as f32 * ROW;
        let height = |lines: usize| match lines {
            0 => body + 8.0,
            n => body + 8.0 + n as f32 * 16.0 + 14.0,
        };
        let mut h = height(lines.len());
        // Never in the way of a small window, unless somebody asked for it.
        if !self.asked && (ws.w < whole * 1.5 || ws.h < h * 1.5) {
            return;
        }
        if ws.h < h + 2.0 * EDGE {
            lines.clear();
            h = height(0);
        }
        let r = Rect::new(ws.right() - EDGE - w, ws.bottom() - EDGE - h, w, h).snap();
        if self.notice.is_some_and(|n| n.overlaps(r)) {
            return;
        }
        self.rect = Some(r);
        widgets::panel(cx.p, r, t);
        let lh = cx.m.line_h(cx.p, FONT, Weight::Medium);
        let head = Rect::new(r.x + CARD_PAD, r.y + 8.0, w - 2.0 * CARD_PAD, 28.0);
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
        let col = Rect::new(r.x + 4.0, r.y + HEAD, r.w - 8.0, body - HEAD);
        rows(cx, col, &steps);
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

/// The key of an action as it is shown; nothing if it has none.
fn key_of(cx: &Ctx, action: &str, out: &mut String) {
    out.clear();
    if let Some(b) = data::binding_for(cx.state, action, &Value::Null) {
        data::format_keys(b, out);
    }
}

/// How wide action rows have to be for all their words. On Linux the keys are words, too.
fn rows_w(cx: &mut Ctx, list: &[(K, &str)]) -> f32 {
    let mut keys = String::new();
    list.iter().fold(0.0, |widest: f32, (k, action)| {
        key_of(cx, action, &mut keys);
        let label = cx.m.width(cx.p, i18n::t(*k), FONT, Weight::Regular).ceil();
        widest.max(label + widgets::key_hint_w(cx.p, cx.m, &keys) + ROW_PAD)
    })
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
        key_of(cx, action, &mut keys);
        let kw = widgets::key_hint(cx.p, cx.m, r.right() - 12.0, r.y + ROW * 0.5, &keys, t);
        cx.m.draw_fit(
            cx.p,
            r.x + 12.0,
            r.center_v(lh),
            i18n::t(*k),
            FONT,
            Weight::Regular,
            t.text_muted,
            r.w - ROW_PAD - kw,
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
            let mut actions: Vec<_> = list(&self.steps());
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
        let title = p.text_pos("No open sessions").expect("the title");
        let pos = p.text_pos("New session").unwrap();
        assert_eq!(title.0, pos.0, "title and rows start on one line");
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

    /// Is the card there, and its rows from the top.
    fn card(ch: &mut Chrome, st: &AppState) -> (bool, Vec<&'static str>) {
        let (p, _) = frame(ch, st, &at(0.1));
        let mut rows: Vec<_> = STEPS
            .iter()
            .filter_map(|(k, _)| Some((p.text_pos(i18n::t(*k))?.1, i18n::t(*k))))
            .collect();
        rows.sort_by(|a, b| a.0.total_cmp(&b.0));
        let shown = p.has_text("Getting started");
        assert_eq!(shown, ch.empty.rect().is_some());
        (shown, rows.into_iter().map(|(_, s)| s).collect())
    }

    #[test]
    fn the_first_window_shows_its_card_until_dismissed() {
        let st = fixture();
        let mut ch = Chrome::default();
        assert!(!card(&mut ch, &st).0, "never by default");
        ch.empty.welcome = true;
        let all = [
            "Find any action or setting",
            "Split this pane",
            "Go to waiting agent",
            "Change theme, font or language",
        ];
        assert_eq!(card(&mut ch, &st), (true, all.to_vec()));
        // Something else needs the corner: it waits.
        ch.empty.hold = true;
        assert!(!card(&mut ch, &st).0);
        ch.empty.hold = false;
        assert!(card(&mut ch, &st).0);
        let r = ch.empty.rect().unwrap();
        ch.empty.notice = Some(Rect::new(r.x + 40.0, r.bottom() - 20.0, 200.0, 40.0));
        assert!(!card(&mut ch, &st).0);
        ch.empty.notice = Some(Rect::new(r.x - 200.0, r.y, 180.0, 40.0));
        assert!(card(&mut ch, &st).0);
        let click = Input {
            mouse: (r.right() - 20.0, r.y + 20.0),
            clicked: true,
            ..at(0.2)
        };
        frame(&mut ch, &st, &click);
        assert!(!card(&mut ch, &st).0);
    }

    #[test]
    fn a_long_key_widens_the_card_instead_of_cutting_its_words() {
        // Too long for the usual width, but not for the widest card. Elsewhere than on a Mac keys are words.
        let keys = if cfg!(target_os = "macos") {
            "ctrl+a ctrl+alt+shift+cmd+,"
        } else {
            "ctrl+alt+shift+f12"
        };
        let mut st = fixture();
        let keymap = &mut st.config.as_mut().unwrap().keymap;
        keymap.retain(|b| b.action != "settings.open");
        keymap.push(lb_proto::Binding {
            keys: keys.into(),
            action: "settings.open".into(),
            args: Value::Null,
        });
        let mut ch = Chrome::default();
        ch.empty.welcome = true;
        assert_eq!(card(&mut ch, &st).1.len(), STEPS.len());
        let wide = ch.empty.rect().unwrap();
        assert!(wide.w > CARD_W && wide.w <= CARD_MAX, "{wide:?}");
        // The row with the long key leaves: the others stay where they are.
        ch.empty.used("settings.open");
        assert_eq!(card(&mut ch, &st).1.len(), STEPS.len() - 1);
        let r = ch.empty.rect().unwrap();
        assert_eq!((r.x, r.w), (wide.x, wide.w));
    }

    #[test]
    fn a_notice_stands_beside_the_card() {
        let st = fixture();
        let mut ch = Chrome::default();
        ch.empty.welcome = true;
        let long = "a notice of several words that needs most of its room ".repeat(2);
        ch.toast.note(long);
        for (w, beside) in [(1000.0, true), (700.0, false)] {
            let win = Rect::new(0.0, 0.0, w, 700.0);
            for time in [0.1, 0.2] {
                let l = ch.layout(win, &st);
                let hold = ch.toast.rect();
                ch.empty.notice = hold;
                ch.draw(&mut Recorder::default(), &at(time), &st, &l);
            }
            let notice = ch.toast.rect().unwrap();
            assert!(notice.x >= 0.0 && notice.right() <= w);
            match ch.empty.rect() {
                Some(card) => assert!(beside && !card.overlaps(notice), "{card:?} {notice:?}"),
                // No room for both: the card waits, and the notice is in the middle.
                None => assert!(!beside && (notice.x - (w - notice.w) / 2.0).abs() <= 1.0),
            }
        }
    }

    #[test]
    fn a_row_leaves_with_its_first_use_and_the_card_with_the_last_row() {
        let st = fixture();
        let mut ch = Chrome::default();
        ch.empty.used("split.right");
        ch.empty.welcome = true;
        assert_eq!(card(&mut ch, &st).1.len(), 4);
        let tall = ch.empty.rect().unwrap();
        // Any way to split is a way to split; an action without a row changes nothing.
        ch.empty.used("split.below");
        ch.empty.used("tab.new");
        let (_, rows) = card(&mut ch, &st);
        assert!(rows.len() == 3 && !rows.contains(&"Split this pane"));
        let short = ch.empty.rect().unwrap();
        assert_eq!((short.h, short.bottom()), (tall.h - ROW, tall.bottom()));
        ch.empty.used("palette.keys");
        ch.empty.used("agents.next");
        assert_eq!(card(&mut ch, &st).1, ["Change theme, font or language"]);
        ch.empty.used("settings.open");
        assert!(!card(&mut ch, &st).0);
    }

    #[test]
    fn asked_for_the_card_is_whole_and_stays_over_text() {
        let st = fixture();
        let mut ch = Chrome::default();
        ch.empty.welcome = true;
        card(&mut ch, &st);
        assert!(ch.empty.makes_way().is_some());
        ch.empty.used("split.right");
        ch.empty.ask();
        assert_eq!(card(&mut ch, &st).1.len(), 4);
        assert_eq!(ch.empty.makes_way(), None);
        // Again: away with it, and back.
        ch.empty.ask();
        assert!(!card(&mut ch, &st).0);
        ch.empty.ask();
        assert!(card(&mut ch, &st).0);
        // A small window shows it only to somebody who asked, and all of it is inside.
        for (w, h) in [(400.0, 260.0), (280.0, 240.0)] {
            let win = Rect::new(0.0, 0.0, w, h);
            for asked in [false, true] {
                ch.empty.asked = asked;
                let l = ch.layout(win, &st);
                ch.draw(&mut Recorder::default(), &at(0.3), &st, &l);
                let r = ch.empty.rect();
                assert_eq!(r.is_some(), asked, "{w} x {h}");
                if let Some(r) = r {
                    let ws = l.workspace;
                    assert!(r.x >= ws.x && r.right() <= ws.right(), "{r:?} in {ws:?}");
                    assert!(r.y >= ws.y && r.bottom() <= ws.bottom(), "{r:?} in {ws:?}");
                }
            }
        }
    }
}
