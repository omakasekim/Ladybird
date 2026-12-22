//! Git worktrees for parallel agents (v0.3, orchestrate). Only the `git` CLI is used, and `gh`
//! for `--pr` when it is installed.
//!
//! `lb agent spawn ... --worktree [NAME]` creates `<repo>/.ladybird/worktrees/<NAME>` (or under
//! `--worktree-root` / `$LADYBIRD_WORKTREE_ROOT`) on a new branch `lb/<NAME>`, starts the agent
//! there and records `{name, path, branch, repo, base}` in the pane's lineage and in
//! `$LADYBIRD_HOME/worktrees/<NAME>-<hash>.json` (so `finish` works after the pane is closed).
//! One directory per agent also means `claude --continue` and friends resume that agent's own
//! conversation, not whichever ran last in the shared checkout.
//!
//! Safety rules, enforced here and tested in tests/worktrees.rs:
//! - never `push --force`, never `branch -D` or `worktree remove --force` without `--force`;
//! - `--discard` refuses a dirty worktree or a branch with commits that are not merged;
//! - `--merge` never switches the main checkout's branch, and aborts a conflicting merge.

use crate::Ctx;
use anyhow::{Context as _, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const BRANCH_PREFIX: &str = "lb/";
pub const DEFAULT_ROOT: &str = ".ladybird/worktrees";
pub const ROOT_ENV: &str = "LADYBIRD_WORKTREE_ROOT";

/// What `lineage.worktree` and the record file hold (same shape as lb_proto `WorktreeRef`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Worktree {
    pub name: String,
    pub path: String,
    pub branch: String,
    pub repo: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// Pane started in it (record file only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl Worktree {
    /// The `lineage.worktree` value sent to the server.
    pub fn lineage_json(&self) -> Value {
        json!({
            "name": self.name,
            "path": self.path,
            "branch": self.branch,
            "repo": self.repo,
            "base": self.base,
        })
    }
}

/// Run git in `dir`; stdout (trimmed) on success, stderr in the error.
pub fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .context("running git (is git installed?)")?;
    if !out.status.success() {
        bail!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string())
}

