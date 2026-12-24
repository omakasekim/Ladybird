//! Fleets (v0.7, docs/fleet.md): one task given to several agents. The panel (`fleet.open`)
//! shows what every attempt did and lets the user look at one, merge it or some of its files
//! (`fleet/files.rs`), stop it or clean up.
//! Nothing of this is on screen before a fleet exists.
//!
//! Keyboard: up/down pick an attempt, left/right another fleet, Tab a button, Enter does the
//! last button (look at the work, or go to the pane while it runs), Escape closes.

mod files;

use super::agents::pill;
use super::style::*;
use super::tip::Hint;
use super::widgets::{self, ButtonKind, ListState, hit};
use super::{Ctx, data};
use crate::i18n::{self, K};
use crate::model::{AppState, Intent, Overlay, ServerId};
use crate::theme::Resolved;
use crate::ui::{Icon, Input, Key, Rect, Rgba, Weight};
use lb_proto::model::StatusState;
use lb_term::clean_text;
use serde::Deserialize;
use serde_json::{Value, json};

/// The action that opens the panel. Offered only while there is a fleet.
pub const ACTION: &str = "fleet.open";
/// What the panel's buttons ask the app for (app/fleet.rs).
pub const DO: &str = "fleet.do";

const W: f32 = 720.0;
const HEADER_H: f32 = 64.0;
const ROW: f32 = 52.0;
const MAX_ROWS: usize = 9;
const PAD: f32 = 16.0;
const BTN_H: f32 = 32.0;
const LINE: f32 = 16.0;

