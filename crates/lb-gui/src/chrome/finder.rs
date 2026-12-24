//! The one list overlay behind several surfaces: the command palette, the session picker,
//! Lua `ui.pick` / `ui.input` prompts, the `context.copy` / `context.send` pickers and the
//! command history (`history.open`).
//! A fuzzy-filtered list under a text field, keyboard first.

use super::Ctx;
use super::data;
use super::fuzzy::Matcher;
use super::recents::{self, Recents};
use super::style::*;
use super::widgets::{self, Edit, ListState, TextInput, hit};
use crate::i18n::{self, K};
use crate::model::{
    AppState, ContextPick, ContextWhat, Focus, Intent, Overlay, ServerId, sanitize_command,
};
use crate::ui::{Icon, Key, Rect, Weight};
use lb_proto::model::{Agent, StatusState};
use serde_json::{Value, json};
use std::hash::{Hash, Hasher};
use std::path::PathBuf;

/// Built-in actions shown in the palette: (action, title). Before anything is typed or used, the
/// first nine are what a newcomer sees of the program, so what most people need comes first.
pub const BUILTINS: &[(&str, &str)] = &[
    ("tab.new", "New tab"),
    ("split.right", "Split right"),
    ("split.below", "Split down"),
    ("session.picker", "Go to session"),
    ("search.open", "Find in scrollback"),
    ("history.open", "Command history"),
    ("agents.next", "Go to waiting agent"),
    ("agents.overview", "Agents overview"),
    ("settings.open", "Settings"),
    ("session.new", "New session"),
    ("sidebar.toggle", "Toggle sidebar"),
    ("activity.toggle", "Activity"),
    ("review.open", "Review agent worktrees"),
    ("search.all", "Find in all panes"),
    ("layouts.open", "Layouts…"),
    ("domain.pick", "New tab on host…"),
    ("pane.zoom", "Zoom pane"),
    ("close.undo", "Undo close"),
    ("pane.close", "Close pane"),
    ("tab.close", "Close tab"),
    ("session.close", "Close session"),
    ("tab.rename", "Rename tab…"),
    ("session.rename", "Rename session…"),
    ("layouts.save", "Save session as layout…"),
    ("block.prev", "Previous command"),
    ("block.next", "Next command"),
    ("block.copy_output", "Copy command output"),
    ("block.menu", "Command actions…"),
    ("block.copy_last_output", "Copy last output"),
    ("block.copy_command", "Copy command"),
    ("block.copy_block", "Copy command and output"),
    ("block.select", "Select command output"),
    ("block.rerun", "Rerun command"),
    ("block.search", "Find in command output"),
    ("block.fold", "Fold or unfold output"),
    ("block.unfold_all", "Unfold all output"),
    ("block.pager", "Open output in pager"),
    ("block.send", "Send command to an agent…"),
    ("copy", "Copy"),
    ("paste", "Paste"),
    ("clear", "Clear screen"),
    ("hints.open", "Open link or file"),
    ("hints.select", "Quick select"),
    ("copy_mode.open", "Copy mode"),
    ("context.copy", "Copy context"),
    ("context.send", "Send context to pane"),
    ("runbook.open", "Run runbook…"),
    ("split.left", "Split left"),
    ("split.above", "Split up"),
    ("pane.focus.left", "Focus pane left"),
    ("pane.focus.right", "Focus pane right"),
    ("pane.focus.up", "Focus pane up"),
    ("pane.focus.down", "Focus pane down"),
    ("pane.resize.left", "Resize pane left"),
    ("pane.resize.right", "Resize pane right"),
    ("pane.resize.up", "Resize pane up"),
    ("pane.resize.down", "Resize pane down"),
    ("pane.move.left", "Move pane left"),
    ("pane.move.right", "Move pane right"),
    ("pane.move.up", "Move pane up"),
    ("pane.move.down", "Move pane down"),
    ("pane.fork", "Fork pane"),
    ("pane.restart", "Restart pane"),
    ("tab.next", "Next tab"),
    ("tab.prev", "Previous tab"),
    ("font.bigger", "Bigger font"),
    ("font.smaller", "Smaller font"),
    ("font.reset", "Reset font size"),
    ("palette.keys", "Keyboard shortcuts"),
    ("welcome.open", "Getting started"),
    ("mode.exit", "Exit key mode"),
    ("config.edit", "Edit init.lua"),
    ("config.reload", "Reload config"),
    ("server.log", "Open the server log"),
    ("app.quit", "Quit Ladybird"),
];

/// Opens the palette as the list of keyboard shortcuts.
const KEYS: &str = "palette.keys";

/// Actions that never appear as plain palette rows (they need arguments or are the palette).
const HIDDEN: &[&str] = &["palette.open", "mode.enter", "tab.goto", "block.goto"];

/// Other words that find an action, in the languages of the window.
fn words(action: &str) -> &'static str {
    match action {
        "agents.overview" => "claude codex gemini aider 클로드 코덱스 제미나이",
        "agents.next" => "claude codex gemini aider approval 클로드 코덱스 제미나이 승인",
        "session.picker" => "panes tabs switch 패널 탭 이동",
        "config.edit" => "keymap keybindings 키 설정",
        "palette.keys" => "keys hotkeys keybindings 단축키 키보드",
        "welcome.open" => "help welcome first steps tips 도움말 처음 안내",
        _ => "",
    }
}

/// What finds the pane of an agent, whatever its title says at the moment.
fn agent_words(a: Agent) -> &'static str {
    match a {
        Agent::Claude => "claude agent 클로드 에이전트",
        Agent::Codex => "codex agent 코덱스 에이전트",
        Agent::Gemini => "gemini agent 제미나이 에이전트",
        Agent::Aider => "aider agent 에이전트",
        Agent::Other => "agent 에이전트",
    }
}

/// The keys in a query as the hints write them ("cmd+d" and "⌘d": "⌘D"). None: it names none.
fn chord(query: &str) -> Option<String> {
    let q = query.trim();
    if q.contains(['⌘', '⌥', '⌃', '⇧']) {
        return Some(q.to_uppercase());
    }
    let (mods, key) = q.rsplit_once('+')?;
    if mods.is_empty() || key.is_empty() {
        return None;
    }
    let mut out = String::new();
    data::format_keys(q, &mut out);
    Some(out.to_uppercase())
}

#[derive(Clone, Debug)]
enum Act {
    /// Leaves only the actions that have keys in the list.
    Keys,
    Action(String, Value),
    Theme(String),
    Focus(Focus),
    Pick(String),
    What(ContextWhat),
    Target(ServerId, String),
    /// A history command (raw, sanitized when chosen).
    Command(String),
}

#[derive(Clone, Debug)]
struct Item {
    title: String,
    detail: String,
    hint: String,
    hay: String,
    /// Stable frecency key for palette entries.
    key: Option<String>,
    /// `"<server>/<pane id>"` key into `AppState::previews` for picker pane rows.
    preview_key: Option<String>,
    status: Option<StatusState>,
    agent: bool,
    /// The English title of a translated row, which also finds it (palette).
    english: &'static str,
    /// What a session picker row is (palette detail).
    kind: Option<K>,
    /// Palette: found by typing, not in the list of an empty query.
    typed_only: bool,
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
            key: None,
            preview_key: None,
            status: None,
            agent: false,
            english: "",
            kind: None,
            typed_only: false,
            act,
        }
    }
}

