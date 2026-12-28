//! `lb agent spawn --worktree` and `lb agent finish`: git worktrees for parallel agents (v0.3,
//! orchestrate). The git work is in `lb_common::worktree`, shared with ladybirdd's fleets; this
//! module finds the worktree a pane or name means and runs `finish`. `gh` is used for `--pr` when
//! it is installed.
//!
//! `lb agent spawn ... --worktree [NAME]` creates `<repo>/.ladybird/worktrees/<NAME>` (or under
//! `--worktree-root` / `$LADYBIRD_WORKTREE_ROOT`) on a new branch `lb/<NAME>`, starts the agent
//! there and records `{name, path, branch, repo, base}` in the pane's lineage and in
//! `$LADYBIRD_HOME/worktrees/<NAME>-<hash>.json` (so `finish` works after the pane is closed).
//! One directory per agent also means `claude --continue` and friends resume that agent's own
//! conversation, not whichever ran last in the shared checkout.
//!
//! Safety rules, tested in tests/worktrees.rs:
//! - never `push --force`; without `--force` nothing is removed that would lose uncommitted files
//!   or commits INTO does not have (on the branch, on a detached HEAD, or in a submodule);
//! - with `--force` the answer lists what went and names a commit it can be brought back from;
//! - `--merge` never switches the main checkout's branch, never touches a dirty one or one in the
//!   middle of a merge, and changes nothing when the merge would conflict.

use crate::Ctx;
use anyhow::{Context as _, Result, anyhow, bail};
use lb_common::worktree::{self as wt, MergeOutcome, OnConflict, Repo, WorkState};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

pub use lb_common::worktree::{Worktree, create, main_repo, sanitize_name};

/// Undo [`create`] after the agent failed to start.
pub fn rollback(ctx: &Ctx, w: &Worktree) {
    match wt::rollback(w) {
        Ok(()) => remove_record(ctx, w),
        Err(e) => eprintln!("lb: the worktree {} stays: {e}", w.name),
    }
}

// ------------------------------------------------------------------ records

pub fn save_record(ctx: &Ctx, w: &Worktree) -> Result<()> {
    wt::save_record(&ctx.home()?, w).context("recording the worktree")
}

fn remove_record(ctx: &Ctx, w: &Worktree) {
    if let Ok(home) = ctx.home() {
        wt::remove_record(&home, w);
    }
}

pub fn records(ctx: &Ctx) -> Vec<Worktree> {
    ctx.home().map(|h| wt::records(&h)).unwrap_or_default()
}

/// Find a worktree by pane id/label (via the server's lineage), record label, or name.
pub(crate) fn resolve(ctx: &Ctx, target: &str) -> Result<(Worktree, Option<String>)> {
    let mut pane_id = None;
    let mut from_pane = None;
    if let Ok(Some(mut c)) = ctx.connect_existing()
        && let Ok(st) = c.call("state.get", json!({}))
        && let Some(panes) = st.get("panes").and_then(Value::as_object)
        && let Some(p) = panes.values().find(|p| {
            p.get("id").and_then(Value::as_str) == Some(target)
                || p.get("label").and_then(Value::as_str) == Some(target)
        })
    {
        pane_id = p.get("id").and_then(Value::as_str).map(String::from);
        from_pane = p
            .pointer("/lineage/worktree")
            .and_then(|w| serde_json::from_value::<Worktree>(w.clone()).ok());
    }
    let recs = records(ctx);
    if let Some(w) = from_pane {
        // [redteam] A pane's lineage is data anyone with the token, or an imported session
        // file, can set: use only a worktree lb itself recorded, never paths/branches from it.
        let rec = recs
            .into_iter()
            .find(|r| r.path == w.path && r.repo == w.repo)
            .ok_or_else(|| {
                anyhow!(
                    "pane {target} names worktree {} that lb did not create here (no record in \
                     $LADYBIRD_HOME/worktrees); finish it with git yourself",
                    w.path
                )
            })?;
        return Ok((rec, pane_id));
    }
    if pane_id.is_some() {
        bail!("pane {target} was not started in a worktree (lb agent spawn --worktree)");
    }
    let here = std::env::current_dir()
        .ok()
        .and_then(|d| main_repo(&d).ok())
        .map(|p| p.to_string_lossy().into_owned());
    pick(recs, target, here.as_deref()).map(|w| (w, None))
}

