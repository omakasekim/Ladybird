//! Agent awareness (v0.6, docs/attention.md): which panes wait on the user and why.
//!
//! Each pane keeps an [`Attn`] next to its [`StatusTracker`] (same lock). The parse turn only
//! stores the time of the last output and notes events; the attention state is derived when
//! something can have changed (an OSC 133 marker, a bell, a status change, a quiet deadline),
//! never per output chunk, and published as `Pane.attention` plus a `pane.attention` event.
//!
//! - `need`: approval (the tracker's agent prompt patterns, OSC 7501 blocked, OSC 7711 waiting, OSC 9/777),
//!   bell, input (a running OSC 133 command is quiet with a prompt-looking cursor line),
//!   stalled (a running command is quiet for `attention.stall_after`), prompt (a shell idle at
//!   its OSC 133 prompt).
//! - `unread`: the pane went quiet after work, or a command ended; `bell`; `finished` (exit
//!   code). Cleared by `attention.ack` or input.
//!
//! Which question it is that a pane waits with, is seen by the ticker ([`tick`]) once the screen has settled,
//! and kept in [`Standing`].

use crate::ask::{Keys, Look, Screen, Standing, cursor_asks};
use crate::pty::{PaneInner, PaneRt};
use crate::server::{Server, Tracked, now_s, tracked};
use crate::term::{StatusTracker, TermEvent, Terminal};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use lb_proto::model::{Agent, Attention, Need, StatusState};
use parking_lot::RwLock;
use serde_json::{Value, json};
use std::ops::Deref;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Settings `attention = { input_after, stall_after, patterns }` (seconds, list of strings).
#[derive(Clone, Debug, PartialEq)]
pub struct Cfg {
    /// Quiet time before a running command's cursor line is checked for an input prompt.
    pub input_after: Duration,
    /// Quiet time before a running command counts as stalled.
    pub stall_after: Duration,
    /// Extra "waiting" patterns for agent CLIs (lowercase substrings).
    pub patterns: Option<Arc<[String]>>,
    /// Bumped on every reload so panes re-apply `patterns`.
    pub generation: u64,
}

impl Default for Cfg {
    fn default() -> Self {
        Cfg {
            input_after: Duration::from_secs(2),
            stall_after: Duration::from_secs(30),
            patterns: None,
            generation: 0,
        }
    }
}

/// At most this many user patterns, each at most this long (they run on every settle).
const MAX_PATTERNS: usize = 64;
const MAX_PATTERN_LEN: usize = 200;

impl Cfg {
    /// Parse the `attention` table of the settings. Bad values fall back to the defaults.
    pub fn from_settings(settings: &Value, generation: u64) -> Cfg {
        let d = Cfg::default();
        let t = settings.get("attention").and_then(Value::as_object);
        let secs = |k: &str, def: Duration| {
            t.and_then(|t| t.get(k))
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite() && *v >= 0.1)
                .map_or(def, |v| Duration::from_secs_f64(v.min(86_400.0)))
        };
        let patterns: Vec<String> = t
            .and_then(|t| t.get("patterns"))
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.trim().to_lowercase())
                    .filter(|s| !s.is_empty() && s.len() <= MAX_PATTERN_LEN)
                    .take(MAX_PATTERNS)
                    .collect()
            })
            .unwrap_or_default();
        Cfg {
            input_after: secs("input_after", d.input_after),
            stall_after: secs("stall_after", d.stall_after),
            patterns: (!patterns.is_empty()).then(|| patterns.into()),
            generation,
        }
    }
}

/// Server-wide attention settings.
#[derive(Default)]
pub struct Shared {
    cfg: RwLock<Arc<Cfg>>,
    generation: AtomicU64,
}

impl Shared {
    pub fn get(&self) -> Arc<Cfg> {
        self.cfg.read().clone()
    }

    /// Re-read the settings (server start, config reload).
    pub fn reload(&self, settings: &Value) {
        let g = self.generation.fetch_add(1, Ordering::Relaxed) + 1;
        *self.cfg.write() = Arc::new(Cfg::from_settings(settings, g));
    }
}

/// How far the quiet-time checks of a running command got since its last output.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    serde::Serialize,
    serde::Deserialize,
)]
enum Quiet {
    #[default]
    Fresh,
    /// Cursor line checked after `input_after`.
    Input,
    /// `stall_after` passed.
    Stalled,
}

/// Per-pane attention state (lives in `PaneInner`, under the pane lock).
///
/// Serde: another server goes on with the pane (`handover`).
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Attn {
    /// The live state (events edit it directly).
    cur: Attention,
    /// What was published last (`update` reports a difference).
    published: Attention,
    #[serde(with = "lb_common::mono::opt")]
    last_output: Option<Instant>,
    quiet: Quiet,
    /// The cursor line looked like an input prompt at the `input_after` check.
    input_line: bool,
    /// Something was printed at that prompt, and nobody has typed: whether the program still waits there is
    /// seen a moment after this time.
    #[serde(with = "lb_common::mono::opt")]
    doubt: Option<Instant>,
    /// Something happened that may change `cur` (checked after the parse turn).
    dirty: bool,
    prev_state: Option<StatusState>,
    /// Going quiet is no news the next time: the pane replays its saved text, or an agent was only started.
    no_news: bool,
    exited: bool,
    /// Commands ended + process exits; `wait { fresh }` compares it.
    ends: u64,
    published_ends: u64,
    /// What the pane asks.
    pub question: Standing,
    /// There is news of that question which `cur` does not show.
    tell: bool,
    #[serde(skip)]
    cfg_gen: u64,
}

impl Attn {
    pub fn current(&self) -> &Attention {
        &self.cur
    }

    pub fn ends(&self) -> u64 {
        self.ends
    }

    /// The pane waits for an answer, not only for somebody to look.
    pub fn asks(&self) -> bool {
        takes_answer(self.cur.need)
    }

    /// Hot path: a few stores and compares per chunk.
    #[inline]
    pub fn on_output(&mut self, now: Instant, bytes: &[u8]) {
        self.last_output = Some(now);
        self.question.on_output(now, bytes);
        if self.quiet != Quiet::Fresh {
            if self.cur.need == Some(Need::Input) && self.question.stands() {
                self.doubt.get_or_insert(now);
                return;
            }
            self.quiet = Quiet::Fresh;
            self.input_line = false;
            self.dirty |= matches!(self.cur.need, Some(Need::Input | Need::Stalled));
        }
    }

    /// A terminal event of the parse turn (before the chunk's `on_output`).
    pub fn on_event(&mut self, ev: &TermEvent) {
        match ev {
            TermEvent::CommandStart { .. } => {
                self.no_news = false;
                self.cur.finished = None;
                self.quiet = Quiet::Fresh;
                self.question.clear();
                self.dirty = true;
            }
            TermEvent::Prompt => self.question.clear(),
            TermEvent::CommandEnd { exit_code, .. } => {
                self.question.clear();
                // What was stopped with ctrl+z has not finished, and the user has just seen it.
                if !lb_term::status::is_stopped(*exit_code) {
                    self.cur.finished = Some(exit_code.unwrap_or(0));
                    self.cur.unread = true;
                }
                self.ends += 1;
                self.dirty = true;
            }
            TermEvent::Bell => {
                self.cur.bell = true;
                self.dirty = true;
            }
            TermEvent::Notify { .. } => self.dirty = true,
            TermEvent::Status { state, .. } => self.on_status(*state),
            _ => {}
        }
    }