fn entry_key(act: &Act) -> Option<String> {
    match act {
        Act::Action(name, args) => {
            if name == "mode.enter" {
                args.get("name")
                    .and_then(Value::as_str)
                    .map(|m| format!("mode:{m}"))
            } else if args.is_null() || args.as_object().is_some_and(|o| o.is_empty()) {
                Some(name.clone())
            } else {
                Some(format!("{name}:{args}"))
            }
        }
        Act::Theme(name) => Some(format!("theme:{name}")),
        Act::Focus(f) => Some(format!(
            "go:{}/{}/{}/{}",
            f.server, f.session, f.tab, f.pane
        )),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Kind {
    Palette,
    Picker,
    Request(String),
    Context(ContextPick),
    Target(ContextWhat),
    History,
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
    /// Where the pointer was when the list opened.
    resting: Option<(f32, f32)>,
    matcher: Matcher,
    items: Vec<Item>,
    ranked: Vec<(u32, i32)>,
    sig: u64,
    /// Enter pressed in a free-text prompt.
    submitted: bool,
    /// Frecency store for palette entries.
    pub recents: Recents,
    recents_path: Option<PathBuf>,
    /// Number of leading rows belonging to the "Recent" group (empty palette query only).
    recent_count: usize,
    recent_scratch: Vec<(u32, f32)>,
    /// Reusable sanitized lines for the selected picker pane preview.
    preview_lines: [String; 3],
    preview_count: usize,
    /// The palette lists the keyboard shortcuts.
    keys_only: bool,
    /// The palette opens as the list of shortcuts next time ([`KEYS`]).
    keys_next: bool,
    /// Shown instead of "No matches" when the list is empty and nothing is typed.
    empty: String,
    /// Rect of the panel on the last frame.
    pub panel: Rect,
}

impl super::Chrome {
    /// Sets the file used to persist command-palette recents and loads existing entries.
    pub fn set_recents_path(&mut self, path: Option<PathBuf>) {
        self.finder.set_recents_path(path);
    }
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
            p.cwd.hash(&mut h);
            data::rank(data::sign(sv, p)).hash(&mut h);
        }
    }
    h.finish()
}

/// The palette also lists layouts, hosts and themes, which load while it is open.
fn palette_sig(cx: &Ctx) -> u64 {
    let mut h = super::text::Fnv::default();
    picker_sig(cx).hash(&mut h);
    cx.state.layouts.items.len().hash(&mut h);
    for l in &cx.state.layouts.items {
        l.name.hash(&mut h);
    }
    cx.state.hosts.hash(&mut h);
    cx.state.themes.len().hash(&mut h);
    h.finish()
}

impl Finder {
    /// The open list as the accessibility tree shows it (None when no list overlay is up).
    pub fn a11y_view(&self, st: &crate::model::AppState) -> Option<crate::a11y::FinderSnap> {
        use crate::a11y::FinderKind as F;
        let (kind, title, placeholder) = match self.kind.as_ref()? {
            Kind::Palette if st.overlays.palette && !st.overlays.settings => {
                let ph = if self.keys_only {
                    K::PalKeys
                } else {
                    K::PalettePlaceholder
                };
                (F::Palette, None, i18n::t(ph).to_owned())
            }
            Kind::Picker if st.overlays.picker && !st.overlays.settings => {
                (F::Picker, None, i18n::t(K::PickerPlaceholder).to_owned())
            }
            Kind::History if st.overlays.history && !st.overlays.settings => {
                (F::History, None, i18n::t(K::HistoryPlaceholder).to_owned())
            }
            Kind::Request(_) => {
                let r = st.ui_request.as_ref()?;
                let ph = r.placeholder.clone().unwrap_or_default();
                (F::Other, Some(r.title.clone()), ph)
            }
            Kind::Context(pick) if st.context.is_some() => {
                let t = match pick {
                    ContextPick::Copy => K::ActCopyContext,
                    ContextPick::Send => K::SendContext,
                };
                (
                    F::Other,
                    Some(i18n::t(t).to_owned()),
                    i18n::t(K::Filter).to_owned(),
                )
            }
            Kind::Target(_) if st.context.is_some() => (
                F::Other,
                Some(i18n::t(K::SendToPane).to_owned()),
                i18n::t(K::PaneField).to_owned(),
            ),
            _ => return None,
        };
        let items = self
            .ranked
            .iter()
            .filter_map(|&(i, _)| self.items.get(i as usize))
            .map(|it| (it.title.clone(), it.detail.clone()))
            .collect();
        Some(crate::a11y::FinderSnap {
            kind,
            title,
            placeholder,
            query: self.field.text.clone(),
            items,
            selected: self.list.selected,
            panel: self.panel,
        })
    }

    /// Selects a row of the open list (accessibility Focus/Click on an option).
    pub fn a11y_select(&mut self, row: usize) {
        if row < self.ranked.len() {
            self.list.selected = row;
            if row < self.list.top {
                self.list.top = row;
            }
        }
    }

    /// Sets the file used to persist command-palette recents and loads existing entries.
    pub fn set_recents_path(&mut self, path: Option<PathBuf>) {
        if let Some(p) = &path {
            self.recents = Recents::load(p);
        }
        self.recents_path = path;
    }

    /// The palette lists only the actions that have keys, when it is drawn next.
    pub fn show_keys(&mut self) {
        self.keys_next = true;
        self.kind = None;
    }

    fn open(&mut self, kind: Kind) {
        self.resting = None;
        self.kind = Some(kind);
        self.field.clear();
        self.list.reset();
        self.items.clear();
        self.ranked.clear();
        self.matcher.set_query("");
        self.sig = 0;
        self.submitted = false;
        self.recent_count = 0;
        self.preview_count = 0;
        self.keys_only = std::mem::take(&mut self.keys_next);
        self.empty.clear();
    }