// ------------------------------------------------------------------ data

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Fleet {
    #[serde(skip)]
    pub server: ServerId,
    /// When the server said this (unix seconds): running attempts count on from there.
    #[serde(skip)]
    seen: u64,
    pub id: String,
    title: String,
    state: String,
    created_at: u64,
    into: Option<String>,
    check: Option<String>,
    pub attempts: Vec<Attempt>,
    shared: Vec<Shared>,
    shared_total: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Attempt {
    pub id: String,
    options: String,
    state: String,
    /// Its agent asks the user something.
    waiting: bool,
    reason: Option<String>,
    pub pane: Option<String>,
    worktree: Option<Tree>,
    elapsed_s: Option<f64>,
    check: Option<Check>,
    merged: Option<Merged>,
    cleaned: bool,
    /// From `fleet.compare`.
    pub work: Option<Work>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
struct Tree {
    path: String,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
struct Check {
    state: String,
    tail: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
struct Merged {
    into: String,
    files: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Work {
    error: Option<String>,
    pub commits: u64,
    pub files: u64,
    insertions: u64,
    deletions: u64,
    pub uncommitted: u64,
    /// The changed files; the server names 500 at most.
    list: Vec<files::File>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
struct Shared {
    path: String,
    attempts: Vec<String>,
}

impl Work {
    /// Looked at, and nothing was changed.
    fn nothing(&self) -> bool {
        self.error.is_none() && self.files == 0 && self.commits == 0 && self.uncommitted == 0
    }
}

impl Attempt {
    pub fn active(&self) -> bool {
        matches!(
            self.state.as_str(),
            "queued" | "starting" | "running" | "checking"
        )
    }

    /// Its work, or a part of it, can still be merged.
    fn mergeable(&self) -> bool {
        !self.active()
            && !self.cleaned
            && self.merged.as_ref().is_none_or(|m| !m.files.is_empty())
            && !self.work.as_ref().is_some_and(Work::nothing)
    }

    pub fn files(&self) -> &[files::File] {
        self.work.as_ref().map_or(&[], |w| &w.list)
    }

    /// There are single files to choose from.
    fn pickable(&self) -> bool {
        self.mergeable() && !self.files().is_empty()
    }

    fn word(&self) -> &'static str {
        i18n::t(match self.state.as_str() {
            _ if self.cleaned => K::FlRemoved,
            _ if self.waiting => K::StWaiting,
            "queued" => K::FlQueued,
            "starting" => K::FlStarting,
            "running" => K::StWorking,
            "checking" => K::FlChecking,
            "done" => K::StDone,
            "failed" => K::StFailed,
            "timed_out" => K::FlTimedOut,
            "interrupted" => K::FlInterrupted,
            _ => K::FlStopped,
        })
    }

    fn color(&self, t: &Resolved) -> Rgba {
        match self.state.as_str() {
            _ if self.cleaned => t.idle,
            _ if self.waiting => t.waiting,
            "running" | "checking" | "starting" => t.status(StatusState::Working),
            "done" => t.done,
            "failed" | "timed_out" => t.failed,
            "interrupted" => t.waiting,
            _ => t.idle,
        }
    }

    /// The check's result, in words and colour.
    fn verdict(&self, t: &Resolved) -> Option<(&'static str, Rgba)> {
        let (k, c) = match self.check.as_ref()?.state.as_str() {
            "passed" => (K::FlCheckPassed, t.done),
            "failed" | "error" => (K::FlCheckFailed, t.failed),
            "timed_out" => (K::FlCheckTimedOut, t.failed),
            "stopped" | "interrupted" => (K::FlCheckStopped, t.text_muted),
            // The state says that it is being checked.
            _ => return None,
        };
        Some((i18n::t(k), c))
    }

    /// The line under the name: what came of it, what it did, what went wrong.
    fn detail(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if let Some(m) = &self.merged {
            parts.push(if m.files.is_empty() {
                i18n::f(K::FlMerged, &[&m.into])
            } else {
                i18n::f(K::FlTaken, &[&m.files.len().to_string()])
            });
        }
        if let Some(r) = self.reason.as_deref().filter(|r| !r.is_empty()) {
            parts.push(clean_text(r));
        }
        // Nothing to compare yet: what it is waiting for.
        match self.state.as_str() {
            _ if self.cleaned => {}
            "queued" => parts.push(i18n::t(K::FlQueuedUntil).into()),
            "starting" => parts.push(i18n::t(K::FlStartingNow).into()),
            _ => {}
        }
        match &self.work {
            Some(Work { error: Some(e), .. }) => parts.push(clean_text(e)),
            Some(w) if w.nothing() => {
                parts.push(i18n::t(K::FlNoChanges).into());
            }
            Some(w) => {
                let n =
                    |n: u64, one, many| i18n::f(if n == 1 { one } else { many }, &[&n.to_string()]);
                parts.push(n(w.commits, K::FlCommitsOne, K::FlCommits));
                parts.push(n(w.files, K::FlFilesOne, K::FlFiles));
                parts.push(format!("+{} −{}", w.insertions, w.deletions));
                if w.uncommitted > 0 {
                    parts.push(i18n::f(K::FlUncommitted, &[&w.uncommitted.to_string()]));
                }
            }
            None => {}
        }
        if let Some(c) = &self.check
            && matches!(c.state.as_str(), "failed" | "timed_out" | "error")
            && let Some(l) = c.tail.iter().rev().find(|l| !l.trim().is_empty())
        {
            parts.push(clean_text(l.trim()));
        }
        parts.join(" · ")
    }
}

impl Fleet {
    /// The branch picked work goes to.
    pub fn into(&self) -> Option<&str> {
        self.into.as_deref()
    }

    fn elapsed(&self, a: &Attempt, now: u64) -> Option<u64> {
        let s = a.elapsed_s?.max(0.0) as u64;
        // Queued attempts have not begun, and a check is not the agent's time.
        let runs = a.state == "running";
        Some(
            s + if runs {
                now.saturating_sub(self.seen)
            } else {
                0
            },
        )
    }

    fn label(&self, a: &Attempt, now: u64) -> String {
        let mut s = format!("{}, {}", a.id, a.word());
        if let Some((v, _)) = a.verdict(&Resolved::default()) {
            s.push_str(", ");
            s.push_str(v);
        }
        if let Some(e) = self.elapsed(a, now) {
            s.push_str(", ");
            s.push_str(&clock(e));
        }
        let d = a.detail();
        if !d.is_empty() {
            s.push_str(", ");
            s.push_str(&d);
        }
        s
    }

    /// "Changed by several: a.rs, b.rs and 3 more".
    fn shared_line(&self) -> Option<String> {
        const NAMED: usize = 3;
        let named = self.shared.iter().take(NAMED).map(|s| clean_text(&s.path));
        let mut list = named.collect::<Vec<_>>().join(", ");
        if list.is_empty() {
            return None;
        }
        let more = self
            .shared_total
            .saturating_sub(self.shared.len().min(NAMED));
        if more > 0 {
            list = i18n::f(K::FlMore, &[&list, &more.to_string()]);
        }
        Some(i18n::f(K::FlShared, &[&list]))
    }
}

/// `45s`, `12m 05s`, `2h 10m`.
fn clock(s: u64) -> String {
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m {:02}s", s / 60, s % 60),
        _ => format!("{}h {:02}m", s / 3600, (s % 3600) / 60),
    }
}

/// What the servers said about their fleets, newest first. Cleaned ones are not in it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Fleets {
    pub list: Vec<Fleet>,
    /// What the server refused, or a conflict: said in the panel until something else is done.
    pub problem: Option<String>,
}

impl Fleets {
    pub fn get(&self, server: &str, id: &str) -> Option<&Fleet> {
        self.list.iter().find(|f| f.server == server && f.id == id)
    }

    /// The attempt that a pane belongs to.
    pub fn of_pane(&self, server: &str, pane: &str) -> Option<(&Fleet, &Attempt)> {
        let on = self.list.iter().filter(|f| f.server == server);
        on.flat_map(|f| f.attempts.iter().map(move |a| (f, a)))
            .find(|(_, a)| a.pane.as_deref() == Some(pane))
    }

    /// `fleet.list` of one server.
    pub fn listed(&mut self, server: &str, v: &Value, now: u64) {
        let mut old: Vec<Fleet> = Vec::new();
        self.list.retain_mut(|f| {
            let gone = f.server == server;
            if gone {
                old.push(std::mem::take(f));
            }
            !gone
        });
        for v in v["fleets"].as_array().into_iter().flatten() {
            let Some(mut f) = parse(server, v, now) else {
                continue;
            };
            // The list does not look at the work; what was compared last stays until it is again.
            if let Some(o) = old.iter_mut().find(|o| o.id == f.id) {
                f.shared = std::mem::take(&mut o.shared);
                f.shared_total = o.shared_total;
                for a in &mut f.attempts {
                    let was = o.attempts.iter_mut().find(|x| x.id == a.id);
                    a.work = was.and_then(|x| x.work.take());
                }
            }
            self.list.push(f);
        }
        self.list
            .sort_by(|a, b| (b.created_at, &b.id).cmp(&(a.created_at, &a.id)));
    }

    /// `fleet.compare` of one fleet.
    pub fn compared(&mut self, server: &str, v: &Value, now: u64) {
        if let Some(f) = parse(server, &v["fleet"], now)
            && let Some(old) = self
                .list
                .iter_mut()
                .find(|o| o.server == server && o.id == f.id)
        {
            *old = f;
        }
    }
}

fn parse(server: &str, v: &Value, now: u64) -> Option<Fleet> {
    let mut f = Fleet::deserialize(v).ok().filter(|f| !f.id.is_empty())?;
    f.server = server.to_owned();
    f.seen = now;
    f.title = clean_text(&f.title);
    f.check = f.check.map(|c| clean_text(&c));
    for a in &mut f.attempts {
        a.options = clean_text(&a.options);
    }
    Some(f)
}

// ------------------------------------------------------------------ panel

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Btn {
    Prev,
    Next,
    Clean,
    Stop,
    /// Choose single files of the attempt.
    Files,
    Merge,
    Go,
    Review,
    /// On the page with the files: all or none, back, and merge the marked ones.
    All,
    Back,
    Take,
}

/// What assistive tech asks the panel to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    Select(usize),
    /// Mark a file, or unmark it.
    Toggle(usize),
    Press(Btn),
}

/// For the accessibility tree.
#[derive(Clone, Debug, Default)]
pub struct Snap {
    pub title: String,
    pub status: String,
    pub panel: Rect,
    /// What the list is called.
    pub list: &'static str,
    /// (id, everything its row says)
    pub items: Vec<(String, String)>,
    /// For a list whose rows are marked: which ones are.
    pub checked: Option<Vec<bool>>,
    pub selected: usize,
    pub buttons: Vec<(&'static str, Btn)>,
    /// The button that has the keyboard, else the selected row has it.
    pub on: Option<Btn>,
}

#[derive(Default)]
pub struct FleetView {
    /// The fleet on screen; when it is gone, the newest one.
    at: Option<(ServerId, String)>,
    list: ListState,
    /// The footer button that has the keyboard.
    on: Option<usize>,
    /// The page that picks single files of an attempt, instead of the attempts.
    files: Option<files::Page>,
    panel: Rect,
    asked: Vec<Ask>,
}

impl FleetView {
    /// Show this fleet when the panel opens.
    pub fn show(&mut self, server: &str, id: &str) {
        self.at = Some((server.to_owned(), id.to_owned()));
        self.list.reset();
        self.home();
    }

    /// Back to the attempts: the panel was opened, or files were merged.
    pub fn home(&mut self) {
        self.on = None;
        self.files = None;
    }

    pub fn ask(&mut self, a: Ask) {
        self.asked.push(a);
    }

    /// Index of the fleet on screen.
    fn index(&self, st: &AppState) -> usize {
        self.at
            .as_ref()
            .and_then(|(s, id)| {
                let mut l = st.fleets.list.iter();
                l.position(|f| f.server == *s && f.id == *id)
            })
            .unwrap_or(0)
    }

    pub fn shown<'a>(&self, st: &'a AppState) -> Option<&'a Fleet> {
        st.fleets.list.get(self.index(st))
    }

    /// The buttons for an attempt. The last one is what Enter does.
    fn buttons(st: &AppState, f: &Fleet, a: Option<&Attempt>) -> Vec<(Btn, K)> {
        let mut out = Vec::new();
        if f.attempts.iter().any(|a| !a.active() && !a.cleaned) {
            out.push((Btn::Clean, K::FlClean));
        }
        let Some(a) = a else { return out };
        let ran = !a.cleaned && !matches!(a.state.as_str(), "queued" | "starting");
        if a.active() {
            out.push((Btn::Stop, K::FlStop));
        } else if a.mergeable() {
            if a.pickable() {
                out.push((Btn::Files, K::FlPick));
            }
            out.push((Btn::Merge, K::FlMerge));
        }
        let review = ran && a.worktree.is_some();
        if review && a.active() {
            out.push((Btn::Review, K::RvTitle));
        }
        if focus_of(st, f, a).is_some() {
            out.push((Btn::Go, K::FlGo));
        }
        if review && !a.active() {
            out.push((Btn::Review, K::RvTitle));
        }
        out
    }

    fn press(&mut self, cx: &mut Ctx, b: Btn) {
        let st = cx.state;
        let n = st.fleets.list.len();
        let i = self.index(st);
        if let Btn::Prev | Btn::Next = b {
            let to = if b == Btn::Next {
                (i + 1).min(n.saturating_sub(1))
            } else {
                i.saturating_sub(1)
            };
            if let Some(f) = st.fleets.list.get(to).filter(|_| to != i) {
                self.show(&f.server, &f.id);
                cx.out.push(switched());
            }
            return;
        }
        let Some(f) = st.fleets.list.get(i) else {
            return;
        };
        let a = f.attempts.get(self.list.selected);
        let ask = |op: &str| Intent::Action {
            name: DO.into(),
            args: json!({
                "op": op, "server": f.server, "fleet": f.id, "attempt": a.map(|a| &a.id),
            }),
        };
        match (b, a) {
            (Btn::Clean, _) => cx.out.push(ask("clean")),
            (Btn::Stop, Some(_)) => cx.out.push(ask("stop")),
            (Btn::Merge, Some(_)) => cx.out.push(ask("merge")),
            (Btn::Files, Some(a)) => {
                self.files = Some(files::Page::new(f, a));
                cx.want_redraw_in(0.0);
            }
            (Btn::Go, Some(a)) => {
                if let Some(to) = focus_of(st, f, a) {
                    cx.out.push(Intent::Focus(to));
                    cx.close(Overlay::Fleet);
                }
            }
            (Btn::Review, Some(a)) => cx.out.push(Intent::Action {
                name: "review.open".into(),
                args: if f.server == crate::app::LOCAL {
                    json!({ "target": a.worktree.as_ref().map(|w| &w.path) })
                } else {
                    // Its worktree is over there.
                    json!({ "server": f.server, "fleet": f.id, "target": a.id })
                },
            }),
            _ => {}
        }
    }

    fn keys(&mut self, cx: &mut Ctx, rows: usize) {
        if !cx.keys || cx.input.keys.is_empty() && cx.input.text != " " {
            return;
        }
        if cx.escape() {
            if self.on.take().is_none() {
                cx.close(Overlay::Fleet);
            }
            return;
        }
        let st = cx.state;
        let Some(f) = self.shown(st) else { return };
        let buttons = Self::buttons(st, f, f.attempts.get(self.list.selected));
        let n = buttons.len();
        self.on = self.on.filter(|i| *i < n);
        if cx.input.text == " " {
            if let Some((b, _)) = self.on.and_then(|i| buttons.get(i)) {
                self.press(cx, *b);
            }
            return;
        }
        let shift = cx.input.mods.shift;
        let mut rest = Input {
            keys: Vec::new(),
            ..cx.input.clone()
        };
        for k in &cx.input.keys {
            match (k, self.on) {
                (Key::Tab, _) | (Key::Left | Key::Right, Some(_)) => {
                    self.on = step(self.on, k, shift, n);
                }
                (Key::Left, None) => return self.press(cx, Btn::Prev),
                (Key::Right, None) => return self.press(cx, Btn::Next),
                (Key::Enter, at) => {
                    let b = at.map_or(buttons.last(), |i| buttons.get(i));
                    // Cleaning up is never what Enter on a row does.
                    if let Some((b, _)) = b.filter(|(b, _)| at.is_some() || *b != Btn::Clean) {
                        self.press(cx, *b);
                    }
                    return;
                }
                _ => {
                    self.on = None;
                    rest.keys.push(k.clone());
                }
            }
        }
        self.list.handle_keys(&rest, f.attempts.len(), rows);
    }

    pub fn draw(&mut self, cx: &mut Ctx, opened: bool) {
        if opened {
            // From the menu, or back from the review or a question.
            self.on = None;
            cx.out.push(refresh());
        }
        for a in std::mem::take(&mut self.asked) {
            match (a, &mut self.files) {
                (Ask::Select(i), None) => self.list.selected = i,
                (Ask::Press(b), None) => self.press(cx, b),
                (Ask::Toggle(_), None) => {}
                (Ask::Select(i), Some(p)) => p.list.selected = i,
                (Ask::Toggle(i), Some(p)) => p.toggle(cx.state, i),
                (Ask::Press(b), Some(p)) => {
                    if p.press(cx, b) {
                        self.files = None;
                    }
                }
            }
        }
        let win = cx.window;
        let st = cx.state;
        let w = W.min(win.w - 48.0).max(200.0).round();
        let top = (win.y + (win.h * 0.12).clamp(44.0, 100.0)).round();
        let room = win.bottom() - top - 12.0;
        let x = (win.x + (win.w - w) * 0.5).round();
        let mut keys = true;
        if let Some(p) = &mut self.files {
            let end = p.draw(cx, Rect::new(x, top, w, room), &mut self.panel);
            if end == files::End::Stay {
                return;
            }
            // This frame's keys and clicks were for the page.
            keys = false;
            self.files = None;
            cx.want_redraw_in(0.0);
            if end == files::End::BackNext {
                return;
            }
        }
        let n = self.shown(st).map_or(0, |f| f.attempts.len());
        // Before the keys, with the buttons of the attempt that was selected.
        let rows = |foot: f32| {
            let h = room - HEADER_H - 2.0 * HAIRLINE - 8.0 - foot;
            ((h / ROW).floor() as usize).clamp(1, n.clamp(1, MAX_ROWS))
        };
        let foot = self.foot(cx, w).height;
        if keys {
            self.keys(cx, rows(foot));
        }
        let foot = self.foot(cx, w);
        let rows = rows(foot.height);
        self.list.clamp(n, rows);
        // No fleet: one sentence under the title, and nothing below it.
        let none = self.shown(st).is_none();
        let head = if none { 40.0 } else { HEADER_H };
        let body = if none && foot.height <= 12.0 {
            48.0
        } else if n == 0 {
            72.0
        } else {
            rows as f32 * ROW + 8.0
        };
        let below = if none && foot.height <= 12.0 {
            0.0
        } else {
            HAIRLINE + foot.height
        };
        let r = Rect::new(x, top, w, head + HAIRLINE + body + below);
        self.panel = r;
        let t = cx.t;
        widgets::panel(cx.p, r, t);
        let (header, rest) = r.take_top(head);
        let mut pressed = self.draw_header(cx, header);
        let (line, rest) = rest.take_top(HAIRLINE);
        cx.p.rect(line, 0.0, t.hairline);
        let (area, rest) = rest.take_top(body);
        match self.shown(st) {
            Some(f) => self.draw_rows(cx, f, area.inset(0.0, 4.0), rows),
            None => {
                cx.m.draw_fit(
                    cx.p,
                    area.x + PAD,
                    area.y + 16.0,
                    i18n::t(K::FlNone),
                    FONT,
                    Weight::Regular,
                    t.text_muted,
                    area.w - 2.0 * PAD,
                );
            }
        }
        if below > 0.0 {
            let (line, rest) = rest.take_top(HAIRLINE);
            cx.p.rect(line, 0.0, t.hairline);
            pressed = pressed.or(foot.draw(cx, rest, self.on));
        }
        if !keys {
            // As above.
        } else if let Some(b) = pressed {
            self.press(cx, b);
        } else if cx.input.clicked && !r.contains(cx.input.mouse) {
            cx.close(Overlay::Fleet);
        }
    }

    fn draw_header(&mut self, cx: &mut Ctx, r: Rect) -> Option<Btn> {
        let (t, st) = (cx.t, cx.state);
        let mut out = None;
        let mut right = r.right() - PAD;
        let first = Rect::new(r.x, r.y + 12.0, r.w, 20.0);
        let count = st.fleets.list.len();
        if count > 1 {
            // "‹ 1/3 ›"
            let at = self.index(st);
            let label = format!("{}/{count}", at + 1);
            let lw = cx.m.width(cx.p, &label, FONT_SM, Weight::Regular);
            let lh = cx.m.line_h(cx.p, FONT_SM, Weight::Regular);
            for (b, sign, on) in [(Btn::Next, "›", at + 1 < count), (Btn::Prev, "‹", at > 0)] {
                let br = Rect::new(right - 20.0, first.y, 20.0, 20.0).snap();
                let h = hit(cx.input, br);
                if on && let Some(f) = widgets::state_fill(t, h) {
                    cx.p.rect(br, RADIUS_SM, f);
                    let (name, key) = match b {
                        Btn::Prev => (K::FlPrev, "left"),
                        _ => (K::FlNext, "right"),
                    };
                    cx.explain(br, i18n::t(name), Hint::Keys(key));
                }
                let sw = cx.m.width(cx.p, sign, FONT_LG, Weight::Regular);
                let sh = cx.m.line_h(cx.p, FONT_LG, Weight::Regular);
                cx.p.text(
                    (br.x + (br.w - sw) * 0.5).round(),
                    br.center_v(sh),
                    sign,
                    FONT_LG,
                    Weight::Regular,
                    if on { t.text } else { t.text_faint },
                );
                if on && h.clicked {
                    out = Some(b);
                }
                right = br.x - 4.0;
                if b == Btn::Next {
                    right -= lw;
                    let y = first.center_v(lh);
                    cx.p.text(
                        right.round(),
                        y,
                        &label,
                        FONT_SM,
                        Weight::Regular,
                        t.text_muted,
                    );
                    right -= 4.0;
                }
            }
            right -= 8.0;
        }
        let Some(f) = self.shown(st) else {
            cx.m.draw_fit(
                cx.p,
                r.x + PAD,
                first.y,
                i18n::t(K::ActFleet),
                FONT_LG,
                Weight::Medium,
                t.text,
                right - r.x - PAD,
            );
            return out;
        };
        let used = cx.m.draw_fit(
            cx.p,
            r.x + PAD,
            first.y,
            &f.id,
            FONT_LG,
            Weight::Medium,
            t.text,
            right - r.x - PAD,
        );
        let x = r.x + PAD + used + 10.0;
        if x < right - 40.0 {
            cx.m.draw_fit(
                cx.p,
                x,
                first.y + 3.0,
                &status(f),
                FONT_SM,
                Weight::Regular,
                t.text_muted,
                right - x,
            );
        }
        // The task, then the check in the font of a command.
        let y = r.y + 36.0;
        let max = r.w - 2.0 * PAD;
        let check = f.check.as_deref().unwrap_or("");
        let cw =
            cx.m.width(cx.p, check, FONT_SM, Weight::Mono)
                .min(max * 0.4);
        let gap = if check.is_empty() { 0.0 } else { 16.0 };
        cx.m.draw_fit(
            cx.p,
            r.x + PAD,
            y,
            &f.title,
            FONT_SM,
            Weight::Regular,
            t.text_muted,
            max - cw - gap,
        );
        if !check.is_empty() {
            cx.m.draw_fit(
                cx.p,
                (r.right() - PAD - cw).round(),
                y,
                check,
                FONT_SM,
                Weight::Mono,
                t.text_faint,
                cw,
            );
        }
        out
    }

    fn draw_rows(&mut self, cx: &mut Ctx, f: &Fleet, area: Rect, rows: usize) {
        let t = cx.t;
        let n = f.attempts.len();
        if area.contains(cx.input.mouse) && cx.input.scroll != 0.0 {
            self.list.scroll(wheel_px(cx.input.scroll) / ROW, n, rows);
        }
        let lh = cx.m.line_h(cx.p, FONT, Weight::Medium);
        let lh_s = cx.m.line_h(cx.p, FONT_SM, Weight::Regular);
        let lh_x = cx.m.line_h(cx.p, FONT_XS, Weight::Regular);
        let top = ((ROW - lh - 2.0 - lh_s) * 0.5).round();
        let mut ticks = false;
        cx.p.push_clip(area);
        for (i, a) in f.attempts.iter().enumerate().skip(self.list.top).take(rows) {
            let y = area.y + (i - self.list.top) as f32 * ROW;
            let r = Rect::new(area.x + 8.0, y, area.w - 16.0, ROW);
            let h = hit(cx.input, r);
            if i == self.list.selected {
                cx.p.rect(r, RADIUS_SM, t.selected);
            } else if h.hover {
                cx.p.rect(r, RADIUS_SM, t.hover);
            }
            if h.clicked {
                self.list.selected = i;
                self.on = None;
            }
            let y = y + top;
            cx.p.icon(
                Rect::new(r.x + 8.0, (y + (lh - ICON) * 0.5).round(), ICON, ICON),
                Icon::Agent,
                a.color(t),
            );
            let small = (y + (lh - lh_x) * 0.5).round();
            let mut right = r.right() - 8.0;
            if let Some(e) = f.elapsed(a, cx.state.now) {
                ticks |= a.state == "running";
                let s = clock(e);
                right -= cx.m.width(cx.p, &s, FONT_XS, Weight::Regular);
                cx.p.text(
                    right.round(),
                    small,
                    &s,
                    FONT_XS,
                    Weight::Regular,
                    t.text_faint,
                );
                right -= 8.0;
            }
            if let Some((s, c)) = a.verdict(t) {
                let w = pill(cx, right, y + lh * 0.5, s, c, 160.0);
                right -= if w > 0.0 { w + 8.0 } else { 0.0 };
            }
            let x = r.x + 32.0;
            let used =
                cx.m.draw_fit(cx.p, x, y, &a.id, FONT, Weight::Medium, t.text, right - x);
            let mut x2 = x + used + 8.0;
            for (s, w) in [
                (a.word(), Weight::Regular),
                (a.options.as_str(), Weight::Mono),
            ] {
                if !s.is_empty() && x2 < right - 32.0 {
                    x2 += 8.0
                        + cx.m
                            .draw_fit(cx.p, x2, small, s, FONT_XS, w, t.text_faint, right - x2);
                }
            }
            cx.m.draw_fit(
                cx.p,
                x,
                (y + lh + 2.0).round(),
                &a.detail(),
                FONT_SM,
                Weight::Regular,
                t.text_muted,
                r.right() - 8.0 - x,
            );
        }
        cx.p.pop_clip();
        if self.list.top > 0 {
            widgets::row_fade(cx.p, area, false, t.surface);
        }
        if self.list.top + rows < n {
            widgets::row_fade(cx.p, area, true, t.surface);
        }
        if ticks {
            cx.want_redraw_in(1.0);
        }
    }

    /// The text above the buttons, and the buttons in lines that fit.
    fn foot(&self, cx: &mut Ctx, w: f32) -> Foot {
        let st = cx.state;
        let f = self.shown(st);
        let problem = st.fleets.problem.is_some();
        let text = st
            .fleets
            .problem
            .clone()
            .or_else(|| f.and_then(Fleet::shared_line))
            .unwrap_or_default();
        let buttons = f.map_or_else(Vec::new, |f| {
            Self::buttons(st, f, f.attempts.get(self.list.selected))
        });
        Foot::new(cx, w, text, problem, buttons)
    }

    pub fn a11y_view(&self, st: &AppState) -> Snap {
        if let Some(s) = self
            .files
            .as_ref()
            .and_then(|p| p.a11y_view(st, self.panel))
        {
            return s;
        }
        let Some(f) = self.shown(st) else {
            return Snap {
                title: i18n::t(K::ActFleet).into(),
                status: i18n::t(K::FlNone).into(),
                panel: self.panel,
                ..Default::default()
            };
        };
        let buttons = Self::buttons(st, f, f.attempts.get(self.list.selected));
        let at = self.index(st);
        let mut all: Vec<(&'static str, Btn)> =
            buttons.iter().map(|(b, k)| (i18n::t(*k), *b)).collect();
        if at > 0 {
            all.push((i18n::t(K::FlPrev), Btn::Prev));
        }
        if at + 1 < st.fleets.list.len() {
            all.push((i18n::t(K::FlNext), Btn::Next));
        }
        let more = st.fleets.problem.clone().or_else(|| f.shared_line());
        Snap {
            list: i18n::t(K::FlAttempts),
            checked: None,
            title: i18n::f(K::FlTitle, &[&f.id]),
            status: [Some(status(f)), Some(f.title.clone()), more]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(". "),
            panel: self.panel,
            items: f
                .attempts
                .iter()
                .map(|a| (a.id.clone(), f.label(a, st.now)))
                .collect(),
            selected: self.list.selected,
            buttons: all,
            on: self.on.and_then(|i| buttons.get(i)).map(|(b, _)| *b),
        }
    }
}

struct Foot {
    text: String,
    /// The text says that something did not work.
    problem: bool,
    wrapped: Vec<(usize, usize)>,
    buttons: Vec<(Btn, K)>,
    lines: Vec<Vec<(usize, f32)>>,
    height: f32,
}

impl Foot {
    /// What went wrong gets four lines, and any other text one.
    fn new(cx: &mut Ctx, w: f32, text: String, problem: bool, buttons: Vec<(Btn, K)>) -> Foot {
        Foot::with_lines(cx, w, text, problem, buttons, if problem { 4 } else { 1 })
    }

    fn with_lines(
        cx: &mut Ctx,
        w: f32,
        text: String,
        problem: bool,
        buttons: Vec<(Btn, K)>,
        n: usize,
    ) -> Foot {
        let max = w - 2.0 * PAD;
        let mut lines: Vec<Vec<(usize, f32)>> = Vec::new();
        let mut x = f32::MAX;
        for (i, (_, k)) in buttons.iter().enumerate() {
            let bw = cx.m.width(cx.p, i18n::t(*k), FONT, Weight::Medium) + 24.0;
            let bw = bw.round().min(max);
            if x + 8.0 + bw > max {
                lines.push(Vec::new());
                x = -8.0;
            }
            x += 8.0 + bw;
            if let Some(l) = lines.last_mut() {
                l.push((i, bw));
            }
        }
        let wrapped = cx.m.wrap(cx.p, &text, FONT_SM, Weight::Regular, max, n);
        let mut height = 12.0;
        if !wrapped.is_empty() {
            height += wrapped.len() as f32 * LINE + 8.0;
        }
        height += lines.len() as f32 * (BTN_H + 8.0) + if lines.is_empty() { 0.0 } else { 4.0 };
        Foot {
            text,
            problem,
            wrapped,
            buttons,
            lines,
            height,
        }
    }

    fn draw(&self, cx: &mut Ctx, r: Rect, on: Option<usize>) -> Option<Btn> {
        let t = cx.t;
        let mut y = r.y + 12.0;
        for (a, b) in &self.wrapped {
            cx.m.draw_fit(
                cx.p,
                r.x + PAD,
                y,
                &self.text[*a..*b],
                FONT_SM,
                Weight::Regular,
                if self.problem { t.failed } else { t.text_muted },
                r.w - 2.0 * PAD,
            );
            y += LINE;
        }
        if !self.wrapped.is_empty() {
            y += 8.0;
        }
        let last = self.buttons.len().saturating_sub(1);
        let mut out = None;
        for line in &self.lines {
            let total: f32 = line.iter().map(|(_, w)| w + 8.0).sum::<f32>() - 8.0;
            let mut x = r.right() - PAD - total;
            for (i, w) in line {
                let (b, k) = self.buttons[*i];
                // Cleaning up is about the fleet, not about the selected attempt. The same for
                // marking all files.
                let aside = matches!(b, Btn::Clean | Btn::All);
                let at = if aside { r.x + PAD - 12.0 } else { x };
                let br = Rect::new(at.round(), y, *w, BTN_H);
                let kind = match b {
                    _ if aside => ButtonKind::Ghost,
                    _ if *i == last => ButtonKind::Primary,
                    _ => ButtonKind::Secondary,
                };
                if widgets::button(cx.p, cx.m, cx.input, br, i18n::t(k), kind, t) {
                    out = Some(b);
                }
                if on == Some(*i) {
                    widgets::focus_ring(cx.p, br, RADIUS_SM, t);
                }
                x += w + 8.0;
            }
            y += BTN_H + 8.0;
        }
        out
    }
}

/// "2/3 done · into main".
fn status(f: &Fleet) -> String {
    let done = f.attempts.iter().filter(|a| a.state == "done").count();
    let mut s = i18n::f(
        K::FlDone,
        &[&done.to_string(), &f.attempts.len().to_string()],
    );
    if let Some(b) = &f.into {
        s.push_str(" · ");
        s.push_str(&i18n::f(K::FlInto, &[b]));
    }
    s
}

/// The button that has the keyboard after Tab, left or right; `None`: the list.
fn step(on: Option<usize>, k: &Key, shift: bool, n: usize) -> Option<usize> {
    match (on, k) {
        (Some(i), Key::Left) => Some(i.saturating_sub(1)),
        (Some(i), Key::Right) => Some((i + 1).min(n.saturating_sub(1))),
        (None, Key::Left | Key::Right) => None,
        (None, _) if shift => n.checked_sub(1),
        (None, _) => (n > 0).then_some(0),
        (Some(i), _) if shift => i.checked_sub(1),
        (Some(i), _) => (i + 1 < n).then_some(i + 1),
    }
}

/// Look the work up. What went wrong last stays on screen.
fn refresh() -> Intent {
    Intent::Action {
        name: DO.into(),
        args: json!({ "op": "refresh" }),
    }
}

/// The same for another fleet, which what went wrong is not about.
fn switched() -> Intent {
    Intent::Action {
        name: DO.into(),
        args: json!({ "op": "refresh", "clear": true }),
    }
}

fn focus_of(st: &AppState, f: &Fleet, a: &Attempt) -> Option<crate::model::Focus> {
    data::focus_pane(st.servers.get(&f.server)?, a.pane.as_deref()?)
}

#[cfg(test)]
impl Fleets {
    /// As if the attempts had changed `n` files more than the server lists.
    pub fn unlisted(&mut self, n: u64) {
        for a in self.list.iter_mut().flat_map(|f| &mut f.attempts) {
            if let Some(w) = &mut a.work {
                w.files += n;
            }
        }
    }
}

#[cfg(test)]
#[path = "fleet_tests.rs"]
mod tests;
