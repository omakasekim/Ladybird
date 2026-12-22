//! The one list overlay behind several surfaces: the command palette, the session picker,
//! Lua `ui.pick` / `ui.input` prompts, and the `context.copy` / `context.send` pickers.
//! A fuzzy-filtered list under a text field, keyboard first.

use super::Ctx;
use super::data;
use super::fuzzy::Matcher;
use super::style::*;
use super::widgets::{self, Edit, ListState, TextInput, hit};
use crate::model::{ContextPick, ContextWhat, Focus, Intent, Overlay, ServerId};
use crate::ui::{Icon, Key, Rect, Weight};
use lb_proto::model::StatusState;
use serde_json::{Value, json};
use std::hash::{Hash, Hasher};

/// Built-in actions shown in the palette: (action, title).
pub const BUILTINS: &[(&str, &str)] = &[
    ("split.right", "Split right"),
    ("split.below", "Split down"),
    ("split.left", "Split left"),
    ("split.above", "Split up"),
    ("pane.close", "Close pane"),
    ("pane.zoom", "Zoom pane"),
    ("pane.focus.left", "Focus pane left"),
    ("pane.focus.right", "Focus pane right"),
    ("pane.focus.up", "Focus pane up"),
    ("pane.focus.down", "Focus pane down"),
    ("pane.resize.left", "Resize pane left"),
    ("pane.resize.right", "Resize pane right"),
    ("pane.resize.up", "Resize pane up"),
    ("pane.resize.down", "Resize pane down"),
    ("pane.fork", "Fork pane"),
    ("pane.restart", "Restart pane"),
    ("tab.new", "New tab"),
    ("tab.close", "Close tab"),
    ("tab.next", "Next tab"),
    ("tab.prev", "Previous tab"),
    ("session.new", "New session"),
    ("session.picker", "Go to session"),
    ("search.open", "Find in scrollback"),
    ("block.prev", "Previous command"),
    ("block.next", "Next command"),
    ("block.copy_output", "Copy command output"),
    ("hints.open", "Open link or file"),
    ("context.copy", "Copy context"),
    ("context.send", "Send context to pane"),
    ("copy", "Copy"),
    ("paste", "Paste"),
    ("clear", "Clear screen"),
    ("activity.toggle", "Activity"),
    ("sidebar.toggle", "Toggle sidebar"),
    ("settings.open", "Settings"),
    ("font.bigger", "Bigger font"),
    ("font.smaller", "Smaller font"),
    ("font.reset", "Reset font size"),
    ("mode.exit", "Exit key mode"),
    ("config.reload", "Reload config"),
];

/// Actions that never appear as plain palette rows (they need arguments or are the palette).
const HIDDEN: &[&str] = &["palette.open", "mode.enter", "tab.goto"];

#[derive(Clone, Debug)]
enum Act {
    Action(String, Value),
    Theme(String),
    Focus(Focus),
    Pick(String),
    What(ContextWhat),
    Target(ServerId, String),
}

#[derive(Clone, Debug)]
struct Item {
    title: String,
    detail: String,
    hint: String,
    hay: String,
    status: Option<StatusState>,
    agent: bool,
    act: Act,
}

