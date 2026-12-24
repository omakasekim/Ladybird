//! The GUI core: winit event loop, frame building, wiring between net, terminals, chrome and
//! input. Redraws only on damage, input or a timed animation (`ControlFlow::Wait`).

mod actions;
pub(crate) mod ai;
mod attention;
pub(crate) mod blocks;
mod close;
mod domains;
#[cfg(test)]
mod drive;
mod events;
pub(crate) mod find_all;
pub(crate) mod fleet;
mod hand;
mod ime;
mod keyboard;
mod layouts;
mod lines;
#[cfg(all(unix, not(target_os = "macos")))]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
mod mouse;
pub(crate) mod parse;
mod runbook;
mod sched;
mod start;
mod typing;
#[cfg(windows)]
pub mod windows;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use lb_proto::model::{Node, Tab};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{DeviceEvent, DeviceId, ElementState, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoopProxy};
use winit::keyboard::ModifiersState;
use winit::window::{Window, WindowId};

use crate::chrome::{Chrome, ChromeLayout};
use crate::input::Engine;
use crate::layout::{self, Layout};
use crate::model::{AppState, Conn, Focus, Intent, Overlays, ServerView};
use crate::net::{Endpoint, Net, NetEvent};
use crate::render::painter::UiPainter;
use crate::render::text::Fonts;
use crate::render::{Batch, Renderer};
use crate::term::{PaneView, ViewStyle};
use crate::ui::{self, Painter, Rect};

pub type PaneKey = (String, String);

pub const LOCAL: &str = "local";

/// The local server's display name, in the chrome language ("this Mac" / "this computer").
pub(crate) fn local_name() -> &'static str {
    crate::i18n::t(if cfg!(target_os = "macos") {
        crate::i18n::K::LocalMac
    } else {
        crate::i18n::K::LocalComputer
    })
}
/// Height of the custom title bar (the chrome's tab bar), logical points.
#[cfg(target_os = "macos")]
const TITLEBAR_H: f64 = 36.0;

#[derive(Debug)]
pub enum UserEvent {
    Wake,
    FontDb(Arc<fontdb::Database>),
    /// macOS menu bar item picked (no native menu bar elsewhere).
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Menu(String),
    /// A link target was checked off-thread: (path, exists, open it now).
    Checked(String, bool, bool),
    /// First frame presented: build the macOS menu bar now (deferred for startup).
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    BuildMenu,
    /// Assistive tech asked for the tree, ran an action, or went away (a11y/).
    A11y(accesskit_winit::Event),
    /// A local model's answer streaming in for `ai.explain` request N (app/ai.rs).
    Ai(u64, ai::AiMsg),
    /// A review job (`lb review`, `lb agent finish`) finished (review/).
    Review,
}

/// The way back into the event loop from other threads. In tests there is no event loop (AppKit
/// only allows one, on the main thread): a queue that app/drive.rs empties.
#[derive(Clone)]
pub(crate) enum Proxy {
    Loop(EventLoopProxy<UserEvent>),
    #[cfg(test)]
    Queue(std::sync::mpsc::Sender<UserEvent>),
}

impl Proxy {
    /// False when the loop is gone (the app is closing).
    pub fn send_event(&self, ev: UserEvent) -> bool {
        match self {
            Proxy::Loop(p) => p.send_event(ev).is_ok(),
            #[cfg(test)]
            Proxy::Queue(q) => q.send(ev).is_ok(),
        }
    }
}

impl From<accesskit_winit::Event> for UserEvent {
    fn from(e: accesskit_winit::Event) -> Self {
        UserEvent::A11y(e)
    }
}

/// What to do with a response.
pub(crate) enum Pending {
    State,
    Config,
    Themes,
    /// `conn.binary`, `pane.attach`, `pane.lines` and `pane.blocks` (app/lines.rs).
    Binary,
    Attach(lines::Attach),
    Older(PaneKey),
    Blocks(PaneKey),
    Upload {
        pane: PaneKey,
    },
    /// `pane.capture` for the session picker's preview of a pane.
    Preview(PaneKey),
    /// `history.search` for the history finder; the value is `HistoryView::generation` at
    /// request time (stale answers are dropped).
    History(u64),
    /// `search.scrollback` for the Nth search over all panes (app/find_all.rs).
    FindAll(u64),
    /// The focus went here and the server has not said so yet: see [`App::keep_focus`].
    Focus(Focus),
    /// A tab or session made by its action: the new pane gets the focus, unless that went somewhere
    /// else meanwhile (it was [`App::moves`] when this was asked for). The answer waits until the
    /// change is on disk, so what it is about is seen and used before.
    Opened(u64),
    /// `presence.set`: the result carries our connection id.
    Presence,
    /// `ai.context` for "Explain last failure" request N (app/ai.rs).
    AiContext(u64),
    /// `run` for a tab opened by the domain picker (app/domains.rs): focus the new pane.
    Domain,
    /// `attention.list` for the agents overview's last lines (app/attention.rs).
    AgentLines,
    /// `fleet.list`, `fleet.compare`, and what the fleet panel asked for (app/fleet.rs).
    Fleets,
    FleetCompare,
    Fleet(fleet::Request),
    /// A request of the review overlay to a remote server; its number there.
    Review(u64),
    /// `server.info` after connecting: says so when the server is another version.
    Info,
    /// `config.reload` asked for by the user: answered with a word.
    Reload,
    /// `config.set` of this key: a refusal is shown at its row in Settings.
    ConfigSet(String),
    /// A close that can be undone (app/close.rs): what was closed, and whether to bring it back as
    /// soon as the server has answered.
    Close {
        name: String,
        undo: bool,
    },
    /// `close.undo`: what came back gets the focus, as with `Opened`.
    Undo(u64),
    /// Something asked for by name whose refusal must be said (a rename).
    Told,
    /// `layout.list`, `layout.get` of a name, and what the picker asked for (app/layouts.rs).
    Layouts,
    LayoutSpec(String),
    LayoutOp(crate::model::LayoutOp),
    /// Housekeeping of a pane that may just have been closed: a refusal is no news.
    Quiet,
    Ignore,
}

pub(crate) enum Drag {
    None,
    Divider { idx: usize, tab: String },
    Select(PaneKey),
    Report(PaneKey),
}

pub(crate) use keyboard::{CopyState, Hints};

pub struct Trace {
    pub on: bool,
    /// LADYBIRD_TRACE=2: also every frame and every net event.
    pub verbose: bool,
    /// Key sent to a pane; measured to the first present after its echo arrives.
    pub key_at: Option<Instant>,
    pub echoed: bool,
    pub out_bytes: u64,
    pub out_events: u64,
    pub snapshots: u64,
    pub feed_us: u64,
    pub frame_count: u64,
    pub last_report: Option<Instant>,
    pub frames: u64,
    pub frame_us: u64,
}

/// Time between two frames of a window that nobody sees.
const HIDDEN_FRAME: Duration = Duration::from_secs(1);

