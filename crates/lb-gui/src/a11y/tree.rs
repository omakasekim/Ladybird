//! Builds the AccessKit tree from a plain snapshot of the app, and diffs it against the last
//! tree so each update carries only the nodes that changed.
//!
//! Shape:
//! ```text
//! Window "Ladybird"
//! ├── TabList "Tabs"            tabs of the focused session
//! │   └── Tab "agents"          selected, description = status ("waiting for you")
//! ├── Group "Panes"
//! │   └── Terminal "claude, waiting for you"   text selection = cursor
//! │       └── TextRun × visible rows
//! ├── Dialog "Command palette" | "Session picker" | prompt title | "Settings"
//! │   ├── ComboBox (query)      active descendant = selected option
//! │   └── ListBox → ListBoxOption × rows     or settings controls
//! └── Status (live, polite)     announcements ("claude is waiting for you")
//! ```
//! Everything here is pure data in, nodes out, so it is unit-tested without a window.

use super::live::Announcer;
use super::{FONT_MAX, FONT_MIN};
use crate::chrome::data;
use crate::chrome::settings::{LOCALES, locale_label};
use crate::i18n::{self, K};
use crate::model::{AppState, Focus};
use crate::ui::Rect;
use accesskit::{
    Action, Live, Node, NodeId, Rect as AxRect, Role, TextPosition, TextSelection, Toggled, TreeId,
    TreeInfo, TreeUpdate,
};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};
use unicode_width::UnicodeWidthChar;

pub const ROOT: NodeId = NodeId(1);
pub const TABS: NodeId = NodeId(2);
pub const PANES: NodeId = NodeId(3);
pub const LIVE: NodeId = NodeId(4);
pub const OVERLAY: NodeId = NodeId(5);
pub const QUERY: NodeId = NodeId(6);
pub const LIST: NodeId = NodeId(7);
const SIDEBAR: NodeId = NodeId(8);

/// Pane text is re-read at most this often while a screen reader is active (an output flood
/// must not turn into a tree update per frame).
pub const TEXT_INTERVAL: Duration = Duration::from_millis(100);

/// One visible pane.
#[derive(Clone, Debug, Default)]
pub struct PaneSnap {
    pub server: String,
    pub id: String,
    /// Physical px, window space.
    pub rect: Rect,
    /// Visible rows top to bottom; `None` = not re-read this time (keep the last text).
    pub lines: Option<Vec<String>>,
    /// Cursor (viewport row, column in cells) when it is on screen.
    pub cursor: Option<(usize, usize)>,
    /// Cell size and text origin inside `rect`, physical px.
    pub cell: (f32, f32),
    pub pad: (f32, f32),
    /// The newest command blocks (OSC 133), oldest first; empty without shell integration.
    pub blocks: Vec<BlockSnap>,
}

/// One command block, exposed as a group named by its command.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BlockSnap {
    pub id: u64,
    pub command: String,
    pub exit: Option<i32>,
    pub running: bool,
    pub duration_ms: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FinderKind {
    Palette,
    Picker,
    /// Command history (`history.open`).
    History,
    /// Lua prompt or context picker: the title says what it is.
    Other,
}

/// The open list overlay (palette, picker, prompt, context picker).
#[derive(Clone, Debug)]
pub struct FinderSnap {
    pub kind: FinderKind,
    pub title: Option<String>,
    pub placeholder: String,
    pub query: String,
    /// Rows in display order: (title, detail).
    pub items: Vec<(String, String)>,
    pub selected: usize,
    /// Logical px.
    pub panel: Rect,
}

/// Everything the tree is built from. The app fills it only while assistive tech is active.
pub struct Snapshot<'a> {
    pub state: &'a AppState,
    pub scale: f32,
    /// Window size, physical px.
    pub window: (f32, f32),
    /// Tab rects (logical px) by tab index in the focused session, when known.
    pub tab_rects: Vec<Option<Rect>>,
    pub panes: Vec<PaneSnap>,
    pub finder: Option<FinderSnap>,
    /// The review overlay, when it is the top surface (review/a11y.rs).
    pub review: Option<crate::review::a11y::ReviewSnap>,
    /// The runbook side panel, when open (chrome/runbook.rs).
    pub runbook: Option<crate::chrome::runbook::RunbookSnap>,
    /// The SSH prompt overlay, when open (chrome/ssh_prompt.rs, v0.6). The topmost modal.
    pub ssh: Option<crate::chrome::ssh_prompt::Prompt>,
}