impl Item {
    fn new(title: impl Into<String>, detail: impl Into<String>, act: Act) -> Item {
        let title = title.into();
        let detail = detail.into();
        let mut hay = String::with_capacity(title.len() + detail.len() + 1);
        hay.push_str(&title);
        hay.push(' ');
        hay.push_str(&detail);
        Item {
            title,
            detail,
            hint: String::new(),
            hay,
            status: None,
            agent: false,
            act,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Kind {
    Palette,
    Picker,
    Request(String),
    Context(ContextPick),
    Target(ContextWhat),
}

enum Outcome {
    None,
    Chosen(usize),
    Cancel,
}

#[derive(Default)]
pub struct Finder {
    kind: Option<Kind>,
    field: TextInput,
    list: ListState,
    matcher: Matcher,
    items: Vec<Item>,
    ranked: Vec<(u32, i32)>,
    sig: u64,
    /// Enter pressed in a free-text prompt.
    submitted: bool,
    /// Rect of the panel on the last frame.
    pub panel: Rect,
}

fn picker_sig(cx: &Ctx) -> u64 {
    let mut h = super::text::Fnv::default();
    for sv in data::servers(cx.state) {
        sv.id.hash(&mut h);
        std::mem::discriminant(&sv.conn).hash(&mut h);
        for s in &sv.sessions {
            s.id.hash(&mut h);
            s.name.hash(&mut h);
            for t in &s.tabs {
                t.id.hash(&mut h);
                t.title.hash(&mut h);
            }
        }
        for p in sv.panes.values() {
            p.id.hash(&mut h);
            p.title.hash(&mut h);
            p.label.hash(&mut h);
            data::rank(p.status.state).hash(&mut h);
        }
    }
    h.finish()
}

impl Finder {
    fn open(&mut self, kind: Kind) {
        self.kind = Some(kind);
        self.field.clear();
        self.list.reset();
        self.items.clear();
        self.ranked.clear();
        self.matcher.set_query("");
        self.sig = 0;
        self.submitted = false;
    }

    fn rerank(&mut self) {
        self.matcher.set_query(&self.field.text);
        self.matcher
            .rank(self.items.iter().map(|i| i.hay.as_str()), &mut self.ranked);
    }

    fn ensure(&mut self, cx: &Ctx, kind: Kind, opened: bool) {
        if opened || self.kind.as_ref() != Some(&kind) {
            self.open(kind.clone());
            match &kind {
                Kind::Palette => self.build_palette(cx),
                Kind::Picker => self.build_picker(cx),
                Kind::Request(_) => self.build_request(cx),
                Kind::Context(_) => self.build_context(cx),
                Kind::Target(_) => self.build_targets(cx),
            }
            if kind == Kind::Picker {
                self.sig = picker_sig(cx);
            }
            self.rerank();
        } else if kind == Kind::Picker {
            let s = picker_sig(cx);
            if s != self.sig {
                self.sig = s;
                self.items.clear();
                self.build_picker(cx);
                self.rerank();
            }
        }
    }

    // --- item sources -----------------------------------------------------------------------

    fn build_palette(&mut self, cx: &Ctx) {
        let st = cx.state;
        let null = Value::Null;
        for (name, title) in BUILTINS {
            let mut it = Item::new(*title, *name, Act::Action((*name).into(), json!({})));
            if let Some(k) = data::binding_for(st, name, &null) {
                data::format_keys(k, &mut it.hint);
            }
            self.items.push(it);
        }
        if let Some(cfg) = &st.config {
            for name in cfg.modes.keys() {
                let args = json!({ "name": name });
                let mut it = Item::new(
                    format!("Enter mode: {name}"),
                    "mode.enter",
                    Act::Action("mode.enter".into(), args.clone()),
                );
                if let Some(k) = data::binding_for(st, "mode.enter", &args) {
                    data::format_keys(k, &mut it.hint);
                }
                self.items.push(it);
            }
            for a in &cfg.actions {
                // The server lists built-ins too; ours have curated titles.
                if HIDDEN.contains(&a.name.as_str()) || BUILTINS.iter().any(|(n, _)| *n == a.name) {
                    continue;
                }
                let title = if a.description.is_empty() {
                    a.name.clone()
                } else {
                    a.description.clone()
                };
                let mut it = Item::new(
                    title,
                    a.name.as_str(),
                    Act::Action(a.name.clone(), json!({})),
                );
                if let Some(k) = data::binding_for(st, &a.name, &null) {
                    data::format_keys(k, &mut it.hint);
                }
                self.items.push(it);
            }
        }
        let themes = if st.themes.is_empty() {
            crate::theme::builtin()
        } else {
            st.themes.clone()
        };
        for t in themes {
            if t.name != st.theme.name {
                self.items.push(Item::new(
                    format!("Theme: {}", t.name),
                    "",
                    Act::Theme(t.name),
                ));
            }
        }
    }

    fn build_picker(&mut self, cx: &Ctx) {
        let multi = cx.state.servers.len() > 1;
        for sv in data::servers(cx.state) {
            for s in &sv.sessions {
                let detail = if multi {
                    format!("{} tabs · {}", s.tabs.len(), sv.name)
                } else {
                    format!("{} tabs", s.tabs.len())
                };
                if let Some(f) = data::focus_session(sv, s) {
                    let mut it = Item::new(s.name.as_str(), detail, Act::Focus(f));
                    let mut best = StatusState::Idle;
                    for t in &s.tabs {
                        let ts = data::tab_status(t, sv);
                        if data::rank(ts) > data::rank(best) {
                            best = ts;
                        }
                    }
                    it.status = Some(best);
                    self.items.push(it);
                }
                for t in &s.tabs {
                    let title = data::tab_title(t, sv);
                    let mut detail = s.name.clone();
                    if multi {
                        detail.push_str(" · ");
                        detail.push_str(&sv.name);
                    }
                    if let Some(f) = data::focus_tab(sv, s, t) {
                        let mut it = Item::new(title, detail.clone(), Act::Focus(f));
                        it.status = Some(data::tab_status(t, sv));
                        self.items.push(it);
                    }
                    let single = data::pane_count(&t.layout) == 1;
                    if !single || has_label(t, sv) {
                        data::for_each_pane(&t.layout, &mut |id| {
                            let Some(p) = sv.panes.get(id) else { return };
                            // A lone pane named like its tab adds nothing.
                            if single && data::pane_name(p) == title {
                                return;
                            }
                            let Some(f) = data::focus_pane(sv, id) else {
                                return;
                            };
                            let mut it = Item::new(
                                data::pane_name(p),
                                format!("{title} · {detail}"),
                                Act::Focus(f),
                            );
                            if let Some(l) = &p.label {
                                it.hay.push(' ');
                                it.hay.push_str(l);
                            }
                            if let Some(g) = &p.git {
                                it.hay.push(' ');
                                it.hay.push_str(&g.repo);
                            }
                            it.status = Some(p.status.state);
                            it.agent = p.agent.is_some();
                            self.items.push(it);
                        });
                    }
                }
            }
        }
    }

    fn build_request(&mut self, cx: &Ctx) {
        if let Some(r) = &cx.state.ui_request
            && let Some(items) = &r.items
        {
            for s in items {
                self.items
                    .push(Item::new(s.as_str(), "", Act::Pick(s.clone())));
            }
        }
    }

    fn build_context(&mut self, cx: &Ctx) {
        let cwd = cx
            .state
            .focus
            .as_ref()
            .and_then(|f| cx.state.servers.get(&f.server)?.panes.get(&f.pane))
            .map(|p| p.cwd.clone())
            .unwrap_or_default();
        let mut a = Item::new(
            "Last command output",
            "",
            Act::What(ContextWhat::LastOutput),
        );
        if let Some(k) = data::binding_for(cx.state, "block.copy_output", &Value::Null) {
            data::format_keys(k, &mut a.hint);
        }
        self.items.push(a);
        self.items.push(Item::new(
            "Working directory",
            cwd,
            Act::What(ContextWhat::Cwd),
        ));
        self.items.push(Item::new(
            "Selection with file:line",
            "",
            Act::What(ContextWhat::Selection),
        ));
    }

    fn build_targets(&mut self, cx: &Ctx) {
        let focus = cx.state.focus.as_ref();
        for sv in data::servers(cx.state) {
            for (id, p) in &sv.panes {
                if focus.is_some_and(|f| f.server == sv.id && &f.pane == id) {
                    continue;
                }
                let detail = match data::locate(sv, id) {
                    Some((s, t)) => {
                        format!("{} · {} · {}", data::tab_title(t, sv), s.name, sv.name)
                    }
                    None => sv.name.clone(),
                };
                let mut it = Item::new(
                    data::pane_name(p),
                    detail,
                    Act::Target(sv.id.clone(), id.clone()),
                );
                it.status = Some(p.status.state);
                it.agent = p.agent.is_some();
                self.items.push(it);
            }
        }
    }

    // --- surfaces ---------------------------------------------------------------------------

    pub fn draw_palette(&mut self, cx: &mut Ctx, opened: bool) {
        self.ensure(cx, Kind::Palette, opened);
        match self.draw_list(cx, "Type a command", None, true) {
            Outcome::Chosen(i) => {
                let act = self.items[i].act.clone();
                cx.close(Overlay::Palette);
                emit(cx, act);
            }
            Outcome::Cancel => cx.close(Overlay::Palette),
            Outcome::None => {}
        }
    }

    pub fn draw_picker(&mut self, cx: &mut Ctx, opened: bool) {
        self.ensure(cx, Kind::Picker, opened);
        match self.draw_list(cx, "Go to session, tab or pane", None, true) {
            Outcome::Chosen(i) => {
                let act = self.items[i].act.clone();
                cx.close(Overlay::Picker);
                emit(cx, act);
            }
            Outcome::Cancel => cx.close(Overlay::Picker),
            Outcome::None => {}
        }
    }

    pub fn draw_request(&mut self, cx: &mut Ctx, opened: bool) {
        let Some(req) = cx.state.ui_request.as_ref() else {
            return;
        };
        self.ensure(cx, Kind::Request(req.request_id.clone()), opened);
        let pick = req.items.is_some();
        let ph = req
            .placeholder
            .as_deref()
            .unwrap_or(if pick { "Filter" } else { "" });
        let title = req.title.as_str();
        match self.draw_list(cx, ph, Some(title), pick) {
            Outcome::Chosen(i) => {
                let v = match &self.items[i].act {
                    Act::Pick(s) => s.clone(),
                    _ => return,
                };
                cx.out.push(Intent::UiRespond { value: Some(v) });
            }
            Outcome::Cancel => cx.out.push(Intent::UiRespond { value: None }),
            Outcome::None => {
                // Free-text input: Enter submits the text.
                if !pick && self.submitted {
                    self.submitted = false;
                    cx.out.push(Intent::UiRespond {
                        value: Some(self.field.text.clone()),
                    });
                }
            }
        }
    }

    /// `context.copy` / `context.send`: what to take, then (for send) which pane.
    pub fn draw_context(&mut self, cx: &mut Ctx, pick: ContextPick, opened: bool) {
        let kind = match (&self.kind, opened) {
            (Some(k @ Kind::Target(_)), false) => k.clone(),
            _ => Kind::Context(pick),
        };
        self.ensure(cx, kind.clone(), opened);
        let title = match (&kind, pick) {
            (Kind::Target(_), _) => "Send to pane",
            (_, ContextPick::Copy) => "Copy context",
            (_, ContextPick::Send) => "Send context",
        };
        let ph = if matches!(kind, Kind::Target(_)) {
            "Pane"
        } else {
            "Filter"
        };
        match self.draw_list(cx, ph, Some(title), true) {
            Outcome::Chosen(i) => match (self.items[i].act.clone(), pick) {
                (Act::What(what), ContextPick::Copy) => {
                    cx.out.push(Intent::Context { what, to: None })
                }
                (Act::What(what), ContextPick::Send) => {
                    self.open(Kind::Target(what));
                    self.build_targets(cx);
                    self.rerank();
                }
                (Act::Target(server, pane), _) => {
                    if let Some(Kind::Target(what)) = self.kind {
                        cx.out.push(Intent::Context {
                            what,
                            to: Some((server, pane)),
                        });
                    }
                }
                _ => {}
            },
            Outcome::Cancel => cx.out.push(Intent::ContextClose),
            Outcome::None => {}
        }
    }
}

fn has_label(t: &lb_proto::model::Tab, sv: &crate::model::ServerView) -> bool {
    let mut any = false;
    data::for_each_pane(&t.layout, &mut |id| {
        any |= sv.panes.get(id).is_some_and(|p| p.label.is_some())
    });
    any
}

fn emit(cx: &mut Ctx, act: Act) {
    match act {
        Act::Action(name, args) => cx.out.push(Intent::Action { name, args }),
        Act::Theme(n) => cx.out.push(Intent::SetTheme(n)),
        Act::Focus(f) => cx.out.push(Intent::Focus(f)),
        Act::Pick(v) => cx.out.push(Intent::UiRespond { value: Some(v) }),
        Act::What(what) => cx.out.push(Intent::Context { what, to: None }),
        Act::Target(s, p) => cx.out.push(Intent::Context {
            what: ContextWhat::LastOutput,
            to: Some((s, p)),
        }),
    }
}

const ROW: f32 = 36.0;
const INPUT_ROW: f32 = 48.0;
const TITLE_ROW: f32 = 32.0;

impl Finder {
    /// Draws the panel, handles keys and mouse. `list` = false for a bare text prompt.
    fn draw_list(
        &mut self,
        cx: &mut Ctx,
        placeholder: &str,
        title: Option<&str>,
        list: bool,
    ) -> Outcome {
        let t = cx.t;
        let input = cx.input;
        let win = cx.window;
        // Keys.
        let mut out = Outcome::None;
        let mut changed = false;
        if cx.keys {
            match self.field.handle(input) {
                Edit::Submit => {
                    if list {
                        if let Some(&(i, _)) = self.ranked.get(self.list.selected) {
                            out = Outcome::Chosen(i as usize);
                        }
                    } else {
                        self.submitted = true;
                    }
                }
                Edit::Cancel => out = Outcome::Cancel,
                Edit::Changed => changed = true,
                Edit::None => {}
            }
        }
        if changed {
            self.rerank();
            self.list.reset();
        }
        let n = if list { self.ranked.len() } else { 0 };
        let max_rows =
            PALETTE_MAX_ROWS.min(((win.h * 0.7 - INPUT_ROW) / ROW).floor().max(1.0) as usize);
        if cx.keys && list {
            let nav = crate::ui::Input {
                keys: input
                    .keys
                    .iter()
                    .filter(|k| !matches!(k, Key::Enter))
                    .cloned()
                    .collect(),
                mods: input.mods,
                ..Default::default()
            };
            if !nav.keys.is_empty() {
                self.list.handle_keys(&nav, n, max_rows);
            }
        }

        let w = PALETTE_W.min(win.w - 48.0).max(200.0);
        let visible = n.min(max_rows);
        let body_h = if !list {
            0.0
        } else if n == 0 {
            ROW + 8.0
        } else {
            visible as f32 * ROW + 8.0
        };
        let head_h = title.map_or(0.0, |_| TITLE_ROW);
        let h = head_h + INPUT_ROW + if list { HAIRLINE + body_h } else { 0.0 };
        let y = (win.y + (win.h * 0.16).max(56.0)).round();
        let panel = Rect::new((win.x + (win.w - w) * 0.5).round(), y, w.round(), h);
        self.panel = panel;
        widgets::panel(cx.p, panel, t);

        // Title row.
        let mut y = panel.y;
        if let Some(title) = title {
            let lh = cx.m.line_h(cx.p, FONT_SM, Weight::Medium);
            let r = Rect::new(panel.x, y, panel.w, TITLE_ROW);
            cx.m.draw_fit(
                cx.p,
                panel.x + 16.0,
                r.center_v(lh) + 4.0,
                title,
                FONT_SM,
                Weight::Medium,
                t.text_muted,
                panel.w - 32.0,
            );
            y += TITLE_ROW;
        }

        // Input row.
        let ir = Rect::new(panel.x, y, panel.w, INPUT_ROW);
        cx.p.icon(
            Rect::new(ir.x + 16.0, ir.center_v(ICON), ICON, ICON),
            Icon::Search,
            t.text_faint,
        );
        let field_r = Rect::new(ir.x + 40.0, ir.y, ir.w - 56.0, ir.h);
        self.field
            .draw(cx.p, cx.m, input, field_r, t, placeholder, true, FONT_LG);
        y += INPUT_ROW;
        if !list {
            return self.outside(cx, out);
        }
        cx.p.rect(Rect::new(panel.x, y, panel.w, HAIRLINE), 0.0, t.hairline);
        y += HAIRLINE + 4.0;

        // Rows.
        let body = Rect::new(panel.x, y, panel.w, visible.max(1) as f32 * ROW);
        if n == 0 {
            let lh = cx.m.line_h(cx.p, FONT, Weight::Regular);
            cx.p.text(
                panel.x + 16.0,
                body.center_v(lh),
                "No matches",
                FONT,
                Weight::Regular,
                t.text_faint,
            );
            return self.outside(cx, out);
        }
        if body.contains(input.mouse) && input.scroll != 0.0 {
            self.list.scroll(wheel_px(input.scroll) / ROW, n, visible);
        }
        self.list.top = self.list.top.min(n.saturating_sub(visible));
        cx.p.push_clip(body);
        let lh = cx.m.line_h(cx.p, FONT, Weight::Regular);
        let lh_sm = cx.m.line_h(cx.p, FONT_SM, Weight::Regular);
        for row in 0..visible {
            let ri = self.list.top + row;
            let Some(&(ii, _)) = self.ranked.get(ri) else {
                break;
            };
            let item = &self.items[ii as usize];
            let r = Rect::new(panel.x + 8.0, y + row as f32 * ROW, panel.w - 16.0, ROW);
            let hh = hit(input, r);
            if ri == self.list.selected {
                cx.p.rect(r, RADIUS_SM, t.selected);
            } else if hh.hover {
                cx.p.rect(r, RADIUS_SM, t.hover);
            }
            if hh.clicked {
                self.list.selected = ri;
                out = Outcome::Chosen(ii as usize);
            }
            let mut x = r.x + 12.0;
            let cy = r.y + r.h * 0.5;
            if item.agent {
                let c = item.status.map_or(t.text_muted, |s| status_or_muted(t, s));
                cx.p.icon(Rect::new(x - 1.0, cy - 7.0, 14.0, 14.0), Icon::Agent, c);
                x += 24.0;
            } else if let Some(s) = item.status {
                if s == StatusState::Idle {
                    widgets::dot(cx.p, x + DOT * 0.5, cy, DOT, t.idle, None);
                } else {
                    widgets::dot(cx.p, x + DOT * 0.5, cy, DOT, t.status(s), None);
                }
                x += 24.0;
            }
            let hint_w = if item.hint.is_empty() {
                0.0
            } else {
                widgets::key_hint(cx.p, cx.m, r.right() - 8.0, cy, &item.hint, t) + 12.0
            };
            let avail = r.right() - 12.0 - hint_w - x;
            let tw = cx.m.draw_fit(
                cx.p,
                x,
                r.center_v(lh),
                &item.title,
                FONT,
                Weight::Regular,
                t.text,
                avail,
            );
            if !item.detail.is_empty() && avail - tw > 40.0 {
                cx.m.draw_fit(
                    cx.p,
                    x + tw + 12.0,
                    r.center_v(lh_sm) + 1.0,
                    &item.detail,
                    FONT_SM,
                    Weight::Regular,
                    t.text_faint,
                    avail - tw - 12.0,
                );
            }
        }
        cx.p.pop_clip();
        self.outside(cx, out)
    }

    fn outside(&self, cx: &Ctx, out: Outcome) -> Outcome {
        if matches!(out, Outcome::None) && cx.input.clicked && !self.panel.contains(cx.input.mouse)
        {
            Outcome::Cancel
        } else {
            out
        }
    }

    /// Items shown, in order (tests).
    #[cfg(test)]
    pub fn shown(&self) -> impl Iterator<Item = &str> {
        self.ranked
            .iter()
            .map(|(i, _)| self.items[*i as usize].title.as_str())
    }
}

fn status_or_muted(t: &crate::theme::Resolved, s: StatusState) -> crate::ui::Rgba {
    if s == StatusState::Idle {
        t.text_muted
    } else {
        t.status(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chrome::testing::*;
    use crate::chrome::text::Measurer;
    use crate::model::{AppState, UiRequest};
    use crate::theme::Resolved;
    use crate::ui::Input;

    #[derive(Clone, Copy)]
    enum S {
        Palette,
        Picker,
        Request,
        Context(ContextPick),
    }

    struct H {
        f: Finder,
        m: Measurer,
        t: Resolved,
        first: bool,
    }

    impl H {
        fn new() -> H {
            H {
                f: Finder::default(),
                m: Measurer::default(),
                t: Resolved::default(),
                first: true,
            }
        }
        fn frame(&mut self, st: &AppState, s: S, input: &Input) -> (Recorder, Vec<Intent>) {
            let mut p = Recorder::default();
            let mut out = Vec::new();
            let mut cx = Ctx {
                p: &mut p,
                m: &mut self.m,
                input,
                state: st,
                t: &self.t,
                out: &mut out,
                keys: true,
                window: Rect::new(0.0, 0.0, 1000.0, 700.0),
                redraw_in: None,
            };
            let o = std::mem::replace(&mut self.first, false);
            match s {
                S::Palette => self.f.draw_palette(&mut cx, o),
                S::Picker => self.f.draw_picker(&mut cx, o),
                S::Request => self.f.draw_request(&mut cx, o),
                S::Context(c) => self.f.draw_context(&mut cx, c, o),
            }
            assert_eq!(p.clip_depth, 0);
            (p, out)
        }
    }

    fn typed(s: &str) -> Input {
        Input {
            text: s.into(),
            ..Default::default()
        }
    }
    fn key(k: Key) -> Input {
        Input {
            keys: vec![k],
            ..Default::default()
        }
    }

    #[test]
    fn palette_lists_builtins_lua_modes_and_hints() {
        let st = fixture();
        let mut h = H::new();
        let (p, _) = h.frame(&st, S::Palette, &Input::default());
        assert!(p.has_text("Split right"));
        assert!(p.has_text("⌘D"), "binding hint");
        assert_eq!(p.count_shadows(), 1);
        let all: Vec<_> = h.f.shown().collect();
        assert!(all.contains(&"Run deploy in a split"), "lua action");
        assert!(all.contains(&"Enter mode: resize"));
        assert!(all.contains(&"Theme: Ladybird Day"));
        assert!(all.contains(&"Copy context"));
        assert!(all.contains(&"Previous command"));
    }

    #[test]
    fn palette_dedupes_server_builtins() {
        let mut st = fixture();
        if let Some(cfg) = &mut st.config {
            for n in ["split.right", "palette.open", "tab.goto", "mode.enter"] {
                cfg.actions.push(lb_proto::ActionInfo {
                    name: n.into(),
                    description: "x".into(),
                });
            }
        }
        let mut h = H::new();
        h.frame(&st, S::Palette, &Input::default());
        assert_eq!(h.f.shown().filter(|s| *s == "Split right").count(), 1);
        assert!(!h.f.shown().any(|s| s == "x"));
    }

    #[test]
    fn palette_fuzzy_then_enter_runs_and_closes() {
        let st = fixture();
        let mut h = H::new();
        h.frame(&st, S::Palette, &Input::default());
        h.frame(&st, S::Palette, &typed("splt rig"));
        assert_eq!(h.f.shown().next(), Some("Split right"));
        let (_, out) = h.frame(&st, S::Palette, &key(Key::Enter));
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::Action { name, .. } if name == "split.right"))
        );
        assert!(out.iter().any(|i| matches!(
            i,
            Intent::SetOverlay {
                which: Overlay::Palette,
                open: false
            }
        )));
    }

    #[test]
    fn palette_arrows_and_mode_args() {
        let st = fixture();
        let mut h = H::new();
        h.frame(&st, S::Palette, &Input::default());
        h.frame(&st, S::Palette, &typed("mode resize"));
        let (_, out) = h.frame(&st, S::Palette, &key(Key::Enter));
        assert!(out.iter().any(|i| matches!(i, Intent::Action { name, args } if name == "mode.enter" && args["name"] == "resize")));
        let mut h = H::new();
        h.frame(&st, S::Palette, &Input::default());
        h.frame(&st, S::Palette, &key(Key::Down));
        let (_, out) = h.frame(&st, S::Palette, &key(Key::Enter));
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::Action { name, .. } if name == "split.below"))
        );
    }

    #[test]
    fn palette_no_matches_and_escape() {
        let st = fixture();
        let mut h = H::new();
        h.frame(&st, S::Palette, &Input::default());
        let (p, _) = h.frame(&st, S::Palette, &typed("qqqqzzzz"));
        let (p2, _) = h.frame(&st, S::Palette, &Input::default());
        assert!(p.has_text("No matches") || p2.has_text("No matches"));
        let (_, out) = h.frame(&st, S::Palette, &key(Key::Escape));
        assert!(out.iter().any(|i| matches!(
            i,
            Intent::SetOverlay {
                which: Overlay::Palette,
                open: false
            }
        )));
    }

    #[test]
    fn picker_spans_servers_and_focuses() {
        let st = fixture();
        let mut h = H::new();
        h.frame(&st, S::Picker, &Input::default());
        let all: Vec<_> = h.f.shown().collect();
        for s in ["main", "agents", "claude", "codex", "ci", "deploy", "notes"] {
            assert!(all.contains(&s), "{s} in {all:?}");
        }
        h.frame(&st, S::Picker, &typed("dep"));
        let (_, out) = h.frame(&st, S::Picker, &key(Key::Enter));
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::Focus(f) if f.server == "build" && f.pane == "p1")),
            "{out:?}"
        );
    }

    #[test]
    fn picker_click_row_and_outside_click() {
        let st = fixture();
        let mut h = H::new();
        let (p, _) = h.frame(&st, S::Picker, &Input::default());
        let (x, y) = p.text_pos("agents").unwrap();
        let (_, out) = h.frame(
            &st,
            S::Picker,
            &Input {
                mouse: (x + 5.0, y + 5.0),
                clicked: true,
                down: true,
                ..Default::default()
            },
        );
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::Focus(f) if f.tab == "t1"))
        );
        let (_, out) = h.frame(
            &st,
            S::Picker,
            &Input {
                mouse: (5.0, 690.0),
                clicked: true,
                down: true,
                ..Default::default()
            },
        );
        assert!(out.iter().any(|i| matches!(
            i,
            Intent::SetOverlay {
                which: Overlay::Picker,
                open: false
            }
        )));
    }

    #[test]
    fn picker_refreshes_when_state_changes() {
        let mut st = fixture();
        let mut h = H::new();
        h.frame(&st, S::Picker, &Input::default());
        if let Some(sv) = st.servers.get_mut("local") {
            sv.sessions[1].tabs.push(tab("t9", "brand new", &["p5"]));
        }
        h.frame(&st, S::Picker, &Input::default());
        assert!(h.f.shown().any(|s| s == "brand new"));
    }

    #[test]
    fn lua_pick_and_input() {
        let mut st = fixture();
        st.ui_request = Some(UiRequest {
            server: "local".into(),
            request_id: "r1".into(),
            title: "Environment".into(),
            items: Some(vec!["staging".into(), "production".into()]),
            placeholder: None,
        });
        let mut h = H::new();
        let (p, _) = h.frame(&st, S::Request, &Input::default());
        assert!(p.has_text("Environment"));
        h.frame(&st, S::Request, &typed("prod"));
        let (_, out) = h.frame(&st, S::Request, &key(Key::Enter));
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::UiRespond { value: Some(v) } if v == "production"))
        );

        st.ui_request = Some(UiRequest {
            server: "local".into(),
            request_id: "r2".into(),
            title: "Branch name".into(),
            items: None,
            placeholder: Some("feature/…".into()),
        });
        let mut h = H::new();
        h.frame(&st, S::Request, &Input::default());
        h.frame(&st, S::Request, &typed("fix-1"));
        let (_, out) = h.frame(&st, S::Request, &key(Key::Enter));
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::UiRespond { value: Some(v) } if v == "fix-1")),
            "{out:?}"
        );
        let (_, out) = h.frame(&st, S::Request, &key(Key::Escape));
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::UiRespond { value: None }))
        );
    }

    #[test]
    fn context_copy_and_send_flow() {
        let st = fixture();
        let mut h = H::new();
        let (p, _) = h.frame(&st, S::Context(ContextPick::Copy), &Input::default());
        assert!(p.has_text("Copy context"));
        assert_eq!(h.f.shown().count(), 3);
        h.frame(&st, S::Context(ContextPick::Copy), &key(Key::Down));
        let (_, out) = h.frame(&st, S::Context(ContextPick::Copy), &key(Key::Enter));
        assert!(out.iter().any(|i| matches!(
            i,
            Intent::Context {
                what: ContextWhat::Cwd,
                to: None
            }
        )));

        let mut h = H::new();
        h.frame(&st, S::Context(ContextPick::Send), &Input::default());
        let (_, out) = h.frame(&st, S::Context(ContextPick::Send), &key(Key::Enter));
        assert!(out.is_empty(), "first step only picks what to send");
        let (p, _) = h.frame(&st, S::Context(ContextPick::Send), &Input::default());
        assert!(p.has_text("Send to pane"));
        assert!(
            !h.f.shown().any(|s| s == "claude"),
            "focused pane is not a target"
        );
        h.frame(&st, S::Context(ContextPick::Send), &typed("codex"));
        let (_, out) = h.frame(&st, S::Context(ContextPick::Send), &key(Key::Enter));
        assert!(out.iter().any(|i| matches!(i, Intent::Context { what: ContextWhat::LastOutput, to: Some((s, p)) } if s == "local" && p == "p2")), "{out:?}");
        let (_, out) = h.frame(&st, S::Context(ContextPick::Send), &key(Key::Escape));
        assert!(out.iter().any(|i| matches!(i, Intent::ContextClose)));
    }

    #[test]
    fn long_lists_scroll_with_selection() {
        let mut st = fixture();
        if let Some(sv) = st.servers.get_mut("local") {
            for i in 0..50 {
                sv.sessions[1]
                    .tabs
                    .push(tab(&format!("x{i}"), &format!("tab {i}"), &["p5"]));
            }
        }
        let mut h = H::new();
        h.frame(&st, S::Picker, &Input::default());
        for _ in 0..20 {
            h.frame(&st, S::Picker, &key(Key::Down));
        }
        assert_eq!(h.f.list.selected, 20);
        assert!(h.f.list.top > 0);
        let (p, _) = h.frame(&st, S::Picker, &Input::default());
        assert!(p.texts().len() < 40, "only visible rows drawn");
    }
}
