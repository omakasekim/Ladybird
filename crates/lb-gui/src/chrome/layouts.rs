//! The layout picker (`layouts.open`): the workspace layouts of the focused pane's server
//! (`lb layout`, docs/sessions.md), a drawing of the splits of the selected one, and what
//! opening it does, in words: how many commands it runs, or that it only shows them, or that
//! its session is already open. Save the current session, rename and delete from the row of
//! buttons at the bottom.
//!
//! Keyboard: type to filter, Up / Down select, Enter does the main button, Tab reaches the
//! others, Esc goes back one step.

use super::Ctx;
use super::data;
use super::fuzzy::Matcher;
use super::style::*;
use super::widgets::{self, ButtonKind, Edit, ListState, TextInput, hit};
use crate::i18n::{self, K};
use crate::model::{AppState, Intent, LayoutItem, LayoutNode, LayoutOp, LayoutShape, Overlay};
use crate::theme::with_alpha;
use crate::ui::{Icon, Input, Key, Rect, Weight};

const W: f32 = 680.0;
const LIST_W: f32 = 296.0;
/// Narrower panels show the list alone.
const PREVIEW_MIN: f32 = 520.0;
const ROW: f32 = 44.0;
const ROWS: usize = 6;
const INPUT_ROW: f32 = 48.0;
const BTN_H: f32 = 28.0;
const PAD: f32 = 16.0;
/// Tabs drawn in the preview.
const THUMBS: usize = 4;

#[derive(Clone, Debug, Default, PartialEq)]
enum Mode {
    #[default]
    List,
    Save,
    Rename(String),
}

/// A button of the panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Btn {
    /// Open as the layout says.
    Open,
    /// Open with every command started (true) or none (false).
    OpenWith(bool),
    /// "Save session as layout…".
    New,
    Rename,
    Delete,
    /// Yes to "Delete …?".
    DeleteYes,
    Cancel,
    /// The name is typed: save or rename.
    Submit,
}

/// The open picker for the accessibility tree.
#[derive(Clone, Debug)]
pub struct Snap {
    pub title: &'static str,
    pub panel: Rect,
    /// The text field: label and text.
    pub field: (&'static str, String),
    /// Rows as (name, detail); empty while a name is typed.
    pub items: Vec<(String, String)>,
    pub selected: usize,
    /// What the main button does, an error, or the open question.
    pub status: String,
    pub buttons: Vec<(String, Btn)>,
    /// The button with the keyboard (else the field).
    pub on: Option<usize>,
}

/// Requests from assistive tech, done on the next frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    Press(Btn),
    Select(usize),
}

#[derive(Default)]
pub struct LayoutsPicker {
    mode: Mode,
    filter: TextInput,
    name: TextInput,
    list: ListState,
    matcher: Matcher,
    /// Items shown, best match first: (index, score).
    ranked: Vec<(u32, i32)>,
    /// What `ranked` was made from.
    sig: Option<(u64, String)>,
    /// The focused button; None: the field and the list.
    on: Option<usize>,
    /// Asked "Delete …?".
    deleting: Option<String>,
    /// Why the typed name does not work.
    problem: Option<String>,
    /// The name the user was told exists: saving again replaces it.
    replace: Option<String>,
    /// Select this one once it is listed.
    want: Option<String>,
    /// Open in this mode.
    start: Option<Mode>,
    panel: Rect,
    buttons: Vec<(Btn, String)>,
    asked: Vec<Ask>,
}

fn plural(one: K, many: K, n: usize) -> String {
    i18n::f(if n == 1 { one } else { many }, &[&n.to_string()])
}

/// "2 tabs · 3 panes · saved 2h ago" / "… · init.lua".
fn detail(it: &LayoutItem, now: u64) -> String {
    if let Some(e) = &it.error {
        return e.clone();
    }
    let mut s = format!(
        "{} · {}",
        plural(K::TabsOne, K::TabsMany, it.tabs),
        plural(K::PanesOne, K::PanesMany, it.panes)
    );
    if !it.saved {
        s.push_str(" · init.lua");
    } else if let Some(at) = it.saved_at {
        s.push_str(" · ");
        s.push_str(&i18n::f(K::LySaved, &[&data::ago_phrase(now, at)]));
    }
    s
}

