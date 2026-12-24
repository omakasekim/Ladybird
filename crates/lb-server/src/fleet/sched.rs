//! What happens to a fleet on its own: queued attempts start when there is room, finished ones are
//! checked, time limits stop the rest.
//!
//! One thread decides ([`step`]); it sleeps until a pane changes ([`super::Fleets::poke`]) or a
//! limit is due. What takes time (making worktrees, checks, stopping processes) runs in threads
//! of its own, which look again under the lock whether their attempt still wants the result.

use super::check::{self, Check, Outcome};
use super::{Attempt, Checking, Fleet, Live, State, now_ms, seconds};
use crate::handover::gate::Pass;
use crate::server::Server;
use lb_common::worktree::{self as wt, AddError, Worktree};
use lb_proto::model::{Pane, StatusState};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const PANE_CLOSED: &str = "its pane was closed";

/// After the panes were restored: pick up where the last server stopped.
pub fn start(srv: &Arc<Server>) {
    let mut jobs = Vec::new();
    let mut ids = Vec::new();
    let mut map = srv.fleets.map.lock();
    if map.values().all(Fleet::cleaned) {
        return;
    }
    let panes: Vec<Pane> = srv.model.lock().panes.values().cloned().collect();
    for f in map.values_mut() {
        let id = f.id.clone();
        let n = jobs.len();
        for a in f.attempts.iter_mut().filter(|a| !a.cleaned) {
            match a.state {
                State::Starting => {
                    let path = a.worktree.as_ref().map(|w| w.path.as_str());
                    let own = panes.iter().find(|p| {
                        let w = p.lineage.as_ref().and_then(|l| l.worktree.as_ref());
                        path.is_some() && w.map(|w| w.path.as_str()) == path
                    });
                    match own {
                        Some(p) => {
                            a.pane = Some(p.id.clone());
                            a.started_at = Some(p.created_at);
                            a.since_ms = Some(p.created_at * 1000);
                            interrupted(a, Some(p));
                        }
                        None => {
                            a.live.launching = true;
                            jobs.push(Job::Launch(id.clone(), a.id.clone()));
                        }
                    }
                    ids.push(id.clone());
                }
                State::Running => {
                    let p = panes.iter().find(|p| Some(&p.id) == a.pane.as_ref());
                    interrupted(a, p);
                    ids.push(id.clone());
                }
                State::Checking => jobs.push(begin_check(&id, a)),
                _ => {}
            }
        }
        if jobs.len() > n {
            crate::log(&format!("fleet {id}: going on after a restart"));
        }
    }
    ids.dedup();
    srv.fleets.save(srv, map, &ids);
    ensure(srv);
    for j in jobs {
        spawn(srv, j);
    }
}

/// The server went away while the attempt worked. The pane came back with the agent's own resume
/// command, which reopens the conversation but does not go on with the task.
fn interrupted(a: &mut Attempt, pane: Option<&Pane>) {
    a.time_unknown |= a.since_ms.take().is_some();
    a.state = State::Interrupted;
    a.reason = Some(
        match pane {
            Some(p) if p.agent.is_some() => {
                "the server restarted; the agent has its conversation back, tell it to go on"
            }
            Some(_) => "the server restarted while it was working",
            None => "the server restarted while it was working, and its pane is gone",
        }
        .into(),
    );
}

/// Start the scheduler thread, once.
pub fn ensure(srv: &Arc<Server>) {
    if srv.fleets.on.swap(true, Ordering::SeqCst) {
        srv.fleets.poke();
        return;
    }
    let weak = Arc::downgrade(srv);
    let r = std::thread::Builder::new()
        .name("fleets".into())
        .stack_size(256 << 10)
        .spawn(move || {
            while let Some(srv) = weak.upgrade() {
                if srv.shutting.load(Ordering::SeqCst) {
                    return;
                }
                let pass = srv.gate.enter_blocking("looking after the fleets");
                let next = step(&srv);
                drop(pass);
                let mut poked = srv.fleets.poked.lock();
                if !*poked {
                    match next {
                        Some(t) => {
                            srv.fleets.wake.wait_until(&mut poked, t);
                        }
                        None => srv.fleets.wake.wait(&mut poked),
                    }
                }
                *poked = false;
            }
        });
    if let Err(e) = r {
        srv.fleets.on.store(false, Ordering::SeqCst);
        crate::log(&format!("fleets: thread: {e}"));
    }
}

