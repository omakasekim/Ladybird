//! Bringing work home: merge a worktree's branch, or only some of its files, into the branch the
//! main checkout is on.
//!
//! - The main checkout is never switched, and never touched while it has uncommitted changes to
//!   tracked files or an unfinished merge, rebase or cherry-pick ([`check_main`]).
//! - Conflicts are found first, in memory (`git merge-tree`), so refusing changes nothing.
//!   [`OnConflict::Leave`] starts the merge anyway and leaves the conflicts for the user.

use super::{
    Entry, Error, Repo, Result, Untracked, Worktree, branch_exists, branch_tip, capture, command,
    fail, git, git_read, git_read_bytes, read_command, status,
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};

/// The main checkout, as far as merging into it goes.
#[derive(Clone, Debug, Default, Serialize)]
pub struct MainState {
    pub branch: Option<String>,
    /// "merge", "rebase", "cherry-pick" or "revert" when one is unfinished.
    pub in_progress: Option<&'static str>,
    /// Uncommitted changes to tracked files.
    pub dirty: Vec<Entry>,
}

pub fn main_state(repo: &Repo) -> Result<MainState> {
    if repo.bare {
        return Ok(MainState {
            branch: repo.branch(),
            ..Default::default()
        });
    }
    Ok(MainState {
        branch: repo.branch(),
        in_progress: in_progress(&repo.path)?,
        dirty: status(&repo.path, Untracked::No)?,
    })
}

/// An operation git is in the middle of. A finished-looking one matters too: with every conflict
/// resolved to HEAD's side, `git status` is clean while `MERGE_HEAD` still exists.
fn in_progress(dir: &Path) -> Result<Option<&'static str>> {
    let gd = PathBuf::from(git_read(
        dir,
        &["rev-parse", "--path-format=absolute", "--git-dir"],
    )?);
    Ok([
        ("MERGE_HEAD", "merge"),
        ("rebase-merge", "rebase"),
        ("rebase-apply", "rebase"),
        ("CHERRY_PICK_HEAD", "cherry-pick"),
        ("REVERT_HEAD", "revert"),
    ]
    .into_iter()
    .find(|(f, _)| gd.join(f).exists())
    .map(|(_, what)| what))
}

/// Everything that must hold before anything is merged into `into`.
pub fn check_main(repo: &Repo, into: &str) -> Result<()> {
    let at = repo.path.display();
    if repo.bare {
        fail!(
            "{at} is a bare repository: there is no main checkout to merge into; merge the branch in one of its worktrees, or push it"
        );
    }
    if !branch_exists(&repo.path, into) {
        fail!("branch {into:?} does not exist in {at}");
    }
    let m = main_state(repo)?;
    match m.branch.as_deref() {
        Some(b) if b == into => {}
        Some(b) => fail!(
            "the main checkout is on {b:?}, not {into:?}; lb never switches it: check out {into} there first"
        ),
        None => fail!(
            "the main checkout {at} has a detached HEAD, not {into:?}; lb never switches it: check out {into} there first"
        ),
    }
    if let Some(op) = m.in_progress {
        fail!("the main checkout {at} is in the middle of a {op}: finish or abort it first");
    }
    if !m.dirty.is_empty() {
        fail!(
            "the main checkout {at} has uncommitted changes to tracked files; commit or stash them first"
        );
    }
    Ok(())
}

