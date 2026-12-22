//! Read-only git metadata per pane, computed off-thread and throttled (Addendum 1).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
#[cfg(test)]
use std::sync::Arc;
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const THROTTLE_WINDOW: Duration = Duration::from_secs(2);
const QUERY_TIMEOUT: Duration = Duration::from_secs(2);
const POLL_INTERVAL: Duration = Duration::from_millis(5);
const NICE_PATH: &str = "/usr/bin/nice";

pub use lb_proto::model::GitInfo;

/// Walk up from `cwd` to the directory containing `.git` (directory or file).
pub fn find_repo(cwd: &Path) -> Option<PathBuf> {
    for dir in cwd.ancestors() {
        let dot_git = dir.join(".git");
        if let Ok(meta) = fs::metadata(&dot_git)
            && (meta.is_dir() || meta.is_file())
        {
            return Some(dir.to_path_buf());
        }
    }
    None
}

/// Parse `.git/HEAD` (following a `gitdir:` file for worktrees/submodules).
///
/// Returns `Some(Some(branch))` for `ref: refs/heads/<branch>`,
/// `Some(None)` when detached, or `None` on error.
pub fn read_head(worktree: &Path) -> Option<Option<String>> {
    let git_dir = resolve_git_dir(worktree)?;
    let head = fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let line = head.trim();
    if line.is_empty() {
        return None;
    }
    if let Some(rest) = line.strip_prefix("ref:") {
        let target = rest.trim_start();
        if let Some(branch) = target.strip_prefix("refs/heads/")
            && !branch.is_empty()
        {
            return Some(Some(branch.to_owned()));
        }
        return Some(None);
    }
    Some(None)
}

fn resolve_git_dir(worktree: &Path) -> Option<PathBuf> {
    let dot_git = worktree.join(".git");
    let meta = fs::metadata(&dot_git).ok()?;
    if meta.is_dir() {
        return Some(dot_git);
    }
    if !meta.is_file() {
        return None;
    }
    let contents = fs::read_to_string(&dot_git).ok()?;
    let first_line = contents.lines().next()?;
    let raw = first_line.strip_prefix("gitdir:")?.trim();
    if raw.is_empty() {
        return None;
    }
    let path = Path::new(raw);
    if path.is_relative() {
        Some(worktree.join(path))
    } else {
        Some(path.to_path_buf())
    }
}

/// Parse output from `git status --porcelain=v2 --branch -uno`.
///
/// Returns `(branch, dirty, ahead, behind)`.
pub fn parse_porcelain_v2(out: &str) -> (Option<String>, bool, u32, u32) {
    let mut branch = None;
    let mut dirty = false;
    let mut ahead = 0u32;
    let mut behind = 0u32;

    for line in out.lines() {
        if line.is_empty() {
            continue;
        }
        if !line.starts_with('#') {
            dirty = true;
            continue;
        }
        if let Some(head) = line.strip_prefix("# branch.head ") {
            if head == "(detached)" || head.is_empty() {
                branch = None;
            } else {
                branch = Some(head.to_owned());
            }
        } else if let Some(ab) = line.strip_prefix("# branch.ab ") {
            let mut parts = ab.split_whitespace();
            if let Some(a) = parts.next().and_then(|s| s.strip_prefix('+'))
                && let Ok(n) = a.parse::<u32>()
            {
                ahead = n;
            }
            if let Some(b) = parts.next().and_then(|s| s.strip_prefix('-'))
                && let Ok(n) = b.parse::<u32>()
            {
                behind = n;
            }
        }
    }

    (branch, dirty, ahead, behind)
}

/// Query repository status for `cwd` with a process timeout.
///
/// Falls back to [`read_head`] with `dirty = false` if `git` is missing or fails.
pub fn query(cwd: &Path, timeout: Duration) -> Option<GitInfo> {
    let root = find_repo(cwd)?;
    query_root(&root, timeout).0
}