enum Job {
    Launch(String, String),
    Check {
        fleet: String,
        attempt: String,
        cancel: Arc<AtomicBool>,
        before: Before,
    },
    /// A check is running for an agent that worked on meanwhile: is it still the right one?
    Recheck(String, String),
    /// Stop the process of a pane.
    Kill(String, String, u32),
    /// Remember which commit it ended on.
    Head(String, String),
}

/// The check that the server before this one had started.
enum Before {
    /// There is nothing, or that server was killed: stop what is left (a process group), and start again.
    Orphan(Option<u32>),
    /// It has become this server, and the check runs on.
    #[cfg(unix)]
    Runs(Checking),
}

impl Job {
    /// What to say while it has to be waited for.
    fn what(&self) -> &'static str {
        match self {
            Job::Launch(..) => "starting an agent in a worktree of its own",
            Job::Check { .. } => "starting a check",
            Job::Recheck(..) | Job::Head(..) => "looking at a worktree",
            Job::Kill(..) => "stopping an agent",
        }
    }
}

/// Run it in a thread of its own. Another server cannot take over before it is done, or, with a check, while
/// its command does not run yet.
fn spawn(srv: &Arc<Server>, job: Job) {
    let s = srv.clone();
    let pass = srv.gate.join(job.what());
    let (fleet, attempt) = match &job {
        Job::Launch(f, a) | Job::Recheck(f, a) | Job::Kill(f, a, _) | Job::Head(f, a) => {
            (f.clone(), a.clone())
        }
        Job::Check { fleet, attempt, .. } => (fleet.clone(), attempt.clone()),
    };
    let r = std::thread::Builder::new()
        .name("fleet-job".into())
        .stack_size(512 << 10)
        .spawn(move || {
            let _pass = match job {
                Job::Check {
                    fleet,
                    attempt,
                    cancel,
                    before,
                } => return run_check(&s, &fleet, &attempt, &cancel, before, pass),
                _ => pass,
            };
            match job {
                Job::Launch(f, a) => launch(&s, &f, &a),
                Job::Check { .. } => {}
                Job::Recheck(f, a) => recheck(&s, &f, &a),
                Job::Kill(f, a, pane) => {
                    stop_pane(&s, pane);
                    if let Some(a) = s.fleets.map.lock().get_mut(&f).and_then(|f| f.attempt(&a)) {
                        a.live.stopping = false;
                    }
                    s.fleets.poke();
                }
                Job::Head(f, a) => note_head(&s, &f, &a),
            }
        });
    if let Err(e) = r {
        // Out of threads: say so instead of leaving it "starting" for ever.
        srv.fleets.update(srv, &fleet, |f| {
            if let Some(a) = f.attempt(&attempt) {
                a.live = Live::default();
                if a.state.active() {
                    a.settle(State::Failed, Some(format!("no thread for it: {e}")));
                }
            }
        });
    }
}

/// What an attempt's pane shows.
enum Seen {
    Gone,
    Exited(i32),
    Status(StatusState, Option<String>),
}

fn look(p: Option<&Pane>) -> Seen {
    match p {
        None => Seen::Gone,
        Some(p) => match p.exit_code {
            Some(c) => Seen::Exited(c),
            None => Seen::Status(p.status.state, p.status.reason.clone()),
        },
    }
}

