//! Harness for `lb` integration tests against a real ladybirdd in a temp home.
//!
//! The server runs in a child process: this test binary re-executes itself with
//! `LB_TEST_SERVE_HOME` set and runs only the ignored `__serve` test, which calls
//! `lb_server::run_blocking`. Every test file using this module must contain:
//!
//! ```ignore
//! #[test]
//! #[ignore]
//! fn __serve() { common::serve_if_asked() }
//! ```
//!
//! Children get HOME, SHELL and LADYBIRD_NO_OSASCRIPT=1 (never a notification on screen).
#![allow(dead_code)]

#[cfg(unix)]
pub mod tty;

use lb_common::testdir;
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

static N: AtomicU32 = AtomicU32::new(0);

/// Called by each test file's ignored `__serve` test.
/// Reads like `from.read`, but goes on when a signal came in between. A socket with a time limit is not restarted by the
/// system itself then, so a test that takes such an error for an end fails now and then on a busy computer.
pub fn read_on(from: &mut impl std::io::Read, buf: &mut [u8]) -> std::io::Result<usize> {
    loop {
        match from.read(buf) {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            read => return read,
        }
    }
}

pub fn serve_if_asked() {
    let Some(home) = std::env::var_os("LB_TEST_SERVE_HOME") else {
        return;
    };
    let opts = lb_server::server::Options {
        home: PathBuf::from(home),
        port: Some(0),
        ..Default::default()
    };
    if let Err(e) = lb_server::run_blocking(opts) {
        eprintln!("test server: {e:#}");
        std::process::exit(1);
    }
    std::process::exit(0);
}

pub struct Server {
    pub child: Option<Child>,
    /// LADYBIRD_HOME (short path: Unix socket paths are limited to ~104 bytes).
    pub home: PathBuf,
    /// $HOME of panes; also holds `bin/` with fake agents.
    pub user: PathBuf,
    /// A folder with `lb` and `ladybirdd` of another version, to compare with. None: what was built
    /// with the test.
    pub bins: Option<PathBuf>,
}

impl Server {
    pub fn start(name: &str) -> Server {
        Server::of(name, None)
    }

    pub fn of(name: &str, bins: Option<PathBuf>) -> Server {
        let mut s = Server::prepare(name);
        s.bins = bins;
        s.spawn();
        s
    }