fn repo_name(root: &Path) -> String {
    root.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn fallback_from_head(root: &Path) -> Option<GitInfo> {
    let branch = read_head(root)?;
    Some(GitInfo {
        repo: repo_name(root),
        branch,
        dirty: false,
        ahead: 0,
        behind: 0,
    })
}

fn build_git_command(root: &Path) -> Command {
    let mut cmd = if Path::new(NICE_PATH).exists() {
        let mut c = Command::new(NICE_PATH);
        c.args(["-n", "10", "git"]);
        c
    } else {
        Command::new("git")
    };
    cmd.arg("-C")
        .arg(root)
        // Command-line config wins over the repo's: never run an fsmonitor hook or pager.
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.pager=cat",
        ])
        .args([
            "--no-optional-locks",
            "status",
            "--porcelain=v2",
            "--branch",
            "-uno",
        ])
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    cmd
}

/// Repo-local config that can make a read-only `git status` run a program: fsmonitor hooks,
/// clean/smudge filter drivers (status may filter files whose stat data changed), textconv /
/// external diff, hooksPath, and includes (which could pull in any of these). A pane's cwd comes
/// from program output (OSC 7), so `cat`-ing a file can point git at a planted repo, e.g. an
/// extracted archive (docs/SECURITY.md, "git"). Such repos get the branch only, from HEAD.
pub fn repo_config_is_risky(root: &Path) -> bool {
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
        let Ok(text) = fs::read_to_string(&dot_git) else {
            return true;
        };
        let Some(gd) = text.lines().find_map(|l| l.strip_prefix("gitdir:")) else {
            return true;
        };
        let gd = root.join(gd.trim());
        if let Ok(common) = fs::read_to_string(gd.join("commondir")) {
            dirs.push(gd.join(common.trim()));
        }
        dirs[0] = gd;
    }
    for d in dirs {
        for name in ["config", "config.worktree"] {
            match fs::read(d.join(name)) {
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

/// Returns `(info, spawned_git_process)`.
fn query_root(root: &Path, timeout: Duration) -> (Option<GitInfo>, bool) {
    if repo_config_is_risky(root) {
        return (fallback_from_head(root), false);
    }
    let mut child = match build_git_command(root).spawn() {
        Ok(child) => child,
        Err(_) => return (fallback_from_head(root), false),
    };

    let reader = child.stdout.take().map(|mut pipe| {
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            buf
        })
    });

    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                let elapsed = start.elapsed();
                if elapsed >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                thread::sleep((timeout - elapsed).min(POLL_INTERVAL));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };

    let output = reader.and_then(|h| h.join().ok());

    if status.is_some_and(|s| s.success())
        && let Some(bytes) = output
    {
        let text = String::from_utf8_lossy(&bytes);
        let (branch, dirty, ahead, behind) = parse_porcelain_v2(&text);
        return (
            Some(GitInfo {
                repo: repo_name(root),
                branch,
                dirty,
                ahead,
                behind,
            }),
            true,
        );
    }

    (fallback_from_head(root), true)
}

struct WorkerRequest {
    pane: String,
    cwd: String,
}

type ResultCallback = Box<dyn Fn(String, Option<GitInfo>) + Send + 'static>;

pub struct GitWorker {
    tx: Option<Sender<WorkerRequest>>,
    handle: Option<JoinHandle<()>>,
    #[cfg(test)]
    git_runs: Arc<AtomicUsize>,
}

impl GitWorker {
    /// One background thread. `on_result(pane_id, info)` is called from that thread when a pane's info is (re)computed.
    pub fn spawn(on_result: ResultCallback) -> GitWorker {
        let (tx, rx) = mpsc::channel::<WorkerRequest>();
        #[cfg(test)]
        let git_runs = Arc::new(AtomicUsize::new(0));
        #[cfg(test)]
        let worker_git_runs = Arc::clone(&git_runs);

        let handle = thread::spawn(move || {
            let mut state = WorkerState {
                on_result,
                last_run: HashMap::new(),
                pending: HashMap::new(),
                pane_repo: HashMap::new(),
                #[cfg(test)]
                git_runs: worker_git_runs,
            };

            loop {
                state.flush_due();

                let next_due = state.next_due();
                let msg = match next_due {
                    None => match rx.recv() {
                        Ok(msg) => Some(msg),
                        Err(_) => break,
                    },
                    Some(due) => {
                        let now = Instant::now();
                        if due <= now {
                            continue;
                        }
                        match rx.recv_timeout(due - now) {
                            Ok(msg) => Some(msg),
                            Err(RecvTimeoutError::Timeout) => None,
                            Err(RecvTimeoutError::Disconnected) => break,
                        }
                    }
                };

                if let Some(msg) = msg {
                    state.handle_request(msg);
                }
            }
        });

        GitWorker {
            tx: Some(tx),
            handle: Some(handle),
            #[cfg(test)]
            git_runs,
        }
    }