/// What an accessibility action on a node does.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// Focus a tab or pane.
    Focus(Focus),
    /// Select row `n` of the open finder list.
    FinderRow(usize),
    /// A settings switch: (`config.set` key, current value).
    Toggle(&'static str, bool),
    /// Font size stepper.
    FontSize,
    /// Pick a locale code ("auto", "en", "ko").
    Locale(&'static str),
    /// Answer the big-paste confirmation.
    Paste(bool),
    /// "Explain last failure": close (None) or paste the suggested command (chrome/ai.rs).
    Ai(Option<String>),
    /// An activity row: focus its pane and close the popover.
    Activity(Focus),
    /// An agents overview row: focus its pane and close the overview (v0.6).
    Agents(Focus),
    /// A command block: focus its pane and jump to the block (`block.goto`).
    Block(Focus, u64),
    /// Review overlay: a file, a hunk or a button (review/a11y.rs).
    Review(crate::review::a11y::Act),
    /// SSH prompt: (prompt id, accept). Only answers that need no typed text: trusting an
    /// unknown key, and cancel / skip / refuse (v0.6).
    Ssh(u64, bool),
}

/// Activity rows exposed to assistive tech (newest first).
const ACTIVITY_MAX: usize = 50;

/// Stable node id from a string key (FNV-1a), kept clear of the fixed ids above.
pub fn id_of(parts: &[&str]) -> NodeId {
    let mut h = crate::chrome::text::Fnv::default();
    for p in parts {
        p.hash(&mut h);
    }
    NodeId(h.finish() | (1 << 63))
}

fn ax_rect(r: Rect, s: f32) -> AxRect {
    AxRect {
        x0: f64::from(r.x * s),
        y0: f64::from(r.y * s),
        x1: f64::from((r.x + r.w) * s),
        y1: f64::from((r.y + r.h) * s),
    }
}

/// Settings switches, in the order the settings panel shows them.
pub const SWITCHES: [(K, &str, &str); 3] = [
    (
        K::OptFollowSystem,
        "follow_system_appearance",
        "follow_system_appearance",
    ),
    (K::OptLigatures, "font.ligatures", "font_ligatures"),
    (K::OptStatusBar, "status_bar", "status_bar"),
];

fn setting<'a>(st: &'a AppState, key: &str) -> Option<&'a serde_json::Value> {
    st.config.as_ref()?.settings.get(key)
}

#[derive(Default)]
pub struct Builder {
    prev: HashMap<NodeId, Node>,
    /// Last text rows per pane node (reused when a snapshot skips re-reading text).
    rows: HashMap<NodeId, Vec<String>>,
    targets: HashMap<NodeId, Target>,
    pub announcer: Announcer,
    last_text: Option<Instant>,
    /// A snapshot skipped re-reading text: come back when the throttle allows.
    text_pending: bool,
    /// Send every node next time (initial tree request).
    full: bool,
    /// Updates built and nodes sent (tests, traces).
    pub stats: (u64, u64),
}

impl Builder {
    /// The next update carries the whole tree.
    pub fn request_full(&mut self) {
        self.full = true;
    }

    /// Forget everything (assistive tech went away).
    pub fn reset(&mut self) {
        *self = Builder::default();
    }

    /// Whether pane text should be re-read now (throttled to [`TEXT_INTERVAL`]).
    pub fn want_text(&self, now: Instant) -> bool {
        self.full
            || self.prev.is_empty()
            || self
                .last_text
                .is_none_or(|t| now.duration_since(t) >= TEXT_INTERVAL)
    }

