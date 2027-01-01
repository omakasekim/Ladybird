//! Fleets (v0.7, docs/fleet.md): one task for several agents, each in its own git worktree on its
//! own branch from the same commit; then compare what they did, merge one of them (or some of its
//! files) and clean up.
//!
//! - State: `$LADYBIRD_HOME/fleets/<id>.json`, written before a request is answered. Logs of the
//!   check command: `fleets/<id>/<attempt>.log`.
//! - [`sched`]: starts queued attempts, watches the panes, runs checks. One thread that sleeps
//!   until a pane's status changes or a time limit is due.
//! - [`ops`]: compare, pick, stop, clean.
//! - Git itself is `lb_common::worktree`, shared with `lb agent spawn|finish`; every attempt also
//!   has the same record there, so `lb review` and `lb agent finish` work on it.
//!
//! Lock order: `Fleets::map`, then `Server::model`. Never the other way round: whoever holds the
//! model only calls [`Fleets::poke`], which takes neither.

mod check;
#[cfg(test)]
mod clock_tests;
mod ops;
mod sched;

use crate::journal::RETRY;
use crate::server::{ApiErr, ApiResult, Server};
use check::Check;
use lb_common::worktree::{self as wt, Worktree};
use lb_proto::model::{Agent, Pane, StatusState};
use parking_lot::{Condvar, Mutex, MutexGuard};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub use sched::start;

/// Most attempts in one fleet.
pub const MAX_ATTEMPTS: usize = 16;
/// Longest prompt, as for `lb agent spawn`.
const MAX_PROMPT: usize = 256 * 1024;
/// Longest fleet name: worktrees are `<fleet>-<attempt>` and those stop at 64.
const MAX_ID: usize = 40;
/// Default and largest time a check may take.
const CHECK_TIMEOUT_S: f64 = 1800.0;
const MAX_TIME_S: f64 = 7.0 * 86_400.0;
/// Cleaned-up fleets kept for `lb fleet list --all`.
const KEEP_CLEANED: usize = 100;

/// (name, summary, params), listed by `api.list`.
pub const METHODS: &[(&str, &str, &str)] = &[
    (
        "fleet.run",
        "Start one task in several agents, each in its own worktree on its own branch from one commit",
        r#"{"prompt":"string","attempts":"[{kind, command: [string], resume?: [string], agent?, options?, env?: {}}] (1-16)","cwd":"directory in the repository","name?":"string","base?":"commit or branch (default: HEAD of the main checkout)","check?":"shell command run in each finished worktree","check_timeout_s?":"number (1800)","timeout_s?":"number: stop an attempt after this long","max_parallel?":"int (default: all at once)","worktree_root?":"string","session?":"id|name","parent?":"pane"}"#,
    ),
    (
        "fleet.list",
        "Fleets, newest first (without the ones that were cleaned up, unless `all`)",
        r#"{"all?":"bool"}"#,
    ),
    (
        "fleet.get",
        "One fleet with its attempts (default: the newest)",
        r#"{"fleet?":"id"}"#,
    ),
    (
        "fleet.compare",
        "One fleet with what each attempt changed (commits, files, lines) and the files several of them touched",
        r#"{"fleet?":"id"}"#,
    ),
    (
        "fleet.diff",
        "What an attempt changed since the fleet started, as unified diff text (uncommitted and new files included)",
        r#"{"fleet?":"id","attempt":"id|number|pane|worktree","files?":"[path]: only these (both names of a rename)","context?":"int: unchanged lines around each change (3)","max_bytes?":"int: cut at the end of a line after this many (8388608, which is also the most)"}"#,
    ),
    (
        "fleet.pick",
        "Choose an attempt: with `merge` or `files`, merge it or only those files into the main checkout's branch; conflicts change nothing unless `conflicts` is leave",
        r#"{"fleet?":"id","attempt":"id|number|pane|worktree","merge?":"bool","files?":"[path]","commit?":"string: first commit what is uncommitted, with this message (empty: a default)","into?":"branch","message?":"string","conflicts?":"stop|leave"}"#,
    ),
    (
        "fleet.stop",
        "Stop attempts that are queued, running or being checked; their panes and worktrees stay",
        r#"{"fleet?":"id","attempts?":"[id|number]"}"#,
    ),
    (
        "fleet.clean",
        "Close the panes and remove the worktrees and branches whose work is merged; with `force` also unmerged work (the answer names commits to get it back)",
        r#"{"fleet?":"id","attempts?":"[id|number]","force?":"bool"}"#,
    ),
];