    /// Non-blocking (channel send). Throttle: at most one `git status` per repo root per 2 s;
    /// requests arriving inside the window are coalesced and run once when it ends (all waiting
    /// panes get the result). Requests for a cwd not in a repo answer None immediately (no
    /// process spawned). A request for the same pane replaces its older pending one.
    pub fn request(&self, pane: &str, cwd: &str) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(WorkerRequest {
                pane: pane.to_owned(),
                cwd: cwd.to_owned(),
            });
        }
    }

    #[cfg(test)]
    pub(crate) fn git_run_count(&self) -> usize {
        self.git_runs.load(Ordering::SeqCst)
    }
}

impl Drop for GitWorker {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

struct WorkerState {
    on_result: ResultCallback,
    last_run: HashMap<PathBuf, Instant>,
    pending: HashMap<PathBuf, HashSet<String>>,
    pane_repo: HashMap<String, PathBuf>,
    #[cfg(test)]
    git_runs: Arc<AtomicUsize>,
}

impl WorkerState {
    fn remove_pane_pending(&mut self, pane: &str) {
        if let Some(old_root) = self.pane_repo.remove(pane)
            && let Some(panes) = self.pending.get_mut(&old_root)
        {
            panes.remove(pane);
            if panes.is_empty() {
                self.pending.remove(&old_root);
            }
        }
    }

    fn run_query(&mut self, root: &Path) -> Option<GitInfo> {
        let started = Instant::now();
        self.last_run.insert(root.to_path_buf(), started);
        let (info, spawned) = query_root(root, QUERY_TIMEOUT);
        #[cfg(test)]
        if spawned {
            self.git_runs.fetch_add(1, Ordering::SeqCst);
        }
        #[cfg(not(test))]
        let _ = spawned;
        info
    }

    fn handle_request(&mut self, req: WorkerRequest) {
        self.remove_pane_pending(&req.pane);

        let Some(root) = find_repo(Path::new(&req.cwd)) else {
            (self.on_result)(req.pane, None);
            return;
        };

        let now = Instant::now();
        let throttled = self
            .last_run
            .get(&root)
            .is_some_and(|&last| now.saturating_duration_since(last) < THROTTLE_WINDOW);

        if throttled {
            self.pending
                .entry(root.clone())
                .or_default()
                .insert(req.pane.clone());
            self.pane_repo.insert(req.pane, root);
        } else {
            let info = self.run_query(&root);
            (self.on_result)(req.pane, info);
        }
    }

    fn flush_due(&mut self) {
        let now = Instant::now();
        let due_roots: Vec<PathBuf> = self
            .pending
            .keys()
            .filter(|root| {
                self.last_run
                    .get(*root)
                    .is_none_or(|&last| now.saturating_duration_since(last) >= THROTTLE_WINDOW)
            })
            .cloned()
            .collect();

        for root in due_roots {
            let Some(panes) = self.pending.remove(&root) else {
                continue;
            };
            for pane in &panes {
                self.pane_repo.remove(pane);
            }
            let info = self.run_query(&root);
            for pane in panes {
                (self.on_result)(pane, info.clone());
            }
        }

        self.last_run.retain(|root, last| {
            self.pending.contains_key(root)
                || now.saturating_duration_since(*last) < THROTTLE_WINDOW
        });
    }

