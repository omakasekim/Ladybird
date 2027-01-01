//! Pane status heuristics (ARCHITECTURE "Program Status Protocol") and agent detection.
//!
//! Precedence, strongest first:
//! 1. process exit (done / failed),
//! 2. what the program says of itself, OSC 7501 ([`crate::report`]) or OSC 7711 `status=`: the one that came last
//!    (heuristics then stay off for that program),
//! 3. OSC 133 command blocks for plain shells (C → working, D → done / failed by exit code),
//! 4. the screen ([`crate::question`]: a question → waiting; "esc to interrupt" → working),
//! 5. output timing (output → working, quiet 4 s → done for agents / idle for shells),
//!    BEL / OSC 9 / OSC 777 → waiting.
//!
//! All methods take `now`, so tests inject time. Call [`StatusTracker::next_deadline`] to sleep
//! exactly until the next possible change: no polling, idle CPU stays at zero.

use std::sync::Arc;
use std::time::{Duration, Instant};

use lb_proto::model::{Agent, RESTORED, StatusState, WHICH};
use serde::{Deserialize, Serialize};

use crate::Terminal;
use crate::question::{self, Question};
use crate::report::{Kind, Records, Report};

/// Tunable timings.
#[derive(Clone, Copy, Debug)]
pub struct Timings {
    /// Quiet time after work before an agent is `done` (a shell `idle`).
    pub done_after: Duration,
    /// Output within this long after a keypress counts as echo, not work.
    pub echo_window: Duration,
    /// Quiet time before the screen is checked for prompts.
    pub settle: Duration,
}

impl Default for Timings {
    fn default() -> Self {
        Timings {
            done_after: Duration::from_millis(4000),
            echo_window: Duration::from_millis(300),
            settle: Duration::from_millis(350),
        }
    }
}

/// A shell says that a command starts (OSC 133;C) before it has started the program, and a wrapper takes its
/// time until it has found the agent. So long after the command it is looked which program that is.
const LOOKS: [Duration; 4] = [
    Duration::from_millis(60),
    Duration::from_millis(200),
    Duration::from_millis(500),
    Duration::from_millis(1000),
];
/// Another program may follow in the same line (`make; claude`), and a shell without OSC 133 tells nothing.
/// So it is looked again after output, twice a second at most.
const NEXT_LOOK: Duration = Duration::from_millis(500);
/// A process group that has shown no agent for so long is searched less often (first the time, then the
/// pause): it may have many processes, and new ones all the time (`make -j`).
const RARER: [(Duration, Duration); 2] = [
    (Duration::from_secs(5), Duration::from_secs(2)),
    (Duration::from_secs(30), Duration::from_secs(5)),
];

/// So many of the last rows are searched for the user's own patterns and for signs of work.
const LAST_ROWS: usize = 12;

/// Detect a coding agent from a command line (`argv`), looking through interpreters
/// (`node …/claude`, `python -m aider`) and wrappers (`npx`, `env`).
///
/// ```
/// use lb_proto::model::Agent;
/// use lb_term::status::detect_agent;
/// let argv = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
/// assert_eq!(detect_agent(&argv(&["claude", "--continue"])), Some(Agent::Claude));
/// assert_eq!(detect_agent(&argv(&["python3", "-m", "aider"])), Some(Agent::Aider));
/// assert_eq!(detect_agent(&argv(&["vim", "notes.md"])), None);
/// ```
pub fn detect_agent(cmdline: &[String]) -> Option<Agent> {
    agent_at(cmdline).map(|(_, agent)| agent)
}

/// The agent of a command line, and which of its words names it.
fn agent_at(cmdline: &[String]) -> Option<(usize, Agent)> {
    if cmdline
        .first()
        .is_some_and(|a| a.contains(' ') && !a.starts_with(['/', '.']))
    {
        // No path but a title, which the program has written over its words (`npm install codex`).
        return None;
    }
    // `env NAME=value claude`
    let vars = match cmdline {
        [first, rest @ ..] if first.rsplit('/').next() == Some("env") => {
            rest.iter().take_while(|w| variable(w).is_some()).count()
        }
        _ => 0,
    };
    for (i, a) in cmdline.iter().enumerate() {
        if (1..=vars).contains(&i) {
            continue;
        }
        if i >= vars + 6 {
            break;
        }
        let a = a.as_str();
        let base = a.rsplit('/').next().unwrap_or(a);
        let base = base
            .strip_suffix(".js")
            .or_else(|| base.strip_suffix(".mjs"))
            .unwrap_or(base);
        let agent = match base {
            "claude" | "claude-code" => Agent::Claude,
            "codex" => Agent::Codex,
            "gemini" | "agy" | "antigravity" => Agent::Gemini,
            "aider" => Agent::Aider,
            "opencode" | "cursor-agent" | "amp" | "goose" | "crush" | "qwen" | "pi" | "copilot" => {
                Agent::Other
            }
            // `Python` is what a macOS framework build (python.org, Homebrew) runs as.
            "node" | "bun" | "deno" | "python" | "Python" | "python3" | "npx" | "bunx" | "pnpx"
            | "env" | "uv" | "uvx" | "run" | "exec" => continue,
            _ if base.starts_with("python3.") || a.starts_with('-') => continue,
            _ if is_package(a, "@anthropic-ai/claude-code") => Agent::Claude,
            _ if is_package(a, "@openai/codex") => Agent::Codex,
            _ if is_package(a, "@google/gemini-cli") => Agent::Gemini,
            _ => return None,
        };
        return Some((i, agent));
    }
    None
}

/// The name in `NAME=value`, as a shell and `env` take it in front of a command.
pub fn variable(word: &str) -> Option<&str> {
    let (name, _) = word.split_once('=')?;
    let mut chars = name.chars();
    let first = chars.next()?;
    let ok = |c: char| c.is_ascii_alphanumeric() || c == '_';
    ((first.is_ascii_alphabetic() || first == '_') && chars.all(ok)).then_some(name)
}

/// Whether a word names this package (`@openai/codex@latest`) or a file in it.
fn is_package(word: &str, package: &str) -> bool {
    let after = word.split_once(package).map(|(_, rest)| rest);
    after.is_some_and(|rest| rest.is_empty() || rest.starts_with(['/', '@']))
}

/// Whether a shell gives this exit code to a command that was only stopped (ctrl+z): 128 and the number of
/// SIGSTOP, SIGTSTP, SIGTTIN or SIGTTOU. macOS and Linux number them differently, but none of these
/// numbers ends a program on either.
pub fn is_stopped(exit_code: Option<i32>) -> bool {
    matches!(exit_code, Some(145..=150))
}

/// Serde: for the server that goes on with the pane (docs/ARCHITECTURE.md, "Replacing the server while
/// programs run"). Settings are not in it.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct StatusTracker {
    is_agent: bool,
    state: StatusState,
    reason: Option<String>,
    #[serde(skip)]
    timings: Timings,
    #[serde(with = "lb_common::mono::opt")]
    last_output: Option<Instant>,
    #[serde(with = "lb_common::mono::opt")]
    last_input: Option<Instant>,
    /// The last time the terminal itself wrote into the pane ([`StatusTracker::on_report`]).
    #[serde(with = "lb_common::mono::opt")]
    last_report: Option<Instant>,
    /// Work ended (done or failed) after the last input.
    ended_since_input: bool,
    /// Waiting because of a prompt/bell: needs input before output means work again.
    waiting_for_input: bool,
    /// It waits because of a question on the screen, not a bell or a notification.
    asked: bool,
    /// An interactive shell: what it prints before anybody typed is its greeting and its prompt.
    shell: bool,
    /// The program speaks OSC 7711.
    protocol: bool,
    /// It has done so since the running command started.
    reported: bool,
    /// What the program says with OSC 7501. While there is anything, nothing is guessed.
    records: Records,
    /// What it needs, when it is such a report that says that it waits.
    kind: Option<Kind>,
    /// The shell speaks OSC 133 and a command is running.
    command_running: bool,
    /// When that command started.
    #[serde(with = "lb_common::mono::opt")]
    command_at: Option<Instant>,
    /// When to look which program runs in the foreground.
    #[serde(with = "lb_common::mono::opt")]
    look_who: Option<Instant>,
    /// The process group that was there at the last look, since when, and when to search it again. Without it
    /// the next look searches.
    #[serde(skip)]
    front: Option<(i32, Instant, Instant)>,
    shell_integration: bool,
    /// When the screen may have changed last; `None` once it was looked at.
    #[serde(with = "lb_common::mono::opt")]
    stirred: Option<Instant>,
    /// Something was printed since then, it did not only get another size.
    printed: bool,
    exited: bool,
    /// Started again by a server restart, and nobody typed into it yet.
    restored: bool,
    /// User patterns (setting `attention.patterns`, lowercase) that also mean "waiting".
    #[serde(skip)]
    extra_waiting: Option<Arc<[String]>>,
}

