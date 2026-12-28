//! Git worktrees for agents: the plumbing shared by `lb` (agent spawn / finish, plans, review)
//! and `ladybirdd` (fleets). Only the `git` CLI is used.
//!
//! Every agent gets `<repo>/.ladybird/worktrees/<NAME>` on a new branch `lb/<NAME>`, and a record
//! in `$LADYBIRD_HOME/worktrees/`, so its work is found again after the pane is closed.
//!
//! Safety rules, enforced here and tested here and in lb-cli's tests/worktrees.rs:
//! - git always works on the directory it is given: variables that point it elsewhere (`GIT_DIR`
//!   in a hook, `GIT_INDEX_FILE`) are dropped;
//! - a recorded directory is only used while it still is a worktree of the recorded repository
//!   ([`verify`]): with its `.git` file gone, git would silently work on the main checkout;
//! - a name is claimed atomically (directory and branch), so parallel spawns never share one, and
//!   a failed start removes only what it made itself;
//! - commits and uncommitted files are counted before anything is removed, and a count that fails
//!   is an error, never "nothing there".

mod changes;
mod merge;
pub mod patch;
#[cfg(test)]
mod tests;

pub use changes::{Change, Changes, Commit, changes, changes_between, commits};
pub use merge::{
    Conflict, LeftOutcome, LeftPick, MainState, MergeOutcome, OnConflict, are_all_files,
    check_main, left_outcome, left_pick, main_state, merge_branch, merge_files,
};

use crate::program;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const BRANCH_PREFIX: &str = "lb/";
pub const DEFAULT_ROOT: &str = ".ladybird/worktrees";
pub const ROOT_ENV: &str = "LADYBIRD_WORKTREE_ROOT";
/// Longest worktree name [`sanitize_name`] returns.
pub const MAX_NAME: usize = 64;