// ------------------------------------------------------------------ state

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Queued,
    /// Its worktree and pane are being made.
    Starting,
    Running,
    /// The agent is done and the check command runs.
    Checking,
    Done,
    Failed,
    TimedOut,
    Stopped,
    /// The server went away while it was working.
    Interrupted,
}

impl State {
    fn active(self) -> bool {
        matches!(
            self,
            State::Queued | State::Starting | State::Running | State::Checking
        )
    }
}

/// What was merged from an attempt.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Merged {
    pub into: String,
    /// The commit `into` was at afterwards.
    #[serde(default)]
    pub commit: Option<String>,
    /// Only these files; empty: everything.
    #[serde(default)]
    pub files: Vec<String>,
    /// Where its branch was when `files` were taken, if that was the same commit every time.
    #[serde(default)]
    tip: Option<String>,
    pub at: u64,
}

/// Files that conflicted and were left to the user to resolve.
#[derive(Clone, Serialize, Deserialize)]
struct Left {
    #[serde(flatten)]
    pick: wt::LeftPick,
    tip: Option<String>,
}

/// Not saved: what only this server process knows, and one that goes on from here ([`Fleets::hand_over`]).
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Live {
    /// When the time limit is up.
    #[serde(with = "lb_common::mono::opt")]
    deadline: Option<Instant>,
    /// When it last stopped working.
    #[serde(with = "lb_common::mono::opt")]
    settled: Option<Instant>,
    /// The same moment as `since_ms`, on the clock nobody can set.
    since_up: Option<u64>,
    /// Its process is being stopped: its status means nothing now.
    #[serde(skip)]
    stopping: bool,
    /// A thread is making its worktree and pane.
    #[serde(skip)]
    launching: bool,
    /// Stops the running check. `Some` as long as its thread runs.
    #[serde(skip)]
    cancel: Option<Arc<AtomicBool>>,
    /// The process of that check, once it has one.
    checking: Option<Checking>,
    /// The files may have changed since the running check began.
    recheck: bool,
}

