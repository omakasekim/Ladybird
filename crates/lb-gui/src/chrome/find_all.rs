//! Find in all panes (`search.all`, or `search.open` twice): one field over the matching lines of
//! every pane of every server, grouped by pane, the newest first. Choosing one goes there with the
//! find field open on the same text. The searching is in app/find_all.rs.

use super::search::{explain_toggles, text_toggle};
use super::style::*;
use super::widgets::{self, Edit, ListState, TextInput, hit};
use super::{Ctx, data};
use crate::i18n::{self, K};
use crate::model::{AppState, FindGroup, FindHit, FindTarget, Intent, Overlay};
use crate::ui::{Icon, Key, Rect, Weight};

const W: f32 = 720.0;
const INPUT_ROW: f32 = 48.0;
const HEAD: f32 = 28.0;
const ROW: f32 = 28.0;
const BTN: f32 = 24.0;
const PAD: f32 = 4.0;
/// Characters kept before a match that would otherwise be out of the row.
const LEAD: usize = 16;

#[derive(Default)]
pub struct FindAll {
    field: TextInput,
    regex: bool,
    case: bool,
    list: ListState,
    /// The chosen line, to find it again in newer results.
    chosen: Option<(String, String, i64)>,
    seen: u64,
    scroll: f32,
    panel: Rect,
}

/// The matches in the order shown.
fn flat(groups: &[FindGroup]) -> impl Iterator<Item = (&FindGroup, &FindHit)> {
    groups
        .iter()
        .flat_map(|g| g.hits.iter().map(move |h| (g, h)))
}

/// A pane's name and where it is ("claude", "api · main").
fn place(st: &AppState, g: &FindGroup) -> (String, String) {
    let Some(sv) = st.servers.get(&g.server) else {
        return (g.pane.clone(), String::new());
    };
    let (Some(p), Some((s, t))) = (sv.panes.get(&g.pane), data::locate(sv, &g.pane)) else {
        return (g.pane.clone(), sv.name.clone());
    };
    let place = data::place(sv, p, s, t, st.servers.len() > 1);
    (data::pane_name(p).to_owned(), place)
}

/// The line as shown: without its indent, and cut in front when the match would be far to the right.
/// With the match's bytes in it.
fn shown(h: &FindHit, max_chars: usize) -> (String, usize, usize) {
    let (a, b) = h.span;
    let indent = (h.text.len() - h.text.trim_start().len()).min(a);
    let text = &h.text[indent..];
    let (a, b) = (a - indent, b - indent);
    let before = text[..a].chars().count();
    let len = text[a..b].chars().count();
    if before <= LEAD || before + len <= max_chars {
        return (text.to_owned(), a, b);
    }
    let cut = text.char_indices().nth(before - LEAD).map_or(0, |(i, _)| i);
    let dots = '…'.len_utf8();
    (format!("…{}", &text[cut..]), a - cut + dots, b - cut + dots)
}

impl FindAll {
    /// What is being looked for: text, regex, case.
    pub fn query(&self) -> (String, bool, bool) {
        (self.field.text.clone(), self.regex, self.case)
    }

    /// Starts with this text, all of it selected.
    pub fn start(&mut self, query: Option<(String, bool, bool)>) {
        if let Some((text, regex, case)) = query.filter(|q| !q.0.is_empty()) {
            if text != self.field.text {
                self.chosen = None;
            }
            self.field.set(&text);
            (self.regex, self.case) = (regex, case);
        }
        self.field.select_all();
    }

    fn select(&mut self, st: &AppState, i: usize) {
        self.list.selected = i;
        self.chosen = flat(&st.find_all.groups)
            .nth(i)
            .map(|(g, h)| (g.server.clone(), g.pane.clone(), h.line));
    }

