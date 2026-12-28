//! Agents that somebody typed into a shell come back after a restart of the server: the shell starts as always,
//! and when it shows its prompt they are typed again (docs/sessions.md, "Agents and their conversations"). What is
//! typed is decided in resume.rs, for all panes at once.

use crate::pty::PaneRt;
use crate::resume::{Go, Seen, Typed, place_variable};
use crate::server::{Server, dim, is_error, lb_shell_join, prog_name};
use crate::{procinfo, shellint};
use lb_proto::model::Pane;
use lb_term::Modes;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// An agent that goes on with a conversation.
#[derive(Clone, Serialize, Deserialize)]
pub enum Going {
    /// It is typed as soon as its shell shows a prompt.
    Soon(Go, Typed),
    /// It was started then.
    Since(#[serde(with = "lb_common::mono")] Instant, Go),
}

/// An agent in a shell that has ended, with the command to go on that it had named.
#[derive(Clone, Serialize, Deserialize)]
pub struct Ended {
    #[serde(with = "lb_common::mono")]
    at: Instant,
    typed: Typed,
    resume: Option<Vec<String>>,
}

/// What only the server knows of all these, for the one that goes on with the panes (`handover`).
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Agents {
    pub going_on: HashMap<u32, Going>,
    pub ended: HashMap<u32, Ended>,
}

/// An agent that ends with an error so soon after it was told to go on has found nothing there.
pub const NOTHING_THERE: Duration = Duration::from_secs(30);
/// When the computer shuts down, the agents get their signal a moment before the server gets its own.
const SAME_END: Duration = Duration::from_secs(10);
/// How often it is looked whether a shell takes a command line, and for how long after its prompt has begun.
const LOOK: Duration = Duration::from_millis(20);
const LOOKS_FOR: Duration = Duration::from_secs(30);
/// After so many looks at a prompt its line editor is there too, where it does not say so (bash 3.2, fish).
const DRAWN: u32 = 10;
/// After so many the shell has read what somebody typed before it was ready. That may be a command.
const READ: u32 = 25;
/// Whoever typed so recently is still at it.
const TYPING: Duration = Duration::from_secs(1);

/// Wait until the shell in a pane, which has begun with its prompt, takes a command line, and nothing stands on it.
async fn takes_a_line(rt: &PaneRt) -> Option<Modes> {
    let (start, mut drawn) = (Instant::now(), 0);
    while start.elapsed() < LOOKS_FOR {
        tokio::time::sleep(LOOK).await;
        let Some(g) = rt.inner.try_lock() else {
            continue;
        };
        let modes = g.term.modes();
        let (free, looks) = match g.tracker.last_input() {
            Some(t) => {
                let empty = g.term.command_line_is_empty();
                (empty && t.elapsed() > TYPING, READ)
            }
            // Its line editor has asked for pastes.
            None if modes.bracketed_paste => (true, 1),
            None => (g.term.at_command_line(), DRAWN),
        };
        drawn = if free { drawn + 1 } else { 0 };
        if drawn >= looks {
            return Some(modes);
        }
    }
    None
}

/// What is typed into the shell of `p` for its agent to go on.
fn line(p: &Pane, typed: &Typed, go: &Go) -> Option<String> {
    typed.line(&go.command, prog_name(&p.command), &p.cwd, true)
}

/// The same for the user to type.
fn by_hand(p: &Pane, typed: &Typed, go: &Go) -> String {
    line(p, typed, go).unwrap_or_else(|| lb_shell_join(&go.command))
}

/// A copy of the agent in the shell of `p` runs in a pane of its own: with the variables that it has, or not by
/// itself, and this is to say to the user.
pub fn copied(p: &Pane, typed: &Typed, go: Go) -> Result<Go, Vec<u8>> {
    if !typed.lacks.is_empty() {
        let lacks = typed.lacks.join(", ");
        let line = by_hand(p, typed, &go);
        return Err(dim(&format!("Not kept: {lacks}. To go on: {line}")));
    }
    let with = |command: Vec<String>| {
        if typed.vars.is_empty() {
            return command;
        }
        let env = std::iter::once("env".to_string());
        env.chain(typed.vars.iter().cloned())
            .chain(command)
            .collect()
    };
    Ok(Go {
        command: with(go.command),
        fresh: go.fresh.map(with),
        ..go
    })
}

impl Server {
    /// How the agent with process `pid`, which runs in a shell, is typed again.
    pub fn typed_again(&self, seen: &Seen, pid: i32) -> Option<Typed> {
        let place = place_variable(seen.agent).and_then(|v| procinfo::variable_of(pid, v));
        let settings = self.config.read().result.settings.clone();
        let secret = |v: &str| crate::history::redact_with(&settings, &mut v.to_string()) > 0;
        seen.typed(place, procinfo::cwd_of(pid), secret)
    }

