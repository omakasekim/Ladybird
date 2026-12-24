//! Helpers for the orchestration tests (worktrees, plans): temp git repos with an isolated git
//! config, `lb` with that config, and plan polling. Never a real agent or a real `gh`.
#![allow(dead_code)]

use crate::common::Server;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

/// Git config for everything the tests run: no user/system config (hooks, signing, editors).
pub fn git_config(srv: &Server) -> PathBuf {
    let p = srv.user.join(".gitconfig");
    if !p.exists() {
        std::fs::write(
            &p,
            "[user]\n\tname = Test\n\temail = test@example.invalid\n[commit]\n\tgpgsign = false\n[init]\n\tdefaultBranch = main\n[advice]\n\tdetachedHead = false\n",
        )
        .unwrap();
    }
    p
}

pub fn git_env(srv: &Server) -> Vec<(String, String)> {
    vec![
        (
            "GIT_CONFIG_GLOBAL".into(),
            git_config(srv).to_string_lossy().into_owned(),
        ),
        ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
        ("GIT_TERMINAL_PROMPT".into(), "0".into()),
    ]
}

pub fn git(srv: &Server, dir: &Path, args: &[&str]) -> String {
    let mut c = Command::new("git");
    c.arg("-C").arg(dir).args(args);
    for (k, v) in git_env(srv) {
        c.env(k, v);
    }
    let out = c.output().unwrap();
    assert!(
        out.status.success(),
        "git {args:?} in {}: {}",
        dir.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

pub fn git_ok(srv: &Server, dir: &Path, args: &[&str]) -> bool {
    let mut c = Command::new("git");
    c.arg("-C").arg(dir).args(args);
    for (k, v) in git_env(srv) {
        c.env(k, v);
    }
    c.output().unwrap().status.success()
}

/// A repository with one commit on `main`, canonical path.
pub fn repo(srv: &Server, name: &str) -> PathBuf {
    let dir = srv.user.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    git(srv, &dir, &["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("README"), "hello\n").unwrap();
    git(srv, &dir, &["add", "README"]);
    git(srv, &dir, &["commit", "-q", "-m", "init"]);
    std::fs::canonicalize(dir).unwrap()
}

pub fn commit_file(srv: &Server, dir: &Path, file: &str, body: &str) {
    std::fs::write(dir.join(file), body).unwrap();
    git(srv, dir, &["add", file]);
    git(srv, dir, &["commit", "-q", "-m", &format!("add {file}")]);
}

/// `lb ARGS` in `cwd` with the test git config and extra env.
pub fn lb_in(srv: &Server, cwd: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    let mut c = srv.lb_cmd();
    c.current_dir(cwd);
    for (k, v) in git_env(srv) {
        c.env(k, v);
    }
    for (k, v) in env {
        c.env(k, v);
    }
    output_within(c.args(args), LB_DEADLINE, args)
}

/// No single `lb` call in these tests needs more than this; past it the test fails with what
/// the call printed instead of hanging the whole run.
pub const LB_DEADLINE: Duration = Duration::from_secs(120);

/// `Command::output` with a deadline: kills the child (and fails the test) when it is exceeded.
pub fn output_within(c: &mut Command, limit: Duration, what: &[&str]) -> Output {
    use std::io::Read;
    use std::process::Stdio;
    let mut child = c
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Readers report over channels so a process that inherited the pipes (a daemon started by
    // `lb`) cannot block the test after `lb` itself has exited.
    let read = |mut r: Box<dyn Read + Send>| {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = r.read_to_end(&mut b);
            let _ = tx.send(b);
        });
        rx
    };
    let ot = read(Box::new(child.stdout.take().unwrap()));
    let et = read(Box::new(child.stderr.take().unwrap()));
    let t = Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break s;
        }
        if t.elapsed() > limit {
            let _ = child.kill();
            let _ = child.wait();
            panic!("lb {what:?} still running after {limit:?}; killed");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let collect = |rx: std::sync::mpsc::Receiver<Vec<u8>>| {
        rx.recv_timeout(Duration::from_secs(10))
            .unwrap_or_else(|_| {
                panic!("lb {what:?} exited but something it started kept its output open")
            })
    };
    Output {
        status,
        stdout: collect(ot),
        stderr: collect(et),
    }
}

pub fn ok_json(out: &Output, what: &str) -> Value {
    assert!(
        out.status.success(),
        "{what} failed ({:?}): {}{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let s = String::from_utf8_lossy(&out.stdout);
    serde_json::from_str(s.lines().last().unwrap_or("null")).unwrap()
}

pub fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// `lb --json plan status ID`.
pub fn plan_status(srv: &Server, id: &str) -> Value {
    let out = lb_in(srv, &srv.user, &["--json", "plan", "status", id], &[]);
    ok_json(&out, "plan status")
}

/// Poll the plan until `f` holds (panics after `secs`).
pub fn plan_until(
    srv: &Server,
    id: &str,
    secs: u64,
    what: &str,
    f: impl Fn(&Value) -> bool,
) -> Value {
    let t = Instant::now();
    loop {
        let st = plan_status(srv, id);
        if f(&st) {
            return st;
        }
        assert!(
            t.elapsed() < Duration::from_secs(secs),
            "timed out waiting for {what}: {st:#}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

pub fn task<'a>(st: &'a Value, id: &str) -> &'a Value {
    st["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == id)
        .unwrap_or_else(|| panic!("no task {id} in {st}"))
}

pub fn pid_alive(pid: u64) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Kills a detached plan runner when a test ends early.
pub struct RunnerGuard(pub Option<u64>);

impl Drop for RunnerGuard {
    fn drop(&mut self) {
        if let Some(pid) = self.0 {
            let _ = Command::new("kill")
                .args(["-9", &pid.to_string()])
                .stderr(std::process::Stdio::null())
                .status();
        }
    }
}

/// A fake agent: reports working, sleeps `$FAKE_WORK` s (default 0.3), waits for the file `$FAKE_HOLD`, reports done, idles.
/// Started with `--continue` (its resume rule), it reports done at once.
pub const FAKE_AGENT_DONE: &str = r#"#!/bin/bash
printf 'fake argv:'; printf ' [%s]' "$@"; printf '\n'
pwd > "${FAKE_CWD_FILE:-/dev/null}"
for a in "$@"; do
  if [ "$a" = "--continue" ]; then
    printf 'resumed\n'; printf '\033]7711;status=done;reason=resumed\007'; sleep 600; exit 0
  fi
done
printf '\033]7711;status=working\007'
sleep "${FAKE_WORK:-0.3}"
while [ -n "$FAKE_HOLD" ] && [ ! -e "$FAKE_HOLD" ]; do sleep 0.1; done
if [ -n "${FAKE_TOUCH:-}" ]; then echo agent > "$FAKE_TOUCH"; fi
printf '\033]7711;status=done;reason=finished\007'
sleep 600
"#;

/// A fake agent that stays `working`.
pub const FAKE_AGENT_BUSY: &str = r#"#!/bin/bash
printf '\033]7711;status=working;reason=busy\007'
sleep 600
"#;