pub struct App {
    pub(crate) proxy: Proxy,
    pub(crate) t0: Instant,
    pub(crate) window: Option<Arc<Window>>,
    /// Why there is no window: the program ends with it.
    no_window: Option<anyhow::Error>,
    pub(crate) r: Option<Renderer>,
    pub(crate) db: Option<Arc<fontdb::Database>>,
    pub(crate) state: AppState,
    pub(crate) chrome: Chrome,
    pub(crate) net: Net,
    pub(crate) backlog: VecDeque<NetEvent>,
    pub(crate) panes: HashMap<PaneKey, PaneView>,
    pub(crate) attaching: HashSet<PaneKey>,
    /// Which lines of the panes are here (app/lines.rs).
    lines: lines::Lines,
    pub(crate) calls: HashMap<u64, Pending>,
    /// How often the focus was moved in this window.
    pub(crate) moves: u64,
    pub(crate) keys: Engine,
    pub(crate) mods: ModifiersState,
    /// Physical px.
    pub(crate) mouse: (f32, f32),
    pub(crate) ui_in: ui::Input,
    /// Keys and text that came too late for `ui_in` (app/typing.rs).
    pub(crate) ui_later: std::collections::VecDeque<typing::Burst>,
    pub(crate) core_batch: Batch,
    pub(crate) chrome_batch: Batch,
    pub(crate) over_batch: Batch,
    pub(crate) layout: Layout,
    pub(crate) layout_tab: Option<String>,
    pub(crate) chrome_layout: ChromeLayout,
    pub(crate) drag: Drag,
    pub(crate) last_click: (Instant, (f32, f32), u8),
    pub(crate) focused_window: bool,
    pub(crate) blink_on: bool,
    pub(crate) blink_at: Instant,
    pub(crate) last_input: Instant,
    pub(crate) resize_pending: HashMap<PaneKey, ((u16, u16), Instant)>,
    pub(crate) redraw_at: Option<Instant>,
    pub(crate) needs_redraw: bool,
    pub(crate) hints: Option<Hints>,
    /// Keyboard copy mode in one pane (app/keyboard.rs).
    pub(crate) copy: Option<CopyState>,
    /// Replays the key winit drops after a Hangul commit (app/ime.rs).
    pub(crate) ime_fix: ime::CommitKey,
    /// Where a syllable is being composed (app/typing.rs).
    pub(crate) composing: Option<ime::Composing>,
    /// The syllable that was finished here, until something else is composed or committed.
    pub(crate) ended: Option<String>,
    /// What the window was told about the keyboard.
    pub(crate) gate: ime::Gate,
    /// The input method cannot be switched off for a moment: X11 (app/hand.rs).
    pub(crate) method_stays: bool,
    /// What it has in hand then.
    pub(crate) hand: hand::Hand,
    /// How often the input method was told to forget what it composes (there is no window in tests).
    #[cfg(test)]
    pub(crate) ime_resets: u32,
    /// Whether a Korean input source is selected.
    #[cfg(test)]
    pub(crate) test_korean: Option<bool>,
    /// System appearance (dark?) for `follow_system_appearance`; None until known.
    pub(crate) system_dark: Option<bool>,
    /// What gui-theme.json holds (app/start.rs).
    look: Option<start::Look>,
    /// Last keyboard resize (time, action, repeat count) for acceleration.
    pub(crate) resize_streak: Option<(Instant, String, u32)>,
    pub(crate) paste_queue: VecDeque<(String, u32, Vec<u8>)>,
    pub(crate) paste_held: Option<(PaneKey, String)>,
    pub(crate) exists: HashMap<String, bool>,
    #[cfg_attr(test, allow(dead_code))]
    pub(crate) clipboard: Option<arboard::Clipboard>,
    /// Tests never touch the user's clipboard, nor start a program that opens something.
    #[cfg(test)]
    pub(crate) test_clipboard: Option<String>,
    /// Clipboard sync state (last text, our source id for echo suppression).
    pub(crate) last_clip: crate::net::clip::ClipSync,
    /// Clipboard policy per registered server id (servers.json `clipboard_sync`); servers not in
    /// it (added in Settings) use the default, receive-only.
    pub(crate) clip_policy: HashMap<String, lb_remote::registry::ClipboardSync>,
    pub(crate) home: PathBuf,
    pub(crate) base_font: f32,
    pub(crate) first_frame: bool,
    pub(crate) trace: Trace,
    pub(crate) term_events: Vec<lb_term::TermEvent>,
    pub(crate) badge: usize,
    /// Attention acks and overview refreshes (app/attention.rs).
    pub(crate) attn: attention::AttnState,
    /// Fleet requests under way (app/fleet.rs).
    pub(crate) fleet: fleet::FleetState,
    pub(crate) remotes: Vec<(String, String, String)>,
    pub(crate) search_query: Option<(String, bool, bool)>,
    /// The pane it was searched in.
    pub(crate) search_on: Option<PaneKey>,
    find_all: find_all::State,
    pub(crate) pending_open: Option<(String, Option<u32>, Option<u32>)>,
    pub(crate) auto_session: bool,
    pub(crate) last_frame: Instant,
    pub(crate) frame_interval: Duration,
    /// Nothing of the window is to be seen (covered, minimized, on another space).
    occluded: bool,
    pub(crate) paced: bool,
    pub(crate) force_resize: HashSet<PaneKey>,
    pub(crate) config_from_server: bool,
    pub(crate) pumped: bool,
    pub(crate) pump_again: bool,
    /// Parse threads and the echo fast path (app/parse.rs).
    pub(crate) parse: parse::ParseState,
    /// Screen reader bridge (dormant until assistive tech connects).
    pub(crate) a11y: crate::a11y::A11y,
    /// Command-block surfaces in flight (menu, send to agent) and settings (app/blocks.rs).
    pub(crate) blocks: blocks::State,
    /// SSH domain picker and native SSH questions (app/domains.rs).
    pub(crate) domains: domains::State,
    /// Closed things that can still come back, newest last (app/close.rs).
    undo: Vec<close::Undoable>,
    /// What a yes to `state.confirm` does.
    confirm_then: Option<close::Then>,
    /// Leave the event loop at the end of this turn.
    quit: bool,
    /// The system's (reduce motion, increase contrast), read when the window gets focus.
    system_a11y: (bool, bool),
}

pub fn ladybird_home() -> PathBuf {
    if let Some(h) = std::env::var_os("LADYBIRD_HOME") {
        return PathBuf::from(h);
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".ladybird")
}

fn default_state() -> AppState {
    let theme = crate::theme::builtin()
        .into_iter()
        .next()
        .unwrap_or_else(fallback_theme);
    AppState {
        servers: Default::default(),
        focus: None,
        mode: None,
        overlays: Overlays::default(),
        sidebar_open: false,
        config: None,
        themes: Vec::new(),
        theme,
        activity: Vec::new(),
        ui_request: None,
        font_size: 13.0,
        scale: 1.0,
        status_bar: false,
        now: 0,
        search: None,
        paste_confirm: None,
        context: None,
        focused_pane_rect: None,
        previews: Default::default(),
        presence: Default::default(),
        find_all: Default::default(),
        history: Default::default(),
        block_info: None,
        ai: None,
        agent_lines: Default::default(),
        fleets: Default::default(),
        fonts: Default::default(),
        confirm: None,
        layouts: Default::default(),
        hosts: Default::default(),
        reduce_motion: false,
        contrast: false,
    }
}

fn fallback_theme() -> lb_proto::Theme {
    lb_proto::Theme {
        name: "Ladybird Night".into(),
        appearance: lb_proto::Appearance::Dark,
        background: "#141518".into(),
        foreground: "#d8dade".into(),
        cursor: "#e5484d".into(),
        selection: "#2c3039".into(),
        ansi: vec!["#1c1d21".into(); 16],
        ui: lb_proto::ThemeUi {
            accent: "#e5484d".into(),
            sidebar: "#111215".into(),
            border: "#26282d".into(),
            muted: "#8b9099".into(),
            working: "#9aa1ad".into(),
            waiting: "#e0a43a".into(),
            done: "#4fa864".into(),
            failed: "#e5484d".into(),
        },
    }
}

pub fn run() -> anyhow::Result<()> {
    let t0 = Instant::now();
    // GPU instance/adapter/device/pipeline on a background thread while the event loop and
    // window are created (render/prewarm.rs); `Renderer::new` joins it.
    crate::render::prewarm::start();
    let tr = std::env::var_os("LADYBIRD_STARTUP").is_some();
    #[cfg(all(unix, not(target_os = "macos")))]
    let event_loop = linux::event_loop::<UserEvent>()?;
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    let event_loop = winit::event_loop::EventLoop::<UserEvent>::with_user_event().build()?;
    if tr {
        eprintln!(
            "lb-trace eventloop {:.1} ms",
            t0.elapsed().as_secs_f64() * 1e3
        );
    }
    event_loop.set_control_flow(ControlFlow::Wait);
    let proxy = event_loop.create_proxy();
    // The full font database loads in the background; the first frame uses known files.
    {
        let p = proxy.clone();
        std::thread::Builder::new()
            .name("fontdb".into())
            .spawn(move || {
                let db = crate::render::text::system_db();
                let _ = p.send_event(UserEvent::FontDb(db));
            })?;
    }
    let wake_proxy = proxy.clone();
    let net = Net::start(Arc::new(move || {
        let _ = wake_proxy.send_event(UserEvent::Wake);
    }));
    let home = ladybird_home();
    let mut app = App::new(Proxy::Loop(proxy), t0, net, home);
    app.connect_servers();
    if tr {
        eprintln!(
            "lb-trace net+app {:.1} ms",
            t0.elapsed().as_secs_f64() * 1e3
        );
    }
    event_loop.run_app(&mut app)?;
    app.no_window.map_or(Ok(()), Err)
}