/// A check while it runs.
#[derive(Clone, Serialize, Deserialize)]
struct Checking {
    pgid: u32,
    #[serde(with = "lb_common::mono")]
    begun: Instant,
    /// Unix seconds.
    started_at: u64,
    /// The worktree as it was then.
    tree: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Attempt {
    pub id: String,
    pub kind: String,
    /// What the user added to the agent's command line, to tell attempts apart.
    #[serde(default)]
    options: String,
    command: Vec<String>,
    #[serde(default)]
    resume: Option<Vec<String>>,
    #[serde(default)]
    agent: Option<Agent>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    pub state: State,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub worktree: Option<Worktree>,
    #[serde(default)]
    pub pane: Option<String>,
    /// Saved before its agent is run: from then on what is in the worktree may be its work.
    #[serde(default)]
    began: bool,
    #[serde(default)]
    pub started_at: Option<u64>,
    #[serde(default)]
    pub finished_at: Option<u64>,
    /// Milliseconds it worked, without the stretch that began at `since_ms`.
    #[serde(default)]
    ran_ms: u64,
    #[serde(default)]
    since_ms: Option<u64>,
    /// The server was killed while it worked: nobody saw when it ended.
    #[serde(default)]
    time_unknown: bool,
    /// Working again after it was done, because somebody asked for more. No time limit, and it
    /// does not count towards `max_parallel`.
    #[serde(default)]
    followup: bool,
    #[serde(default)]
    pub check: Option<Check>,
    /// The last commit seen in its worktree: still known when the branch is gone.
    #[serde(default)]
    head: Option<String>,
    #[serde(default)]
    pub merged: Option<Merged>,
    #[serde(default)]
    left: Option<Left>,
    /// Worktree, branch and pane are gone.
    #[serde(default)]
    pub cleaned: bool,
    #[serde(skip)]
    live: Live,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Fleet {
    pub id: String,
    pub prompt: String,
    pub repo: String,
    /// The commit every attempt starts from.
    pub base: String,
    /// The branch the main checkout was on: where picked work goes.
    #[serde(default)]
    pub into: Option<String>,
    root: String,
    #[serde(default)]
    pub check: Option<String>,
    check_timeout_s: f64,
    #[serde(default)]
    pub timeout_s: Option<f64>,
    pub max_parallel: usize,
    #[serde(default)]
    session: Option<String>,
    #[serde(default)]
    parent: Option<String>,
    pub created_at: u64,
    #[serde(default)]
    pub warnings: Vec<String>,
    /// The repository's own config could run programs during `git diff` when the fleet started.
    #[serde(default)]
    risky_config: bool,
    #[serde(default)]
    pub picked: Option<String>,
    /// "All attempts are finished" was said.
    #[serde(default)]
    announced: bool,
    pub attempts: Vec<Attempt>,
}

impl Fleet {
    fn attempt(&mut self, id: &str) -> Option<&mut Attempt> {
        self.attempts.iter_mut().find(|a| a.id == id)
    }
    fn cleaned(&self) -> bool {
        self.attempts.iter().all(|a| a.cleaned)
    }
    fn active(&self) -> bool {
        self.attempts.iter().any(|a| a.state.active())
    }
    /// The attempt `target` means: its id, its number, or its pane or worktree.
    fn find(&self, target: &str) -> ApiResult<&Attempt> {
        let n: Option<usize> = target.parse().ok();
        self.attempts
            .iter()
            .enumerate()
            .find(|(i, a)| {
                a.id == target
                    || n == Some(i + 1)
                    || a.pane.as_deref() == Some(target)
                    || self.label(a) == target
                    || a.worktree.as_ref().is_some_and(|w| w.name == target)
            })
            .map(|(_, a)| a)
            .ok_or_else(|| {
                ApiErr::not_found(format!(
                    "fleet {} has no attempt {target}; it has {}",
                    self.id,
                    self.attempts
                        .iter()
                        .map(|a| a.id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ))
            })
    }
    /// Label of an attempt's pane.
    fn label(&self, a: &Attempt) -> String {
        format!("{}.{}", self.id, a.id)
    }
    /// The environment of an attempt's agent.
    fn env(&self, a: &Attempt) -> Vec<(String, String)> {
        let mut env: Vec<(String, String)> =
            a.env.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        env.push(("LB_FLEET".into(), self.id.clone()));
        env.push(("LB_ATTEMPT".into(), a.id.clone()));
        env
    }
}

impl Attempt {
    /// Milliseconds it has worked; `None` when unknown.
    fn elapsed_ms(&self) -> Option<u64> {
        if self.time_unknown || self.started_at.is_none() {
            return None;
        }
        Some(self.ran_ms + self.stretch(&crate::shareclock::now()))
    }
    /// It starts working just now.
    fn begin(&mut self) {
        let now = crate::shareclock::now();
        self.since_ms = Some(now.wall_ms);
        self.live.since_up = Some(now.up_ms);
    }
    /// How long it has been working since `since_ms`. The computer's clock may have been set in
    /// between, so it is asked only when there is nothing better.
    fn stretch(&self, now: &crate::shareclock::Reading) -> u64 {
        match (self.since_ms, self.live.since_up) {
            (None, _) => 0,
            (Some(_), Some(up)) => now.up_ms.saturating_sub(up),
            (Some(wall), None) => now.wall_ms.saturating_sub(wall),
        }
    }
    /// It is not working any more: count what it worked. False if it was not working.
    fn pause(&mut self) -> bool {
        self.ran_ms += self.stretch(&crate::shareclock::now());
        self.live.since_up = None;
        self.since_ms.take().is_some()
    }
    /// It stopped working just now.
    fn settle(&mut self, state: State, reason: Option<String>) {
        self.pause();
        self.state = state;
        self.reason = reason;
        self.finished_at = Some(now_ms() / 1000);
        self.live.settled = Some(Instant::now());
        self.live.stopping = false;
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// "90 s", "2.5 s", "15 min".
fn seconds(s: f64) -> String {
    if s >= 120.0 && s % 60.0 == 0.0 {
        format!("{} min", s / 60.0)
    } else {
        format!("{s} s")
    }
}

/// The first line of a text, at most `n` characters.
fn first_line(s: &str, n: usize) -> String {
    let l = s.lines().map(str::trim).find(|l| !l.is_empty());
    let l = lb_term::clean_text(l.unwrap_or(""));
    if l.chars().count() <= n {
        return l;
    }
    let cut: String = l.chars().take(n.saturating_sub(1)).collect();
    format!("{}…", cut.trim_end())
}

// ------------------------------------------------------------------ store

/// [`Fleets::hand_over`]: what is saved of each, and what is known of its attempts besides.
#[cfg(unix)]
#[derive(Serialize, Deserialize)]
struct Given {
    fleets: Vec<(Fleet, Vec<(String, Live)>)>,
    unsaved: BTreeSet<String>,
}

pub struct Fleets {
    dir: PathBuf,
    map: Mutex<BTreeMap<String, Fleet>>,
    /// Fleets whose last write failed: written again with the next change, or after a while.
    unsaved: Mutex<BTreeSet<String>>,
    /// When to write them again; `None` when everything is saved.
    retry_at: Mutex<Option<Instant>>,
    /// Pick and clean change the main checkout and branches: one at a time.
    git: Mutex<()>,
    /// Whether the scheduler thread runs; without one a poke is one relaxed load.
    on: AtomicBool,
    poked: Mutex<bool>,
    wake: Condvar,
}

impl Fleets {
    /// Nothing is read or created here: a home without fleets costs one failed `read_dir`.
    pub fn load(home: &Path) -> Fleets {
        let dir = home.join("fleets");
        let mut map = BTreeMap::new();
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || !name.ends_with(".json") {
                continue;
            }
            let read = std::fs::read(&p)
                .map_err(|e| e.to_string())
                .and_then(|b| serde_json::from_slice::<Fleet>(&b).map_err(|e| e.to_string()));
            match read {
                Ok(f) if name.strip_suffix(".json") == Some(f.id.as_str()) => {
                    map.insert(f.id.clone(), f);
                }
                Ok(_) => crate::log(&format!("fleets/{name}: its id does not match its name")),
                Err(e) => crate::log(&format!("fleets/{name} cannot be read, left alone: {e}")),
            }
        }
        Fleets {
            dir,
            map: Mutex::new(map),
            unsaved: Default::default(),
            retry_at: Mutex::new(None),
            git: Mutex::new(()),
            on: AtomicBool::new(false),
            poked: Mutex::new(false),
            wake: Condvar::new(),
        }
    }

    /// Everything there is to know, for another server that goes on from here. Nothing is being started or
    /// stopped now, and a check that runs goes on.
    #[cfg(unix)]
    pub(crate) fn hand_over(&self) -> Value {
        let map = self.map.lock();
        let attempts = |f: &Fleet| {
            let known = f.attempts.iter().map(|a| (a.id.clone(), a.live.clone()));
            known.collect::<Vec<_>>()
        };
        crate::handover::soft::give(&Given {
            fleets: map.values().map(|f| (f.clone(), attempts(f))).collect(),
            unsaved: self.unsaved.lock().clone(),
        })
    }

    /// What another server knew. False: nothing of it can be used, and the files count (see [`start`]).
    #[cfg(unix)]
    pub(crate) fn take_over(&self, given: &Value) -> bool {
        let Some(given) = crate::handover::soft::take::<Given>("fleets", given) else {
            return false;
        };
        let mut map = self.map.lock();
        map.clear();
        for (mut f, mut live) in given.fleets {
            for a in &mut f.attempts {
                if let Some(i) = live.iter().position(|(id, _)| *id == a.id) {
                    a.live = live.swap_remove(i).1;
                }
            }
            map.insert(f.id.clone(), f);
        }
        if !given.unsaved.is_empty() {
            *self.retry_at.lock() = Some(Instant::now() + RETRY);
            *self.unsaved.lock() = given.unsaved;
        }
        true
    }

    /// The processes of the checks that run.
    #[cfg(unix)]
    pub(crate) fn running_checks(&self) -> Vec<u32> {
        let map = self.map.lock();
        let live = map.values().flat_map(|f| &f.attempts).map(|a| &a.live);
        live.filter_map(|l| Some(l.checking.as_ref()?.pgid))
            .collect()
    }

    /// Go on with what [`take_over`](Self::take_over) got.
    #[cfg(unix)]
    pub(crate) fn go_on(srv: &Arc<Server>, same_process: bool) {
        sched::go_on(srv, same_process);
    }

    /// Something about a pane changed. Cheap, and safe to call with any lock held.
    pub fn poke(&self) {
        if self.on.load(Ordering::Relaxed) {
            *self.poked.lock() = true;
            self.wake.notify_one();
        }
    }

    /// What an attempt's pane has in its environment, also when it is started again.
    pub fn pane_env(&self, p: &Pane) -> Vec<(String, String)> {
        let Some(w) = p.lineage.as_ref().and_then(|l| l.worktree.as_ref()) else {
            return Vec::new();
        };
        let map = self.map.lock();
        map.values()
            .flat_map(|f| f.attempts.iter().map(move |a| (f, a)))
            .find(|(_, a)| !a.cleaned && a.worktree.as_ref().is_some_and(|x| x.path == w.path))
            .map(|(f, a)| f.env(a))
            .unwrap_or_default()
    }

    fn path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    fn log_path(&self, fleet: &str, attempt: &str) -> PathBuf {
        self.dir.join(fleet).join(format!("{attempt}.log"))
    }

    fn write(&self, f: &Fleet) -> std::io::Result<()> {
        lb_common::fs::make_private_dir(&self.dir)?;
        let data = serde_json::to_vec_pretty(f)?;
        lb_common::fs::write_atomic(&self.path(&f.id), &data, 0o600)
    }

    /// Lock the fleets, change one, save it and tell the clients. `None` when it is gone.
    fn update<T>(&self, srv: &Server, id: &str, f: impl FnOnce(&mut Fleet) -> T) -> Option<T> {
        let mut map = self.map.lock();
        let fleet = map.get_mut(id)?;
        let out = f(fleet);
        self.save(srv, map, &[id.to_string()]);
        Some(out)
    }

    /// Save changed fleets (still under the lock, so an older state never lands on a newer one),
    /// then tell the clients.
    fn save(&self, srv: &Server, map: MutexGuard<'_, BTreeMap<String, Fleet>>, ids: &[String]) {
        let mut unsaved = self.unsaved.lock();
        unsaved.extend(ids.iter().cloned());
        let mut result = Ok(());
        unsaved.retain(|id| {
            let Some(f) = map.get(id) else { return false };
            match self.write(f) {
                Ok(()) => false,
                Err(e) => {
                    result = Err(e);
                    true
                }
            }
        });
        *self.retry_at.lock() = result.is_err().then(|| Instant::now() + RETRY);
        drop(unsaved);
        drop(map);
        srv.note_save(crate::journal::Saved::Fleets, result);
        for id in ids {
            srv.emit("fleet.changed", json!({ "fleet": id }));
        }
        if !ids.is_empty() {
            self.poke();
        }
    }

    /// The fleet a request means: the named one, or the newest that was not cleaned up.
    fn pick_id(&self, p: &Value) -> ApiResult<String> {
        let map = self.map.lock();
        match p.get("fleet") {
            None | Some(Value::Null) => map
                .values()
                .filter(|f| !f.cleaned())
                .max_by_key(|f| (f.created_at, f.id.len(), f.id.clone()))
                .map(|f| f.id.clone())
                .ok_or_else(|| {
                    ApiErr::not_found("there is no fleet (start one with lb fleet run)")
                }),
            Some(Value::String(s)) if map.contains_key(s) => Ok(s.clone()),
            Some(Value::String(s)) => Err(ApiErr::not_found(format!("no fleet {s}"))),
            Some(_) => Err(ApiErr::bad("fleet must be a string")),
        }
    }

    fn get(&self, id: &str) -> ApiResult<Fleet> {
        self.map
            .lock()
            .get(id)
            .cloned()
            .ok_or_else(|| ApiErr::not_found(format!("no fleet {id}")))
    }

    /// The server is stopping: how long everything ran is known now, and no check outlives it.
    pub fn shutdown(&self, srv: &Server) {
        let mut map = self.map.lock();
        let mut ids = Vec::new();
        for f in map.values_mut() {
            for a in &mut f.attempts {
                if a.pause() {
                    ids.push(f.id.clone());
                }
                if let Some(c) = &a.live.cancel {
                    c.store(true, Ordering::SeqCst);
                }
            }
        }
        if !ids.is_empty() {
            self.save(srv, map, &ids);
        } else {
            drop(map);
        }
        // The check threads need a moment to stop their processes.
        let t = Instant::now();
        while t.elapsed() < check::GRACE + Duration::from_secs(1)
            && self
                .map
                .lock()
                .values()
                .flat_map(|f| &f.attempts)
                .any(|a| a.live.cancel.is_some())
        {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

// ------------------------------------------------------------------ requests

pub fn call(srv: &Arc<Server>, method: &str, p: &Value) -> ApiResult<Value> {
    let fleets = &srv.fleets;
    match method {
        "fleet.run" => run(srv, p),
        "fleet.list" => {
            let all = flag(p, "all")?;
            ops::notice_left(srv, None);
            let map = fleets.map.lock();
            let mut v: Vec<&Fleet> = map.values().filter(|f| all || !f.cleaned()).collect();
            v.sort_by_key(|f| std::cmp::Reverse((f.created_at, f.id.len(), f.id.clone())));
            Ok(json!({ "fleets": v.iter().map(|f| view(srv, f)).collect::<Vec<_>>() }))
        }
        "fleet.get" => {
            let id = fleets.pick_id(p)?;
            ops::notice_left(srv, Some(&id));
            Ok(json!({ "fleet": view(srv, &fleets.get(&id)?) }))
        }
        "fleet.compare" => ops::compare(srv, &fleets.pick_id(p)?),
        "fleet.diff" => ops::diff(srv, &fleets.pick_id(p)?, p),
        "fleet.pick" => ops::pick(srv, &fleets.pick_id(p)?, p),
        "fleet.stop" => ops::stop(srv, &fleets.pick_id(p)?, p),
        "fleet.clean" => ops::clean(srv, &fleets.pick_id(p)?, p),
        _ => Err(ApiErr::not_found(format!("unknown method {method}"))),
    }
}

fn flag(p: &Value, k: &str) -> ApiResult<bool> {
    match p.get(k) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(ApiErr::bad(format!("{k} must be true or false"))),
    }
}

/// An optional string without NUL bytes.
fn text<'a>(p: &'a Value, k: &str) -> ApiResult<Option<&'a str>> {
    match p.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.contains('\0') => {
            Err(ApiErr::bad(format!("{k} contains a NUL byte")))
        }
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => Err(ApiErr::bad(format!("{k} must be a string"))),
    }
}

fn time(p: &Value, k: &str) -> ApiResult<Option<f64>> {
    match p.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_f64() {
            Some(s) if s.is_finite() && s > 0.0 && s <= MAX_TIME_S => Ok(Some(s)),
            _ => Err(ApiErr::bad(format!(
                "{k} must be a number of seconds, more than 0 and at most 7 days"
            ))),
        },
    }
}

/// A list of strings, or a single one.
fn strings(p: &Value, k: &str) -> ApiResult<Vec<String>> {
    let bad = || ApiErr::bad(format!("{k} must be a list of strings"));
    match p.get(k) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::String(s)) => Ok(vec![s.clone()]),
        Some(Value::Array(a)) => a
            .iter()
            .map(|v| v.as_str().map(String::from).ok_or_else(bad))
            .collect(),
        Some(_) => Err(bad()),
    }
}