/// A one-line message for the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error(pub String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Error {}
impl From<String> for Error {
    fn from(s: String) -> Error {
        Error(s)
    }
}
impl From<&str> for Error {
    fn from(s: &str) -> Error {
        Error(s.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// `return Err(Error(format!(...)))`.
macro_rules! fail {
    ($($t:tt)*) => { return Err($crate::worktree::Error(format!($($t)*))) };
}
pub(crate) use fail;

/// What `lineage.worktree` and the record file hold (same shape as lb_proto `WorktreeRef`).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Worktree {
    pub name: String,
    pub path: String,
    pub branch: String,
    /// The main checkout (or the bare repository) the worktree belongs to.
    pub repo: String,
    /// Commit the branch started from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// Pane started in it (record file only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The fleet it is an attempt of (record file only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fleet: Option<String>,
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
    fn dir(&self) -> &Path {
        Path::new(&self.path)
    }
    fn repo_dir(&self) -> &Path {
        Path::new(&self.repo)
    }
    /// The full ref of its branch.
    pub fn branch_ref(&self) -> String {
        format!("refs/heads/{}", self.branch)
    }
}

// ------------------------------------------------------------------ git

/// Variables that would make git work on something other than the directory it is given.
const REDIRECTS: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_QUARANTINE_PATH",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
    "GIT_SHALLOW_FILE",
    "GIT_GRAFT_FILE",
];

/// Drop the variables that would send git, or a program that runs it, somewhere else.
pub fn clean_env(c: &mut Command) {
    for k in REDIRECTS {
        c.env_remove(k);
    }
}

/// `git -C dir`, with the user's config and hooks, never asking anything.
pub fn command(dir: &Path) -> Command {
    let mut c = program::command("git");
    c.arg("-C")
        .arg(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EDITOR", "true")
        .env("GIT_MERGE_AUTOEDIT", "no")
        .stdin(Stdio::null());
    clean_env(&mut c);
    c
}

/// `git -C dir` for reading only. Command-line config wins over the repository's: no fsmonitor,
/// hooks, pager or external diff, unquoted UTF-8 paths, and no optional locks (an agent may be
/// using the index). What git starts itself is not looked for in the repository either.
pub fn read_command(dir: &Path) -> Command {
    let mut c = command(dir);
    c.args([
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "core.pager=cat",
        "-c",
        "diff.external=",
        "-c",
        "core.quotePath=false",
        "--no-optional-locks",
    ])
    .env("GIT_OPTIONAL_LOCKS", "0")
    .env("GIT_PAGER", "cat")
    .env("PATH", program::path());
    for k in [
        "GIT_EXTERNAL_DIFF",
        "GIT_CONFIG_PARAMETERS",
        "GIT_CONFIG_COUNT",
    ] {
        c.env_remove(k);
    }
    c
}

/// Run a prepared git command: stdout on success, else `git ARGS: STDERR`.
pub(crate) fn capture<S: AsRef<OsStr>>(mut c: Command, args: &[S]) -> Result<Vec<u8>> {
    c.args(args).stdout(Stdio::piped()).stderr(Stdio::piped());
    let out = crate::child::output(&mut c)
        .map_err(|e| Error(format!("running git (is git installed?): {e}")))?;
    if out.status.success() {
        return Ok(out.stdout);
    }
    let shown: Vec<_> = args
        .iter()
        .map(|a| a.as_ref().to_string_lossy().into_owned())
        .collect();
    let err = one_line(&String::from_utf8_lossy(&out.stderr));
    if err.is_empty() {
        fail!("git {}: {}", shown.join(" "), out.status);
    }
    fail!("git {}: {err}", shown.join(" "));
}

/// What git printed, as part of a sentence. Git does not always name a full disk.
fn one_line(err: &str) -> String {
    let lines: Vec<&str> = err.lines().map(str::trim).collect();
    let mut s = lines.join("; ");
    if s.contains("unable to write") && !s.contains("No space left") {
        s.push_str(" (is the disk full?)");
    }
    s
}

/// Output as text without its final newline (a path may end in spaces).
fn text(b: Vec<u8>) -> String {
    let mut s = String::from_utf8_lossy(&b).into_owned();
    if s.ends_with('\n') {
        s.pop();
    }
    s
}

/// Run git in `dir`; stdout on success, stderr in the error.
pub fn git<S: AsRef<OsStr>>(dir: &Path, args: &[S]) -> Result<String> {
    capture(command(dir), args).map(text)
}

/// Like [`git`], with [`read_command`].
pub fn git_read<S: AsRef<OsStr>>(dir: &Path, args: &[S]) -> Result<String> {
    capture(read_command(dir), args).map(text)
}

pub(crate) fn git_read_bytes<S: AsRef<OsStr>>(dir: &Path, args: &[S]) -> Result<Vec<u8>> {
    capture(read_command(dir), args)
}

fn git_ok(dir: &Path, args: &[&str]) -> bool {
    let mut c = read_command(dir);
    c.args(args).stdout(Stdio::null()).stderr(Stdio::null());
    crate::child::status(&mut c).is_ok_and(|s| s.success())
}

/// A count printed by git; anything else is an error (never read a failure as zero).
fn count(dir: &Path, args: &[&str]) -> Result<u64> {
    let s = git_read(dir, args)?;
    s.trim()
        .parse()
        .map_err(|_| Error(format!("git {}: unexpected output {s:?}", args.join(" "))))
}

/// Repo-local config that can make a read-only git command run a program: fsmonitor hooks,
/// clean/smudge filter drivers (`git status` and `git diff` filter files whose stat data
/// changed), textconv / external diff, hooksPath, and includes (which could pull in any of
/// these).
pub fn config_is_risky(root: &Path) -> bool {
    const RISKY: &[&str] = &[
        "fsmonitor",
        "[filter",
        "[include",
        "textconv",
        "external",
        "hookspath",
        "process",
        "sshcommand",
        "askpass",
        "pager",
        "editor",
    ];
    let dot_git = root.join(".git");
    let mut dirs = vec![dot_git.clone()];
    if dot_git.is_file() {
        let Ok(text) = std::fs::read_to_string(&dot_git) else {
            return true;
        };
        let Some(gd) = text.lines().find_map(|l| l.strip_prefix("gitdir:")) else {
            return true;
        };
        let gd = root.join(gd.trim());
        if let Ok(common) = std::fs::read_to_string(gd.join("commondir")) {
            dirs.push(gd.join(common.trim()));
        }
        dirs[0] = gd;
    } else if !dot_git.exists() && root.join("HEAD").is_file() {
        // A bare repository is its own git directory.
        dirs[0] = root.to_path_buf();
    }
    for d in dirs {
        for name in ["config", "config.worktree"] {
            match std::fs::read(d.join(name)) {
                Ok(bytes) => {
                    let text = String::from_utf8_lossy(&bytes).to_ascii_lowercase();
                    if RISKY.iter().any(|k| text.contains(k)) {
                        return true;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return true,
            }
        }
    }
    false
}

// ------------------------------------------------------------------ repository

/// The repository a directory belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repo {
    /// The main checkout; for a bare repository its directory.
    pub path: PathBuf,
    /// The git directory shared by all worktrees.
    pub common: PathBuf,
    /// No main checkout: nothing can be merged into one.
    pub bare: bool,
}

impl Repo {
    /// The repository containing `dir`, which may be the main checkout, a linked worktree, a
    /// submodule, a bare repository or a directory inside any of them.
    pub fn of(dir: &Path) -> Result<Repo> {
        let common = git_read(
            dir,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )
        .map_err(|e| {
            Error(format!(
                "{} is not inside a git repository: {e}",
                dir.display()
            ))
        })?;
        if common.contains('\u{fffd}') {
            fail!(
                "the path of the repository at {} is not UTF-8",
                dir.display()
            );
        }
        let common = PathBuf::from(common);
        // Asked from the git directory, git answers with `core.worktree`: a submodule's checkout.
        if let Ok(top) = git_read(&common, &["rev-parse", "--show-toplevel"])
            && !top.is_empty()
        {
            return Ok(Repo {
                path: PathBuf::from(top),
                common,
                bare: false,
            });
        }
        let bare = git_read(&common, &["rev-parse", "--is-bare-repository"])? == "true";
        let dot_git = common.file_name().is_some_and(|n| n == ".git");
        if dot_git && let Some(parent) = common.parent() {
            return Ok(Repo {
                path: parent.to_path_buf(),
                common,
                bare,
            });
        }
        if bare {
            return Ok(Repo {
                path: common.clone(),
                common,
                bare,
            });
        }
        // `git init --separate-git-dir`: only the main checkout itself knows where it is.
        let own = git_read(dir, &["rev-parse", "--path-format=absolute", "--git-dir"])?;
        if Path::new(&own) != common {
            fail!(
                "cannot tell where the main checkout of {} is (separate git directory): run this from the main checkout",
                common.display()
            );
        }
        let top = git_read(dir, &["rev-parse", "--show-toplevel"])?;
        Ok(Repo {
            path: PathBuf::from(top),
            common,
            bare: false,
        })
    }

    /// The branch HEAD is on; `None` when detached.
    pub fn branch(&self) -> Option<String> {
        head_branch(&self.path)
    }

    /// The commit `base` names. `HEAD` (the default) is the main checkout's; anything else is
    /// looked up from `dir`.
    pub fn commit(&self, dir: &Path, base: Option<&str>) -> Result<String> {
        let (at, name) = match base {
            None => (self.path.as_path(), "HEAD"),
            Some(b) => (dir, b),
        };
        git_read(
            at,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                "--end-of-options",
                &format!("{name}^{{commit}}"),
            ],
        )
        .map_err(|_| match base {
            None => Error(format!("{} has no commits yet", self.path.display())),
            Some(b) => Error(format!(
                "base {b:?} is not a commit in {}",
                self.path.display()
            )),
        })
    }

    /// The directory new worktrees go to: `root`, else `$LADYBIRD_WORKTREE_ROOT`, else the
    /// default. A relative one resolves against the repository.
    pub fn root(&self, root: Option<&str>) -> Result<PathBuf> {
        let p = root_setting(root);
        if p.is_absolute() {
            return Ok(p);
        }
        let abs = self.path.join(p);
        check_root(&self.path, &abs)?;
        Ok(abs)
    }

    /// Paths of the submodules the commit has. A new worktree gets them as empty directories.
    pub fn submodules(&self, commit: &str) -> Vec<String> {
        // Without the file there are none git could populate, and `ls-tree -r` is not free.
        if !git_ok(
            &self.path,
            &["cat-file", "-e", &format!("{commit}:.gitmodules")],
        ) {
            return Vec::new();
        }
        let Ok(b) = git_read_bytes(&self.path, &["ls-tree", "-r", "-z", "--full-tree", commit])
        else {
            return Vec::new();
        };
        b.split(|&c| c == 0)
            .filter(|l| l.starts_with(b"160000 "))
            .filter_map(|l| l.splitn(2, |&c| c == b'\t').nth(1))
            .map(|p| String::from_utf8_lossy(p).into_owned())
            .collect()
    }
}

/// The main checkout of the repository containing `dir` (also when `dir` is a linked worktree).
pub fn main_repo(dir: &Path) -> Result<PathBuf> {
    Repo::of(dir).map(|r| r.path)
}

/// The branch `dir` has checked out; `None` when HEAD is detached.
pub fn head_branch(dir: &Path) -> Option<String> {
    git_read(dir, &["symbolic-ref", "--quiet", "--short", "HEAD"])
        .ok()
        .filter(|b| !b.is_empty())
}

pub fn branch_exists(repo: &Path, branch: &str) -> bool {
    branch_tip(repo, branch).is_some()
}

/// The commit a local branch points to.
pub fn branch_tip(repo: &Path, branch: &str) -> Option<String> {
    git_read(
        repo,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}^{{commit}}"),
        ],
    )
    .ok()
    .filter(|s| !s.is_empty())
}