/// 1-64 of `A-Z a-z 0-9 . _ -`, not starting with a dot (lb-config layout.rs `valid_name`).
fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && !s.starts_with('.')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// A layout name made from a session name.
fn name_from(session: &str) -> String {
    let mut out = String::new();
    for c in session.trim().chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let s: String = out.trim_matches(['-', '.']).chars().take(64).collect();
    if s.is_empty() { "layout".into() } else { s }
}

/// Is a session of this name open on the layout's server?
fn session_open(st: &AppState, it: &LayoutItem) -> bool {
    st.servers
        .get(&st.layouts.server)
        .is_some_and(|sv| sv.sessions.iter().any(|s| s.name == it.session()))
}

/// The server answered, and there is no layout.
fn none_yet(st: &AppState) -> bool {
    st.layouts.items.is_empty() && !st.layouts.loading && st.layouts.error.is_none()
}

/// What opening the layout does, and the buttons for it (the main one last).
fn plan(st: &AppState, it: &LayoutItem) -> (String, Vec<(Btn, K)>) {
    if let Some(e) = &it.error {
        return (e.clone(), Vec::new());
    }
    if session_open(st, it) {
        let s = i18n::f(K::LyThere, &[it.session()]);
        return (s, vec![(Btn::Open, K::LyGo)]);
    }
    let (runs, could) = it.shape.as_ref().map_or((0, 0), LayoutShape::commands);
    if it.shape.is_none() {
        // The details are on their way; opening does what the layout says.
        return (String::new(), vec![(Btn::Open, K::LyOpen)]);
    }
    match (runs, could) {
        (0, 0) => (i18n::t(K::LyPlain).into(), vec![(Btn::Open, K::LyOpen)]),
        (0, _) => (
            i18n::t(K::LyQuiet).into(),
            vec![(Btn::OpenWith(true), K::LyOpenRun), (Btn::Open, K::LyOpen)],
        ),
        (n, _) => (
            plural(K::LyRunsOne, K::LyRuns, n),
            vec![
                (Btn::OpenWith(false), K::LyNoRun),
                (Btn::Open, K::LyOpenRun),
            ],
        ),
    }
}

impl LayoutsPicker {
    /// Open on "save this session" instead of the list.
    pub fn start_save(&mut self) {
        self.start = Some(Mode::Save);
    }

    /// Open with this layout selected.
    pub fn start_on(&mut self, name: &str) {
        self.want = Some(name.to_owned());
    }

    /// The server saved or renamed it: back to the list, on it.
    pub fn saved(&mut self, name: &str) {
        self.mode = Mode::List;
        self.filter.clear();
        self.on = None;
        self.want = Some(name.to_owned());
        self.sig = None;
    }

    pub fn ask(&mut self, a: Ask) {
        self.asked.push(a);
    }

    /// Text typed by assistive tech into the panel's field.
    pub fn set_text(&mut self, s: &str) {
        match self.mode {
            Mode::List => self.filter.set(s),
            _ => self.name.set(s),
        }
    }

    fn open(&mut self) {
        *self = LayoutsPicker {
            start: self.start.take(),
            want: self.want.take(),
            asked: std::mem::take(&mut self.asked),
            ..Default::default()
        };
    }

    fn switch(&mut self, st: &AppState, m: Mode) {
        self.problem = None;
        self.replace = None;
        self.deleting = None;
        self.on = None;
        let text = match &m {
            Mode::List => String::new(),
            Mode::Save => data::focused_session(st)
                .map(|(_, s)| name_from(&s.name))
                .unwrap_or_else(|| "layout".into()),
            Mode::Rename(n) => n.clone(),
        };
        self.name = TextInput::with_text(&text);
        self.name.select_all();
        self.mode = m;
    }