/// Bring every fleet up to date with its panes. Returns when to look again without being poked.
fn step(srv: &Arc<Server>) -> Option<Instant> {
    let mut jobs = Vec::new();
    let mut ids = Vec::new();
    let mut news = Vec::new();
    let mut next: Option<Instant> = None;
    let now = Instant::now();
    let mut map = srv.fleets.map.lock();
    // Copied out: the model is not locked while anything below runs.
    let panes: std::collections::HashMap<String, Pane> = {
        let m = srv.model.lock();
        map.values()
            .filter(|f| !f.cleaned())
            .flat_map(|f| &f.attempts)
            .filter_map(|a| a.pane.as_deref())
            .filter_map(lb_proto::model::pane_number)
            .filter_map(|n| m.panes.get(&n))
            .map(|p| (p.id.clone(), p.clone()))
            .collect()
    };
    for f in map.values_mut().filter(|f| !f.cleaned()) {
        let id = f.id.clone();
        let mut changed = false;
        for a in f.attempts.iter_mut().filter(|a| !a.cleaned) {
            if a.live.stopping || a.live.launching {
                continue;
            }
            let pane = a.pane.as_ref().and_then(|p| panes.get(p));
            changed |= match a.state {
                State::Queued | State::Starting => false,
                State::Running => {
                    let c = running(&id, f.timeout_s, a, pane, now, &mut next, &mut jobs);
                    if a.state == State::Done && f.check.is_some() {
                        jobs.push(begin_check(&id, a));
                    }
                    c
                }
                _ => settled(srv, a, pane),
            };
        }
        let busy = f
            .attempts
            .iter()
            .filter(|a| a.state != State::Queued && a.state.active() && !a.followup)
            .count();
        let free = f.max_parallel.saturating_sub(busy);
        for a in f
            .attempts
            .iter_mut()
            .filter(|a| a.state == State::Queued)
            .take(free)
        {
            a.state = State::Starting;
            a.live.launching = true;
            jobs.push(Job::Launch(id.clone(), a.id.clone()));
            changed = true;
        }
        if !f.announced && !f.active() {
            f.announced = true;
            changed = true;
            let cut = f.attempts.iter().any(|a| a.state == State::Interrupted);
            let what = if cut {
                "was interrupted"
            } else {
                "is finished"
            };
            news.push((format!("Fleet {id} {what}"), summary(f)));
        }
        if changed {
            ids.push(id);
        }
    }
    let retry = *srv.fleets.retry_at.lock();
    if ids.is_empty() && retry.is_none_or(|t| now < t) {
        drop(map);
    } else {
        srv.fleets.save(srv, map, &ids);
    }
    for j in jobs {
        spawn(srv, j);
    }
    for (title, body) in news {
        srv.notify(None, &title, &body);
    }
    if let Some(t) = *srv.fleets.retry_at.lock() {
        next = Some(next.map_or(t, |n| n.min(t)));
    }
    next
}

/// A running attempt: is it done, gone or out of time?
fn running(
    fleet: &str,
    limit: Option<f64>,
    a: &mut Attempt,
    pane: Option<&Pane>,
    now: Instant,
    next: &mut Option<Instant>,
    jobs: &mut Vec<Job>,
) -> bool {
    match look(pane) {
        Seen::Gone => a.settle(State::Stopped, Some(PANE_CLOSED.into())),
        Seen::Exited(0) | Seen::Status(StatusState::Done, _) => a.settle(State::Done, None),
        Seen::Exited(c) => a.settle(State::Failed, Some(format!("exit {c}"))),
        Seen::Status(StatusState::Failed, why) => a.settle(State::Failed, why),
        Seen::Status(..) => {
            let Some(d) = a.live.deadline.filter(|_| !a.followup) else {
                return false;
            };
            if now < d {
                *next = Some(next.map_or(d, |n| n.min(d)));
                return false;
            }
            let after = seconds(limit.unwrap_or_default());
            a.settle(State::TimedOut, Some(format!("stopped after {after}")));
            if let Some(n) = a.pane.as_deref().and_then(lb_proto::model::pane_number) {
                a.live.stopping = true;
                jobs.push(Job::Kill(fleet.into(), a.id.clone(), n));
            }
        }
    }
    jobs.push(Job::Head(fleet.into(), a.id.clone()));
    true
}

/// An attempt that is not running: did its agent start working again?
fn settled(srv: &Server, a: &mut Attempt, pane: Option<&Pane>) -> bool {
    let Some(p) = pane.filter(|p| p.exit_code.is_none()) else {
        return false;
    };
    let was_closed = a.state == State::Stopped && a.reason.as_deref() == Some(PANE_CLOSED);
    if was_closed {
        // The close was undone: whatever it shows now counts, as if it had never been gone.
        resume(a);
        return true;
    }
    if p.agent.is_none() {
        return false;
    }
    let (typed, ended) = lb_proto::model::pane_number(&p.id)
        .and_then(|n| srv.pane_rt(n))
        .map_or((None, false), |rt| {
            let t = &rt.inner.lock().tracker;
            (t.last_input(), t.ended_since_input())
        });
    let told = match (typed, a.live.settled) {
        (Some(t), Some(s)) => t > s,
        (t, None) => t.is_some(),
        (None, _) => false,
    };
    match p.status.state {
        // Restored after a restart, the resumed agent draws its screen, which looks like work.
        // Only a word from the user makes it go on.
        StatusState::Working if told || a.live.settled.is_some() => {}
        // Told to go on, and done again before anybody looked.
        StatusState::Done | StatusState::Failed if told && ended => srv.fleets.poke(),
        _ => return false,
    }
    a.followup |= told || !matches!(a.state, State::Checking | State::Done | State::Failed);
    // A running check goes on: a screen that only redraws itself must not stop it. If the files
    // did change, it starts again once the agent is done (`Job::Recheck`).
    resume(a);
    true
}