    fn rerank(&mut self, now_secs: u64) {
        self.matcher.set_query(&self.field.text);
        let is_palette = matches!(self.kind, Some(Kind::Palette));
        self.recent_count = 0;
        if self.keys_only && self.matcher.is_empty() {
            self.ranked.clear();
            self.ranked
                .extend((0..self.items.len() as u32).map(|i| (i, 0)));
        } else if is_palette && self.matcher.is_empty() {
            self.ranked.clear();
            self.recent_scratch.clear();
            for (i, item) in self.items.iter().enumerate() {
                if let Some(key) = item.key.as_deref() {
                    let sc = self.recents.score(key, now_secs);
                    if sc > 0.0 {
                        self.recent_scratch.push((i as u32, sc));
                    }
                }
            }
            // Highest frecency first; stable tie-break by original order.
            self.recent_scratch
                .sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
            self.recent_scratch.truncate(RECENT_GROUP_MAX);
            self.recent_count = self.recent_scratch.len();
            for &(i, _) in &self.recent_scratch {
                self.ranked.push((i, 0));
            }
            for i in 0..self.items.len() as u32 {
                if !self.items[i as usize].typed_only
                    && !self.recent_scratch.iter().any(|&(ri, _)| ri == i)
                {
                    self.ranked.push((i, 0));
                }
            }
        } else if is_palette {
            let items = &self.items;
            let recents = &self.recents;
            let query = self.field.text.trim().to_lowercase();
            self.matcher.rank_with_bonus(
                items.iter().map(|i| i.hay.as_str()),
                |i| {
                    let used = items[i]
                        .key
                        .as_deref()
                        .map_or(0, |k| recents::frecency_bonus(recents.score(k, now_secs)));
                    // On a tie the action comes before a setting or a pane of that name.
                    let behind = if items[i].typed_only { TYPED_BEHIND } else { 0 };
                    // The whole name typed out is what was meant.
                    let is = |t: &str| t.to_lowercase() == query;
                    let exact = if is(&items[i].title) || is(items[i].english) {
                        EXACT_TITLE
                    } else {
                        0
                    };
                    used + exact - behind
                },
                &mut self.ranked,
            );
            // Hundreds of panes and options: scattered letters across their details are noise.
            // They need the words themselves, or a fuzzy match in the title.
            let matcher = &mut self.matcher;
            self.ranked.retain(|&(i, _)| {
                let it = &self.items[i as usize];
                !it.typed_only || matcher.score(&it.title).is_some() || {
                    let hay = it.hay.to_lowercase();
                    query.split_whitespace().all(|w| hay.contains(w))
                }
            });
            // Keys find what they do, and that comes first.
            if let Some(keys) = chord(&self.field.text) {
                let has = |i: &u32| self.items[*i as usize].hint.to_uppercase() == keys;
                self.ranked.retain(|(i, _)| !has(i));
                let hits = (0..self.items.len() as u32).filter(has).map(|i| (i, 0));
                self.ranked.splice(0..0, hits);
            }
        } else {
            self.matcher
                .rank(self.items.iter().map(|i| i.hay.as_str()), &mut self.ranked);
        }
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
                Kind::History => self.build_history(cx),
            }
            match kind {
                Kind::Picker => self.sig = picker_sig(cx),
                Kind::Palette => self.sig = palette_sig(cx),
                _ => {}
            }
            if kind == Kind::History {
                self.sig = cx.state.history.generation;
            }
            self.rerank(cx.state.now);
        } else if kind == Kind::History {
            // The reply arrives after the overlay opened: rebuild, keep the typed query.
            if cx.state.history.generation != self.sig {
                self.sig = cx.state.history.generation;
                self.items.clear();
                self.build_history(cx);
                self.rerank(cx.state.now);
                self.list.reset();
            }
        } else if matches!(kind, Kind::Picker | Kind::Palette) {
            let palette = kind == Kind::Palette;
            let s = if palette {
                palette_sig(cx)
            } else {
                picker_sig(cx)
            };
            if s != self.sig {
                self.sig = s;
                // Layouts or a new pane arrived: the selected row stays selected.
                let at = self.ranked.get(self.list.selected).map(|r| r.0 as usize);
                let was = at.and_then(|i| self.items.get(i)).map(|i| i.title.clone());
                self.items.clear();
                if palette {
                    self.build_palette(cx);
                } else {
                    self.build_picker(cx);
                }
                self.rerank(cx.state.now);
                let now = |t: &String| {
                    self.ranked
                        .iter()
                        .position(|(i, _)| self.items[*i as usize].title == *t)
                };
                if let Some(i) = was.as_ref().and_then(now) {
                    self.list.selected = i;
                }
            }
        }
    }

    // --- item sources -----------------------------------------------------------------------

    fn build_palette(&mut self, cx: &Ctx) {
        let st = cx.state;
        self.palette_actions(st);
        if self.keys_only {
            self.items.retain(|i| !i.hint.is_empty());
            return;
        }
        let themes = if st.themes.is_empty() {
            crate::theme::builtin()
        } else {
            st.themes.clone()
        };
        for t in themes {
            if t.name != st.theme.name {
                let mut it = Item::new(i18n::f(K::ThemeItem, &[&t.name]), "", Act::Theme(t.name));
                it.key = entry_key(&it.act);
                self.items.push(it);
            }
        }
        // Everything else is found by typing: listing it all would bury the actions.
        let shown = self.items.len();
        self.palette_places(st);
        self.palette_layouts(st);
        self.palette_hosts(st);
        self.palette_settings();
        for it in &mut self.items[shown..] {
            it.typed_only = true;
            it.key = entry_key(&it.act);
        }
    }

    /// One action row: title, name, key hint.
    fn push_action(
        &mut self,
        st: &AppState,
        title: &str,
        name: &str,
        args: Value,
        english: &'static str,
    ) {
        let bound = if args.as_object().is_some_and(|o| o.is_empty()) {
            Value::Null
        } else {
            args.clone()
        };
        let mut it = Item::new(title, name, Act::Action(name.into(), args));
        if !english.is_empty() && title != english {
            // Translated: the English title still matches ("split" finds "오른쪽으로 분할").
            it.hay.push(' ');
            it.hay.push_str(english);
            it.english = english;
        }
        let more = words(name);
        if !more.is_empty() {
            it.hay.push(' ');
            it.hay.push_str(more);
        }
        it.key = entry_key(&it.act);
        if let Some(k) = data::binding_for(st, name, &bound) {
            data::format_keys(k, &mut it.hint);
        }
        self.items.push(it);
    }

    fn palette_actions(&mut self, st: &AppState) {
        for (name, title) in BUILTINS {
            let shown = i18n::action(name).unwrap_or(title);
            self.push_action(st, shown, name, json!({}), title);
            if *name == KEYS
                && let Some(it) = self.items.last_mut()
            {
                it.act = Act::Keys;
            }
        }
        // [localai] "Explain last failure": only when the local config enables ai.
        if super::ai::enabled(st) {
            let title = i18n::t(K::ActAiExplain);
            self.push_action(
                st,
                title,
                super::ai::ACTION,
                json!({}),
                "Explain last failure",
            );
        }
        // Fleets: only when there is one.
        if !st.fleets.list.is_empty() {
            let title = i18n::t(K::ActFleet);
            self.push_action(
                st,
                title,
                super::fleet::ACTION,
                json!({}),
                "Fleets of agents",
            );
        }
        let Some(cfg) = &st.config else { return };
        for name in cfg.modes.keys() {
            let title = i18n::f(K::EnterMode, &[name]);
            self.push_action(st, &title, "mode.enter", json!({ "name": name }), "");
        }
        for a in &cfg.actions {
            // The server lists built-ins too; ours have curated titles.
            if HIDDEN.contains(&a.name.as_str())
                || BUILTINS.iter().any(|(n, _)| *n == a.name)
                || a.name == super::ai::ACTION
                || a.name == super::fleet::ACTION
            {
                continue;
            }
            let title = if a.description.is_empty() {
                &a.name
            } else {
                &a.description
            };
            self.push_action(st, title, &a.name, json!({}), "");
        }
    }

    /// Sessions, tabs and panes, as the session picker lists them.
    fn palette_places(&mut self, st: &AppState) {
        let from = self.items.len();
        self.add_places(st);
        for it in &mut self.items[from..] {
            let kind = i18n::t(it.kind.unwrap_or(K::PalPane));
            it.detail = format!("{kind} · {}", it.detail);
            it.hay.push(' ');
            it.hay.push_str(kind);
            // A preview belongs to the picker; here every row is one line.
            it.preview_key = None;
        }
    }

    fn palette_layouts(&mut self, st: &AppState) {
        for l in st.layouts.items.iter().filter(|l| l.error.is_none()) {
            let mut it = Item::new(
                i18n::f(K::PalLayoutOpen, &[&l.name]),
                i18n::t(K::PalLayout),
                Act::Action("layouts.open".into(), json!({ "name": l.name })),
            );
            it.hay.push_str(" layout");
            self.items.push(it);
        }
    }

    /// Hosts of ~/.ssh/config and the remote servers already added.
    fn palette_hosts(&mut self, st: &AppState) {
        let mut names: Vec<&str> = Vec::new();
        for sv in data::servers(st).filter(|s| !data::is_local(s)) {
            names.push(&sv.name);
            self.items.push(Item::new(
                i18n::f(K::PalHostOpen, &[&sv.name]),
                format!("{} · {}", i18n::t(K::PalServer), sv.url),
                Act::Action("domain.open".into(), json!({ "server": sv.id })),
            ));
        }
        for h in st.hosts.iter().filter(|h| !names.contains(&h.as_str())) {
            self.items.push(Item::new(
                i18n::f(K::PalHostOpen, &[h]),
                i18n::t(K::PalHost),
                Act::Action("domain.open".into(), json!({ "host": h })),
            ));
        }
    }

    fn palette_settings(&mut self) {
        use super::settings::rows;
        for r in rows::ROWS.iter().filter(|r| rows::supported(r.key)) {
            let mut it = Item::new(
                i18n::t(r.label),
                format!(
                    "{} · {}",
                    i18n::t(K::PalSetting),
                    i18n::t(r.section.title())
                ),
                Act::Action("settings.open".into(), json!({ "key": r.key })),
            );
            // The key as written in init.lua, and the English label.
            it.english = i18n::text(i18n::Locale::En, r.label);
            for s in [r.key, it.english] {
                it.hay.push(' ');
                it.hay.push_str(s);
            }
            self.items.push(it);
        }
    }

    fn build_picker(&mut self, cx: &Ctx) {
        self.add_places(cx.state);
    }

    fn add_places(&mut self, st: &AppState) {
        let multi = st.servers.len() > 1;
        for sv in data::servers(st) {
            for s in &sv.sessions {
                let n = s.tabs.len();
                let count = i18n::f(
                    if n == 1 { K::TabsOne } else { K::TabsMany },
                    &[&n.to_string()],
                );
                let detail = if multi {
                    format!("{count} · {}", sv.name)
                } else {
                    count
                };
                if let Some(f) = data::focus_session(sv, s) {
                    let mut it = Item::new(s.name.as_str(), detail, Act::Focus(f));
                    let mut best = StatusState::Idle;
                    for t in &s.tabs {
                        let ts = data::tab_state(t, sv);
                        if data::rank(ts) > data::rank(best) {
                            best = ts;
                        }
                    }
                    it.status = Some(best);
                    it.kind = Some(K::PalSession);
                    self.items.push(it);
                }
                for t in &s.tabs {
                    let title = data::tab_title(t, sv);
                    let mut detail = s.name.clone();
                    if multi {
                        detail.push_str(" · ");
                        detail.push_str(&sv.name);
                    }
                    let single = data::pane_count(&t.layout) == 1;
                    let pane = t.active_pane.as_ref().and_then(|p| sv.panes.get(p));
                    if let Some(d) = pane.and_then(data::folder).filter(|d| *d != title) {
                        detail = format!("{d} · {detail}");
                    }
                    if let Some(f) = data::focus_tab(sv, s, t) {
                        let mut it = Item::new(title, detail.clone(), Act::Focus(f));
                        it.status = Some(data::tab_state(t, sv));
                        it.kind = Some(K::PalTab);
                        // With several panes each has its own row.
                        if single && let Some(a) = pane.and_then(|p| p.agent) {
                            it.agent = true;
                            it.hay.push(' ');
                            it.hay.push_str(agent_words(a));
                        }
                        self.items.push(it);
                    }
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
                            let place = data::place(sv, p, s, t, multi);
                            let mut it = Item::new(data::pane_name(p), place, Act::Focus(f));
                            if let Some(l) = &p.label {
                                it.hay.push(' ');
                                it.hay.push_str(l);
                            }
                            if let Some(g) = &p.git {
                                it.hay.push(' ');
                                it.hay.push_str(&g.repo);
                            }
                            it.preview_key = Some(format!("{}/{}", sv.id, id));
                            it.status = Some(data::sign(sv, p));
                            it.agent = p.agent.is_some();
                            if let Some(a) = p.agent {
                                it.hay.push(' ');
                                it.hay.push_str(agent_words(a));
                            }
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
        let focus = cx.state.focus.as_ref();
        let cwd = focus.and_then(|f| {
            let sv = cx.state.servers.get(&f.server)?;
            Some(data::short_path(sv, &sv.panes.get(&f.pane)?.cwd))
        });
        let mut a = Item::new(
            i18n::t(K::CtxLastOutput),
            "",
            Act::What(ContextWhat::LastOutput),
        );
        if let Some(k) = data::binding_for(cx.state, "block.copy_output", &Value::Null) {
            data::format_keys(k, &mut a.hint);
        }
        self.items.push(a);
        self.items.push(Item::new(
            i18n::t(K::CtxCwd),
            cwd.unwrap_or_default(),
            Act::What(ContextWhat::Cwd),
        ));
        self.items.push(Item::new(
            i18n::t(K::CtxSelection),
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
                let several = cx.state.servers.len() > 1;
                let detail = match data::locate(sv, id) {
                    Some((s, t)) => data::place(sv, p, s, t, several),
                    None => sv.name.clone(),
                };
                let mut it = Item::new(
                    data::pane_name(p),
                    detail,
                    Act::Target(sv.id.clone(), id.clone()),
                );
                it.status = Some(data::sign(sv, p));
                it.agent = p.agent.is_some();
                self.items.push(it);
            }
        }
    }

    fn build_history(&mut self, cx: &Ctx) {
        let h = &cx.state.history;
        self.empty = if h.loading {
            i18n::t(K::HistoryLoading).into()
        } else if let Some(e) = &h.error {
            e.clone()
        } else {
            i18n::t(K::HistoryEmpty).into()
        };
        // The commands are those of the server that the pane in view is on.
        let focus = cx.state.focus.as_ref();
        let sv = focus.and_then(|f| cx.state.servers.get(&f.server));
        for r in &h.rows {
            let title = history_title(&r.command);
            let cwd = r.cwd.as_deref().filter(|c| !c.is_empty());
            let dir = cwd.map(|c| sv.map_or_else(|| c.to_owned(), |s| data::short_path(s, c)));
            let at = (r.start.max(0) / 1000) as u64;
            // That it failed comes first: a narrow window cuts the end.
            let failed = r.exit.filter(|c| *c != 0);
            let parts = [
                failed.map(|c| i18n::f(K::AtFailed, &[&c.to_string()])),
                dir.clone(),
                Some(data::ago_phrase(cx.state.now, at)),
                r.count.filter(|n| *n > 1).map(|n| format!("{n}×")),
            ];
            let detail = parts.into_iter().flatten().collect::<Vec<_>>().join(" · ");
            let mut it = Item::new(title, detail, Act::Command(r.command.clone()));
            it.hay.clear();
            it.hay.push_str(&r.command);
            // By its folder, however one writes it.
            for d in dir
                .as_deref()
                .into_iter()
                .chain(cwd.filter(|c| Some(*c) != dir.as_deref()))
            {
                it.hay.push(' ');
                it.hay.push_str(d);
            }
            self.items.push(it);
        }
    }

    // --- surfaces ---------------------------------------------------------------------------

    /// `history.open`: Enter types the command into the focused pane, Shift/Cmd+Enter runs it.
    pub fn draw_history(&mut self, cx: &mut Ctx, opened: bool) {
        self.ensure(cx, Kind::History, opened);
        let mods = cx.input.mods;
        match self.draw_list(cx, i18n::t(K::HistoryPlaceholder), None, true) {
            Outcome::Chosen(i) => {
                if let Act::Command(cmd) = &self.items[i].act {
                    let mut text = sanitize_command(cmd);
                    if mods.shift || mods.cmd {
                        text.push('\r');
                    }
                    cx.close(Overlay::History);
                    cx.out.push(Intent::PasteCommand { text });
                }
            }
            Outcome::Cancel => cx.close(Overlay::History),
            Outcome::None => {}
        }
    }

    pub fn draw_palette(&mut self, cx: &mut Ctx, opened: bool) {
        self.ensure(cx, Kind::Palette, opened);
        let ph = if self.keys_only {
            K::PalKeys
        } else {
            K::PalettePlaceholder
        };
        match self.draw_list(cx, i18n::t(ph), None, true) {
            Outcome::Chosen(i) if matches!(self.items[i].act, Act::Keys) => {
                self.show_keys();
                self.open(Kind::Palette);
                self.build_palette(cx);
                self.sig = palette_sig(cx);
                self.rerank(cx.state.now);
                cx.want_redraw_in(0.0);
            }
            Outcome::Chosen(i) => {
                let act = self.items[i].act.clone();
                if let Some(key) = self.items[i].key.as_deref() {
                    self.recents.record(key, cx.state.now);
                    if let Some(path) = &self.recents_path {
                        let _ = self.recents.save(path);
                    }
                }
                self.rerank(cx.state.now);
                cx.close(Overlay::Palette);
                emit(cx, act);
            }
            Outcome::Cancel => cx.close(Overlay::Palette),
            Outcome::None => {}
        }
    }

    pub fn draw_picker(&mut self, cx: &mut Ctx, opened: bool) {
        self.ensure(cx, Kind::Picker, opened);
        match self.draw_list(cx, i18n::t(K::PickerPlaceholder), None, true) {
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
            .unwrap_or(if pick { i18n::t(K::Filter) } else { "" });
        let title = req.title.as_str();
        if opened && req.request_id == RENAME_SESSION {
            // Its present name, ready to be typed over.
            self.field = TextInput::with_text(ph);
            self.field.select_all();
        }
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
            (Kind::Target(_), _) => i18n::t(K::SendToPane),
            (_, ContextPick::Copy) => i18n::t(K::ActCopyContext),
            (_, ContextPick::Send) => i18n::t(K::SendContext),
        };
        let ph = if matches!(kind, Kind::Target(_)) {
            i18n::t(K::PaneField)
        } else {
            i18n::t(K::Filter)
        };
        match self.draw_list(cx, ph, Some(title), true) {
            Outcome::Chosen(i) => match (self.items[i].act.clone(), pick) {
                (Act::What(what), ContextPick::Copy) => {
                    cx.out.push(Intent::Context { what, to: None })
                }
                (Act::What(what), ContextPick::Send) => {
                    self.open(Kind::Target(what));
                    self.build_targets(cx);
                    self.rerank(cx.state.now);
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
        // Stays in the palette (draw_palette).
        Act::Keys => {}
        Act::Action(name, args) => cx.out.push(Intent::Action { name, args }),
        // Kept, like a choice in Settings.
        Act::Theme(n) => cx.out.extend(super::settings::choose_theme(cx.state, &n)),
        Act::Focus(f) => cx.out.push(Intent::Focus(f)),
        Act::Pick(v) => cx.out.push(Intent::UiRespond { value: Some(v) }),
        Act::What(what) => cx.out.push(Intent::Context { what, to: None }),
        Act::Target(s, p) => cx.out.push(Intent::Context {
            what: ContextWhat::LastOutput,
            to: Some((s, p)),
        }),
        Act::Command(c) => cx.out.push(Intent::PasteCommand {
            text: sanitize_command(&c),
        }),
    }
}

/// One display line for a history command: controls dropped, newlines as " ⏎ ", tabs as
/// spaces, capped at 400 chars (the row clips further with an ellipsis).
fn history_title(cmd: &str) -> String {
    let mut out = String::with_capacity(cmd.len().min(400));
    for (n, c) in sanitize_command(cmd).chars().enumerate() {
        if n >= 400 {
            out.push('…');
            break;
        }
        match c {
            '\n' => out.push_str(" ⏎ "),
            '\t' => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

const ROW: f32 = 36.0;
const HEADER_ROW: f32 = 24.0;
const PREVIEW_ROW: f32 = 16.0;
const PREVIEW_PAD_BOTTOM: f32 = 4.0;
const INPUT_ROW: f32 = 48.0;
const TITLE_ROW: f32 = 32.0;
const RECENT_GROUP_MAX: usize = 5;
/// The GUI's own question for a session's new name (app/actions.rs answers it).
pub const RENAME_SESSION: &str = "lb.session.rename";
/// Score a row that is only found by typing gives up against an action.
const TYPED_BEHIND: i32 = 12;
/// Added for a title typed in full.
const EXACT_TITLE: i32 = 200;

impl Finder {
    /// Copies up to 3 sanitized non-empty preview lines for the selected picker pane row.
    fn prepare_preview(&mut self, cx: &Ctx) {
        self.preview_count = 0;
        let Some(&(ii, _)) = self.ranked.get(self.list.selected) else {
            return;
        };
        let Some(key) = self.items[ii as usize].preview_key.as_deref() else {
            return;
        };
        let Some(lines) = cx.state.previews.get(key) else {
            return;
        };
        for line in lines {
            if self.preview_count >= 3 {
                break;
            }
            let buf = &mut self.preview_lines[self.preview_count];
            buf.clear();
            for c in line.chars() {
                let c = if c == '\t' { ' ' } else { c };
                if !c.is_control() {
                    buf.push(c);
                }
            }
            if !buf.trim().is_empty() {
                self.preview_count += 1;
            }
        }
    }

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
        let is_palette = matches!(self.kind, Some(Kind::Palette));
        let is_picker = matches!(self.kind, Some(Kind::Picker));
        // A list that opens under a resting pointer has one highlight: the chosen row.
        let resting = *self.resting.get_or_insert(input.mouse);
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
            self.rerank(cx.state.now);
            self.list.reset();
        }
        let n = if list { self.ranked.len() } else { 0 };
        let base_max_rows =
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
                self.list.handle_keys(&nav, n, base_max_rows);
            }
        }

        if is_picker && list {
            self.prepare_preview(cx);
        } else {
            self.preview_count = 0;
        }
        let preview_h = if self.preview_count > 0 {
            self.preview_count as f32 * PREVIEW_ROW + PREVIEW_PAD_BOTTOM
        } else {
            0.0
        };
        let has_recents = is_palette && self.matcher.is_empty() && self.recent_count > 0;

        let place = list_place(win, PALETTE_W);
        let w = place.w;
        let head_h = title.map_or(0.0, |_| TITLE_ROW);
        let max_body_h = (place.h - head_h - INPUT_ROW - HAIRLINE).max(ROW + 8.0);

        let mut visible = n.min(base_max_rows);
        let mut show_recent_header = has_recents && self.list.top == 0;
        let mut header_h = if show_recent_header { HEADER_ROW } else { 0.0 };
        while visible > 1 && visible as f32 * ROW + header_h + preview_h + 8.0 > max_body_h {
            visible -= 1;
        }
        self.list.clamp(n, visible);
        // Re-check in case clamping wrapped or scrolled `top` to 0.
        show_recent_header = has_recents && self.list.top == 0;
        header_h = if show_recent_header { HEADER_ROW } else { 0.0 };
        while visible > 1 && visible as f32 * ROW + header_h + preview_h + 8.0 > max_body_h {
            visible -= 1;
        }
        self.list.clamp(n, visible);

        let body_h = if !list {
            0.0
        } else if n == 0 {
            EMPTY_H
        } else {
            visible as f32 * ROW + header_h + preview_h + 8.0
        };
        let raw_h = head_h + INPUT_ROW + if list { HAIRLINE + body_h } else { 0.0 };
        let h = raw_h.min((win.bottom() - place.y).max(0.0));
        let panel = Rect::new(place.x, place.y, w, h);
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
        let field_r = if list {
            let r = Rect::new(ir.x + 16.0, ir.center_v(ICON), ICON, ICON);
            cx.p.icon(r, Icon::Search, t.text_faint);
            Rect::new(ir.x + 40.0, ir.y, ir.w - 56.0, ir.h)
        } else {
            // A question for text, not a search.
            Rect::new(ir.x + 16.0, ir.y, ir.w - 32.0, ir.h)
        };
        self.field
            .draw(cx.p, cx.m, input, field_r, t, placeholder, true, FONT_LG);
        y += INPUT_ROW;
        if !list {
            return self.outside(cx, out);
        }
        cx.p.rect(Rect::new(panel.x, y, panel.w, HAIRLINE), 0.0, t.hairline);
        y += HAIRLINE + 4.0;

        // Rows.
        let body = Rect::new(panel.x, y, panel.w, (panel.bottom() - 4.0 - y).max(0.0));
        if n == 0 {
            let lh = cx.m.line_h(cx.p, FONT, Weight::Regular);
            let msg = if self.empty.is_empty() || !self.field.text.is_empty() {
                i18n::t(K::NoMatches)
            } else {
                self.empty.as_str()
            };
            cx.p.text(
                panel.x + 16.0,
                body.center_v(lh),
                msg,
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
        let mut cur_y = y;
        if has_recents && self.list.top == 0 {
            let hr = Rect::new(panel.x + 8.0, cur_y, panel.w - 16.0, HEADER_ROW);
            let lh_xs = cx.m.line_h(cx.p, FONT_XS, Weight::Medium);
            cx.p.text(
                hr.x + 8.0,
                hr.center_v(lh_xs) + 2.0,
                i18n::t(K::Recent),
                FONT_XS,
                Weight::Medium,
                t.text_faint,
            );
            cur_y += HEADER_ROW;
        }
        let lh = cx.m.line_h(cx.p, FONT, Weight::Regular);
        let lh_sm = cx.m.line_h(cx.p, FONT_SM, Weight::Regular);
        let lh_xs = if self.preview_count > 0 {
            cx.m.line_h(cx.p, FONT_XS, Weight::Regular)
        } else {
            0.0
        };
        for row in 0..visible {
            let ri = self.list.top + row;
            let Some(&(ii, _)) = self.ranked.get(ri) else {
                break;
            };
            if has_recents && ri == self.recent_count {
                cx.p.rect(
                    Rect::new(panel.x + 16.0, cur_y, panel.w - 32.0, HAIRLINE),
                    0.0,
                    t.hairline,
                );
            }
            let item = &self.items[ii as usize];
            let is_selected = ri == self.list.selected;
            let row_preview_h = if is_selected && is_picker {
                preview_h
            } else {
                0.0
            };
            let r = Rect::new(panel.x + 8.0, cur_y, panel.w - 16.0, ROW + row_preview_h);
            let top_r = Rect::new(r.x, r.y, r.w, ROW);
            let hh = hit(input, r);
            if is_selected {
                cx.p.rect(r, RADIUS_SM, t.selected);
            } else if hh.hover && input.mouse != resting {
                cx.p.rect(r, RADIUS_SM, t.hover);
            }
            if hh.clicked {
                self.list.selected = ri;
                out = Outcome::Chosen(ii as usize);
            }
            // Marks stand under the sign of the search field, words under its text or, without a mark, under
            // the title.
            let mut x = top_r.x + 8.0;
            let cy = top_r.y + top_r.h * 0.5;
            let mid = x + ICON * 0.5;
            if item.agent {
                let c = item.status.map_or(t.text_muted, |s| status_or_muted(t, s));
                cx.p.icon(Rect::new(mid - 7.0, cy - 7.0, 14.0, 14.0), Icon::Agent, c);
                x += 24.0;
            } else if let Some(s) = item.status {
                // A pane where nothing happens has no sign, as in the sidebar; its place stays.
                if s != StatusState::Idle {
                    widgets::dot(cx.p, mid, cy, DOT, t.status(s), None);
                }
                x += 24.0;
            }
            let hint_w = if item.hint.is_empty() {
                0.0
            } else {
                widgets::key_hint(cx.p, cx.m, top_r.right() - 8.0, cy, &item.hint, t) + 12.0
            };
            let avail = top_r.right() - 8.0 - hint_w - x;
            // History rows are commands.
            let title_weight = match item.act {
                Act::Command(_) => Weight::Mono,
                _ => Weight::Regular,
            };
            let tw = cx.m.draw_fit(
                cx.p,
                x,
                top_r.center_v(lh),
                &item.title,
                FONT,
                title_weight,
                t.text,
                avail,
            );
            // An action's name in init.lua, only where you are: 80 of them are noise.
            let name = matches!(&item.act, Act::Action(n, _) if *n == item.detail);
            if (is_selected || !name) && !item.detail.is_empty() && avail - tw > 40.0 {
                cx.m.draw_fit(
                    cx.p,
                    x + tw + 12.0,
                    top_r.center_v(lh_sm),
                    &item.detail,
                    FONT_SM,
                    Weight::Regular,
                    t.text_faint,
                    avail - tw - 12.0,
                );
            }
            if is_selected && is_picker && self.preview_count > 0 {
                let px = x;
                let p_avail = top_r.right() - 8.0 - px;
                for (k, line) in self
                    .preview_lines
                    .iter()
                    .enumerate()
                    .take(self.preview_count)
                {
                    let py = r.y + ROW + k as f32 * PREVIEW_ROW;
                    let band = Rect::new(px, py, p_avail, PREVIEW_ROW);
                    cx.m.draw_fit(
                        cx.p,
                        px,
                        band.center_v(lh_xs),
                        line,
                        FONT_XS,
                        Weight::Mono,
                        t.text_faint,
                        p_avail,
                    );
                }
            }
            cur_y += r.h;
        }
        cx.p.pop_clip();
        // There is more past these edges (as wide as the rows: the panel's corners are round).
        let edge = body.inset(8.0, 0.0);
        if self.list.top > 0 {
            widgets::edge_fade(cx.p, edge, false, t.surface);
        }
        if self.list.top + visible < n {
            widgets::edge_fade(cx.p, edge, true, t.surface);
        }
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
#[path = "palette_tests.rs"]
mod palette_tests;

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
        History,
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
            self.frame_in(st, s, input, Rect::new(0.0, 0.0, 1000.0, 700.0))
        }
        fn frame_in(
            &mut self,
            st: &AppState,
            s: S,
            input: &Input,
            window: Rect,
        ) -> (Recorder, Vec<Intent>) {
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
                window,
                redraw_in: None,
                tip: None,
            };
            let o = std::mem::replace(&mut self.first, false);
            match s {
                S::Palette => self.f.draw_palette(&mut cx, o),
                S::Picker => self.f.draw_picker(&mut cx, o),
                S::Request => self.f.draw_request(&mut cx, o),
                S::Context(c) => self.f.draw_context(&mut cx, c, o),
                S::History => self.f.draw_history(&mut cx, o),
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

    fn hist_state() -> AppState {
        use crate::model::HistoryRow;
        let mut st = fixture();
        let row = |id: i64, cmd: &str, cwd: &str, exit: Option<i32>, start_s: i64| HistoryRow {
            id,
            command: cmd.into(),
            cwd: Some(cwd.into()),
            exit,
            start: start_s * 1000,
            ..Default::default()
        };
        // Newest first, as the server sends them; fixture now = 10_000 s.
        st.history.rows = vec![
            row(5, "git status", "/repo", Some(0), 9_990),
            row(4, "cargo test --workspace", "/repo", Some(101), 9_820),
            row(3, "ls -la", "/tmp", None, 6_000),
            row(
                2,
                "echo hi\x1b[31m\x07\u{9b}\r\nworld\x7f",
                "/repo",
                Some(0),
                5_000,
            ),
            row(
                1,
                "cargo build --release",
                "/Users/me/code/api",
                Some(0),
                1_000,
            ),
        ];
        st.history.generation = 1;
        st.overlays.history = true;
        st
    }

    fn mods_key(k: Key, mods: crate::ui::Mods) -> Input {
        Input {
            keys: vec![k],
            mods,
            ..Default::default()
        }
    }

    fn pasted(out: &[Intent]) -> Option<&str> {
        out.iter().find_map(|i| match i {
            Intent::PasteCommand { text } => Some(text.as_str()),
            _ => None,
        })
    }

    #[test]
    fn history_lists_rows_newest_first_with_detail() {
        let st = hist_state();
        let mut h = H::new();
        let (p, _) = h.frame(&st, S::History, &Input::default());
        let shown: Vec<_> = h.f.shown().collect();
        assert_eq!(shown[0], "git status");
        assert_eq!(shown[1], "cargo test --workspace");
        assert_eq!(shown[4], "cargo build --release");
        assert!(p.has_text("git status"), "{:?}", p.texts());
        assert!(p.has_text("/repo · now"), "{:?}", p.texts());
        assert!(p.has_text("exit 101 · /repo · 3m ago"), "{:?}", p.texts());
        assert!(p.has_text("/tmp · 1h ago"), "{:?}", p.texts());
        assert!(p.has_text("~/code/api · 2h ago"), "{:?}", p.texts());
        assert!(
            !p.texts().iter().any(|t| t.contains("exit 0")),
            "success has no exit mark"
        );
        // Multi-line commands show on one line; controls never reach the painter.
        assert!(p.has_text("echo hi[31m ⏎ world"), "{:?}", p.texts());
        assert!(
            !p.texts().iter().any(|t| t.chars().any(|c| c.is_control())),
            "no control characters drawn"
        );
    }

    #[test]
    fn history_fuzzy_filters_then_enter_pastes_without_cr() {
        let st = hist_state();
        let mut h = H::new();
        h.frame(&st, S::History, &Input::default());
        let (p, _) = h.frame(&st, S::History, &typed("crgtst"));
        assert_eq!(h.f.shown().next(), Some("cargo test --workspace"));
        assert!(!h.f.shown().any(|s| s == "ls -la"));
        assert!(p.has_text("cargo test --workspace") || h.f.shown().count() > 0);
        let (_, out) = h.frame(&st, S::History, &key(Key::Enter));
        assert_eq!(pasted(&out), Some("cargo test --workspace"));
        assert!(out.iter().any(|i| matches!(
            i,
            Intent::SetOverlay {
                which: Overlay::History,
                open: false
            }
        )));
    }

    #[test]
    fn history_is_found_by_folder() {
        let st = hist_state();
        for folder in ["~/code/api", "/Users/me/code/api"] {
            let mut h = H::new();
            h.frame(&st, S::History, &Input::default());
            h.frame(&st, S::History, &typed(folder));
            assert_eq!(h.f.shown().collect::<Vec<_>>(), ["cargo build --release"]);
        }
    }

    #[test]
    fn history_shift_or_cmd_enter_runs() {
        let st = hist_state();
        for mods in [
            crate::ui::Mods {
                shift: true,
                ..Default::default()
            },
            crate::ui::Mods {
                cmd: true,
                ..Default::default()
            },
        ] {
            let mut h = H::new();
            h.frame(&st, S::History, &Input::default());
            let (_, out) = h.frame(&st, S::History, &mods_key(Key::Enter, mods));
            assert_eq!(pasted(&out), Some("git status\r"), "{mods:?}");
        }
    }

    #[test]
    fn history_strips_control_chars_from_pasted_command() {
        let st = hist_state();
        let mut h = H::new();
        h.frame(&st, S::History, &Input::default());
        h.frame(&st, S::History, &typed("echo world"));
        assert_eq!(h.f.shown().next(), Some("echo hi[31m ⏎ world"));
        let (_, out) = h.frame(&st, S::History, &key(Key::Enter));
        let text = pasted(&out).unwrap();
        assert_eq!(text, "echo hi[31m\nworld");
        assert!(
            !text
                .chars()
                .any(|c| c.is_control() && c != '\n' && c != '\t'),
            "{text:?}"
        );
        let mut h = H::new();
        h.frame(&st, S::History, &Input::default());
        h.frame(&st, S::History, &typed("echo world"));
        let (_, out) = h.frame(
            &st,
            S::History,
            &mods_key(
                Key::Enter,
                crate::ui::Mods {
                    shift: true,
                    ..Default::default()
                },
            ),
        );
        assert_eq!(
            pasted(&out),
            Some("echo hi[31m\nworld\r"),
            "only the final CR is added"
        );
    }

    #[test]
    fn history_empty_loading_and_error_rows() {
        let mut st = fixture();
        st.overlays.history = true;
        st.history.loading = true;
        let mut h = H::new();
        let (p, _) = h.frame(&st, S::History, &Input::default());
        assert!(p.has_text("Loading history…"), "{:?}", p.texts());
        assert_eq!(h.f.shown().count(), 0);
        // The reply lands while the overlay is open: the finder rebuilds.
        st.history.loading = false;
        st.history.error = Some("History needs a newer server".into());
        st.history.generation += 1;
        let (p, _) = h.frame(&st, S::History, &Input::default());
        assert!(
            p.has_text("History needs a newer server"),
            "{:?}",
            p.texts()
        );
        let (_, out) = h.frame(&st, S::History, &key(Key::Enter));
        assert!(pasted(&out).is_none(), "nothing to paste");
        st.history.error = None;
        st.history.generation += 1;
        let (p, _) = h.frame(&st, S::History, &Input::default());
        assert!(p.has_text("No commands recorded yet"), "{:?}", p.texts());
        let (_, out) = h.frame(&st, S::History, &key(Key::Escape));
        assert!(out.iter().any(|i| matches!(
            i,
            Intent::SetOverlay {
                which: Overlay::History,
                open: false
            }
        )));
        // Rows arriving later replace the hint.
        let full = hist_state();
        st.history.rows = full.history.rows.clone();
        st.history.generation += 1;
        let (p, _) = h.frame(&st, S::History, &Input::default());
        assert!(p.has_text("git status"));
        assert!(!p.has_text("No commands recorded yet"));
    }

    #[test]
    fn palette_has_command_history_row() {
        let st = fixture();
        let mut h = H::new();
        h.frame(&st, S::Palette, &Input::default());
        h.frame(&st, S::Palette, &typed("command history"));
        assert_eq!(h.f.shown().next(), Some("Command history"));
        let (_, out) = h.frame(&st, S::Palette, &key(Key::Enter));
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::Action { name, .. } if name == "history.open"))
        );
    }

    #[test]
    fn chrome_draws_history_overlay() {
        let st = hist_state();
        let mut c = crate::chrome::Chrome::default();
        let l = c.layout(Rect::new(0.0, 0.0, 1000.0, 700.0), &st);
        let mut p = Recorder::default();
        let _ = c.draw(&mut p, &Input::default(), &st, &l);
        assert!(p.has_text("git status"), "{:?}", p.texts());
        assert!(c.wants_keyboard(&st));
    }

    #[test]
    fn sanitize_command_rules() {
        assert_eq!(sanitize_command("a\tb\r\nc\n\n"), "a\tb\nc");
        assert_eq!(sanitize_command("\x1b]52;c;x\x07ok\u{85}"), "]52;c;xok");
        assert_eq!(
            history_title("for i in 1 2\ndo\techo"),
            "for i in 1 2 ⏎ do echo"
        );
        assert!(history_title(&"x".repeat(1000)).chars().count() <= 401);
    }

    #[test]
    fn palette_lists_builtins_lua_modes_and_hints() {
        let st = fixture();
        let mut h = H::new();
        let (p, _) = h.frame(&st, S::Palette, &Input::default());
        assert!(p.has_text("Split right"));
        let hint = if cfg!(target_os = "macos") {
            "⌘D"
        } else {
            "Super+D"
        };
        assert!(p.has_text(hint), "binding hint");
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
                .any(|i| matches!(i, Intent::Action { name, .. } if name == "split.right"))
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
    fn the_picker_says_where() {
        let mut st = fixture();
        let mut h = H::new();
        let (p, _) = h.frame(&st, S::Picker, &Input::default());
        assert!(
            p.has_text("ladybird · agents · main · this Mac"),
            "{:?}",
            p.texts()
        );
        // One server has no need to be named.
        st.servers.retain(|id, _| id == "local");
        let (p, _) = H::new().frame(&st, S::Picker, &Input::default());
        assert!(p.has_text("ladybird · agents · main"), "{:?}", p.texts());
    }

    #[test]
    fn only_the_chosen_row_shows_its_action_name() {
        let st = fixture();
        let mut h = H::new();
        let (p, _) = h.frame(&st, S::Palette, &Input::default());
        assert!(p.has_text("tab.new") && !p.has_text("split.right"));
        let (p, _) = h.frame(&st, S::Palette, &key(Key::Down));
        let (p2, _) = h.frame(&st, S::Palette, &Input::default());
        let texts = [p.texts(), p2.texts()].concat();
        assert!(texts.contains(&"split.right"), "{texts:?}");
        assert!(!p2.has_text("tab.new"));
        // What tells rows apart stays on all of them.
        let (p, _) = H::new().frame(&st, S::Palette, &typed("language"));
        assert!(p.has_text("Setting · Appearance"), "{:?}", p.texts());
    }

    #[test]
    fn a_resting_pointer_highlights_nothing() {
        let st = fixture();
        let mut h = H::new();
        let (p, _) = h.frame(&st, S::Palette, &Input::default());
        let (x, y) = p.text_pos("Split down").unwrap();
        let at = |dx: f32| Input {
            mouse: (x + dx, y + 5.0),
            ..Default::default()
        };
        let mut h = H::new();
        let color = h.t.hover;
        let hover = |p: &Recorder| {
            let hovered = |o: &&Op| matches!(o, Op::Rect(_, _, c) if *c == color);
            p.ops.iter().filter(hovered).count()
        };
        assert_eq!(hover(&h.frame(&st, S::Palette, &at(0.0)).0), 0);
        assert_eq!(hover(&h.frame(&st, S::Palette, &at(0.0)).0), 0);
        assert_eq!(hover(&h.frame(&st, S::Palette, &at(3.0)).0), 1);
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
        assert!(p.has_text("~/code/ladybird"), "{:?}", p.texts());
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

    #[test]
    fn palette_recents_group_order_and_header() {
        let st = fixture();
        let mut h = H::new();
        for _ in 0..3 {
            h.f.recents.record("split.right", st.now);
        }
        h.f.recents.record("tab.new", st.now);

        let (p, _) = h.frame(&st, S::Palette, &Input::default());
        let shown: Vec<_> = h.f.shown().collect();
        assert_eq!(shown[0], "Split right");
        assert_eq!(shown[1], "New tab");
        assert_eq!(
            shown.iter().filter(|s| **s == "Split right").count(),
            1,
            "no duplicates between Recent and main list"
        );
        assert_eq!(shown.iter().filter(|s| **s == "New tab").count(), 1);
        assert_eq!(shown[2], "Split down", "rest stays in existing order");

        // Header style: "Recent", 11 px, Medium weight, text_faint.
        let header_op = p
            .ops
            .iter()
            .find(|op| matches!(op, Op::Text(_, _, s, _, _, _) if s == "Recent"));
        match header_op {
            Some(Op::Text(_, _, _, size, weight, color)) => {
                assert_eq!(*size, FONT_XS);
                assert_eq!(*weight, Weight::Medium);
                assert_eq!(*color, h.t.text_faint);
            }
            other => panic!("expected Recent header text op, got {other:?}"),
        }

        // First recent row sits directly below the header and is selectable with Enter / Ctrl+N.
        let (_, out) = h.frame(&st, S::Palette, &key(Key::Enter));
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::Action { name, .. } if name == "split.right"))
        );

        let mut h2 = H::new();
        for _ in 0..3 {
            h2.f.recents.record("split.right", st.now);
        }
        h2.f.recents.record("tab.new", st.now);
        h2.frame(&st, S::Palette, &Input::default());
        h2.frame(
            &st,
            S::Palette,
            &Input {
                keys: vec![Key::Char('n')],
                mods: crate::ui::Mods {
                    ctrl: true,
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        let (_, out) = h2.frame(&st, S::Palette, &key(Key::Enter));
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::Action { name, .. } if name == "tab.new")),
            "ctrl+n selects second recent row"
        );
    }

    #[test]
    fn palette_recents_caps_group_at_five() {
        let st = fixture();
        let mut h = H::new();
        for (idx, (name, _)) in BUILTINS.iter().take(8).enumerate() {
            for _ in 0..=idx {
                h.f.recents.record(name, st.now);
            }
        }
        h.frame(&st, S::Palette, &Input::default());
        assert_eq!(h.f.recent_count, 5);
        let shown: Vec<_> = h.f.shown().collect();
        // Highest count (idx 7) first down to idx 3.
        assert_eq!(shown[0], BUILTINS[7].1);
        assert_eq!(shown[4], BUILTINS[3].1);
    }

    #[test]
    fn palette_query_boosts_frequent_without_overriding_strong_fuzzy_match() {
        let st = fixture();
        let mut h = H::new();
        for _ in 0..5 {
            h.f.recents.record("split.above", st.now);
        }
        // Heavily boost a weak mid-string match; strong prefix split.* matches must still beat it.
        for _ in 0..500 {
            h.f.recents.record("deploy", st.now);
        }
        h.frame(&st, S::Palette, &Input::default());
        h.frame(&st, S::Palette, &typed("split"));
        let shown: Vec<_> = h.f.shown().collect();
        assert_eq!(shown[0], "Split up", "frequent split.* floats to top");
        let deploy_pos = shown
            .iter()
            .position(|s| *s == "Run deploy in a split")
            .unwrap();
        let split_right_pos = shown.iter().position(|s| *s == "Split right").unwrap();
        assert!(
            split_right_pos < deploy_pos,
            "strong fuzzy match must still beat heavily used weak match: {shown:?}"
        );
    }

    #[test]
    fn chrome_set_recents_path_persists_palette_execution() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("recents.json");
        let mut st = fixture();
        st.overlays.palette = true;

        let mut c = crate::chrome::Chrome::default();
        c.set_recents_path(Some(path.clone()));
        let l = c.layout(Rect::new(0.0, 0.0, 1000.0, 700.0), &st);
        let mut p = Recorder::default();
        let _ = c.draw(&mut p, &Input::default(), &st, &l);
        // Move to "Split right" and run it once.
        let _ = c.draw(&mut p, &key(Key::Down), &st, &l);
        let _ = c.draw(&mut p, &key(Key::Enter), &st, &l);
        assert!(path.exists(), "running a palette item saves recents file");

        // Fresh Chrome loads the saved recents and puts "Split right" first.
        let mut c2 = crate::chrome::Chrome::default();
        c2.set_recents_path(Some(path));
        let l2 = c2.layout(Rect::new(0.0, 0.0, 1000.0, 700.0), &st);
        let _ = c2.draw(&mut p, &Input::default(), &st, &l2);
        assert_eq!(c2.finder.shown().next(), Some("Split right"));
    }

    #[test]
    fn picker_previews_selected_pane_only_sanitized_and_clipped() {
        let mut st = fixture();
        let long_line = "output line ".repeat(20);
        st.previews.insert(
            "local/p1".into(),
            vec![
                "first\x1b[32m\x07 line".into(),
                "second\tline\r".into(),
                long_line,
                "fourth should not show".into(),
            ],
        );
        st.previews
            .insert("local/p2".into(), vec!["codex secret preview".into()]);

        let mut h = H::new();
        // Initially row 0 ("main", a session row) is selected: no previews shown.
        let (p0, _) = h.frame(&st, S::Picker, &Input::default());
        assert!(!p0.has_text("first"));
        assert!(!p0.has_text("codex secret preview"));
        let base_h = h.f.panel.h;

        // Move down to "claude" (local/p1, pane row).
        h.frame(&st, S::Picker, &key(Key::Down)); // agents (tab)
        let (p_tab, _) = h.frame(&st, S::Picker, &Input::default());
        assert!(!p_tab.has_text("first"), "tab row has no preview");

        let (p1, _) = h.frame(&st, S::Picker, &key(Key::Down)); // claude (pane local/p1)
        assert!(p1.has_text("first[32m line"), "control chars stripped");
        assert!(p1.has_text("second line"), "tab->space, CR stripped");
        assert!(
            p1.texts()
                .iter()
                .any(|t| t.starts_with("output line") && t.ends_with('…')),
            "long preview line truncated with ellipsis: {:?}",
            p1.texts()
        );
        assert!(!p1.has_text("fourth should not show"), "capped at 3 lines");
        assert!(
            !p1.has_text("codex secret preview"),
            "unselected pane preview stays hidden"
        );
        assert!(
            h.f.panel.h > base_h,
            "panel grows to fit selected pane preview"
        );

        // Verify 11 px, text_faint, 16 px vertical spacing, inside panel bounds.
        let (x1, y1) = p1.text_pos("first[32m line").unwrap();
        let (_, y2) = p1.text_pos("second line").unwrap();
        assert_eq!(y2 - y1, PREVIEW_ROW);
        assert!(x1 >= h.f.panel.x && y1 >= h.f.panel.y && y2 + PREVIEW_ROW <= h.f.panel.bottom());
        let first_op = p1
            .ops
            .iter()
            .find(|op| matches!(op, Op::Text(_, _, s, _, _, _) if s == "first[32m line"))
            .unwrap();
        match first_op {
            Op::Text(_, _, _, size, weight, color) => {
                assert_eq!(*size, FONT_XS);
                assert_eq!(*weight, Weight::Mono);
                assert_eq!(*color, h.t.text_faint);
            }
            _ => unreachable!(),
        }

        // Steady-state frame does no text re-measurement.
        let (p_idle, _) = h.frame(&st, S::Picker, &Input::default());
        assert_eq!(p_idle.measures, 0, "preview lines cached across frames");

        // Moving to a short window keeps the panel inside the window.
        let small_win = Rect::new(0.0, 0.0, 1000.0, 260.0);
        let _ = h.frame_in(&st, S::Picker, &Input::default(), small_win);
        assert!(
            h.f.panel.bottom() <= small_win.bottom(),
            "panel bottom {} exceeds window bottom {}",
            h.f.panel.bottom(),
            small_win.bottom()
        );
    }
}