/// Whether every commit of `commit` is in `into` (a full ref or a commit).
pub fn is_ancestor(repo: &Path, commit: &str, into: &str) -> bool {
    git_ok(repo, &["merge-base", "--is-ancestor", commit, into])
}

// ------------------------------------------------------------------ names and roots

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
        .take(MAX_NAME)
        .collect();
    while s.starts_with(['.', '-']) {
        s.remove(0);
    }
    // `..` and a `.lock` ending are not allowed in a ref name; removing one can expose the other.
    while s.contains("..") {
        s = s.replace("..", "-");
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
            fail!(
                "worktree root {} goes through the symlink {} inside the repository; \
                 pass an absolute --worktree-root if that is intended",
                root.display(),
                cur.display()
            );
        }
    }
    Ok(())
}

/// The `.git/info/exclude` line that keeps `root` out of the main checkout's `git status`:
/// `/.ladybird/` for the default, else exactly the root, never a directory above it (which may
/// hold the user's own files).
fn exclude_line(repo: &Path, root: &Path) -> Option<String> {
    let rel = root.strip_prefix(repo).ok()?;
    let first = rel.components().next()?;
    if first.as_os_str() == ".ladybird" {
        return Some("/.ladybird/".into());
    }
    let mut line = String::from("/");
    for c in rel.to_str()?.trim_end_matches('/').chars() {
        if matches!(c, '*' | '?' | '[' | '\\') {
            line.push('\\');
        }
        line.push(c);
    }
    line.push('/');
    Some(line)
}

/// Add the root to `.git/info/exclude`, which is never committed. Only ever appends.
fn exclude_root(repo: &Repo, root: &Path) {
    use std::io::Write as _;
    if repo.bare {
        return;
    }
    let Some(line) = exclude_line(&repo.path, root) else {
        return;
    };
    let info = repo.common.join("info");
    let file = info.join("exclude");
    let cur = match std::fs::read(&file) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        // Unreadable: leave the user's file alone.
        Err(_) => return,
    };
    if cur
        .split(|&c| c == b'\n')
        .any(|l| l.trim_ascii() == line.as_bytes())
    {
        return;
    }
    let _ = std::fs::create_dir_all(&info);
    let mut add = String::new();
    if !cur.is_empty() && !cur.ends_with(b"\n") {
        add.push('\n');
    }
    add.push_str(&line);
    add.push('\n');
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&file)
    {
        let _ = f.write_all(add.as_bytes());
    }
}

