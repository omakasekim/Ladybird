//! Two versions of client and server at once: after an upgrade the running server stays the old one
//! until it is restarted, and another computer has the version it has.
//!
//! - Always: what real older servers answered to random requests (`fixtures/protocol-*.json`) is
//!   asked again, and requests and answers are damaged on the way.
//! - With the real old programs, `LB_OLD_BINS=DIR` holding `VERSION/{lb,ladybirdd}`:
//!   `LB_OLD_BINS=… cargo test -p lb_cli --test two_versions -- --ignored real_`. `LB_RECORD=1`
//!   writes the fixtures anew, `LB_FUZZ_SEEDS=N` tries more sequences.
#![cfg(unix)]

mod common;

use common::Server;
use lb_common::testdir;
use lb_proto::frame::{FRAME_BINARY, FRAME_JSON, decode_frame, encode_frame};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

#[test]
#[ignore]
fn __serve() {
    common::serve_if_asked()
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }
    fn pick<'a, T: ?Sized>(&mut self, of: &[&'a T]) -> &'a T {
        of[self.below(of.len())]
    }
}

// ------------------------------------------------------------------ a raw client

struct Raw {
    s: UnixStream,
    buf: Vec<u8>,
    id: u64,
}

impl Raw {
    fn connect(home: &Path) -> Raw {
        let s = UnixStream::connect(home.join("ladybird.sock")).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        Raw {
            s,
            buf: Vec::new(),
            id: 0,
        }
    }

    fn call(&mut self, method: &str, params: &Value) -> Result<Value, String> {
        self.id += 1;
        let req = json!({ "id": self.id, "method": method, "params": params });
        let mut out = Vec::new();
        encode_frame(FRAME_JSON, req.to_string().as_bytes(), &mut out);
        self.s.write_all(&out).unwrap();
        loop {
            while let Some((kind, payload, used)) = decode_frame(&self.buf).unwrap() {
                let v = (kind == FRAME_JSON)
                    .then(|| serde_json::from_slice::<Value>(payload).unwrap())
                    .filter(|v| v["id"] == self.id);
                self.buf.drain(..used);
                if let Some(mut v) = v {
                    return match v.get("error").filter(|e| !e.is_null()) {
                        Some(e) => Err(e["code"].as_str().unwrap_or("?").to_string()),
                        None => Ok(v["result"].take()),
                    };
                }
            }
            let mut b = [0; 65536];
            let n = self
                .s
                .read(&mut b)
                .unwrap_or_else(|e| panic!("no answer to {req}: {e}"));
            assert!(n > 0, "the server hung up on {req}");
            self.buf.extend_from_slice(&b[..n]);
        }
    }
}

// ------------------------------------------------------------------ random requests

/// Not asked: they stop the server, touch the clipboard or the screen, or run code from here.
const LEFT_OUT: &[&str] = &[
    "server.stop",
    "server.restart",
    "clipboard.set",
    "notify",
    "lua.exec",
    "action.run",
];

fn requests(methods: &[Value], seed: u64, n: usize) -> Vec<(String, Value)> {
    let mut r = Rng(seed);
    let mut out = vec![
        (
            "session.create".to_string(),
            json!({ "name": "one", "command": ["/bin/cat"] }),
        ),
        (
            "run".to_string(),
            json!({ "command": ["/bin/cat"], "label": "lab" }),
        ),
    ];
    while out.len() < n {
        let m = &methods[r.below(methods.len())];
        let name = m["name"].as_str().unwrap();
        if LEFT_OUT.contains(&name) {
            continue;
        }
        let mut p = Map::new();
        for (k, spec) in m["params"].as_object().into_iter().flatten() {
            let (key, optional) = match k.strip_suffix('?') {
                Some(k) => (k, true),
                None => (k.as_str(), false),
            };
            if key == "..." || (optional && !r.one_in(3)) || r.one_in(25) {
                continue;
            }
            p.insert(key.into(), value(&mut r, key, spec.as_str().unwrap_or("")));
        }
        if name == "wait" {
            p.insert("timeout_s".into(), json!(0.05));
        }
        if ["session.create", "tab.create", "pane.split", "run"].contains(&name) {
            p.insert("command".into(), json!(["/bin/cat"]));
        }
        if r.one_in(10) {
            p.insert("from_the_future".into(), json!({ "a": [1] }));
        }
        out.push((name.into(), Value::Object(p)));
    }
    out
}