    /// How the agent that ran in the shell of `p` goes on, unless the user has to type it, and what to say in the
    /// pane first.
    pub fn types_again(
        &self,
        p: &Pane,
        typed: Typed,
        go: Option<Go>,
    ) -> (Option<(Go, Typed)>, Vec<u8>) {
        let Some(go) = go else {
            let command = lb_shell_join(&typed.command);
            return (None, dim(&format!("was running: {command}")));
        };
        let by_hand = |why: &str| {
            let text = dim(&format!("{why}To go on: {}", by_hand(p, &typed, &go)));
            (None, [dim(&go.note), text].concat())
        };
        if !typed.lacks.is_empty() {
            return by_hand(&format!("Not kept: {}. ", typed.lacks.join(", ")));
        }
        if !typed.cwd.is_empty() && !Path::new(&typed.cwd).is_dir() {
            return by_hand(&format!("Not found: {}. ", typed.cwd));
        }
        // Without its marks nobody knows when the shell is ready.
        let marks = self.setting_bool("shell_integration", true) && shellint::knows(&p.command);
        if !marks || line(p, &typed, &go).is_none() {
            return by_hand("");
        }
        let note = dim(&go.note);
        let command = go.command.clone();
        (Some((go, Typed { command, ..typed })), note)
    }

    /// The shell in this pane draws its prompt: the agent that is to go on in it is typed.
    pub fn types_agent(self: &Arc<Self>, rt: &Arc<PaneRt>) {
        let soon = |g: &Going| matches!(g, Going::Soon(..));
        if !self.going_on.lock().get(&rt.num).is_some_and(soon) {
            return;
        }
        let (srv, rt) = (self.clone(), rt.clone());
        self.rt.spawn(async move {
            let (modes, _pass) = loop {
                let modes = takes_a_line(&rt).await;
                if let Some(pass) = srv.gate.try_enter("typing an agent") {
                    break (modes, pass);
                }
                // Another server is about to take over, and does this itself ([`Server::types_on`]). When it does
                // not, somebody may have typed something meanwhile.
                srv.gate.opened().await;
            };
            if modes.is_none() {
                srv.gives_up(&rt);
                return;
            }
            let Some((go, typed)) = srv.take_soon(rt.num) else {
                return;
            };
            let at = |p: &Pane| (prog_name(&p.command).to_string(), p.cwd.clone());
            let pane = srv.model.lock().panes.get(&rt.num).map(at);
            let keys = pane.zip(modes).and_then(|((shell, cwd), modes)| {
                let line = typed.line(&go.command, &shell, &cwd, modes.bracketed_paste)?;
                let mut keys = Vec::new();
                lb_term::input::encode_paste(line.as_bytes(), &modes, &mut keys);
                keys.push(b'\r');
                Some(keys)
            });
            let Some(keys) = keys else {
                srv.has_no_agent(rt.num);
                return;
            };
            rt.inner.lock().tracker.set_restored();
            srv.goes_on(rt.num, &go);
            rt.write_input(&keys).await;
        });
    }

    /// These shells have just been started. One that does not say when it is ready, because its startup files have
    /// switched the integration off, gets its agent only from the user.
    pub fn types_in_time(self: &Arc<Self>, panes: Vec<Arc<PaneRt>>) {
        if panes.is_empty() {
            return;
        }
        let srv = self.clone();
        self.rt.spawn(async move {
            tokio::time::sleep(LOOKS_FOR).await;
            let _pass = srv.gate.enter("giving up an agent").await;
            for rt in panes {
                srv.gives_up(&rt);
            }
        });
    }

    /// The server before this one was still to type agents into some of these shells.
    #[cfg(unix)]
    pub(crate) fn types_on(self: &Arc<Self>) {
        let soon = |(n, g): (&u32, &Going)| matches!(g, Going::Soon(..)).then_some(*n);
        let soon: Vec<u32> = self.going_on.lock().iter().filter_map(soon).collect();
        let panes = soon.into_iter().filter_map(|n| self.pane_rt(n));
        let panes: Vec<Arc<PaneRt>> = panes.collect();
        for rt in &panes {
            // Any other says so when it gets there.
            if rt.inner.lock().term.at_prompt() {
                self.types_agent(rt);
            }
        }
        self.types_in_time(panes);
    }