/// Held while git adds, lists or removes worktrees: `git worktree add` fails when it meets the
/// half-made entry of another one ("failed to read .git/worktrees/x/commondir"). An advisory lock
/// on the shared git directory, so it covers every lb and ladybirdd process and leaves no file
/// behind. Where a directory cannot be locked (Windows, some network disks) git is on its own.
///
/// The git commands run under it ([`RepoLock::git`]) hold it too: when lb is killed, they go on
/// for a moment, and whoever comes next waits for them.
struct RepoLock(Option<std::fs::File>);

/// How long to wait for the lock. A git that hangs (in a hook, on a network disk) is not waited
/// for for ever.
const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(600);

impl RepoLock {
    fn new(common: &Path) -> RepoLock {
        let Ok(f) = std::fs::File::open(common) else {
            return RepoLock(None);
        };
        let started = std::time::Instant::now();
        loop {
            match f.try_lock() {
                Ok(()) => return RepoLock(Some(f)),
                Err(std::fs::TryLockError::WouldBlock) if started.elapsed() < LOCK_WAIT => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(_) => return RepoLock(None),
            }
        }
    }
    fn of(repo: &Path) -> Result<RepoLock> {
        Ok(RepoLock::new(&Repo::of(repo)?.common))
    }
    /// [`command`] with the lock as its input, which git does not read and does not hand on to
    /// hooks.
    fn command(&self, dir: &Path) -> Command {
        let mut c = command(dir);
        if let Some(f) = self.0.as_ref().and_then(|f| f.try_clone().ok()) {
            c.stdin(f);
        }
        c
    }
    fn git<S: AsRef<OsStr>>(&self, dir: &Path, args: &[S]) -> Result<String> {
        capture(self.command(dir), args).map(text)
    }
}

// ------------------------------------------------------------------ create

/// Why [`add`] made nothing.
#[derive(Debug, PartialEq, Eq)]
pub enum AddError {
    /// The directory or the branch exists (or another spawn took the name just now).
    Taken,
    Failed(Error),
}

/// What [`add`] would make: the directory `root/name` (canonical, so it matches what a pane
/// reports as its cwd) and the branch `lb/<name>`. Creates only `root`. A caller that must
/// survive being killed saves this first; [`resume_add`] then finds out how far it got.
pub fn planned(repo: &Repo, root: &Path, name: &str, base: &str) -> Result<Worktree> {
    if name != sanitize_name(name) {
        fail!("bad worktree name {name:?}");
    }
    std::fs::create_dir_all(root)
        .and_then(|()| std::fs::canonicalize(root))
        .map_err(|e| Error(format!("creating {}: {e}", root.display())))
        .and_then(|r| {
            exclude_root(repo, root);
            let path = r.join(name);
            Ok(Worktree {
                name: name.to_string(),
                path: path
                    .to_str()
                    .ok_or_else(|| Error(format!("{} is not UTF-8", path.display())))?
                    .to_string(),
                branch: format!("{BRANCH_PREFIX}{name}"),
                repo: repo.path.to_string_lossy().into_owned(),
                base: Some(base.to_string()),
                ..Default::default()
            })
        })
}

/// Create a [`planned`] worktree on its new branch at its base (a commit id). The directory and
/// the branch are both claimed atomically first, so of several callers exactly one gets a name,
/// and a failure (hook, full disk) removes only what this call made.
pub fn add(repo: &Repo, w: &Worktree) -> std::result::Result<(), AddError> {
    let failed = |s: String| AddError::Failed(Error(s));
    let (path, branch) = (w.dir(), w.branch.as_str());
    let Some(base) = w.base.as_deref() else {
        return Err(failed(format!("{} has no base commit", w.name)));
    };
    let lock = RepoLock::new(&repo.common);
    match std::fs::create_dir(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Err(AddError::Taken),
        Err(e) => return Err(failed(format!("creating {}: {e}", path.display()))),
    }
    // Refs are files on most repositories: on a case-insensitive disk `lb/Fix` and `lb/fix` are
    // one loose ref, but two packed ones.
    if branch_taken(&repo.path, branch) {
        let _ = std::fs::remove_dir(path);
        return Err(AddError::Taken);
    }
    let full = w.branch_ref();
    // An empty old value means "must not exist yet".
    if let Err(e) = lock.git(
        &repo.path,
        &["update-ref", "-m", "lb: worktree", &full, base, ""],
    ) {
        let _ = std::fs::remove_dir(path);
        if branch_exists(&repo.path, branch) {
            return Err(AddError::Taken);
        }
        let ns = BRANCH_PREFIX.trim_end_matches('/');
        if branch_exists(&repo.path, ns) {
            return Err(failed(format!(
                "{} has a branch named {ns:?}, so git cannot create {branch}: rename that branch first",
                repo.path.display()
            )));
        }
        return Err(AddError::Failed(e));
    }
    let r = lock.git(
        &repo.path,
        &[
            OsStr::new("worktree"),
            OsStr::new("add"),
            OsStr::new("--quiet"),
            OsStr::new("--"),
            path.as_os_str(),
            OsStr::new(branch),
        ],
    );
    match r {
        Ok(_) => Ok(()),
        Err(e) => {
            // Nothing ran in it yet, and this call created both the directory and the branch.
            let _ = lock.git(
                &repo.path,
                &[
                    OsStr::new("worktree"),
                    OsStr::new("remove"),
                    OsStr::new("--force"),
                    OsStr::new("--"),
                    path.as_os_str(),
                ],
            );
            let _ = std::fs::remove_dir_all(path);
            let _ = lock.git(&repo.path, &["update-ref", "-d", &full, base]);
            Err(AddError::Failed(e))
        }
    }
}