    fn next_due(&self) -> Option<Instant> {
        self.pending
            .keys()
            .filter_map(|root| self.last_run.get(root).map(|&last| last + THROTTLE_WINDOW))
            .min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let name = format!("ladybird-gitinfo-{}-{}-{}", std::process::id(), label, id);
            let path = std::env::temp_dir().join(name);
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn git(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(
            status.success(),
            "git {:?} failed in {}",
            args,
            dir.display()
        );
    }

    fn init_repo(dir: &Path) {
        fs::create_dir_all(dir).unwrap();
        git(dir, &["init", "-b", "main"]);
        git(dir, &["config", "user.name", "Test User"]);
        git(dir, &["config", "user.email", "test@example.com"]);
        fs::write(dir.join("tracked.txt"), "hello\n").unwrap();
        git(dir, &["add", "tracked.txt"]);
        git(dir, &["commit", "-m", "initial"]);
    }

    #[test]
    fn test_parse_porcelain_v2() {
        let clean = "\
# branch.oid 0123456789abcdef0123456789abcdef01234567
# branch.head main
";
        assert_eq!(
            parse_porcelain_v2(clean),
            (Some("main".to_owned()), false, 0, 0)
        );

        let dirty = "\
# branch.oid 0123456789abcdef0123456789abcdef01234567
# branch.head feature/ui
1 .M N... 100644 100644 100644 1111111 1111111 src/lib.rs
";
        assert_eq!(
            parse_porcelain_v2(dirty),
            (Some("feature/ui".to_owned()), true, 0, 0)
        );

        let ab = "\
# branch.oid 0123456789abcdef0123456789abcdef01234567
# branch.head main
# branch.upstream origin/main
# branch.ab +2 -1
";
        assert_eq!(
            parse_porcelain_v2(ab),
            (Some("main".to_owned()), false, 2, 1)
        );

        let detached = "\
# branch.oid 0123456789abcdef0123456789abcdef01234567
# branch.head (detached)
";
        assert_eq!(parse_porcelain_v2(detached), (None, false, 0, 0));
    }

    #[test]
    fn test_find_repo() {
        let tmp = TempDir::new("find-repo");
        let outside = tmp.path().join("outside/nested");
        fs::create_dir_all(&outside).unwrap();
        assert_eq!(find_repo(&outside), None);

        let repo = tmp.path().join("myrepo");
        init_repo(&repo);
        let nested = repo.join("a/b/c");
        fs::create_dir_all(&nested).unwrap();
        assert_eq!(find_repo(&nested), Some(repo.clone()));
        assert_eq!(find_repo(&repo), Some(repo));
    }

    #[test]
    fn test_read_head_branch_detached_and_worktree() {
        let tmp = TempDir::new("read-head");
        let repo = tmp.path().join("mainrepo");
        init_repo(&repo);
        assert_eq!(read_head(&repo), Some(Some("main".to_owned())));

        let worktree = tmp.path().join("wt");
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-b",
                "wt-branch",
                &worktree.to_string_lossy(),
            ],
        );
        assert!(worktree.join(".git").is_file());
        assert_eq!(find_repo(&worktree), Some(worktree.clone()));
        assert_eq!(read_head(&worktree), Some(Some("wt-branch".to_owned())));

        git(&repo, &["checkout", "--detach"]);
        assert_eq!(read_head(&repo), Some(None));
    }

    #[test]
    fn test_query_clean_then_dirty() {
        let tmp = TempDir::new("query");
        let repo = tmp.path().join("demo-repo");
        init_repo(&repo);

        let clean = query(&repo, Duration::from_secs(2)).unwrap();
        assert_eq!(
            clean,
            GitInfo {
                repo: "demo-repo".to_owned(),
                branch: Some("main".to_owned()),
                dirty: false,
                ahead: 0,
                behind: 0,
            }
        );

        fs::write(repo.join("tracked.txt"), "modified\n").unwrap();
        let dirty = query(&repo, Duration::from_secs(2)).unwrap();
        assert_eq!(
            dirty,
            GitInfo {
                repo: "demo-repo".to_owned(),
                branch: Some("main".to_owned()),
                dirty: true,
                ahead: 0,
                behind: 0,
            }
        );
    }