impl Default for StatusTracker {
    fn default() -> StatusTracker {
        StatusTracker::new(false)
    }
}

impl StatusTracker {
    pub fn new(is_agent: bool) -> StatusTracker {
        StatusTracker::with_timings(is_agent, Timings::default())
    }

    pub fn with_timings(is_agent: bool, timings: Timings) -> StatusTracker {
        StatusTracker {
            is_agent,
            state: StatusState::Idle,
            reason: None,
            timings,
            last_output: None,
            last_input: None,
            last_report: None,
            ended_since_input: false,
            waiting_for_input: false,
            asked: false,
            shell: false,
            protocol: false,
            reported: false,
            records: Records::default(),
            kind: None,
            command_running: false,
            command_at: None,
            look_who: None,
            front: None,
            shell_integration: false,
            stirred: None,
            printed: false,
            exited: false,
            restored: false,
            extra_waiting: None,
        }
    }

    /// Extra "the program asks you something" patterns, matched like the built-in ones
    /// (case-insensitive substrings of the last screen lines, only once output settles).
    /// Patterns must already be lowercase; empty ones are ignored.
    pub fn set_extra_waiting(&mut self, patterns: Option<Arc<[String]>>) {
        self.extra_waiting = patterns.filter(|p| p.iter().any(|x| !x.is_empty()));
    }

    /// The pane runs an interactive shell.
    pub fn set_shell(&mut self, shell: bool) {
        self.shell = shell;
    }

    /// Quiet time after which the screen counts as drawn.
    pub fn settle(&self) -> Duration {
        self.timings.settle
    }

    /// Whether a shell command (OSC 133 C without D yet) is running.
    pub fn command_running(&self) -> bool {
        self.command_running
    }

    pub fn state(&self) -> StatusState {
        self.state
    }

    pub fn reason(&self) -> Option<&str> {
        self.reason.as_deref()
    }

    pub fn is_agent(&self) -> bool {
        self.is_agent
    }

    /// The foreground program changed (agent detection re-run by the host). Returns true if the state
    /// changed.
    pub fn set_agent(&mut self, is_agent: bool) -> bool {
        if self.is_agent == is_agent {
            return false;
        }
        self.is_agent = is_agent;
        // What was reported since the command started came from the agent itself.
        self.protocol &= is_agent && self.command_running && self.reported;
        if !is_agent {
            self.records.clear();
        }
        if is_agent || !self.shell || self.exited {
            // "idle" means something else of an agent.
            return self.stand();
        }
        // The agent has ended, and the shell goes on.
        if self.command_running {
            // With the rest of the line (`claude; make`).
            self.waiting_for_input = false;
            return self.set(StatusState::Working, None);
        }
        if self.shell_integration || self.state == StatusState::Working {
            // It has said itself how the command ended, or it is still printing.
            return false;
        }
        self.waiting_for_input = false;
        self.set(StatusState::Idle, None)
    }

    /// Whether it is time to look which program runs in the foreground, for
    /// [`set_agent`](Self::set_agent).
    pub fn who_due(&mut self, now: Instant) -> bool {
        if self.look_who.is_none_or(|t| t > now) {
            return false;
        }
        let started = self.command_at.filter(|_| !self.is_agent);
        let later = |t: Instant| LOOKS.iter().map(move |d| t + *d).find(|t| *t > now);
        self.look_who = started.and_then(later);
        true
    }

    /// Whether the process group in the foreground is to be searched for an agent, once
    /// [`who_due`](Self::who_due) has said that it is time to look.
    pub fn is_worth_a_search(&mut self, now: Instant, group: i32) -> bool {
        let known = self.front.filter(|(g, ..)| *g == group);
        let (_, since, again) = known.unwrap_or((group, now, now));
        if now < again {
            return false;
        }
        let there = now.saturating_duration_since(since);
        let rarer = RARER.iter().rev().find(|(after, _)| there >= *after);
        let pause = rarer.map_or(Duration::ZERO, |(_, pause)| *pause);
        self.front = Some((group, since, now + pause));
        true
    }

    /// Whether output can come from an agent that is not known yet, or not from the known one any more.
    fn who_is_open(&self) -> bool {
        if !self.shell {
            return !self.is_agent;
        }
        self.command_running || !self.shell_integration
    }

    /// An agent rests when it is quiet, also in a shell, where the command that it is goes on running.
    fn may_rest(&self) -> bool {
        self.state == StatusState::Working && (self.is_agent || !self.command_running)
    }

    /// Whether the current state came from the program itself (OSC 7501, OSC 7711 / manual).
    pub fn from_protocol(&self) -> bool {
        self.protocol || !self.records.is_empty()
    }

    /// The program waits for a word of the user, not for a permission: it said so itself.
    pub fn asks_for_input(&self) -> bool {
        self.state == StatusState::Waiting && matches!(self.kind, Some(Kind::Question | Kind::Auth))
    }

    fn set(&mut self, s: StatusState, reason: Option<String>) -> bool {
        if self.state == s && self.reason == reason {
            return false;
        }
        self.ended_since_input |= matches!(self.state, StatusState::Working | StatusState::Waiting)
            && matches!(s, StatusState::Done | StatusState::Failed);
        self.asked &= s == StatusState::Waiting;
        self.kind = None;
        self.state = s;
        self.reason = reason;
        true
    }

    fn heuristics_on(&self) -> bool {
        !self.exited && !self.from_protocol()
    }

    /// When the user typed into the pane last.
    pub fn last_input(&self) -> Option<Instant> {
        self.last_input
    }

    /// The program was started again by a server restart. An agent then shows its conversation and
    /// waits, whether it was finished or not: until somebody types, a guessed "done" says
    /// [`RESTORED`].
    pub fn set_restored(&mut self) {
        self.restored = true;
    }

    /// Whether work ended since then. Work can be over so fast that nobody sees the state change.
    pub fn ended_since_input(&self) -> bool {
        self.ended_since_input
    }

    /// The user typed into the pane.
    pub fn on_input(&mut self, now: Instant) {
        self.last_input = Some(now);
        self.ended_since_input = false;
        // Whoever chooses the conversation has not given it anything to do yet.
        self.restored &= self.asks_which();
        self.waiting_for_input = false;
    }

    /// The agent shows its conversations, and the user has to choose one ([`WHICH`]).
    fn asks_which(&self) -> bool {
        self.state == StatusState::Waiting && !self.asked && self.reason.as_deref() == Some(WHICH)
    }

    /// Enter was pressed in the agent's list of conversations. It shows the chosen one now.
    pub fn on_chosen(&mut self, now: Instant) -> bool {
        if !self.asks_which() || self.exited || self.protocol {
            return false;
        }
        self.waiting_for_input = false;
        if !self.records.is_empty() {
            self.set(StatusState::Working, None);
            self.stand();
            return true;
        }
        self.last_output = Some(now);
        self.set(StatusState::Working, None)
    }