/// How long an unfinished `git worktree add` may still be running after its parent was killed.
const GIT_GRACE: std::time::Duration =
    std::time::Duration::from_secs(if cfg!(test) { 1 } else { 10 });

/// The worktree [`add`] was making when its process was killed. `git worktree add` may still be
/// running then, so an unfinished one gets a few seconds. `Ok(true)`: it is complete and nothing
/// but git has written to it. `Ok(false)`: nothing is left of it, the name can be added again.
/// Anything else in it is somebody's work, and an error.
pub fn resume_add(w: &Worktree) -> Result<bool> {
    let base = w.base.as_deref().unwrap_or_default();
    // From here on nothing of the killed `add` is running any more.
    let lock = RepoLock::of(w.repo_dir())?;
    // Unless the lock does not work here, or the `add` was one of an lb before 0.9.
    let started = std::time::Instant::now();
    let unfinished = loop {
        // git keeps the entry locked with this reason until the checkout is complete.
        let half = registration(w)?.is_some_and(|locked| locked.as_deref() == Some("initializing"));
        if !half || started.elapsed() > GIT_GRACE {
            break half;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    let dir_there = std::fs::symlink_metadata(w.dir()).is_ok();
    if unfinished {
        // Still "initializing" with git gone: no agent was ever started in it.
        lock.git(
            w.repo_dir(),
            &["worktree", "remove", "--force", "--force", "--", &w.path],
        )?;
    } else if dir_there && registered(w)? {
        verify(w)?;
        let head = git_read(w.dir(), &["rev-parse", "HEAD"])?;
        let dirty = status(w.dir(), Untracked::Normal)?;
        if head != base || !dirty.is_empty() {
            fail!("{} has changes already", w.path);
        }
        return Ok(true);
    } else if dir_there {
        // Claimed, but git never got to it: an empty directory goes, anything else stays.
        std::fs::remove_dir(w.dir()).map_err(|e| Error(format!("{}: {e}", w.path)))?;
    }
    if branch_exists(w.repo_dir(), &w.branch) {
        // Only while it still points at the base: then no commit goes with it.
        lock.git(w.repo_dir(), &["update-ref", "-d", &w.branch_ref(), base])?;
    }
    Ok(false)
}

/// Whether a local branch of that name exists, ignoring ASCII case.
fn branch_taken(repo: &Path, branch: &str) -> bool {
    git_read(
        repo,
        &[
            "for-each-ref",
            "--format=%(refname:lstrip=2)",
            &format!("refs/heads/{BRANCH_PREFIX}"),
        ],
    )
    .is_ok_and(|s| s.lines().any(|b| b.eq_ignore_ascii_case(branch)))
}

/// Create a worktree on a new branch `lb/<name>` from `base` (default: the main checkout's HEAD).
/// A name that is taken (directory or branch) gets a `-2`, `-3`... suffix.
pub fn create(dir: &Path, name: &str, base: Option<&str>, root: Option<&str>) -> Result<Worktree> {
    let repo = Repo::of(dir)?;
    let root = repo.root(root)?;
    let base = repo.commit(dir, base)?;
    let stem = sanitize_name(name);
    for i in 1..1000 {
        let w = planned(&repo, &root, &numbered(&stem, i), &base)?;
        match add(&repo, &w) {
            Ok(()) => return Ok(w),
            Err(AddError::Taken) => {}
            Err(AddError::Failed(e)) => return Err(e),
        }
    }
    fail!("no free worktree name for {stem:?}")
}

/// `stem`, `stem-2`, `stem-3`..., never longer than a name may be.
pub fn numbered(stem: &str, i: u32) -> String {
    if i <= 1 {
        return stem.to_string();
    }
    let suffix = format!("-{i}");
    let keep = stem.len().min(MAX_NAME - suffix.len());
    // Names are ASCII, so any index is a char boundary.
    let cut = stem.get(..keep).unwrap_or(stem);
    format!("{}{suffix}", cut.trim_end_matches(['.', '-']))
}

/// Undo [`create`] after the agent failed to start. Nothing is removed once something happened
/// in the worktree: then it says where the work is.
pub fn rollback(w: &Worktree) -> Result<()> {
    let base = w.base.as_deref().unwrap_or_default();
    if w.dir().exists() {
        verify(w)?;
        let head = git_read(w.dir(), &["rev-parse", "HEAD"])?;
        if head != base || !status(w.dir(), Untracked::Normal)?.is_empty() {
            fail!("{} has changes: kept", w.path);
        }
    }
    git(
        w.repo_dir(),
        &["worktree", "remove", "--force", "--", &w.path],
    )?;
    git(w.repo_dir(), &["update-ref", "-d", &w.branch_ref(), base])?;
    Ok(())
}

// ------------------------------------------------------------------ records

fn fnv(s: &str) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in s.bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

/// `$LADYBIRD_HOME/worktrees`.
pub fn records_dir(home: &Path) -> PathBuf {
    home.join("worktrees")
}

fn record_path(home: &Path, w: &Worktree) -> PathBuf {
    records_dir(home).join(format!("{}-{:08x}.json", w.name, fnv(&w.repo)))
}

pub fn save_record(home: &Path, w: &Worktree) -> std::io::Result<()> {
    std::fs::create_dir_all(records_dir(home))?;
    crate::fs::write_atomic(&record_path(home, w), &serde_json::to_vec_pretty(w)?, 0o600)
}

pub fn remove_record(home: &Path, w: &Worktree) {
    let _ = std::fs::remove_file(record_path(home, w));
}

pub fn records(home: &Path) -> Vec<Worktree> {
    let Ok(rd) = std::fs::read_dir(records_dir(home)) else {
        return Vec::new();
    };
    let mut v: Vec<Worktree> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .filter(|p| {
            // Not the `.NAME.json.tmp…` files of an interrupted write.
            p.file_name()
                .is_some_and(|n| !n.to_string_lossy().starts_with('.'))
        })
        .filter_map(|p| std::fs::read(p).ok())
        .filter_map(|b| serde_json::from_slice(&b).ok())
        .collect();
    v.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.repo.cmp(&b.repo)));
    v
}

