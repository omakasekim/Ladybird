//! Looking at a fleet and ending it: compare, pick, stop, clean.

use super::sched::stop_pane;
use super::{Attempt, Fleet, Merged, State, flag, git_err, now_ms, strings, text, view};
use crate::server::{ApiErr, ApiResult, Server};
use lb_common::worktree::{
    self as wt, Change, Commit, MergeOutcome, OnConflict, Repo, WorkState, Worktree,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// Files listed per attempt, and shared files; the totals always count all of them.
const MAX_FILES: usize = 500;
/// Commits listed per attempt.
const MAX_COMMITS: usize = 50;
/// Worktrees looked at at the same time.
const PARALLEL: usize = 4;

fn conflict(m: impl Into<String>) -> ApiErr {
    ApiErr::conflict(m)
}

/// What the attempts' work is compared with: the branch picked work goes to. A branch that was
/// deleted since falls back to what the main checkout has, then to the common base.
fn target(f: &Fleet) -> (String, String) {
    let repo = Path::new(&f.repo);
    let now = || Repo::of(repo).ok().and_then(|r| r.branch());
    f.into
        .clone()
        .filter(|b| wt::branch_exists(repo, b))
        .or_else(now)
        .map(|b| (format!("refs/heads/{b}"), b))
        .unwrap_or_else(|| (f.base.clone(), super::short(&f.base).to_string()))
}

/// [redteam] An agent in a sandbox can write the repository's config. What it adds there must not
/// run outside of the sandbox because somebody looks at its work.
fn check_config(f: &Fleet, w: &Worktree) -> Result<(), String> {
    if !f.risky_config
        && (wt::config_is_risky(Path::new(&w.repo)) || wt::config_is_risky(Path::new(&w.path)))
    {
        return Err(format!(
            "the git config of {} was changed since the fleet started and can run programs now (filters, hooks, fsmonitor or similar): look at it before you go on",
            w.repo
        ));
    }
    Ok(())
}

/// One attempt's work, freshly read from git.
struct Work {
    state: WorkState,
    commits: u64,
    log: Vec<Commit>,
    files: Vec<Change>,
    insertions: u64,
    deletions: u64,
}

fn inspect(f: &Fleet, w: &Worktree, into: &str) -> Result<Work, String> {
    check_config(f, w)?;
    let repo = Path::new(&w.repo);
    let state = wt::work_state(w, into).map_err(|e| e.0)?;
    let mut out = Work {
        commits: 0,
        log: Vec::new(),
        files: Vec::new(),
        insertions: 0,
        deletions: 0,
        state,
    };
    if let Some(head) = &out.state.head {
        (out.commits, out.log) = wt::commits(repo, &f.base, head, MAX_COMMITS).map_err(|e| e.0)?;
        let c = if out.state.exists {
            wt::changes(w, &f.base)
        } else {
            wt::changes_between(repo, &f.base, head)
        }
        .map_err(|e| e.0)?;
        (out.files, out.insertions, out.deletions) = (c.files, c.insertions, c.deletions);
    }
    Ok(out)
}

/// Look at every attempt that has a worktree, a few at a time.
fn inspect_all(f: &Fleet, into: &str) -> BTreeMap<String, Result<Work, String>> {
    let todo: Vec<(&str, &Worktree)> = f
        .attempts
        .iter()
        .filter(|a| !a.cleaned && a.state != State::Queued && a.state != State::Starting)
        .filter_map(|a| Some((a.id.as_str(), a.worktree.as_ref()?)))
        .collect();
    let mut out = BTreeMap::new();
    for part in todo.chunks(PARALLEL) {
        std::thread::scope(|s| {
            let threads: Vec<_> = part
                .iter()
                .map(|(id, w)| (*id, s.spawn(|| inspect(f, w, into))))
                .collect();
            for (id, t) in threads {
                let r = t
                    .join()
                    .unwrap_or_else(|_| Err("looking at it failed".into()));
                out.insert(id.to_string(), r);
            }
        });
    }
    out
}

/// Notice what happened to attempts outside of the fleet (`lb agent finish`, git by hand): merged,
/// or removed altogether.
fn sync(
    srv: &Server,
    f: &Fleet,
    into: &(String, String),
    work: &BTreeMap<String, Result<Work, String>>,
) {
    let mut found: Vec<(String, Option<String>, bool, bool)> = Vec::new();
    for a in f.attempts.iter().filter(|a| !a.cleaned) {
        let Some(Ok(w)) = work.get(&a.id) else {
            continue;
        };
        let gone = !w.state.exists && w.state.head.is_none();
        let head = w.state.head.clone().or_else(|| a.head.clone());
        let whole = a.merged.as_ref().is_some_and(|m| m.files.is_empty());
        let merged = !whole
            && head
                .as_deref()
                .is_some_and(|h| h != f.base && wt::is_ancestor(Path::new(&f.repo), h, &into.0));
        if gone || merged || head != a.head {
            found.push((a.id.clone(), head, gone, merged));
        }
    }
    if found.is_empty() {
        return;
    }
    srv.fleets.update(srv, &f.id, |f| {
        for (id, head, gone, merged) in found {
            let Some(a) = f.attempt(&id) else { continue };
            a.head = head;
            if merged {
                a.merged = Some(Merged {
                    into: into.1.clone(),
                    commit: None,
                    files: Vec::new(),
                    at: now_ms() / 1000,
                });
            }
            if gone && !a.state.active() {
                a.cleaned = true;
            }
        }
    });
}

pub fn compare(srv: &Arc<Server>, id: &str) -> ApiResult<Value> {
    let f = srv.fleets.get(id)?;
    let into = target(&f);
    let work = inspect_all(&f, &into.0);
    sync(srv, &f, &into, &work);
    let mut out = view(srv, &srv.fleets.get(id)?);
    out["compared_with"] = json!(into.1);
    let mut touched: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (id, w) in &work {
        for c in w.iter().flat_map(|w| &w.files) {
            for p in c.from.iter().chain([&c.path]) {
                let v = touched.entry(p).or_default();
                if v.last() != Some(&id.as_str()) {
                    v.push(id);
                }
            }
        }
    }
    let mut shared: Vec<(&str, Vec<&str>)> =
        touched.into_iter().filter(|(_, a)| a.len() > 1).collect();
    shared.sort_by_key(|(p, a)| (std::cmp::Reverse(a.len()), *p));
    out["shared_total"] = json!(shared.len());
    out["shared"] = json!(
        shared
            .iter()
            .take(MAX_FILES)
            .map(|(p, a)| json!({ "path": p, "attempts": a }))
            .collect::<Vec<_>>()
    );
    for a in out["attempts"].as_array_mut().into_iter().flatten() {
        let Some(w) = a["id"].as_str().and_then(|id| work.get(id)) else {
            continue;
        };
        a["work"] = match w {
            Err(e) => json!({ "error": e }),
            Ok(w) => json!({
                "exists": w.state.exists,
                "head": w.state.head,
                "on_branch": w.state.on_branch,
                "commits": w.commits,
                "log": w.log,
                "files": w.files.len(),
                "insertions": w.insertions,
                "deletions": w.deletions,
                "list": &w.files[..w.files.len().min(MAX_FILES)],
                "uncommitted": w.state.dirty.len(),
                "ahead": w.state.ahead,
                "stray": w.state.stray,
            }),
        };
    }
    Ok(json!({ "fleet": out }))
}

// ------------------------------------------------------------------ pick

fn word(s: State) -> &'static str {
    match s {
        State::Queued => "queued",
        State::Starting => "starting",
        State::Running => "running",
        State::Checking => "being checked",
        State::Done => "done",
        State::Failed => "failed",
        State::TimedOut => "timed out",
        State::Stopped => "stopped",
        State::Interrupted => "interrupted",
    }
}