    fn rank(&mut self, st: &AppState) {
        let sig = (st.layouts.generation, self.filter.text.clone());
        if self.sig.as_ref() != Some(&sig) {
            let keep = self.selected(st).map(|i| i.name.clone());
            self.matcher.set_query(&self.filter.text);
            self.matcher.rank(
                st.layouts.items.iter().map(|i| i.name.as_str()),
                &mut self.ranked,
            );
            let typed = self.sig.as_ref().is_some_and(|s| s.1 != sig.1);
            self.sig = Some(sig);
            let at = |n: &String| {
                self.ranked
                    .iter()
                    .position(|(i, _)| st.layouts.items[*i as usize].name == *n)
            };
            let sel = if typed {
                None
            } else {
                keep.as_ref().and_then(at)
            };
            self.list.selected = sel.unwrap_or(0);
            if typed {
                self.list.top = 0;
            }
        }
        if let Some(w) = &self.want
            && let Some(i) = self
                .ranked
                .iter()
                .position(|(i, _)| st.layouts.items[*i as usize].name == *w)
        {
            self.list.selected = i;
            self.want = None;
        }
    }

    fn selected<'a>(&self, st: &'a AppState) -> Option<&'a LayoutItem> {
        let (i, _) = self.ranked.get(self.list.selected)?;
        st.layouts.items.get(*i as usize)
    }

    /// The sentence above the buttons (and whether it is a problem), and the buttons.
    fn footer(&self, st: &AppState) -> (String, bool, Vec<(Btn, K)>) {
        if self.mode != Mode::List {
            let (hint, bad) = match (&self.problem, &st.layouts.error) {
                (Some(p), _) => (p.clone(), true),
                (None, Some(e)) => (e.clone(), true),
                _ if self.mode == Mode::Save => (i18n::t(K::LySaveHint).into(), false),
                _ => (String::new(), false),
            };
            let go = match &self.mode {
                Mode::Save if self.replace.as_deref() == Some(self.name.text.trim()) => {
                    K::LyReplace
                }
                Mode::Save => K::LySave,
                _ => K::LyRename,
            };
            return (hint, bad, vec![(Btn::Cancel, K::Cancel), (Btn::Submit, go)]);
        }
        if let Some(n) = &self.deleting {
            let q = i18n::f(K::LyDeleteAsk, &[n]);
            let b = vec![(Btn::Cancel, K::Cancel), (Btn::DeleteYes, K::LyDelete)];
            return (q, false, b);
        }
        let mut buttons = vec![(Btn::New, K::ActSaveLayout)];
        if data::focused_session(st).is_none() {
            buttons.clear();
        }
        let (mut text, mut bad) = (String::new(), false);
        if let Some(it) = self.selected(st) {
            let (t, main) = plan(st, it);
            (text, bad) = (t, it.error.is_some());
            if it.saved {
                buttons.push((Btn::Delete, K::LyDelete));
                if it.error.is_none() {
                    buttons.push((Btn::Rename, K::LyRename));
                }
            }
            buttons.extend(main);
        }
        if let Some(e) = &st.layouts.error {
            (text, bad) = (e.clone(), true);
        }
        (text, bad, buttons)
    }

    fn submit(&mut self, cx: &mut Ctx) {
        let name = self.name.text.trim().to_owned();
        if !valid_name(&name) {
            self.problem = Some(i18n::t(K::LyBadName).into());
            return;
        }
        let there = cx.state.layouts.items.iter().find(|i| i.name == name);
        if there.is_some_and(|i| !i.saved) {
            self.problem = Some(i18n::f(K::LyInConfig, &[&name]));
            return;
        }
        let op = match &self.mode {
            Mode::Rename(from) if *from == name => {
                self.switch(cx.state, Mode::List);
                return;
            }
            Mode::Rename(from) => {
                if there.is_some() {
                    self.problem = Some(i18n::f(K::LyTakenRename, &[&name]));
                    return;
                }
                LayoutOp::Rename {
                    name: from.clone(),
                    to: name,
                }
            }
            _ => {
                let force = self.replace.as_deref() == Some(name.as_str());
                if there.is_some() && !force {
                    self.problem = Some(i18n::f(K::LyTaken, &[&name]));
                    self.replace = Some(name);
                    return;
                }
                LayoutOp::Save { name, force }
            }
        };
        cx.out.push(Intent::Layout(op));
    }

    fn press(&mut self, cx: &mut Ctx, b: Btn) {
        let name = self.selected(cx.state).map(|i| i.name.clone());
        let load = |run| {
            name.clone()
                .map(|name| Intent::Layout(LayoutOp::Load { name, run }))
        };
        match b {
            Btn::Open => cx.out.extend(load(None)),
            Btn::OpenWith(run) => cx.out.extend(load(Some(run))),
            Btn::New => self.switch(cx.state, Mode::Save),
            Btn::Rename => {
                if let Some(n) = name {
                    self.switch(cx.state, Mode::Rename(n));
                }
            }
            Btn::Delete => {
                self.deleting = name;
                // The safe answer first.
                self.on = Some(0);
            }
            Btn::DeleteYes => {
                if let Some(name) = self.deleting.take() {
                    cx.out.push(Intent::Layout(LayoutOp::Delete { name }));
                }
                self.on = None;
            }
            Btn::Cancel => self.back(cx),
            Btn::Submit => self.submit(cx),
        }
    }

    /// Esc: one step back.
    fn back(&mut self, cx: &mut Ctx) {
        if self.deleting.take().is_some() {
            self.on = None;
        } else if self.mode != Mode::List {
            self.switch(cx.state, Mode::List);
        } else if !self.filter.text.is_empty() {
            self.filter.clear();
            self.on = None;
        } else {
            cx.close(Overlay::Layouts);
        }
    }

    fn keys(&mut self, cx: &mut Ctx, rows: usize) {
        if !cx.keys {
            return;
        }
        if cx.escape() {
            self.back(cx);
            return;
        }
        let input = cx.input;
        let (_, _, buttons) = self.footer(cx.state);
        let n = buttons.len();
        let mut rest = Input {
            keys: Vec::new(),
            ..input.clone()
        };
        for k in &input.keys {
            match (k, self.on) {
                (Key::Tab, at) if n > 0 => {
                    self.on = match (at, input.mods.shift) {
                        (None, false) => Some(0),
                        (None, true) => Some(n - 1),
                        (Some(i), false) => (i + 1 < n).then_some(i + 1),
                        (Some(i), true) => i.checked_sub(1),
                    };
                    // A question keeps the keyboard on its two answers.
                    if self.deleting.is_some() && self.on.is_none() {
                        self.on = Some(if input.mods.shift { n - 1 } else { 0 });
                    }
                }
                (Key::Left, Some(i)) => self.on = Some(i.saturating_sub(1)),
                (Key::Right, Some(i)) => self.on = Some((i + 1).min(n.saturating_sub(1))),
                (Key::Enter, Some(i)) => {
                    if let Some((b, _)) = buttons.get(i) {
                        self.press(cx, *b);
                    }
                    return;
                }
                (Key::Up | Key::Down, Some(_)) if self.deleting.is_none() => {
                    self.on = None;
                    rest.keys.push(k.clone());
                }
                _ => rest.keys.push(k.clone()),
            }
        }
        if let Some(i) = self.on {
            if input.text == " " {
                if let Some((b, _)) = buttons.get(i) {
                    self.press(cx, *b);
                }
            } else if !input.text.is_empty() && self.deleting.is_none() {
                self.on = None;
            } else {
                return;
            }
            if input.text == " " {
                return;
            }
        }
        if self.mode != Mode::List {
            match self.name.handle(&rest) {
                Edit::Submit => self.submit(cx),
                Edit::Changed => self.problem = None,
                _ => {}
            }
            return;
        }
        match self.filter.handle(&rest) {
            Edit::Submit => {
                if let Some((b, _)) = buttons.last().filter(|(b, _)| *b != Btn::New) {
                    self.press(cx, *b);
                }
            }
            Edit::Changed => self.rank(cx.state),
            _ => {
                rest.keys.retain(|k| *k != Key::Enter);
                self.list.handle_keys(&rest, self.ranked.len(), rows);
            }
        }
    }

    pub fn draw(&mut self, cx: &mut Ctx, opened: bool) {
        if opened {
            self.open();
        }
        if let Some(m) = self.start.take() {
            self.switch(cx.state, m);
        }
        self.rank(cx.state);
        for a in std::mem::take(&mut self.asked) {
            match a {
                Ask::Press(b) => self.press(cx, b),
                Ask::Select(i) => self.list.selected = i,
            }
        }
        let win = cx.window;
        let w = W.min(win.w - 48.0).max(200.0);
        let top = (win.y + (win.h * 0.14).clamp(44.0, 120.0)).round();
        let room = win.bottom() - top - 12.0;
        let wide = w >= PREVIEW_MIN;
        // Before the keys: how many rows the last footer leaves.
        let foot = self.foot_h(cx, w);
        let list_h = (room - INPUT_ROW - HAIRLINE - foot - 8.0).max(ROW);
        let rows = ((list_h / ROW).floor() as usize).clamp(1, ROWS);
        self.keys(cx, rows);
        self.rank(cx.state);
        let foot = self.foot_h(cx, w);
        let typing = self.mode != Mode::List;
        let body = if typing {
            0.0
        } else if none_yet(cx.state) {
            // One sentence: no room kept for a list and a drawing.
            let max = w - 2.0 * PAD;
            let s = i18n::t(K::LyEmpty);
            let n = cx.m.wrap(cx.p, s, FONT, Weight::Regular, max, 3).len();
            28.0 + n as f32 * 20.0
        } else {
            rows as f32 * ROW + 8.0
        };
        let head = if typing { 36.0 } else { 0.0 };
        let h = head + INPUT_ROW + HAIRLINE + body + foot;
        let r = Rect::new((win.x + (win.w - w) * 0.5).round(), top, w.round(), h);
        self.panel = r;
        let t = cx.t;
        widgets::panel(cx.p, r, t);
        let mut y = r.y;
        if typing {
            let title = match &self.mode {
                Mode::Rename(n) => i18n::f(K::LyRenameTitle, &[n]),
                _ => i18n::t(K::LySaveTitle).into(),
            };
            cx.m.draw_fit(
                cx.p,
                r.x + PAD,
                y + 14.0,
                &title,
                FONT,
                Weight::Medium,
                t.text,
                w - 2.0 * PAD,
            );
            y += head;
        }
        let ir = Rect::new(r.x, y, r.w, INPUT_ROW);
        let on_field = self.on.is_none();
        if typing {
            let f = Rect::new(ir.x + PAD, ir.y + 8.0, ir.w - 2.0 * PAD, 32.0);
            let ph = i18n::t(K::LyName);
            if widgets::input_box(cx.p, cx.m, cx.input, f, &mut self.name, t, ph, on_field) {
                self.on = None;
            }
        } else {
            let icon = Rect::new(ir.x + PAD, ir.center_v(ICON), ICON, ICON);
            cx.p.icon(icon, Icon::Search, t.text_faint);
            let f = Rect::new(ir.x + 40.0, ir.y, ir.w - 56.0, ir.h);
            let ph = i18n::t(K::LyPlaceholder);
            self.filter
                .draw(cx.p, cx.m, cx.input, f, t, ph, on_field, FONT_LG);
        }
        y += INPUT_ROW;
        if !typing {
            cx.p.rect(Rect::new(r.x, y, r.w, HAIRLINE), 0.0, t.hairline);
            y += HAIRLINE;
            let area = Rect::new(r.x, y, r.w, body);
            self.draw_list(cx, area, wide, rows);
            y += body;
            cx.p.rect(Rect::new(r.x, y, r.w, HAIRLINE), 0.0, t.hairline);
        }
        let pressed = self.draw_footer(cx, Rect::new(r.x, y, r.w, foot));
        if let Some(b) = pressed {
            self.press(cx, b);
        } else if cx.input.clicked && !r.contains(cx.input.mouse) {
            cx.close(Overlay::Layouts);
        }
    }

    fn draw_list(&mut self, cx: &mut Ctx, area: Rect, wide: bool, rows: usize) {
        let t = cx.t;
        let st = cx.state;
        let lw = if wide { LIST_W } else { area.w };
        let n = self.ranked.len();
        if n == 0 {
            let msg = if !self.filter.text.trim().is_empty() {
                K::NoMatches
            } else if st.layouts.loading {
                K::LyLoading
            } else if st.layouts.error.is_some() {
                // The footer says what is wrong.
                return;
            } else {
                K::LyEmpty
            };
            let msg = i18n::t(msg);
            let max = area.w - 2.0 * PAD;
            for (i, (a, b)) in
                cx.m.wrap(cx.p, msg, FONT, Weight::Regular, max, 3)
                    .into_iter()
                    .enumerate()
            {
                cx.m.draw_fit(
                    cx.p,
                    area.x + PAD,
                    area.y + 14.0 + i as f32 * 20.0,
                    &msg[a..b],
                    FONT,
                    Weight::Regular,
                    t.text_muted,
                    max,
                );
            }
            return;
        }
        let list = Rect::new(area.x, area.y + 4.0, lw, area.h - 8.0);
        if list.contains(cx.input.mouse) && cx.input.scroll != 0.0 {
            self.list.scroll(wheel_px(cx.input.scroll) / ROW, n, rows);
        }
        self.list.clamp(n, rows);
        let lh = cx.m.line_h(cx.p, FONT, Weight::Regular);
        cx.p.push_clip(list);
        for row in 0..rows {
            let at = self.list.top + row;
            let Some(it) = self
                .ranked
                .get(at)
                .and_then(|(i, _)| st.layouts.items.get(*i as usize))
            else {
                break;
            };
            let r = Rect::new(
                list.x + 8.0,
                list.y + row as f32 * ROW,
                lw - if wide { 12.0 } else { 16.0 },
                ROW,
            );
            let h = hit(cx.input, r);
            if at == self.list.selected {
                cx.p.rect(r, RADIUS_SM, t.selected);
            } else if h.hover {
                cx.p.rect(r, RADIUS_SM, t.hover);
            }
            if h.clicked {
                self.list.selected = at;
                self.deleting = None;
                self.on = None;
            }
            let max = r.w - 20.0;
            cx.m.draw_fit(
                cx.p,
                r.x + 12.0,
                r.y + 5.0,
                &it.name,
                FONT,
                Weight::Regular,
                t.text,
                max,
            );
            cx.m.draw_fit(
                cx.p,
                r.x + 12.0,
                r.y + 5.0 + lh.ceil() + 1.0,
                &detail(it, st.now),
                FONT_SM,
                Weight::Regular,
                if it.error.is_some() {
                    t.failed
                } else {
                    t.text_muted
                },
                max,
            );
        }
        cx.p.pop_clip();
        if self.list.top > 0 {
            widgets::row_fade(cx.p, list.inset(HAIRLINE, 0.0), false, t.surface);
        }
        if self.list.top + rows < n {
            widgets::row_fade(cx.p, list.inset(HAIRLINE, 0.0), true, t.surface);
        }
        if wide {
            let x = area.x + lw + 4.0;
            let line = Rect::new(x, area.y, HAIRLINE, area.h);
            cx.p.rect(line, 0.0, t.hairline);
            if let Some(shape) = self.selected(st).and_then(|i| i.shape.as_ref()) {
                let r = Rect::new(x, area.y, area.right() - x, area.h).inset(PAD, PAD);
                draw_shape(cx, r, shape);
            }
        }
    }

    fn label_w(cx: &mut Ctx, label: &str) -> f32 {
        (cx.m.width(cx.p, label, FONT, Weight::Medium) + 24.0).round()
    }

    /// Lines of buttons that fit `w`: indices, first line first.
    fn lines(cx: &mut Ctx, buttons: &[(Btn, K)], w: f32) -> Vec<Vec<(usize, f32)>> {
        let max = w - 2.0 * PAD;
        let mut out: Vec<Vec<(usize, f32)>> = Vec::new();
        let mut x = f32::MAX;
        for (i, (_, k)) in buttons.iter().enumerate() {
            let bw = Self::label_w(cx, i18n::t(*k)).min(max);
            if x + 8.0 + bw > max {
                out.push(Vec::new());
                x = -8.0;
            }
            x += 8.0 + bw;
            if let Some(l) = out.last_mut() {
                l.push((i, bw));
            }
        }
        out
    }

    fn foot_h(&self, cx: &mut Ctx, w: f32) -> f32 {
        let (text, _, buttons) = self.footer(cx.state);
        let lines = Self::lines(cx, &buttons, w).len() as f32;
        let max = w - 2.0 * PAD;
        let n =
            cx.m.wrap(cx.p, &text, FONT_SM, Weight::Regular, max, 2)
                .len() as f32;
        12.0 + self.text_h(cx.state, n) + lines * (BTN_H + 8.0) + 4.0
    }

    /// Height of the footer's sentence with the gap below. It keeps its line while details
    /// load, so nothing jumps; there are none while a name is typed.
    fn text_h(&self, st: &AppState, lines: f32) -> f32 {
        if lines == 0.0 && (none_yet(st) || self.mode != Mode::List) {
            0.0
        } else {
            lines.max(1.0) * 16.0 + 8.0
        }
    }

    fn draw_footer(&mut self, cx: &mut Ctx, r: Rect) -> Option<Btn> {
        let t = cx.t;
        let (text, bad, buttons) = self.footer(cx.state);
        let max = r.w - 2.0 * PAD;
        let mut y = r.y + 12.0;
        let wrapped = cx.m.wrap(cx.p, &text, FONT_SM, Weight::Regular, max, 2);
        let n = wrapped.len() as f32;
        for (i, (a, b)) in wrapped.into_iter().enumerate() {
            cx.m.draw_fit(
                cx.p,
                r.x + PAD,
                y + i as f32 * 16.0,
                &text[a..b],
                FONT_SM,
                Weight::Regular,
                if bad { t.failed } else { t.text_muted },
                max,
            );
        }
        y += self.text_h(cx.state, n);
        let last = buttons.len().saturating_sub(1);
        let mut out = None;
        self.buttons.clear();
        for line in Self::lines(cx, &buttons, r.w) {
            let total: f32 =
                line.iter().map(|(_, w)| w).sum::<f32>() + 8.0 * (line.len() as f32 - 1.0);
            let mut x = r.right() - PAD - total;
            for (i, bw) in line {
                let (b, k) = buttons[i];
                // "Save session as layout…" is about the session, not the selected row.
                if b == Btn::New {
                    x = r.x + PAD - 12.0;
                }
                let br = Rect::new(x.round(), y, bw, BTN_H);
                let kind = match b {
                    Btn::New => ButtonKind::Ghost,
                    _ if i == last => ButtonKind::Primary,
                    _ => ButtonKind::Secondary,
                };
                if widgets::button(cx.p, cx.m, cx.input, br, i18n::t(k), kind, t) {
                    out = Some(b);
                }
                if self.on == Some(i) {
                    widgets::focus_ring(cx.p, br, RADIUS_SM, t);
                }
                if b == Btn::New {
                    x = r.right() - PAD - total + bw;
                } else {
                    x += bw;
                }
                x += 8.0;
            }
            y += BTN_H + 8.0;
        }
        self.buttons
            .extend(buttons.iter().map(|(b, k)| (*b, i18n::t(*k).to_owned())));
        out
    }

    pub fn a11y_view(&self, st: &AppState) -> Snap {
        let list = self.mode == Mode::List;
        Snap {
            title: i18n::t(match self.mode {
                Mode::List => K::ActLayouts,
                Mode::Save => K::LySaveTitle,
                Mode::Rename(_) => K::LyRename,
            }),
            panel: self.panel,
            field: if list {
                (i18n::t(K::LyPlaceholder), self.filter.text.clone())
            } else {
                (i18n::t(K::LyName), self.name.text.clone())
            },
            items: self
                .ranked
                .iter()
                .filter(|_| list)
                .filter_map(|(i, _)| st.layouts.items.get(*i as usize))
                .map(|i| (i.name.clone(), detail(i, st.now)))
                .collect(),
            selected: self.list.selected,
            status: self.footer(st).0,
            buttons: self.buttons.iter().map(|(b, s)| (s.clone(), *b)).collect(),
            on: self.on,
        }
    }
}