fn argv(v: &Value, what: &str) -> ApiResult<Vec<String>> {
    let a: Option<Vec<String>> = v
        .as_array()
        .map(|a| a.iter().map(|x| x.as_str().map(String::from)).collect())
        .unwrap_or_default();
    match a {
        Some(a) if !a.is_empty() && !a[0].is_empty() => {
            if a.iter().any(|s| s.contains('\0')) {
                return Err(ApiErr::bad(format!("{what} contains a NUL byte")));
            }
            Ok(a)
        }
        _ => Err(ApiErr::bad(format!(
            "{what} must be a non-empty list of strings"
        ))),
    }
}

/// The attempts of a request. Ids are the kind and a number: `claude-1`, `codex-1`, `claude-2`.
fn attempts(p: &Value) -> ApiResult<Vec<Attempt>> {
    let list = p
        .get("attempts")
        .and_then(Value::as_array)
        .filter(|a| (1..=MAX_ATTEMPTS).contains(&a.len()))
        .ok_or_else(|| {
            ApiErr::bad(format!(
                "attempts must be a list of 1 to {MAX_ATTEMPTS} agents"
            ))
        })?;
    let mut out: Vec<Attempt> = Vec::new();
    for a in list {
        let kind = text(a, "kind")?.unwrap_or("agent").to_ascii_lowercase();
        if !lb_common::agents::is_name(&kind) {
            return Err(ApiErr::bad(format!(
                "kind must be {}",
                lb_common::agents::NAME_RULE
            )));
        }
        let n = out.iter().filter(|x| x.kind == kind).count() + 1;
        let agent = match a.get("agent") {
            None | Some(Value::Null) => None,
            Some(v) => Some(
                serde_json::from_value(v.clone())
                    .map_err(|_| ApiErr::bad("agent must be claude|codex|gemini|aider|other"))?,
            ),
        };
        let mut env = BTreeMap::new();
        if let Some(e) = a.get("env").filter(|e| !e.is_null()) {
            let e = e
                .as_object()
                .ok_or_else(|| ApiErr::bad("env must be an object"))?;
            for k in e.keys() {
                if k.is_empty() || k.contains(['=', '\0']) {
                    return Err(ApiErr::bad(format!("env has a bad name {k:?}")));
                }
                let v = e[k].as_str().filter(|s| !s.contains('\0'));
                env.insert(
                    k.clone(),
                    v.ok_or_else(|| ApiErr::bad(format!("env.{k} must be a string")))?
                        .to_string(),
                );
            }
        }
        out.push(Attempt {
            id: format!("{kind}-{n}"),
            kind,
            options: lb_term::clean_text(text(a, "options")?.unwrap_or("")),
            command: argv(&a["command"], "command")?,
            resume: match a.get("resume") {
                None | Some(Value::Null) => None,
                Some(r) => Some(argv(r, "resume")?),
            },
            agent,
            env,
            state: State::Queued,
            reason: None,
            worktree: None,
            pane: None,
            began: false,
            started_at: None,
            finished_at: None,
            ran_ms: 0,
            since_ms: None,
            time_unknown: false,
            followup: false,
            check: None,
            head: None,
            merged: None,
            left: None,
            cleaned: false,
            live: Live::default(),
        });
    }
    Ok(out)
}

