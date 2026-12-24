//! Agent awareness (v0.6, docs/attention.md): which panes wait on the user and why.
//!
//! Each pane keeps an [`Attn`] next to its [`StatusTracker`] (same lock). The parse turn only
//! stores the time of the last output and notes events; the attention state is derived when
//! something can have changed (an OSC 133 marker, a bell, a status change, a quiet deadline),
//! never per output chunk, and published as `Pane.attention` plus a `pane.attention` event.
//!
//! - `need`: approval (the tracker's agent prompt patterns, OSC 7711 waiting, OSC 9/777),
//!   bell, input (a running OSC 133 command is quiet with a prompt-looking cursor line),
//!   stalled (a running command is quiet for `attention.stall_after`), prompt (a shell idle at
//!   its OSC 133 prompt).
//! - `unread`: the pane went quiet after work, or a command ended; `bell`; `finished` (exit
//!   code). Cleared by `attention.ack` or input.

use crate::pty::{PaneInner, PaneRt};
use crate::server::{Server, now_s};
use crate::term::{StatusTracker, TermEvent, Terminal};
use lb_proto::model::{Attention, Need, StatusState};
use parking_lot::RwLock;
use serde_json::{Value, json};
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
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Quiet {
    #[default]
    Fresh,
    /// Cursor line checked after `input_after`.
    Input,
    /// `stall_after` passed.
    Stalled,
}

/// Per-pane attention state (lives in `PaneInner`, under the pane lock).
#[derive(Debug, Default)]
pub struct Attn {
    /// The live state (events edit it directly).
    cur: Attention,
    /// What was published last (`update` reports a difference).
    published: Attention,
    last_output: Option<Instant>,
    quiet: Quiet,
    /// The cursor line looked like an input prompt at the `input_after` check.
    input_line: bool,
    /// Something happened that may change `cur` (checked after the parse turn).
    dirty: bool,
    prev_state: Option<StatusState>,
    /// The pane replays its saved text: going quiet after that is not news.
    replayed: bool,
    exited: bool,
    /// Commands ended + process exits; `wait { fresh }` compares it.
    ends: u64,
    published_ends: u64,
    /// Questions so far, and answers given to them (`ask.rs`): part of a question's id.
    asked: u64,
    cfg_gen: u64,
}

impl Attn {
    pub fn current(&self) -> &Attention {
        &self.cur
    }

    pub fn ends(&self) -> u64 {
        self.ends
    }

    pub fn asked(&self) -> u64 {
        self.asked
    }

    /// The question on the screen was answered, by `attention.answer` or by somebody at the pane:
    /// its id is used up, also while the program has not taken the question off the screen yet.
    pub fn answered(&mut self) {
        self.asked += 1;
    }

    /// Hot path: one store and one compare per chunk.
    #[inline]
    pub fn on_output(&mut self, now: Instant) {
        self.last_output = Some(now);
        if self.quiet != Quiet::Fresh {
            self.quiet = Quiet::Fresh;
            self.input_line = false;
            self.dirty |= matches!(self.cur.need, Some(Need::Input | Need::Stalled));
        }
    }

    /// A terminal event of the parse turn (before the chunk's `on_output`).
    pub fn on_event(&mut self, ev: &TermEvent) {
        match ev {
            TermEvent::CommandStart { .. } => {
                self.replayed = false;
                self.cur.finished = None;
                self.quiet = Quiet::Fresh;
                self.dirty = true;
            }
            TermEvent::CommandEnd { exit_code, .. } => {
                self.cur.finished = Some(exit_code.unwrap_or(0));
                self.cur.unread = true;
                self.ends += 1;
                self.dirty = true;
            }
            TermEvent::Bell => {
                self.cur.bell = true;
                self.dirty = true;
            }
            TermEvent::Notify { .. } | TermEvent::Status { .. } => self.dirty = true,
            _ => {}
        }
    }

    /// The pane's process exited.
    pub fn on_exit(&mut self, code: i32) {
        self.exited = true;
        self.cur.finished = Some(code);
        self.cur.unread = true;
        self.ends += 1;
        self.dirty = true;
    }

    /// Process restarted in the same pane: start over (the counter keeps counting).
    pub fn on_restart(&mut self) {
        let (ends, asked) = (self.ends, self.asked);
        *self = Attn {
            ends,
            asked,
            published_ends: self.published_ends,
            published: std::mem::take(&mut self.published),
            dirty: true,
            ..Attn::default()
        };
    }

    /// The pane is about to replay the text it had before the server restarted.
    pub fn on_replay(&mut self) {
        self.replayed = true;
    }

