//! Client-side state shared by the GUI core and the chrome. Owned by the GUI-core agent (C);
//! the chrome agent (D) reads it and changes the GUI only through `Intent`s.

use lb_proto::model::{Pane, Session, Status};
use std::collections::BTreeMap;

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
    /// The focused pane's latest command block (status bar), None without shell integration.
    pub block_info: Option<BlockInfo>,
    /// "Explain last failure" overlay (`ai.explain`, chrome/ai.rs), Some while open.
    pub ai: Option<AiView>,
    /// Last screen line per agent pane, from `attention.list` (agents overview, v0.6).
    pub agent_lines: BTreeMap<(ServerId, String), String>,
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
#[derive(Clone, Debug)]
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
    /// +1 next (enter), -1 previous (shift+enter).
    SearchStep(i32),
    SearchClose,
    PasteConfirm(bool),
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
}