    /// The program said what it does (OSC 7501, OSC 7711, `status.set`).
    pub fn on_status(&mut self, state: StatusState) {
        if state != StatusState::Waiting {
            self.question.clear();
        }
        self.dirty = true;
    }

    /// The screen gets another size, and a program that knows it draws itself anew. `screen` is as it was.
    pub fn on_resize(&mut self, now: Instant, screen: impl FnOnce() -> Screen) {
        self.question.on_resize(now, screen);
    }

    /// The pane's process exited.
    pub fn on_exit(&mut self, code: i32) {
        self.exited = true;
        self.question.gone();
        self.cur.finished = Some(code);
        self.cur.unread = true;
        self.ends += 1;
        self.dirty = true;
    }

    /// Process restarted in the same pane: start over (the counter keeps counting).
    pub fn on_restart(&mut self) {
        let mut question = std::mem::take(&mut self.question);
        question.gone();
        *self = Attn {
            ends: self.ends,
            question,
            published_ends: self.published_ends,
            published: std::mem::take(&mut self.published),
            dirty: true,
            ..Attn::default()
        };
    }

    /// The pane is about to replay the text it had before the server restarted.
    pub fn on_replay(&mut self) {
        self.no_news = true;
    }

    /// An agent was started that nobody has given anything to do yet.
    pub fn on_idle_agent(&mut self) {
        self.no_news = true;
    }

    /// The user typed into the pane: they are looking at it.
    pub fn on_input(&mut self) {
        if self.cur.unread || self.cur.bell {
            self.cur.unread = false;
            self.cur.bell = false;
            self.dirty = true;
        }
        if self.cur.need == Some(Need::Bell) {
            self.dirty = true;
        }
    }

    /// `attention.ack`: seen; clears unread, bell and finished.
    pub fn ack(&mut self) {
        self.cur.unread = false;
        self.cur.bell = false;
        self.cur.finished = None;
        self.dirty = true;
    }

    /// The computer's clock was set: move the time that is out already.
    pub fn redate(&mut self, shift: impl Fn(&mut u64)) {
        shift(&mut self.cur.since);
        shift(&mut self.published.since);
    }

    /// Re-derive the state. Returns the new state when it changed.
    pub fn update(
        &mut self,
        now: Instant,
        tracker: &StatusTracker,
        term: &Terminal,
        cfg: &Cfg,
    ) -> Option<Attention> {
        self.derive(now, tracker, term, cfg);
        self.news().map(|(state, _)| state)
    }

    /// What is different from what was published last, and whether that is so only for the question.
    fn news(&mut self) -> Option<(Attention, bool)> {
        let tell = std::mem::take(&mut self.tell);
        let ends_moved = self.ends != self.published_ends;
        self.published_ends = self.ends;
        if self.cur == self.published && !ends_moved && !tell {
            return None;
        }
        self.published = self.cur.clone();
        Some((self.cur.clone(), tell))
    }

    /// Look for the question once the screen has settled, after the tracker had its look. Returns whether one
    /// question took the place of another.
    fn look(
        &mut self,
        now: Instant,
        tracker: &StatusTracker,
        term: &Terminal,
        agent: Option<Agent>,
    ) -> bool {
        if self.question.due(tracker.settle()).is_none_or(|t| now < t) {
            return false;
        }
        if !self.asks() {
            // Nothing is known yet of a command that may wait at the end of its line.
            if !self.fresh(tracker) {
                self.question.away();
            }
            return false;
        }
        let found = self.question.look(now, &Screen::of(term, agent));
        self.tell |= found != Look::Same;
        if found == Look::Next {
            self.cur.since = now_s();
        }
        found == Look::Next
    }

    /// A command runs whose line was not looked at since its last output.
    fn fresh(&self, tracker: &StatusTracker) -> bool {
        self.quiet == Quiet::Fresh && tracker.command_running() && !tracker.is_agent()
    }

    fn derive(&mut self, now: Instant, tracker: &StatusTracker, term: &Terminal, cfg: &Cfg) {
        self.dirty = false;
        let state = tracker.state();
        if self.prev_state == Some(StatusState::Working) && state != StatusState::Working {
            self.cur.unread |= !std::mem::take(&mut self.no_news);
        }
        self.prev_state = Some(state);
        let quiet = self.last_output.map(|t| now.saturating_duration_since(t));
        let running = tracker.command_running() && !tracker.is_agent() && !self.exited;
        let drawn = |t: Instant| now.saturating_duration_since(t) >= tracker.settle();
        if self.doubt.is_some_and(drawn) {
            self.doubt = None;
            if !cursor_asks(term) {
                self.quiet = Quiet::Fresh;
                self.input_line = false;
            }
        }
        if running && let Some(q) = quiet {
            let stalled = q >= cfg.stall_after;
            if self.quiet < Quiet::Input && (stalled || q >= input_after(tracker, cfg)) {
                self.quiet = Quiet::Input;
                self.input_line = cursor_asks(term);
            }
            if stalled {
                self.quiet = Quiet::Stalled;
            }
        }
        let input = running && self.input_line && self.quiet >= Quiet::Input;
        let bell = state == StatusState::Waiting && tracker.reason() == Some("bell");
        let need = if self.exited {
            None
        } else if state == StatusState::Waiting && !(bell && input) {
            Some(if bell {
                Need::Bell
            } else if tracker.asks_for_input() {
                Need::Input
            } else {
                Need::Approval
            })
        } else if running {
            if input {
                Some(Need::Input)
            } else if self.quiet >= Quiet::Stalled {
                Some(Need::Stalled)
            } else {
                None
            }
        } else if term.has_shell_integration() && !tracker.command_running() && !tracker.is_agent()
        {
            Some(Need::Prompt)
        } else {
            None
        };
        if need != self.cur.need {
            // Between the two kinds of asking it is the same wait.
            if !(self.asks() && takes_answer(need)) {
                self.cur.since = if need.is_some() { now_s() } else { 0 };
            }
            self.cur.need = need;
            if self.asks() {
                // The screen may have been drawn long before the program said that it waits.
                self.question
                    .on_need(now.checked_sub(tracker.settle()).unwrap_or(now));
            }
        }
    }

    /// When the screen is to be looked at for the question (None: it does not have to be).
    pub fn look_due(&self, tracker: &StatusTracker) -> Option<Instant> {
        if self.exited {
            return None;
        }
        let settle = tracker.settle();
        let known = self.question.stands() || self.question.answered();
        let look = self.question.due(settle);
        let look = look.filter(|_| self.asks() || known && !self.fresh(tracker));
        let doubt = self.doubt.map(|t| t + settle);
        [look, doubt].into_iter().flatten().min()
    }

    /// When something is due by itself: a look at the question, or the quiet checks of a running
    /// command (None: nothing pending).
    pub fn next_deadline(&self, tracker: &StatusTracker, cfg: &Cfg) -> Option<Instant> {
        let quiet = || {
            if self.exited || !tracker.command_running() || tracker.is_agent() {
                return None;
            }
            let last = self.last_output?;
            match self.quiet {
                Quiet::Fresh => Some(last + input_after(tracker, cfg).min(cfg.stall_after)),
                Quiet::Input => Some(last + cfg.stall_after),
                Quiet::Stalled => None,
            }
        };
        [self.look_due(tracker), quiet()]
            .into_iter()
            .flatten()
            .min()
    }

    /// Whether the parse turn has to call [`refresh`].
    #[inline]
    pub fn dirty(&self) -> bool {
        self.dirty
    }
}

/// Not before the screen has settled: whoever sees that a command waits can see what for.
fn input_after(tracker: &StatusTracker, cfg: &Cfg) -> Duration {
    cfg.input_after.max(tracker.settle())
}