/// One conflict, as git names it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Conflict {
    pub path: String,
    /// `contents`, `modify/delete`, `rename/rename`, `binary`, ...
    pub kind: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OnConflict {
    /// Report the conflicts and change nothing.
    #[default]
    Stop,
    /// Leave the merge unfinished in the main checkout, for the user to resolve.
    Leave,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MergeOutcome {
    /// The commit the branch is at now.
    Merged(String),
    /// Everything was there already.
    Nothing,
    /// Nothing was changed.
    Conflicts(Vec<Conflict>),
    /// The main checkout has the unfinished merge with these conflicts.
    Left(Vec<Conflict>),
}

/// Merge the worktree's branch into `into` with a merge commit.
pub fn merge_branch(
    repo: &Repo,
    w: &Worktree,
    into: &str,
    message: &str,
    on: OnConflict,
) -> Result<MergeOutcome> {
    check_main(repo, into)?;
    let dir = repo.path.as_path();
    let Some(tip) = branch_tip(dir, &w.branch) else {
        fail!("branch {} does not exist in {}", w.branch, dir.display());
    };
    if super::is_ancestor(dir, &tip, "HEAD") {
        return Ok(MergeOutcome::Nothing);
    }
    let found = trial(dir, &tip, None)?;
    if let Some(t) = &found
        && !t.conflicts.is_empty()
        && on == OnConflict::Stop
    {
        return Ok(MergeOutcome::Conflicts(t.conflicts.clone()));
    }
    let r = git(
        dir,
        &["merge", "--no-ff", "--no-edit", "-m", message, "--", &tip],
    );
    settle(dir, r, "MERGE_HEAD", "merge", found, on)
}

/// Bring only `paths` of the worktree's branch into `into`, as one commit. Each path is a changed
/// file or a directory with changed files, and is merged three-way: what `into` changed in the
/// same file since they parted stays, or conflicts.
pub fn merge_files(
    repo: &Repo,
    w: &Worktree,
    into: &str,
    paths: &[String],
    message: &str,
    on: OnConflict,
) -> Result<MergeOutcome> {
    check_main(repo, into)?;
    let dir = repo.path.as_path();
    let Some(tip) = branch_tip(dir, &w.branch) else {
        fail!("branch {} does not exist in {}", w.branch, dir.display());
    };
    let base = git_read(dir, &["merge-base", "HEAD", &tip])
        .map_err(|_| Error(format!("{} and {into} have no common commit", w.branch)))?;
    let wanted = select(dir, &base, &tip, paths, &w.branch)?;
    let part = partial_commit(dir, &base, &tip, &wanted, message)?;
    let found = trial(dir, &part, Some(&base))?;
    if let Some(t) = &found {
        if !t.conflicts.is_empty() && on == OnConflict::Stop {
            return Ok(MergeOutcome::Conflicts(t.conflicts.clone()));
        }
        if t.conflicts.is_empty() && t.tree == git_read(dir, &["rev-parse", "HEAD^{tree}"])? {
            return Ok(MergeOutcome::Nothing);
        }
    }
    let r = git(dir, &["cherry-pick", &part]);
    settle(dir, r, "CHERRY_PICK_HEAD", "cherry-pick", found, on)
}

/// A [`merge_files`] that stopped at conflicts and was left to the user.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftPick {
    /// The commit being picked.
    pub commit: String,
    /// The branch it goes to, and the commit that was at before.
    pub into: String,
    pub before: String,
}

/// What became of a [`LeftPick`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LeftOutcome {
    /// Still being resolved.
    Open,
    /// Finished as `commit`, which has these `files` of the pick. What the user left out, or
    /// resolved to what was there before, is not among them.
    Merged { commit: String, files: Vec<String> },
    /// Undone, or skipped.
    Dropped,
}

/// The pick that waits in the main checkout.
pub fn left_pick(repo: &Repo, into: &str) -> Result<Option<LeftPick>> {
    let dir = repo.path.as_path();
    let Some(commit) = picking(dir)? else {
        return Ok(None);
    };
    Ok(Some(LeftPick {
        commit,
        into: into.to_string(),
        before: git_read(dir, &["rev-parse", "HEAD"])?,
    }))
}

fn picking(dir: &Path) -> Result<Option<String>> {
    let f = git_read(
        dir,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "CHERRY_PICK_HEAD",
        ],
    )?;
    Ok(std::fs::read_to_string(f)
        .ok()
        .map(|c| c.trim().to_string()))
}