    pub fn draw(&mut self, cx: &mut Ctx, opened: bool) {
        let t = cx.t;
        let input = cx.input;
        let st = cx.state;
        let v = &st.find_all;
        if self.seen != v.generation {
            self.seen = v.generation;
            let old = self.chosen.as_ref();
            let same = flat(&v.groups).position(|(g, h)| {
                old.is_some_and(|(s, p, l)| *s == g.server && *p == g.pane && *l == h.line)
            });
            self.select(st, same.unwrap_or(0));
            if same.is_none() {
                self.scroll = 0.0;
            }
        }
        let n = flat(&v.groups).count();
        let win = cx.window;
        let top = (win.y + (win.h * 0.1).max(44.0)).round();
        let room = (win.bottom() - top - INPUT_ROW - HAIRLINE - 24.0).max(ROW);

        // Keys.
        let mut go = None;
        let mut changed = false;
        let mut follow = opened;
        if cx.keys {
            match self.field.handle(input) {
                Edit::Changed => changed = true,
                Edit::Submit if n > 0 => go = Some(self.list.selected),
                Edit::Cancel => cx.close(Overlay::FindAll),
                Edit::Submit | Edit::None => {}
            }
            let keys = input.keys.iter().filter(|k| !matches!(k, Key::Enter));
            let nav = crate::ui::Input {
                keys: keys.cloned().collect(),
                mods: input.mods,
                ..Default::default()
            };
            let before = self.list.selected;
            let page = (room / ROW) as usize;
            self.list.handle_keys(&nav, n, page.saturating_sub(1));
            if self.list.selected != before {
                self.select(st, self.list.selected);
                follow = true;
            }
        }

        // The rows: a head for each pane, then its lines.
        let notes = v.notes.len() as f32 * ROW;
        let heads = v.groups.len() as f32 * HEAD;
        let content = heads + n as f32 * ROW + notes;
        let body_h = if content > 0.0 { content } else { ROW }.min(room);
        let w = W.min(win.w - 48.0).max(200.0).round();
        let h = INPUT_ROW + HAIRLINE + 2.0 * PAD + body_h;
        let panel = Rect::new((win.x + (win.w - w) * 0.5).round(), top, w, h.round());
        self.panel = panel;
        widgets::panel(cx.p, panel, t);

        // Field, count, toggles.
        let (row, _) = panel.take_top(INPUT_ROW);
        let icon = Rect::new(row.x + 16.0, row.center_v(ICON), ICON, ICON);
        cx.p.icon(icon, Icon::Search, t.text_faint);
        let case_r = Rect::new(row.right() - 12.0 - BTN, row.center_v(BTN), BTN, BTN);
        let regex_r = Rect::new(case_r.x - 4.0 - BTN, case_r.y, BTN, BTN);
        let mut right = regex_r.x - 8.0;
        let total: usize = v.groups.iter().map(|g| g.total).sum();
        let count = match v.groups.len() {
            0 => String::new(),
            1 => i18n::f(K::FindAllOne, &[&total.to_string()]),
            p => i18n::f(K::FindAllCount, &[&total.to_string(), &p.to_string()]),
        };
        let (cw, clh) = cx.m.measure(cx.p, &count, FONT_XS, Weight::Regular);
        if !count.is_empty() && right - cw - (row.x + 40.0) > 160.0 {
            let x = (right - cw).round();
            let y = row.center_v(clh);
            cx.p.text(x, y, &count, FONT_XS, Weight::Regular, t.text_muted);
            right = x - 12.0;
        }
        let field_r = Rect::new(row.x + 40.0, row.y, (right - row.x - 40.0).max(0.0), row.h);
        let ph = i18n::t(K::ActFindAll);
        self.field
            .draw(cx.p, cx.m, input, field_r, t, ph, true, FONT_LG);
        explain_toggles(cx, regex_r, case_r);
        if text_toggle(cx.p, cx.m, input, regex_r, ".*", self.regex, t) {
            self.regex = !self.regex;
            changed = true;
        }
        if text_toggle(cx.p, cx.m, input, case_r, "Aa", self.case, t) {
            self.case = !self.case;
            changed = true;
        }
        let line = Rect::new(panel.x, row.bottom(), panel.w, HAIRLINE);
        cx.p.rect(line, 0.0, t.hairline);

        let body = Rect::new(panel.x, line.bottom() + PAD, panel.w, body_h);
        if content == 0.0 {
            let (msg, color) = if v.error.is_some() {
                (i18n::t(K::InvalidRegex), t.failed)
            } else if self.field.text.is_empty() {
                (i18n::t(K::FindAllHint), t.text_faint)
            } else if v.busy || changed {
                ("…", t.text_faint)
            } else {
                (i18n::t(K::NoResults), t.text_faint)
            };
            let lh = cx.m.line_h(cx.p, FONT, Weight::Regular);
            let (x, y, w) = (body.x + 16.0, body.center_v(lh), body.w - 32.0);
            cx.m.draw_fit(cx.p, x, y, msg, FONT, Weight::Regular, color, w);
        } else {
            if body.contains(input.mouse) && input.scroll != 0.0 {
                self.scroll += wheel_px(input.scroll);
            }
            if follow {
                self.follow(&v.groups, body_h);
            }
            self.scroll = self.scroll.clamp(0.0, (content - body_h).max(0.0));
            if let Some(i) = self.rows(cx, body) {
                go = Some(i);
            }
            let edge = body.inset(8.0, 0.0);
            if self.scroll > 0.0 {
                widgets::edge_fade(cx.p, edge, false, t.surface);
            }
            if self.scroll + body_h < content - 0.5 {
                widgets::edge_fade(cx.p, edge, true, t.surface);
            }
        }

        if changed {
            let (query, regex, case) = self.query();
            cx.out.push(Intent::FindAll { query, regex, case });
        } else if let Some((g, h)) = go.and_then(|i| flat(&v.groups).nth(i)) {
            cx.out.push(Intent::FindAllGo(FindTarget {
                server: g.server.clone(),
                pane: g.pane.clone(),
                line: h.line,
                text: h.text.clone(),
            }));
        } else if input.clicked && !panel.contains(input.mouse) {
            cx.close(Overlay::FindAll);
        }
    }