/// Whether somebody can answer. A bell only calls.
fn takes_answer(need: Option<Need>) -> bool {
    matches!(need, Some(Need::Approval | Need::Input))
}

/// A changed attention state, to be published after the pane lock is let go.
pub struct Change {
    pub state: Attention,
    /// [`Attn::ends`] at that moment.
    pub ends: u64,
    pub stamp: u64,
    /// The question is news, also when the state is the same: `attention.list` has it.
    pub tell: bool,
}

fn change(inner: &mut PaneInner) -> Option<Change> {
    let (state, tell) = inner.attn.news()?;
    Some(Change {
        state,
        ends: inner.attn.ends(),
        stamp: inner.stamp(),
        tell,
    })
}

fn derive(inner: &mut PaneInner, now: Instant, cfg: &Cfg) {
    if inner.attn.cfg_gen != cfg.generation {
        inner.attn.cfg_gen = cfg.generation;
        inner.tracker.set_extra_waiting(cfg.patterns.clone());
    }
    let (tracker, term) = (&inner.tracker, &inner.term);
    inner.attn.derive(now, tracker, term, cfg);
}

/// Apply the settings to a pane (patterns) and re-derive its state.
pub fn refresh(inner: &mut PaneInner, now: Instant, cfg: &Cfg) -> Option<Change> {
    derive(inner, now, cfg);
    change(inner)
}

/// What is due in a pane at `now`: its status first, then what it needs, then its question. Only here
/// a question is read, so nobody is offered one that the status does not know yet.
pub fn tick(inner: &mut PaneInner, now: Instant, cfg: &Cfg) -> (Option<Tracked>, Option<Change>) {
    let changed = inner.tracker.tick_with_screen(now, &inner.term).is_some();
    derive(inner, now, cfg);
    let (tracker, term, agent) = (&inner.tracker, &inner.term, inner.agent);
    let next = inner.attn.look(now, tracker, term, agent);
    let status = (changed || next).then(|| tracked(inner));
    (status, change(inner))
}

/// The attention state a pane has now, changed or not.
pub fn current(inner: &mut PaneInner) -> Change {
    Change {
        state: inner.attn.current().clone(),
        ends: inner.attn.ends(),
        stamp: inner.stamp(),
        tell: false,
    }
}

/// Run `f` on the pane's attention state, then re-derive and publish.
pub fn with(srv: &Server, rt: &Arc<PaneRt>, f: impl FnOnce(&mut Attn)) {
    let cfg = srv.attn.get();
    let out = {
        let mut g = rt.inner.lock();
        f(&mut g.attn);
        refresh(&mut g, Instant::now(), &cfg)
    };
    if out.is_some() {
        srv.publish(rt, None, out);
    }
}

/// What [`input`] changed, and when the screen is to be looked at because of it.
pub type Told = (Option<Change>, Option<Instant>);

/// `data` goes into a pane now. Whoever has its question on a phone answers what was there before, so
/// an answer uses it up under the same lock.
///
/// Every key waits for this on its way to the program, so nothing here reads a whole screen, and the
/// settings, which a flood asks for all the time, are only taken when something has changed.
pub fn input<C: Deref<Target = Cfg>>(
    inner: &mut PaneInner,
    keys: Keys,
    data: &[u8],
    now: Instant,
    cfg: impl FnOnce() -> C,
) -> Told {
    match keys {
        Keys::Report => inner.tracker.on_report(now),
        Keys::Steer => {
            inner.tracker.on_input(now);
            inner.attn.question.on_steer(now);
        }
        Keys::Type | Keys::Answer => {
            inner.tracker.on_input(now);
            // No program waits at a shell's prompt.
            if inner.attn.cur.need != Some(Need::Prompt) {
                let seen = keys == Keys::Answer;
                inner.attn.tell |= inner.attn.question.on_type(now, data, seen);
            }
        }
    }
    if keys != Keys::Report {
        inner.attn.no_news = false;
    }
    let c = &inner.attn.cur;
    if c.unread || c.bell || c.need == Some(Need::Bell) {
        inner.attn.on_input();
    }
    let news = inner.attn.dirty || inner.attn.tell;
    let change = news.then(|| refresh(inner, now, &cfg())).flatten();
    (change, inner.attn.look_due(&inner.tracker))
}

/// Publish what [`input`] changed, after the lock is let go.
pub fn tell(srv: &Server, rt: &Arc<PaneRt>, (change, due): Told) {
    if due.is_some() {
        srv.look_by(due);
    }
    if change.is_some() {
        srv.publish(rt, None, change);
    }
}

/// Input is about to reach the pane: keys, a paste, `lb send`, or what a terminal reports.
pub fn on_input(srv: &Server, rt: &Arc<PaneRt>, data: &[u8]) {
    let keys = Keys::of(data);
    // The time counts from when it has the lock, like that of the output.
    let mut inner = rt.inner.lock();
    let told = input(&mut inner, keys, data, Instant::now(), || srv.attn.get());
    drop(inner);
    tell(srv, rt, told);
}

/// The same for base64 of any length. The beginning of a paste says enough about it.
pub fn on_input_b64(srv: &Server, rt: &Arc<PaneRt>, b64: &str) {
    const HEAD: usize = 4 * 1024;
    let head = b64.get(..HEAD).unwrap_or(b64);
    let data = B64.decode(head).unwrap_or_default();
    // No terminal reports that much.
    let keys = if head.len() < b64.len() {
        Keys::Type
    } else {
        Keys::of(&data)
    };
    let mut inner = rt.inner.lock();
    let told = input(&mut inner, keys, &data, Instant::now(), || srv.attn.get());
    drop(inner);
    tell(srv, rt, told);
}

/// The line the agents overview shows: the waiting question when there is one, else what an agent
/// said last (above its input box and hints), else the last screen line with text in it (box
/// drawing and padding trimmed, controls removed).
pub fn last_line(term: &Terminal, tracker: &StatusTracker) -> Option<String> {
    if tracker.state() == StatusState::Waiting
        && let Some(r) = tracker
            .reason()
            .filter(|r| *r != "bell" && *r != "permission")
    {
        return Some(r.to_string());
    }
    if tracker.is_agent() && tracker.state() != StatusState::Waiting {
        let mut rows = Vec::new();
        term.screen_tail(usize::from(term.rows()), &mut rows);
        let said = lb_term::question::last_words(&rows, usize::from(term.cols()));
        if let Some(l) = said {
            let l = l.trim_start_matches(|c: char| c.is_whitespace() || is_frame(c) || c == '⏺');
            return Some(l.chars().take(160).collect());
        }
    }
    let mut lines = Vec::new();
    term.screen_tail(8, &mut lines);
    let text = |l: &String| {
        let t = l.trim_matches(|c: char| c.is_whitespace() || is_frame(c));
        t.chars()
            .any(char::is_alphanumeric)
            .then(|| lb_term::clean_text(t).chars().take(160).collect::<String>())
    };
    // Waiting: the question above the choices beats the last choice.
    let question = (tracker.state() == StatusState::Waiting)
        .then(|| {
            lines
                .iter()
                .rev()
                .filter(|l| l.contains('?'))
                .find_map(text)
        })
        .flatten();
    question.or_else(|| lines.iter().rev().find_map(text))
}

fn is_frame(c: char) -> bool {
    ('\u{2500}'..='\u{259f}').contains(&c) || "|>❯›•·*●".contains(c)
}

/// (pane number, pane, (session, tab)) gathered under the model lock.
type ListRow = (u32, lb_proto::model::Pane, Option<(String, String)>);