/// The tabs of a layout as small windows: one large, or up to four in a grid.
fn draw_shape(cx: &mut Ctx, r: Rect, s: &LayoutShape) {
    let t = cx.t;
    let shown = s.tabs.len().min(THUMBS);
    if shown == 0 {
        return;
    }
    let more = s.tabs.len() - shown;
    let cols = if shown == 1 { 1 } else { 2 };
    let lines = shown.div_ceil(cols);
    let foot = if more > 0 { 20.0 } else { 0.0 };
    let gap = 12.0;
    let w = ((r.w - gap * (cols as f32 - 1.0)) / cols as f32).floor();
    let h = ((r.h - foot - gap * (lines as f32 - 1.0)) / lines as f32).floor();
    for (i, (title, node)) in s.tabs.iter().take(shown).enumerate() {
        let cell = Rect::new(
            r.x + (i % cols) as f32 * (w + gap),
            r.y + (i / cols) as f32 * (h + gap),
            w,
            h,
        );
        let mut inner = cell;
        // A lone tab without a title needs no caption.
        if !title.is_empty() || s.tabs.len() > 1 {
            let n = (i + 1).to_string();
            let label = if title.is_empty() { &n } else { title };
            cx.m.draw_fit(
                cx.p,
                cell.x,
                cell.y,
                label,
                FONT_XS,
                Weight::Medium,
                t.text_muted,
                cell.w,
            );
            inner = Rect::new(cell.x, cell.y + 18.0, cell.w, (cell.h - 18.0).max(0.0));
        }
        cx.p.rect(inner, 4.0, t.bg);
        cx.p.push_clip(inner);
        draw_node(cx, inner, node);
        cx.p.pop_clip();
        cx.p.border(inner, 4.0, HAIRLINE, t.hairline);
    }
    if more > 0 {
        let s = i18n::f(K::LyMoreTabs, &[&more.to_string()]);
        cx.m.draw_fit(
            cx.p,
            r.x,
            r.bottom() - 14.0,
            &s,
            FONT_XS,
            Weight::Regular,
            t.text_muted,
            r.w,
        );
    }
}