fn git_ok(dir: &Path, args: &[&str]) -> bool {
    Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// The main checkout of the repository containing `dir` (also when `dir` is a linked worktree).
pub fn main_repo(dir: &Path) -> Result<PathBuf> {
    let common = git(
        dir,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .with_context(|| format!("{} is not inside a git repository", dir.display()))?;
    let common = PathBuf::from(common);
    if common.file_name().is_some_and(|n| n == ".git")
        && let Some(parent) = common.parent()
    {
        return Ok(parent.to_path_buf());
    }
    // Bare repositories or unusual layouts: the top level of `dir`.
    Ok(PathBuf::from(git(dir, &["rev-parse", "--show-toplevel"])?))
}

/// A safe worktree/branch name: `[A-Za-z0-9._-]`, at most 64 chars, no leading `.`/`-`.
pub fn sanitize_name(raw: &str) -> String {
    let mut s: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .take(64)
        .collect();
    while s.starts_with(['.', '-']) {
        s.remove(0);
    }
    loop {
        if let Some(t) = s.strip_suffix(".lock") {
            s = t.to_string();
        } else if s.ends_with(['.', '-']) {
            s.pop();
        } else {
            break;
        }
    }
    let s = s.replace("..", "-");
    if s.is_empty() { "wt".to_string() } else { s }
}

/// The configured root: `--worktree-root`, else `$LADYBIRD_WORKTREE_ROOT`, else the default.
fn root_setting(root: Option<&str>) -> PathBuf {
    PathBuf::from(
        root.map(String::from)
            .or_else(|| std::env::var(ROOT_ENV).ok().filter(|s| !s.is_empty()))
            .unwrap_or_else(|| DEFAULT_ROOT.to_string()),
    )
}

fn root_dir(repo: &Path, root: Option<&str>) -> PathBuf {
    let p = root_setting(root);
    if p.is_absolute() { p } else { repo.join(p) }
}

/// [redteam] Refuse a relative root that goes through a symlink inside the repository: a cloned
/// repo can commit `.ladybird/worktrees` (or `.ladybird`) as a symlink, and `git worktree add`
/// would then write the repo's files wherever it points. An absolute root is the user's choice.
fn check_root(repo: &Path, root: &Path) -> Result<()> {
    let Ok(rel) = root.strip_prefix(repo) else {
        return Ok(());
    };
    let mut cur = repo.to_path_buf();
    for c in rel.components() {
        cur.push(c);
        if std::fs::symlink_metadata(&cur).is_ok_and(|m| m.file_type().is_symlink()) {
            bail!(
                "worktree root {} goes through the symlink {} inside the repository; \
                 pass an absolute --worktree-root if that is intended",
                root.display(),
                cur.display()
            );
        }
    }
    Ok(())
}

/// Keep the default worktree root out of `git status` of the main checkout (`.git/info/exclude`,
/// which is never committed).
fn exclude_root(repo: &Path, root: &Path) {
    let Ok(rel) = root.strip_prefix(repo) else {
        return;
    };
    let Some(first) = rel.components().next() else {
        return;
    };
    let line = format!("/{}/", first.as_os_str().to_string_lossy());
    let Ok(info) = git(
        repo,
        &["rev-parse", "--path-format=absolute", "--git-path", "info"],
    ) else {
        return;
    };
    let info = PathBuf::from(info);
    let file = info.join("exclude");
    let cur = std::fs::read_to_string(&file).unwrap_or_default();
    if cur.lines().any(|l| l.trim() == line) {
        return;
    }
    let _ = std::fs::create_dir_all(&info);
    let mut next = cur;
    if !next.is_empty() && !next.ends_with('\n') {
        next.push('\n');
    }
    next.push_str(&line);
    next.push('\n');
    let _ = std::fs::write(&file, next);
}

fn branch_exists(repo: &Path, branch: &str) -> bool {
    git_ok(
        repo,
        &[
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ],
    )
}

/// Create a worktree on a new branch `lb/<name>` from `base` (default HEAD). A name that is
/// taken (directory or branch) gets a `-2`, `-3`... suffix.
pub fn create(dir: &Path, name: &str, base: Option<&str>, root: Option<&str>) -> Result<Worktree> {
    let repo = main_repo(dir)?;
    let relative_root = root_setting(root).is_relative();
    let root = root_dir(&repo, root);
    if relative_root {
        check_root(&repo, &root)?;
    }
    let base_ref = base.unwrap_or("HEAD");
    let base_sha = git(
        &repo,
        &["rev-parse", "--verify", &format!("{base_ref}^{{commit}}")],
    )
    .with_context(|| format!("base {base_ref:?} is not a commit (does the repo have one?)"))?;
    let stem = sanitize_name(name);
    let mut pick = None;
    for i in 1..1000 {
        let n = if i == 1 {
            stem.clone()
        } else {
            format!("{stem}-{i}")
        };
        let branch = format!("{BRANCH_PREFIX}{n}");
        if !root.join(&n).exists() && !branch_exists(&repo, &branch) {
            pick = Some((n, branch));
            break;
        }
    }
    let (n, branch) = pick.ok_or_else(|| anyhow!("no free worktree name for {stem:?}"))?;
    std::fs::create_dir_all(&root).with_context(|| format!("creating {}", root.display()))?;
    exclude_root(&repo, &root);
    let path = root.join(&n);
    let path_s = path.to_string_lossy().into_owned();
    git(
        &repo,
        &[
            "worktree", "add", "--quiet", "-b", &branch, "--", &path_s, &base_sha,
        ],
    )?;
    // Canonical path, so it matches what the pane reports as its cwd.
    let path_s = std::fs::canonicalize(&path)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or(path_s);
    Ok(Worktree {
        name: n,
        path: path_s,
        branch,
        repo: repo.to_string_lossy().into_owned(),
        base: Some(base_sha),
        pane: None,
        label: None,
    })
}

/// Undo `create` after the agent failed to start (the branch is new and has no commits).
pub fn rollback(w: &Worktree) {
    let repo = Path::new(&w.repo);
    let _ = git(repo, &["worktree", "remove", "--force", "--", &w.path]);
    let _ = git(repo, &["branch", "-D", "--", &w.branch]);
}

// ------------------------------------------------------------------ records

fn records_dir(ctx: &Ctx) -> Result<PathBuf> {
    Ok(ctx.home()?.join("worktrees"))
}

fn fnv(s: &str) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in s.bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

fn record_path(dir: &Path, w: &Worktree) -> PathBuf {
    dir.join(format!("{}-{:08x}.json", w.name, fnv(&w.repo)))
}

pub fn save_record(ctx: &Ctx, w: &Worktree) -> Result<()> {
    let dir = records_dir(ctx)?;
    std::fs::create_dir_all(&dir)?;
    let p = record_path(&dir, w);
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(w)?)?;
    std::fs::rename(&tmp, &p)?;
    Ok(())
}

fn remove_record(ctx: &Ctx, w: &Worktree) {
    if let Ok(dir) = records_dir(ctx) {
        let _ = std::fs::remove_file(record_path(&dir, w));
    }
}

pub fn records(ctx: &Ctx) -> Vec<Worktree> {
    let Ok(dir) = records_dir(ctx) else {
        return Vec::new();
    };
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut v: Vec<Worktree> = rd
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| std::fs::read(e.path()).ok())
        .filter_map(|b| serde_json::from_slice(&b).ok())
        .collect();
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v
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
    let cwd_repo = std::env::current_dir()
        .ok()
        .and_then(|d| main_repo(&d).ok())
        .map(|p| p.to_string_lossy().into_owned());
    let hits: Vec<Worktree> = recs
        .into_iter()
        .filter(|r| r.name == target || r.label.as_deref() == Some(target))
        .collect();
    let pick = match hits.len() {
        0 => bail!("no pane or worktree named {target} (see lb agent worktrees)"),
        1 => hits.into_iter().next(),
        _ => hits
            .into_iter()
            .find(|r| Some(&r.repo) == cwd_repo.as_ref()),
    };
    let w = pick.ok_or_else(|| {
        anyhow!("{target} names worktrees in several repositories: run finish from inside one")
    })?;
    Ok((w, None))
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

/// Facts about a worktree's branch.
fn facts(w: &Worktree, into: &str) -> Result<Value> {
    let wt = Path::new(&w.path);
    let repo = Path::new(&w.repo);
    let exists = wt.exists();
    let dirty: Vec<String> = if exists {
        git(wt, &["status", "--porcelain"])?
            .lines()
            .map(String::from)
            .collect()
    } else {
        Vec::new()
    };
    let ahead: u64 = git(
        repo,
        &["rev-list", "--count", &format!("{into}..{}", w.branch)],
    )
    .ok()
    .and_then(|s| s.trim().parse().ok())
    .unwrap_or(0);
    Ok(json!({
        "name": w.name,
        "path": w.path,
        "branch": w.branch,
        "repo": w.repo,
        "into": into,
        "exists": exists,
        "dirty": dirty,
        "ahead": ahead,
    }))
}

fn current_branch(repo: &Path) -> Result<String> {
    git(repo, &["symbolic-ref", "--quiet", "--short", "HEAD"]).map_err(|_| {
        anyhow!(
            "the main checkout {} has a detached HEAD: pass --into",
            repo.display()
        )
    })
}

fn have_gh() -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|d| {
        let p = d.join("gh");
        p.is_file()
    })
}