/// `attention.list { agents?, needs? }`: every pane (or agent panes / panes that need you).
/// A guest gets the panes of its share.
pub fn list(srv: &Server, p: &Value, guest: Option<&crate::share::Grant>) -> Value {
    let flag = |k: &str| p.get(k).and_then(Value::as_bool).unwrap_or(false);
    let (agents_only, needs_only) = (flag("agents"), flag("needs"));
    srv.redate();
    let now = now_s();
    let rows: Vec<ListRow> = {
        let m = srv.model.lock();
        m.panes
            .iter()
            .filter(|(_, p)| !agents_only || p.agent.is_some())
            .filter(|(_, p)| !needs_only || needs_you(&p.attention))
            .map(|(n, p)| {
                let place = m.sessions.iter().find_map(|s| {
                    s.tabs
                        .iter()
                        .find(|t| crate::layout::contains(&t.layout, &p.id))
                        .map(|t| (s.id.clone(), t.id.clone()))
                });
                (*n, p.clone(), place)
            })
            .collect()
    };
    let panes: Vec<Value> = rows
        .into_iter()
        .filter(|(n, ..)| guest.is_none_or(|g| crate::share::pane_allowed(srv, g, *n)))
        .map(|(n, p, place)| {
            let mut row = json!({
                "pane": p.id,
                "label": p.label,
                "title": p.title,
                "agent": p.agent,
                "state": p.status.state,
                "reason": p.status.reason,
                "since": p.status.since,
                "elapsed_s": now.saturating_sub(p.status.since),
                "attention": p.attention,
                "exit_code": p.exit_code,
                "last_line": null,
                "cwd": p.cwd,
                "session": place.as_ref().map(|x| x.0.clone()),
                "tab": place.map(|x| x.1),
            });
            if let Some(rt) = srv.pane_rt(n) {
                let mut g = rt.inner.lock();
                row["last_line"] = json!(last_line(&g.term, &g.tracker));
                crate::ask::list_entry(&mut g, &mut row);
            }
            row
        })
        .collect();
    json!({ "panes": panes })
}

/// `attention.list` / `attention.ack` (api.rs routes them here).
pub fn call(srv: &Server, method: &str, p: &Value) -> crate::server::ApiResult<Value> {
    use crate::server::ApiErr;
    match method {
        "attention.list" => Ok(list(srv, p, None)),
        _ => {
            let target = p
                .get("target")
                .and_then(Value::as_str)
                .ok_or_else(|| ApiErr::bad("missing `target`"))?;
            let num = srv.resolve(target)?;
            let rt = srv.terminal(num)?;
            with(srv, &rt, Attn::ack);
            Ok(json!({}))
        }
    }
}