pub fn pick(srv: &Arc<Server>, id: &str, p: &Value) -> ApiResult<Value> {
    let which = text(p, "attempt")?.ok_or_else(|| ApiErr::bad("missing `attempt`"))?;
    let merge = flag(p, "merge")?;
    let files = strings(p, "files")?;
    let (commit, message) = (text(p, "commit")?, text(p, "message")?);
    let into = text(p, "into")?;
    let on = match text(p, "conflicts")? {
        None | Some("stop") => OnConflict::Stop,
        Some("leave") => OnConflict::Leave,
        Some(_) => return Err(ApiErr::bad("conflicts must be stop or leave")),
    };
    if merge && !files.is_empty() {
        return Err(ApiErr::bad(
            "merge takes everything: leave out files, or merge",
        ));
    }
    let asked = commit.is_some() || message.is_some() || into.is_some() || on == OnConflict::Leave;
    if !merge && files.is_empty() && asked {
        return Err(ApiErr::bad(
            "nothing is merged without merge or files; the other options belong to those",
        ));
    }
    let _one = srv.fleets.git.lock();
    let f = srv.fleets.get(id)?;
    let a = f.find(which)?;
    if a.cleaned {
        return Err(conflict(format!(
            "{} was cleaned up: its worktree and branch are gone",
            a.id
        )));
    }
    let Some(w) = &a.worktree else {
        return Err(conflict(format!(
            "{} is {} and has no worktree",
            a.id,
            word(a.state)
        )));
    };
    let mut out = json!({ "attempt": a.id, "worktree": w.path, "name": w.name });
    if merge || !files.is_empty() {
        if a.state.active() {
            return Err(conflict(format!(
                "{} is {}: wait for it, or stop it first (lb fleet stop {id} {})",
                a.id,
                word(a.state),
                a.id
            )));
        }
        let done = bring_home(&f, a, w, into, &files, commit, message, on)?;
        out["into"] = json!(done.into);
        match done.outcome {
            MergeOutcome::Merged(c) => {
                out["merged"] = json!(true);
                out["commit"] = json!(c);
                srv.fleets.update(srv, id, |f| {
                    if let Some(a) = f.attempt(&a.id) {
                        a.merged = Some(Merged {
                            into: done.into.clone(),
                            commit: Some(c),
                            // Everything stays everything when a file is taken again later.
                            files: match &a.merged {
                                Some(m) if m.files.is_empty() => Vec::new(),
                                Some(m) => {
                                    let mut v = m.files.clone();
                                    v.extend(
                                        files.iter().filter(|x| !m.files.contains(x)).cloned(),
                                    );
                                    if merge { Vec::new() } else { v }
                                }
                                None => files.clone(),
                            },
                            at: now_ms() / 1000,
                        });
                    }
                });
            }
            MergeOutcome::Nothing => {
                out["merged"] = json!(false);
                out["nothing"] = json!(true);
            }
            MergeOutcome::Conflicts(c) => {
                out["merged"] = json!(false);
                out["conflicts"] = json!(c);
                out["left"] = json!(false);
            }
            MergeOutcome::Left(c) => {
                out["merged"] = json!(false);
                out["conflicts"] = json!(c);
                out["left"] = json!(true);
                out["undo"] = json!(if merge {
                    "git merge --abort"
                } else {
                    "git cherry-pick --abort"
                });
            }
        }
    }
    srv.fleets
        .update(srv, id, |f| f.picked = Some(a.id.clone()));
    out["fleet"] = view(srv, &srv.fleets.get(id)?);
    Ok(out)
}

