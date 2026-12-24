//! The page of the fleet panel that picks single files of one attempt: what it changed, a mark
//! at each file, and which files other attempts changed too.
//!
//! Keyboard: up/down a file, Space marks it, Enter goes on with the marked ones, Tab a button,
//! Escape goes back to the attempts.

use super::*;
use crate::review::code::fit_path;
use crate::review::diff::clean;
use std::collections::BTreeSet;

const FILE_H: f32 = 28.0;
const MAX_FILE_ROWS: usize = 14;
const BOX: f32 = 14.0;

/// One changed file, as `fleet.compare` lists it.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct File {
    pub path: String,
    /// The old name of a rename.
    pub from: Option<String>,
    insertions: u64,
    deletions: u64,
    binary: bool,
}

impl File {
    /// Its name, or `old → new`. Characters that would hide something are shown as `�`.
    fn shown(&self) -> String {
        match &self.from {
            Some(f) => format!("{} → {}", clean(f), clean(&self.path)),
            None => clean(&self.path),
        }
    }

    fn numbers(&self) -> String {
        if self.binary {
            i18n::t(K::RvBinary).to_owned()
        } else {
            format!("+{} −{}", self.insertions, self.deletions)
        }
    }
}

/// How a frame of the page ended.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum End {
    Stay,
    /// Back to the attempts; nothing was drawn.
    Back,
    /// The same, after the page was drawn.
    BackNext,
}

/// The page for one attempt.
pub(super) struct Page {
    server: ServerId,
    fleet: String,
    attempt: String,
    /// Marked files, by path. One that is not changed any more does not count.
    picked: BTreeSet<String>,
    pub(super) list: ListState,
    /// The button that has the keyboard.
    pub(super) on: Option<usize>,
}

/// What a frame of the page is drawn from.
struct Shown<'a> {
    fleet: &'a Fleet,
    attempt: &'a Attempt,
    files: &'a [File],
}

impl Page {
    pub(super) fn new(f: &Fleet, a: &Attempt) -> Page {
        Page {
            server: f.server.clone(),
            fleet: f.id.clone(),
            attempt: a.id.clone(),
            picked: BTreeSet::new(),
            list: ListState::default(),
            on: None,
        }
    }