/// The one record `target` means: by name (or path) first, then by the label it was spawned with. Labels
/// are free again once a pane is closed, so several records can have the same one; guessing could
/// discard the wrong agent's work.
fn pick(recs: Vec<Worktree>, target: &str, here: Option<&str>) -> Result<Worktree> {
    for by_name in [true, false] {
        let mut hits: Vec<&Worktree> = recs
            .iter()
            .filter(|r| {
                if by_name {
                    r.name == target || r.path == target
                } else {
                    r.label.as_deref() == Some(target)
                }
            })
            .collect();
        if hits.len() > 1 && hits.iter().any(|r| Some(r.repo.as_str()) == here) {
            hits.retain(|r| Some(r.repo.as_str()) == here);
        }
        match hits.as_slice() {
            [] => {}
            [one] => return Ok((*one).clone()),
            many if many.iter().all(|r| r.repo == many[0].repo) => bail!(
                "{target} is the label of several worktrees; name one: {}",
                many.iter()
                    .map(|r| r.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            _ => bail!("{target} names worktrees in several repositories: run this inside one"),
        }
    }
    bail!("no pane or worktree named {target} (see lb agent worktrees)")
}

// ------------------------------------------------------------------ finish

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Report,
    Merge,
    Pr,
    Discard,
}

pub struct FinishOpts {
    pub mode: Mode,
    pub into: Option<String>,
    pub force: bool,
    pub keep: bool,
    pub commit: Option<String>,
    pub remote: String,
}

/// Facts about a worktree's branch, as `finish` prints them.
fn facts(w: &Worktree, into: &str, s: &WorkState) -> Value {
    let dirty: Vec<String> = s.dirty.iter().map(|e| e.to_string()).collect();
    let mut f = json!({
        "name": w.name,
        "path": w.path,
        "branch": w.branch,
        "repo": w.repo,
        "into": into,
        "exists": s.exists,
        "dirty": dirty,
        "ahead": s.ahead,
    });
    if s.exists && s.on_branch.as_deref() != Some(w.branch.as_str()) {
        f["on_branch"] = json!(s.on_branch);
        f["stray"] = json!(s.stray);
    }
    if !s.submodules.is_empty() {
        f["submodules"] = json!(s.submodules);
    }
    f
}

fn have_gh() -> bool {
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|d| d.join("gh").is_file()))
}