fn git_err(e: wt::Error) -> ApiErr {
    ApiErr::conflict(e.0)
}

fn run(srv: &Arc<Server>, p: &Value) -> ApiResult<Value> {
    let prompt = text(p, "prompt")?.unwrap_or("");
    if prompt.trim().is_empty() {
        return Err(ApiErr::bad(
            "a fleet needs a prompt: the task every agent gets",
        ));
    }
    if prompt.len() > MAX_PROMPT {
        return Err(ApiErr::bad(format!(
            "the prompt is too long ({} KB, at most {})",
            prompt.len() / 1024,
            MAX_PROMPT / 1024
        )));
    }
    let attempts = attempts(p)?;
    let check = match text(p, "check")? {
        Some(c) if c.trim().is_empty() => return Err(ApiErr::bad("check is empty")),
        c => c.map(String::from),
    };
    let max_parallel = match p.get("max_parallel") {
        None | Some(Value::Null) => attempts.len(),
        Some(v) => v
            .as_u64()
            .filter(|n| *n > 0)
            .map(|n| (n as usize).min(attempts.len()))
            .ok_or_else(|| ApiErr::bad("max_parallel must be at least 1"))?,
    };
    let (timeout_s, check_timeout_s) = (time(p, "timeout_s")?, time(p, "check_timeout_s")?);
    let session = text(p, "session")?.map(String::from);
    let parent = text(p, "parent")?.filter(|s| !s.is_empty());
    let parent = {
        let m = srv.model.lock();
        if let Some(s) = &session
            && m.find_session(s).is_none()
        {
            return Err(ApiErr::not_found(format!("no session {s}")));
        }
        // The pane it is started from: a hint for the tree, not a condition.
        parent.and_then(|t| m.resolve(t)).map(|n| format!("p{n}"))
    };

    let cwd = PathBuf::from(text(p, "cwd")?.unwrap_or(""));
    if !cwd.is_absolute() {
        return Err(ApiErr::bad("cwd must be an absolute path"));
    }
    if !cwd.is_dir() {
        return Err(ApiErr::not_found(format!(
            "{} is not a directory",
            cwd.display()
        )));
    }
    let repo = wt::Repo::of(&cwd).map_err(git_err)?;
    let base = repo.commit(&cwd, text(p, "base")?).map_err(git_err)?;
    let root = repo.root(text(p, "worktree_root")?).map_err(git_err)?;
    let root = root
        .to_str()
        .ok_or_else(|| ApiErr::bad(format!("{} is not UTF-8", root.display())))?
        .to_string();
    let into = repo.branch();
    let mut warnings = Vec::new();
    let main = wt::main_state(&repo).map_err(git_err)?;
    if !main.dirty.is_empty() {
        let n = main.dirty.len() as u64;
        warnings.push(format!(
            "the main checkout has {n} uncommitted change{}: the attempts start from {} and do not have {}",
            wt::plural(n),
            short(&base),
            if n == 1 { "it" } else { "them" }
        ));
    }
    let subs = repo.submodules(&base);
    if !subs.is_empty() {
        warnings.push(format!(
            "submodules are not checked out in new worktrees ({}): the agents have to run git submodule update --init",
            subs.join(", ")
        ));
    }
    if into.is_none() {
        warnings.push(
            "the main checkout has a detached HEAD: picking will need --into BRANCH".to_string(),
        );
    }

    let mut stem = wt::sanitize_name(text(p, "name")?.unwrap_or("fleet"));
    stem.truncate(MAX_ID);
    let stem = wt::sanitize_name(&stem);
    let known: Vec<String> = srv.fleets.map.lock().keys().cloned().collect();
    let labels: BTreeSet<String> = {
        let m = srv.model.lock();
        m.panes.values().filter_map(|p| p.label.clone()).collect()
    };
    // Every attempt gets its plain name. On most disks `Fix` and `fix` would share files.
    let free = |id: &str| {
        !known.iter().any(|k| k.eq_ignore_ascii_case(id))
            && attempts.iter().all(|a| {
                let name = format!("{id}-{}", a.id);
                !labels.contains(&format!("{id}.{}", a.id))
                    && std::fs::symlink_metadata(Path::new(&root).join(&name)).is_err()
                    && !wt::branch_exists(&repo.path, &format!("{}{name}", wt::BRANCH_PREFIX))
            })
    };
    let id = (1..10_000)
        .map(|i| wt::numbered(&stem, i))
        .find(|id| free(id))
        .ok_or_else(|| ApiErr::conflict(format!("no free fleet name for {stem}")))?;
    let fleet = Fleet {
        id: id.clone(),
        prompt: prompt.to_string(),
        repo: repo.path.to_string_lossy().into_owned(),
        base,
        into,
        root,
        check,
        check_timeout_s: check_timeout_s.unwrap_or(CHECK_TIMEOUT_S),
        timeout_s,
        max_parallel,
        session,
        parent,
        created_at: now_ms() / 1000,
        warnings,
        risky_config: wt::config_is_risky(&repo.path),
        picked: None,
        announced: false,
        attempts,
    };
    {
        let mut map = srv.fleets.map.lock();
        if map.contains_key(&id) {
            return Err(ApiErr::conflict(format!("fleet {id} was started just now")));
        }
        // Saved before anything starts: a fleet nobody can find again must not run agents.
        srv.fleets.write(&fleet).map_err(|e| {
            let _ = std::fs::remove_file(srv.fleets.path(&id));
            ApiErr::internal(format!(
                "nothing was started: the fleet cannot be saved: {e}"
            ))
        })?;
        map.insert(id.clone(), fleet);
        prune(&srv.fleets, &mut map);
    }
    sched::ensure(srv);
    srv.emit("fleet.changed", json!({ "fleet": id }));
    srv.fleets.poke();
    Ok(json!({ "fleet": view(srv, &srv.fleets.get(&id)?) }))
}