fn value(r: &mut Rng, key: &str, spec: &str) -> Value {
    if r.one_in(12) {
        return [
            Value::Null,
            json!(-1),
            json!(1e300),
            json!(u64::MAX),
            json!(""),
            json!("\u{0}\u{1b}[2J"),
            json!("한글 \u{202e}"),
            json!([]),
            json!({ "x": 1 }),
            json!(true),
        ][r.below(10)]
        .clone();
    }
    match key {
        "target" | "pane" | "focus" => json!(r.pick(&["p1", "p2", "p3", "p5", "p8", "lab", "p99"])),
        "session" => json!(r.pick(&["s1", "s2", "one", "s9"])),
        "tab" => json!(r.pick(&["t1", "t2", "t3", "t9"])),
        "cwd" => json!(r.pick(&["/tmp", "/", "/no/such"])),
        // Port 1 is never open.
        "port" => json!(1),
        "cols" => json!(r.pick(&[&80, &120, &1, &70000])),
        "rows" => json!(r.pick(&[&24, &40, &1, &70000])),
        "ratios" => json!([0.3, 0.7]),
        "path" => json!([]),
        "command" => json!(["/bin/cat"]),
        _ if spec.contains('|') && !spec.contains("null") && !spec.contains("[string]") => {
            let all: Vec<&str> = spec.split([' ', '(']).next().unwrap().split('|').collect();
            json!(r.pick(&all).trim_matches('"'))
        }
        _ if spec.starts_with("bool") => json!(r.one_in(2)),
        _ if spec.starts_with("int") || spec.starts_with("num") || spec.starts_with("u") => {
            json!(r.below(20))
        }
        _ if spec.starts_with("float") => json!(0.25),
        _ if spec.starts_with("base64") => json!("aGkK"),
        _ if spec.starts_with('[') => json!(["p1", "pane.status"]),
        _ => json!(r.pick(&["lab", "two", "x", "a.b"])),
    }
}

/// What came back, without what differs from run to run.
fn outcome(res: &Result<Value, String>) -> Value {
    match res {
        Ok(v) => json!({ "ok": v.as_object().map(|o| o.keys().collect::<Vec<_>>()) }),
        Err(code) => json!({ "error": code }),
    }
}

/// Where everything is at the end.
fn arrangement(c: &mut Raw) -> Value {
    let mut st = c.call("state.get", &json!({})).unwrap();
    let mut sessions = st["sessions"].take();
    for s in sessions.as_array_mut().unwrap() {
        s.as_object_mut().unwrap().remove("created_at");
        for t in s["tabs"].as_array_mut().unwrap() {
            round(&mut t["layout"]);
        }
    }
    let panes: Map<String, Value> = st["panes"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(id, p)| (id.clone(), json!([p["label"], p["cols"], p["rows"]])))
        .collect();
    json!({ "sessions": sessions, "panes": panes })
}

/// Ratios are floats that go through text.
fn round(v: &mut Value) {
    match v {
        Value::Number(n) if n.is_f64() => {
            *v = json!((n.as_f64().unwrap() * 1000.0).round() / 1000.0);
        }
        Value::Array(a) => a.iter_mut().for_each(round),
        Value::Object(o) => o.values_mut().for_each(round),
        _ => {}
    }
}

/// The differences between an older server's outcome and this one's that would break its clients.
fn breaks(method: &str, old: &Value, new: &Value) -> Option<String> {
    let keys = |v: &Value| -> Option<BTreeSet<String>> {
        Some(
            v.get("ok")?
                .as_array()?
                .iter()
                .map(|k| k.as_str().unwrap().to_string())
                .collect(),
        )
    };
    match (old.get("error"), new.get("error")) {
        (Some(a), Some(b)) if a == b => None,
        (None, None) => {
            let missing: Vec<String> = match (keys(old), keys(new)) {
                (Some(a), Some(b)) => a.difference(&b).cloned().collect(),
                (None, None) => return None,
                _ => return Some(format!("{method}: another kind of answer: {old} {new}")),
            };
            (!missing.is_empty()).then(|| format!("{method}: no {missing:?} any more"))
        }
        _ => Some(format!("{method}: was {old}, is {new}")),
    }
}