struct Done {
    into: String,
    outcome: MergeOutcome,
}

#[allow(clippy::too_many_arguments, reason = "the options of one request")]
fn bring_home(
    f: &Fleet,
    a: &Attempt,
    w: &Worktree,
    into: Option<&str>,
    files: &[String],
    commit: Option<&str>,
    message: Option<&str>,
    on: OnConflict,
) -> ApiResult<Done> {
    check_config(f, w).map_err(conflict)?;
    let repo = Repo::of(Path::new(&w.repo)).map_err(git_err)?;
    let into = into
        .map(String::from)
        .or_else(|| f.into.clone())
        .or_else(|| repo.branch())
        .ok_or_else(|| {
            conflict(
                "the main checkout has a detached HEAD: say which branch to merge into (--into)",
            )
        })?;
    // Every precondition before the first change, which is the commit below.
    wt::check_main(&repo, &into).map_err(git_err)?;
    let st = wt::work_state(w, &format!("refs/heads/{into}")).map_err(git_err)?;
    if st.exists {
        match &st.on_branch {
            Some(b) if *b == w.branch => {}
            other => {
                let on = match other {
                    Some(b) => format!("on branch {b}"),
                    None => "on a detached HEAD".into(),
                };
                return Err(conflict(format!(
                    "{} is {on}, not on {}: its work is not on that branch; put it there first (git -C {} branch -f {} HEAD)",
                    a.id, w.branch, w.path, w.branch
                )));
            }
        }
        if !st.dirty.is_empty() {
            let Some(m) = commit else {
                let n = st.dirty.len() as u64;
                return Err(conflict(format!(
                    "{} has {n} uncommitted file{}: commit them in {}, or pass --commit [MESSAGE]",
                    a.id,
                    wt::plural(n),
                    w.path
                )));
            };
            let m = if m.trim().is_empty() {
                format!("lb: {}", w.name)
            } else {
                m.to_string()
            };
            wt::commit_all(w, &m).map_err(git_err)?;
        }
    }
    let default = match files {
        [] => format!("Merge {} ({})", w.branch, w.name),
        [one] => format!("{one} from {}", w.branch),
        many => format!("{} files from {}", many.len(), w.branch),
    };
    let message = message.filter(|m| !m.trim().is_empty()).unwrap_or(&default);
    let outcome = if files.is_empty() {
        wt::merge_branch(&repo, w, &into, message, on)
    } else {
        wt::merge_files(&repo, w, &into, files, message, on)
    }
    .map_err(git_err)?;
    Ok(Done { into, outcome })
}

