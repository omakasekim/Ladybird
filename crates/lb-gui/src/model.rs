//! Client-side state shared by the GUI core and the chrome. The core keeps it; the chrome only
//! reads it, and changes the GUI through `Intent`s.

use lb_proto::model::{Pane, Session, Status, StatusState};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

pub type ServerId = String;

#[derive(Clone, Debug, PartialEq)]
pub enum Conn {
    Connecting,
    Online,
    Offline(String),
}

#[derive(Clone, Debug)]
pub struct ServerView {
    pub id: ServerId,
    /// "this Mac", "build-box"
    pub name: String,
    /// "unix:///Users/x/.ladybird/ladybird.sock" or "ws://host:7711/ws"
    pub url: String,
    pub conn: Conn,
    pub sessions: Vec<Session>,
    pub panes: BTreeMap<String, Pane>,
    /// Panes that had nothing to do and have begun to work, and when this window learnt it.
    pub began: BTreeMap<String, Instant>,
    pub link: Link,
}

/// How long a pane works before a sign says so: a command of a moment would only flash.
pub const SETTLE: Duration = Duration::from_millis(500);

/// How the way to a remote server is doing (net/ping.rs). Stays empty for this machine.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Link {
    pub rtt_ms: Option<f32>,
    /// An answer is overdue.
    pub stalled: bool,
    /// It was online before: when it is not now, it is being connected again.
    pub seen: bool,
}

impl AppState {
    /// The way to `server`, as predictive echo sees it.
    pub fn link_of(&self, server: &str) -> crate::term::predict::Link {
        use crate::term::predict::Link;
        match self.servers.get(server) {
            Some(s) if s.id != crate::app::LOCAL => Link::Remote(s.link.rtt_ms),
            _ => Link::Local,
        }
    }
}

impl ServerView {
    /// The new status of a pane. True when its sign is due after [`SETTLE`].
    pub fn set_status(&mut self, pane: &str, status: Status, now: Instant) -> bool {
        let Some(p) = self.panes.get_mut(pane) else {
            return false;
        };
        let was = std::mem::replace(&mut p.status, status);
        self.note_work(pane, Some(was.state), now)
    }

    /// The panes of a new snapshot. True when the sign of one is due after [`SETTLE`].
    pub fn set_panes(&mut self, panes: BTreeMap<String, Pane>, now: Instant) -> bool {
        let old = std::mem::replace(&mut self.panes, panes);
        self.began.retain(|id, _| self.panes.contains_key(id));
        let ids: Vec<String> = self.panes.keys().cloned().collect();
        let mut due = false;
        for id in ids {
            due |= self.note_work(&id, old.get(&id).map(|p| p.status.state), now);
        }
        due
    }

    /// A pane that this window has not seen before, or that goes on after an answer, works at once.
    fn note_work(&mut self, pane: &str, was: Option<StatusState>, now: Instant) -> bool {
        let works = |p: &Pane| p.status.state == StatusState::Working;
        if !self.panes.get(pane).is_some_and(works) {
            self.began.remove(pane);
            return false;
        }
        let rested = matches!(
            was,
            Some(StatusState::Idle | StatusState::Done | StatusState::Failed)
        );
        if rested {
            self.began.insert(pane.to_owned(), now);
        }
        rested
    }