fn resume(a: &mut Attempt) {
    a.state = State::Running;
    a.reason = None;
    a.finished_at = None;
    a.begin();
}

fn begin_check(fleet: &str, a: &mut Attempt) -> Job {
    a.state = State::Checking;
    if a.live.cancel.is_some() {
        a.live.recheck = true;
        return Job::Recheck(fleet.into(), a.id.clone());
    }
    let left = a.check.as_ref().filter(|c| c.state == Outcome::Running);
    let before = Before::Orphan(left.and_then(|c| c.pgid));
    check_job(fleet, a, before)
}

fn check_job(fleet: &str, a: &mut Attempt, before: Before) -> Job {
    let cancel = Arc::new(AtomicBool::new(false));
    a.live.cancel = Some(cancel.clone());
    Job::Check {
        fleet: fleet.into(),
        attempt: a.id.clone(),
        cancel,
        before,
    }
}

/// Go on where another server stopped, which knew all that this one knows (`Fleets::take_over`). `same`: this
/// is still its process.
#[cfg(unix)]
pub(super) fn go_on(srv: &Arc<Server>, same: bool) {
    let mut jobs = Vec::new();
    {
        let mut map = srv.fleets.map.lock();
        if map.values().all(Fleet::cleaned) {
            return;
        }
        for f in map.values_mut() {
            let id = f.id.clone();
            for a in f.attempts.iter_mut() {
                let Some(c) = a.live.checking.take() else {
                    continue;
                };
                let before = match same {
                    true => {
                        a.live.checking = Some(c.clone());
                        Before::Runs(c)
                    }
                    // It is nobody's child now, so nobody would hear how it ended.
                    false => Before::Orphan(Some(c.pgid)),
                };
                jobs.push(check_job(&id, a, before));
            }
        }
    }
    ensure(srv);
    for j in jobs {
        spawn(srv, j);
    }
}

/// "2 of 3 done, 1 passed the check, 1 timed out".
fn summary(f: &Fleet) -> String {
    let n = |s: State| f.attempts.iter().filter(|a| a.state == s).count();
    let mut out = format!("{} of {} done", n(State::Done), f.attempts.len());
    if f.check.is_some() {
        let ok = f
            .attempts
            .iter()
            .filter_map(|a| a.check.as_ref())
            .filter(|c| c.state == Outcome::Passed)
            .count();
        out.push_str(&format!(", {ok} passed the check"));
    }
    for (s, w) in [
        (State::Failed, "failed"),
        (State::TimedOut, "timed out"),
        (State::Stopped, "stopped"),
        (State::Interrupted, "interrupted"),
    ] {
        if n(s) > 0 {
            out.push_str(&format!(", {} {w}", n(s)));
        }
    }
    out
}

// ------------------------------------------------------------------ jobs

/// Make an attempt's worktree and start its agent there.
fn launch(srv: &Arc<Server>, fleet: &str, attempt: &str) {
    let out = make_worktree(srv, fleet, attempt)
        .and_then(|w| start_pane(srv, fleet, attempt, &w).map_err(|e| (e, Some(Box::new(w)))));
    if srv.shutting.load(Ordering::SeqCst) {
        // Still "starting" in the file: the next server goes on from there.
        return;
    }
    let mut kill = None;
    srv.fleets.update(srv, fleet, |f| {
        let limit = f.timeout_s;
        let Some(a) = f.attempt(attempt) else { return };
        a.live.launching = false;
        match &out {
            Ok(pane) => {
                a.pane = Some(pane.clone());
                a.started_at = Some(now_ms() / 1000);
                if a.state == State::Starting {
                    a.state = State::Running;
                    a.begin();
                    a.live.deadline = limit.map(|t| Instant::now() + Duration::from_secs_f64(t));
                } else {
                    // Stopped in the meantime.
                    a.live.stopping = true;
                    kill = lb_proto::model::pane_number(pane);
                }
            }
            Err((why, _)) if a.state == State::Starting => {
                a.settle(State::Failed, Some(format!("could not start: {why}")));
            }
            Err(_) => {}
        }
    });
    if let Some(n) = kill {
        spawn(srv, Job::Kill(fleet.into(), attempt.into(), n));
    }
    if let Err((_, Some(w))) = &out {
        // Nothing ran in it. Whatever is there after all stays, with its record.
        if wt::rollback(w).is_ok() {
            wt::remove_record(&srv.home, w);
            srv.fleets.update(srv, fleet, |f| {
                if let Some(a) = f.attempt(attempt) {
                    a.worktree = None;
                }
            });
        }
    }
}