impl App {
    fn new(proxy: Proxy, t0: Instant, net: Net, home: PathBuf) -> App {
        let now = Instant::now();
        let keys = Engine::default();
        let mut state = default_state();
        state.config = Some(lb_proto::ConfigResult {
            keymap: keys.effective(),
            theme: state.theme.name.clone(),
            font: lb_proto::Font::default(),
            ..Default::default()
        });
        App {
            proxy,
            t0,
            window: None,
            no_window: None,
            r: None,
            db: None,
            state,
            chrome: {
                let mut c = Chrome::default();
                c.set_recents_path(Some(home.join("gui-recents.json")));
                c.empty.welcome = start::is_first(&home);
                c
            },
            net,
            backlog: VecDeque::new(),
            panes: HashMap::new(),
            attaching: HashSet::new(),
            lines: Default::default(),
            calls: HashMap::new(),
            moves: 0,
            keys,
            mods: ModifiersState::empty(),
            mouse: (0.0, 0.0),
            ui_in: ui::Input::default(),
            ui_later: Default::default(),
            core_batch: Batch::default(),
            chrome_batch: Batch::default(),
            over_batch: Batch::default(),
            layout: Layout::default(),
            layout_tab: None,
            chrome_layout: ChromeLayout::default(),
            drag: Drag::None,
            last_click: (now, (0.0, 0.0), 0),
            focused_window: true,
            blink_on: true,
            blink_at: now,
            last_input: now,
            resize_pending: HashMap::new(),
            redraw_at: None,
            needs_redraw: true,
            hints: None,
            copy: None,
            paste_queue: VecDeque::new(),
            paste_held: None,
            exists: HashMap::new(),
            clipboard: None,
            #[cfg(test)]
            test_clipboard: None,
            last_clip: crate::net::clip::ClipSync::new(),
            clip_policy: HashMap::new(),
            home,
            ime_fix: ime::CommitKey::default(),
            composing: None,
            ended: None,
            gate: ime::Gate {
                method: true,
                meta: false,
            },
            method_stays: false,
            hand: hand::Hand::default(),
            #[cfg(test)]
            ime_resets: 0,
            #[cfg(test)]
            test_korean: None,
            system_dark: None,
            look: None,
            resize_streak: None,
            base_font: 13.0,
            first_frame: true,
            trace: Trace {
                on: std::env::var_os("LADYBIRD_TRACE").is_some(),
                verbose: std::env::var("LADYBIRD_TRACE").is_ok_and(|v| v == "2"),
                key_at: None,
                echoed: false,
                out_bytes: 0,
                out_events: 0,
                snapshots: 0,
                feed_us: 0,
                frame_count: 0,
                last_report: None,
                frames: 0,
                frame_us: 0,
            },
            term_events: Vec::new(),
            badge: 0,
            attn: Default::default(),
            fleet: Default::default(),
            remotes: Vec::new(),
            search_query: None,
            search_on: None,
            find_all: Default::default(),
            pending_open: None,
            auto_session: false,
            last_frame: now,
            frame_interval: Duration::from_micros(8_333),
            occluded: false,
            paced: false,
            force_resize: HashSet::new(),
            config_from_server: false,
            pumped: false,
            pump_again: false,
            a11y: Default::default(),
            blocks: Default::default(),
            domains: Default::default(),
            parse: parse::ParseState::new(),
            undo: Vec::new(),
            confirm_then: None,
            quit: false,
            system_a11y: (false, false),
        }
    }

    fn connect_servers(&mut self) {
        let spawn = std::env::var_os("LADYBIRD_NO_SPAWN").is_none();
        let url = format!("unix://{}", self.home.join("ladybird.sock").display());
        self.state.servers.insert(
            LOCAL.into(),
            ServerView {
                id: LOCAL.into(),
                name: local_name().into(),
                url,
                conn: Conn::Connecting,
                sessions: Vec::new(),
                panes: Default::default(),
                began: Default::default(),
                link: Default::default(),
            },
        );
        self.net.connect(
            LOCAL.into(),
            Endpoint::Local {
                home: self.home.clone(),
                spawn,
            },
        );
        // Saved remote servers.
        let path = self.home.join("gui-servers.json");
        if let Ok(s) = std::fs::read_to_string(&path)
            && let Ok(list) = serde_json::from_str::<Vec<(String, String, String)>>(&s)
        {
            for (name, url, token) in list {
                self.add_remote(name, url, token, None, false);
            }
        }
        // Servers registered by `lb connect` (ssh tunnels and pinned wss://).
        match crate::net::servers::load(&self.home) {
            Ok(list) => {
                for r in list {
                    self.add_registered(r);
                }
            }
            Err(e) => lb_common::errln!("ladybird: {e}"),
        }
    }

    /// A server added in Settings (or loaded from gui-servers.json). A given `fingerprint` is checked
    /// on connect and then pinned in known_servers.json (lb_remote::pin), so it is not stored here.
    pub(crate) fn add_remote(
        &mut self,
        name: String,
        url: String,
        token: String,
        fingerprint: Option<String>,
        save: bool,
    ) {
        // The next free one: removing a server must not make a new one take over a live id.
        let id = (1..)
            .map(|n| format!("r{n}"))
            .find(|id| !self.state.servers.contains_key(id))
            .unwrap_or_default();
        self.state.servers.insert(
            id.clone(),
            ServerView {
                id: id.clone(),
                name: name.clone(),
                url: url.clone(),
                conn: Conn::Connecting,
                sessions: Vec::new(),
                panes: Default::default(),
                began: Default::default(),
                link: Default::default(),
            },
        );
        self.net.connect(
            id,
            Endpoint::Remote {
                url: url.clone(),
                token: token.clone(),
                home: self.home.clone(),
                fingerprint,
            },
        );
        self.remotes.push((name, url, token));
        if save {
            self.save_remotes();
        }
    }

    /// A server from servers.json. Not written to gui-servers.json (`lb connect` / `lb disconnect` own it).
    fn add_registered(&mut self, r: crate::net::servers::Registered) {
        let id = format!("x-{}", r.name);
        self.clip_policy.insert(id.clone(), r.clipboard_sync);
        self.state.servers.insert(
            id.clone(),
            ServerView {
                id: id.clone(),
                name: r.name,
                url: r.display,
                conn: Conn::Connecting,
                sessions: Vec::new(),
                panes: Default::default(),
                began: Default::default(),
                link: Default::default(),
            },
        );
        self.net.connect(id, r.endpoint);
    }

    /// The clipboard policy for `server`: the local server is this machine, so it shares both
    /// ways; remote servers use their servers.json setting, receive-only by default.
    pub(crate) fn clipboard_policy(&self, server: &str) -> lb_remote::registry::ClipboardSync {
        if server == LOCAL {
            return lb_remote::registry::ClipboardSync::Both;
        }
        self.clip_policy.get(server).copied().unwrap_or_default()
    }

    /// Online servers (other than `origin`) that clipboard text may be sent to.
    pub(crate) fn clipboard_targets(&self, origin: Option<&str>) -> Vec<String> {
        let list: Vec<(&str, lb_remote::registry::ClipboardSync, bool)> = self
            .state
            .servers
            .keys()
            .map(|s| (s.as_str(), self.clipboard_policy(s), self.server_online(s)))
            .collect();
        crate::net::clip::send_targets(list, origin)
    }

    /// Writes gui-servers.json (it holds tokens: 0600 from the start, replaced in one step).
    pub(crate) fn save_remotes(&mut self) {
        let path = self.home.join("gui-servers.json");
        let saved = serde_json::to_vec(&self.remotes)
            .map_err(std::io::Error::other)
            .and_then(|s| lb_remote::write_private(&path, &s));
        if let Err(e) = saved {
            self.notice(format!("{}: {e}", path.display()));
        }
    }

    /// Ask for a frame. It is drawn in `about_to_wait`, right after the current batch of
    /// events, instead of via `request_redraw`: on macOS that waits for AppKit's next display
    /// cycle and adds up to one refresh interval of latency.
    #[track_caller]
    pub(crate) fn redraw(&mut self) {
        if self.trace.verbose && !self.needs_redraw {
            eprintln!("lb-trace redraw from {}", std::panic::Location::caller());
        }
        self.needs_redraw = true;
    }

    /// A frame at `t`, or earlier if one is due before.
    pub(crate) fn redraw_by(&mut self, t: Instant) {
        self.redraw_at = Some(self.redraw_at.map_or(t, |x| x.min(t)));
    }

    pub(crate) fn scale(&self) -> f32 {
        self.state.scale
    }

    /// A setting of the config in effect.
    pub(crate) fn setting(&self, key: &str) -> Option<&serde_json::Value> {
        self.state.config.as_ref()?.settings.get(key)
    }

    pub(crate) fn setting_on(&self, key: &str, default: bool) -> bool {
        self.setting(key)
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(default)
    }

    /// Terminal padding inside each pane, physical px: setting `padding` above and below, two
    /// points more at the sides.
    pub(crate) fn pads(&self) -> (f32, f32) {
        let s = self.scale();
        let p = self
            .setting("padding")
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(8.0)
            .clamp(0.0, 64.0) as f32;
        let side = if p > 0.0 { p + 2.0 } else { 0.0 };
        ((side * s).round(), (p * s).round())
    }

    /// The panes' colours for the current theme (setting `bold_is_bright`).
    pub(crate) fn palette(&self) -> lb_term::palette::Palette {
        let mut p = lb_term::palette::Palette::from_theme(&self.state.theme);
        p.bold_is_bright = self.setting_on("bold_is_bright", p.bold_is_bright);
        p
    }