    /// The attempt and its files, while there is something to pick from.
    fn shown<'a>(&self, st: &'a AppState) -> Option<Shown<'a>> {
        let fleet = st.fleets.get(&self.server, &self.fleet)?;
        let attempt = fleet.attempts.iter().find(|a| a.id == self.attempt)?;
        attempt.pickable().then(|| Shown {
            fleet,
            attempt,
            files: attempt.files(),
        })
    }

    fn picked<'a>(&'a self, files: &'a [File]) -> impl Iterator<Item = &'a File> {
        files.iter().filter(|f| self.picked.contains(&f.path))
    }

    pub(super) fn toggle(&mut self, st: &AppState, i: usize) {
        let Some(f) = self.shown(st).and_then(|s| s.files.get(i)) else {
            return;
        };
        self.list.selected = i;
        if !self.picked.remove(&f.path) {
            self.picked.insert(f.path.clone());
        }
    }

    /// The buttons; the last one is what Enter does.
    pub(super) fn buttons(&self, st: &AppState) -> Vec<(Btn, K)> {
        let Some(s) = self.shown(st) else {
            return Vec::new();
        };
        let n = self.picked(s.files).count();
        let all = if n == s.files.len() {
            K::FlPickNone
        } else {
            K::FlPickAll
        };
        let mut out = vec![(Btn::All, all), (Btn::Back, K::FlBack)];
        if n > 0 {
            out.push((Btn::Take, K::FlTake));
        }
        out
    }

    /// Press a button of the page. True: back to the attempts.
    pub(super) fn press(&mut self, cx: &mut Ctx, b: Btn) -> bool {
        let Some(s) = self.shown(cx.state) else {
            return true;
        };
        match b {
            Btn::Back => return true,
            Btn::All if self.picked(s.files).count() == s.files.len() => self.picked.clear(),
            Btn::All => self.picked = s.files.iter().map(|f| f.path.clone()).collect(),
            Btn::Take => {
                let picked: Vec<&File> = self.picked(s.files).collect();
                if picked.is_empty() {
                    return false;
                }
                // Both names of a rename, or the old file would stay.
                let names = |f: &&File| [f.from.clone(), Some(f.path.clone())];
                let files: Vec<String> = picked.iter().flat_map(names).flatten().collect();
                cx.out.push(Intent::Action {
                    name: DO.into(),
                    args: json!({
                        "op": "files", "server": self.server, "fleet": self.fleet,
                        "attempt": self.attempt, "files": files, "count": picked.len(),
                    }),
                });
            }
            _ => {}
        }
        false
    }

    /// True: back to the attempts.
    fn keys(&mut self, cx: &mut Ctx, n: usize, rows: usize) -> bool {
        if !cx.keys || cx.input.keys.is_empty() && cx.input.text != " " {
            return false;
        }
        if cx.escape() {
            return self.on.take().is_none();
        }
        let buttons = self.buttons(cx.state);
        self.on = self.on.filter(|i| *i < buttons.len());
        if cx.input.text == " " {
            return match self.on.and_then(|i| buttons.get(i)) {
                Some((b, _)) => self.press(cx, *b),
                None => {
                    self.toggle(cx.state, self.list.selected);
                    false
                }
            };
        }
        let mut rest = Input {
            keys: Vec::new(),
            ..cx.input.clone()
        };
        for k in &cx.input.keys {
            match (k, self.on) {
                (Key::Tab | Key::Left | Key::Right, _) => {
                    self.on = step(self.on, k, cx.input.mods.shift, buttons.len());
                }
                // On the list Enter only ever goes on: with nothing marked it does nothing.
                (Key::Enter, at) => {
                    let b = at.map_or(buttons.last(), |i| buttons.get(i));
                    return match b.filter(|(b, _)| at.is_some() || *b == Btn::Take) {
                        Some((b, _)) => self.press(cx, *b),
                        None => false,
                    };
                }
                _ => {
                    self.on = None;
                    rest.keys.push(k.clone());
                }
            }
        }
        self.list.handle_keys(&rest, n, rows);
        false
    }

    /// Draws the page at the top of `at`.
    pub(super) fn draw(&mut self, cx: &mut Ctx, at: Rect, panel: &mut Rect) -> End {
        let st = cx.state;
        let Some(s) = self.shown(st) else {
            return End::Back;
        };
        let n = s.files.len();
        let rows = |foot: f32| {
            let h = at.h - HEADER_H - 2.0 * HAIRLINE - 8.0 - foot;
            ((h / FILE_H).floor() as usize).clamp(1, n.clamp(1, MAX_FILE_ROWS))
        };
        let foot = self.foot(cx, &s, at.w).height;
        if self.keys(cx, n, rows(foot)) {
            return End::Back;
        }
        let foot = self.foot(cx, &s, at.w);
        let rows = rows(foot.height);
        self.list.clamp(n, rows);
        let body = rows as f32 * FILE_H + 8.0;
        let h = HEADER_H + 2.0 * HAIRLINE + body + foot.height;
        let r = Rect::new(at.x, at.y, at.w, h);
        *panel = r;
        let t = cx.t;
        widgets::panel(cx.p, r, t);
        let (header, rest) = r.take_top(HEADER_H);
        let max = r.w - 2.0 * PAD;
        for (y, text, size, weight, color) in [
            (
                12.0,
                i18n::f(K::FlPickTitle, &[&s.attempt.id]),
                FONT_LG,
                Weight::Medium,
                t.text,
            ),
            (36.0, hint(s.fleet), FONT_SM, Weight::Regular, t.text_muted),
        ] {
            cx.m.draw_fit(
                cx.p,
                header.x + PAD,
                header.y + y,
                &text,
                size,
                weight,
                color,
                max,
            );
        }
        let (line, rest) = rest.take_top(HAIRLINE);
        cx.p.rect(line, 0.0, t.hairline);
        let (area, rest) = rest.take_top(body);
        self.draw_rows(cx, &s, area.inset(0.0, 4.0), rows);
        let (line, rest) = rest.take_top(HAIRLINE);
        cx.p.rect(line, 0.0, t.hairline);
        if let Some(b) = foot.draw(cx, rest, self.on) {
            if self.press(cx, b) {
                return End::BackNext;
            }
            // The number of marked files and the buttons follow from it.
            cx.want_redraw_in(0.0);
            return End::Stay;
        }
        if cx.input.clicked && !r.contains(cx.input.mouse) {
            cx.close(Overlay::Fleet);
        }
        End::Stay
    }

    fn draw_rows(&mut self, cx: &mut Ctx, s: &Shown, area: Rect, rows: usize) {
        let t = cx.t;
        let n = s.files.len();
        if area.contains(cx.input.mouse) && cx.input.scroll != 0.0 {
            self.list
                .scroll(wheel_px(cx.input.scroll) / FILE_H, n, rows);
        }
        let cell = cx.m.width(cx.p, "0", FONT_SM, Weight::Mono).max(1.0);
        let lh = cx.m.line_h(cx.p, FONT_SM, Weight::Mono);
        let lh_x = cx.m.line_h(cx.p, FONT_XS, Weight::Regular);
        let mut clicked = None;
        cx.p.push_clip(area);
        for (i, f) in s.files.iter().enumerate().skip(self.list.top).take(rows) {
            let y = area.y + (i - self.list.top) as f32 * FILE_H;
            let r = Rect::new(area.x + 8.0, y, area.w - 16.0, FILE_H);
            let h = hit(cx.input, r);
            if i == self.list.selected {
                cx.p.rect(r, RADIUS_SM, t.selected);
            } else if h.hover {
                cx.p.rect(r, RADIUS_SM, t.hover);
            }
            if h.clicked {
                clicked = Some(i);
            }
            let on = self.picked.contains(&f.path);
            let b = Rect::new(r.x + 8.0, r.center_v(BOX), BOX, BOX).snap();
            if on {
                cx.p.rect(b, 3.0, t.text);
                cx.p.icon(b.inset(2.0, 2.0), Icon::Check, t.surface);
            } else {
                cx.p.border(b, 3.0, HAIRLINE, t.text_faint);
            }
            let mut right = r.right() - 8.0;
            let mut note = |cx: &mut Ctx, text: &str, max: f32| {
                let w = cx.m.width(cx.p, text, FONT_XS, Weight::Regular).min(max);
                right -= w;
                cx.m.draw_fit(
                    cx.p,
                    right.round(),
                    r.center_v(lh_x),
                    text,
                    FONT_XS,
                    Weight::Regular,
                    t.text_faint,
                    w,
                );
                right -= 12.0;
            };
            note(cx, &f.numbers(), r.w * 0.3);
            for text in notes(s, f) {
                note(cx, &text, r.w * 0.25);
            }
            let x = b.right() + 10.0;
            let name = fit_path(&f.shown(), ((right - x).max(0.0) / cell) as usize);
            cx.p.text(
                x,
                r.center_v(lh),
                &name,
                FONT_SM,
                Weight::Mono,
                if on { t.text } else { t.text_muted },
            );
        }
        cx.p.pop_clip();
        if self.list.top > 0 {
            widgets::edge_fade(cx.p, area, false, t.surface);
        }
        if self.list.top + rows < n {
            widgets::edge_fade(cx.p, area, true, t.surface);
        }
        if let Some(i) = clicked {
            self.on = None;
            self.toggle(cx.state, i);
            cx.want_redraw_in(0.0);
        }
    }

    fn foot(&self, cx: &mut Ctx, s: &Shown, w: f32) -> Foot {
        let problem = cx.state.fleets.problem.clone();
        let failed = problem.is_some();
        let text = problem.unwrap_or_else(|| self.status(s));
        // The status can hold a command, which is of no use when it is cut.
        Foot::with_lines(cx, w, text, failed, self.buttons(cx.state), 4)
    }

    /// "2 of 5 picked", and how to get at files the server did not list.
    fn status(&self, s: &Shown) -> String {
        let n = self.picked(s.files).count();
        let total = s.files.len();
        let mut out = i18n::f(K::FlPicked, &[&n.to_string(), &total.to_string()]);
        let changed = s.attempt.work.as_ref().map_or(0, |w| w.files);
        let more = changed.saturating_sub(total as u64);
        if more > 0 {
            let id = |s: &str| lb_common::open::shell_quote(&clean(s));
            let cmd = format!(
                "lb fleet pick {} {} --file PATH",
                id(&s.fleet.id),
                id(&self.attempt)
            );
            out.push_str(". ");
            out.push_str(&i18n::f(K::FlUnlisted, &[&more.to_string(), &cmd]));
        }
        out
    }

    pub(super) fn a11y_view(&self, st: &AppState, panel: Rect) -> Option<Snap> {
        let s = self.shown(st)?;
        let buttons = self.buttons(st);
        let label = |f: &File| {
            let mut l = vec![f.shown(), f.numbers()];
            l.extend(notes(&s, f));
            l.join(", ")
        };
        let more = st.fleets.problem.clone();
        Some(Snap {
            title: i18n::f(K::FlPickTitle, &[&s.attempt.id]),
            status: [Some(hint(s.fleet)), Some(self.status(&s)), more]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(". "),
            panel,
            list: i18n::t(K::RvFiles),
            items: s.files.iter().map(|f| (f.path.clone(), label(f))).collect(),
            checked: Some(
                s.files
                    .iter()
                    .map(|f| self.picked.contains(&f.path))
                    .collect(),
            ),
            selected: self.list.selected,
            on: self.on.and_then(|i| buttons.get(i)).map(|(b, _)| *b),
            buttons: buttons.iter().map(|(b, k)| (i18n::t(*k), *b)).collect(),
        })
    }
}

fn hint(f: &Fleet) -> String {
    i18n::f(K::FlPickHint, &[&clean(f.into().unwrap_or("HEAD"))])
}

/// Whether the file is merged already, and which other attempts changed it.
fn notes(s: &Shown, f: &File) -> Vec<String> {
    let mut out = Vec::new();
    let taken = s.attempt.merged.as_ref().is_some_and(|m| {
        let under = |d: &String| {
            let d = d.trim_end_matches('/');
            f.path == d || f.path.strip_prefix(d).is_some_and(|r| r.starts_with('/'))
        };
        m.files.iter().any(under)
    });
    if taken {
        out.push(i18n::t(K::FlHas).to_owned());
    }
    let mut others = s
        .fleet
        .shared
        .iter()
        .filter(|x| x.path == f.path)
        .flat_map(|x| &x.attempts)
        .filter(|a| **a != s.attempt.id);
    match (others.next(), others.count()) {
        (Some(a), 0) => out.push(i18n::f(K::FlAlso, &[&clean(a)])),
        (Some(_), n) => out.push(i18n::f(K::FlAlsoMany, &[&(n + 1).to_string()])),
        (None, _) => {}
    }
    out
}