    /// The terminal wrote into the pane by itself: it has the focus now, or the mouse moved over it.
    /// What the program draws because of that is no work, but nobody typed. Who only heard a bell has
    /// seen now what it was for.
    pub fn on_report(&mut self, now: Instant) {
        self.last_report = Some(now);
        self.waiting_for_input &= self.reason.as_deref() != Some("bell");
    }

    /// The screen got another size, which breaks its lines elsewhere.
    pub fn on_resize(&mut self, now: Instant) {
        self.stirred = Some(now);
    }

    /// PTY output arrived. Returns true if the state changed.
    pub fn on_output(&mut self, now: Instant, bytes: &[u8]) -> bool {
        if bytes.is_empty() {
            return false;
        }
        // Also when it is no work: the screen is looked at once this has settled.
        self.stirred = Some(now);
        self.printed = true;
        self.last_output = Some(now);
        if self.who_is_open() && !self.exited {
            self.look_who.get_or_insert(now + NEXT_LOOK);
        }
        if !self.heuristics_on() {
            return false;
        }
        let echo = [self.last_input, self.last_report]
            .into_iter()
            .flatten()
            .any(|t| now.saturating_duration_since(t) <= self.timings.echo_window);
        if echo || self.waiting_for_input {
            // Echo, or redraws while a prompt is showing: not work.
            return false;
        }
        if self.shell_integration && (!self.is_agent || self.shell && !self.command_running) {
            // Shell with OSC 133: command blocks decide. After the end of an agent it is the shell that prints.
            return false;
        }
        if self.shell && !self.is_agent && self.last_input.is_none() {
            // Nobody gave it anything to do yet.
            return false;
        }
        self.set(StatusState::Working, None)
    }

    /// BEL outside an escape sequence.
    pub fn on_bell(&mut self, _now: Instant) -> bool {
        // It rings for the question that is there, or beside it. The next look says whether it still is.
        let told = self.waiting_for_input && self.state == StatusState::Waiting;
        if !self.heuristics_on() || self.asked || told {
            return false;
        }
        self.waiting_for_input = true;
        self.set(StatusState::Waiting, Some("bell".into()))
    }

    /// OSC 9 / OSC 777 notification.
    pub fn on_notify(&mut self, _now: Instant, body: &str) -> bool {
        if !self.heuristics_on() || self.asked {
            return false;
        }
        self.waiting_for_input = true;
        let reason = if body.is_empty() {
            None
        } else {
            Some(body.chars().take(120).collect())
        };
        self.set(StatusState::Waiting, reason)
    }

    /// OSC 7711 `status=`: the program reports its own state.
    pub fn on_protocol(&mut self, state: StatusState, reason: Option<String>) -> bool {
        if self.exited {
            return false;
        }
        self.protocol = true;
        self.reported = true;
        self.waiting_for_input = state == StatusState::Waiting;
        self.set(state, reason)
    }

    /// OSC 7501: the program reports what it, or a part of it, is doing.
    pub fn on_program_report(&mut self, r: Report) -> bool {
        if self.exited {
            return false;
        }
        self.records.put(r);
        self.stand()
    }

    /// OSC 7501 `state=clear`: the program takes back what it said, all of it when there is no `id`.
    pub fn on_report_cleared(&mut self, now: Instant, id: &str) -> bool {
        if self.exited || self.records.is_empty() {
            return false;
        }
        self.records.remove(id);
        if !self.records.is_empty() {
            return self.stand();
        }
        if !self.heuristics_on() {
            return false;
        }
        // From here on it is guessed again, by what is on the screen and by how long it is quiet.
        self.stirred = Some(now);
        self.printed = true;
        self.last_output = Some(now);
        self.waiting_for_input = false;
        if self.state != StatusState::Waiting {
            return false;
        }
        self.set(StatusState::Working, None)
    }

    /// Takes on the state that the program's reports add up to.
    fn stand(&mut self) -> bool {
        let Some(mut s) = self.records.standing() else {
            return false;
        };
        if self.is_agent && s.state == StatusState::Idle {
            // It waits for a task, as an agent does whose turn is over. Whoever waits for its turn to end is told
            // by `done`, and by whether the user has seen it.
            s.state = StatusState::Done;
            s.reason = s.reason.or(self.restored.then(|| RESTORED.to_owned()));
        }
        if self.asks_which() && matches!(s.state, StatusState::Idle | StatusState::Done) {
            // It has nothing to do before the user has chosen the conversation.
            return false;
        }
        self.waiting_for_input = s.state == StatusState::Waiting;
        let another = self.kind != s.kind;
        let changed = self.set(s.state, s.reason);
        self.kind = s.kind;
        changed || another
    }

    /// The program has ended, and what it said of itself with it. What came out of it stays said, until the user
    /// does something else here.
    fn last_word(&mut self) -> Option<(StatusState, Option<String>)> {
        let s = self.records.result();
        self.records.clear();
        s.map(|s| (s.state, s.reason))
    }

    /// Manual override (`status.set`), same effect as the protocol.
    pub fn set_manual(&mut self, state: StatusState, reason: Option<String>) -> bool {
        self.on_protocol(state, reason)
    }

    /// OSC 133;A: a shell shows its prompt, so none of its commands runs.
    pub fn on_prompt(&mut self) -> bool {
        self.shell_integration = true;
        if self.is_agent {
            return false;
        }
        self.command_running = false;
        self.command_at = None;
        self.look_who = None;
        if !self.records.is_empty() {
            // Nothing that runs in front of the prompt can say more.
            let (state, reason) = self.last_word().unwrap_or((StatusState::Idle, None));
            self.waiting_for_input = false;
            return !self.protocol && self.set(state, reason);
        }
        if !self.heuristics_on() || self.state != StatusState::Working {
            return false;
        }
        self.set(StatusState::Idle, None)
    }

    /// OSC 133;C: a shell command started.
    pub fn on_command_start(&mut self, now: Instant) -> bool {
        self.shell_integration = true;
        self.command_running = true;
        self.reported = false;
        self.command_at = Some(now);
        self.look_who = self.shell.then(|| now + LOOKS[0]);
        self.front = None;
        self.waiting_for_input = false;
        // Said by something before this command.
        self.records.clear();
        if !self.heuristics_on() {
            return false;
        }
        self.last_output = Some(now);
        self.set(StatusState::Working, None)
    }

    /// OSC 133;D: a shell command finished. Exit status from the marker beats heuristics.
    pub fn on_command_end(&mut self, _now: Instant, exit_code: Option<i32>) -> bool {
        self.shell_integration = true;
        let was_running = std::mem::replace(&mut self.command_running, false);
        self.command_at = None;
        self.look_who = None;
        self.front = None;
        if !was_running || self.exited {
            return false;
        }
        // Whatever ran in the shell (maybe an agent that said what it does) has ended.
        self.protocol = false;
        self.waiting_for_input = false;
        let said = self.last_word();
        match exit_code {
            code if is_stopped(code) => self.set(StatusState::Idle, None),
            Some(c) if c != 0 => self.set(StatusState::Failed, Some(format!("exit {c}"))),
            _ => {
                let (state, reason) = said.unwrap_or((StatusState::Done, None));
                self.set(state, reason)
            }
        }
    }

    /// The pane's process exited.
    pub fn on_exit(&mut self, code: i32) -> StatusState {
        self.exited = true;
        self.look_who = None;
        let said = self.last_word();
        if code == 0 {
            let (state, reason) = said.unwrap_or((StatusState::Done, None));
            self.set(state, reason);
        } else {
            self.set(StatusState::Failed, Some(format!("exit {code}")));
        }
        self.state
    }

    /// Process restarted in the same pane.
    pub fn on_restart(&mut self) {
        let extra = self.extra_waiting.take();
        *self = StatusTracker {
            extra_waiting: extra,
            shell: self.shell,
            ..StatusTracker::with_timings(self.is_agent, self.timings)
        };
    }

    /// Time-based transitions. Returns the new state if it changed.
    pub fn tick(&mut self, now: Instant) -> Option<StatusState> {
        self.tick_inner(now, None)
    }