/// Badge-worthy: asked something, stalled, bell, finished or unread (not an idle prompt).
pub fn needs_you(a: &Attention) -> bool {
    a.need.is_some_and(|n| n != Need::Prompt) || a.bell || a.unread || a.finished.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(t: &mut Terminal, a: &mut Attn, tr: &mut StatusTracker, now: Instant, b: &[u8]) {
        let evs = t.feed(b);
        for e in &evs {
            a.on_event(e);
            match e {
                TermEvent::CommandStart { .. } => {
                    tr.on_command_start(now);
                }
                TermEvent::CommandEnd { exit_code, .. } => {
                    tr.on_command_end(now, *exit_code);
                }
                TermEvent::Bell => {
                    tr.on_bell(now);
                }
                _ => {}
            }
        }
        tr.on_output(now, b);
        a.on_output(now, b);
    }

    #[test]
    fn shell_prompt_command_input_stall_and_finish() {
        let cfg = Cfg::default();
        let t0 = Instant::now();
        let ms = |n: u64| t0 + Duration::from_millis(n);
        let mut t = Terminal::new(60, 10, 100);
        let mut tr = StatusTracker::new(false);
        let mut a = Attn::default();
        feed(
            &mut t,
            &mut a,
            &mut tr,
            ms(0),
            b"\x1b]133;A\x07$ \x1b]133;B\x07",
        );
        assert_eq!(
            a.update(ms(0), &tr, &t, &cfg).unwrap().need,
            Some(Need::Prompt)
        );
        // A command starts and asks for a password.
        feed(
            &mut t,
            &mut a,
            &mut tr,
            ms(10),
            b"sudo x\r\n\x1b]133;C\x07Password: ",
        );
        assert_eq!(a.update(ms(10), &tr, &t, &cfg).map(|x| x.need), Some(None));
        assert_eq!(a.next_deadline(&tr, &cfg), Some(ms(2010)));
        let x = a.update(ms(2010), &tr, &t, &cfg).unwrap();
        assert_eq!(x.need, Some(Need::Input));
        assert!(x.since > 0);
        // Output again: no longer waiting.
        feed(&mut t, &mut a, &mut tr, ms(3000), b"\r\nworking\r\n");
        assert!(a.dirty());
        assert_eq!(a.update(ms(3000), &tr, &t, &cfg).unwrap().need, None);
        // Quiet for stall_after: stalled.
        assert_eq!(a.update(ms(5000), &tr, &t, &cfg), None);
        assert_eq!(a.next_deadline(&tr, &cfg), Some(ms(33_000)));
        assert_eq!(
            a.update(ms(33_000), &tr, &t, &cfg).unwrap().need,
            Some(Need::Stalled)
        );
        assert_eq!(a.next_deadline(&tr, &cfg), None);
        // It ends with exit 3: finished, unread, back at the prompt.
        feed(
            &mut t,
            &mut a,
            &mut tr,
            ms(34_000),
            b"\x1b]133;D;3\x07\x1b]133;A\x07$ ",
        );
        let x = a.update(ms(34_000), &tr, &t, &cfg).unwrap();
        assert_eq!(
            (x.need, x.finished, x.unread),
            (Some(Need::Prompt), Some(3), true)
        );
        assert_eq!(a.ends(), 1);
        a.on_input();
        let x = a.update(ms(34_100), &tr, &t, &cfg).unwrap();
        assert!(!x.unread && x.finished == Some(3));
        a.ack();
        assert_eq!(a.update(ms(34_200), &tr, &t, &cfg).unwrap().finished, None);
    }

    #[test]
    fn agent_approval_bell_and_quiet_unread() {
        let cfg = Cfg::default();
        let t0 = Instant::now();
        let ms = |n: u64| t0 + Duration::from_millis(n);
        let mut t = Terminal::new(60, 10, 100);
        let mut tr = StatusTracker::new(true);
        let mut a = Attn::default();
        feed(&mut t, &mut a, &mut tr, ms(0), b"thinking\r\n");
        assert_eq!(a.update(ms(0), &tr, &t, &cfg), None);
        feed(
            &mut t,
            &mut a,
            &mut tr,
            ms(10),
            "Do you want to proceed?\r\n\u{276f} 1. Yes\r\n".as_bytes(),
        );
        tr.tick_with_screen(ms(400), &t);
        let x = a.update(ms(400), &tr, &t, &cfg).unwrap();
        assert_eq!(x.need, Some(Need::Approval));
        assert!(x.unread, "working -> waiting leaves unread output");
        assert_eq!(
            last_line(&t, &tr).as_deref(),
            Some("Do you want to proceed?")
        );
        // Its question is read then. Agents are never "stalled" or "prompt".
        assert_eq!(a.next_deadline(&tr, &cfg), Some(ms(360)));
        assert!(!a.look(ms(400), &tr, &t, None) && a.question.stands());
        assert_eq!(a.next_deadline(&tr, &cfg), None);

        let mut tr = StatusTracker::new(true);
        let mut a = Attn::default();
        feed(&mut t, &mut a, &mut tr, ms(0), b"\x07");
        let x = a.update(ms(0), &tr, &t, &cfg).unwrap();
        assert_eq!((x.need, x.bell), (Some(Need::Bell), true));
        a.on_input();
        tr.on_input(ms(10));
        assert!(!a.update(ms(10), &tr, &t, &cfg).unwrap().bell);
    }

    /// Old text shown again after a server restart is not new output; what follows is.
    #[test]
    fn replayed_text_is_not_news() {
        let cfg = Cfg::default();
        let t0 = Instant::now();
        let ms = |n: u64| t0 + Duration::from_millis(n);
        let mut t = Terminal::new(60, 10, 100);
        let mut tr = StatusTracker::new(false);
        let mut a = Attn::default();
        a.on_replay();
        feed(&mut t, &mut a, &mut tr, ms(0), b"$ make\r\nold output\r\n");
        a.update(ms(0), &tr, &t, &cfg);
        assert_eq!(tr.state(), StatusState::Working);
        feed(&mut t, &mut a, &mut tr, ms(50), b"\x1b]133;A\x07$ ");
        let x = a.update(ms(50), &tr, &t, &cfg).unwrap();
        assert_eq!((x.need, x.unread), (Some(Need::Prompt), false));
        // The next command that ends is news again.
        feed(
            &mut t,
            &mut a,
            &mut tr,
            ms(90),
            b"\x1b]133;C\x07ok\r\n\x1b]133;D;0\x07\x1b]133;A\x07$ ",
        );
        assert!(a.update(ms(90), &tr, &t, &cfg).unwrap().unread);
    }

    /// A pane whose clock the test turns.
    struct Lab {
        rt: Arc<PaneRt>,
        cfg: Cfg,
        now: Instant,
    }

    impl Lab {
        fn new(agent: bool) -> Lab {
            Lab {
                rt: PaneRt::new(1, 60, 12, agent),
                cfg: Cfg::default(),
                now: Instant::now(),
            }
        }

        /// The program prints: what the parse turn does.
        fn prints(&self, text: &str) -> Option<Change> {
            let mut g = self.rt.inner.lock();
            let inner = &mut *g;
            let (term, attn, tracker) = (&mut inner.term, &mut inner.attn, &mut inner.tracker);
            for e in term.feed(text.as_bytes()) {
                attn.on_event(&e);
                match e {
                    TermEvent::Prompt => tracker.on_prompt(),
                    TermEvent::CommandStart { .. } => tracker.on_command_start(self.now),
                    TermEvent::CommandEnd { exit_code, .. } => {
                        tracker.on_command_end(self.now, exit_code)
                    }
                    TermEvent::Bell => tracker.on_bell(self.now),
                    TermEvent::Notify { body, .. } => tracker.on_notify(self.now, &body),
                    TermEvent::Status { state, reason } => tracker.on_protocol(state, reason),
                    TermEvent::Report(r) => {
                        let changed = tracker.on_program_report(r);
                        attn.on_status(tracker.state());
                        changed
                    }
                    TermEvent::ReportCleared(id) => {
                        let changed = tracker.on_report_cleared(self.now, &id);
                        attn.on_status(tracker.state());
                        changed
                    }
                    _ => false,
                };
            }
            tracker.on_output(self.now, text.as_bytes());
            attn.on_output(self.now, text.as_bytes());
            refresh(inner, self.now, &self.cfg)
        }

        /// Time passes, and the ticker wakes up whenever it wants to.
        fn passes(&mut self, ms: u64) -> Vec<Change> {
            let until = self.now + Duration::from_millis(ms);
            let mut out = Vec::new();
            loop {
                let mut g = self.rt.inner.lock();
                let inner = &mut *g;
                let due = [
                    inner.tracker.next_deadline(),
                    inner.attn.next_deadline(&inner.tracker, &self.cfg),
                ];
                let due = due.into_iter().flatten().min().filter(|d| *d <= until);
                let Some(d) = due else { break };
                self.now = self.now.max(d);
                // Nobody is there to look at the processes, as `look_at` in server.rs does.
                inner.tracker.who_due(self.now);
                out.extend(tick(inner, self.now, &self.cfg).1);
                let next = inner.attn.next_deadline(&inner.tracker, &self.cfg);
                assert!(next.is_none_or(|n| n > self.now), "it would never sleep");
            }
            self.now = until;
            out
        }

        fn types(&self, keys: &str) -> Option<Change> {
            let mut g = self.rt.inner.lock();
            let (keys, data) = (Keys::of(keys.as_bytes()), keys.as_bytes());
            input(&mut g, keys, data, self.now, || &self.cfg).0
        }

        fn need(&self) -> Option<Need> {
            self.rt.inner.lock().attn.current().need
        }

        /// What `attention.list` says about the question.
        fn row(&self) -> Value {
            let mut row = json!({});
            crate::ask::list_entry(&mut self.rt.inner.lock(), &mut row);
            row
        }

        fn id(&self) -> Option<String> {
            self.row()["ask"]["id"].as_str().map(String::from)
        }
    }

    const ASKS: &str = "\x1b[H\x1b[2JDo you want to proceed?\r\n❯ 1. Yes\r\n  2. No\r\n";

    #[test]
    fn a_question_is_out_once_it_has_settled_and_stays() {
        let mut l = Lab::new(true);
        l.prints("working on it\r\n");
        l.passes(1000);
        assert!(l.prints(ASKS).is_none());
        assert_eq!((l.need(), l.row()), (None, json!({})));
        let news = l.passes(400);
        assert_eq!(news.len(), 1);
        assert!(news[0].tell && news[0].state.need == Some(Need::Approval));
        let id = l.id();
        assert!(id.is_some());
        // It rings for its question, changes its title, sends a notification. The pane is resized.
        for more in [
            "\x07",
            "\x1b]0;waits\x07",
            "\x1b]9;needs your permission\x07",
            "\x07",
            "\x1b7\x1b[12;1H12:01\x1b8",
        ] {
            l.prints(more);
            assert_eq!(
                (l.need(), l.id()),
                (Some(Need::Approval), id.clone()),
                "{more:?}"
            );
            assert!(l.passes(500).iter().all(|c| !c.tell), "{more:?}");
            assert_eq!(
                (l.need(), l.id()),
                (Some(Need::Approval), id.clone()),
                "{more:?}"
            );
        }
        assert!(l.rt.inner.lock().attn.current().bell);
        l.rt.resize(30, 20);
        assert_eq!(l.id(), id);
        // `resize` takes the time from the clock.
        l.now = Instant::now().max(l.now);
        l.passes(500);
        assert_eq!((l.need(), l.id()), (Some(Need::Approval), id));
    }

    #[test]
    fn an_answer_is_told_and_nothing_is_offered_after_it() {
        let mut l = Lab::new(true);
        l.prints(ASKS);
        l.passes(400);
        let first = l.id();
        // Another window, the mouse: nobody typed.
        let seen = l.types("\x1b[O\x1b[<35;4;4M").unwrap();
        assert!(!seen.tell && !seen.state.unread);
        assert_eq!(l.id(), first);
        let told = l.types("1").expect("other phones have to know");
        assert!(told.tell && told.state.need == Some(Need::Approval));
        assert_eq!(l.row(), json!({ "answered": true }));
        assert!(l.types("1").is_none(), "that is no news");
        // The program is slow, and then it draws it once more because of the next key. Until that has settled it
        // seems to work.
        assert!(l.passes(3000).is_empty());
        assert!(l.types("1").is_none() && l.passes(400).is_empty());
        l.prints(ASKS);
        assert_eq!((l.need(), l.row()), (None, json!({})));
        assert!(l.passes(1500).iter().all(|c| !c.tell));
        assert_eq!(l.row(), json!({ "answered": true }));
        // It leaves it there: the same is asked again. That is told, without another word from the program.
        let news = l.passes(200);
        assert!(news.len() == 1 && news[0].tell && news[0].state.need == Some(Need::Approval));
        assert!(l.id().is_some() && l.id() != first);
        // The next one, though the pane never stopped waiting: it waits since now.
        l.rt.inner.lock().attn.cur.since = 5;
        let before = l.rt.inner.lock().attn.question.followed();
        l.types("1");
        l.prints(&ASKS.replace("proceed", "delete it"));
        assert_eq!(l.row(), json!({ "answered": true }));
        let news = l.passes(400);
        assert!(news.len() == 1 && news[0].tell && news[0].state.since > 5);
        assert_eq!(l.rt.inner.lock().attn.question.followed(), before + 1);
        assert!(l.id().is_some() && l.id() != first);
        // Gone, and back: that is another one.
        let second = l.id();
        l.types("1");
        l.prints("\x1b[H\x1b[2Jworking on it\r\n");
        l.passes(400);
        assert_eq!((l.need(), l.row()), (None, json!({})));
        l.prints(&ASKS.replace("proceed", "delete it"));
        l.passes(400);
        assert!(l.id().is_some() && l.id() != second);
    }

    /// The first rows of the last question stand there alone for a while, and the pane seems to work. That is no
    /// new beginning, but nothing gets lost either.
    #[test]
    fn half_of_an_answered_question_does_not_bring_it_back() {
        let asks = ASKS.replace("Do you", "Bash command\r\n\r\n  make\r\n\r\nDo you");
        let (head, tail) = asks.split_at(asks.find("Do you").unwrap());
        for goes_on in [true, false] {
            let mut l = Lab::new(true);
            l.prints(&asks);
            l.passes(400);
            let first = l.id().expect("it asks");
            assert!(l.types("1").is_some());
            l.passes(100);
            l.prints(head);
            l.passes(500);
            assert_eq!((l.need(), l.row()), (None, json!({})));
            l.prints(tail);
            l.passes(1300);
            assert_eq!(l.need(), Some(Need::Approval));
            assert_eq!(l.row(), json!({ "drawing": true }));
            if goes_on {
                l.prints("\x1b[H\x1b[2Jworking on it\r\n");
                assert!(l.passes(3000).iter().all(|c| c.state.need.is_none()));
                assert_eq!((l.need(), l.row()), (None, json!({})));
            } else {
                // 2 s after the key, without another word from the program.
                let news = l.passes(200);
                assert!(news.len() == 1 && news[0].tell, "{}", news.len());
                assert!(l.id().is_some_and(|id| id != first));
            }
        }
    }

    /// Counts how often a thread asks for memory.
    mod counting {
        use std::alloc::{GlobalAlloc, Layout, System};
        use std::cell::Cell;

        thread_local! {
            static ASKED: Cell<usize> = const { Cell::new(0) };
        }

        fn count() {
            // Not while the thread ends.
            let _ = ASKED.try_with(|n| n.set(n.get() + 1));
        }

        struct Counting;

        // SAFETY: the system's allocator does it all.
        unsafe impl GlobalAlloc for Counting {
            unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
                count();
                // SAFETY: as the caller promised.
                unsafe { System.alloc(layout) }
            }

            unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
                count();
                // SAFETY: as the caller promised.
                unsafe { System.alloc_zeroed(layout) }
            }

            unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
                count();
                // SAFETY: as the caller promised, and `ptr` came from there.
                unsafe { System.realloc(ptr, layout, size) }
            }

            unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
                // SAFETY: as the caller promised, and `ptr` came from there.
                unsafe { System.dealloc(ptr, layout) }
            }
        }

        #[global_allocator]
        static ALLOCATOR: Counting = Counting;

        pub fn so_far() -> usize {
            ASKED.get()
        }
    }

    /// Whoever types makes the program print, so the screen has always changed since the last look. No key
    /// waits for another look, and where no question stands it costs no memory either.
    #[test]
    fn a_typed_key_makes_nobody_read_the_screen() {
        const KEYS: usize = 20;
        const WORKS: &str = "\x1b[H\x1b[2JWorking on it\r\n";
        let reads = || crate::ask::READS.get();
        // How often the screen was read for them, and how often they asked for memory on their way.
        let mut seen = Vec::new();
        // A command that echoes, an agent that draws its input box anew each time, and one that has got its
        // answer a moment ago.
        for (what, agent, first, row) in [
            ("a command", false, "\x1b]133;C\x07Hello!\r\n", json!({})),
            ("an agent", true, "Hello!\r\n", json!({})),
            ("an answer", true, ASKS, json!({ "answered": true })),
        ] {
            let mut l = Lab::new(agent);
            l.prints(first);
            l.passes(1000);
            if l.id().is_some() {
                l.types("1");
                l.prints(WORKS);
            }
            let (mut read, mut memory) = (0, 0);
            for n in 1..=KEYS {
                l.passes(50);
                let before = (reads(), counting::so_far());
                l.types("x");
                memory += counting::so_far() - before.1;
                l.prints(&if agent {
                    let typed = "x".repeat(n);
                    format!("\x1b[2;1H\x1b[J╭────╮\r\n│ > {typed}\r\n╰────╯")
                } else {
                    "x".into()
                });
                read += reads() - before.0;
            }
            assert_eq!(l.row(), row, "{what}");
            seen.push((what, read, memory));
        }
        // A question stands, and there may be something beside it that moves.
        for (what, beside) in [
            ("a question", ""),
            ("a question and a clock", "\x1b7\x1b[12;1H12:01\x1b8"),
        ] {
            let mut l = Lab::new(true);
            let (mut read, mut memory) = (0, 0);
            for n in 0..KEYS {
                l.prints(&ASKS.replace("proceed", &format!("delete file {n}")));
                l.passes(5000);
                l.prints(beside);
                assert!(l.id().is_some(), "{what} {n}");
                let before = (reads(), counting::so_far());
                assert!(l.types("1").is_some_and(|c| c.tell), "{what} {n}");
                memory += counting::so_far() - before.1;
                l.prints(WORKS);
                read += reads() - before.0;
            }
            seen.push((what, read, memory));
        }
        let what = format!("{KEYS} keys (into, screens read, memory asked for): {seen:?}");
        assert!(seen.iter().all(|(_, read, _)| *read == 0), "{what}");
        // The keys after an answer are kept, which takes a little more room now and then.
        let free = |i: usize| seen[i].2;
        assert!(free(0) == 0 && free(1) == 0 && free(2) < 5, "{what}");
    }

    /// `attention.answer` types right after it has seen the question on the screen. So its keys were for that
    /// one, and the next question is new for certain, also where something else keeps the screen moving.
    #[test]
    fn an_answer_is_for_the_question_that_was_just_seen() {
        let home = lb_common::testdir::TestDir::new("answer");
        let tokio = tokio::runtime::Runtime::new().unwrap();
        let srv = Server::new(home.to_path_buf(), "t".into(), tokio.handle().clone());
        let srv = Arc::new(srv);
        let mut l = Lab::new(true);
        let spec = crate::server::NewPane::default();
        srv.meta_pane(&mut srv.model.lock(), &spec, 1).ok().unwrap();
        srv.panes.lock().insert(1, l.rt.clone());
        // `answer` looks at the real clock, and by that this screen has settled.
        l.now = l.now.checked_sub(Duration::from_secs(9)).unwrap();
        l.prints(ASKS);
        l.passes(400);
        l.prints("\x1b7\x1b[12;1H12:01\x1b8");
        let answer = json!({ "target": "p1", "ask": l.id(), "choice": "1" });
        let r = tokio.block_on(crate::ask::answer(&srv, &answer));
        assert_eq!(r.unwrap_err().message, "pane process is not running");
        assert_eq!(l.row(), json!({ "answered": true }));
        l.now = Instant::now();
        l.prints(&ASKS.replace("proceed", "delete it"));
        let due = |l: &Lab| {
            let g = l.rt.inner.lock();
            (g.attn.look_due(&g.tracker), g.tracker.settle())
        };
        let (look, settle) = due(&l);
        assert_eq!(look, Some(l.now + settle));
        l.passes(400);
        assert!(l.id().is_some());
        // Whoever types at the pane may have seen something newer: that takes longer.
        l.prints("\x1b7\x1b[12;1H12:02\x1b8");
        l.types("1");
        l.prints(&ASKS.replace("proceed", "delete all of it"));
        assert!(due(&l).0 > Some(l.now + settle));
    }

    /// The next question may be printed already when the answer to the one before comes, and is only not on the
    /// screen yet, because this computer is busy. No key goes to it.
    #[test]
    fn an_answer_waits_for_what_is_printed_already() {
        let home = lb_common::testdir::TestDir::new("printed");
        let tokio = tokio::runtime::Runtime::new().unwrap();
        let srv = Server::new(home.to_path_buf(), "t".into(), tokio.handle().clone());
        let srv = Arc::new(srv);
        let mut l = Lab::new(true);
        let spec = crate::server::NewPane::default();
        srv.meta_pane(&mut srv.model.lock(), &spec, 1).ok().unwrap();
        srv.panes.lock().insert(1, l.rt.clone());
        crate::pty::spawn_parser(&srv, &l.rt).unwrap();
        l.now = l.now.checked_sub(Duration::from_secs(9)).unwrap();
        l.prints(ASKS);
        l.passes(400);
        let answer = json!({ "target": "p1", "ask": l.id(), "choice": "1" });
        let answered = {
            let _busy = l.rt.inner.lock();
            let srv = srv.clone();
            let answered = tokio.spawn(async move { crate::ask::answer(&srv, &answer).await });
            // So it is the first to see the screen when that is free, before the output is parsed.
            std::thread::sleep(Duration::from_millis(100));
            let next = ASKS.replace("proceed", "delete it");
            l.rt.inject(format!("\x1b[H\x1b[2J{next}").as_bytes());
            std::thread::sleep(Duration::from_millis(100));
            answered
        };
        let e = tokio.block_on(answered).unwrap().unwrap_err();
        // It would say so if it had come to typing.
        assert_ne!(e.message, "pane process is not running");
        assert_eq!(json!(e.code), "conflict", "{}", e.message);
    }

    /// The program says itself that it waits (OSC 7711), or a notification does, before its question is
    /// drawn.
    #[test]
    fn a_pane_can_wait_before_there_is_something_to_answer() {
        for says in ["\x1b]7711;status=waiting\x07", "\x1b]9;look here\x07"] {
            let mut l = Lab::new(true);
            let now = l.prints(says).expect("it waits at once");
            assert!(
                !now.tell && now.state.need == Some(Need::Approval),
                "{says:?}"
            );
            assert_eq!(l.row(), json!({ "drawing": true }), "{says:?}");
            l.passes(200);
            l.prints("Which colour do you like?\r\n");
            l.passes(200);
            assert_eq!(l.row(), json!({ "drawing": true }), "{says:?}");
            let news = l.passes(200);
            assert!(news.len() == 1 && news[0].tell, "{says:?}");
            let id = l.id();
            assert!(id.is_some());
            // The bell is no reason to forget what it waits for.
            l.prints("\x07");
            l.passes(400);
            assert_eq!((l.need(), l.id()), (Some(Need::Approval), id), "{says:?}");
        }
        // Said about a screen that has been there for long: at once.
        let mut l = Lab::new(true);
        l.prints("Which colour do you like?\r\n");
        l.passes(5000);
        l.prints("\x1b]7711;status=waiting\x07");
        let news = l.passes(400);
        assert!(news.iter().any(|c| c.tell) && l.id().is_some());
        // It goes on by itself.
        let gone = l.prints("\x1b]7711;status=working\x07").unwrap();
        assert_eq!((gone.state.need, l.row()), (None, json!({})));
    }

    /// An agent that reports its state (OSC 7501): it is at work however long it says nothing, and its question
    /// is offered like one that was found on the screen.
    #[test]
    fn what_an_agent_reports_decides() {
        let mut l = Lab::new(true);
        l.prints("\x1b]7501;state=working\x07thinking");
        assert!(l.passes(60_000).is_empty());
        let state = |l: &Lab| l.rt.inner.lock().tracker.state();
        assert_eq!((state(&l), l.need()), (StatusState::Working, None));
        for (kind, need) in [
            ("", Need::Approval),
            (":kind=permission", Need::Approval),
            (":kind=question", Need::Input),
            (":kind=auth", Need::Input),
        ] {
            let now = l.prints(&format!("\x1b]7501;state=blocked{kind}\x07{ASKS}"));
            assert_eq!(now.unwrap().state.need, Some(need), "{kind}");
            l.passes(400);
            let id = l.id();
            assert!(id.is_some(), "{kind}");
            l.types("1");
            assert_eq!(l.row(), json!({ "answered": true }), "{kind}");
            let gone = l
                .prints("\x1b[H\x1b[2J\x1b]7501;state=working\x07")
                .unwrap();
            assert_eq!((gone.state.need, l.row()), (None, json!({})), "{kind}");
        }
        // The first look at what came out is news at once, and not 4 s later.
        let done = l.prints("\x1b]7501;state=done\x07").unwrap();
        assert!(done.state.unread && done.state.need.is_none());
        // A part of it that waits makes the pane wait. Without it, nothing does.
        l.prints("\x1b]7501;state=blocked:id=helper\x07");
        assert_eq!(l.need(), Some(Need::Approval));
        l.prints("\x1b]7501;state=clear:id=helper\x07");
        assert_eq!((l.need(), state(&l)), (None, StatusState::Done));
    }

    #[test]
    fn a_prompt_goes_on_waiting_while_something_else_moves() {
        let mut l = Lab::new(false);
        l.prints("\x1b]133;A\x07$ \x1b]133;B\x07sudo x\r\n\x1b]133;C\x07Password: ");
        l.passes(1900);
        assert_eq!((l.need(), l.row()), (None, json!({})));
        let news = l.passes(200);
        assert!(news.len() == 1 && news[0].tell);
        assert_eq!(l.need(), Some(Need::Input));
        let id = l.id();
        assert!(id.is_some());
        for i in 0..20 {
            l.prints(&format!("\x1b7\x1b[12;1H{i} files copied\x1b8"));
            assert_eq!((l.need(), l.id()), (Some(Need::Input), id.clone()), "{i}");
            assert!(l.passes(100).is_empty(), "{i}");
            assert_eq!((l.need(), l.id()), (Some(Need::Input), id.clone()), "{i}");
        }
        // Settled in between, too.
        for i in 0..3 {
            l.passes(500);
            assert_eq!((l.need(), l.id()), (Some(Need::Input), id.clone()), "{i}");
            l.prints(&format!(
                "\x1b7\x1b[12;1HCopying to disk {i}: all done\x1b8"
            ));
        }
        // It went on by itself: that is seen as soon as it has settled.
        l.prints("\r\nToo late.\r\n");
        l.passes(400);
        assert_eq!((l.need(), l.row()), (None, json!({})));
        // Asked again, and answered with something wrong.
        l.prints("Password: ");
        l.passes(2100);
        let second = l.id();
        assert!(second.is_some() && second != id);
        assert!(l.types("hunter2\r").is_some_and(|c| c.tell));
        assert_eq!(l.row(), json!({ "answered": true }));
        let now = l.prints("\r\nSorry, try again.\r\nPassword: ").unwrap();
        assert_eq!(now.state.need, None, "somebody typed, so it works again");
        l.passes(2100);
        assert!(l.id().is_some() && l.id() != second);
        // A bell calls for the prompt that is there, and goes on when that is gone.
        let third = l.id();
        l.prints("\x07");
        l.passes(500);
        assert_eq!((l.need(), l.id()), (Some(Need::Input), third));
        l.prints("\r\nToo late.\r\n");
        l.passes(400);
        assert_eq!((l.need(), l.row()), (Some(Need::Bell), json!({})));
        // The command is over.
        l.prints("\x1b]133;D;1\x07\x1b]133;A\x07$ \x1b]133;B\x07");
        assert_eq!((l.need(), l.row()), (Some(Need::Prompt), json!({})));
        l.passes(500);
        assert_eq!(l.row(), json!({}));
    }

    #[test]
    fn exit_finishes_and_clears_need() {
        let cfg = Cfg::default();
        let t = Terminal::new(20, 4, 10);
        let mut tr = StatusTracker::new(false);
        let mut a = Attn::default();
        a.on_exit(1);
        tr.on_exit(1);
        let x = a.update(Instant::now(), &tr, &t, &cfg).unwrap();
        assert_eq!((x.need, x.finished, x.unread), (None, Some(1), true));
        a.on_restart();
        assert!(a.current().is_empty());
        assert_eq!(a.ends(), 1);
    }

    #[test]
    fn settings_parse_with_fallbacks() {
        let s = json!({ "attention": {
            "input_after": 0.5, "stall_after": -3, "patterns": ["  Approve? ", "", 7]
        }});
        let c = Cfg::from_settings(&s, 4);
        assert_eq!(c.input_after, Duration::from_millis(500));
        assert_eq!(c.stall_after, Duration::from_secs(30));
        assert_eq!(c.patterns.as_deref(), Some(&["approve?".to_string()][..]));
        assert_eq!(c.generation, 4);
        assert_eq!(Cfg::from_settings(&Value::Null, 0).patterns, None);
    }

    #[test]
    fn badge_rule() {
        let mut a = Attention::default();
        assert!(!needs_you(&a));
        a.need = Some(Need::Prompt);
        assert!(!needs_you(&a));
        a.need = Some(Need::Stalled);
        assert!(needs_you(&a));
        a.need = None;
        a.finished = Some(0);
        assert!(needs_you(&a));
    }

    #[test]
    fn last_line_skips_frames() {
        let mut t = Terminal::new(40, 6, 10);
        t.feed("╭────╮\r\n│ Edited 3 files │\r\n╰────╯\r\n".as_bytes());
        let tr = StatusTracker::new(true);
        assert_eq!(last_line(&t, &tr).as_deref(), Some("Edited 3 files"));
    }

    /// Feed-path cost of attention (docs/attention.md "Cost"): time spent in the `Attn` calls
    /// of a parse turn against the whole turn, timed around just those calls so load from
    /// other processes cancels out. `cargo test -p lb_server --release --lib
    /// attention::tests::feed_cost -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn feed_cost() {
        let mut data = Vec::new();
        let mut n = 0u32;
        while data.len() < 64 << 20 {
            if n.is_multiple_of(500) {
                data.extend_from_slice(
                    b"\x1b]133;D;0\x07\x1b]133;A\x07$ \x1b]133;B\x07ls\r\n\x1b]133;C\x07",
                );
            }
            data.extend_from_slice(
                b"src/main.rs  Cargo.toml  \x1b[32mtarget\x1b[0m  README.md\r\n",
            );
            n += 1;
        }
        for chunk in [64 * 1024, 4096, 256] {
            let mut best = (Duration::MAX, Duration::ZERO);
            for _ in 0..3 {
                let mut t = Terminal::new(120, 40, 10_000);
                let mut tr = StatusTracker::new(false);
                let mut a = Attn::default();
                let cfg = Cfg::default();
                let mut evs = Vec::new();
                let mut in_attn = Duration::ZERO;
                let start = Instant::now();
                for c in data.chunks(chunk) {
                    let now = Instant::now();
                    evs.clear();
                    t.feed_into(c, &mut evs);
                    let mut changed = false;
                    for e in &evs {
                        changed |= match e {
                            TermEvent::CommandStart { .. } => tr.on_command_start(now),
                            TermEvent::CommandEnd { exit_code, .. } => {
                                tr.on_command_end(now, *exit_code)
                            }
                            _ => false,
                        };
                    }
                    changed |= tr.on_output(now, c);
                    let t1 = Instant::now();
                    for e in &evs {
                        a.on_event(e);
                    }
                    a.on_output(now, c);
                    if changed || a.dirty() {
                        std::hint::black_box(a.update(now, &tr, &t, &cfg));
                    }
                    in_attn += t1.elapsed();
                }
                let total = start.elapsed();
                if total < best.0 {
                    best = (total, in_attn);
                }
            }
            let mb = data.len() as f64 / 1e6;
            eprintln!(
                "feed {mb:.0} MB in {chunk} B chunks: {:.1} ms ({:.0} MB/s); attention {:.3} ms = {:.3}% (timer overhead included)",
                best.0.as_secs_f64() * 1e3,
                mb / best.0.as_secs_f64(),
                best.1.as_secs_f64() * 1e3,
                best.1.as_secs_f64() / best.0.as_secs_f64() * 100.0
            );
        }
        let mut a = Attn::default();
        let t0 = Instant::now();
        let k = 10_000_000u32;
        for _ in 0..k {
            a.on_output(std::hint::black_box(t0), b"x");
        }
        eprintln!(
            "Attn::on_output: {:.2} ns/call",
            t0.elapsed().as_secs_f64() * 1e9 / f64::from(k)
        );
    }

    /// What one typed key costs in a program that fills the screen and printed since the last key. Run like
    /// [`feed_cost`].
    #[test]
    #[ignore]
    fn key_cost() {
        for (cols, rows) in [(80, 24), (200, 60)] {
            let rt = PaneRt::new(1, cols, rows, false);
            let mut g = rt.inner.lock();
            let inner = &mut *g;
            let text = "let answer = compute(41) + 1; // the rest of it is said below. ".repeat(4);
            for row in 1..=rows {
                let line = format!("\x1b[{row};1H{}", &text[..usize::from(cols)]);
                inner.term.feed(line.as_bytes());
            }
            let cfg = Cfg::default();
            let now = Instant::now();
            let n = 50_000;
            for _ in 0..n {
                inner.attn.on_output(now, b"x");
                std::hint::black_box(input(inner, Keys::Type, b"x", now, || &cfg));
            }
            eprintln!(
                "a key on {cols}x{rows}: {:.1} ns",
                now.elapsed().as_secs_f64() * 1e9 / f64::from(n)
            );
        }
    }
}