    /// The user typed into the pane: they are looking at it.
    pub fn on_input(&mut self) {
        self.replayed = false;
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
        self.dirty = false;
        let state = tracker.state();
        if self.prev_state == Some(StatusState::Working) && state != StatusState::Working {
            self.cur.unread |= !std::mem::take(&mut self.replayed);
        }
        self.prev_state = Some(state);
        let quiet = self.last_output.map(|t| now.saturating_duration_since(t));
        let running = tracker.command_running() && !tracker.is_agent() && !self.exited;
        if running && let Some(q) = quiet {
            if self.quiet < Quiet::Input && q >= cfg.input_after {
                self.quiet = Quiet::Input;
                self.input_line = cursor_line_asks(term);
            }
            if self.quiet < Quiet::Stalled && q >= cfg.stall_after {
                self.quiet = Quiet::Stalled;
            }
        }
        let need = if self.exited {
            None
        } else if state == StatusState::Waiting {
            Some(if tracker.reason() == Some("bell") {
                Need::Bell
            } else {
                Need::Approval
            })
        } else if running {
            if self.input_line && self.quiet >= Quiet::Input {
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
            self.asked += u64::from(need.is_some_and(Need::asks));
            self.cur.need = need;
            self.cur.since = if need.is_some() { now_s() } else { 0 };
        }
        let ends_moved = self.ends != self.published_ends;
        self.published_ends = self.ends;
        if self.cur == self.published && !ends_moved {
            return None;
        }
        self.published = self.cur.clone();
        Some(self.cur.clone())
    }

    /// When the quiet checks of a running command are due (None: nothing pending).
    pub fn next_deadline(&self, tracker: &StatusTracker, cfg: &Cfg) -> Option<Instant> {
        if self.exited || !tracker.command_running() || tracker.is_agent() {
            return None;
        }
        let last = self.last_output?;
        match self.quiet {
            Quiet::Fresh => Some(last + cfg.input_after.min(cfg.stall_after)),
            Quiet::Input => Some(last + cfg.stall_after),
            Quiet::Stalled => None,
        }
    }

    /// Whether the parse turn has to call [`refresh`].
    #[inline]
    pub fn dirty(&self) -> bool {
        self.dirty
    }
}

/// A changed attention state, to be published after the pane lock is let go.
pub struct Change {
    pub state: Attention,
    /// [`Attn::ends`] at that moment.
    pub ends: u64,
    pub stamp: u64,
}

/// Apply the settings to a pane (patterns) and re-derive its state.
pub fn refresh(inner: &mut PaneInner, now: Instant, cfg: &Cfg) -> Option<Change> {
    if inner.attn.cfg_gen != cfg.generation {
        inner.attn.cfg_gen = cfg.generation;
        inner.tracker.set_extra_waiting(cfg.patterns.clone());
    }
    let state = inner.attn.update(now, &inner.tracker, &inner.term, cfg)?;
    Some(Change {
        state,
        ends: inner.attn.ends(),
        stamp: inner.stamp(),
    })
}

/// The attention state a pane has now, changed or not.
pub fn current(inner: &mut PaneInner) -> Change {
    Change {
        state: inner.attn.current().clone(),
        ends: inner.attn.ends(),
        stamp: inner.stamp(),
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

/// Input reached the pane (keys, paste, `lb send`).
pub fn on_input(srv: &Server, rt: &Arc<PaneRt>) {
    let busy = {
        let mut g = rt.inner.lock();
        // Whoever has the question on a phone answers what was there before these keys.
        if g.attn.cur.need.is_some_and(Need::asks) {
            g.attn.answered();
        }
        let c = g.attn.current();
        c.unread || c.bell || c.need == Some(Need::Bell)
    };
    if busy {
        with(srv, rt, Attn::on_input);
    }
}

/// Characters that end an input prompt on the cursor line (`Password:`, `Continue? `,
/// `[y/N]`, `(yes/no)`, `> `).
fn cursor_line_asks(term: &Terminal) -> bool {
    let c = term.cursor();
    let Some(row) = c.row else { return false };
    let text = term.row_text(row);
    let before: String = text.chars().take(c.col).collect();
    line_asks(&before)
}

/// Whether the text left of the cursor looks like a question waiting for an answer.
///
/// ```
/// use lb_server::attention::line_asks;
/// assert!(line_asks("Password: "));
/// assert!(line_asks("Overwrite file? [y/N] "));
/// assert!(line_asks("Enter passphrase for key '/x/id_ed25519':"));
/// assert!(!line_asks("Compiling foo v0.1.0"));
/// assert!(!line_asks(""));
/// ```
pub fn line_asks(before_cursor: &str) -> bool {
    let t = before_cursor.trim_end();
    if t.is_empty() {
        return false;
    }
    let lower = t.to_lowercase();
    if lower.contains("password") || lower.contains("passphrase") {
        return true;
    }
    t.ends_with(':')
        || t.ends_with('?')
        || t.ends_with("]")
            && (lower.contains("y/n") || lower.contains("yes/no") || lower.contains("[y]"))
        || t.ends_with(')') && (lower.contains("y/n") || lower.contains("yes/no"))
        || t.ends_with('>') && t.chars().count() <= 3
}

/// The line the agents overview shows: the waiting question when there is one, else the last
/// screen line with text in it (box drawing and padding trimmed, controls removed).
pub fn last_line(term: &Terminal, tracker: &StatusTracker) -> Option<String> {
    if tracker.state() == StatusState::Waiting
        && let Some(r) = tracker
            .reason()
            .filter(|r| *r != "bell" && *r != "permission")
    {
        return Some(r.to_string());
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
    ('\u{2500}'..='\u{259f}').contains(&c) || "|>❯›•·*".contains(c)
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
            let (last, ask) = srv.pane_rt(n).map_or((None, None), |rt| {
                let g = rt.inner.lock();
                (last_line(&g.term, &g.tracker), crate::ask::list_entry(&g))
            });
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
                "last_line": last,
                "cwd": p.cwd,
                "session": place.as_ref().map(|x| x.0.clone()),
                "tab": place.map(|x| x.1),
            });
            if let Some(a) = ask {
                row["ask"] = a;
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
        a.on_output(now);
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
        // Agents are never "stalled" or "prompt".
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
                    a.on_output(now);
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
            a.on_output(std::hint::black_box(t0));
        }
        eprintln!(
            "Attn::on_output: {:.2} ns/call",
            t0.elapsed().as_secs_f64() * 1e9 / f64::from(k)
        );
    }
}