    /// Its folders, for a test that puts something there before the server starts.
    pub fn prepare(name: &str) -> Server {
        let home = testdir::short_root().join(format!(
            "lbc-{}-{}-{}",
            name,
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&home);
        let user = home.join("user");
        std::fs::create_dir_all(user.join("bin")).unwrap();
        // Without a startup file, zsh on Debian and Ubuntu asks a new user for settings before any prompt.
        std::fs::write(user.join(".zshrc"), "").unwrap();
        Server {
            child: None,
            home,
            user,
            bins: None,
        }
    }

    pub fn spawn(&mut self) {
        self.spawn_with(&[]);
    }

    /// With more in its environment.
    pub fn spawn_with(&mut self, env: &[(&str, &str)]) {
        self.spawn_in(Path::new("/"), env);
    }

    /// And in another folder than `/`, as when `lb` starts it there.
    pub fn spawn_in(&mut self, dir: &Path, env: &[(&str, &str)]) {
        let _ = std::fs::remove_file(self.home.join("server.json"));
        let mut server = match &self.bins {
            Some(bins) => {
                let mut c = Command::new(bins.join("ladybirdd"));
                c.arg("--home").arg(&self.home).args(["--port", "0"]);
                c
            }
            None => {
                let mut c = Command::new(std::env::current_exe().unwrap());
                c.args([
                    "--exact",
                    "__serve",
                    "--ignored",
                    "--nocapture",
                    "--test-threads=1",
                ]);
                c
            }
        };
        let child = server
            .env("LB_TEST_SERVE_HOME", &self.home)
            .env("HOME", &self.user)
            // The shells read the files of this home, wherever those of the user are.
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("ZDOTDIR")
            .env("SHELL", "/bin/zsh")
            .env("LADYBIRD_NO_OSASCRIPT", "1")
            .env_remove("LADYBIRD_PANE")
            .env_remove("LADYBIRD_SERVER")
            .envs(env.iter().copied())
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        self.child = Some(child);
        let t = Instant::now();
        while !self.home.join("server.json").exists() || !self.home.join("ladybird.sock").exists() {
            assert!(
                t.elapsed() < Duration::from_secs(15),
                "server did not start"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Stop gracefully (state saved) and start again on the same home.
    pub fn restart(&mut self) {
        self.stop();
        self.spawn();
    }

    /// `kill -9` the server and start it again on the same home. Like the real thing, nothing gets
    /// a chance to clean up.
    #[allow(dead_code)]
    pub fn crash(&mut self) {
        self.kill9();
        self.spawn();
    }

    #[allow(dead_code)]
    pub fn kill9(&mut self) {
        if let Some(mut c) = self.child.take() {
            c.kill().unwrap();
            c.wait().unwrap();
        }
    }

    pub fn stop(&mut self) {
        let _ = self.lb(&["server", "stop"]);
        if let Some(mut c) = self.child.take() {
            let t = Instant::now();
            while t.elapsed() < Duration::from_secs(10) {
                if let Ok(Some(_)) = c.try_wait() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    /// An `lb` command against this server (no LADYBIRD_PANE unless given via `lb_env`).
    pub fn lb_cmd(&self) -> Command {
        let mut c = match &self.bins {
            Some(bins) => Command::new(bins.join("lb")),
            None => Command::new(env!("CARGO_BIN_EXE_lb")),
        };
        c.arg("--home")
            .arg(&self.home)
            .env("LADYBIRD_NO_OSASCRIPT", "1")
            .env("NO_COLOR", "1")
            .env_remove("LADYBIRD_PANE")
            .env_remove("LADYBIRD_SERVER")
            .env_remove("LADYBIRD_TOKEN")
            .env_remove("LADYBIRD_HOME")
            .env_remove("SSH_CONNECTION")
            .env_remove("SSH_TTY")
            .current_dir(&self.user);
        c
    }

    pub fn lb(&self, args: &[&str]) -> Output {
        self.lb_cmd().args(args).output().unwrap()
    }

    /// `lb` with extra env (e.g. LADYBIRD_PANE to act from inside a pane).
    pub fn lb_env(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        let mut c = self.lb_cmd();
        for (k, v) in env {
            c.env(k, v);
        }
        c.args(args).output().unwrap()
    }

    /// Run `lb --json ARGS`, assert success, parse stdout.
    pub fn json(&self, args: &[&str]) -> Value {
        let mut a = vec!["--json"];
        a.extend_from_slice(args);
        let out = self.lb(&a);
        assert!(
            out.status.success(),
            "lb {:?} failed: {}{}",
            a,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let s = String::from_utf8_lossy(&out.stdout);
        serde_json::from_str(s.lines().last().unwrap_or("null")).unwrap()
    }

    /// `lb call METHOD PARAMS` → result.
    pub fn call(&self, method: &str, params: Value) -> Value {
        self.json(&["call", method, &params.to_string()])
    }

    /// Write an executable script into the fake bin dir and return its path.
    pub fn script(&self, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let p = self.user.join("bin").join(name);
        std::fs::write(&p, body).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    /// Poll `f` until it returns Some, or panic after `secs`.
    pub fn until<T>(&self, secs: u64, what: &str, mut f: impl FnMut() -> Option<T>) -> T {
        let t = Instant::now();
        loop {
            if let Some(v) = f() {
                return v;
            }
            assert!(t.elapsed() < Duration::from_secs(secs), "timed out: {what}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Pane meta from state.get.
    pub fn pane(&self, id: &str) -> Value {
        let st = self.call("state.get", serde_json::json!({}));
        st["panes"][id].clone()
    }

    pub fn capture(&self, id: &str) -> String {
        let v = self.call("pane.capture", serde_json::json!({ "target": id }));
        v["text"].as_str().unwrap_or("").to_string()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = Command::new("kill").arg(c.id().to_string()).status();
            let t = Instant::now();
            while t.elapsed() < Duration::from_secs(5) {
                if let Ok(Some(_)) = c.try_wait() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            let _ = c.kill();
            let _ = c.wait();
        }
        testdir::remove(&self.home);
    }
}

/// A fake coding agent (bash): prints its argv, reports working over OSC 7711, shows a Claude-style
/// permission prompt, reports waiting, reads one key, prints it, reports done and idles.
/// `$FAKE_FAIL=1` makes it exit 3 after the answer instead.
pub const FAKE_AGENT: &str = r#"#!/bin/bash
printf 'fake-agent argv:'; printf ' [%s]' "$@"; printf '\n'
printf '\033]7711;status=working\007'
sleep 0.3
printf 'I want to edit src/main.rs\n'
printf 'Do you want to make this edit to main.rs?\n'
printf '\xe2\x9d\xaf 1. Yes\n  2. Yes, and allow all edits\n  3. No\n'
printf '\033]7711;status=waiting;reason=permission\007'
IFS= read -r -n 1 key
printf '\nanswered: %s\n' "$key"
if [ "${FAKE_FAIL:-0}" = 1 ]; then printf '\033]7711;status=failed;reason=boom\007'; exit 3; fi
printf '\033]7711;status=done\007'
sleep 600
"#;

/// A line-oriented MCP client over a child's stdio.
pub struct Mcp {
    pub child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Mcp {
    pub fn start(srv: &Server, extra: &[&str], env: &[(&str, &str)]) -> Mcp {
        let mut c = srv.lb_cmd();
        c.arg("mcp").args(extra);
        for (k, v) in env {
            c.env(k, v);
        }
        let mut child = c
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Mcp {
            child,
            stdin,
            stdout,
        }
    }

    pub fn send(&mut self, v: &Value) {
        let line = serde_json::to_string(v).unwrap();
        assert!(!line.contains('\n'));
        self.stdin.write_all(line.as_bytes()).unwrap();
        self.stdin.write_all(b"\n").unwrap();
        self.stdin.flush().unwrap();
    }

    /// A raw line (for malformed-input tests).
    pub fn send_raw(&mut self, line: &str) {
        self.stdin.write_all(line.as_bytes()).unwrap();
        self.stdin.write_all(b"\n").unwrap();
        self.stdin.flush().unwrap();
    }

    /// Next message from the server (one line, must be valid JSON-RPC 2.0).
    pub fn recv(&mut self) -> Value {
        let mut line = String::new();
        let n = self.stdout.read_line(&mut line).unwrap();
        assert!(n > 0, "mcp server closed stdout");
        let v: Value = serde_json::from_str(line.trim_end()).unwrap_or_else(|e| {
            panic!("stdout line is not JSON ({e}): {line:?}");
        });
        assert_eq!(v["jsonrpc"], "2.0", "not JSON-RPC 2.0: {v}");
        v
    }

    /// Send a request and return its response (skipping notifications).
    pub fn request(&mut self, id: Value, method: &str, params: Value) -> Value {
        self.send(&serde_json::json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}));
        loop {
            let v = self.recv();
            if v.get("id") == Some(&id) {
                return v;
            }
        }
    }

    /// Close stdin and wait for exit (the server must exit on EOF).
    pub fn finish(mut self) -> std::process::ExitStatus {
        drop(self.stdin);
        let t = Instant::now();
        loop {
            if let Ok(Some(s)) = self.child.try_wait() {
                return s;
            }
            if t.elapsed() > Duration::from_secs(10) {
                let _ = self.child.kill();
                panic!("lb mcp did not exit on EOF");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

pub fn path_str(p: &Path) -> &str {
    p.to_str().unwrap()
}