/// Ask everything in `asked` and compare with what was answered then.
fn replay(home: &Path, version: &str, doc: &Value) {
    let mut c = Raw::connect(home);
    let mut wrong = Vec::new();
    for (i, e) in doc["asked"].as_array().unwrap().iter().enumerate() {
        let method = e[0].as_str().unwrap();
        let new = outcome(&c.call(method, &e[1]));
        if let Some(w) = breaks(method, &e[2], &new) {
            wrong.push(format!("{i}: {w}\n    {}", e[1]));
        }
    }
    let end = arrangement(&mut c);
    if end != doc["end"] {
        wrong.push(format!(
            "the end differs:\n  was {}\n  is  {end}",
            doc["end"]
        ));
    }
    assert!(
        wrong.is_empty(),
        "{} of {version}'s answers changed:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

fn fixture(version: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(format!("protocol-{version}.json"))
}

/// Clients of an older version get from this server what theirs gave them.
#[test]
fn older_clients_get_the_answers_they_know() {
    for version in ["0.6.0", "0.7.1", "0.8.0"] {
        let doc: Value = serde_json::from_slice(&std::fs::read(fixture(version)).unwrap()).unwrap();
        let s = Server::start(&format!("tv{}", version.replace('.', "")));
        replay(&s.home, version, &doc);
    }
}

// ------------------------------------------------------------------ the real old programs

struct Old {
    version: String,
    dir: PathBuf,
}

fn olds() -> Vec<Old> {
    let dir = PathBuf::from(std::env::var_os("LB_OLD_BINS").expect("LB_OLD_BINS=DIR"));
    let mut v: Vec<Old> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap())
        .filter(|e| e.path().join("ladybirdd").exists())
        .map(|e| Old {
            version: e.file_name().into_string().unwrap(),
            dir: e.path(),
        })
        .collect();
    v.sort_by(|a, b| a.version.cmp(&b.version));
    assert!(!v.is_empty(), "no VERSION/ladybirdd in LB_OLD_BINS");
    v
}

struct OldServer {
    child: Child,
    home: PathBuf,
}

impl OldServer {
    fn start(old: &Old, name: &str) -> OldServer {
        let home = testdir::short_root().join(format!("lbc-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join("user")).unwrap();
        let child = Command::new(old.dir.join("ladybirdd"))
            .args(["--port", "0"])
            .env("LADYBIRD_HOME", &home)
            .env("HOME", home.join("user"))
            .env("SHELL", "/bin/zsh")
            .env("LADYBIRD_NO_OSASCRIPT", "1")
            .env_remove("LADYBIRD_PANE")
            .env_remove("LADYBIRD_SERVER")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let t = Instant::now();
        while UnixStream::connect(home.join("ladybird.sock")).is_err() {
            assert!(t.elapsed() < Duration::from_secs(15), "{}", old.version);
            std::thread::sleep(Duration::from_millis(20));
        }
        OldServer { child, home }
    }
}

impl Drop for OldServer {
    fn drop(&mut self) {
        // SAFETY: a signal to a child that was not waited for yet.
        unsafe { libc::kill(self.child.id() as i32, libc::SIGTERM) };
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(5) && matches!(self.child.try_wait(), Ok(None)) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        testdir::remove(&self.home);
    }
}

fn seeds() -> u64 {
    std::env::var("LB_FUZZ_SEEDS").map_or(3, |s| s.parse().unwrap())
}

#[test]
#[ignore = "needs LB_OLD_BINS"]
fn real_old_servers_and_this_one_answer_alike() {
    let mut asked = 0;
    for old in olds() {
        for seed in 1..=seeds() {
            let s = OldServer::start(&old, "tvold");
            let mut c = Raw::connect(&s.home);
            let list = c.call("api.list", &json!({})).unwrap();
            let all = requests(list["methods"].as_array().unwrap(), seed * 7919, 300);
            let done: Vec<Value> = all
                .into_iter()
                .map(|(m, p)| {
                    let o = outcome(&c.call(&m, &p));
                    json!([m, p, o])
                })
                .collect();
            asked += done.len();
            let doc = json!({ "version": old.version, "asked": done, "end": arrangement(&mut c) });
            drop(s);
            if seed == 1 && std::env::var_os("LB_RECORD").is_some() {
                std::fs::write(fixture(&old.version), format!("{doc}\n")).unwrap();
            }
            let new = Server::start("tvnew");
            replay(&new.home, &format!("{} (seed {seed})", old.version), &doc);
        }
    }
    eprintln!("{asked} requests");
}

/// Everyday commands. The state they work on is the same for every pair.
const COMMANDS: &[&[&str]] = &[
    &[
        "run",
        "--label",
        "job",
        "--",
        "/bin/sh",
        "-c",
        "echo hello; exec cat",
    ],
    &["ls"],
    &["ls", "--json"],
    &["split", "job", "--right"],
    &["send", "job", "typed\\r"],
    &["capture", "job"],
    &["capture", "gone"],
    &["label", "p2", "two"],
    &["zoom", "two"],
    &["focus", "two"],
    &["status", "waiting", "--pane", "job", "--reason", "asks"],
    &["attention"],
    &["agent", "ls", "--all"],
    &[
        "agent",
        "wait",
        "job",
        "--state",
        "waiting",
        "--timeout",
        "5",
    ],
    &["new", "second"],
    &["tab", "--session", "second"],
    &["layout", "save", "mine"],
    &["layout", "ls"],
    &["layout", "show", "mine"],
    &["tree"],
    &["share", "create", "--session", "second"],
    &["share", "ls"],
    &["history", "x"],
    &["search", "hello"],
    &["blocks", "job"],
    &["server", "status"],
    &["api"],
    &["wait", "job", "--timeout", "1"],
    &["restart", "job"],
    &["close", "two"],
    &["kill-session", "second"],
    &["call", "no.such"],
];

fn run_all(lb: &Path, home: &Path) -> Vec<(Option<i32>, Output)> {
    COMMANDS
        .iter()
        .map(|args| {
            let mut c = Command::new(lb);
            c.arg("--home")
                .arg(home)
                .args(*args)
                .env("HOME", home.join("user"))
                .env("LADYBIRD_HOME", home)
                .env("LADYBIRD_NO_AUTOSTART", "1")
                .env("LADYBIRD_NO_OSASCRIPT", "1")
                .env_remove("LADYBIRD_PANE")
                .env_remove("LADYBIRD_SERVER");
            let out = within(&mut c, 20);
            (out.status.code(), out)
        })
        .collect()
}

/// Run to the end; a command that hangs is an error.
fn within(c: &mut Command, secs: u64) -> Output {
    let mut child = c
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let (mut o, mut e) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
    let read = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = o.read_to_end(&mut b);
        b
    });
    let read_err = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = e.read_to_end(&mut b);
        b
    });
    let t = Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break s;
        }
        if t.elapsed() > Duration::from_secs(secs) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("{c:?} hangs");
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    Output {
        status,
        stdout: read.join().unwrap(),
        stderr: read_err.join().unwrap(),
    }
}