// ------------------------------------------------------------------ inspect

fn canon(p: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(p).ok()
}

/// [redteam] The recorded worktree must still be what lb created: a real directory (no symlink
/// at it or between the repository and it), at its canonical path, the top level of a linked
/// worktree of the recorded repository. Anything else must not be written to, or removed.
pub fn verify(w: &Worktree) -> Result<()> {
    let (repo, wt) = (w.repo_dir(), w.dir());
    if !repo.is_absolute() || !wt.is_absolute() {
        fail!("the record of {} has a relative path", w.name);
    }
    if wt == repo {
        fail!("{} is the main checkout, not a worktree lb created", w.path);
    }
    if w.branch.is_empty()
        || w.branch.starts_with('-')
        || w.branch
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
    {
        fail!("branch {:?} is not a usable branch name", w.branch);
    }
    let mut cur = PathBuf::new();
    for c in wt.components() {
        cur.push(c);
        let under_repo = cur.starts_with(repo) && cur != repo;
        if (under_repo || cur == wt)
            && std::fs::symlink_metadata(&cur).is_ok_and(|m| m.file_type().is_symlink())
        {
            fail!("{} is a symlink", cur.display());
        }
    }
    let Ok(meta) = std::fs::symlink_metadata(wt) else {
        fail!("worktree {} is gone", w.path);
    };
    if !meta.is_dir() {
        fail!("worktree {} is not a directory", w.path);
    }
    if canon(wt).as_deref() != Some(wt) {
        fail!("{} is not its canonical path", w.path);
    }
    if canon(repo).as_deref() != Some(repo) {
        fail!("the repository {} moved or is a symlink", w.repo);
    }
    let top = git_read(wt, &["rev-parse", "--show-toplevel"])?;
    if canon(Path::new(&top)).as_deref() != Some(wt) {
        fail!(
            "{} is no longer a git worktree (git works on {top} from there): its .git file is gone; delete the directory yourself if nothing in it is needed",
            w.path
        );
    }
    let common = |d: &Path| -> Result<Option<PathBuf>> {
        let s = git_read(
            d,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )?;
        Ok(canon(Path::new(&s)))
    };
    let (a, b) = (common(wt)?, common(repo)?);
    if a.is_none() || a != b {
        fail!("{} is not a worktree of {}", w.path, w.repo);
    }
    Ok(())
}

/// One entry of `git status`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Entry {
    /// The two status letters (`??`, ` M`, `A `, `UU`).
    pub code: String,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
}

impl std::fmt::Display for Entry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.from {
            Some(o) => write!(f, "{} {o} -> {}", self.code, self.path),
            None => write!(f, "{} {}", self.code, self.path),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Untracked {
    No,
    /// A new directory is one entry.
    Normal,
    /// Every new file.
    All,
}

/// Uncommitted changes in `dir` (not ignored files).
pub fn status(dir: &Path, untracked: Untracked) -> Result<Vec<Entry>> {
    let u = match untracked {
        Untracked::No => "--untracked-files=no",
        Untracked::Normal => "--untracked-files=normal",
        Untracked::All => "--untracked-files=all",
    };
    let b = git_read_bytes(dir, &["status", "--porcelain=v1", "-z", u])?;
    Ok(parse_status(&b))
}

/// `git status --porcelain=v1 -z`: `XY PATH\0`, and for a rename or copy `OLD\0` after it.
fn parse_status(b: &[u8]) -> Vec<Entry> {
    let mut out = Vec::new();
    let mut it = b.split(|&c| c == 0);
    while let Some(tok) = it.next() {
        if tok.len() < 4 {
            continue;
        }
        let code = String::from_utf8_lossy(&tok[..2]).into_owned();
        let from = if matches!(tok[0], b'R' | b'C') || matches!(tok[1], b'R' | b'C') {
            it.next().map(|f| String::from_utf8_lossy(f).into_owned())
        } else {
            None
        };
        out.push(Entry {
            code,
            path: String::from_utf8_lossy(&tok[3..]).into_owned(),
            from,
        });
    }
    out
}

/// A submodule that is checked out inside a worktree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Submodule {
    pub path: String,
    /// Commits no remote branch has: they live only in this worktree and go with it.
    pub unpushed: u64,
}