/// Look whether the user finished `left`, and what the commit really contains. Git gives the
/// commit that ends a cherry-pick (`--continue`, or `git commit`) the author and author date of
/// the picked one; those survive a changed message, `--amend` and a rebase too.
pub fn left_outcome(dir: &Path, left: &LeftPick) -> Result<LeftOutcome> {
    if picking(dir)?.as_deref() == Some(&left.commit) {
        return Ok(LeftOutcome::Open);
    }
    // From here on an error means that a commit or the branch is gone, not the repository.
    const AUTHOR: &str = "--format=%an%x00%ae%x00%at";
    let Ok(author) = git_read(dir, &["show", "-s", AUTHOR, &left.commit, "--"]) else {
        return Ok(LeftOutcome::Dropped);
    };
    let into = format!("refs/heads/{}", left.into);
    let Ok(log) = git_read(
        dir,
        &[
            "log",
            "--format=%H%x00%an%x00%ae%x00%at",
            &into,
            &format!("^{}", left.before),
            "--",
        ],
    ) else {
        return Ok(LeftOutcome::Dropped);
    };
    let parent = format!("{}^", left.commit);
    let picked = super::changes_between(dir, &parent, &left.commit)?.files;
    for l in log.lines() {
        let Some((commit, who)) = l.split_once('\0') else {
            continue;
        };
        if who != author {
            continue;
        }
        let has = touched(dir, commit)?;
        // A renamed file was taken when the old name went and the new one came.
        let files: Vec<String> = picked
            .iter()
            .map(|c| c.from.iter().chain([&c.path]))
            .filter(|names| names.clone().all(|f| has.contains(f)))
            .flatten()
            .cloned()
            .collect();
        if !files.is_empty() {
            return Ok(LeftOutcome::Merged {
                commit: commit.to_string(),
                files,
            });
        }
    }
    Ok(LeftOutcome::Dropped)
}

/// The names a commit adds, changes or deletes, a rename as both.
fn touched(dir: &Path, commit: &str) -> Result<Vec<String>> {
    let mut args = vec!["diff-tree", "-r", "-z", "--name-only", "--no-renames"];
    args.extend(["--no-commit-id", commit, "--"]);
    Ok(git_read(dir, &args)?
        .split('\0')
        .filter(|f| !f.is_empty())
        .map(String::from)
        .collect())
}

/// Whether `files`, as given to [`merge_files`], are all that `tip` changed since it parted from
/// `into`.
pub fn are_all_files(dir: &Path, into: &str, tip: &str, files: &[String]) -> Result<bool> {
    let base = git_read(dir, &["merge-base", into, tip])?;
    let changed = super::changes_between(dir, &base, tip)?.files;
    let taken = select(dir, &base, tip, files, tip)?;
    Ok(changed
        .iter()
        .all(|c| c.from.iter().chain([&c.path]).all(|f| taken.contains(f))))
}

/// After `git merge` / `git cherry-pick` ran: its outcome, with a stopped operation undone unless
/// the user wants it left. `check_main` ran before, so an unfinished one is ours.
pub(super) fn settle(
    dir: &Path,
    r: Result<String>,
    marker: &str,
    op: &str,
    found: Option<Trial>,
    on: OnConflict,
) -> Result<MergeOutcome> {
    let Err(e) = r else {
        return Ok(MergeOutcome::Merged(git_read(dir, &["rev-parse", "HEAD"])?));
    };
    let unmerged = unmerged(dir)?;
    let gd = PathBuf::from(git_read(
        dir,
        &["rev-parse", "--path-format=absolute", "--git-dir"],
    )?);
    let started = gd.join(marker).exists();
    if !unmerged.is_empty() && on == OnConflict::Leave {
        // Prefer the kinds merge-tree named.
        let named = found.map(|t| t.conflicts).filter(|c| !c.is_empty());
        return Ok(MergeOutcome::Left(named.unwrap_or(unmerged)));
    }
    // A pick of what is there already stops too, with nothing staged. `trial` notices that before,
    // but not with a git older than 2.40.
    let empty = op == "cherry-pick"
        && started
        && unmerged.is_empty()
        && git_read(dir, &["diff", "--cached", "--quiet", "HEAD", "--"]).is_ok();
    if started || !unmerged.is_empty() {
        git(dir, &[op, "--abort"]).map_err(|a| {
            Error(format!(
                "the {op} failed ({e}) and could not be aborted: {a}"
            ))
        })?;
    }
    if !unmerged.is_empty() {
        return Ok(MergeOutcome::Conflicts(unmerged));
    }
    if empty {
        return Ok(MergeOutcome::Nothing);
    }
    // Not a conflict: untracked files in the way, a failing hook, no user name, signing.
    fail!("the {op} failed and changed nothing: {e}")
}