    /// When the app should come back for another update (throttled text, pending
    /// announcement), if ever.
    pub fn next_due(&self, now: Instant) -> Option<Instant> {
        let text = self
            .text_pending
            .then(|| self.last_text.map_or(now, |t| t + TEXT_INTERVAL));
        match (self.announcer.due(now), text) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    pub fn target(&self, id: NodeId) -> Option<&Target> {
        self.targets.get(&id)
    }

    /// Builds the tree for `snap` and returns only what changed since the last call.
    pub fn update(&mut self, snap: &Snapshot, now: Instant) -> TreeUpdate {
        if snap.panes.iter().any(|p| p.lines.is_some()) {
            self.last_text = Some(now);
        }
        self.text_pending = snap.panes.iter().any(|p| p.lines.is_none());
        self.targets.clear();
        let mut nodes: Vec<(NodeId, Node)> = Vec::with_capacity(64);
        let mut root = Node::new(Role::Window);
        root.set_label("Ladybird");
        root.set_bounds(AxRect {
            x0: 0.0,
            y0: 0.0,
            x1: f64::from(snap.window.0),
            y1: f64::from(snap.window.1),
        });
        let mut focus = ROOT;

        self.tabs(snap, &mut nodes);
        root.push_child(TABS);
        if snap.state.sidebar_open {
            let mut sb = Node::new(Role::Group);
            sb.set_label(i18n::t(K::AxSidebar));
            nodes.push((SIDEBAR, sb));
            root.push_child(SIDEBAR);
        }
        if let Some(f) = self.panes(snap, &mut nodes) {
            focus = f;
        }
        root.push_child(PANES);
        if let Some(rb) = &snap.runbook {
            let (id, f) = crate::chrome::runbook::a11y_nodes(rb, snap.scale, &mut nodes);
            root.push_child(id);
            if let Some(f) = f {
                focus = f;
            }
        }
        if let Some(f) = self.overlay(snap, &mut nodes) {
            root.push_child(OVERLAY);
            focus = f;
        }
        let mut live = Node::new(Role::Status);
        live.set_live(Live::Polite);
        live.set_label(self.announcer.step(snap.state, now));
        nodes.push((LIVE, live));
        root.push_child(LIVE);
        nodes.push((ROOT, root));

        // Diff: keep nodes that are new or changed, remember the whole tree for next time.
        let full = std::mem::take(&mut self.full) || self.prev.is_empty();
        let mut next = HashMap::with_capacity(nodes.len());
        let mut changed = Vec::new();
        for (id, n) in nodes {
            if full || self.prev.get(&id) != Some(&n) {
                changed.push((id, n.clone()));
            }
            next.insert(id, n);
        }
        self.prev = next;
        self.rows.retain(|id, _| self.prev.contains_key(id));
        self.stats.0 += 1;
        self.stats.1 += changed.len() as u64;
        let mut info = TreeInfo::new(ROOT);
        info.toolkit_name = Some("Ladybird".into());
        info.toolkit_version = Some(env!("CARGO_PKG_VERSION").into());
        TreeUpdate {
            nodes: changed,
            tree: full.then_some(info),
            tree_id: TreeId::ROOT,
            focus,
        }
    }

    fn tabs(&mut self, snap: &Snapshot, nodes: &mut Vec<(NodeId, Node)>) {
        let st = snap.state;
        let mut list = Node::new(Role::TabList);
        list.set_label(i18n::t(K::AxTabs));
        if let Some((sv, s)) = data::focused_session(st) {
            let n = s.tabs.len();
            for (i, t) in s.tabs.iter().enumerate() {
                let id = id_of(&["tab", &sv.id, &s.id, &t.id]);
                let mut node = Node::new(Role::Tab);
                node.set_label(data::tab_title(t, sv));
                let status = data::tab_status(t, sv);
                node.set_description(i18n::status(status));
                let selected = st.focus.as_ref().is_some_and(|f| f.tab == t.id);
                node.set_selected(selected);
                node.set_position_in_set(i + 1);
                node.set_size_of_set(n);
                node.add_action(Action::Click);
                node.add_action(Action::Focus);
                if let Some(Some(r)) = snap.tab_rects.get(i) {
                    node.set_bounds(ax_rect(*r, snap.scale));
                }
                if let Some(f) = data::focus_tab(sv, s, t) {
                    self.targets.insert(id, Target::Focus(f));
                }
                list.push_child(id);
                nodes.push((id, node));
            }
        }
        nodes.push((TABS, list));
    }

    /// Pane nodes; returns the focused pane's node.
    fn panes(&mut self, snap: &Snapshot, nodes: &mut Vec<(NodeId, Node)>) -> Option<NodeId> {
        let st = snap.state;
        let mut group = Node::new(Role::Group);
        group.set_label(i18n::t(K::AxPanes));
        let mut focused = None;
        for p in &snap.panes {
            let id = id_of(&["pane", &p.server, &p.id]);
            let sv = st.servers.get(&p.server);
            let pane = sv.and_then(|sv| sv.panes.get(&p.id));
            let name = pane.map_or(p.id.as_str(), data::pane_name);
            let mut node = Node::new(Role::Terminal);
            match pane {
                Some(pn) => node.set_label(i18n::f(
                    K::AxPaneLabel,
                    &[name, i18n::status(pn.status.state)],
                )),
                None => node.set_label(name),
            }
            if let Some(pn) = pane {
                // [attention] "needs approval · Do you want…": badge first, then the reason.
                let mut d = String::new();
                if let Some(b) = crate::chrome::agents::Badge::of(&pn.attention) {
                    b.text(&mut d);
                }
                if let Some(reason) = pn.status.reason.as_deref().filter(|r| !r.is_empty()) {
                    if !d.is_empty() {
                        d.push_str(" · ");
                    }
                    d.push_str(reason);
                }
                if !d.is_empty() {
                    node.set_description(d);
                }
            }
            node.set_bounds(ax_rect(p.rect, 1.0));
            node.add_action(Action::Focus);
            node.set_read_only();
            if let Some(f) = sv.and_then(|sv| data::focus_pane(sv, &p.id)) {
                if st.focus.as_ref() == Some(&f) {
                    focused = Some(id);
                }
                self.targets.insert(id, Target::Focus(f));
            }
            let lines = match &p.lines {
                Some(l) => {
                    self.rows.insert(id, l.clone());
                    l.clone()
                }
                None => self.rows.get(&id).cloned().unwrap_or_default(),
            };
            let mut runs = Vec::with_capacity(lines.len());
            let last = lines.len().saturating_sub(1);
            let mut sel = None;
            for (row, line) in lines.iter().enumerate() {
                let rid = NodeId(id.0.wrapping_add(row as u64 + 1) | (1 << 63));
                let cursor_col = p.cursor.filter(|c| c.0 == row).map(|c| c.1);
                let (run, ci) = text_run(p, row, line, row < last, cursor_col);
                if let Some(ci) = ci {
                    let pos = TextPosition {
                        node: rid,
                        character_index: ci,
                    };
                    sel = Some(TextSelection {
                        anchor: pos,
                        focus: pos,
                    });
                }
                node.push_child(rid);
                runs.push((rid, run));
            }
            if let Some(s) = sel {
                node.set_text_selection(s);
            }
            nodes.extend(runs);
            group.push_child(id);
            nodes.push((id, node));
            if !p.blocks.is_empty() {
                let f = sv.and_then(|sv| data::focus_pane(sv, &p.id));
                let gid = self.blocks(p, name, f, nodes);
                group.push_child(gid);
            }
        }
        nodes.push((PANES, group));
        focused
    }

    /// "Commands in {pane}": one group per block, named by the command, described by its exit
    /// status and run time ("exit 1 · 2.4 s"); pressing one jumps to it.
    fn blocks(
        &mut self,
        p: &PaneSnap,
        pane_name: &str,
        focus: Option<Focus>,
        nodes: &mut Vec<(NodeId, Node)>,
    ) -> NodeId {
        let gid = id_of(&["blocks", &p.server, &p.id]);
        let mut g = Node::new(Role::Group);
        g.set_label(i18n::f(K::AxBlocks, &[pane_name]));
        let n = p.blocks.len();
        for (i, b) in p.blocks.iter().enumerate() {
            let id = id_of(&["block", &p.server, &p.id, &b.id.to_string()]);
            let mut node = Node::new(Role::Group);
            node.set_label(if b.command.is_empty() {
                i18n::t(K::BlockUntitled)
            } else {
                b.command.as_str()
            });
            node.set_description(crate::term::blocks_ui::status_text(
                b.exit,
                b.running,
                b.duration_ms,
            ));
            node.set_position_in_set(i + 1);
            node.set_size_of_set(n);
            if let Some(f) = &focus {
                node.add_action(Action::Click);
                node.add_action(Action::Focus);
                self.targets.insert(id, Target::Block(f.clone(), b.id));
            }
            g.push_child(id);
            nodes.push((id, node));
        }
        nodes.push((gid, g));
        gid
    }

    /// The open overlay; returns the node that has focus inside it.
    /// [localai] "Explain last failure" (chrome/ai.rs): the answer as the dialog's
    /// description, the error as a label, Close and Copy buttons. Focus lands on Close.
    fn ai_overlay(&mut self, ai: &crate::model::AiView, nodes: &mut Vec<(NodeId, Node)>) -> NodeId {
        let mut dialog = Node::new(Role::Dialog);
        dialog.set_modal();
        dialog.set_label(i18n::t(K::ActAiExplain));
        if ai.text.is_empty() && ai.busy {
            dialog.set_description(i18n::t(K::AiThinking));
        } else if !ai.text.is_empty() {
            dialog.set_description(ai.text.as_str());
        }
        if let Some(e) = &ai.error {
            let id = id_of(&["ai", "error"]);
            let mut n = Node::new(Role::Label);
            n.set_value(crate::chrome::ai::one_line(e));
            dialog.push_child(id);
            nodes.push((id, n));
        }
        let close = id_of(&["ai", "close"]);
        let mut b = Node::new(Role::Button);
        b.set_label(i18n::t(K::AiClose));
        b.add_action(Action::Click);
        self.targets.insert(close, Target::Ai(None));
        dialog.push_child(close);
        nodes.push((close, b));
        if let Some(s) = &ai.suggested {
            let id = id_of(&["ai", "copy"]);
            let mut b = Node::new(Role::Button);
            b.set_label(i18n::t(K::AiCopyCommand));
            b.set_description(crate::chrome::ai::paste_text(s));
            b.add_action(Action::Click);
            self.targets
                .insert(id, Target::Ai(Some(crate::chrome::ai::paste_text(s))));
            dialog.push_child(id);
            nodes.push((id, b));
        }
        nodes.push((OVERLAY, dialog));
        close
    }

    /// [sshux] The SSH prompt (chrome/ssh_prompt.rs): title and text, a password field for a
    /// passphrase (typed with the keyboard; its value is never exposed), and the buttons that
    /// need no typed text. Focus lands on the field or on the safe button.
    fn ssh_overlay(
        &mut self,
        pr: &crate::chrome::ssh_prompt::Prompt,
        nodes: &mut Vec<(NodeId, Node)>,
    ) -> NodeId {
        use crate::chrome::ssh_prompt::PromptKind;
        let changed = matches!(pr.kind, PromptKind::ChangedKey { .. });
        let mut dialog = Node::new(if changed {
            Role::AlertDialog
        } else {
            Role::Dialog
        });
        dialog.set_modal();
        dialog.set_label(pr.title.as_str());
        let mut desc = pr.lines.join("\n");
        if let PromptKind::ChangedKey { confirm } = &pr.kind {
            desc.push('\n');
            desc.push_str(&i18n::f(K::SshReplaceHint, &[confirm]));
        }
        dialog.set_description(desc);
        let mut focus = None;
        if pr.kind == PromptKind::Passphrase {
            let id = id_of(&["ssh", "field"]);
            let mut f = Node::new(Role::PasswordInput);
            f.set_label(i18n::t(K::SshPassHint));
            dialog.push_child(id);
            nodes.push((id, f));
            focus = Some(id);
        }
        let buttons: &[(K, bool)] = match &pr.kind {
            PromptKind::Passphrase => &[(K::SshSkipKey, false)],
            PromptKind::UnknownKey => &[(K::Cancel, false), (K::DmTrust, true)],
            PromptKind::ChangedKey { .. } => &[(K::SshRefuse, false)],
        };
        for &(key, accept) in buttons {
            let id = id_of(&["ssh", if accept { "accept" } else { "safe" }]);
            let mut b = Node::new(Role::Button);
            b.set_label(i18n::t(key));
            b.add_action(Action::Click);
            self.targets.insert(id, Target::Ssh(pr.id, accept));
            dialog.push_child(id);
            nodes.push((id, b));
            focus.get_or_insert(id);
        }
        nodes.push((OVERLAY, dialog));
        focus.unwrap_or(OVERLAY)
    }

    fn overlay(&mut self, snap: &Snapshot, nodes: &mut Vec<(NodeId, Node)>) -> Option<NodeId> {
        let st = snap.state;
        if let Some(pr) = &snap.ssh {
            return Some(self.ssh_overlay(pr, nodes));
        }
        if let Some(pc) = &st.paste_confirm {
            // Topmost modal: "Paste 6.0 MB?" with Cancel and Paste.
            let mut size = String::new();
            crate::chrome::dialogs::human_size(pc.bytes, &mut size);
            let mut dialog = Node::new(Role::AlertDialog);
            dialog.set_modal();
            dialog.set_label(i18n::f(K::PasteTitle, &[&size]));
            dialog.set_description(i18n::t(K::PasteBody));
            let mut focus = None;
            for (key, yes) in [(K::Cancel, false), (K::Paste, true)] {
                let id = id_of(&["paste", if yes { "yes" } else { "no" }]);
                let mut b = Node::new(Role::Button);
                b.set_label(i18n::t(key));
                b.add_action(Action::Click);
                self.targets.insert(id, Target::Paste(yes));
                dialog.push_child(id);
                nodes.push((id, b));
                if yes {
                    focus = Some(id);
                }
            }
            nodes.push((OVERLAY, dialog));
            return focus;
        }
        if let Some(ai) = &st.ai
            && st.ui_request.is_none()
        {
            return Some(self.ai_overlay(ai, nodes));
        }
        if let Some(r) = &snap.review
            && snap.finder.is_none()
        {
            let (dialog, focus) =
                crate::review::a11y::nodes(r, snap.scale, nodes, &mut self.targets);
            nodes.push((OVERLAY, dialog));
            return Some(focus);
        }
        if let Some(f) = &snap.finder {
            let mut dialog = Node::new(Role::Dialog);
            dialog.set_modal();
            let title = match (f.kind, &f.title) {
                (FinderKind::Palette, _) => i18n::t(K::AxCommandPalette).to_owned(),
                (FinderKind::Picker, _) => i18n::t(K::AxSessionPicker).to_owned(),
                (FinderKind::History, _) => i18n::t(K::AxHistory).to_owned(),
                (FinderKind::Other, Some(t)) => t.clone(),
                (FinderKind::Other, None) => i18n::t(K::AxPrompt).to_owned(),
            };
            dialog.set_label(title);
            dialog.set_bounds(ax_rect(f.panel, snap.scale));
            let mut q = Node::new(Role::ComboBox);
            q.set_value(f.query.as_str());
            q.set_placeholder(f.placeholder.as_str());
            q.set_expanded(!f.items.is_empty());
            let mut list = Node::new(Role::ListBox);
            list.set_label(i18n::t(K::AxResults));
            let n = f.items.len();
            let mut focus = QUERY;
            for (i, (title, detail)) in f.items.iter().enumerate() {
                let id = id_of(&["item", &i.to_string()]);
                let mut o = Node::new(Role::ListBoxOption);
                o.set_label(title.as_str());
                if !detail.is_empty() {
                    o.set_description(detail.as_str());
                }
                o.set_position_in_set(i + 1);
                o.set_size_of_set(n);
                o.set_selected(i == f.selected);
                o.add_action(Action::Click);
                o.add_action(Action::Focus);
                self.targets.insert(id, Target::FinderRow(i));
                if i == f.selected {
                    q.set_active_descendant(id);
                    focus = id;
                }
                list.push_child(id);
                nodes.push((id, o));
            }
            dialog.push_child(QUERY);
            dialog.push_child(LIST);
            nodes.push((QUERY, q));
            nodes.push((LIST, list));
            nodes.push((OVERLAY, dialog));
            return Some(focus);
        }
        if st.overlays.settings {
            let mut dialog = Node::new(Role::Dialog);
            dialog.set_modal();
            dialog.set_label(i18n::t(K::Settings));
            let mut first = None;
            // Theme.
            let theme = id_of(&["settings", "theme"]);
            let mut n = Node::new(Role::ComboBox);
            n.set_label(i18n::t(K::Theme));
            n.set_value(st.theme.name.as_str());
            dialog.push_child(theme);
            nodes.push((theme, n));
            // Font size.
            let fs = id_of(&["settings", "font_size"]);
            let mut n = Node::new(Role::SpinButton);
            n.set_label(i18n::t(K::FontSize));
            n.set_numeric_value(f64::from(st.font_size));
            n.set_min_numeric_value(f64::from(FONT_MIN));
            n.set_max_numeric_value(f64::from(FONT_MAX));
            n.set_numeric_value_step(1.0);
            n.add_action(Action::Increment);
            n.add_action(Action::Decrement);
            self.targets.insert(fs, Target::FontSize);
            dialog.push_child(fs);
            nodes.push((fs, n));
            first.get_or_insert(fs);
            // Switches.
            for (label, key, skey) in SWITCHES {
                let id = id_of(&["settings", key]);
                let on = setting(st, skey).and_then(|v| v.as_bool()).unwrap_or(false);
                let mut n = Node::new(Role::Switch);
                n.set_label(i18n::t(label));
                n.set_toggled(if on { Toggled::True } else { Toggled::False });
                n.add_action(Action::Click);
                self.targets.insert(id, Target::Toggle(key, on));
                dialog.push_child(id);
                nodes.push((id, n));
            }
            // Language.
            let lang = id_of(&["settings", "locale"]);
            let mut group = Node::new(Role::RadioGroup);
            group.set_label(i18n::t(K::Language));
            let cur = setting(st, "locale")
                .and_then(|v| v.as_str())
                .unwrap_or("auto");
            for code in LOCALES {
                let id = id_of(&["settings", "locale", code]);
                let mut n = Node::new(Role::RadioButton);
                n.set_label(locale_label(code));
                n.set_toggled(if cur == code {
                    Toggled::True
                } else {
                    Toggled::False
                });
                n.add_action(Action::Click);
                self.targets.insert(id, Target::Locale(code));
                group.push_child(id);
                nodes.push((id, n));
            }
            dialog.push_child(lang);
            nodes.push((lang, group));
            nodes.push((OVERLAY, dialog));
            return first;
        }
        if st.overlays.agents {
            let mut list = Node::new(Role::ListBox);
            list.set_label(i18n::t(K::AxAgents));
            let rows = crate::chrome::agents::rows(st);
            let n = rows.len().min(ACTIVITY_MAX);
            let mut first = None;
            for (i, k) in rows.iter().take(n).enumerate() {
                let id = id_of(&["agents", &k.0, &k.1]);
                let mut o = Node::new(Role::ListBoxOption);
                o.set_label(crate::chrome::agents::row_label(st, k));
                o.set_position_in_set(i + 1);
                o.set_size_of_set(n);
                o.set_selected(i == 0);
                if let Some(f) = st
                    .servers
                    .get(&k.0)
                    .and_then(|sv| data::focus_pane(sv, &k.1))
                {
                    o.add_action(Action::Click);
                    self.targets.insert(id, Target::Agents(f));
                }
                first.get_or_insert(id);
                list.push_child(id);
                nodes.push((id, o));
            }
            nodes.push((OVERLAY, list));
            return first.or(Some(OVERLAY));
        }
        if st.overlays.activity {
            let mut list = Node::new(Role::ListBox);
            list.set_label(i18n::t(K::Activity));
            let n = st.activity.len().min(ACTIVITY_MAX);
            let mut first = None;
            for (i, a) in st.activity.iter().take(n).enumerate() {
                let id = id_of(&["activity", &i.to_string()]);
                let mut o = Node::new(Role::ListBoxOption);
                o.set_label(a.title.as_str());
                if !a.body.is_empty() {
                    o.set_description(a.body.as_str());
                }
                o.set_position_in_set(i + 1);
                o.set_size_of_set(n);
                o.set_selected(i == 0);
                if let Some(f) = a.pane.as_deref().and_then(|p| {
                    st.servers
                        .get(&a.server)
                        .and_then(|sv| data::focus_pane(sv, p))
                }) {
                    o.add_action(Action::Click);
                    self.targets.insert(id, Target::Activity(f));
                }
                first.get_or_insert(id);
                list.push_child(id);
                nodes.push((id, o));
            }
            nodes.push((OVERLAY, list));
            return first.or(Some(OVERLAY));
        }
        None
    }
}

/// Visible text and cursor of a terminal: one string per viewport row, with blank rows below
/// both the last text and the cursor dropped (a fresh 40-row shell is 1 row, not 40).
pub fn pane_text(term: &lb_term::Terminal) -> (Vec<String>, Option<(usize, usize)>) {
    let rows = term.rows() as usize;
    let mut lines: Vec<String> = (0..rows).map(|r| term.row_text(r)).collect();
    let c = term.cursor();
    let cursor = if c.visible {
        c.row.map(|r| (r, c.col))
    } else {
        None
    };
    let keep = lines
        .iter()
        .rposition(|l| !l.is_empty())
        .map_or(0, |i| i + 1)
        .max(cursor.map_or(0, |c| c.0 + 1))
        .max(1);
    lines.truncate(keep);
    (lines, cursor)
}

/// Just the cursor (when the text is not re-read this update).
pub fn pane_text_cursor(term: &lb_term::Terminal) -> Option<(usize, usize)> {
    let c = term.cursor();
    if c.visible {
        c.row.map(|r| (r, c.col))
    } else {
        None
    }
}

/// One terminal row as a TextRun. Returns the node and the character index of the cursor
/// when `cursor_col` falls on this row. Cells are mapped to characters by display width
/// (Hangul and CJK take two cells), and a row is padded with spaces up to the cursor so the
/// caret after a prompt like `$ ` is not lost to trailing-blank trimming.
fn text_run(
    p: &PaneSnap,
    row: usize,
    line: &str,
    newline: bool,
    cursor_col: Option<usize>,
) -> (Node, Option<usize>) {
    let mut r = Run::default();
    let (cw, ch) = p.cell;
    let mut ci = None;
    for c in line.chars() {
        let cells = c.width().unwrap_or(0);
        if cells == 0 && !r.value.is_empty() {
            // Combining mark: part of the previous character.
            r.value.push(c);
            if let Some(l) = r.lens.last_mut() {
                *l = l.saturating_add(c.len_utf8() as u8);
            }
            continue;
        }
        let cells = cells.max(1);
        if ci.is_none() && cursor_col.is_some_and(|cc| cc < r.col + cells) {
            ci = Some(r.lens.len());
        }
        r.push(c, cells, cw);
    }
    if let Some(cc) = cursor_col
        && ci.is_none()
    {
        while r.col < cc {
            r.push(' ', 1, cw);
        }
        ci = Some(r.lens.len());
    }
    if newline {
        r.push('\n', 0, cw);
    }
    let col = r.col;
    let mut n = Node::new(Role::TextRun);
    let y = p.rect.y + p.pad.1 + row as f32 * ch;
    let x = p.rect.x + p.pad.0;
    n.set_bounds(AxRect {
        x0: f64::from(x),
        y0: f64::from(y),
        x1: f64::from(x + (col.max(1)) as f32 * cw),
        y1: f64::from(y + ch),
    });
    n.set_value(r.value);
    n.set_character_lengths(r.lens);
    n.set_character_positions(r.pos);
    n.set_character_widths(r.wid);
    (n, ci)
}

#[derive(Default)]
struct Run {
    value: String,
    lens: Vec<u8>,
    pos: Vec<f32>,
    wid: Vec<f32>,
    col: usize,
}

impl Run {
    fn push(&mut self, c: char, cells: usize, cw: f32) {
        self.value.push(c);
        self.lens.push(c.len_utf8() as u8);
        self.pos.push(self.col as f32 * cw);
        self.wid.push(cells as f32 * cw);
        self.col += cells;
    }
}