/// What a worktree holds that removing it could lose.
#[derive(Clone, Debug, Default, Serialize)]
pub struct WorkState {
    /// The directory is there and still is the worktree.
    pub exists: bool,
    /// The commit it is on; without the directory, the branch's tip.
    pub head: Option<String>,
    /// The branch it is on (an agent may have switched); `None` when HEAD is detached.
    pub on_branch: Option<String>,
    pub dirty: Vec<Entry>,
    /// Commits of `lb/<name>` that are not in `into`.
    pub ahead: u64,
    /// Commits of a detached HEAD that no branch, tag or remote has.
    pub stray: u64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub submodules: Vec<Submodule>,
}

impl WorkState {
    /// Why removing the worktree and its branch would lose work, if it would.
    pub fn loses(&self, w: &Worktree, into: &str) -> Option<String> {
        if !self.dirty.is_empty() {
            return Some(format!(
                "{} has uncommitted changes ({} file{})",
                w.path,
                self.dirty.len(),
                plural(self.dirty.len() as u64)
            ));
        }
        if self.stray > 0 {
            return Some(format!(
                "{} has a detached HEAD with {} commit{} no branch has",
                w.path,
                self.stray,
                plural(self.stray)
            ));
        }
        if self.ahead > 0 {
            return Some(format!(
                "{} has {} commit{} not merged into {into}",
                w.branch,
                self.ahead,
                plural(self.ahead)
            ));
        }
        self.submodules.iter().find(|s| s.unpushed > 0).map(|s| {
            format!(
                "the submodule {} in {} has {} commit{} no remote has",
                s.path,
                w.path,
                s.unpushed,
                plural(s.unpushed)
            )
        })
    }
}

pub fn plural(n: u64) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// Inspect a worktree against `into`, a full ref or a commit. Every step that fails is an error:
/// callers decide from this what may be deleted.
pub fn work_state(w: &Worktree, into: &str) -> Result<WorkState> {
    let mut s = WorkState::default();
    let tip = branch_tip(w.repo_dir(), &w.branch);
    if tip.is_some() {
        s.ahead = count(
            w.repo_dir(),
            &[
                "rev-list",
                "--count",
                &w.branch_ref(),
                &format!("^{into}"),
                "--",
            ],
        )?;
    }
    s.head = tip;
    if std::fs::symlink_metadata(w.dir()).is_err() {
        return Ok(s);
    }
    verify(w)?;
    s.exists = true;
    s.dirty = status(w.dir(), Untracked::All)?;
    s.head = Some(git_read(w.dir(), &["rev-parse", "HEAD"])?);
    s.on_branch = head_branch(w.dir());
    if s.on_branch.is_none() {
        s.stray = count(
            w.dir(),
            &[
                "rev-list",
                "--count",
                "HEAD",
                "--not",
                "--branches",
                "--tags",
                "--remotes",
                into,
                "--",
            ],
        )?;
    }
    s.submodules = submodules(w.dir())?;
    Ok(s)
}

/// Repositories checked out inside a checkout: submodules, and clones an agent made and
/// committed as if they were (those have no remote branch for their own new commits either).
fn submodules(dir: &Path) -> Result<Vec<Submodule>> {
    let b = git_read_bytes(dir, &["ls-files", "--stage", "-z"])?;
    let mut out = Vec::new();
    for l in b.split(|&c| c == 0).filter(|l| l.starts_with(b"160000 ")) {
        let Some(p) = l.splitn(2, |&c| c == b'\t').nth(1) else {
            continue;
        };
        let path = String::from_utf8_lossy(p).into_owned();
        let sub = dir.join(&path);
        if !sub.join(".git").exists() {
            continue;
        }
        let unpushed = count(
            &sub,
            &["rev-list", "--count", "HEAD", "--not", "--remotes", "--"],
        )?;
        out.push(Submodule { path, unpushed });
    }
    Ok(out)
}

// ------------------------------------------------------------------ commit and remove

/// Commit everything uncommitted in the worktree (`git add -A`). Only while it is on its own
/// branch: anywhere else the commit would not be part of the work that gets merged.
pub fn commit_all(w: &Worktree, message: &str) -> Result<()> {
    verify(w)?;
    match head_branch(w.dir()) {
        Some(b) if b == w.branch => {}
        Some(b) => fail!(
            "{} is on branch {b}, not {}: commit there yourself, or switch it back",
            w.path,
            w.branch
        ),
        None => fail!(
            "{} has a detached HEAD: check out {} there first",
            w.path,
            w.branch
        ),
    }
    git(w.dir(), &["add", "-A"])?;
    git(w.dir(), &["commit", "--quiet", "-m", message])?;
    Ok(())
}