    /// Scrolls the chosen line into view, with its pane's head when it is the first.
    fn follow(&mut self, groups: &[FindGroup], view: f32) {
        let mut left = self.list.selected;
        let mut y = 0.0;
        for g in groups {
            if left < g.hits.len() {
                let top = y + if left == 0 {
                    0.0
                } else {
                    HEAD + left as f32 * ROW
                };
                let bottom = y + HEAD + (left + 1) as f32 * ROW;
                self.scroll = self.scroll.min(top).max(bottom - view);
                return;
            }
            left -= g.hits.len();
            y += HEAD + g.hits.len() as f32 * ROW;
        }
    }

    /// Draws what is in view; the row that was clicked.
    fn rows(&mut self, cx: &mut Ctx, body: Rect) -> Option<usize> {
        let (t, st, input) = (cx.t, cx.state, cx.input);
        let mut clicked = None;
        let lh_xs = cx.m.line_h(cx.p, FONT_XS, Weight::Medium);
        let lh = cx.m.line_h(cx.p, FONT_SM, Weight::Mono);
        let cell = cx.m.width(cx.p, "0", FONT_SM, Weight::Mono).max(1.0);
        let in_view = |r: Rect| r.bottom() > body.y && r.y < body.bottom();
        cx.p.push_clip(body);
        let mut y = body.y - self.scroll;
        let mut i = 0;
        for g in &st.find_all.groups {
            let r = Rect::new(body.x + 8.0, y, body.w - 16.0, HEAD);
            y += HEAD;
            if in_view(r) {
                let (name, at) = place(st, g);
                let ty = r.center_v(lh_xs) + 2.0;
                let count = if g.total > g.hits.len() {
                    let (shown, all) = (g.hits.len().to_string(), g.total.to_string());
                    i18n::f(K::FindAllNewest, &[&shown, &all])
                } else {
                    g.total.to_string()
                };
                let cw = cx.m.width(cx.p, &count, FONT_XS, Weight::Medium);
                let cx0 = (r.right() - 8.0 - cw).round();
                cx.p.text(cx0, ty, &count, FONT_XS, Weight::Medium, t.text_faint);
                let x = r.x + 8.0;
                let w = (cx0 - 12.0 - x).max(0.0);
                let nw =
                    cx.m.draw_fit(cx.p, x, ty, &name, FONT_XS, Weight::Medium, t.text, w);
                if w - nw > 40.0 {
                    let (x, w) = (x + nw + 8.0, w - nw - 8.0);
                    cx.m.draw_fit(cx.p, x, ty, &at, FONT_XS, Weight::Medium, t.text_faint, w);
                }
            }
            for h in &g.hits {
                let r = Rect::new(body.x + 8.0, y, body.w - 16.0, ROW);
                y += ROW;
                if in_view(r) {
                    let hh = hit(input, r);
                    let over = hh.hover && body.contains(input.mouse);
                    if i == self.list.selected {
                        cx.p.rect(r, RADIUS_SM, t.selected);
                    } else if over {
                        cx.p.rect(r, RADIUS_SM, t.hover);
                    }
                    if over && hh.clicked {
                        clicked = Some(i);
                    }
                    let x = r.x + 8.0;
                    let w = r.w - 16.0;
                    let (text, a, b) = shown(h, (w / cell) as usize);
                    let x0 = x + cx.m.width(cx.p, &text[..a], FONT_SM, Weight::Mono);
                    let x1 = x + cx.m.width(cx.p, &text[..b], FONT_SM, Weight::Mono);
                    let mark = Rect::new(
                        x0.floor(),
                        r.center_v(lh + 2.0),
                        (x1.min(x + w) - x0).ceil().max(0.0),
                        lh + 2.0,
                    );
                    cx.p.rect(mark, 2.0, t.search_match);
                    let ty = r.center_v(lh);
                    cx.m.draw_fit(cx.p, x, ty, &text, FONT_SM, Weight::Mono, t.text, w);
                }
                i += 1;
            }
        }
        for note in &st.find_all.notes {
            let r = Rect::new(body.x + 16.0, y, body.w - 32.0, ROW);
            y += ROW;
            let ty = r.center_v(lh_xs);
            cx.m.draw_fit(
                cx.p,
                r.x,
                ty,
                note,
                FONT_XS,
                Weight::Regular,
                t.text_muted,
                r.w,
            );
        }
        cx.p.pop_clip();
        clicked
    }

    pub fn a11y_view(&self, st: &AppState) -> Option<crate::a11y::FinderSnap> {
        let o = &st.overlays;
        if !o.find_all || o.palette || o.settings {
            return None;
        }
        let items = flat(&st.find_all.groups).map(|(g, h)| {
            let (name, at) = place(st, g);
            (h.text.trim().to_owned(), format!("{name} · {at}"))
        });
        Some(crate::a11y::FinderSnap {
            kind: crate::a11y::FinderKind::Other,
            title: Some(i18n::t(K::ActFindAll).to_owned()),
            placeholder: i18n::t(K::ActFindAll).to_owned(),
            query: self.field.text.clone(),
            items: items.collect(),
            selected: self.list.selected,
            panel: self.panel,
        })
    }

    pub fn a11y_select(&mut self, st: &AppState, row: usize) {
        if row < flat(&st.find_all.groups).count() {
            self.select(st, row);
        }
    }
}

#[cfg(test)]
#[path = "find_all_tests.rs"]
mod tests;