fn unmerged(dir: &Path) -> Result<Vec<Conflict>> {
    Ok(status(dir, Untracked::No)?
        .into_iter()
        .filter_map(|e| {
            let kind = match e.code.as_str() {
                "UU" | "AA" => "contents",
                "DU" | "UD" => "modify/delete",
                "AU" | "UA" | "DD" => "rename",
                _ => return None,
            };
            Some(Conflict {
                path: e.path,
                kind: kind.into(),
            })
        })
        .collect())
}

pub(super) struct Trial {
    tree: String,
    conflicts: Vec<Conflict>,
}

/// Merge `theirs` into HEAD in memory. `None` when this git cannot (before 2.38, or 2.40 with a
/// base): the caller then finds out by merging.
fn trial(dir: &Path, theirs: &str, base: Option<&str>) -> Result<Option<Trial>> {
    let mut c = read_command(dir);
    c.args([
        "merge-tree",
        "--write-tree",
        "--name-only",
        "--messages",
        "-z",
    ]);
    if let Some(b) = base {
        c.arg(format!("--merge-base={b}"));
    }
    let out = crate::child::output(c.args(["HEAD", theirs]))
        .map_err(|e| Error(format!("running git: {e}")))?;
    match out.status.code() {
        Some(0 | 1) => Ok(parse_trial(&out.stdout)),
        _ => Ok(None),
    }
}

/// `git merge-tree --write-tree --name-only -z`: `TREE\0 (PATH\0)* \0 (N\0 PATH{N} TYPE\0 TEXT\0)*`.
fn parse_trial(b: &[u8]) -> Option<Trial> {
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    let mut it = b.split(|&c| c == 0);
    let tree = text(it.next()?);
    if tree.len() < 40 || !tree.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let mut paths: Vec<String> = Vec::new();
    for p in it.by_ref() {
        if p.is_empty() {
            break;
        }
        paths.push(text(p));
    }
    let mut conflicts: Vec<Conflict> = Vec::new();
    while let Some(n) = it
        .next()
        .and_then(|n| std::str::from_utf8(n).ok()?.parse::<usize>().ok())
    {
        let names: Vec<String> = it.by_ref().take(n).map(text).collect();
        let kind = it.next().map(text).unwrap_or_default();
        let _message = it.next();
        let Some(kind) = kind
            .strip_prefix("CONFLICT (")
            .and_then(|k| k.strip_suffix(')'))
        else {
            continue;
        };
        if let Some(path) = names.into_iter().next()
            && !conflicts.iter().any(|c| c.path == path)
        {
            conflicts.push(Conflict {
                path,
                kind: kind.to_string(),
            });
        }
    }
    // A conflicted path without a message of its own.
    for path in paths {
        if !conflicts.iter().any(|c| c.path == path) {
            conflicts.push(Conflict {
                path,
                kind: "contents".into(),
            });
        }
    }
    Some(Trial { tree, conflicts })
}

/// The changed files of `base..tip` that `paths` name. A rename brings both of its names.
fn select(
    dir: &Path,
    base: &str,
    tip: &str,
    paths: &[String],
    branch: &str,
) -> Result<Vec<String>> {
    if paths.is_empty() {
        fail!("no files named");
    }
    let changed = super::changes_between(dir, base, tip)?.files;
    let mut out: Vec<String> = Vec::new();
    for p in paths {
        let p = p.strip_prefix("./").unwrap_or(p).trim_end_matches('/');
        let under = |f: &str| {
            f == p
                || f.strip_prefix(p)
                    .is_some_and(|r| r.starts_with('/') && !p.is_empty())
        };
        let mut hit = false;
        for c in &changed {
            if !(under(&c.path) || c.from.as_deref().is_some_and(under)) {
                continue;
            }
            hit = true;
            for f in c.from.iter().chain([&c.path]) {
                if !out.contains(f) {
                    out.push(f.clone());
                }
            }
        }
        if !hit {
            fail!("{branch} did not change {p:?} (see lb fleet compare or lb review)");
        }
    }
    Ok(out)
}