    fn gives_up(&self, rt: &Arc<PaneRt>) {
        let Some((go, typed)) = self.take_soon(rt.num) else {
            return;
        };
        let pane = self.model.lock().panes.get(&rt.num).cloned();
        // Who types there knows better, and it would tear apart the line or the picture that stands there.
        let full = rt.inner.lock().term.modes().alt_screen;
        if let Some(p) = pane.filter(|_| !full && self.untouched(rt.num)) {
            let text = dim(&format!("To go on: {}", by_hand(&p, &typed, &go)));
            rt.inject(&[b"\r\n", text.as_slice()].concat());
        }
        self.has_no_agent(rt.num);
    }

    fn take_soon(&self, num: u32) -> Option<(Go, Typed)> {
        let mut list = self.going_on.lock();
        match list.remove(&num)? {
            Going::Soon(go, typed) => Some((go, typed)),
            since => {
                list.insert(num, since);
                None
            }
        }
    }

    fn take_since(&self, num: u32) -> Option<(Instant, Go)> {
        let mut list = self.going_on.lock();
        match list.remove(&num)? {
            Going::Since(at, go) => Some((at, go)),
            soon => {
                list.insert(num, soon);
                None
            }
        }
    }

    fn has_no_agent(&self, num: u32) {
        let mut m = self.model.lock();
        let had = m.typed.remove(&num).is_some();
        if let Some(p) = m.panes.get_mut(&num) {
            p.resume = None;
        }
        drop(m);
        if had {
            self.changed();
        }
    }

    /// A command starts in this shell. Before its agent was typed again, it is one of the user, who wants
    /// something else now.
    pub fn command_starts(&self, rt: &PaneRt) {
        if self.take_soon(rt.num).is_some() {
            self.has_no_agent(rt.num);
        }
    }

    /// A command has ended in this shell, and with it the agent that it was.
    pub fn agent_ended(&self, rt: &Arc<PaneRt>, code: Option<i32>) {
        let (known, typed) = {
            let m = self.model.lock();
            let agent = m.panes.get(&rt.num).and_then(|p| p.agent);
            let typed = m.typed.get(&rt.num).cloned();
            (agent.is_some() || typed.is_some(), typed)
        };
        if known {
            self.check_foreground(rt, Instant::now());
        }
        let Some((at, go)) = self.take_since(rt.num) else {
            return;
        };
        // Whoever looked before the shell had started it, or just after its end, has found nobody there.
        let Some(typed) = typed.or_else(|| self.ended_since(rt.num, at)) else {
            return;
        };
        // It was told to go on with a conversation and there is none: a new one, at the prompt that comes now.
        if let Some(command) = go.fresh
            && code.is_some_and(is_error)
            && at.elapsed() < NOTHING_THERE
            && self.untouched(rt.num)
        {
            self.model.lock().typed.insert(rt.num, typed.clone());
            let soon = Going::Soon(Go::on(command), typed);
            self.going_on.lock().insert(rt.num, soon);
            self.changed();
        }
    }

    /// The agent in the shell of pane `num` is gone.
    pub fn remember_ended(&self, num: u32, typed: Typed, resume: Option<Vec<String>>) {
        let ended = Ended {
            at: Instant::now(),
            typed,
            resume,
        };
        let mut list = self.ended.lock();
        list.retain(|_, e| e.at.elapsed() < NOTHING_THERE);
        list.insert(num, ended);
    }

    /// The agent in the shell of pane `num`, if it is gone since `then`.
    fn ended_since(&self, num: u32, then: Instant) -> Option<Typed> {
        let list = self.ended.lock();
        let ended = list.get(&num).filter(|e| e.at >= then);
        ended.map(|e| e.typed.clone())
    }

    /// A signal ends the server, as when the computer shuts down. Agents that ended a moment ago got the same one,
    /// so they count as running, and come back with their shells.
    pub fn signal_ends_all(&self) {
        let ended = std::mem::take(&mut *self.ended.lock());
        let mut m = self.model.lock();
        let m = &mut *m;
        for (num, e) in ended {
            let shell = m.is_shell(num);
            let Some(p) = m.panes.get_mut(&num) else {
                continue;
            };
            if e.at.elapsed() < SAME_END && shell && p.agent.is_none() {
                p.resume = e.resume;
                m.typed.entry(num).or_insert(e.typed);
            }
        }
    }
}