    /// The connection in a word or two for the quiet places (sidebar, status bar): "42 ms",
    /// "reconnecting"; empty for a server that is simply there.
    pub fn link_text(&self) -> std::borrow::Cow<'static, str> {
        use crate::i18n::{self, K};
        match &self.conn {
            Conn::Online if self.link.stalled => i18n::t(K::NotAnswering).into(),
            Conn::Online => match self.link.rtt_ms {
                None => "".into(),
                Some(ms) if ms < 1.0 => "<1 ms".into(),
                Some(ms) => format!("{ms:.0} ms").into(),
            },
            Conn::Connecting => i18n::t(K::Connecting).into(),
            Conn::Offline(_) if self.link.seen => i18n::t(K::Reconnecting).into(),
            Conn::Offline(_) => i18n::t(K::Offline).into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Focus {
    pub server: ServerId,
    pub session: String,
    pub tab: String,
    pub pane: String,
}

#[derive(Clone, Debug)]
pub struct ActivityItem {
    pub at: u64,
    pub server: ServerId,
    pub pane: Option<String>,
    pub title: String,
    pub body: String,
    pub status: Option<Status>,
    pub read: bool,
    /// 0..=1 while something (an upload) is in flight: drawn as a slim bar under the row.
    pub progress: Option<f32>,
}

#[derive(Clone, Debug, Default)]
pub struct Overlays {
    pub palette: bool,
    pub picker: bool,
    pub activity: bool,
    pub settings: bool,
    /// Command history finder (`history.open`).
    pub history: bool,
    /// Agent worktree review (`review.open`, review/).
    pub review: bool,
    /// Agents overview (`agents.overview`, chrome/agents.rs, v0.6).
    pub agents: bool,
    /// Layout picker (`layouts.open`, chrome/layouts.rs, v0.7).
    pub layouts: bool,
    /// Fleets (`fleet.open`, chrome/fleet.rs, v0.7).
    pub fleet: bool,
    /// Find in all panes (`search.all`, chrome/find_all.rs, v0.9).
    pub find_all: bool,
}

/// What the search over all panes has found (app/find_all.rs, v0.9).
#[derive(Clone, Debug, Default)]
pub struct FindAllView {
    /// By pane, the focused one first.
    pub groups: Vec<FindGroup>,
    pub busy: bool,
    /// Bad regex.
    pub error: Option<String>,
    /// Servers that could not search, and why.
    pub notes: Vec<String>,
    /// Bumped whenever the groups change.
    pub generation: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FindGroup {
    pub server: ServerId,
    pub pane: String,
    /// Matching lines in the pane; `hits` has the newest of them.
    pub total: usize,
    pub hits: Vec<FindHit>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FindHit {
    /// Absolute line in the server's terminal.
    pub line: i64,
    pub text: String,
    /// The match, in bytes of `text`.
    pub span: (usize, usize),
}

/// A line to go to.
#[derive(Clone, Debug, PartialEq)]
pub struct FindTarget {
    pub server: ServerId,
    pub pane: String,
    pub line: i64,
    pub text: String,
}

/// A yes/no question (chrome/dialogs.rs, v0.7).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Confirm {
    pub title: String,
    pub body: String,
    /// The button that goes ahead.
    pub yes: String,
    /// Going ahead loses something: the keyboard starts on Cancel.
    pub danger: bool,
}

/// Workspace layouts of one server, for the layout picker and the palette (v0.7).
#[derive(Clone, Debug, Default)]
pub struct LayoutsView {
    pub server: ServerId,
    pub items: Vec<LayoutItem>,
    /// `layout.list` in flight.
    pub loading: bool,
    /// Why the list or the last request failed.
    pub error: Option<String>,
    /// Bumped on every change so lists rebuild.
    pub generation: u64,
}

/// One `layout.list` entry.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LayoutItem {
    pub name: String,
    /// A saved file; otherwise defined in init.lua (read-only here).
    pub saved: bool,
    pub tabs: usize,
    pub panes: usize,
    /// Unix seconds.
    pub saved_at: Option<u64>,
    /// The file cannot be read.
    pub error: Option<String>,
    /// From `layout.get`: what the preview draws.
    pub shape: Option<LayoutShape>,
}

/// What a layout opens: its session name and the splits of every tab.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LayoutShape {
    pub session: Option<String>,
    pub tabs: Vec<(String, LayoutNode)>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum LayoutNode {
    Split {
        /// Side by side; otherwise stacked.
        row: bool,
        /// One per child, positive.
        ratios: Vec<f32>,
        children: Vec<LayoutNode>,
    },
    Pane {
        /// Label or title.
        name: Option<String>,
        command: Option<String>,
        /// The command starts when the layout is opened as written.
        runs: bool,
        /// Secrets were cut from the command: it never runs.
        redacted: bool,
    },
}

impl LayoutItem {
    pub fn parse(v: &serde_json::Value) -> Option<LayoutItem> {
        let n = |k: &str| v.get(k).and_then(serde_json::Value::as_u64);
        Some(LayoutItem {
            name: v.get("name")?.as_str()?.to_owned(),
            saved: v.get("source").and_then(|s| s.as_str()) == Some("saved"),
            tabs: n("tabs").unwrap_or(0) as usize,
            panes: n("panes").unwrap_or(0) as usize,
            saved_at: n("saved_at"),
            error: v.get("error").and_then(|e| e.as_str()).map(str::to_owned),
            shape: None,
        })
    }

    /// The session it opens (or goes to, when one of that name exists).
    pub fn session(&self) -> &str {
        self.shape
            .as_ref()
            .and_then(|s| s.session.as_deref())
            .unwrap_or(&self.name)
    }
}

impl LayoutShape {
    /// From a `layout.get` spec. Anything unexpected becomes a plain pane: this is a drawing,
    /// the server checks the layout itself.
    pub fn parse(v: &serde_json::Value) -> LayoutShape {
        let text = |v: &serde_json::Value, k: &str| {
            v.get(k)
                .and_then(|s| s.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        LayoutShape {
            session: text(v, "session"),
            tabs: v
                .get("tabs")
                .and_then(|t| t.as_array())
                .into_iter()
                .flatten()
                .map(|t| {
                    let node = t.get("layout").unwrap_or(&serde_json::Value::Null);
                    (
                        text(t, "title").unwrap_or_default(),
                        LayoutNode::parse(node, 0),
                    )
                })
                .collect(),
        }
    }

    /// (commands that start when opened as written, commands that could be started).
    pub fn commands(&self) -> (usize, usize) {
        fn walk(n: &LayoutNode, out: &mut (usize, usize)) {
            match n {
                LayoutNode::Split { children, .. } => children.iter().for_each(|c| walk(c, out)),
                LayoutNode::Pane {
                    command,
                    runs,
                    redacted,
                    ..
                } => {
                    if command.is_some() && !redacted {
                        out.1 += 1;
                        out.0 += usize::from(*runs);
                    }
                }
            }
        }
        let mut out = (0, 0);
        self.tabs.iter().for_each(|(_, n)| walk(n, &mut out));
        out
    }
}

impl LayoutNode {
    fn parse(v: &serde_json::Value, depth: usize) -> LayoutNode {
        if let Some(children) = v.get("children").and_then(|c| c.as_array())
            && !children.is_empty()
            && depth < 16
        {
            let ratios: Vec<f32> = v
                .get("ratios")
                .and_then(|r| r.as_array())
                .map(|r| {
                    r.iter()
                        .map(|x| x.as_f64().unwrap_or(0.0) as f32)
                        .collect::<Vec<_>>()
                })
                .filter(|r| r.len() == children.len() && r.iter().all(|x| *x > 0.0))
                .unwrap_or_else(|| vec![1.0; children.len()]);
            return LayoutNode::Split {
                row: v.get("split").and_then(|s| s.as_str()) != Some("column"),
                ratios,
                children: children
                    .iter()
                    .map(|c| LayoutNode::parse(c, depth + 1))
                    .collect(),
            };
        }
        let text = |k: &str| {
            v.get(k)
                .and_then(|s| s.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        let command = match v.get("command") {
            Some(serde_json::Value::String(s)) => Some(s.clone()),
            Some(serde_json::Value::Array(a)) => {
                let argv: Vec<&str> = a.iter().filter_map(|x| x.as_str()).collect();
                Some(lb_common::settings::join_command(&argv))
            }
            _ => None,
        }
        .filter(|c| !c.is_empty());
        let redacted = v.get("redacted").and_then(|r| r.as_bool()).unwrap_or(false);
        LayoutNode::Pane {
            name: text("label").or_else(|| text("title")),
            runs: command.is_some()
                && !redacted
                && v.get("run").and_then(|r| r.as_bool()).unwrap_or(true),
            command,
            redacted,
        }
    }
}

/// What the layout picker asks the server for.
#[derive(Clone, Debug, PartialEq)]
pub enum LayoutOp {
    /// `run`: start every command / none; None does what the layout says.
    Load {
        name: String,
        run: Option<bool>,
    },
    Save {
        name: String,
        force: bool,
    },
    Rename {
        name: String,
        to: String,
    },
    Delete {
        name: String,
    },
}

/// One `history.search` entry (newest first in [`HistoryView::rows`]).
#[derive(Clone, Debug, Default, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct HistoryRow {
    pub id: i64,
    pub command: String,
    pub cwd: Option<String>,
    pub exit: Option<i32>,
    /// Unix ms.
    pub start: i64,
    pub duration_ms: Option<i64>,
    /// With `unique`: how many runs.
    pub count: Option<u32>,
}

/// The command history list loaded for the finder.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HistoryView {
    pub rows: Vec<HistoryRow>,
    /// `history.search` in flight.
    pub loading: bool,
    /// Shown as the only row (older server, request failed).
    pub error: Option<String>,
    /// Bumped on every change so the finder rebuilds its rows.
    pub generation: u64,
}

/// A history command made safe to type into a pane: C0/C1 controls and DEL removed except
/// tab and newline, CR LF folded to LF, trailing newlines dropped.
pub fn sanitize_command(cmd: &str) -> String {
    let mut out = String::with_capacity(cmd.len());
    for c in cmd.chars() {
        let ctl = matches!(c, '\u{0}'..='\u{1f}' | '\u{7f}'..='\u{9f}');
        if !ctl || c == '\t' || c == '\n' {
            out.push(c);
        }
    }
    let keep = out.trim_end_matches('\n').len();
    out.truncate(keep);
    out
}

/// A pending Lua `ladybird.ui.pick` / `ui.input` request.
#[derive(Clone, Debug)]
pub struct UiRequest {
    pub server: ServerId,
    pub request_id: String,
    pub title: String,
    pub items: Option<Vec<String>>,
    pub placeholder: Option<String>,
}

pub struct AppState {
    pub servers: BTreeMap<ServerId, ServerView>,
    pub focus: Option<Focus>,
    /// Active key mode, if any.
    pub mode: Option<String>,
    pub overlays: Overlays,
    pub sidebar_open: bool,
    pub config: Option<lb_proto::ConfigResult>,
    pub themes: Vec<lb_proto::Theme>,
    pub theme: lb_proto::Theme,
    /// Newest first, capped at 200.
    pub activity: Vec<ActivityItem>,
    pub ui_request: Option<UiRequest>,
    pub font_size: f32,
    /// Window scale factor (HiDPI).
    pub scale: f32,
    /// Show the status bar (config `settings.status_bar`, default false).
    pub status_bar: bool,
    /// Unix seconds, refreshed each frame.
    pub now: u64,
    /// Scrollback search of the focused pane (Some while the search field is open).
    pub search: Option<SearchView>,
    /// A big paste waiting for confirmation.
    pub paste_confirm: Option<PasteConfirm>,
    /// Context copy/send picker open.
    pub context: Option<ContextPick>,
    /// Focused pane rect, logical px (search field placement).
    pub focused_pane_rect: Option<crate::ui::Rect>,
    /// Last non-empty text lines (up to 3) per pane, keyed by `"<server>/<pane id>"`.
    pub previews: std::collections::HashMap<String, Vec<String>>,
    /// Multiplayer presence per server (`presence` events; empty on older servers).
    pub presence: BTreeMap<ServerId, Presence>,
    /// Command history for the history finder (`history.search`).
    pub history: HistoryView,
    pub find_all: FindAllView,
    /// The focused pane's latest command block (status bar), None without shell integration.
    pub block_info: Option<BlockInfo>,
    /// "Explain last failure" overlay (`ai.explain`, chrome/ai.rs), Some while open.
    pub ai: Option<AiView>,
    /// Last screen line per agent pane, from `attention.list` (agents overview, v0.6).
    pub agent_lines: BTreeMap<(ServerId, String), String>,
    /// One task given to several agents (v0.7).
    pub fleets: crate::chrome::fleet::Fleets,
    /// Installed font families, fixed-width ones first (settings, v0.7). Empty until the font
    /// database is loaded.
    pub fonts: std::sync::Arc<Vec<FontName>>,
    /// An open yes/no question (v0.7).
    pub confirm: Option<Confirm>,
    /// Workspace layouts (layout picker, palette; v0.7).
    pub layouts: LayoutsView,
    /// Host aliases of ~/.ssh/config, read when the palette opens (v0.7).
    pub hosts: std::sync::Arc<Vec<String>>,
    /// Setting `reduce_motion` (or the system's): nothing moves or pulses (v0.7).
    pub reduce_motion: bool,
    /// Setting `increase_contrast` (or the system's; v0.7).
    pub contrast: bool,
}

/// An installed font family.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontName {
    pub name: String,
    pub mono: bool,
}

/// The "Explain last failure" overlay: a local model's streamed answer (chrome/ai.rs).
#[derive(Clone, Debug, Default)]
pub struct AiView {
    /// Which request this is: answers for an older one are dropped.
    pub generation: u64,
    /// `(server, pane id)` the failed block came from.
    pub pane: Option<(ServerId, String)>,
    /// The failed command line (from `ai.context`), cleaned.
    pub command: Option<String>,
    /// The answer so far, cleaned of control characters (drawn as plain text).
    pub text: String,
    /// Waiting for `ai.context` or the model.
    pub busy: bool,
    /// One line, shown instead of (or after) the answer.
    pub error: Option<String>,
    /// Single-line command from the answer's code block, never with a newline.
    pub suggested: Option<String>,
    /// Set to stop the model request (Esc, close, a newer request).
    pub cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// Status of the focused pane's latest command block (term/blocks_ui.rs fills it per frame).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BlockInfo {
    pub exit: Option<i32>,
    pub running: bool,
    /// Run time so far (running) or in total; None when the start was not seen.
    pub duration_ms: Option<u64>,
}

/// Who else is connected to one server (the `presence` event replaces `clients` wholesale).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Presence {
    /// Our own connection id (from `presence.set`), excluded from the badges.
    pub own: Option<u64>,
    pub clients: Vec<PresenceClient>,
    /// Last focus we told this server about (so `presence.set` is sent only on change).
    pub sent_focus: Option<String>,
    /// The server answered `presence.set` with an error (older server): stop sending.
    pub unsupported: bool,
}

#[derive(Clone, Debug, Default, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct PresenceClient {
    pub conn: u64,
    pub name: String,
    /// "owner" | "controller" | "viewer"
    pub role: String,
    pub label: Option<String>,
    pub panes: Vec<String>,
    pub focus: Option<String>,
    pub cursor: Option<(u32, u32)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SearchView {
    pub total: usize,
    /// 1-based, 0 = none.
    pub current: usize,
    pub regex: bool,
    pub case: bool,
    pub busy: bool,
    /// Bad regex.
    pub error: Option<String>,
    /// Limited to one command block's output (`block.search`).
    pub scoped: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PasteConfirm {
    pub bytes: usize,
    /// First ~200 chars, control chars escaped.
    pub preview: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextPick {
    Copy,
    Send,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextWhat {
    LastOutput,
    Cwd,
    Selection,
}

/// Everything the chrome (or keybindings) can ask the core to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Intent {
    /// Built-in or Lua action by name (ARCHITECTURE "Built-in action names").
    Action {
        name: String,
        args: serde_json::Value,
    },
    /// Raw protocol call on a server.
    Call {
        server: ServerId,
        method: String,
        params: serde_json::Value,
    },
    Focus(Focus),
    SetOverlay {
        which: Overlay,
        open: bool,
    },
    #[allow(dead_code)] // part of the chrome contract; the core handles it
    ToggleSidebar,
    SetTheme(String),
    /// Show a theme without choosing it (`None`: back to the chosen one).
    PreviewTheme(Option<String>),
    SetFontSize(f32),
    AddServer {
        name: String,
        url: String,
        token: String,
        /// Expected `sha256:` certificate fingerprint for wss:// (None = trust on first use).
        fingerprint: Option<String>,
    },
    RemoveServer(ServerId),
    UiRespond {
        value: Option<String>,
    },
    MarkActivityRead,
    /// Ask for another frame (animations, caret blink).
    Redraw,
    /// Ask for a frame after this many seconds (slow animations).
    RedrawIn(f32),
    /// Search query changed (every edit or toggle).
    Search {
        query: String,
        regex: bool,
        case: bool,
    },
    /// -1 the match above, older (enter), +1 the one below (shift+enter).
    SearchStep(i32),
    /// Find in all panes: the text changed, and the line that was chosen.
    FindAll {
        query: String,
        regex: bool,
        case: bool,
    },
    FindAllGo(FindTarget),
    SearchClose,
    PasteConfirm(bool),
    /// Answer to `AppState::confirm`.
    Confirm(bool),
    Layout(LayoutOp),
    /// Copy (to = None: clipboard) or send (to = server, pane id) the chosen context.
    Context {
        what: ContextWhat,
        to: Option<(ServerId, String)>,
    },
    ContextClose,
    /// Type a history command into the focused pane (sanitized; a trailing "\r" runs it).
    PasteCommand {
        text: String,
    },
    /// Close the "Explain last failure" overlay and cancel its request.
    AiClose,
    /// Paste the overlay's suggested command into the focused pane. Never runs it: the core
    /// strips every CR/LF and control character before typing it.
    AiPasteCommand {
        text: String,
    },
    /// (v0.6) Answer to the SSH prompt overlay `id` (chrome/ssh_prompt.rs): `accept` unlocks
    /// with the passphrase in `text`, trusts an unknown key, or (only with `text` equal to the
    /// host entry) replaces a changed one. `false` skips, cancels or refuses.
    SshPrompt {
        id: u64,
        accept: bool,
        text: Secret,
    },
}

/// Typed text that must not linger or be printed (an SSH key passphrase): `Debug` hides it and
/// the bytes are wiped on drop.
#[derive(Clone, Default, PartialEq)]
pub struct Secret(pub String);

impl Secret {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Secret({} bytes)", self.0.len())
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        use zeroize::Zeroize as _;
        self.0.zeroize();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Overlay {
    Palette,
    Picker,
    Activity,
    Settings,
    History,
    Review,
    /// Agents overview (v0.6).
    Agents,
    /// Layout picker (v0.7).
    Layouts,
    /// Fleets of agents (v0.7).
    Fleet,
    /// Find in all panes (v0.9).
    FindAll,
}