/// Why it could not start, and the worktree that was made for nothing.
type Launch<T> = Result<T, (String, Option<Box<Worktree>>)>;

/// The attempt's worktree. Its name and path are saved before git makes it, so a server that is
/// killed meanwhile finds it again.
fn make_worktree(srv: &Arc<Server>, fleet: &str, attempt: &str) -> Launch<Worktree> {
    let fail = |e: wt::Error| (e.0, None);
    let f = srv.fleets.get(fleet).map_err(|e| (e.message, None))?;
    let old = f
        .attempts
        .iter()
        .find(|a| a.id == attempt)
        .and_then(|a| Some((a.worktree.clone()?, a.began)));
    let repo = wt::Repo::of(Path::new(&f.repo)).map_err(fail)?;
    if let Some((w, began)) = old {
        match wt::resume_add(&w) {
            Ok(true) => return Ok(w),
            Ok(false) => {}
            // The last server was killed after it ran the agent and before it saved the pane.
            // Those changes are the attempt's own: it starts again on top of them.
            Err(_) if began && wt::verify(&w).is_ok() => return Ok(w),
            Err(e) => return Err((e.0, None)),
        }
    }
    let stem = wt::sanitize_name(&format!("{fleet}-{attempt}"));
    for i in 1..1000 {
        let mut w = wt::planned(
            &repo,
            &PathBuf::from(&f.root),
            &wt::numbered(&stem, i),
            &f.base,
        )
        .map_err(fail)?;
        w.label = Some(format!("{fleet}.{attempt}"));
        w.fleet = Some(format!("{fleet}/{attempt}"));
        // Taken by something else: not a plan worth writing down.
        if std::fs::symlink_metadata(&w.path).is_ok() {
            continue;
        }
        let wanted = srv.fleets.update(srv, fleet, |f| {
            f.attempt(attempt).is_some_and(|a| {
                a.worktree = Some(w.clone());
                a.state == State::Starting
            })
        });
        if srv.fleets.unsaved.lock().contains(fleet) {
            forget(srv, fleet, attempt);
            return Err(("the fleet cannot be saved".into(), None));
        }
        if wanted != Some(true) {
            forget(srv, fleet, attempt);
            return Err(("stopped".into(), None));
        }
        match wt::add(&repo, &w) {
            Ok(()) => {
                if let Err(e) = wt::save_record(&srv.home, &w) {
                    return Err((format!("recording the worktree: {e}"), Some(Box::new(w))));
                }
                return Ok(w);
            }
            Err(AddError::Taken) => {}
            Err(AddError::Failed(e)) => {
                forget(srv, fleet, attempt);
                return Err(fail(e));
            }
        }
    }
    Err((format!("no free worktree name for {stem}"), None))
}

/// The planned worktree does not exist.
fn forget(srv: &Server, fleet: &str, attempt: &str) {
    srv.fleets.update(srv, fleet, |f| {
        if let Some(a) = f.attempt(attempt) {
            a.worktree = None;
        }
    });
}