#[test]
#[ignore = "needs LB_OLD_BINS"]
fn real_old_and_new_programs_work_together() {
    let new_lb = Path::new(env!("CARGO_BIN_EXE_lb"));
    let mut wrong = Vec::new();
    for old in olds() {
        let old_lb = old.dir.join("lb");
        let alone = OldServer::start(&old, "tvo");
        let want = run_all(&old_lb, &alone.home);
        drop(alone);
        let new_server = Server::start("tvn");
        let old_server = OldServer::start(&old, "tvm");
        for (who, got) in [
            ("old lb, new server", run_all(&old_lb, &new_server.home)),
            ("new lb, old server", run_all(new_lb, &old_server.home)),
        ] {
            for ((args, (want, _)), (code, out)) in COMMANDS.iter().zip(&want).zip(got) {
                let err = String::from_utf8_lossy(&out.stderr);
                // A command the old side does not have at all says what to do.
                let told = err.contains("Restart it to upgrade");
                if (*want != code && !told) || err.contains("panicked") {
                    wrong.push(format!(
                        "{} {who}: {args:?}: {want:?} {code:?} {err}",
                        old.version
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

// ------------------------------------------------------------------ damage on the way

/// What happens to the server's frames on their way to `lb`.
#[derive(Clone, Copy, PartialEq)]
enum Way {
    /// What a later version may add: fields, events, kinds of binary frames.
    Later,
    /// Anything at all.
    Damaged(u64),
}

fn change(v: &mut Value, way: Way, r: &mut Rng) {
    match v {
        Value::Object(o) => {
            for x in o.values_mut() {
                change(x, way, r);
            }
            if way == Way::Later {
                // Not a record but a table by pane: a new key would be a pane.
                if o.contains_key("p1") {
                    return;
                }
                o.insert("from_the_future".into(), json!([{ "deep": null }]));
            } else if r.one_in(6)
                && let Some(k) = o.keys().nth(r.below(o.len().max(1))).cloned()
            {
                if r.one_in(2) {
                    o.remove(&k);
                } else {
                    o.insert(k, damage(r));
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|x| change(x, way, r)),
        x if way != Way::Later && r.one_in(12) => *x = damage(r),
        _ => {}
    }
}

fn damage(r: &mut Rng) -> Value {
    [
        Value::Null,
        json!(-7),
        json!(1e308),
        json!(u64::MAX),
        json!("\u{1b}]0;x\u{7}"),
        json!("p99999999999999"),
        json!([[[]]]),
        json!({}),
        json!(false),
    ][r.below(9)]
    .clone()
}

/// A home that is gone afterwards, also when the test fails.
struct ProxyHome(PathBuf);

impl Drop for ProxyHome {
    fn drop(&mut self) {
        testdir::remove(&self.0);
    }
}

/// A socket in a home of its own whose traffic goes to the server in `real`.
fn proxy(real: &Path, way: Way) -> ProxyHome {
    let home = PathBuf::from(format!("{}-w", real.display()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join("user")).unwrap();
    let l = UnixListener::bind(home.join("ladybird.sock")).unwrap();
    std::fs::copy(real.join("server.json"), home.join("server.json")).unwrap();
    let real = real.join("ladybird.sock");
    std::thread::spawn(move || {
        for (n, c) in (1..).zip(l.incoming()) {
            let (Ok(mut client), Ok(mut server)) = (c, UnixStream::connect(&real)) else {
                return;
            };
            let (mut from, mut to) = (client.try_clone().unwrap(), server.try_clone().unwrap());
            std::thread::spawn(move || {
                let _ = std::io::copy(&mut from, &mut to);
                let _ = to.shutdown(std::net::Shutdown::Write);
            });
            std::thread::spawn(move || {
                let _ = pass(&mut server, &mut client, way, n);
                let _ = client.shutdown(std::net::Shutdown::Both);
                let _ = server.shutdown(std::net::Shutdown::Both);
            });
        }
    });
    ProxyHome(home)
}

fn pass(server: &mut UnixStream, client: &mut UnixStream, way: Way, n: u64) -> std::io::Result<()> {
    let seed = match way {
        Way::Later => 1,
        Way::Damaged(s) => s,
    };
    let mut r = Rng((seed << 20) + n);
    let (mut buf, mut b) = (Vec::new(), [0; 65536]);
    loop {
        let got = server.read(&mut b)?;
        if got == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&b[..got]);
        let mut out = Vec::new();
        while let Ok(Some((kind, payload, used))) = decode_frame(&buf) {
            if kind == FRAME_JSON {
                let mut v: Value = serde_json::from_slice(payload).unwrap();
                // Which request it answers stays right, or the client waits, rightly.
                let id = v.get("id").cloned();
                change(&mut v, way, &mut r);
                if let (Some(o), Some(id)) = (v.as_object_mut(), id) {
                    o.insert("id".into(), id);
                }
                let strange = json!({ "event": "from.the.future", "data": { "x": [] } });
                encode_frame(FRAME_JSON, strange.to_string().as_bytes(), &mut out);
                encode_frame(FRAME_BINARY, &[200, 1, 0, 0, 0, 9, 9], &mut out);
                encode_frame(FRAME_BINARY, &[], &mut out);
                encode_frame(FRAME_JSON, v.to_string().as_bytes(), &mut out);
            } else {
                encode_frame(kind, payload, &mut out);
            }
            buf.drain(..used);
        }
        client.write_all(&out)?;
    }
}

const LOOKING: &[&[&str]] = &[
    &["ls"],
    &["agent", "ls", "--all"],
    &["attention"],
    &["tree"],
    &["capture", "job"],
    &["blocks", "job"],
    &["layout", "ls"],
    &["share", "ls"],
    &["search", "hello"],
    &["history"],
    &["fleet", "ls"],
    &["server", "status"],
    &["api"],
    &["wait", "job", "--timeout", "0.1"],
];

/// `user` is the home folder `~` stands for in the answers.
fn look(home: &Path, user: &Path) -> Vec<Output> {
    LOOKING
        .iter()
        .map(|args| {
            let mut c = Command::new(env!("CARGO_BIN_EXE_lb"));
            c.arg("--home")
                .arg(home)
                .args(*args)
                .env("HOME", user)
                .env("LADYBIRD_NO_AUTOSTART", "1")
                .env("NO_COLOR", "1")
                .env_remove("LADYBIRD_PANE")
                .env_remove("LADYBIRD_SERVER");
            within(&mut c, 20)
        })
        .collect()
}

fn looked_at(name: &str) -> Server {
    let s = Server::start(name);
    s.json(&[
        "run",
        "--label",
        "job",
        "--",
        "/bin/sh",
        "-c",
        "echo hello; exec cat",
    ]);
    s.until(10, "its output", || {
        s.capture("job").contains("hello").then_some(())
    });
    s
}

#[test]
fn what_a_later_server_adds_changes_nothing() {
    let s = looked_at("tvlater");
    let home = proxy(&s.home, Way::Later);
    // Ages and uptimes go on between the two.
    let still = |o: &Output| -> String {
        let t = String::from_utf8_lossy(&o.stdout).to_string();
        t.chars().filter(|c| !c.is_ascii_digit()).collect()
    };
    let (direct, later) = (look(&s.home, &s.user), look(&home.0, &s.user));
    for ((args, a), b) in LOOKING.iter().zip(direct).zip(later) {
        assert_eq!(a.status.code(), b.status.code(), "{args:?} {b:?}");
        assert_eq!(still(&a), still(&b), "{args:?}");
    }
}

#[test]
fn damaged_answers_end_in_an_error_or_an_answer() {
    let s = looked_at("tvbad");
    let rounds = std::env::var("LB_FUZZ_SEEDS").map_or(6, |s| s.parse().unwrap());
    let mut wrong = Vec::new();
    for seed in 1..=rounds {
        let home = proxy(&s.home, Way::Damaged(seed));
        for (args, out) in LOOKING.iter().zip(look(&home.0, &s.user)) {
            let err = String::from_utf8_lossy(&out.stderr);
            if out.status.code().is_none() || err.contains("panicked") {
                wrong.push(format!("seed {seed}: {args:?}: {out:?}"));
            }
            if out.stdout.contains(&0x1b) || out.stderr.contains(&0x1b) {
                wrong.push(format!(
                    "seed {seed}: {args:?} passes on an escape sequence: {out:?}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Broken frames and requests cost their sender the connection at most.
#[test]
fn damaged_requests_hurt_nobody_else() {
    let s = looked_at("tvreq");
    let mut other = Raw::connect(&s.home);
    let mut r = Rng(42);
    for _ in 0..400 {
        let req = json!({ "id": 1, "method": "pane.capture", "params": { "target": "job" } });
        let mut bytes = Vec::new();
        encode_frame(FRAME_JSON, req.to_string().as_bytes(), &mut bytes);
        encode_frame(FRAME_BINARY, &[2, 1, 0, 0, 0, b'x'], &mut bytes);
        for _ in 0..=r.below(4) {
            let i = r.below(bytes.len());
            match r.below(3) {
                0 => bytes[i] = r.next() as u8,
                1 => bytes.truncate(i.max(1)),
                _ => bytes.insert(i, r.next() as u8),
            }
        }
        let mut c = UnixStream::connect(s.home.join("ladybird.sock")).unwrap();
        // The server may hang up before everything is written.
        let _ = c.write_all(&bytes);
        drop(c);
        if r.one_in(20) {
            other.call("server.info", &json!({})).unwrap();
        }
    }
    let text = other
        .call("pane.capture", &json!({ "target": "job" }))
        .unwrap();
    assert!(text["text"].as_str().unwrap().contains("hello"));
}