    /// Like [`tick`](Self::tick), and once output has settled, look at the last screen lines
    /// for permission prompts and busy indicators. Prefer this one.
    pub fn tick_with_screen(&mut self, now: Instant, term: &Terminal) -> Option<StatusState> {
        self.tick_inner(now, Some(term))
    }

    fn tick_inner(&mut self, now: Instant, term: Option<&Terminal>) -> Option<StatusState> {
        if !self.heuristics_on() {
            return None;
        }
        let before = (self.state, self.reason.clone());
        let since = |t: Option<Instant>| t.map(|t| now.saturating_duration_since(t));
        if since(self.stirred).is_some_and(|t| t >= self.timings.settle) {
            self.stirred = None;
            let printed = std::mem::take(&mut self.printed);
            // A question whose lines are only broken elsewhere stays, whatever it looks like now.
            if let Some(term) = term
                && (printed || !self.asked)
            {
                let lines = question::lines(term).into_iter();
                let rows: Vec<String> = lines.map(|(_, l)| l).collect();
                self.on_screen(&rows, usize::from(term.cols()));
            }
        }
        let quiet = since(self.last_output);
        if self.may_rest() && quiet.is_some_and(|q| q >= self.timings.done_after) {
            let next = if self.is_agent {
                StatusState::Done
            } else {
                StatusState::Idle
            };
            let why = (self.restored && self.is_agent).then(|| RESTORED.to_string());
            self.set(next, why);
        }
        (before != (self.state, self.reason.clone())).then_some(self.state)
    }

    /// Look at the lines on the screen, `cols` wide, from the top to the last one with text. Returns
    /// true on change.
    fn on_screen(&mut self, rows: &[String], cols: usize) -> bool {
        if !self.heuristics_on() {
            return false;
        }
        let last = &rows[rows.len().saturating_sub(LAST_ROWS)..];
        // At the prompt of a shell with OSC 133 no program asks; the text is from earlier commands.
        let at_prompt = self.shell_integration && !self.is_agent && !self.command_running;
        let found = if at_prompt {
            None
        } else {
            question::find(rows, cols).or_else(|| self.own_pattern(rows, last))
        };
        if let Some(q) = found {
            self.waiting_for_input = true;
            let reason = q.text.filter(|t| !t.is_empty());
            let changed = self.set(
                StatusState::Waiting,
                Some(reason.unwrap_or_else(|| "permission".into())),
            );
            self.asked = true;
            return changed;
        }
        if self.asked {
            // Answered here or elsewhere, or withdrawn: the question is gone.
            self.waiting_for_input = false;
            return self.set(StatusState::Working, None);
        }
        if self.is_agent && !self.waiting_for_input && question::is_busy(last) {
            return self.set(StatusState::Working, None);
        }
        false
    }

    /// One of the user's own patterns (setting `attention.patterns`).
    fn own_pattern(&self, rows: &[String], last: &[String]) -> Option<Question> {
        let own = self.extra_waiting.as_deref()?;
        let at = last.iter().rposition(|l| {
            let l = l.to_lowercase();
            own.iter().any(|p| !p.is_empty() && l.contains(p.as_str()))
        })?;
        let asks = |l: &&String| l.contains('?');
        let line = last.iter().rev().find(asks).unwrap_or(&last[at]);
        let line = line.trim_matches(|c: char| c.is_whitespace() || question::is_frame(c));
        let row = rows.len() - last.len() + at;
        Some(Question {
            text: Some(crate::clean_text(line).chars().take(120).collect()),
            row,
            last: row,
        })
    }

