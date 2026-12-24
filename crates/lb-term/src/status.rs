//! Pane status heuristics (ARCHITECTURE "Program Status Protocol") and agent detection.
//!
//! Precedence, strongest first:
//! 1. process exit (done / failed),
//! 2. OSC 7711 `status=` from the program (heuristics then stay off for that program),
//! 3. OSC 133 command blocks for plain shells (C → working, D → done / failed by exit code),
//! 4. the screen ([`crate::question`]: a question → waiting; "esc to interrupt" → working),
//! 5. output timing (output → working, quiet 4 s → done for agents / idle for shells),
//!    BEL / OSC 9 / OSC 777 → waiting.
//!
//! All methods take `now`, so tests inject time. Call [`StatusTracker::next_deadline`] to sleep
//! exactly until the next possible change: no polling, idle CPU stays at zero.

use std::sync::Arc;
use std::time::{Duration, Instant};

use lb_proto::model::{Agent, RESTORED, StatusState};

use crate::Terminal;
use crate::question::{self, Question};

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
    for (i, a) in cmdline.iter().enumerate() {
        if i >= 6 {
            break;
        }
        let a = a.as_str();
        let base = a.rsplit('/').next().unwrap_or(a);
        let base = base
            .strip_suffix(".js")
            .or_else(|| base.strip_suffix(".mjs"))
            .unwrap_or(base);
        match base {
            "claude" | "claude-code" => return Some(Agent::Claude),
            "codex" => return Some(Agent::Codex),
            "gemini" | "agy" | "antigravity" => return Some(Agent::Gemini),
            "aider" => return Some(Agent::Aider),
            "opencode" | "cursor-agent" | "amp" | "goose" | "crush" | "qwen" | "pi" | "copilot" => {
                return Some(Agent::Other);
            }
            // `Python` is what a macOS framework build (python.org, Homebrew) runs as.
            "node" | "bun" | "deno" | "python" | "Python" | "python3" | "npx" | "bunx" | "pnpx"
            | "env" | "uv" | "uvx" | "run" | "exec" => {}
            _ if base.starts_with("python3.") || a.starts_with('-') => {}
            // `@anthropic-ai/claude-code` and similar package specs or install paths.
            _ if a.contains("claude-code") => return Some(Agent::Claude),
            _ if a.contains("@openai/codex") => return Some(Agent::Codex),
            _ if a.contains("gemini-cli") => return Some(Agent::Gemini),
            _ => return None,
        }
    }
    None
}

/// Default resume command for a known agent (ARCHITECTURE "Persistence and restore").
pub fn default_resume(agent: Agent) -> Option<Vec<String>> {
    let v = |s: &[&str]| Some(s.iter().map(|x| (*x).to_owned()).collect());
    match agent {
        Agent::Claude => v(&["claude", "--continue"]),
        Agent::Codex => v(&["codex", "resume", "--last"]),
        Agent::Gemini | Agent::Aider | Agent::Other => None,
    }
}

#[derive(Clone, Debug)]
pub struct StatusTracker {
    is_agent: bool,
    state: StatusState,
    reason: Option<String>,
    timings: Timings,
    last_output: Option<Instant>,
    last_input: Option<Instant>,
    /// The last time the terminal itself wrote into the pane ([`StatusTracker::on_report`]).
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
    /// The shell speaks OSC 133 and a command is running.
    command_running: bool,
    shell_integration: bool,
    /// When the screen may have changed last; `None` once it was looked at.
    stirred: Option<Instant>,
    /// Something was printed since then, it did not only get another size.
    printed: bool,
    exited: bool,
    /// Started again by a server restart, and nobody typed into it yet.
    restored: bool,
    /// User patterns (setting `attention.patterns`, lowercase) that also mean "waiting".
    extra_waiting: Option<Arc<[String]>>,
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
            command_running: false,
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

    /// The foreground program changed (agent detection re-run by the host).
    pub fn set_agent(&mut self, is_agent: bool) {
        if self.is_agent != is_agent {
            self.is_agent = is_agent;
            self.protocol = false;
        }
    }

    /// Whether the current state came from the program itself (OSC 7711 / manual).
    pub fn from_protocol(&self) -> bool {
        self.protocol
    }

    fn set(&mut self, s: StatusState, reason: Option<String>) -> bool {
        if self.state == s && self.reason == reason {
            return false;
        }
        self.ended_since_input |= matches!(self.state, StatusState::Working | StatusState::Waiting)
            && matches!(s, StatusState::Done | StatusState::Failed);
        self.asked &= s == StatusState::Waiting;
        self.state = s;
        self.reason = reason;
        true
    }

    fn heuristics_on(&self) -> bool {
        !self.exited && !self.protocol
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
        self.restored = false;
        self.waiting_for_input = false;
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
        if self.shell_integration && !self.is_agent {
            // Shell with OSC 133: command blocks decide.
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
        self.waiting_for_input = state == StatusState::Waiting;
        self.set(state, reason)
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
        if !self.heuristics_on() || self.state != StatusState::Working {
            return false;
        }
        self.set(StatusState::Idle, None)
    }

    /// OSC 133;C: a shell command started.
    pub fn on_command_start(&mut self, now: Instant) -> bool {
        self.shell_integration = true;
        self.command_running = true;
        self.waiting_for_input = false;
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
        if !was_running || self.exited {
            return false;
        }
        // Whatever ran in the shell (maybe an agent speaking 7711) has ended.
        self.protocol = false;
        self.waiting_for_input = false;
        match exit_code {
            Some(c) if c != 0 => self.set(StatusState::Failed, Some(format!("exit {c}"))),
            _ => self.set(StatusState::Done, None),
        }
    }

    /// The pane's process exited.
    pub fn on_exit(&mut self, code: i32) -> StatusState {
        self.exited = true;
        if code == 0 {
            self.set(StatusState::Done, None);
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
        if self.state == StatusState::Working
            && !self.command_running
            && quiet.is_some_and(|q| q >= self.timings.done_after)
        {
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
            return None;
        }
        let look = self.stirred.map(|t| t + self.timings.settle);
        let done = self
            .last_output
            .filter(|_| self.state == StatusState::Working && !self.command_running)
            .map(|t| t + self.timings.done_after);
        [look, done].into_iter().flatten().min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_owned()).collect()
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
        assert_eq!(detect_agent(&s(&["zsh", "-l"])), None);
        assert_eq!(detect_agent(&s(&["vim", "claude.md"])), None);
        assert_eq!(detect_agent(&[]), None);
        assert_eq!(
            default_resume(Agent::Claude),
            Some(s(&["claude", "--continue"]))
        );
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