/// Run the agent in a new tab, without moving anyone's focus. Returns the pane's id.
fn start_pane(
    srv: &Arc<Server>,
    fleet: &str,
    attempt: &str,
    w: &Worktree,
) -> Result<String, String> {
    let f = srv.fleets.get(fleet).map_err(|e| e.message)?;
    let a = f
        .attempts
        .iter()
        .find(|a| a.id == attempt)
        .ok_or("the attempt is gone")?;
    if a.state != State::Starting {
        return Err("stopped".into());
    }
    let env: serde_json::Map<String, Value> =
        f.env(a).into_iter().map(|(k, v)| (k, json!(v))).collect();
    let mut lineage = json!({ "label": a.id, "worktree": w.lineage_json() });
    let label = f.label(a);
    let mut p = json!({
        "command": a.command,
        "cwd": w.path,
        "env": env,
        "resume": a.resume,
        "agent": a.agent,
        "focus": false,
    });
    {
        // What was there when the fleet started may be gone by now; none of it is essential.
        let m = srv.model.lock();
        if !m.panes.values().any(|p| p.label.as_deref() == Some(&label)) {
            p["label"] = json!(label);
        }
        if let Some(s) = f.session.as_deref().filter(|s| m.find_session(s).is_some()) {
            p["session"] = json!(s);
        }
        if let Some(t) = f.parent.as_deref().filter(|t| m.resolve(t).is_some()) {
            lineage["parent"] = json!(t);
        }
    }
    p["lineage"] = lineage;
    srv.fleets.update(srv, fleet, |f| {
        if let Some(a) = f.attempt(attempt) {
            a.began = true;
        }
    });
    let res = srv.rt.block_on(async {
        let res = crate::api::call(srv, None, "run", p).await;
        // On disk before the fleet's file names it. After a `kill -9` between the two, the next
        // server would look for a pane that nobody saved.
        srv.journal.wait(srv.journal.changes()).await;
        res
    });
    let res = res.map_err(|e| e.message)?;
    let pane = res
        .pointer("/pane/id")
        .and_then(Value::as_str)
        .ok_or("run returned no pane")?
        .to_string();
    let rec = Worktree {
        pane: Some(pane.clone()),
        ..w.clone()
    };
    if let Err(e) = wt::save_record(&srv.home, &rec) {
        crate::log(&format!("fleet {fleet}: record of {}: {e}", w.name));
    }
    Ok(pane)
}