pub fn finish(ctx: &Ctx, target: &str, o: &FinishOpts) -> Result<(Value, i32)> {
    let (w, pane) = resolve(ctx, target)?;
    let repo = PathBuf::from(&w.repo);
    let wt = PathBuf::from(&w.path);
    let into = match &o.into {
        Some(b) => b.clone(),
        None => current_branch(&repo)?,
    };
    if !branch_exists(&repo, &into) {
        bail!("branch {into:?} does not exist in {}", repo.display());
    }
    let mut f = facts(&w, &into)?;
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
        && let Ok(st) = c.call("state.get", json!({}))
        && let Some(pv) = st.pointer(&format!("/panes/{p}"))
    {
        let state = pv.pointer("/status/state").and_then(Value::as_str);
        let running = pv.get("exit_code").is_none_or(Value::is_null);
        if running && state == Some("working") {
            bail!("{p} is still working; wait for it (lb agent wait {p}) or pass --force");
        }
    }

    // Every precondition before any change (the --commit below is one).
    if o.mode == Mode::Merge {
        let cur = current_branch(&repo).unwrap_or_default();
        if cur != into {
            bail!(
                "the main checkout is on {cur:?}, not {into:?}; lb never switches it: check out {into} there first"
            );
        }
        let staged = git(&repo, &["status", "--porcelain", "--untracked-files=no"])?;
        if !staged.trim().is_empty() {
            bail!(
                "the main checkout {} has uncommitted changes to tracked files; commit or stash them first",
                repo.display()
            );
        }
    }
    if o.mode == Mode::Pr && !have_gh() {
        bail!(
            "gh is not installed; push and open the PR yourself: git -C {} push -u {} {}",
            w.path,
            o.remote,
            w.branch
        );
    }
    let dirty = f["dirty"].as_array().is_some_and(|d| !d.is_empty());
    if dirty && o.mode != Mode::Discard {
        match &o.commit {
            Some(msg) => {
                git(&wt, &["add", "-A"])?;
                let msg = if msg.is_empty() {
                    format!("lb: {}", w.name)
                } else {
                    msg.clone()
                };
                git(&wt, &["commit", "--quiet", "-m", &msg])?;
                f = facts(&w, &into)?;
            }
            None => bail!(
                "{} has uncommitted changes ({} files): commit them, or pass --commit [MSG]",
                w.path,
                f["dirty"].as_array().map_or(0, Vec::len)
            ),
        }
    }
    let ahead = f["ahead"].as_u64().unwrap_or(0);

    let (action, remove_wt, delete_branch) = match o.mode {
        Mode::Report => unreachable!(),
        Mode::Merge => {
            if ahead > 0 {
                let msg = format!("Merge {} ({})", w.branch, w.name);
                if let Err(e) = git(
                    &repo,
                    &["merge", "--no-ff", "--no-edit", "-m", &msg, "--", &w.branch],
                ) {
                    let _ = git(&repo, &["merge", "--abort"]);
                    bail!("merge failed and was aborted; the worktree is kept: {e:#}");
                }
            }
            ("merged", !o.keep, !o.keep)
        }
        Mode::Pr => {
            if !have_gh() {
                bail!(
                    "gh is not installed; push and open the PR yourself: git -C {} push -u {} {}",
                    w.path,
                    o.remote,
                    w.branch
                );
            }
            if ahead == 0 {
                bail!(
                    "{} has no commits beyond {into}: nothing to open a PR for",
                    w.branch
                );
            }
            // Never --force: a rejected push is reported as is.
            git(&wt, &["push", "--quiet", "-u", "--", &o.remote, &w.branch])?;
            let out = Command::new("gh")
                .current_dir(&wt)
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
            if !o.force {
                if dirty {
                    bail!(
                        "{} has uncommitted changes; pass --force to throw them away",
                        w.path
                    );
                }
                if ahead > 0 {
                    bail!(
                        "{} has {ahead} commit(s) not merged into {into}; pass --force to delete them",
                        w.branch
                    );
                }
            }
            ("discarded", true, true)
        }
    };

    // Close the agent's pane before its directory goes away.
    if remove_wt
        && let Some(p) = &pane
        && let Ok(Some(mut c)) = ctx.connect_existing()
    {
        let _ = c.call("pane.close", json!({ "target": p }));
        f["closed"] = json!(p);
    }
    if remove_wt && wt.exists() {
        let mut args = vec!["worktree", "remove"];
        if o.force {
            args.push("--force");
        }
        args.push("--");
        args.push(&w.path);
        git(&repo, &args)?;
    } else if remove_wt {
        let _ = git(&repo, &["worktree", "prune"]);
    }
    if delete_branch && branch_exists(&repo, &w.branch) {
        // -d refuses unmerged work; only --force (checked above) uses -D.
        let flag = if o.force && o.mode == Mode::Discard {
            "-D"
        } else {
            "-d"
        };
        git(&repo, &["branch", flag, "--", &w.branch])?;
    }
    if remove_wt {
        remove_record(ctx, &w);
    }
    f["action"] = json!(action);
    f["worktree_removed"] = json!(remove_wt);
    f["branch_deleted"] = json!(delete_branch);
    Ok((f, 0))
}