fn draw_node(cx: &mut Ctx, r: Rect, n: &LayoutNode) {
    let t = cx.t;
    match n {
        LayoutNode::Split {
            row,
            ratios,
            children,
        } => {
            let sum: f32 = ratios.iter().sum();
            let len = if *row { r.w } else { r.h };
            let mut at = 0.0;
            for (i, (c, k)) in children.iter().zip(ratios).enumerate() {
                let size = len * k / sum;
                let part = if *row {
                    Rect::new(r.x + at, r.y, size, r.h)
                } else {
                    Rect::new(r.x, r.y + at, r.w, size)
                };
                draw_node(cx, part, c);
                at += size;
                if i + 1 < children.len() {
                    let line = if *row {
                        Rect::new((r.x + at).round(), r.y, HAIRLINE, r.h)
                    } else {
                        Rect::new(r.x, (r.y + at).round(), r.w, HAIRLINE)
                    };
                    cx.p.rect(line, 0.0, t.hairline);
                }
            }
        }
        LayoutNode::Pane {
            name,
            command,
            runs,
            ..
        } => {
            // What runs stands out: an accent bar and full-strength text.
            let pad = 6.0;
            if *runs {
                let bar = Rect::new(r.x + 1.0, r.y + 1.0, 2.0, (r.h - 2.0).max(0.0));
                cx.p.rect(bar, 0.0, with_alpha(t.accent, 0.9));
            }
            let label = command
                .as_deref()
                .or(name.as_deref())
                .unwrap_or(i18n::t(K::LyShell));
            if r.w > 30.0 && r.h > 18.0 {
                let weight = if command.is_some() {
                    Weight::Mono
                } else {
                    Weight::Regular
                };
                cx.m.draw_fit(
                    cx.p,
                    r.x + pad + 2.0,
                    r.y + 4.0,
                    label,
                    FONT_XS,
                    weight,
                    if *runs { t.text } else { t.text_faint },
                    r.w - 2.0 * pad,
                );
            }
        }
    }
}

#[cfg(test)]
#[path = "layouts_tests.rs"]
mod tests;