/// Keep what is uncommitted reachable for a while before a forced removal: one commit on top of
/// HEAD, made without hooks or signing. Returns its id (`git branch NAME ID` brings it back until
/// git collects it).
pub fn snapshot(w: &Worktree) -> Result<String> {
    verify(w)?;
    git(w.dir(), &["add", "-A"])?;
    git(
        w.dir(),
        &[
            "-c",
            "commit.gpgSign=false",
            "commit",
            "--quiet",
            "--no-verify",
            "-m",
            "lb: uncommitted work of a discarded worktree",
        ],
    )?;
    git_read(w.dir(), &["rev-parse", "HEAD"])
}

/// Remove the worktree's directory. Without `force` git refuses when it has changes. A directory
/// that is gone already only loses its registration (never `git worktree prune`, which would
/// also forget worktrees on a drive that is not mounted right now).
pub fn remove_dir(w: &Worktree, force: bool) -> Result<()> {
    let lock = RepoLock::of(w.repo_dir())?;
    let gone = std::fs::symlink_metadata(w.dir()).is_err();
    if gone && !registered(w)? {
        return Ok(());
    }
    if !gone {
        verify(w)?;
    }
    let mut args = vec!["worktree", "remove"];
    // git refuses any checked-out submodule without --force; the caller has looked at them.
    if force || gone || (status(w.dir(), Untracked::Normal)?.is_empty() && has_submodules(w)) {
        args.push("--force");
    }
    args.extend(["--", &w.path]);
    lock.git(w.repo_dir(), &args)?;
    Ok(())
}

fn has_submodules(w: &Worktree) -> bool {
    submodules(w.dir()).is_ok_and(|s| !s.is_empty())
}

/// Whether git still lists the worktree.
fn registered(w: &Worktree) -> Result<bool> {
    Ok(registration(w)?.is_some())
}

/// How git lists the worktree: `None` when it does not, else the reason it is locked for.
fn registration(w: &Worktree) -> Result<Option<Option<String>>> {
    let b = git_read_bytes(w.repo_dir(), &["worktree", "list", "--porcelain", "-z"])?;
    let mut found = None;
    for l in b.split(|&c| c == 0) {
        if let Some(p) = l.strip_prefix(b"worktree ") {
            if found.is_some() {
                break;
            }
            found = (p == w.path.as_bytes()).then_some(None);
        } else if let (Some(f), Some(r)) = (&mut found, l.strip_prefix(b"locked")) {
            *f = Some(String::from_utf8_lossy(r.trim_ascii()).into_owned());
        }
    }
    Ok(found)
}

/// What [`discard`] removed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Discarded {
    /// The commit the deleted branch pointed to.
    pub branch: Option<String>,
    /// The commit that still has everything, until git collects it.
    pub recover: Option<String>,
    /// Why uncommitted files could not be put into a commit first.
    pub snapshot_error: Option<String>,
}

/// Remove the directory, then (with `branch`) the branch. Without `force` anything that `into`
/// does not have is an error and stays; with it, uncommitted work is first put into a commit so
/// that it can be brought back. If that fails (a full disk may be why the user is cleaning up) it
/// goes anyway, and the result says so. Nothing may be running in the worktree any more.
pub fn discard(w: &Worktree, into: &str, force: bool, branch: bool) -> Result<Discarded> {
    let now = work_state(w, into)?;
    let mut out = Discarded {
        recover: now.head.clone(),
        ..Default::default()
    };
    if !force {
        // Commits stay on the branch when that is kept.
        let kept = WorkState {
            ahead: if branch { now.ahead } else { 0 },
            ..now.clone()
        };
        if let Some(why) = kept.loses(w, into) {
            return Err(Error(why));
        }
    } else if !now.dirty.is_empty() {
        match snapshot(w) {
            Ok(id) => out.recover = Some(id),
            Err(e) => out.snapshot_error = Some(e.0),
        }
    }
    remove_dir(w, force)?;
    if branch {
        out.branch = remove_branch(w, into, force)?;
    }
    Ok(out)
}

/// A value that changes whenever the worktree's commits or files change (sizes and times, not
/// contents; ignored files do not count).
pub fn fingerprint(w: &Worktree) -> Result<String> {
    verify(w)?;
    let mut h = git_read_bytes(w.dir(), &["rev-parse", "HEAD"])?;
    for e in status(w.dir(), Untracked::All)? {
        h.extend_from_slice(e.to_string().as_bytes());
        if let Ok(m) = std::fs::symlink_metadata(w.dir().join(&e.path)) {
            let t = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            h.extend_from_slice(format!("\0{} {t}\0", m.len()).as_bytes());
        }
    }
    Ok(crate::hash::hex(&crate::hash::sha256(&h)))
}

/// Delete the branch `lb/<name>`. Without `force` only when all its commits are in `into`.
/// Returns the commit it pointed to, `None` when it was gone already.
pub fn remove_branch(w: &Worktree, into: &str, force: bool) -> Result<Option<String>> {
    let repo = w.repo_dir();
    let Some(tip) = branch_tip(repo, &w.branch) else {
        return Ok(None);
    };
    if !force && !is_ancestor(repo, &tip, into) {
        fail!("{} has commits that are not in {into}: kept", w.branch);
    }
    // Checked against `into` above (`branch -d` would compare with whatever HEAD is). git still
    // refuses a branch that is checked out somewhere.
    let lock = RepoLock::of(repo)?;
    lock.git(repo, &["branch", "--quiet", "-D", "--", &w.branch])?;
    Ok(Some(tip))
}