pub fn human(f: &Value) -> String {
    let s = |k: &str| f.get(k).and_then(Value::as_str).unwrap_or("");
    let dirty = f["dirty"].as_array().map_or(0, Vec::len);
    let ahead = f["ahead"].as_u64().unwrap_or(0);
    match s("action") {
        "report" => format!(
            "{} {} -> {}: {ahead} commit(s) ahead, {dirty} uncommitted file(s)\n  {}\nfinish with --merge, --pr or --discard",
            s("name"),
            s("branch"),
            s("into"),
            s("path")
        ),
        "merged" => format!("merged {} into {}", s("branch"), s("into")),
        "pr" => format!("pushed {}; PR: {}", s("branch"), s("pr")),
        "discarded" => format!("discarded {} ({})", s("name"), s("branch")),
        a => a.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_safe() {
        assert_eq!(sanitize_name("worker 1"), "worker-1");
        assert_eq!(sanitize_name("../../etc"), "etc");
        assert_eq!(sanitize_name("-x"), "x");
        assert_eq!(sanitize_name("a..b"), "a-b");
        assert_eq!(sanitize_name("x.lock"), "x");
        assert_eq!(sanitize_name(""), "wt");
        assert_eq!(sanitize_name("한글"), "wt");
        assert_eq!(sanitize_name(&"a".repeat(100)).len(), 64);
    }

    #[test]
    fn root_resolution() {
        let repo = Path::new("/r");
        assert_eq!(root_dir(repo, Some("/abs")), PathBuf::from("/abs"));
        assert_eq!(root_dir(repo, Some("wt")), PathBuf::from("/r/wt"));
    }
}