/// Forget the oldest cleaned-up fleets.
fn prune(fleets: &Fleets, map: &mut BTreeMap<String, Fleet>) {
    let mut old: Vec<(u64, String)> = map
        .values()
        .filter(|f| f.cleaned())
        .map(|f| (f.created_at, f.id.clone()))
        .collect();
    old.sort();
    let n = old.len().saturating_sub(KEEP_CLEANED);
    for (_, id) in old.into_iter().take(n) {
        map.remove(&id);
        let _ = std::fs::remove_file(fleets.path(&id));
        let _ = std::fs::remove_dir_all(fleets.dir.join(&id));
    }
}

fn short(id: &str) -> &str {
    id.get(..10).unwrap_or(id)
}

// ------------------------------------------------------------------ views

/// A fleet as clients see it. Commands and environments stay out: they are long, and may hold
/// secrets.
fn view(srv: &Server, f: &Fleet) -> Value {
    let attempts: Vec<Value> = {
        let m = srv.model.lock();
        f.attempts
            .iter()
            .enumerate()
            .map(|(i, a)| {
                let pane = a
                    .pane
                    .as_deref()
                    .and_then(lb_proto::model::pane_number)
                    .and_then(|n| m.panes.get(&n));
                let mut v = json!({
                    "id": a.id,
                    "n": i + 1,
                    "kind": a.kind,
                    "options": a.options,
                    "state": a.state,
                    "reason": a.reason,
                    "label": f.label(a),
                    // Only while it is open.
                    "pane": pane.map(|p| &p.id),
                    "waiting": pane.is_some_and(|p| {
                        a.state == State::Running
                            && p.exit_code.is_none()
                            && p.status.state == StatusState::Waiting
                    }),
                    "worktree": a.worktree.as_ref().map(|w| json!({
                        "name": w.name, "path": w.path, "branch": w.branch,
                    })),
                    "started_at": a.started_at,
                    "finished_at": a.finished_at,
                    "elapsed_s": a.elapsed_ms().map(|ms| ms as f64 / 1000.0),
                    "merged": a.merged,
                    "cleaned": a.cleaned,
                });
                if let Some(c) = &a.check {
                    v["check"] = json!({
                        "state": c.state,
                        "exit_code": c.exit_code,
                        "reason": c.reason,
                        "secs": c.secs,
                        "tail": c.tail,
                        "log": srv.fleets.log_path(&f.id, &a.id).to_string_lossy(),
                    });
                }
                v
            })
            .collect()
    };
    json!({
        "id": f.id,
        "state": if f.cleaned() { "cleaned" } else if f.active() { "running" } else { "finished" },
        "prompt": f.prompt,
        "title": first_line(&f.prompt, 80),
        "repo": f.repo,
        "base": f.base,
        "into": f.into,
        "check": f.check,
        "check_timeout_s": f.check_timeout_s,
        "timeout_s": f.timeout_s,
        "max_parallel": f.max_parallel,
        "created_at": f.created_at,
        "warnings": f.warnings,
        "picked": f.picked,
        "attempts": attempts,
    })
}
