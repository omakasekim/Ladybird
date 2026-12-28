//! `lb server restart` with the real programs, and what the other commands notice of it: nothing.
#![cfg(any(target_os = "macos", target_os = "linux"))]

#[path = "common/real.rs"]
mod real;
#[allow(dead_code)]
#[path = "common/tty.rs"]
mod tty;

use lb_common::testdir;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};
use tty::{Tty, Way};

/// `lb` and `ladybirdd` in a folder of their own, as an installation has them, and a server that runs.
struct Installed {
    dir: PathBuf,
    server: Child,
}

impl Installed {
    fn new(name: &str) -> Installed {
        Installed::with(name, real::ladybirdd(), &[], &[])
    }

    /// `ladybirdd`: the file that is installed. `args`, `env`: more for it.
    fn with(name: &str, ladybirdd: &Path, args: &[&str], env: &[(&str, &str)]) -> Installed {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir = testdir::short_root().join(format!("lbi-{name}-{}-{n}", std::process::id()));
        for d in ["bin", "user"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        std::fs::copy(env!("CARGO_BIN_EXE_lb"), dir.join("bin/lb")).unwrap();
        std::fs::copy(ladybirdd, dir.join("bin/ladybirdd")).unwrap();
        let i = Installed {
            server: Installed::serve(&dir, args, env),
            dir,
        };
        i.is_there();
        i
    }

    fn serve(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Child {
        let mut cmd = Command::new(dir.join("bin/ladybirdd"));
        cmd.arg("--home")
            .arg(dir.join("home"))
            .args(["--port", "0"])
            .args(args)
            .env("HOME", dir.join("user"))
            .env("SHELL", "/bin/sh")
            .env("LADYBIRD_NO_OSASCRIPT", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env_remove("LADYBIRD_PANE")
            .envs(env.iter().copied())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit());
        // Linux starts no file that somebody can still write to. A program that another test has just started has
        // the copy open for writing, for the moment between its fork and its exec.
        let since = Instant::now();
        loop {
            match cmd.spawn() {
                Err(e)
                    if e.kind() == ErrorKind::ExecutableFileBusy
                        && since.elapsed().as_secs() < 5 =>
                {
                    std::thread::sleep(Duration::from_millis(5));
                }
                started => return started.unwrap(),
            }
        }
    }

    /// Wait until the server can be asked something.
    fn is_there(&self) {
        self.until("the server", || self.lb(&["ls"]).status.success());
    }

    /// Another `ladybirdd` in the place of the one that runs, as an update leaves it. It keeps a list of how it
    /// was started.
    fn update(&self) -> PathBuf {
        let (bin, started) = (self.dir.join("bin"), self.dir.join("started"));
        std::fs::copy(real::ladybirdd(), bin.join("real")).unwrap();
        let text = format!(
            "#!/bin/sh\n[ \"$1\" = --version ] && {{ echo 'ladybirdd 9.9.9'; exit; }}\n\
             echo \"$*\" >> {}\nexec {} \"$@\"\n",
            started.display(),
            bin.join("real").display()
        );
        std::fs::write(bin.join("new"), text).unwrap();
        std::fs::set_permissions(bin.join("new"), PermissionsExt::from_mode(0o755)).unwrap();
        std::fs::rename(bin.join("new"), bin.join("ladybirdd")).unwrap();
        started
    }

    fn cmd(&self) -> Command {
        let mut c = Command::new(self.dir.join("bin/lb"));
        c.arg("--home")
            .arg(self.dir.join("home"))
            .env("LADYBIRD_NO_AUTOSTART", "1")
            .env("LADYBIRD_NO_OSASCRIPT", "1")
            .env("NO_COLOR", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env_remove("LADYBIRD_HOME")
            .env_remove("LADYBIRD_PANE")
            .env_remove("LADYBIRD_SERVER")
            .env_remove("LADYBIRD_TOKEN")
            .current_dir(self.dir.join("user"));
        c
    }

    fn lb(&self, args: &[&str]) -> Output {
        self.cmd().args(args).output().unwrap()
    }

    fn json(&self, args: &[&str]) -> Value {
        let o = self.cmd().arg("--json").args(args).output().unwrap();
        let out = String::from_utf8_lossy(&o.stdout);
        assert!(o.status.success(), "lb {args:?}: {out}{}", stderr(&o));
        serde_json::from_str(out.lines().last().unwrap()).unwrap()
    }

    fn call(&self, method: &str, params: Value) -> Value {
        self.json(&["call", method, &params.to_string()])
    }

    /// A program in a new tab; its pane.
    fn run(&self, sh: &str) -> String {
        let r = self.call("run", json!({ "command": ["/bin/sh", "-c", sh] }));
        r["pane"]["id"].as_str().unwrap().to_string()
    }

    fn text(&self, pane: &str, scrollback: bool) -> String {
        let p = json!({ "target": pane, "scrollback": scrollback });
        let r = self.call("pane.capture", p);
        r["text"].as_str().unwrap().trim_end().to_string()
    }

    fn until(&self, what: &str, mut ok: impl FnMut() -> bool) {
        let t = Instant::now();
        while !ok() {
            assert!(t.elapsed() < Duration::from_secs(20), "timeout: {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Its address and token for `lb` on another computer.
    fn web(&self) -> [String; 4] {
        let f = std::fs::read(self.dir.join("home/server.json")).unwrap();
        let v: Value = serde_json::from_slice(&f).unwrap();
        let token = v["token"].as_str().unwrap().to_string();
        let scheme = if v["tls"] == true { "wss" } else { "ws" };
        let url = format!("{scheme}://127.0.0.1:{}", v["port"]);
        ["--server".into(), url, "--token".into(), token]
    }
}

impl Drop for Installed {
    fn drop(&mut self) {
        let _ = self.lb(&["kill-server", "--force"]);
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(5) {
            if matches!(self.server.try_wait(), Ok(Some(_))) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.server.kill();
        let _ = self.server.wait();
        testdir::remove(&self.dir);
    }
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// Counts until there is a file: `n1`, `n2` and so on, and `end<number>` at the end.
fn counts(stop: &Path) -> String {
    format!(
        "i=0; while [ ! -e {} ]; do i=$((i+1)); echo n$i; sleep 0.002; done; echo end$i; read x; exit 7",
        stop.display()
    )
}

/// The last number, if each of them is there once.
fn counted(text: &str) -> u64 {
    let numbers = text
        .lines()
        .filter_map(|l| l.strip_prefix('n')?.parse().ok());
    let all: Vec<u64> = numbers.collect();
    assert_eq!(all[0], 1);
    assert!(all.windows(2).all(|w| w[1] == w[0] + 1), "not in order");
    all[all.len() - 1]
}

/// The end of a command that waits, which must come by itself.
fn done(mut c: Child) -> Output {
    let t = Instant::now();
    while c.try_wait().unwrap().is_none() {
        if t.elapsed() > Duration::from_secs(20) {
            let _ = c.kill();
            panic!("it still waits: {:?}", c.wait_with_output());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    c.wait_with_output().unwrap()
}

#[test]
fn the_installed_server_takes_over() {
    let i = Installed::new("takes");
    let stop = i.dir.join("stop");
    let pane = i.run(&counts(&stop));
    let pid = i.call("server.info", json!({}))["pid"].clone();
    let started = i.update();

    let o = i.lb(&["server", "restart"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let said = stdout(&o);
    let version = lb_proto::VERSION;
    assert!(
        said.starts_with(&format!(
            "ladybirdd {version} started again; 1 pane went on after "
        )),
        "{said}"
    );
    // It was the new file: once to try it, and once for good.
    let how = std::fs::read_to_string(&started).unwrap();
    let how: Vec<bool> = how.lines().map(|l| l.ends_with(" --rehearse")).collect();
    assert_eq!(how, [true, false]);
    let info = i.call("server.info", json!({}));
    assert_eq!(info["pid"], pid);
    assert_eq!(info["hands_over"], true);

    let r = i.json(&["server", "restart"]);
    assert_eq!(
        (&r["version"], &r["before"]),
        (&json!(version), &json!(version))
    );
    assert_eq!(r["panes"], 1);
    assert!(r["paused_ms"].is_u64(), "{r}");

    std::fs::write(stop, "").unwrap();
    i.until("the end of the numbers", || {
        i.text(&pane, false).contains("end")
    });
    let text = i.text(&pane, true);
    assert!(text.ends_with(&format!("end{}", counted(&text))), "{text}");
}

/// `--program` names another file, with a path that belongs to where `lb` is called.
#[test]
fn a_file_can_be_named() {
    let i = Installed::new("named");
    let pane = i.run("read x; exit 7");
    let started = i.update();
    std::fs::rename(i.dir.join("bin/ladybirdd"), i.dir.join("user/next")).unwrap();
    let o = i.lb(&["server", "restart", "--program", "next"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(started.exists());

    let o = i.lb(&["server", "restart", "--program", "nowhere"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(stderr(&o).contains("user/nowhere"), "{}", stderr(&o));
    // Without a file of its own `lb` does not guess.
    let o = i
        .cmd()
        .args(["server", "restart"])
        .env("PATH", "/nowhere")
        .output();
    let o = o.unwrap();
    assert!(!o.status.success());
    assert!(stderr(&o).contains("--program"), "{}", stderr(&o));

    i.lb(&["send", &pane, "", "--enter"]);
    assert_eq!(i.lb(&["wait", &pane]).status.code(), Some(7));
}

/// Commands that are waiting for something go on waiting, and get it.
#[test]
fn commands_that_wait_go_on() {
    let i = Installed::new("waits");
    let go = i.dir.join("go");
    let later = |code: u32| {
        let go = go.display();
        format!("echo ready; while [ ! -e {go} ]; do sleep 0.02; done; echo bye; exit {code}")
    };
    let start = |args: &[&str]| {
        let mut c = i.cmd();
        c.args(args).stdin(Stdio::null());
        c.stdout(Stdio::piped()).stderr(Stdio::piped());
        c.spawn().unwrap()
    };
    let pane = i.run(&later(3));
    let wait = start(&["wait", &pane]);
    let run = start(&[
        "run",
        "--wait",
        "--label",
        "job",
        "--",
        "/bin/sh",
        "-c",
        &later(4),
    ]);
    let mut events = start(&["events", "--kind", "pane.exited"]);
    i.until("both", || i.lb(&["capture", "job"]).status.success());
    std::thread::sleep(Duration::from_millis(300));
    for _ in 0..3 {
        i.json(&["server", "restart"]);
    }
    std::fs::write(&go, "").unwrap();
    let o = done(wait);
    assert_eq!(o.status.code(), Some(3), "{}", stderr(&o));
    let o = done(run);
    assert_eq!(o.status.code(), Some(4), "{}", stderr(&o));
    // Read by somebody else, because what does not come would keep this test.
    let mut lines = BufReader::new(events.stdout.take().unwrap()).lines();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        while let Some(Ok(l)) = lines.next()
            && tx.send(l).is_ok()
        {}
    });
    let next = || {
        let line = rx.recv_timeout(Duration::from_secs(20)).ok()?;
        let v: Value = serde_json::from_str(&line).unwrap();
        v["data"]["exit_code"].as_u64()
    };
    let mut codes = [next(), next()];
    events.kill().unwrap();
    events.wait().unwrap();
    codes.sort_unstable();
    assert_eq!(codes, [Some(3), Some(4)]);
}

/// A plan of three steps, with a change in each of them.
#[test]
fn a_plan_goes_on() {
    let i = Installed::new("plan");
    let mut plan = String::from("name = \"three\"\n");
    for n in 1..=3 {
        let before = if n > 1 {
            format!("depends_on = [\"t{}\"]\n", n - 1)
        } else {
            String::new()
        };
        let go = i.dir.join(format!("go{n}"));
        let at = i.dir.join(format!("at{n}"));
        plan.push_str(&format!(
            "[[task]]\nid = \"t{n}\"\n{before}command = \"touch {}; while [ ! -e {} ]; do sleep 0.02; done\"\n",
            at.display(),
            go.display()
        ));
    }
    let file = i.dir.join("three.toml");
    std::fs::write(&file, plan).unwrap();
    let mut c = i.cmd();
    c.args(["plan", "run", file.to_str().unwrap()]);
    c.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let run = c.spawn().unwrap();
    for n in 1..=3 {
        i.until("the next step", || i.dir.join(format!("at{n}")).exists());
        i.json(&["server", "restart"]);
        std::fs::write(i.dir.join(format!("go{n}")), "").unwrap();
    }
    let o = done(run);
    assert!(o.status.success(), "{}{}", stdout(&o), stderr(&o));
}

/// What the attempts of a fleet run instead of an agent: they wait for a file, do something, and are done.
const STAND_IN: &str = r#"#!/bin/sh
printf '\033]7711;status=working\007'
touch "$AT/works-$LB_ATTEMPT"
while [ ! -e "$AT/work-$LB_ATTEMPT" ]; do sleep 0.02; done
echo "$LB_ATTEMPT" > result
git add -A && git -c user.name=T -c user.email=t@example.invalid commit -q -m result
printf '\033]7711;status=done\007'
exec cat
"#;

/// Three attempts one after the other, with a change while each of them works, and while it is checked.
#[test]
fn a_fleet_goes_on() {
    let i = Installed::new("fleet");
    let at = i.dir.to_str().unwrap();
    let repo = i.dir.join("repo");
    std::fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let mut c = Command::new("git");
        c.arg("-C")
            .arg(&repo)
            .args(["-c", "user.name=T", "-c", "user.email=t@example.invalid"]);
        c.env("GIT_CONFIG_GLOBAL", "/dev/null");
        assert!(c.args(args).status().unwrap().success(), "git {args:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["commit", "-q", "--allow-empty", "-m", "first"]);
    let agent = i.dir.join("stand-in");
    std::fs::write(&agent, STAND_IN.replace("$AT", at)).unwrap();
    std::fs::set_permissions(&agent, PermissionsExt::from_mode(0o755)).unwrap();
    let check = format!(
        "a=$(cat result); echo \"$a\" >> {at}/checked; while [ ! -e {at}/check-$a ]; do sleep 0.02; done; \
         case $a in claude-1) exit 0;; claude-2) exit 4;; *) kill -TERM $$;; esac"
    );
    let bin = format!("claude={}", agent.display());
    let start = [
        "fleet", "run", "--agent", "claude*3", "--bin", &bin, "--name", "f", "-j", "1",
    ];
    let mut c = i.cmd();
    let c = c
        .current_dir(&repo)
        .args(start)
        .args(["--check", &check, "a task"]);
    let o = c.output().unwrap();
    assert!(o.status.success(), "{}", stderr(&o));
    let attempts = || i.call("fleet.get", json!({ "fleet": "f" }))["fleet"]["attempts"].clone();
    let checked = || std::fs::read_to_string(i.dir.join("checked")).unwrap_or_default();
    for (n, a) in ["claude-1", "claude-2", "claude-3"].into_iter().enumerate() {
        i.until("the attempt", || i.dir.join(format!("works-{a}")).exists());
        i.json(&["server", "restart"]);
        std::fs::write(i.dir.join(format!("work-{a}")), "").unwrap();
        i.until("the check", || checked().lines().count() > n);
        i.json(&["server", "restart"]);
        i.json(&["server", "restart"]);
        assert_eq!(attempts()[n]["check"]["state"], "running");
        std::fs::write(i.dir.join(format!("check-{a}")), "").unwrap();
        i.until("its result", || attempts()[n]["state"] == "done");
    }
    // Each of them once, with the exit code of the process that the first server started.
    assert_eq!(checked(), "claude-1\nclaude-2\nclaude-3\n");
    let all = attempts();
    let of = |k: &str| [0, 1, 2].map(|n| all[n]["check"][k].clone());
    assert_eq!(of("state"), ["passed", "failed", "failed"], "{all:#}");
    // The last one was ended by a signal, which it heard.
    assert_eq!(
        of("exit_code"),
        [json!(0), json!(4), Value::Null],
        "{all:#}"
    );
    assert_eq!(
        i.call("fleet.get", json!({ "fleet": "f" }))["fleet"]["state"],
        "finished"
    );
}

/// The way of an agent to the server.
#[test]
fn an_mcp_client_goes_on() {
    let i = Installed::new("mcp");
    let mut c = i.cmd();
    c.arg("mcp").stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut mcp = c.spawn().unwrap();
    let mut to = mcp.stdin.take().unwrap();
    let mut from = BufReader::new(mcp.stdout.take().unwrap());
    let mut ask = |id: u64, method: &str, params: Value| {
        let m = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        writeln!(to, "{m}").unwrap();
        loop {
            let mut line = String::new();
            assert!(from.read_line(&mut line).unwrap() > 0, "it has ended");
            let v: Value = serde_json::from_str(&line).unwrap();
            if v["id"] == id {
                return v;
            }
        }
    };
    let client = json!({ "name": "test", "version": "1" });
    let hello =
        json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": client });
    ask(1, "initialize", hello);
    let pane = i.run("echo here; cat");
    i.until("the program", || i.text(&pane, false) == "here");
    for id in 2..6 {
        let p = json!({ "name": "capture", "arguments": { "target": pane } });
        let v = ask(id, "tools/call", p);
        assert!(v.to_string().contains("here"), "{v}");
        i.json(&["server", "restart"]);
    }
    drop(ask);
    drop(to);
    assert!(mcp.wait().unwrap().success());
}

/// `lb attach` in a terminal, once it shows something.
fn attached(c: Command) -> Tty {
    let mut a = Tty::start(c, Way::NEAR);
    let t = Instant::now();
    while a.read == 0 {
        a.pump(Duration::from_millis(10));
        assert!(t.elapsed() < Duration::from_secs(20), "lb wrote nothing");
    }
    a
}

/// Somebody types in `lb attach` and reads what comes, during ten changes.
#[test]
fn an_attached_terminal_stays_as_it_is() {
    let i = Installed::new("attach");
    let pane = i.run("stty -echo; while read l; do echo \"got $l\"; done; exit 5");
    let mut c = i.cmd();
    c.args(["attach", &pane]).env("TERM", "xterm-256color");
    let mut a = attached(c);
    a.send("first\r");
    a.shows("got first");
    for n in 0..10 {
        let mut change = i.cmd();
        change.args(["server", "restart"]).stdout(Stdio::null());
        let mut change = change.spawn().unwrap();
        let mut k = 0;
        while change.try_wait().unwrap().is_none() {
            k += 1;
            a.send(&format!("{n}.{k}\r"));
            a.pump(Duration::from_millis(5));
        }
        assert!(change.wait().unwrap().success());
        a.send(&format!("last {n}\r"));
        a.shows(&format!("got last {n}"));
        let want: Vec<String> = (1..=k).map(|k| format!("got {n}.{k}")).collect();
        let text = i.text(&pane, true);
        let round = format!("got {n}.");
        let got: Vec<&str> = text.lines().filter(|l| l.starts_with(&round)).collect();
        assert_eq!(got, want);
        assert_eq!(a.term.text(false, None).trim_end(), i.text(&pane, false));
    }
    a.send("\x04");
    // The exit code of the program in the pane.
    assert_eq!(a.ended(Duration::from_secs(20)).code(), Some(5));
}

/// From another computer: the connection ends with the old program, and `lb` finds the new one.
#[test]
fn it_works_over_the_web_port() {
    over_the_web_port(Installed::new("web"));
}

/// `lb` remembers the certificate that it saw first, and refuses any other.
#[test]
fn it_works_over_tls_with_the_same_certificate() {
    let i = Installed::with("tls", real::ladybirdd(), &["--tls"], &[]);
    assert!(i.web()[1].starts_with("wss:"));
    over_the_web_port(i);
}

fn over_the_web_port(i: Installed) {
    let stop = i.dir.join("stop");
    let pane = i.run(&counts(&stop));
    let web = i.web();
    for _ in 0..3 {
        let o = i
            .cmd()
            .args(&web)
            .args(["server", "restart"])
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", stderr(&o));
        let said = stdout(&o);
        assert!(
            said.contains("started again; 1 pane went on after "),
            "{said}"
        );
    }
    assert_eq!(i.web(), web, "the same address and token");
    std::fs::write(stop, "").unwrap();
    i.until("the end of the numbers", || {
        i.text(&pane, false).contains("end")
    });
    counted(&i.text(&pane, true));
}

/// The new program ends while it takes over. The old one goes on with everything, and `lb` says so, also when it has lost
/// its connection by that.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "faults are in debug builds only")]
fn a_change_that_fails_halfway_is_told() {
    let env = [("LADYBIRDD_FAULT", "panes:crash")];
    let i = Installed::with("halfway", real::ladybirdd(), &[], &env);
    let stop = i.dir.join("stop");
    let pane = i.run(&counts(&stop));
    let web = i.web();
    for way in [&[][..], &web[..]] {
        let o = i.cmd().args(way).args(["server", "restart"]).output();
        let o = o.unwrap();
        assert_eq!(o.status.code(), Some(1), "{}", stdout(&o));
        let want = format!("so version {} goes on", lb_proto::VERSION);
        assert!(stderr(&o).contains(&want), "{}", stderr(&o));
    }
    let info = i.call("server.info", json!({}));
    assert_eq!(info["last_restart"]["number"], 2);
    std::fs::write(stop, "").unwrap();
    i.until("the end of the numbers", || {
        i.text(&pane, false).contains("end")
    });
    counted(&i.text(&pane, true));
}

/// With the real older programs, as `two_versions.rs` gets them (`LB_OLD_BINS`): a server from before says that it cannot
/// be replaced and loses nothing by the question, an older program is no successor, and an older `lb` notices nothing when
/// the server is replaced.
#[test]
#[ignore = "needs LB_OLD_BINS"]
fn real_older_programs_and_a_change_of_servers() {
    let dir = PathBuf::from(std::env::var_os("LB_OLD_BINS").expect("LB_OLD_BINS=DIR"));
    let olds = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap());
    let mut tried = 0;
    for old in olds.filter(|e| e.path().join("ladybirdd").exists()) {
        tried += 1;
        let version = old.file_name().into_string().unwrap();
        let (lb, ladybirdd) = (old.path().join("lb"), old.path().join("ladybirdd"));
        an_older_server(&version, &ladybirdd);
        // The released program of this very version is not older: it may take over.
        if version != lb_proto::VERSION {
            an_older_successor(&version, &ladybirdd);
        }
        older_clients(&version, &lb);
    }
    assert!(tried > 0, "no VERSION/ladybirdd in LB_OLD_BINS");
}

fn an_older_server(version: &str, ladybirdd: &Path) {
    let mut i = Installed::with("older", ladybirdd, &[], &[]);
    let info = i.call("server.info", json!({}));
    assert_eq!(info["version"], version);
    let pane = i.run("echo before; read x; echo got $x; read x; exit 7");
    i.until("the program", || i.text(&pane, false).contains("before"));
    i.update();
    if info["hands_over"] == true {
        // From 2.0 on it can.
        let r = i.json(&["server", "restart"]);
        assert_eq!((&r["before"], &r["panes"]), (&json!(version), &json!(1)));
        i.lb(&["send", &pane, "", "--enter"]);
        i.lb(&["send", &pane, "", "--enter"]);
        assert_eq!(i.lb(&["wait", &pane]).status.code(), Some(7));
        return;
    }
    let o = i.lb(&["server", "restart"]);
    assert_eq!(o.status.code(), Some(1), "{version}: {}", stdout(&o));
    let said = stderr(&o);
    for want in [version, "cannot be replaced", "lb kill-server"] {
        assert!(said.contains(want), "{version}: {said}");
    }
    // Asked directly, it does not know the word.
    let o = i.lb(&["call", "server.restart", "{}"]);
    assert!(!o.status.success(), "{version}: {}", stdout(&o));
    i.lb(&["send", &pane, "words", "--enter"]);
    i.until("the program", || i.text(&pane, false).contains("got words"));
    assert_eq!(i.call("server.info", json!({}))["pid"], info["pid"]);
    // What it says there: the new server starts with everything but the programs.
    assert!(i.lb(&["kill-server", "--force"]).status.success());
    i.server.wait().unwrap();
    i.server = Installed::serve(&i.dir, &[], &[]);
    i.is_there();
    let now = i.call("server.info", json!({}));
    assert_eq!(now["version"], lb_proto::VERSION);
    let text = i.text(&pane, true);
    assert!(text.contains("got words"), "{version}: {text}");
    assert!(i.lb(&["server", "restart"]).status.success(), "{version}");
}

fn an_older_successor(version: &str, ladybirdd: &Path) {
    let i = Installed::new("successor");
    let pane = i.run("echo before; read x; exit 7");
    let info = i.call("server.info", json!({}));
    let o = i.lb(&[
        "server",
        "restart",
        "--program",
        ladybirdd.to_str().unwrap(),
    ]);
    assert_eq!(o.status.code(), Some(1), "{version}: {}", stdout(&o));
    let now = i.call("server.info", json!({}));
    assert_eq!(
        (&now["pid"], &now["version"]),
        (&info["pid"], &info["version"])
    );
    assert!(now["last_restart"].is_null(), "{version}: {now}");
    i.lb(&["send", &pane, "", "--enter"]);
    assert_eq!(i.lb(&["wait", &pane]).status.code(), Some(7), "{version}");
}

fn older_clients(version: &str, lb: &Path) {
    let i = Installed::new("clients");
    let old = |args: &[&str]| {
        let mut c = Command::new(lb);
        c.arg("--home").arg(i.dir.join("home")).args(args);
        c.env("LADYBIRD_NO_AUTOSTART", "1")
            .env("LADYBIRD_NO_OSASCRIPT", "1")
            .env("HOME", i.dir.join("user"))
            .env("TERM", "xterm-256color");
        for k in ["HOME", "PANE", "SERVER", "TOKEN"] {
            c.env_remove(format!("LADYBIRD_{k}"));
        }
        c
    };
    let pane = i.run("stty -echo; while read l; do echo \"got $l\"; done; exit 5");
    let mut wait = old(&["wait", &pane]);
    wait.stdin(Stdio::null()).stdout(Stdio::piped());
    let wait = wait.stderr(Stdio::piped()).spawn().unwrap();
    let mut a = attached(old(&["attach", &pane]));
    a.send("first\r");
    a.shows("got first");
    for n in 0..5 {
        assert!(i.lb(&["server", "restart"]).status.success(), "{version}");
        a.send(&format!("{n}\r"));
        a.shows(&format!("got {n}"));
    }
    assert_eq!(a.term.text(false, None).trim_end(), i.text(&pane, false));
    a.send("\x04");
    let o = done(wait);
    assert_eq!(o.status.code(), Some(5), "{version}: {}", stderr(&o));
}

#[test]
fn a_server_that_does_not_run_is_not_started() {
    let i = Installed::new("none");
    assert!(i.lb(&["kill-server"]).status.success());
    let o = i.lb(&["server", "restart"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(stderr(&o).contains("not running"), "{}", stderr(&o));
    assert!(!i.dir.join("home/server.json").exists());
}