    /// `reduce_motion` and `increase_contrast`: the setting, or the system's for "auto".
    pub(crate) fn apply_a11y_settings(&mut self) {
        let pick = |key: &str, system: bool| match self.setting(key).and_then(|v| v.as_str()) {
            Some("on") => true,
            Some("off") => false,
            _ => system,
        };
        let (still, contrast) = (
            pick("reduce_motion", self.system_a11y.0),
            pick("increase_contrast", self.system_a11y.1),
        );
        if (still, contrast) != (self.state.reduce_motion, self.state.contrast) {
            self.state.reduce_motion = still;
            self.state.contrast = contrast;
            self.redraw();
        }
    }

    /// Reads the system's accessibility display options (macOS; elsewhere the settings decide).
    fn read_system_a11y(&mut self) {
        #[cfg(target_os = "macos")]
        {
            self.system_a11y = macos::accessibility_display();
        }
        self.apply_a11y_settings();
    }

    pub(crate) fn font_px(&self) -> f32 {
        (self.state.font_size * self.state.scale).max(4.0)
    }

    /// Re-create fonts at the current size/scale/family and invalidate everything.
    /// Real cell size in physical pixels, rounded: sent as `pane.resize` `cell_w`/`cell_h` and
    /// given to every terminal (server and mirror use the same value to size images).
    pub(crate) fn cell_px(&self) -> Option<(u16, u16)> {
        self.r.as_ref().map(|r| {
            let c = r.glyphs.fonts.cell;
            (
                c.w.round().clamp(1.0, 1024.0) as u16,
                c.h.round().clamp(1.0, 1024.0) as u16,
            )
        })
    }

    pub(crate) fn reload_fonts(&mut self) {
        let old_cell = self.cell_px();
        let px = self.font_px();
        let family = self
            .state
            .config
            .as_ref()
            .map(|c| c.font.family.clone())
            .unwrap_or_else(|| "Menlo".into());
        let fallback = self.font_fallback();
        if let Some(r) = &mut self.r {
            r.glyphs.fonts = Fonts::new(&family, px, self.db.clone());
            let missing = r.glyphs.fonts.set_fallback_families(&fallback);
            if !missing.is_empty() {
                eprintln!(
                    "ladybird: font.fallback: not installed: {}",
                    missing.join(", ")
                );
            }
            if let Some(c) = &self.state.config {
                r.glyphs.fonts.apply_settings(&c.settings);
            }
            r.set_scale_factor(self.state.scale);
            r.glyphs.clear();
        }
        let cell = self.cell_px();
        for (k, p) in self.panes.iter_mut() {
            p.invalidate();
            if let Some((w, h)) = cell {
                p.term.lock().set_cell_pixels(w, h);
                // Same grid but a new cell size still needs a pane.resize for the server.
                if old_cell != cell {
                    self.force_resize.insert(k.clone());
                }
            }
        }
        self.layout_tab = None;
        self.redraw();
    }