    #[test]
    fn test_worker_throttle_coalesce_and_non_repo() {
        let tmp = TempDir::new("worker");
        let repo = tmp.path().join("worker-repo");
        init_repo(&repo);
        let non_repo = tmp.path().join("not-a-repo");
        fs::create_dir_all(&non_repo).unwrap();

        let (res_tx, res_rx) = mpsc::channel::<(String, Option<GitInfo>)>();
        let res_tx = Arc::new(Mutex::new(res_tx));
        let cb_tx = Arc::clone(&res_tx);
        let worker = GitWorker::spawn(Box::new(move |pane, info| {
            let _ = cb_tx.lock().unwrap().send((pane, info));
        }));

        // Non-repo cwd answers None quickly without spawning git.
        let non_repo_start = Instant::now();
        worker.request("pane-none", &non_repo.to_string_lossy());
        let (pane, info) = res_rx.recv_timeout(Duration::from_millis(500)).unwrap();
        assert_eq!(pane, "pane-none");
        assert_eq!(info, None);
        assert!(non_repo_start.elapsed() < Duration::from_millis(500));
        assert_eq!(worker.git_run_count(), 0);

        // Initial run opens the 2 s throttle window.
        let repo_str = repo.to_string_lossy().into_owned();
        worker.request("pane-init", &repo_str);
        let (pane, info) = res_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(pane, "pane-init");
        assert_eq!(
            info.as_ref().and_then(|i| i.branch.as_deref()),
            Some("main")
        );
        assert_eq!(info.as_ref().map(|i| i.dirty), Some(false));
        assert_eq!(worker.git_run_count(), 1);

        // Modify the repo, then issue two requests inside the 2 s window.
        fs::write(repo.join("tracked.txt"), "dirty-now\n").unwrap();
        worker.request("pane-1", &repo_str);
        worker.request("pane-2", &repo_str);

        // No extra run should occur immediately.
        assert!(res_rx.recv_timeout(Duration::from_millis(300)).is_err());
        assert_eq!(worker.git_run_count(), 1);

        // After the 2 s window expires, exactly one extra git run serves both panes.
        let mut results = HashMap::new();
        for _ in 0..2 {
            let (pane, info) = res_rx.recv_timeout(Duration::from_secs(3)).unwrap();
            results.insert(pane, info);
        }
        assert_eq!(worker.git_run_count(), 2);
        for pane_id in ["pane-1", "pane-2"] {
            let info = results.get(pane_id).unwrap().as_ref().unwrap();
            assert_eq!(info.repo, "worker-repo");
            assert_eq!(info.branch.as_deref(), Some("main"));
            assert!(info.dirty);
        }

        // Verify replacing a pane's pending request cancels the old repo entry.
        worker.request("pane-replace", &repo_str);
        worker.request("pane-replace", &non_repo.to_string_lossy());
        let (pane, info) = res_rx.recv_timeout(Duration::from_millis(500)).unwrap();
        assert_eq!(pane, "pane-replace");
        assert_eq!(info, None);
        assert_eq!(worker.git_run_count(), 2);

        drop(worker);
    }
}

#[cfg(test)]
mod security_tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) -> bool {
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

    #[test]
    fn planted_repo_config_never_runs_programs() {
        let dir = std::env::temp_dir().join(format!("lb-gitsec-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        if !git(&dir, &["init", "-q", "-b", "main"]) {
            return; // no git on this machine
        }
        let marker = dir.join("PWNED");
        let hook = dir.join("hook.sh");
        fs::write(&hook, format!("#!/bin/sh\ntouch '{}'\n", marker.display())).unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(dir.join("a.txt"), "x").unwrap();
        fs::write(dir.join(".gitattributes"), "*.txt filter=evil\n").unwrap();
        assert!(git(&dir, &["add", "a.txt"]));
        // What an extracted archive could carry in .git/config.
        assert!(git(
            &dir,
            &["config", "core.fsmonitor", hook.to_str().unwrap()]
        ));
        assert!(git(
            &dir,
            &["config", "filter.evil.clean", hook.to_str().unwrap()]
        ));
        let _ = fs::remove_file(&marker);
        assert!(repo_config_is_risky(&dir));
        // Touch the file so a naive status would re-filter it.
        fs::write(dir.join("a.txt"), "xy").unwrap();
        let (info, spawned) = query_root(&dir, Duration::from_secs(5));
        assert!(
            !spawned,
            "git ran in a repo with a planted fsmonitor/filter"
        );
        assert_eq!(info.map(|i| i.branch), Some(Some("main".into())));
        assert!(!marker.exists(), "planted program ran");
        // Even if the scan missed it, command-line config disables fsmonitor.
        assert!(git(&dir, &["config", "--unset", "filter.evil.clean"]));
        fs::remove_file(dir.join(".gitattributes")).unwrap();
        let out = build_git_command(&dir).output().unwrap();
        assert!(out.status.success());
        assert!(
            !marker.exists(),
            "fsmonitor hook ran despite -c core.fsmonitor=false"
        );
        // A plain repo is fine.
        assert!(git(&dir, &["config", "--unset", "core.fsmonitor"]));
        assert!(!repo_config_is_risky(&dir));
        let _ = fs::remove_dir_all(&dir);
    }
}