/// End the process of a pane; the pane stays with its output. SIGTERM first, so that an agent can
/// save its session.
pub fn stop_pane(srv: &Server, num: u32) {
    let Some(rt) = srv.pane_rt(num) else { return };
    let Some(pid) = srv.model.lock().panes.get(&num).and_then(|p| p.pid) else {
        return;
    };
    for kill in [false, true] {
        if !rt.is_running() {
            return;
        }
        rt.terminate(pid, kill);
        let t = Instant::now();
        while rt.is_running() && t.elapsed() < check::GRACE {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn run_check(
    srv: &Arc<Server>,
    fleet: &str,
    attempt: &str,
    cancel: &Arc<AtomicBool>,
    before: Before,
    mut pass: Pass,
) {
    let log = srv.fleets.log_path(fleet, attempt);
    let mut running = match before {
        Before::Orphan(pgid) => {
            check::stop_orphan(&log, pgid);
            None
        }
        #[cfg(unix)]
        Before::Runs(c) => Some(c),
    };
    loop {
        let result;
        (result, pass) = check_now(srv, fleet, attempt, cancel, &log, running.take(), pass);
        let down = srv.shutting.load(Ordering::SeqCst);
        let again = srv.fleets.update(srv, fleet, |f| {
            let Some(a) = f.attempt(attempt) else {
                return false;
            };
            a.live.checking = None;
            if down {
                // It stays "checking": the next server runs it again.
                a.live.cancel = None;
                return false;
            }
            // While the agent works on, the result waits for the day the files are the same.
            a.check = Some(result);
            if a.state == State::Checking && std::mem::take(&mut a.live.recheck) {
                cancel.store(false, Ordering::SeqCst);
                return true;
            }
            a.live.cancel = None;
            if a.state == State::Checking {
                a.state = State::Done;
            }
            false
        });
        if again != Some(true) {
            return;
        }
    }
}

/// The agent is done again while a check from before still runs: stop that one if the files are
/// not the same any more ([`run_check`] then starts over).
fn recheck(srv: &Arc<Server>, fleet: &str, attempt: &str) {
    let found = srv.fleets.map.lock().get_mut(fleet).and_then(|f| {
        let a = f.attempt(attempt)?;
        Some((a.worktree.clone()?, a.check.as_ref()?.tree.clone()))
    });
    let same = found.is_some_and(|(w, tree)| wt::fingerprint(&w).is_ok_and(|t| t == tree));
    if let Some(a) = srv
        .fleets
        .map
        .lock()
        .get_mut(fleet)
        .and_then(|f| f.attempt(attempt))
        && a.state == State::Checking
        && a.live.recheck
    {
        if same {
            a.live.recheck = false;
        } else if let Some(c) = &a.live.cancel {
            c.store(true, Ordering::SeqCst);
        }
    }
}

/// Check an attempt, or wait for the end of the check that is `running`.
fn check_now(
    srv: &Arc<Server>,
    fleet: &str,
    attempt: &str,
    cancel: &AtomicBool,
    log: &Path,
    running: Option<Checking>,
    pass: Pass,
) -> (Check, Pass) {
    let started_at = match &running {
        Some(c) => c.started_at,
        None => now_ms() / 1000,
    };
    let failed = |why: String| Check {
        state: Outcome::Error,
        exit_code: None,
        reason: Some(why),
        started_at,
        secs: 0.0,
        tail: Vec::new(),
        pgid: None,
        tree: String::new(),
    };
    let Ok(f) = srv.fleets.get(fleet) else {
        return (failed("the fleet is gone".into()), pass);
    };
    let found = f.attempts.iter().find(|a| a.id == attempt);
    let Some((a, w, command)) =
        found.and_then(|a| Some((a, a.worktree.as_ref()?, f.check.as_deref()?)))
    else {
        return (failed("there is nothing to check".into()), pass);
    };
    let shell = crate::pty::default_shell();
    let run = check::Run {
        command,
        shell: &shell,
        cwd: Path::new(&w.path),
        env: &[
            ("LB_FLEET", f.id.clone()),
            ("LB_ATTEMPT", a.id.clone()),
            ("LB_BASE", f.base.clone()),
        ],
        log,
        timeout: Duration::from_secs_f64(f.check_timeout_s),
        cancel,
        gate: &srv.gate,
    };
    #[cfg(unix)]
    if let Some(c) = running {
        drop(pass);
        let (ended, pass) = check::watch(&run, check::Adopted(c.pgid), c.pgid, c.begun);
        return (Check::of(ended, &c, log), pass);
    }
    #[cfg(not(unix))]
    drop(running);
    let tree = match wt::fingerprint(w) {
        Ok(t) => t,
        Err(e) => return (failed(e.0), pass),
    };
    if let Some(c) = &a.check
        && c.tree == tree
        && matches!(c.state, Outcome::Passed | Outcome::Failed)
    {
        return (c.clone(), pass);
    }
    if let Some(d) = log.parent()
        && let Err(e) = lb_common::fs::make_private_dir(d)
    {
        return (failed(format!("{}: {e}", d.display())), pass);
    }
    let mut now = Checking {
        pgid: 0,
        begun: Instant::now(),
        started_at,
        tree,
    };
    let mut recorded = true;
    let (ended, pass) = check::run(&run, pass, |pgid| {
        now.pgid = pgid;
        srv.fleets.update(srv, fleet, |f| {
            let Some(a) = f.attempt(attempt) else { return };
            a.live.checking = Some(now.clone());
            if a.state == State::Checking {
                a.check = Some(Check {
                    state: Outcome::Running,
                    pgid: Some(pgid),
                    reason: None,
                    tree: now.tree.clone(),
                    ..failed(String::new())
                });
            }
        });
        recorded = !srv.fleets.unsaved.lock().contains(fleet);
        recorded
    });
    if !recorded {
        let why = "not started: the fleet cannot be saved";
        return (failed(why.into()), pass);
    }
    (Check::of(ended, &now, log), pass)
}

impl Check {
    fn of((state, exit_code, reason): check::Ended, c: &Checking, log: &Path) -> Check {
        Check {
            state,
            exit_code,
            reason,
            started_at: c.started_at,
            secs: c.begun.elapsed().as_secs_f64(),
            tail: check::tail(log),
            pgid: None,
            tree: c.tree.clone(),
        }
    }
}

fn note_head(srv: &Arc<Server>, fleet: &str, attempt: &str) {
    let w = srv.fleets.map.lock().get_mut(fleet).and_then(|f| {
        let a = f.attempt(attempt)?;
        a.worktree.clone()
    });
    if let Some(w) = w
        && let Some(tip) = wt::branch_tip(Path::new(&w.repo), &w.branch)
    {
        srv.fleets.update(srv, fleet, |f| {
            if let Some(a) = f.attempt(attempt) {
                a.head = Some(tip);
            }
        });
    }
}