// ------------------------------------------------------------------ stop

/// The attempts a request names; all of them when it names none.
fn chosen(f: &Fleet, p: &Value) -> ApiResult<Vec<String>> {
    let names = strings(p, "attempts")?;
    if names.is_empty() {
        return Ok(f.attempts.iter().map(|a| a.id.clone()).collect());
    }
    let mut out: Vec<String> = Vec::new();
    for n in &names {
        let id = &f.find(n)?.id;
        if !out.contains(id) {
            out.push(id.clone());
        }
    }
    Ok(out)
}

/// Stop these attempts and wait until nothing of them runs. Returns the ones that were active.
fn stop_ids(srv: &Arc<Server>, fleet: &str, ids: &[String]) -> Vec<String> {
    let mut panes: Vec<(String, u32)> = Vec::new();
    let stopped = srv
        .fleets
        .update(srv, fleet, |f| {
            let mut out = Vec::new();
            for id in ids {
                let Some(a) = f.attempt(id).filter(|a| a.state.active()) else {
                    continue;
                };
                out.push(id.clone());
                if let Some(c) = &a.live.cancel {
                    a.live.recheck = false;
                    c.store(true, Ordering::SeqCst);
                }
                match a.state {
                    // The agent is done; only the check is stopped.
                    State::Checking => {}
                    State::Queued => {
                        a.settle(State::Stopped, Some("stopped before it started".into()));
                        a.finished_at = None;
                    }
                    s => {
                        a.settle(State::Stopped, Some("stopped".into()));
                        if s == State::Running
                            && let Some(n) =
                                a.pane.as_deref().and_then(lb_proto::model::pane_number)
                        {
                            a.live.stopping = true;
                            panes.push((id.clone(), n));
                        }
                    }
                }
            }
            out
        })
        .unwrap_or_default();
    std::thread::scope(|s| {
        for (_, n) in &panes {
            s.spawn(|| stop_pane(srv, *n));
        }
    });
    if let Some(f) = srv.fleets.map.lock().get_mut(fleet) {
        for (id, _) in &panes {
            if let Some(a) = f.attempt(id) {
                a.live.stopping = false;
            }
        }
    }
    // Checks and half-made worktrees are ended by their own threads.
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(30) {
        let busy = srv.fleets.map.lock().get(fleet).is_some_and(|f| {
            f.attempts.iter().any(|a| {
                stopped.contains(&a.id)
                    && (a.live.cancel.is_some() || a.live.launching || a.live.stopping)
            })
        });
        if !busy {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    srv.fleets.poke();
    stopped
}

pub fn stop(srv: &Arc<Server>, id: &str, p: &Value) -> ApiResult<Value> {
    let f = srv.fleets.get(id)?;
    let ids = chosen(&f, p)?;
    let stopped = stop_ids(srv, id, &ids);
    if stopped.is_empty() {
        return Err(conflict(if ids.len() == f.attempts.len() {
            format!("nothing is running in fleet {id}")
        } else {
            format!("{} is not running", ids.join(", "))
        }));
    }
    Ok(json!({ "stopped": stopped, "fleet": view(srv, &srv.fleets.get(id)?) }))
}

// ------------------------------------------------------------------ clean

pub fn clean(srv: &Arc<Server>, id: &str, p: &Value) -> ApiResult<Value> {
    let force = flag(p, "force")?;
    let _one = srv.fleets.git.lock();
    let f = srv.fleets.get(id)?;
    let ids = chosen(&f, p)?;
    let active: Vec<String> = f
        .attempts
        .iter()
        .filter(|a| ids.contains(&a.id) && a.state.active())
        .map(|a| a.id.clone())
        .collect();
    if force && !active.is_empty() {
        stop_ids(srv, id, &active);
    }
    let into = target(&f);
    let f = srv.fleets.get(id)?;
    let (mut removed, mut kept) = (Vec::new(), Vec::new());
    for a in f
        .attempts
        .iter()
        .filter(|a| ids.contains(&a.id) && !a.cleaned)
    {
        match clean_one(srv, a, &into, force) {
            Ok(v) => {
                removed.push(v);
                srv.fleets.update(srv, id, |f| {
                    if let Some(a) = f.attempt(&a.id) {
                        a.cleaned = true;
                    }
                });
            }
            Err(why) => kept.push(json!({ "attempt": a.id, "reason": why })),
        }
    }
    let f = srv.fleets.get(id)?;
    if f.cleaned() {
        // The logs of its checks; their last lines stay in the fleet's own file.
        let _ = std::fs::remove_dir_all(srv.fleets.dir.join(id));
    }
    Ok(json!({ "removed": removed, "kept": kept, "fleet": view(srv, &f) }))
}

fn clean_one(
    srv: &Server,
    a: &Attempt,
    into: &(String, String),
    force: bool,
) -> Result<Value, String> {
    if a.state.active() {
        return Err(format!("it is {}: stop it first", word(a.state)));
    }
    let mut out = json!({ "attempt": a.id });
    let pane = a.pane.as_deref().and_then(lb_proto::model::pane_number);
    let close = || {
        if let Some(n) = pane {
            stop_pane(srv, n);
            srv.close_pane(n);
        }
    };
    let Some(w) = &a.worktree else {
        close();
        return Ok(out);
    };
    if !Path::new(&w.repo).exists() {
        if Path::new(&w.path).exists() {
            return Err(format!(
                "its repository {} is gone; delete {} yourself",
                w.repo, w.path
            ));
        }
        close();
        wt::remove_record(&srv.home, w);
        return Ok(out);
    }
    // Merged somewhere else than the fleet's branch: that is where its work is.
    let whole = a.merged.as_ref().filter(|m| m.files.is_empty());
    let into = whole
        .map(|m| (format!("refs/heads/{}", m.into), m.into.clone()))
        .filter(|(_, b)| wt::branch_exists(Path::new(&w.repo), b))
        .unwrap_or_else(|| into.clone());
    // Before the pane goes: a refusal must change nothing.
    let st = wt::work_state(w, &into.0).map_err(|e| e.0)?;
    let loses = st.loses(w, &into.1);
    if !force && let Some(why) = loses {
        return Err(match &a.merged {
            Some(m) if !m.files.is_empty() => {
                format!("{why} (only {} was taken)", m.files.join(", "))
            }
            _ => why,
        });
    }
    close();
    let d = wt::discard(w, &into.0, force, true).map_err(|e| e.0)?;
    wt::remove_record(&srv.home, w);
    out["branch"] = json!(w.branch);
    if loses.is_some() {
        out["recover"] = json!(d.recover);
        out["snapshot_error"] = json!(d.snapshot_error);
    }
    Ok(out)
}
