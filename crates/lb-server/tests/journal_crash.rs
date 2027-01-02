//! Crash-only persistence: `kill -9` at random points during a mutation storm always recovers a
//! prefix of the issued mutations that contains every acknowledged one.
//!
//! Seeded and headless: each home gets a few sessions, then rounds of start, pipelined renames,
//! SIGKILL after a random delay (sometimes before any mutation, sometimes with tiny compaction
//! thresholds so kills land inside compactions), restart and check.
//!
//! `LB_CRASH_ITERS` (default 24) sets the number of kill rounds; `LB_CRASH_SEED` the seed.
//! The full run for the report: `LB_CRASH_ITERS=300 cargo test -p lb_server --test journal_crash`.
#![cfg(unix)]

mod common;

use common::Home;
use lb_proto::frame::{self, FRAME_JSON};
use serde_json::{Value, json};
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

fn start(home: &Path, compact_bytes: Option<u64>) -> Child {
    let _ = std::fs::remove_file(home.join("server.json"));
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ladybirdd"));
    cmd.args(["--home", home.to_str().unwrap(), "--port", "0"])
        .env("HOME", home.join("user"))
        .env("SHELL", "/bin/sh")
        .env("LADYBIRD_NO_OSASCRIPT", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(b) = compact_bytes {
        cmd.env("LADYBIRD_JOURNAL_COMPACT_BYTES", b.to_string());
    }
    let child = cmd.spawn().unwrap();
    let t = Instant::now();
    while !home.join("server.json").exists() {
        assert!(
            t.elapsed() < Duration::from_secs(20),
            "server did not start"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    child
}

fn kill9(child: &mut Child) {
    // SAFETY: plain kill(2) on our own child's pid.
    unsafe {
        libc::kill(child.id() as i32, libc::SIGKILL);
    }
    let _ = child.wait();
}

/// Minimal pipelining client that tolerates the server dying under it.
struct Raw {
    s: UnixStream,
    buf: Vec<u8>,
}

impl Raw {
    fn connect(home: &Path) -> Raw {
        let t = Instant::now();
        loop {
            if let Ok(s) = UnixStream::connect(home.join("ladybird.sock")) {
                s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
                return Raw { s, buf: Vec::new() };
            }
            assert!(t.elapsed() < Duration::from_secs(10), "connect");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    fn send(&mut self, id: u64, method: &str, params: Value) -> bool {
        let mut out = Vec::new();
        let msg = json!({ "id": id, "method": method, "params": params }).to_string();
        frame::encode_frame(FRAME_JSON, msg.as_bytes(), &mut out);
        self.s.write_all(&out).is_ok()
    }
    /// Next JSON message with an id (events skipped); None once the server is gone.
    fn recv(&mut self) -> Option<Value> {
        loop {
            if let Ok(Some((k, p, used))) = frame::decode_frame(&self.buf) {
                let v = (k == FRAME_JSON)
                    .then(|| serde_json::from_slice::<Value>(p).ok())
                    .flatten();
                self.buf.drain(..used);
                match v {
                    Some(v) if v.get("id").is_some() => return Some(v),
                    _ => continue,
                }
            }
            let mut tmp = [0u8; 65536];
            match common::read_on(&mut self.s, &mut tmp) {
                Ok(0) | Err(_) => return None,
                Ok(n) => self.buf.extend_from_slice(&tmp[..n]),
            }
        }
    }
    fn call(&mut self, id: u64, method: &str, params: Value) -> Value {
        assert!(self.send(id, method, params.clone()), "send {method}");
        let v = self.recv().expect("server gone");
        assert_eq!(v["id"], id);
        assert!(v.get("error").is_none(), "{method} {params}: {v}");
        v["result"].clone()
    }
}

/// The watched part of the model: (session id → name, tab id → title).
type View = Vec<(String, String)>;

fn view(state: &Value) -> View {
    let mut v = Vec::new();
    for s in state["sessions"].as_array().unwrap() {
        v.push((
            s["id"].as_str().unwrap().to_string(),
            s["name"].as_str().unwrap().to_string(),
        ));
        for t in s["tabs"].as_array().unwrap() {
            v.push((
                t["id"].as_str().unwrap().to_string(),
                t["title"].as_str().unwrap().to_string(),
            ));
        }
    }
    v
}

/// One mutation: rename key `k` to `val`.
fn apply(v: &mut View, k: usize, val: &str) {
    v[k].1 = val.to_string();
}

fn request(v: &View, k: usize, val: &str) -> (&'static str, Value) {
    let id = &v[k].0;
    if id.starts_with('s') {
        ("session.rename", json!({ "session": id, "name": val }))
    } else {
        ("tab.rename", json!({ "tab": id, "title": val }))
    }
}

#[test]
fn kill9_during_mutation_storm_recovers_an_acknowledged_prefix() {
    let iters: usize = std::env::var("LB_CRASH_ITERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(24);
    let seed: u64 = std::env::var("LB_CRASH_SEED")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0x1adb_19d5_eed5);
    let mut rng = Rng(seed | 1);
    let rounds_per_home = 8;
    let mut done = 0usize;
    let (mut total_acked, mut total_lost_unacked, mut total_kept_unacked) = (0u64, 0u64, 0u64);
    let mut compact_rounds = 0;
    let started = Instant::now();
    while done < iters {
        let home = Home::new("jcrash");
        let compact = if rng.below(2) == 0 {
            Some(256 + rng.below(4096))
        } else {
            None
        };
        if compact.is_some() {
            compact_rounds += 1;
        }
        // Set up: 3 sessions, one tab each.
        let mut child = start(&home.dir, compact);
        let mut c = Raw::connect(&home.dir);
        let mut id = 0u64;
        for i in 0..3 {
            id += 1;
            c.call(id, "session.create", json!({ "name": format!("init{i}") }));
        }
        id += 1;
        let mut truth = view(&c.call(id, "state.get", json!({})));
        assert_eq!(truth.len(), 6);
        drop(c);
        // A graceful stop makes the setup durable, so round one starts from it.
        let mut cc = Raw::connect(&home.dir);
        let _ = cc.send(1, "server.stop", json!({}));
        let _ = child.wait();
        let mut counter = 0u64;
        for _ in 0..rounds_per_home {
            if done >= iters {
                break;
            }
            done += 1;
            let mut child = start(&home.dir, compact);
            let mut c = Raw::connect(&home.dir);
            let mut nid = 1_000_000u64;
            nid += 1;
            let got = view(&c.call(nid, "state.get", json!({})));
            assert_eq!(
                got, truth,
                "round {done}: recovered state differs from expected"
            );

            // Storm: pipelined renames, killed after a random delay.
            let window = 1 + rng.below(8) as usize;
            let delay = match rng.below(10) {
                0 => Duration::ZERO,
                _ => Duration::from_millis(rng.below(150)),
            };
            let pid = child.id() as i32;
            let killer = std::thread::spawn(move || {
                std::thread::sleep(delay);
                // SAFETY: kill(2) on our own child's pid.
                unsafe {
                    libc::kill(pid, libc::SIGKILL);
                }
            });
            let mut issued: Vec<(usize, String)> = Vec::new();
            let mut acked = 0usize;
            let mut outstanding = 0usize;
            let mut alive = true;
            while alive {
                while outstanding < window {
                    let k = rng.below(truth.len() as u64) as usize;
                    counter += 1;
                    let val = format!("v{counter}");
                    let (m, p) = request(&truth, k, &val); // ids never change
                    nid += 1;
                    if !c.send(nid, m, p) {
                        alive = false;
                        break;
                    }
                    issued.push((k, val));
                    outstanding += 1;
                }
                if !alive {
                    break;
                }
                match c.recv() {
                    Some(v) => {
                        assert!(v.get("error").is_none(), "{v}");
                        acked += 1;
                        outstanding -= 1;
                    }
                    None => alive = false,
                }
            }
            killer.join().unwrap();
            kill9(&mut child);

            // Restart and find which prefix survived.
            let mut child = start(&home.dir, compact);
            let mut c = Raw::connect(&home.dir);
            let got = view(&c.call(1, "state.get", json!({})));
            let mut cur = truth.clone();
            for (k, v) in &issued[..acked] {
                apply(&mut cur, *k, v);
            }
            let mut matched = None;
            for m in acked..=issued.len() {
                if m > acked {
                    let (k, v) = &issued[m - 1];
                    apply(&mut cur, *k, v);
                }
                if cur == got {
                    matched = Some(m);
                    break;
                }
            }
            let Some(m) = matched else {
                panic!(
                    "round {done} (seed {seed}, compact {compact:?}): recovered state is not a \
                     prefix with all {acked} acknowledged of {} issued mutations:\n got {got:?}\n",
                    issued.len()
                );
            };
            total_acked += acked as u64;
            total_kept_unacked += (m - acked) as u64;
            total_lost_unacked += (issued.len() - m) as u64;
            truth = got;
            drop(c);
            kill9(&mut child);
        }
    }
    eprintln!(
        "journal_crash: {done} kill rounds in {:.1}s (seed {seed}, {compact_rounds} homes with tiny \
         compaction): {total_acked} acknowledged mutations all kept; unacknowledged: \
         {total_kept_unacked} kept, {total_lost_unacked} lost",
        started.elapsed().as_secs_f64()
    );
}

/// A v0.2 home (state.json without `journal_gen`, no journal) restores, and is migrated on start.
#[test]
fn legacy_state_json_is_migrated() {
    let home = Home::new("jlegacy");
    let mut child = start(&home.dir, None);
    let mut c = Raw::connect(&home.dir);
    c.call(1, "session.create", json!({ "name": "old-home" }));
    let _ = c.send(2, "server.stop", json!({}));
    let _ = child.wait();
    let p = home.dir.join("state.json");
    let mut v: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
    v.as_object_mut().unwrap().remove("journal_gen");
    std::fs::write(&p, serde_json::to_vec_pretty(&v).unwrap()).unwrap();
    let _ = std::fs::remove_file(home.dir.join("state.journal"));

    let mut child = start(&home.dir, None);
    let mut c = Raw::connect(&home.dir);
    let st = c.call(1, "state.get", json!({}));
    assert_eq!(st["sessions"][0]["name"], "old-home");
    // The first commit after restore compacts: a generation and a fresh journal appear.
    let t = Instant::now();
    loop {
        let v: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        if v["journal_gen"].as_u64().is_some_and(|g| g >= 1)
            && home.dir.join("state.journal").exists()
        {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(10), "not migrated: {v}");
        std::thread::sleep(Duration::from_millis(20));
    }
    kill9(&mut child);
}