    /// `font.fallback` families (settings.font_fallback), tried before the built-in fallbacks.
    pub(crate) fn font_fallback(&self) -> Vec<String> {
        self.state
            .config
            .as_ref()
            .and_then(|c| c.settings.get("font_fallback"))
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(crate) fn focused_key(&self) -> Option<PaneKey> {
        self.state
            .focus
            .as_ref()
            .map(|f| (f.server.clone(), f.pane.clone()))
    }

    pub(crate) fn focused_tab(&self) -> Option<&Tab> {
        let f = self.state.focus.as_ref()?;
        let sv = self.state.servers.get(&f.server)?;
        sv.sessions
            .iter()
            .find(|s| s.id == f.session)?
            .tabs
            .iter()
            .find(|t| t.id == f.tab)
    }

    pub(crate) fn view_style(&mut self) -> ViewStyle {
        let t = self.chrome.theme(&self.state);
        ViewStyle {
            selection: t.selection.0,
            search_match: t.search_match.0,
            search_current: t.search_current.0,
            cursor: t.cursor.0,
            cursor_text: t.cursor_text.0,
            link: t.link.0,
            failed: t.gutter_failed.0,
            pad_x: self.pads().0,
            pad_y: self.pads().1,
        }
    }

    /// Visible panes of the focused tab (respecting zoom).
    fn visible_panes(&self) -> Vec<PaneKey> {
        let Some(f) = &self.state.focus else {
            return Vec::new();
        };
        self.layout
            .panes
            .iter()
            .map(|p| (f.server.clone(), p.pane.clone()))
            .collect()
    }

    /// Lay out the focused tab, size panes, attach visible / detach hidden ones.
    fn sync_layout(&mut self) {
        let Some(r) = &self.r else { return };
        let (w, h) = r.size();
        let s = self.scale();
        let win = Rect::new(0.0, 0.0, w as f32 / s, h as f32 / s);
        self.chrome_layout = self.chrome.layout(win, &self.state);
        let ws = self.chrome_layout.workspace;
        let area = Rect::new(
            (ws.x * s).round(),
            (ws.y * s).round(),
            (ws.w * s).round(),
            (ws.h * s).round(),
        );
        let div = s.round().max(1.0);
        self.layout = match self.focused_tab() {
            Some(tab) => layout::compute(tab, area, div, (4.0 * s).round()),
            None => Layout::default(),
        };
        let cell = r.glyphs.fonts.cell;
        let st = self.view_style();
        let now = Instant::now();
        let visible: HashSet<PaneKey> = self.visible_panes().into_iter().collect();
        let server = self
            .state
            .focus
            .as_ref()
            .map(|f| f.server.clone())
            .unwrap_or_default();
        self.unpark(&visible);
        let mut lacking = Vec::new();
        for pr in &self.layout.panes {
            let key = (server.clone(), pr.pane.clone());
            let (cols, rows) = layout::grid(pr.rect, cell.w, cell.h, st.pad_x, st.pad_y);
            if let Some(v) = self.panes.get_mut(&key) {
                v.rect = pr.rect;
                let forced = self.force_resize.remove(&key);
                if v.resize(cols, rows) || forced {
                    self.resize_pending
                        .insert(key.clone(), ((cols, rows), now + Duration::from_millis(40)));
                }
            }
            let has = self.panes.get(&key).is_some_and(|v| !v.stale);
            if !has && !self.attaching.contains(&key) && self.server_online(&key.0) {
                lacking.push((key, (cols, rows)));
            }
        }
        for (key, grid) in lacking {
            self.attach(key, grid);
        }
        // Detach panes that are no longer visible. One whose answer is on its way waits for it.
        let hidden: Vec<PaneKey> = self
            .panes
            .keys()
            .filter(|k| !visible.contains(*k) && !self.attaching.contains(*k))
            .cloned()
            .collect();
        for k in hidden {
            self.hide(k);
        }
        // Focused pane rect for the chrome (search field).
        self.state.focused_pane_rect = self.focused_key().and_then(|(_, p)| {
            self.layout
                .panes
                .iter()
                .find(|r| r.pane == p)
                .map(|r| Rect::new(r.rect.x / s, r.rect.y / s, r.rect.w / s, r.rect.h / s))
        });
        self.presence_focus();
    }

    pub(crate) fn server_online(&self, s: &str) -> bool {
        self.state
            .servers
            .get(s)
            .is_some_and(|v| v.conn == Conn::Online)
    }

    fn flush_resizes(&mut self, now: Instant) {
        let due: Vec<PaneKey> = self
            .resize_pending
            .iter()
            .filter(|(_, (_, t))| *t <= now)
            .map(|(k, _)| k.clone())
            .collect();
        for k in due {
            if let Some((grid, _)) = self.resize_pending.remove(&k) {
                self.send_size(&k, grid);
            }
        }
    }

    fn send_size(&mut self, k: &PaneKey, (cols, rows): (u16, u16)) {
        let mut req = serde_json::json!({ "target": k.1, "cols": cols, "rows": rows });
        if let Some((w, h)) = self.cell_px() {
            req["cell_w"] = w.into();
            req["cell_h"] = h.into();
        }
        let id = self.net.call(&k.0, "pane.resize", req);
        self.calls.insert(id, Pending::Quiet);
    }

    fn cursor_blink_enabled(&self) -> bool {
        self.setting_on("cursor_blink", false) && !self.state.reduce_motion
    }

    /// Build every batch and present.
    fn frame(&mut self) {
        let t_start = Instant::now();
        self.needs_redraw = false;
        self.apply_locale();
        self.parse.urgent = false;
        self.state.now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        self.ui_in.time = self.t0.elapsed().as_secs_f64();
        self.ui_in.mouse = (self.mouse.0 / self.scale(), self.mouse.1 / self.scale());
        // A key has those of its press.
        if self.ui_in.keys.is_empty() {
            self.ui_in.mods = self.ui_mods();
        }
        self.sync_layout();
        let st = self.view_style();
        let ligatures = self
            .state
            .config
            .as_ref()
            .and_then(|c| c.settings.get("font_ligatures"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        // text.bidi: "implicit" (default) reorders right-to-left text for display, "off" never.
        let bidi = self
            .state
            .config
            .as_ref()
            .and_then(|c| c.settings.get("text_bidi"))
            .and_then(|v| v.as_str())
            != Some("off");
        let predict = self.predict_mode();
        let resolved = self.chrome.theme(&self.state).clone();
        let focus_key = self.focused_key();
        let now = Instant::now();
        self.card_makes_way();
        let Some(mut r) = self.r.take() else { return };
        // Panes.
        let mut held = false;
        // A gliding cursor (setting cursor_smooth) asks for frames only while it moves.
        let mut gliding = false;
        let smooth = self
            .state
            .config
            .as_ref()
            .and_then(|c| c.settings.get("cursor_smooth"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            && !self.state.reduce_motion;
        let blink = self.cursor_blink_enabled() && self.focused_window;
        let cursor_on = !blink || self.blink_on;
        let block_settings = self.block_settings();
        let now_ms = lb_term::unix_ms();
        let mut block_info = None;
        let mut block_tick = false;
        // Animated images (graphics2): only on-screen ones move; none = no wakeups.
        let anim_mode = if self.state.reduce_motion {
            crate::render::image::AnimMode::Off
        } else {
            crate::render::image::AnimMode::from_setting(self.setting("graphics_animation"))
        };
        let anim_now = self.t0.elapsed().as_millis() as u64;
        let mut anim_next: Option<u64> = None;
        // Predicted echo that gets no answer goes away by itself (term/predict.rs).
        let mut predict_at: Option<Instant> = None;
        // Rows scrolling by pixels: their next frame, none at rest.
        let mut scroll_at: Option<Instant> = None;
        let order = self.visible_panes();
        r.glyphs.ui_ligatures = ligatures || r.glyphs.fonts.features_shape_runs();
        for key in &order {
            if let Some(v) = self.panes.get_mut(key) {
                // One short lock per pane per frame. If its parse thread holds it past
                // FRAME_LOCK_WAIT (preempted mid-chunk), keep the pane's last rows this frame
                // rather than stall the others (and the echo of a key).
                let handle = v.term.clone_handle();
                let Some(mut t) = handle.try_lock_for(parse::FRAME_LOCK_WAIT) else {
                    held = true;
                    continue;
                };
                if v.holding_sync(t.in_sync_update(), now) {
                    held = true;
                    continue;
                }
                let focused = Some(key) == focus_key.as_ref() && self.focused_window;
                // Command blocks: folds (view map), then marks/header (drawn in the over
                // layer, app/blocks.rs) and the focused pane's status line.
                // Smooth scrolling (term/scroll.rs) before anything reads the rows.
                let cell_h = r.glyphs.fonts.cell.h;
                let still = self.state.reduce_motion
                    || self.hints.is_some()
                    || self.copy.as_ref().is_some_and(|c| c.key == *key);
                if let Some(due) = v.glide(&mut t, cell_h, still, now, self.frame_interval) {
                    scroll_at = Some(scroll_at.map_or(due, |x: Instant| x.min(due)));
                }
                v.blocks.prepare(&mut t, &block_settings, now_ms);
                if Some(key) == focus_key.as_ref() {
                    block_info = Some(blocks::info(&t, now_ms));
                }
                block_tick |= v.blocks.deco.ticking;
                v.set_ligatures(ligatures || r.glyphs.fonts.features_shape_runs());
                v.set_cursor_smooth(smooth);
                v.set_bidi(bidi);
                v.predict.configure(predict, self.state.link_of(&key.0));
                v.predict.update(&t, now);
                if let Some(d) = v.predict.deadline() {
                    predict_at = Some(predict_at.map_or(d, |p: Instant| p.min(d)));
                }
                v.build_with(&mut t, &mut r.glyphs, &st, focused, cursor_on, &[]);
                gliding |= v.cursor_animating();
                let cell = r.glyphs.fonts.cell;
                if let Some(due) =
                    crate::render::image::animate(&mut t, anim_mode, self.focused_window, anim_now)
                {
                    anim_next = Some(anim_next.map_or(due, |n| n.min(due)));
                }
                v.build_images_with(&mut t, &mut r.images, &cell, &st);
            }
        }
        // The image atlas filled up and was cleared while building a later pane: the quads of
        // earlier (or skipped) panes point at stale texels. Rebuild them; drop what still
        // cannot be (better no image than another image's pixels).
        {
            let cell = r.glyphs.fonts.cell;
            for pass in 0..3 {
                let atlas_gen = r.images.generation;
                let mut again = false;
                for key in &order {
                    let Some(v) = self.panes.get_mut(key) else {
                        continue;
                    };
                    if !v.images_stale(atlas_gen) {
                        continue;
                    }
                    let handle = v.term.clone_handle();
                    match handle.try_lock_for(parse::FRAME_LOCK_WAIT) {
                        Some(mut t) if pass < 2 => {
                            v.rebuild_images_with(&mut t, &mut r.images, &cell, &st);
                            again |= r.images.generation != atlas_gen;
                        }
                        _ => v.drop_images(),
                    }
                }
                if !again {
                    break;
                }
            }
        }
        if let Some(due) = anim_next {
            let t = self.t0 + Duration::from_millis(due);
            self.redraw_at = Some(self.redraw_at.map_or(t, |x| x.min(t)));
        }
        if let Some(bi) = block_info {
            self.state.block_info = bi;
        }
        if block_tick {
            // A running command's time in the sticky header: once a second.
            let t = now + Duration::from_secs(1);
            self.redraw_at = Some(self.redraw_at.map_or(t, |x| x.min(t)));
        }
        // Core layer: placeholder, dividers, dimming, hints.
        let s = self.scale();
        self.core_batch.insts.clear();
        {
            let mut p = UiPainter::new(&mut r.glyphs, &mut self.core_batch.insts, s);
            let ws = self.chrome_layout.workspace;
            // Terminal background for the workspace (pane areas paint over it).
            p.rect(ws, 0.0, resolved.bg);
            for d in &self.layout.dividers {
                let rr = d.rect;
                p.rect(
                    Rect::new(rr.x / s, rr.y / s, rr.w / s, rr.h / s),
                    0.0,
                    resolved.hairline,
                );
            }
        }
        // Dimming of inactive panes and hints go on top of the panes.
        let mut over = std::mem::take(&mut self.over_batch.insts);
        over.clear();
        let cell = r.glyphs.fonts.cell;
        {
            let mut p = UiPainter::new(&mut r.glyphs, &mut over, s);
            // Command-block marks, fold rows and sticky headers (under the dimming).
            self.draw_blocks(&mut p, &resolved, (cell.w, cell.h), focus_key.as_ref());
            if self.layout.panes.len() > 1 {
                for pr in &self.layout.panes {
                    let key = (
                        focus_key.as_ref().map(|k| k.0.clone()).unwrap_or_default(),
                        pr.pane.clone(),
                    );
                    if Some(&key) != focus_key.as_ref() {
                        let rr = pr.rect;
                        p.rect(
                            Rect::new(rr.x / s, rr.y / s, rr.w / s, rr.h / s),
                            0.0,
                            crate::theme::with_alpha(resolved.bg, 0.28),
                        );
                    }
                }
            }
            if let Some(pr) = focus_key
                .as_ref()
                .and_then(|k| self.state.presence.get(&k.0))
            {
                for r in &self.layout.panes {
                    let rr = Rect::new(r.rect.x / s, r.rect.y / s, r.rect.w / s, r.rect.h / s);
                    crate::chrome::presence::draw(&mut p, &resolved, rr, &r.pane, pr);
                }
            }
            self.draw_hints(&mut p, cell, &resolved);
            self.draw_copy_mode(&mut p, cell, &resolved);
        }
        self.over_batch.insts = over;
        // Chrome.
        self.chrome_batch.insts.clear();
        let intents = {
            let mut p = UiPainter::new(&mut r.glyphs, &mut self.chrome_batch.insts, s);
            let l = self.chrome_layout;
            self.chrome.empty.hold = self.copy.is_some() || self.hints.is_some();
            self.chrome.empty.notice = self.chrome.toast.rect();
            self.chrome.draw(&mut p, &self.ui_in, &self.state, &l)
        };
        self.core_batch.mark_all();
        self.over_batch.mark_all();
        self.chrome_batch.mark_all();
        let clear = resolved.chrome_bg.0;
        {
            let visible: HashSet<&PaneKey> = order.iter().collect();
            let mut list: Vec<&mut Batch> = Vec::with_capacity(order.len() + 3);
            list.push(&mut self.core_batch);
            for (k, v) in self.panes.iter_mut() {
                if visible.contains(k) {
                    list.push(&mut v.batch);
                }
            }
            list.push(&mut self.over_batch);
            list.push(&mut self.chrome_batch);
            let stats = r.render(clear, &mut list);
            if self.trace.on {
                self.trace.frames += 1;
                self.trace.frame_count += 1;
                let us = t_start.elapsed().as_micros() as u64;
                self.trace.frame_us = us;
                if self.trace.echoed
                    && let Some(k) = self.trace.key_at.take()
                {
                    self.trace.echoed = false;
                    eprintln!("lb-trace key->echo->present {} us", k.elapsed().as_micros());
                }
                if self.trace.verbose {
                    eprintln!(
                        "lb-trace frame {} us (gpu-submit {} us) up {} B inst {}",
                        us, stats.cpu_us, stats.uploaded_bytes, stats.instances
                    );
                }
            }
        }
        self.r = Some(r);
        if self.first_frame {
            self.first_frame = false;
            crate::timing::mark("first-frame-submitted@");
            // The menu bar is built on the next event-loop turn, after this frame is
            // presented (it is not needed to draw, and building it costs a few ms).
            #[cfg(target_os = "macos")]
            let _ = self.proxy.send_event(UserEvent::BuildMenu);
            if self.trace.on || std::env::var_os("LADYBIRD_STARTUP").is_some() {
                eprintln!(
                    "lb-trace first-frame {} ms",
                    self.t0.elapsed().as_secs_f64() * 1000.0
                );
            }
        }
        // What was clicked or typed can change a surface after it was drawn: the next frame shows it.
        let acted = self.ui_in.acted();
        // Per-frame input edges are consumed.
        self.ui_in.clicked = false;
        self.ui_in.double = false;
        self.ui_in.released = false;
        self.ui_in.right_clicked = false;
        self.ui_in.scroll = 0.0;
        self.ui_in.scroll_x = 0.0;
        let more = self.ui_next();
        // A RedrawIn alone schedules a later frame; only real intents redraw at once (otherwise
        // a 10 fps status animation turned into continuous 60 fps frames).
        let had = acted || intents.iter().any(|i| !matches!(i, Intent::RedrawIn(_)));
        for i in intents {
            self.intent(i);
        }
        self.review_requests();
        if had || more {
            self.redraw();
        }
        if held || gliding {
            self.redraw_at = Some(self.redraw_at.map_or(now + Duration::from_millis(16), |t| {
                t.min(now + Duration::from_millis(16))
            }));
        }
        if let Some(t) = scroll_at {
            self.redraw_at = Some(self.redraw_at.map_or(t, |x| x.min(t)));
        }
        if let Some(t) = predict_at {
            self.redraw_at = Some(self.redraw_at.map_or(t, |x| x.min(t)));
        }
        self.ime_area();
        if let Some(s) = self.chrome.toast.say.take() {
            self.say(s);
        }
        self.a11y_frame();
        // The frame can have closed what was typed into.
        self.settle_typing();
    }

    /// Where the input method shows its candidates: at the caret of the field being typed in,
    /// else at the pane's cursor.
    fn ime_area(&self) {
        if let Some(w) = &self.window
            && self.chrome.wants_keyboard(&self.state)
        {
            if let Some(c) = self.chrome.caret() {
                let s = self.scale() as f64;
                w.set_ime_cursor_area(
                    PhysicalPosition::new(c.x as f64 * s, c.y as f64 * s),
                    PhysicalSize::new((c.w as f64 * s).max(1.0), c.h as f64 * s),
                );
            }
            return;
        }
        let (Some(w), Some(r), Some(key)) = (&self.window, &self.r, self.focused_key()) else {
            return;
        };
        let Some(v) = self.panes.get(&key) else {
            return;
        };
        let mut cur = v.term.lock().cursor();
        if let Some(p) = &v.predicted {
            (cur.row, cur.col) = (Some(p.row), p.cursor);
        }
        let Some(row) = cur.row else { return };
        let (st_pad, pad_y) = self.pads();
        let cell = r.glyphs.fonts.cell;
        let x = v.rect.x + st_pad + cur.col as f32 * cell.w;
        let y = v.rect.y + pad_y + v.shift + row as f32 * cell.h;
        w.set_ime_cursor_area(
            PhysicalPosition::new(x as f64, y as f64),
            PhysicalSize::new(cell.w as f64, cell.h as f64),
        );
    }

    /// Process queued net events within a time budget so input stays responsive under floods.
    /// Drain net events and feed terminals for up to 8 ms, at most once per event-loop turn, so
    /// `about_to_wait` always gets to draw a frame (at the display rate) between slices even
    /// during an output flood. Leftovers are picked up next turn (ControlFlow::Poll).
    fn pump(&mut self) {
        // Parse threads report here (their wake is a UserEvent::Wake too): cheap, every time.
        self.collect_parsed();
        if self.pumped {
            // Already pumped this turn: come back next turn (the net layer will not wake again
            // for data it already signalled).
            self.pump_again = true;
            return;
        }
        self.pumped = true;
        self.pump_again = false;
        // Parsers far behind: leave output in the net queue so its backpressure reaches the
        // server. A parser wakes us again when it finishes a message.
        if self.parse_held() > parse::HELD_LIMIT {
            return;
        }
        let mut buf = Vec::new();
        self.net.drain(&mut buf);
        self.backlog.extend(buf);
        let t0 = Instant::now();
        let deadline = t0 + Duration::from_millis(8);
        const SLICE: usize = 128 * 1024;
        'events: while let Some(ev) = self.backlog.pop_front() {
            match ev {
                // A parse thread takes it whole (no slicing, no copy, no parsing here).
                NetEvent::Output { server, pane, data } if self.threaded(&server, pane) => {
                    self.trace.out_bytes += data.len() as u64;
                    self.trace.out_events += 1;
                    self.output_owned(&server, pane, data, false);
                }
                // Feed big output in slices so one huge chunk can't hold the next frame back.
                NetEvent::Output {
                    server,
                    pane,
                    mut data,
                } if data.len() > SLICE => {
                    let mut off = 0;
                    while off < data.len() {
                        let end = (off + SLICE).min(data.len());
                        self.trace.out_bytes += (end - off) as u64;
                        self.output(&server, pane, &data[off..end], false);
                        off = end;
                        if off < data.len() && Instant::now() > deadline {
                            data.drain(..off);
                            self.backlog
                                .push_front(NetEvent::Output { server, pane, data });
                            break 'events;
                        }
                    }
                    self.trace.out_events += 1;
                }
                ev => self.net_event(ev),
            }
            if Instant::now() > deadline {
                break;
            }
        }
        if self.trace.on {
            self.trace.feed_us += t0.elapsed().as_micros() as u64;
            let now = Instant::now();
            let last = *self.trace.last_report.get_or_insert(now);
            if now.duration_since(last) >= Duration::from_secs(1) {
                let t = &mut self.trace;
                eprintln!(
                    "lb-trace 1s: {} KB in {} chunks, {} snapshots, pump {} ms, {} frames, backlog {}",
                    t.out_bytes / 1024,
                    t.out_events,
                    t.snapshots,
                    t.feed_us / 1000,
                    t.frame_count,
                    self.backlog.len()
                );
                t.out_bytes = 0;
                t.out_events = 0;
                t.snapshots = 0;
                t.feed_us = 0;
                t.frame_count = 0;
                t.last_report = Some(now);
            }
        }
    }

    fn sched(&self) -> sched::Sched {
        sched::Sched::with_state(self.blink_on, self.blink_at, self.last_input)
    }

    fn apply_sched(&mut self, s: sched::Sched) {
        self.blink_on = s.blink_on;
        self.blink_at = s.blink_at;
        self.last_input = s.last_input;
    }

    fn sched_inputs(&self) -> sched::Inputs {
        sched::Inputs {
            focused_window: self.focused_window,
            blink_enabled: self.cursor_blink_enabled(),
            cursor_blinks: self.cursor_blinks(),
            redraw_at: self.redraw_at,
            send_at: {
                let sizes = self.resize_pending.values().map(|(_, t)| *t);
                sizes.chain(self.lines.at).min()
            },
            paste_pending: !self.paste_queue.is_empty(),
            pump_pending: !self.backlog.is_empty() || self.pump_again,
            search_running: self
                .panes
                .values()
                .any(|p| p.search.as_ref().is_some_and(|s| !s.search.is_done())),
        }
    }

    fn next_deadline(&self, now: Instant) -> Option<Instant> {
        let timers = self.sched().next_deadline(now, &self.sched_inputs());
        // Nobody may go on with a sequence: the next key is text again when its time is over.
        [timers, self.keys.deadline()].into_iter().flatten().min()
    }

    fn cursor_blinks(&self) -> bool {
        self.focused_key()
            .and_then(|k| self.panes.get(&k))
            .is_some_and(|v| {
                let c = v.term.lock().cursor();
                c.visible && c.row.is_some()
            })
    }

    fn create_window(&mut self, el: &ActiveEventLoop) -> anyhow::Result<()> {
        let mut attrs = Window::default_attributes()
            .with_title("Ladybird")
            .with_inner_size(LogicalSize::new(960.0, 620.0))
            .with_min_inner_size(LogicalSize::new(360.0, 200.0))
            // Shown right after the accessibility adapter is attached (AccessKit's rule).
            .with_visible(false);
        #[cfg(target_os = "macos")]
        {
            use winit::platform::macos::WindowAttributesExtMacOS;
            attrs = attrs
                .with_titlebar_transparent(true)
                .with_fullsize_content_view(true)
                .with_title_hidden(true);
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            attrs = linux::window_attributes(attrs);
        }
        #[cfg(windows)]
        let _ = &mut attrs;
        let tr = self.trace.on || std::env::var_os("LADYBIRD_STARTUP").is_some();
        let tw = Instant::now();
        let window = Arc::new(el.create_window(attrs)?);
        #[cfg_attr(not(test), allow(irrefutable_let_patterns))]
        if let Proxy::Loop(p) = &self.proxy {
            self.a11y.attach(el, &window, p.clone());
        }
        window.set_visible(true);
        crate::timing::mark("window-created@");
        if tr {
            eprintln!(
                "lb-trace window {:.1} ms (since start {:.1} ms)",
                tw.elapsed().as_secs_f64() * 1e3,
                self.t0.elapsed().as_secs_f64() * 1e3
            );
        }
        self.state.scale = window.scale_factor() as f32;
        let px = self.font_px();
        let tf = Instant::now();
        let fonts = Fonts::new("Menlo", px, self.db.clone());
        crate::timing::phase("fonts", tf.elapsed());
        if tr {
            eprintln!("lb-trace fonts {:.1} ms", tf.elapsed().as_secs_f64() * 1e3);
        }
        let tg = Instant::now();
        let r = Renderer::new(window.clone(), fonts);
        #[cfg(all(unix, not(target_os = "macos")))]
        let r = r.map_err(|e| {
            e.context(
                "it needs a graphics driver for Vulkan or OpenGL; on Debian, Ubuntu and Fedora the \
                 package mesa-vulkan-drivers has one for every computer",
            )
        });
        let mut r = r?;
        r.set_scale_factor(self.state.scale);
        if tr {
            eprintln!("lb-trace gpu {:.1} ms", tg.elapsed().as_secs_f64() * 1e3);
        }
        if self.trace.on {
            eprintln!("lb-trace present-mode {:?}", r.present_mode);
        }
        // Always pace: at most one frame per display refresh, so output floods spend the main
        // thread on parsing instead of on frames (and never block on drawable acquisition).
        self.paced = true;
        let hz = window
            .current_monitor()
            .and_then(|m| m.refresh_rate_millihertz())
            .unwrap_or(60_000)
            .max(30_000);
        self.frame_interval = Duration::from_micros(1_000_000_000 / hz as u64);
        self.r = Some(r);
        self.system_dark = window.theme().map(|t| t == winit::window::Theme::Dark);
        self.first_look();
        self.window = Some(window);
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            use winit::platform::x11::ActiveEventLoopExtX11;
            self.method_stays = el.is_x11();
        }
        self.tell_window();
        self.read_system_a11y();
        self.apply_locale();
        #[cfg(target_os = "macos")]
        {
            self.install_menu();
            if let Some(w) = &self.window {
                macos::watch_keys(w);
                macos::place_traffic_lights(w, TITLEBAR_H, 14.0);
            }
        }
        self.redraw();
        Ok(())
    }

    fn tab_of<'a>(&'a self, server: &str, tab: &str) -> Option<&'a Tab> {
        self.state
            .servers
            .get(server)?
            .sessions
            .iter()
            .flat_map(|s| s.tabs.iter())
            .find(|t| t.id == tab)
    }

    pub(crate) fn first_pane(node: &Node) -> Option<&str> {
        match node {
            Node::Pane { pane } => Some(pane),
            Node::Split { children, .. } => children.iter().find_map(Self::first_pane),
        }
    }

    /// Keep focus valid after a state change: follow the server's active tab / pane.
    pub(crate) fn fix_focus(&mut self) {
        let mut want: Option<Focus> = None;
        if let Some(f) = &self.state.focus
            && let Some(sv) = self.state.servers.get(&f.server)
            && let Some(sess) = sv.sessions.iter().find(|s| s.id == f.session)
        {
            let tab_id = sess.active_tab.clone().unwrap_or_else(|| f.tab.clone());
            let tab = sess
                .tabs
                .iter()
                .find(|t| t.id == tab_id)
                .or_else(|| sess.tabs.first());
            if let Some(t) = tab {
                let pane = t
                    .active_pane
                    .clone()
                    .or_else(|| Self::first_pane(&t.layout).map(str::to_string))
                    .unwrap_or_default();
                want = Some(Focus {
                    server: f.server.clone(),
                    session: sess.id.clone(),
                    tab: t.id.clone(),
                    pane,
                });
            }
        }
        if want.is_none() {
            // First online server with a session.
            for (sid, sv) in &self.state.servers {
                if let Some(sess) = sv.sessions.first() {
                    let tab = sess
                        .active_tab
                        .as_ref()
                        .and_then(|a| sess.tabs.iter().find(|t| &t.id == a))
                        .or_else(|| sess.tabs.first());
                    if let Some(t) = tab {
                        let pane = t
                            .active_pane
                            .clone()
                            .or_else(|| Self::first_pane(&t.layout).map(str::to_string))
                            .unwrap_or_default();
                        want = Some(Focus {
                            server: sid.clone(),
                            session: sess.id.clone(),
                            tab: t.id.clone(),
                            pane,
                        });
                        break;
                    }
                }
            }
        }
        if want != self.state.focus {
            self.state.focus = want;
            self.layout_tab = None;
            self.blink_on = true;
            self.blink_at = Instant::now();
        }
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn new_events(&mut self, _el: &ActiveEventLoop, cause: StartCause) {
        // Timers are checked on every wake, not only ResumeTimeReached: when a deadline is
        // already due we run with ControlFlow::Poll, whose wakes report StartCause::Poll.
        if !self.backlog.is_empty() || self.pump_again {
            self.pump();
        }
        if !matches!(cause, StartCause::Init) {
            self.on_timers();
        }
    }

    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_none()
            && let Err(e) = self.create_window(el)
        {
            #[cfg(all(unix, not(target_os = "macos")))]
            linux::again_under_x11(el);
            self.no_window = Some(e.context("cannot open a window"));
            el.exit();
        }
    }

    fn user_event(&mut self, _el: &ActiveEventLoop, ev: UserEvent) {
        self.on_user_event(ev);
    }

    fn window_event(&mut self, _el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        self.on_window_event(event);
    }

    /// Under X11 only the keyboard itself tells which keys the input method takes.
    fn device_event(&mut self, _el: &ActiveEventLoop, _id: DeviceId, event: DeviceEvent) {
        if let DeviceEvent::Key(key) = event
            && key.state == ElementState::Pressed
        {
            self.went_down(key.physical_key);
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        self.pumped = false;
        self.collect_parsed();
        let now = Instant::now();
        self.flush_resizes(now);
        self.pump_paste();
        self.search_tick();
        if self.needs_redraw && self.window.is_some() {
            self.draw_when_due(now);
        }
        let now = Instant::now();
        match self.next_deadline(now) {
            Some(t) if t <= now => el.set_control_flow(ControlFlow::Poll),
            Some(t) => el.set_control_flow(ControlFlow::WaitUntil(t)),
            None => el.set_control_flow(ControlFlow::Wait),
        }
        // Decided in the frame just drawn (a click on Quit, the action).
        if self.quit {
            el.exit();
        }
    }
}

impl App {
    /// The timers that are due.
    fn on_timers(&mut self) {
        let now = Instant::now();
        let inputs = self.sched_inputs();
        let mut sched = self.sched();
        let wake = sched.on_wake(now, &inputs);
        self.apply_sched(sched);
        if wake.clear_redraw_at {
            self.redraw_at = None;
        }
        if wake.should_redraw() {
            self.redraw();
        }
        // A sequence that nobody went on with is over.
        self.settle_typing();
    }

    /// The frame that was asked for, or a time for it: not more of them than the display shows, and
    /// few while nobody sees the window.
    fn draw_when_due(&mut self, now: Instant) {
        let hidden = self.occluded;
        let every = if hidden {
            HIDDEN_FRAME
        } else {
            self.frame_interval
        };
        let due = self.last_frame + every;
        // An echo of a key just sent skips the pacing slot (once per interval).
        let early = !hidden && now < due && self.parse.early_frame_ok(now, self.frame_interval);
        if (self.paced || hidden) && now < due && !early {
            // At most one frame per display refresh; the rest coalesce into it.
            self.redraw_at = Some(self.redraw_at.map_or(due, |t| t.min(due)));
        } else {
            if self.redraw_at.is_some_and(|t| t <= now) {
                self.redraw_at = None;
            }
            self.last_frame = now;
            self.frame();
        }
    }

    fn on_user_event(&mut self, ev: UserEvent) {
        match ev {
            UserEvent::Wake => self.pump(),
            UserEvent::Review => {
                if self.state.overlays.review {
                    self.redraw();
                }
            }
            UserEvent::FontDb(db) => {
                self.db = Some(db.clone());
                self.state.fonts = Arc::new(font_names(&db));
                let family = self.state.config.as_ref().map(|c| c.font.family.clone());
                let fallback = self.font_fallback();
                if let Some(r) = &mut self.r {
                    // `set_db` reloads the current family; a second reload is only needed
                    // when the config names another one (it used to run twice every start).
                    r.glyphs.fonts.set_db(db);
                    if let Some(f) = family.filter(|f| *f != r.glyphs.fonts.family) {
                        let px = r.glyphs.fonts.size;
                        r.glyphs.fonts.reload(&f, px);
                    }
                    r.glyphs.fonts.set_fallback_families(&fallback);
                    if let Some(c) = &self.state.config {
                        r.glyphs.fonts.apply_settings(&c.settings);
                    }
                    r.glyphs.clear();
                }
                for p in self.panes.values_mut() {
                    p.invalidate();
                }
                self.layout_tab = None;
                self.redraw();
            }
            UserEvent::Menu(action) => self.menu_action(&action),
            UserEvent::A11y(e) => self.a11y_event(e),
            UserEvent::Ai(generation, m) => self.ai_event(generation, m),
            UserEvent::BuildMenu => {
                #[cfg(target_os = "macos")]
                {
                    let t = Instant::now();
                    self.install_menu();
                    crate::timing::phase("menu-build", t.elapsed());
                    crate::timing::mark("menu-built@");
                }
            }
            UserEvent::Checked(path, exists, open) => {
                self.exists.insert(path.clone(), exists);
                if open && exists {
                    self.open_file(&path, None, None);
                }
                self.redraw();
            }
        }
        self.settle_typing();
    }

    fn on_window_event(&mut self, event: WindowEvent) {
        if let Some(w) = &self.window {
            self.a11y.process_event(w, &event);
        }
        match event {
            WindowEvent::CloseRequested => self.request_quit(),
            WindowEvent::RedrawRequested => {
                // AppKit asked (expose, resize, occlusion): draw now.
                self.last_frame = Instant::now();
                self.frame();
            }
            WindowEvent::Resized(size) => {
                if let Some(r) = &mut self.r {
                    r.resize(size.width, size.height);
                }
                #[cfg(target_os = "macos")]
                if let Some(w) = &self.window {
                    macos::place_traffic_lights(w, TITLEBAR_H, 14.0);
                }
                self.layout_tab = None;
                self.redraw();
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.state.scale = scale_factor as f32;
                self.reload_fonts();
            }
            WindowEvent::Occluded(hidden) => {
                self.occluded = hidden;
                if !hidden {
                    // What changed meanwhile, at once.
                    let now = Instant::now();
                    self.last_frame = now.checked_sub(HIDDEN_FRAME).unwrap_or(now);
                    self.redraw();
                }
            }
            WindowEvent::Focused(f) => {
                self.focused_window = f;
                if f {
                    self.read_system_a11y();
                    // It has put away what it was composing when the window lost the focus.
                    self.hand = hand::Hand::default();
                    // Somebody looks. X11 keeps the hint of `native_notify` until it is taken back.
                    #[cfg(not(target_os = "macos"))]
                    if let Some(w) = &self.window {
                        w.request_user_attention(None);
                    }
                } else if self.composing.is_some() {
                    // As in every other window: the syllable stays here.
                    self.end_composition();
                } else if cfg!(target_os = "macos") {
                    // The input method was faster. winit would keep what it has marked.
                    self.forget_composition();
                }
                self.ack_focused();
                self.blink_on = true;
                self.blink_at = Instant::now();
                if let Some(k) = self.focused_key()
                    && let Some(v) = self.panes.get(&k)
                {
                    let mut out = Vec::new();
                    if lb_term::input::encode_focus(f, &v.term.lock().modes(), &mut out) {
                        self.net.input(&k.0, v.num, &out);
                    }
                }
                self.redraw();
            }
            WindowEvent::ModifiersChanged(m) => {
                self.mods = m.state();
                self.update_hover();
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic,
                ..
            } => {
                if !is_synthetic {
                    self.key_input(&event);
                }
            }
            WindowEvent::Ime(ime) => self.ime(ime),
            WindowEvent::CursorMoved { position, .. } => {
                self.mouse = (position.x as f32, position.y as f32);
                self.mouse_moved();
            }
            WindowEvent::CursorLeft { .. } => {
                self.chrome.in_pane = None;
            }
            WindowEvent::MouseInput { state, button, .. } => {
                self.mouse_button(state == ElementState::Pressed, button)
            }
            WindowEvent::MouseWheel { delta, .. } => self.wheel(delta),
            WindowEvent::DroppedFile(path) => self.dropped(path),
            WindowEvent::ThemeChanged(t) => {
                self.system_dark = Some(t == winit::window::Theme::Dark);
                self.pick_theme();
            }
            _ => {}
        }
        self.settle_typing();
    }
}

impl App {
    /// Setting `predictive_echo` (term/predict.rs).
    fn predict_mode(&self) -> crate::term::predict::Mode {
        crate::term::predict::Mode::from_setting(
            self.state
                .config
                .as_ref()
                .and_then(|c| c.settings.get("predictive_echo"))
                .and_then(|v| v.as_str()),
        )
    }

    /// Typed text (IME commit) to the focused pane.
    pub(crate) fn send_text(&mut self, text: &str) {
        if let Some(k) = self.focused_key() {
            self.send_text_to(&k, text);
        }
    }

    /// Typed text to a pane.
    pub(crate) fn send_text_to(&mut self, k: &PaneKey, text: &str) {
        if text.is_empty() {
            return;
        }
        if let Some(v) = self.panes.get_mut(k) {
            let now = Instant::now();
            {
                let mut t = v.term.lock();
                t.scroll_to_bottom();
                v.scroll.stop();
                v.predict.input(&t, text.as_bytes(), now);
            }
            let num = v.num;
            self.net.input(&k.0, num, text.as_bytes());
            self.note_key_sent(k, now);
            self.trace.key_at.get_or_insert(now);
        }
    }

    /// The searches' share of a turn of the loop, and that of the lines they may wait for.
    pub(crate) fn search_tick(&mut self) {
        self.lines_tick();
        self.find_all_tick();
        self.follow_search();
        self.step_searches();
        self.jump_tick();
    }

    /// Goes on with the searches of the panes. A finished one goes on when its pane prints something.
    fn step_searches(&mut self) {
        let mut changed = false;
        let focus = self.focused_key();
        let now = Instant::now();
        let mut wait: Option<Instant> = None;
        for (k, v) in self.panes.iter_mut() {
            let Some(s) = &mut v.search else { continue };
            // The older lines are on their way.
            let more = v.rest.missing() && v.blocks.search_scope.is_none();
            if s.search.is_done() {
                if Some(k) == focus.as_ref()
                    && let Some(sv) = &mut self.state.search
                    && sv.busy != more
                {
                    sv.busy = more;
                    changed = true;
                }
                // The output of one command block is what it was.
                let Some(due) = s.due().filter(|_| v.blocks.search_scope.is_none()) else {
                    continue;
                };
                if now < due {
                    wait = Some(wait.map_or(due, |w| w.min(due)));
                    continue;
                }
                s.renew(&v.term.lock(), now);
            }
            let done = s.step(&v.term.lock(), 4000);
            changed = true;
            let quiet = s.renewing();
            if done {
                s.finish(&mut v.term.lock());
            }
            if Some(k) == focus.as_ref()
                && let Some(sv) = &mut self.state.search
            {
                // What is new is counted when it is complete: the count never goes back meanwhile.
                if done || !quiet {
                    sv.total = s.search.count();
                    sv.current = s.current.map_or(0, |i| i + 1);
                    sv.busy = !done || more;
                }
            }
        }
        if let Some(t) = wait {
            self.redraw_at = Some(self.redraw_at.map_or(t, |x| x.min(t)));
        }
        if changed {
            self.redraw();
        }
    }
}

/// Font families for the picker in Settings: monospaced ones first, each group by name.
fn font_names(db: &fontdb::Database) -> Vec<crate::model::FontName> {
    let mut by_name: std::collections::BTreeMap<String, bool> = Default::default();
    for f in db.faces() {
        if let Some((name, _)) = f.families.first()
            // Hidden system families (".SF NS") are not for picking.
            && !name.starts_with('.')
        {
            *by_name.entry(name.clone()).or_default() |= f.monospaced;
        }
    }
    let mut v: Vec<crate::model::FontName> = by_name
        .into_iter()
        .map(|(name, mono)| crate::model::FontName { name, mono })
        .collect();
    v.sort_by_key(|f| (!f.mono, f.name.to_lowercase()));
    v
}