/// A commit on top of `base` with only `files` as they are in `tip`.
fn partial_commit(
    dir: &Path,
    base: &str,
    tip: &str,
    files: &[String],
    message: &str,
) -> Result<String> {
    let gd = PathBuf::from(git_read(
        dir,
        &["rev-parse", "--path-format=absolute", "--git-dir"],
    )?);
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let index = gd.join(format!(
        "lb-pick-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let with_index = || {
        let mut c = command(dir);
        c.env("GIT_INDEX_FILE", &index);
        c
    };
    let r = (|| {
        capture(with_index(), &["read-tree", base])?;
        let mut info: Vec<u8> = Vec::new();
        for f in files {
            // Every entry is dropped first, so a file can replace a directory and the reverse.
            info.extend_from_slice(format!("0 {}\t", "0".repeat(base.len())).as_bytes());
            info.extend_from_slice(f.as_bytes());
            info.push(0);
        }
        // `MODE TYPE OID\tPATH`, which `--index-info` reads as it is.
        let all = git_read_bytes(dir, &["ls-tree", "-r", "-z", "--full-tree", tip])?;
        let wanted: HashSet<&[u8]> = files.iter().map(|f| f.as_bytes()).collect();
        // Names come from git as text. One that is not UTF-8 was changed on the way, and taking
        // it would silently take nothing.
        for f in files.iter().filter(|f| f.contains('\u{fffd}')) {
            let there = |tree: &[u8]| {
                tree.split(|&c| c == 0)
                    .any(|l| l.splitn(2, |&c| c == b'\t').nth(1) == Some(f.as_bytes()))
            };
            if !there(&all)
                && !there(&git_read_bytes(
                    dir,
                    &["ls-tree", "-r", "-z", "--full-tree", base],
                )?)
            {
                fail!("{f:?} has a name that is not UTF-8: take it with git, or merge everything");
            }
        }
        for l in all.split(|&c| c == 0) {
            if l.splitn(2, |&c| c == b'\t')
                .nth(1)
                .is_some_and(|p| wanted.contains(p))
            {
                info.extend_from_slice(l);
                info.push(0);
            }
        }
        let mut c = with_index();
        c.args(["update-index", "--replace", "-z", "--index-info"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let mut child =
            crate::child::spawn(&mut c).map_err(|e| Error(format!("running git: {e}")))?;
        let wrote = child
            .stdin
            .take()
            .map(|mut i| i.write_all(&info))
            .unwrap_or(Ok(()));
        let out = child
            .wait_with_output()
            .map_err(|e| Error(format!("running git: {e}")))?;
        if !out.status.success() || wrote.is_err() {
            fail!(
                "git update-index: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        let tree = String::from_utf8_lossy(&capture(with_index(), &["write-tree"])?)
            .trim()
            .to_string();
        // Dated a second back: no commit made from now on has the same author date, so
        // `left_outcome` cannot take another one for this.
        let me = git(dir, &["var", "GIT_AUTHOR_IDENT"])?;
        let mut c = command(dir);
        if let [zone, time] = me.rsplitn(3, ' ').take(2).collect::<Vec<_>>()[..]
            && let Ok(time) = time.parse::<u64>()
        {
            c.env(
                "GIT_AUTHOR_DATE",
                format!("@{} {zone}", time.saturating_sub(1)),
            );
        }
        let args = ["commit-tree", &tree, "-p", base, "-m", message];
        let id = capture(c, &args)?;
        Ok(String::from_utf8_lossy(&id).trim().to_string())
    })();
    let _ = std::fs::remove_file(&index);
    let _ = std::fs::remove_file(index.with_file_name(format!(
        "{}.lock",
        index.file_name().unwrap_or_default().to_string_lossy()
    )));
    r
}