/// Close the agent's pane and wait for its process: it must not write into a directory that is
/// being removed.
fn close_pane(ctx: &Ctx, pane: &str) -> bool {
    let Ok(Some(mut c)) = ctx.connect_existing() else {
        return false;
    };
    let pid = c
        .call("state.get", json!({}))
        .ok()
        .and_then(|st| {
            st.pointer(&format!("/panes/{pane}/pid"))
                .and_then(Value::as_u64)
        })
        .and_then(|p| u32::try_from(p).ok());
    let _ = c.call("pane.close", json!({ "target": pane }));
    if let Some(pid) = pid {
        let t = Instant::now();
        while crate::plan::pid_alive(pid) && t.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    true
}

pub fn finish(ctx: &Ctx, target: &str, o: &FinishOpts) -> Result<(Value, i32)> {
    let (w, pane) = resolve(ctx, target)?;
    let repo = Repo::of(Path::new(&w.repo))?;
    // What the work is compared with: INTO, else the main checkout's branch, else (detached HEAD)
    // the commit it is on.
    let (into, into_ref) = match o.into.clone().or_else(|| repo.branch()) {
        Some(b) => {
            if !wt::branch_exists(&repo.path, &b) {
                bail!("branch {b:?} does not exist in {}", repo.path.display());
            }
            let r = format!("refs/heads/{b}");
            (b, r)
        }
        None if matches!(o.mode, Mode::Report | Mode::Discard) => {
            ("HEAD".to_string(), repo.commit(&repo.path, None)?)
        }
        None => bail!(
            "the main checkout {} has a detached HEAD: pass --into",
            repo.path.display()
        ),
    };
    let mut st = wt::work_state(&w, &into_ref)?;
    let mut f = facts(&w, &into, &st);
    if let Some(p) = &pane {
        f["pane"] = json!(p);
    }
    if o.mode == Mode::Report {
        f["action"] = json!("report");
        return Ok((f, 0));
    }

    // A running agent may still be writing: refuse unless forced.
    if let Some(p) = &pane
        && !o.force
        && let Ok(Some(mut c)) = ctx.connect_existing()
        && let Ok(s) = c.call("state.get", json!({}))
        && let Some(pv) = s.pointer(&format!("/panes/{p}"))
    {
        let state = pv.pointer("/status/state").and_then(Value::as_str);
        let running = pv.get("exit_code").is_none_or(Value::is_null);
        if running && state == Some("working") {
            bail!("{p} is still working; wait for it (lb agent wait {p}) or pass --force");
        }
    }

    // Every precondition before any change (the --commit below is one).
    if o.mode == Mode::Merge {
        wt::check_main(&repo, &into)?;
    }
    if o.mode == Mode::Pr && !have_gh() {
        bail!(
            "gh is not installed; push and open the PR yourself: git -C {} push -u {} {}",
            w.path,
            o.remote,
            w.branch
        );
    }
    if o.mode != Mode::Discard {
        // The agent moved off its branch: `lb/NAME` does not have (all of) its work.
        if st.exists && st.on_branch.as_deref() != Some(w.branch.as_str()) {
            let on = match &st.on_branch {
                Some(b) => format!("on branch {b}"),
                None => "on a detached HEAD".into(),
            };
            bail!(
                "{} is {on}, not on {}: bring its commits there first (git -C {} branch -f {} HEAD, then switch to it)",
                w.path,
                w.branch,
                w.path,
                w.branch
            );
        }
        if !st.dirty.is_empty() {
            let Some(msg) = &o.commit else {
                bail!(
                    "{} has uncommitted changes ({} files): commit them, or pass --commit [MSG]",
                    w.path,
                    st.dirty.len()
                );
            };
            let msg = if msg.is_empty() {
                format!("lb: {}", w.name)
            } else {
                msg.clone()
            };
            wt::commit_all(&w, &msg)?;
            st = wt::work_state(&w, &into_ref)?;
            f = facts(&w, &into, &st);
            if let Some(p) = &pane {
                f["pane"] = json!(p);
            }
        }
    }

    let (action, remove, delete_branch) = match o.mode {
        Mode::Report => unreachable!("answered above"),
        Mode::Merge => {
            let msg = format!("Merge {} ({})", w.branch, w.name);
            match wt::merge_branch(&repo, &w, &into, &msg, OnConflict::Stop)? {
                MergeOutcome::Merged(c) => f["commit"] = json!(c),
                MergeOutcome::Nothing => {}
                MergeOutcome::Conflicts(c) | MergeOutcome::Left(c) => bail!(
                    "merge aborted before it changed anything, the worktree is kept: {} and {into} both changed {}",
                    w.branch,
                    c.iter()
                        .map(|c| format!("{} ({})", c.path, c.kind))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            }
            ("merged", !o.keep, !o.keep)
        }
        Mode::Pr => {
            if st.ahead == 0 {
                bail!(
                    "{} has no commits beyond {into}: nothing to open a PR for",
                    w.branch
                );
            }
            // Never --force: a rejected push is reported as is. The directory may be gone.
            let from = if st.exists { &w.path } else { &w.repo };
            wt::git(
                Path::new(from),
                &["push", "--quiet", "-u", "--", &o.remote, &w.branch],
            )?;
            let mut gh = lb_common::program::command("gh");
            gh.env("PATH", lb_common::program::path());
            wt::clean_env(&mut gh);
            let out = gh
                .current_dir(from)
                .args([
                    "pr", "create", "--fill", "--head", &w.branch, "--base", &into,
                ])
                .stdin(Stdio::null())
                .output()
                .context("running gh")?;
            if !out.status.success() {
                bail!(
                    "gh pr create failed (the branch is pushed): {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
            f["pr"] = json!(String::from_utf8_lossy(&out.stdout).trim());
            // The branch holds unmerged work: keep it. The clean worktree may go.
            ("pr", !o.keep, false)
        }
        Mode::Discard => {
            if !o.force
                && let Some(why) = st.loses(&w, &into)
            {
                bail!("{why}; pass --force to throw that away");
            }
            ("discarded", true, true)
        }
    };
    f["action"] = json!(action);
    f["worktree_removed"] = json!(false);
    f["branch_deleted"] = json!(false);
    if !remove {
        return Ok((f, 0));
    }
    if let Some(p) = &pane
        && close_pane(ctx, p)
    {
        f["closed"] = json!(p);
    }
    let discard = o.mode == Mode::Discard;
    match wt::discard(&w, &into_ref, discard && o.force, delete_branch) {
        Ok(done) => {
            f["worktree_removed"] = json!(true);
            f["branch_deleted"] = json!(done.branch.is_some());
            if discard && o.force && (st.ahead > 0 || st.stray > 0 || !st.dirty.is_empty()) {
                f["recover"] = json!(done.recover);
                f["snapshot_error"] = json!(done.snapshot_error);
            }
            remove_record(ctx, &w);
        }
        // Merged or pushed already: that stands, the leftover is reported.
        Err(e) if !discard => f["kept"] = json!(e.to_string()),
        Err(e) => return Err(e.into()),
    }
    Ok((f, 0))
}

pub fn human(f: &Value) -> String {
    let s = |k: &str| f.get(k).and_then(Value::as_str).unwrap_or("");
    let dirty = f["dirty"].as_array().map_or(0, Vec::len);
    let ahead = f["ahead"].as_u64().unwrap_or(0);
    let mut out = match s("action") {
        "report" => {
            let mut out = format!(
                "{} {} -> {}: {ahead} commit(s) ahead, {dirty} uncommitted file(s)\n  {}\n",
                s("name"),
                s("branch"),
                s("into"),
                s("path")
            );
            if f["exists"] == false {
                out.push_str("  the directory is gone; the branch still has its commits\n");
            }
            if let Some(on) = f.get("on_branch") {
                out.push_str(&match on.as_str() {
                    Some(b) => format!("  the agent switched to branch {b}\n"),
                    None => format!(
                        "  detached HEAD, {} commit(s) no branch has\n",
                        f["stray"].as_u64().unwrap_or(0)
                    ),
                });
            }
            out.push_str("finish with --merge, --pr or --discard");
            out
        }
        "merged" => format!("merged {} into {}", s("branch"), s("into")),
        "pr" => format!("pushed {}; PR: {}", s("branch"), s("pr")),
        "discarded" => format!("discarded {} ({})", s("name"), s("branch")),
        a => a.to_string(),
    };
    if !s("kept").is_empty() {
        out.push_str(&format!("\nthe worktree is kept: {}", s("kept")));
    }
    if !s("snapshot_error").is_empty() {
        out.push_str(&format!(
            "\nits uncommitted files could not be saved first: {}",
            s("snapshot_error")
        ));
    }
    if !s("recover").is_empty() {
        out.push_str(&format!(
            "\nto bring it back (until git cleans up): git -C {} branch NAME {}",
            lb_common::open::shell_quote(s("repo")),
            s("recover")
        ));
    }
    out
}

/// Where `spawn --worktree` creates one: `cwd`, else the current directory.
pub fn start_dir(cwd: Option<&str>) -> Result<PathBuf> {
    match cwd {
        Some(d) => Ok(PathBuf::from(d)),
        None => std::env::current_dir().context("current directory"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(name: &str, label: &str, repo: &str) -> Worktree {
        Worktree {
            name: name.into(),
            label: Some(label.into()),
            repo: repo.into(),
            ..Default::default()
        }
    }

    #[test]
    fn a_target_means_one_worktree_or_none() {
        let recs = vec![
            rec("fix", "a", "/r"),
            rec("fix-2", "fix", "/r"),
            rec("t-1", "tests", "/r"),
            rec("t-2", "tests", "/r"),
            rec("both", "x", "/r"),
            rec("both", "x", "/s"),
        ];
        let p = |t: &str, here| pick(recs.clone(), t, here).map(|w| (w.name, w.repo));
        let e = |t: &str, here| pick(recs.clone(), t, here).unwrap_err().to_string();
        // A name wins over another worktree's label.
        assert_eq!(p("fix", None).unwrap().0, "fix");
        assert_eq!(p("a", None).unwrap().0, "fix");
        // A label used twice is never guessed.
        assert!(e("tests", Some("/r")).contains("t-1, t-2"));
        assert_eq!(p("both", Some("/s")).unwrap().1, "/s");
        assert!(e("both", Some("/elsewhere")).contains("several repositories"));
        assert!(e("both", None).contains("several repositories"));
        assert!(e("nope", None).contains("no pane or worktree"));
    }
}