    /// When to call `tick` next (None: nothing pending, sleep until the next event).
    pub fn next_deadline(&self) -> Option<Instant> {
        if !self.heuristics_on() {
            return self.look_who;
        }
        let look = self.stirred.map(|t| t + self.timings.settle);
        let done = self
            .last_output
            .filter(|_| self.may_rest())
            .map(|t| t + self.timings.done_after);
        [self.look_who, look, done].into_iter().flatten().min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_owned()).collect()
    }

    /// Another server goes on with the pane: the same state, and the same times to look again.
    #[test]
    fn another_tracker_goes_on() {
        let t = Instant::now();
        let mut agent = StatusTracker::new(true);
        agent.on_input(t);
        agent.on_output(t + Duration::from_secs(1), b"thinking");
        agent.on_report(t + Duration::from_secs(2));
        let mut shell = StatusTracker::new(false);
        shell.set_shell(true);
        shell.on_command_start(t);
        assert!(shell.who_due(t + LOOKS[0]), "an agent may have been typed");
        for a in [agent, shell] {
            let text = serde_json::to_string(&a).unwrap();
            let mut b: StatusTracker = serde_json::from_str(&text).unwrap();
            assert_eq!(format!("{a:?}"), format!("{b:?}"));
            assert_eq!(b.state(), StatusState::Working);
            assert_eq!(a.next_deadline(), b.next_deadline());
            assert!(b.next_deadline().is_some());
            // What only saves work is not told: the other one searches once more.
            assert!(b.is_worth_a_search(t + Duration::from_secs(60), 7));
        }
    }

    #[test]
    fn detects_agents() {
        assert_eq!(detect_agent(&s(&["claude"])), Some(Agent::Claude));
        assert_eq!(
            detect_agent(&s(&["/opt/homebrew/bin/codex", "--full-auto"])),
            Some(Agent::Codex)
        );
        assert_eq!(
            detect_agent(&s(&[
                "node",
                "/usr/local/lib/node_modules/@google/gemini-cli/dist/index.js"
            ])),
            Some(Agent::Gemini)
        );
        assert_eq!(
            detect_agent(&s(&["node", "/Users/x/.npm/bin/claude", "--resume"])),
            Some(Agent::Claude)
        );
        assert_eq!(
            detect_agent(&s(&["python3", "-m", "aider"])),
            Some(Agent::Aider)
        );
        assert_eq!(
            detect_agent(&s(&[
                "/opt/homebrew/Frameworks/Python.app/Contents/MacOS/Python",
                "/opt/homebrew/bin/aider"
            ])),
            Some(Agent::Aider)
        );
        assert_eq!(
            detect_agent(&s(&["npx", "-y", "@anthropic-ai/claude-code"])),
            Some(Agent::Claude)
        );
        assert_eq!(
            detect_agent(&s(&["agy", "--model", "x"])),
            Some(Agent::Gemini)
        );
        assert_eq!(detect_agent(&s(&["opencode"])), Some(Agent::Other));
        let env = "env A=/x/y B= C=1 D=2 E=3 F=4 npx -y @openai/codex";
        let env: Vec<&str> = env.split(' ').collect();
        assert_eq!(detect_agent(&s(&env)), Some(Agent::Codex));
        assert_eq!(detect_agent(&s(&["env", "A=claude", "vim"])), None);
        assert_eq!(detect_agent(&s(&["zsh", "-l"])), None);
        assert_eq!(detect_agent(&s(&["vim", "claude.md"])), None);
        assert_eq!(detect_agent(&[]), None);
        for none in [
            &["git", "log", "--", "claude"][..],
            &["npm", "install", "@anthropic-ai/claude-code"],
            // npm writes its title over its words, node and the rest are gone then.
            &["npm install @anthropic-ai/claude-code", "", ""],
            &["npm exec claude", ""],
            // Another package, and a project in a folder with such a name.
            &["npx", "@openai/codex-tools"],
            &["node", "/src/claude-code-viewer/node_modules/.bin/vite"],
            &["python3", "-m", "pip", "install", "aider"],
        ] {
            assert_eq!(detect_agent(&s(none)), None, "{none:?}");
        }
        let modules = "/opt/homebrew/lib/node_modules";
        for (path, agent) in [
            ("@anthropic-ai/claude-code/cli.js", Agent::Claude),
            ("@openai/codex/dist/main.js", Agent::Codex),
        ] {
            let argv = s(&["node", &format!("{modules}/{path}")]);
            assert_eq!(detect_agent(&argv), Some(agent), "{path}");
        }
        assert_eq!(
            detect_agent(&s(&["npx", "@openai/codex@latest"])),
            Some(Agent::Codex)
        );
        assert_eq!(
            detect_agent(&s(&["/Users/x/My Tools/claude"])),
            Some(Agent::Claude)
        );
    }

    #[test]
    fn an_agent_that_is_typed_into_a_shell() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut s = StatusTracker::new(false);
        s.set_shell(true);
        s.on_prompt();
        assert_eq!(s.next_deadline(), None);
        s.on_input(at(0));
        s.on_command_start(at(0));
        for ms in [60, 200, 500, 1000] {
            assert_eq!(s.next_deadline(), Some(at(ms)));
            assert!(!s.who_due(at(ms - 1)) && s.who_due(at(ms)));
        }
        // Then only after output, twice a second at most.
        assert_eq!(s.next_deadline(), None);
        s.on_output(at(2000), b"Now using node v22");
        s.on_output(at(2400), b"\r\n");
        assert!(!s.who_due(at(2499)) && s.who_due(at(2500)));
        assert_eq!(s.state(), StatusState::Working);
        s.on_output(at(3000), b"Welcome");
        assert!(!s.set_agent(true));
        assert_eq!(s.tick(at(7000)), Some(StatusState::Done));
        s.on_input(at(8000));
        s.on_output(at(9000), b"thinking");
        assert_eq!(s.state(), StatusState::Working);
        assert_eq!(s.tick(at(13_000)), Some(StatusState::Done));
        // It ends, and the rest of the line runs: quiet or not, that has not finished.
        assert!(s.set_agent(false));
        assert_eq!(s.state(), StatusState::Working);
        assert_eq!(s.tick(at(60_000)), None);
        s.on_command_end(at(60_000), Some(1));
        assert_eq!(s.state(), StatusState::Failed);
        assert_eq!(s.next_deadline(), None);
    }

    /// An agent that takes its time to end, and the prompt after it: that is no work of the agent, which is only
    /// forgotten a moment later.
    #[test]
    fn the_prompt_after_an_agent_is_no_work() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        for (code, state) in [(0, StatusState::Done), (148, StatusState::Idle)] {
            let mut s = StatusTracker::new(false);
            s.set_shell(true);
            s.on_prompt();
            s.on_command_start(at(0));
            s.set_agent(true);
            s.on_output(at(500), b"thinking");
            s.tick(at(5000));
            s.on_input(at(6000));
            s.on_command_end(at(7000), Some(code));
            s.on_prompt();
            s.on_output(at(7000), b"$ ");
            assert_eq!(s.state(), state, "{code}");
            assert!(!s.set_agent(false));
            assert_eq!(s.tick(at(60_000)), None);
            assert_eq!(s.state(), state, "{code}");
        }
    }

    /// It may do so before it is known here. What was there before it does not count.
    #[test]
    fn an_agent_that_says_its_state_right_away() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        for (before, then) in [(false, StatusState::Working), (true, StatusState::Done)] {
            let mut s = StatusTracker::new(false);
            s.set_shell(true);
            s.on_prompt();
            if before {
                s.set_manual(StatusState::Working, None);
            }
            s.on_command_start(at(0));
            if !before {
                s.on_protocol(StatusState::Working, None);
            }
            s.on_output(at(400), b"Welcome");
            s.set_agent(true);
            s.on_output(at(500), b"thinking");
            s.tick(at(60_000));
            assert_eq!(s.state(), then, "reported before: {before}");
        }
    }

    /// `state=…` as a program prints it (OSC 7501).
    fn says(s: &mut StatusTracker, now: Instant, body: &str) -> bool {
        match crate::report::read(body.as_bytes()).expect(body) {
            crate::report::Said::Report(r) => s.on_program_report(r),
            crate::report::Said::Clear(id) => s.on_report_cleared(now, &id),
            crate::report::Said::Question => false,
        }
    }

    /// An agent that thinks for a minute without a word is at work, and one that says that it is done is done
    /// without 4 s of silence.
    #[test]
    fn what_an_agent_reports_is_not_guessed() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut s = StatusTracker::new(true);
        s.on_output(at(0), b"Welcome");
        assert!(says(&mut s, at(10), "state=idle"));
        assert_eq!((s.state(), s.from_protocol()), (StatusState::Done, true));
        s.on_input(at(1000));
        assert!(says(&mut s, at(1100), "state=working"));
        assert_eq!(s.next_deadline(), None);
        assert_eq!(s.tick(at(61_000)), None);
        assert!(!s.on_bell(at(61_000)) && !s.on_notify(at(61_000), "look"));
        assert_eq!(s.state(), StatusState::Working);
        // "Overwrite?"
        assert!(says(
            &mut s,
            at(62_000),
            "state=blocked:kind=permission:msg=T3ZlcndyaXRlPw=="
        ));
        assert_eq!(
            (s.state(), s.reason(), s.asks_for_input()),
            (StatusState::Waiting, Some("Overwrite?"), false)
        );
        // The same words for something else that it needs are another wait.
        assert!(says(
            &mut s,
            at(62_500),
            "state=blocked:kind=question:msg=T3ZlcndyaXRlPw=="
        ));
        assert!(s.asks_for_input());
        assert!(says(&mut s, at(63_000), "state=done"));
        assert_eq!((s.state(), s.reason()), (StatusState::Done, None));
        assert!(s.ended_since_input() && !s.asks_for_input());
        assert!(says(&mut s, at(64_000), "state=error:msg=T3ZlcndyaXRlPw=="));
        assert_eq!(s.state(), StatusState::Failed);
    }

    /// A program that is no agent says what it does too, and then it is idle when it says so.
    #[test]
    fn what_a_program_reports_ends_with_its_command() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let start = || {
            let mut s = StatusTracker::new(false);
            s.set_shell(true);
            s.on_prompt();
            s.on_command_start(at(0));
            s
        };
        let mut s = start();
        says(&mut s, at(1), "state=idle");
        assert_eq!(s.state(), StatusState::Idle);
        for (body, code, state, reason) in [
            // "Upgraded 12"
            (
                "state=done:msg=VXBncmFkZWQgMTI=",
                0,
                StatusState::Done,
                Some("Upgraded 12"),
            ),
            (
                "state=error:msg=VXBncmFkZWQgMTI=",
                0,
                StatusState::Failed,
                Some("Upgraded 12"),
            ),
            (
                "state=done:msg=VXBncmFkZWQgMTI=",
                3,
                StatusState::Failed,
                Some("exit 3"),
            ),
            (
                "state=working:msg=VXBncmFkZWQgMTI=",
                0,
                StatusState::Done,
                None,
            ),
            ("state=blocked", 148, StatusState::Idle, None),
        ] {
            let mut s = start();
            says(&mut s, at(1), body);
            s.on_command_end(at(2), Some(code));
            s.on_prompt();
            assert_eq!((s.state(), s.reason()), (state, reason), "{body} {code}");
            assert!(!s.from_protocol(), "{body}");
            s.on_command_start(at(5000));
            assert_eq!(
                (s.state(), s.reason()),
                (StatusState::Working, None),
                "{body}"
            );
        }
        // As the program of the pane itself.
        let mut s = StatusTracker::new(false);
        says(&mut s, at(1), "state=done:msg=VXBncmFkZWQgMTI=");
        assert_eq!(
            (s.on_exit(0), s.reason()),
            (StatusState::Done, Some("Upgraded 12"))
        );
        assert!(!says(&mut s, at(3), "state=working"), "it has ended");
        // A shell that only marks its prompt: what runs is over then, what came out is not.
        for (body, state) in [
            ("state=working", StatusState::Idle),
            ("state=done", StatusState::Done),
        ] {
            let mut s = StatusTracker::new(false);
            s.set_shell(true);
            says(&mut s, at(1), body);
            s.on_prompt();
            assert_eq!(s.state(), state, "{body}");
        }
    }

    #[test]
    fn a_program_that_takes_its_report_back_is_guessed_at_again() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut s = StatusTracker::new(true);
        s.on_output(at(0), b"x");
        says(&mut s, at(0), "state=working");
        says(
            &mut s,
            at(0),
            "state=blocked:id=helper:title=T3ZlcndyaXRlPw==",
        );
        assert_eq!(
            (s.state(), s.reason()),
            (StatusState::Waiting, Some("Overwrite?"))
        );
        // Only the helper: the agent goes on as it said.
        assert!(says(&mut s, at(9000), "state=clear:id=helper"));
        assert_eq!(s.state(), StatusState::Working);
        says(&mut s, at(9000), "state=blocked");
        assert!(says(&mut s, at(10_000), "state=clear"));
        assert_eq!(
            (s.state(), s.from_protocol()),
            (StatusState::Working, false)
        );
        assert_eq!(s.tick(at(13_999)), None);
        assert_eq!(s.tick(at(14_000)), Some(StatusState::Done));
        assert!(
            !says(&mut s, at(15_000), "state=clear"),
            "there is nothing left"
        );
    }

    /// Before it is known that the program is an agent, and after it has ended without a word in a shell that tells
    /// nothing.
    #[test]
    fn a_report_waits_for_the_agent_to_be_known() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        for integration in [true, false] {
            let mut s = StatusTracker::new(false);
            s.set_shell(true);
            if integration {
                s.on_prompt();
                s.on_command_start(at(0));
            }
            says(&mut s, at(10), "state=idle");
            assert_eq!(s.state(), StatusState::Idle);
            assert!(s.set_agent(true));
            assert_eq!(s.state(), StatusState::Done, "{integration}");
            says(&mut s, at(20), "state=blocked");
            s.set_agent(false);
            assert!(!s.from_protocol());
            assert_ne!(s.state(), StatusState::Waiting, "{integration}");
        }
    }

    /// After a restart the agent shows its conversations. That it has nothing to do does not end that wait.
    #[test]
    fn a_report_does_not_choose_the_conversation() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut s = StatusTracker::new(true);
        s.set_restored();
        s.on_notify(at(0), WHICH);
        assert!(!says(&mut s, at(10), "state=idle"));
        assert_eq!((s.state(), s.reason()), (StatusState::Waiting, Some(WHICH)));
        s.on_input(at(20));
        assert!(s.on_chosen(at(20)));
        assert_eq!(s.state(), StatusState::Done);
        let mut s = StatusTracker::new(true);
        s.set_restored();
        says(&mut s, at(10), "state=idle");
        assert_eq!((s.state(), s.reason()), (StatusState::Done, Some(RESTORED)));
    }

    /// Two ways to say it: the last one counts, and a new server goes on with both.
    #[test]
    fn whoever_spoke_last_is_right() {
        let now = Instant::now();
        let mut s = StatusTracker::new(true);
        says(&mut s, now, "state=working");
        assert!(s.set_manual(StatusState::Waiting, Some("by hand".into())));
        assert_eq!(s.state(), StatusState::Waiting);
        assert!(says(&mut s, now, "state=blocked:kind=auth:id=a/b"));
        let text = serde_json::to_string(&s).unwrap();
        let mut b: StatusTracker = serde_json::from_str(&text).unwrap();
        assert_eq!(format!("{s:?}"), format!("{b:?}"));
        assert!(b.asks_for_input());
        assert!(says(&mut b, now, "state=clear:id=a"));
        assert_eq!(b.state(), StatusState::Working);
        // One from before this was known.
        let mut old = serde_json::to_value(StatusTracker::new(true)).unwrap();
        let fields = old.as_object_mut().unwrap();
        assert!(fields.remove("records").is_some() && fields.remove("kind").is_some());
        assert!(serde_json::from_value::<StatusTracker>(old).is_ok());
    }

    #[test]
    fn an_agent_in_a_shell_that_tells_nothing() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut s = StatusTracker::new(false);
        s.set_shell(true);
        s.on_input(at(0));
        s.on_output(at(10), b"claude\r\nWelcome");
        assert!(!s.who_due(at(509)) && s.who_due(at(510)));
        s.set_agent(true);
        s.on_input(at(1000));
        s.on_output(at(2000), b"thinking");
        assert_eq!(s.tick(at(6000)), Some(StatusState::Done));
        // Back at the prompt, which is no end of anything.
        s.on_input(at(7000));
        s.on_output(at(7010), b"$ ");
        assert!(s.who_due(at(7510)));
        assert!(s.set_agent(false));
        assert_eq!(s.state(), StatusState::Idle);
    }

    /// ctrl+z is no failure, whatever number the system has for the signal.
    #[test]
    fn a_command_that_is_put_aside() {
        for (code, state) in [
            (146, StatusState::Idle),
            (148, StatusState::Idle),
            (143, StatusState::Failed),
            (1, StatusState::Failed),
            (0, StatusState::Done),
        ] {
            let mut s = StatusTracker::new(false);
            s.on_command_start(Instant::now());
            s.on_command_end(Instant::now(), Some(code));
            assert_eq!(s.state(), state, "{code}");
        }
    }

    /// A build has many processes and prints all the time.
    #[test]
    fn what_shows_no_agent_is_searched_less_and_less() {
        let t0 = Instant::now();
        let mut s = StatusTracker::new(false);
        s.set_shell(true);
        s.on_command_start(t0);
        let mut searched = Vec::new();
        for half in 1..=240 {
            let now = t0 + Duration::from_millis(half * 500);
            if s.is_worth_a_search(now, 7) {
                searched.push(half as f32 / 2.0);
            }
        }
        assert_eq!(&searched[..3], &[0.5, 1.0, 1.5]);
        let times =
            |from: f32, to: f32| searched.iter().filter(|t| (from..to).contains(*t)).count();
        assert_eq!((times(0.0, 5.5), times(5.5, 30.5)), (10, 13));
        assert_eq!(times(60.0, 120.0), 12);
        // The next command, or another one in the same line, is looked at right away.
        let now = t0 + Duration::from_millis(120_100);
        assert!(!s.is_worth_a_search(now, 7) && s.is_worth_a_search(now, 8));
        s.on_command_end(now, Some(0));
        s.on_command_start(now);
        assert!(s.is_worth_a_search(now, 8));
    }

    #[test]
    fn working_then_done_for_agents_idle_for_shells() {
        let t0 = Instant::now();
        let ms = |n: u64| t0 + Duration::from_millis(n);
        let mut a = StatusTracker::new(true);
        assert!(a.on_output(ms(0), b"thinking"));
        assert_eq!(a.state(), StatusState::Working);
        assert_eq!(a.next_deadline(), Some(ms(350)));
        assert_eq!(a.tick(ms(1000)), None);
        a.on_output(ms(2000), b"more");
        assert_eq!(a.tick(ms(5000)), None);
        assert_eq!(a.next_deadline(), Some(ms(6000)));
        assert_eq!(a.tick(ms(6000)), Some(StatusState::Done));
        assert_eq!(a.next_deadline(), None);

        let mut sh = StatusTracker::new(false);
        sh.on_output(ms(0), b"ls output");
        assert_eq!(sh.tick(ms(4000)), Some(StatusState::Idle));
    }

    #[test]
    fn echo_is_not_work() {
        let t0 = Instant::now();
        let ms = |n: u64| t0 + Duration::from_millis(n);
        let mut sh = StatusTracker::new(false);
        sh.on_input(ms(0));
        assert!(!sh.on_output(ms(20), b"l"));
        assert_eq!(sh.state(), StatusState::Idle);
        assert!(sh.on_output(ms(900), b"output of a slow command"));
    }

    #[test]
    fn bell_and_prompt_wait_until_input() {
        let t0 = Instant::now();
        let ms = |n: u64| t0 + Duration::from_millis(n);
        let mut a = StatusTracker::new(true);
        a.on_output(ms(0), b"x");
        assert!(a.on_bell(ms(10)));
        assert_eq!(a.state(), StatusState::Waiting);
        assert!(!a.on_output(ms(500), b"redraw"));
        assert_eq!(a.state(), StatusState::Waiting);
        a.on_input(ms(1000));
        assert!(a.on_output(ms(1500), b"working again"));
        assert_eq!(a.state(), StatusState::Working);

        let mut term = Terminal::new(60, 10, 100);
        term.feed(
            "╭──────╮\r\n│ Do you want to proceed?\r\n│ ❯ 1. Yes\r\n│   2. No\r\n".as_bytes(),
        );
        let mut b = StatusTracker::new(true);
        b.on_output(ms(0), b"x");
        assert_eq!(
            b.tick_with_screen(ms(400), &term),
            Some(StatusState::Waiting)
        );
        assert_eq!(b.reason(), Some("Do you want to proceed?"));
        assert_eq!(b.tick_with_screen(ms(900), &term), None);
    }

    #[test]
    fn extra_patterns_mean_waiting() {
        let mut term = Terminal::new(60, 5, 100);
        term.feed("Deploy to PROD now? type the name to confirm".as_bytes());
        let t0 = Instant::now();
        let mut a = StatusTracker::new(true);
        a.on_output(t0, b"x");
        assert_eq!(
            a.tick_with_screen(t0 + Duration::from_millis(400), &term),
            None
        );
        let mut b = StatusTracker::new(true);
        b.set_extra_waiting(Some(vec!["type the name to confirm".to_string()].into()));
        b.on_output(t0, b"x");
        assert_eq!(
            b.tick_with_screen(t0 + Duration::from_millis(400), &term),
            Some(StatusState::Waiting)
        );
        b.on_restart();
        assert!(b.extra_waiting.is_some());
        let mut c = StatusTracker::new(true);
        c.set_extra_waiting(Some(vec![String::new()].into()));
        assert!(c.extra_waiting.is_none());
    }

    #[test]
    fn busy_indicator_keeps_working() {
        let mut term = Terminal::new(60, 5, 100);
        term.feed("✻ Pondering… (12s · esc to interrupt)".as_bytes());
        let t0 = Instant::now();
        let mut a = StatusTracker::new(true);
        a.on_output(t0, b"x");
        a.tick_with_screen(t0 + Duration::from_millis(400), &term);
        assert_eq!(a.state(), StatusState::Working);
    }

    #[test]
    fn protocol_beats_heuristics_and_exit_beats_all() {
        let t0 = Instant::now();
        let mut a = StatusTracker::new(true);
        a.on_protocol(StatusState::Waiting, Some("review".into()));
        assert!(!a.on_output(t0, b"x"));
        assert_eq!(a.tick(t0 + Duration::from_secs(10)), None);
        assert_eq!(a.state(), StatusState::Waiting);
        assert_eq!(a.on_exit(3), StatusState::Failed);
        assert_eq!(a.reason(), Some("exit 3"));
        assert!(!a.on_protocol(StatusState::Working, None));
    }

    #[test]
    fn shell_blocks_decide_for_shells() {
        let t0 = Instant::now();
        let ms = |n: u64| t0 + Duration::from_millis(n);
        let mut sh = StatusTracker::new(false);
        assert!(sh.on_command_start(ms(0)));
        sh.on_output(ms(10), b"compiling");
        assert_eq!(sh.tick(ms(60_000)), None);
        assert_eq!(sh.state(), StatusState::Working);
        assert!(sh.on_command_end(ms(61_000), Some(2)));
        assert_eq!(
            (sh.state(), sh.reason()),
            (StatusState::Failed, Some("exit 2"))
        );
        sh.on_input(ms(70_000));
        sh.on_output(ms(71_000), b"prompt redraw");
        assert_eq!(sh.state(), StatusState::Failed);
        sh.on_command_start(ms(72_000));
        assert!(sh.on_command_end(ms(73_000), Some(0)));
        assert_eq!(sh.state(), StatusState::Done);
    }

    #[test]
    fn a_resumed_agent_is_not_taken_for_finished() {
        let t0 = Instant::now();
        let ms = |n: u64| t0 + Duration::from_millis(n);
        let mut s = StatusTracker::new(true);
        s.set_restored();
        s.on_output(ms(0), b"the conversation so far");
        assert_eq!(s.tick(ms(9000)), Some(StatusState::Done));
        assert_eq!(s.reason(), Some(RESTORED));
        s.on_input(ms(9100));
        s.on_output(ms(9900), b"on it");
        assert_eq!(s.tick(ms(20000)), Some(StatusState::Done));
        assert_eq!(s.reason(), None);
        // What the agent says itself is not a guess.
        let mut s = StatusTracker::new(true);
        s.set_restored();
        s.on_protocol(StatusState::Done, None);
        assert_eq!(s.reason(), None);
    }

    #[test]
    fn work_that_ends_at_once_is_remembered_until_the_next_input() {
        let t0 = Instant::now();
        let mut s = StatusTracker::new(true);
        s.on_protocol(StatusState::Done, None);
        assert!(!s.ended_since_input(), "nothing was working");
        s.on_input(t0);
        s.on_protocol(StatusState::Working, None);
        assert!(!s.ended_since_input());
        s.on_protocol(StatusState::Done, None);
        assert!(s.ended_since_input() && s.last_input() == Some(t0));
        s.on_input(t0);
        assert!(!s.ended_since_input());
    }

    /// It waits until Enter chooses a conversation. That is no work, however quick the agent shows
    /// it, and what a restart brought back is still not finished by itself.
    #[test]
    fn a_choice_of_a_conversation_is_no_work() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        for restored in [true, false] {
            let mut s = StatusTracker::new(true);
            if restored {
                s.set_restored();
            }
            assert!(!s.on_chosen(at(0)));
            s.on_notify(at(0), WHICH);
            s.on_output(at(10), b"the list");
            s.on_input(at(5000));
            s.on_output(at(5010), b"the next one is marked");
            s.tick(at(10_000));
            assert_eq!((s.state(), s.reason()), (StatusState::Waiting, Some(WHICH)));
            s.on_input(at(11_000));
            assert!(s.on_chosen(at(11_000)) && !s.on_chosen(at(11_001)));
            s.on_output(at(11_010), b"the conversation");
            assert_eq!(s.state(), StatusState::Working);
            s.tick(at(15_100));
            let why = restored.then_some(RESTORED);
            assert_eq!((s.state(), s.reason()), (StatusState::Done, why));
            s.on_input(at(16_000));
            s.on_output(at(17_000), b"work");
            s.tick(at(22_000));
            assert_eq!((s.state(), s.reason()), (StatusState::Done, None));
        }
    }

    /// What follows an answer at once comes within the time that counts as its echo.
    #[test]
    fn a_question_that_is_gone_after_the_answer_waits_no_more() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut term = Terminal::new(40, 5, 100);
        let mut st = StatusTracker::new(true);
        let show = |st: &mut StatusTracker, term: &mut Terminal, ms: u64, b: &[u8]| {
            term.feed(b);
            st.on_output(at(ms), b);
        };
        show(&mut st, &mut term, 0, b"Overwrite? [y/N] ");
        st.tick_with_screen(at(5_000), &term);
        assert_eq!(st.state(), StatusState::Waiting);
        // The echo alone answers nothing yet.
        st.on_input(at(6_000));
        show(&mut st, &mut term, 6_001, b"y");
        assert!(st.next_deadline().is_some());
        st.tick_with_screen(at(8_000), &term);
        assert_eq!(st.state(), StatusState::Waiting);
        // Moving in a menu redraws it: the question never went away.
        st.on_input(at(9_000));
        show(&mut st, &mut term, 9_001, b"\x1b[2J\x1b[H");
        st.tick_with_screen(at(9_002), &term);
        assert_eq!(st.state(), StatusState::Waiting, "half a redraw");
        show(&mut st, &mut term, 9_003, b"Overwrite? [y/N] ");
        st.tick_with_screen(at(11_000), &term);
        assert_eq!(st.state(), StatusState::Waiting);
        // The answer, and the last output there is.
        st.on_input(at(12_000));
        show(&mut st, &mut term, 12_001, b"\x1b[2J\x1b[Hall done\r\n");
        let due = st.next_deadline().expect("looked at again");
        st.tick_with_screen(due, &term);
        assert_eq!(st.state(), StatusState::Working);
        let due = st.next_deadline().expect("and once more");
        st.tick_with_screen(due, &term);
        assert_eq!((st.state(), st.reason()), (StatusState::Done, None));
    }

    /// A shell that shows its greeting and its prompt does nothing, with OSC 133 or without.
    #[test]
    fn a_fresh_shell_does_not_work() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut sh = StatusTracker::new(false);
        sh.set_shell(true);
        assert!(!sh.on_output(at(0), b"Welcome\r\n$ "));
        sh.on_restart();
        assert!(!sh.on_output(at(1), b"$ "));
        assert_eq!(sh.state(), StatusState::Idle);
        // From its first command on, output is work.
        sh.on_input(at(1000));
        assert!(sh.on_output(at(2000), b"compiling"));
        assert_eq!(sh.state(), StatusState::Working);
        // Another program is no shell.
        let mut other = StatusTracker::new(false);
        assert!(other.on_output(at(0), b"listening on port 80"));
        // It turns out to be one: whatever ran before the prompt is over.
        assert!(other.on_prompt());
        assert_eq!(other.state(), StatusState::Idle);
        // A prompt ends a command whose end was never told.
        other.on_command_start(at(10));
        assert!(other.on_prompt() && !other.command_running());
        assert_eq!(other.state(), StatusState::Idle);
        // An agent in the pane decides for itself.
        let mut agent = StatusTracker::new(true);
        agent.on_output(at(0), b"thinking");
        assert!(!agent.on_prompt());
        assert_eq!(agent.state(), StatusState::Working);
    }

    /// Answered elsewhere, or withdrawn after a time: nobody typed here.
    #[test]
    fn a_question_that_goes_away_by_itself_waits_no_more() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut term = Terminal::new(40, 8, 100);
        let mut st = StatusTracker::new(true);
        let q = "Proceed?\r\n❯ 1. Yes\r\n  2. No".as_bytes();
        term.feed(q);
        st.on_output(at(0), q);
        assert_eq!(
            st.tick_with_screen(at(400), &term),
            Some(StatusState::Waiting)
        );
        let gone = b"\x1b[2J\x1b[HNo answer, going on.";
        term.feed(gone);
        st.on_output(at(60_000), gone);
        // Not while it is still being drawn.
        assert_eq!(st.next_deadline(), Some(at(60_350)));
        assert_eq!(
            st.tick_with_screen(at(60_350), &term),
            Some(StatusState::Working)
        );
        assert_eq!(
            st.tick_with_screen(at(64_000), &term),
            Some(StatusState::Done)
        );
    }

    /// The next question follows at once: the state never leaves "waiting", the reason is the new one.
    /// Moving in a menu, and drawing it again, change nothing.
    #[test]
    fn the_next_question_takes_over() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut term = Terminal::new(40, 8, 100);
        let mut st = StatusTracker::new(true);
        let mut show = |st: &mut StatusTracker, ms: u64, ask: &str, marked: usize| {
            let m = |i| if i == marked { '❯' } else { ' ' };
            let s = format!("\x1b[2J\x1b[H{ask}\r\n{} 1. Yes\r\n{} 2. No", m(1), m(2));
            term.feed(s.as_bytes());
            st.on_output(at(ms), s.as_bytes());
            st.tick_with_screen(at(ms + 400), &term)
        };
        assert!(show(&mut st, 0, "Run a?", 1).is_some());
        st.on_input(at(1000));
        assert_eq!(show(&mut st, 1010, "Run a?", 2), None);
        st.on_input(at(2000));
        assert_eq!(show(&mut st, 2010, "Run b?", 1), Some(StatusState::Waiting));
        assert_eq!(st.reason(), Some("Run b?"));
    }

    /// A bell or a notification that comes with a question, or beside it, does not take its place.
    #[test]
    fn a_bell_does_not_replace_a_question() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut term = Terminal::new(40, 8, 100);
        let mut st = StatusTracker::new(true);
        let q = "Proceed?\r\n❯ 1. Yes\r\n  2. No".as_bytes();
        term.feed(q);
        // It rings while it draws: nobody knows of a question yet.
        assert!(st.on_bell(at(0)));
        st.on_output(at(0), q);
        assert_eq!(st.reason(), Some("bell"));
        assert_eq!(
            st.tick_with_screen(at(350), &term),
            Some(StatusState::Waiting)
        );
        assert_eq!(st.reason(), Some("Proceed?"));
        assert!(!st.on_bell(at(1000)) && !st.on_notify(at(1000), "Claude needs you"));
        assert_eq!(st.reason(), Some("Proceed?"));
        st.on_output(at(1000), b"\x07");
        assert_eq!(st.tick_with_screen(at(1350), &term), None);
        // Once it is gone, a bell is one again.
        let gone = b"\x1b[2J\x1b[Hdone";
        term.feed(gone);
        st.on_input(at(2000));
        st.on_output(at(2001), gone);
        st.tick_with_screen(at(2400), &term);
        assert_eq!(st.state(), StatusState::Working);
        assert!(st.on_bell(at(2500)));
        assert_eq!(st.reason(), Some("bell"));
    }

    /// Another size is a reason to look, but what was asked is not gone because its lines are broken.
    #[test]
    fn a_new_size_is_looked_at_and_takes_nothing_away() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let q = "Do you want to go on?\r\n❯ 1. Yes, and do not ask again\r\n  2. No".as_bytes();
        let mut term = Terminal::new(40, 8, 100);
        let mut st = StatusTracker::new(true);
        term.feed(q);
        st.on_output(at(0), q);
        st.tick_with_screen(at(400), &term);
        assert_eq!(st.reason(), Some("Do you want to go on?"));
        term.resize(5, 8);
        st.on_resize(at(1000));
        assert_eq!(st.next_deadline(), Some(at(1350)));
        assert_eq!(st.tick_with_screen(at(1350), &term), None);
        assert_eq!(st.reason(), Some("Do you want to go on?"));
        assert_eq!(st.next_deadline(), None, "looked at once");
        // The program draws something else into the new size.
        let gone = b"\x1b[2J\x1b[Hok";
        term.feed(gone);
        st.on_output(at(2000), gone);
        assert_eq!(
            st.tick_with_screen(at(2400), &term),
            Some(StatusState::Working)
        );
        // Lines that the width of the screen has broken are read as they were printed.
        let mut term = Terminal::new(5, 20, 100);
        let mut st = StatusTracker::new(true);
        term.feed(q);
        st.on_output(at(0), q);
        st.tick_with_screen(at(400), &term);
        assert_eq!(st.reason(), Some("Do you want to go on?"));
        // One that did not fit before is found when there is room for it.
        let q = "Which one?\r\n❯ 1. The first\r\n  2. The second\r\n  3. The third".as_bytes();
        let mut term = Terminal::new(40, 2, 100);
        let mut st = StatusTracker::new(true);
        term.feed(q);
        st.on_output(at(0), q);
        st.tick_with_screen(at(400), &term);
        assert_ne!(st.state(), StatusState::Waiting);
        term.resize(40, 8);
        st.on_resize(at(1000));
        assert_eq!(
            st.tick_with_screen(at(1350), &term),
            Some(StatusState::Waiting)
        );
    }

    /// Switching to another window tells the program so. That is neither an answer nor a new task.
    #[test]
    fn a_focus_report_is_not_typing() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut a = StatusTracker::new(true);
        a.on_output(at(0), b"done");
        assert_eq!(a.tick(at(4000)), Some(StatusState::Done));
        a.on_report(at(5000));
        assert_eq!(a.last_input(), None);
        assert!(!a.on_output(at(5100), b"a dimmed cursor"));
        assert_eq!(a.state(), StatusState::Done);
        assert!(a.on_output(at(5500), b"work"));
    }
}
