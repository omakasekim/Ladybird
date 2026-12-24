//! A server that runs for a long time: the same day over and over, with everything a day has
//! (sessions, splits, output, closing, clients that come and go, shares, settings, a crash). What
//! the server holds afterwards may not depend on how many days there were.
//!
//! The suite runs a short one. A long one: `LADYBIRD_SOAK_DAYS=2000 cargo test -p lb_server --test
//! soak -- --nocapture`, which prints a line every tenth of the way. With `fixtures/clock.c` loaded
//! (macOS) and `LB_CLOCK_FILE` set, the server's clock goes on by 24 hours after every day.
#![cfg(any(target_os = "macos", target_os = "linux"))]

mod common;

use common::{Client, Home, Server, open_files, rss_kb};
use serde_json::{Value, json};
use std::path::Path;
use std::time::{Duration, Instant};

fn days(short: usize) -> usize {
    std::env::var("LADYBIRD_SOAK_DAYS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(short)
}

/// What must not grow.
#[derive(Clone, Copy, Debug)]
struct Held {
    files: usize,
    rss_mib: u64,
    /// Everything in the home.
    disk_kib: u64,
    scrollbacks: usize,
}

fn dir_bytes(d: &Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(d) else {
        return 0;
    };
    rd.flatten()
        .map(|e| match e.metadata() {
            Ok(m) if m.is_dir() => dir_bytes(&e.path()),
            Ok(m) => m.len(),
            Err(_) => 0,
        })
        .sum()
}

fn held(s: &Server) -> Held {
    Held {
        files: open_files(s.pid()),
        rss_mib: rss_kb(s.pid()) / 1024,
        disk_kib: dir_bytes(&s.home) / 1024,
        scrollbacks: std::fs::read_dir(s.home.join("scrollback")).map_or(0, |d| d.count()),
    }
}

fn id(v: &Value) -> String {
    v["pane"]["id"].as_str().unwrap().to_string()
}

/// One day: opens and uses a lot, closes all of it again.
fn day(s: &Server, n: usize) {
    let mut c = s.client();
    let name = format!("day {n}");
    let main = id(&c.call(
        "session.create",
        json!({ "name": name, "command": ["/bin/sh", "-c", "exec cat"] }),
    ));
    let noisy = "i=0; while [ $i -lt 400 ]; do printf '\\033[3%dmline %d 한글\\033[0m\\n' $((i % 8)) $i; \
                 i=$((i + 1)); done; echo finished";
    let mut panes = vec![main.clone()];
    for i in 0..3 {
        let r = c.call(
            "run",
            json!({ "command": ["/bin/sh", "-c", noisy], "label": format!("d{n}-{i}") }),
        );
        panes.push(id(&r));
    }
    let r = c.call(
        "pane.split",
        json!({ "target": main, "direction": "right" }),
    );
    panes.push(id(&r));

    // Clients that look, resize, type and leave without a word.
    for i in 0..4 {
        let mut guest: Client = s.client();
        guest.call("events.subscribe", json!({}));
        guest.call("pane.attach", json!({ "target": panes[1 + i % 3] }));
        guest.call("pane.attach", json!({ "target": main }));
        guest.call(
            "pane.resize",
            json!({ "target": main, "cols": 60 + i * 20, "rows": 20 + i }),
        );
        guest.call("pane.input", json!({ "target": main, "data": "hello\n" }));
    }
    for p in &panes[1..4] {
        let w = c.call(
            "wait",
            json!({ "target": p, "until": "exit", "timeout_s": 60 }),
        );
        assert_eq!(w["exit_code"], 0, "day {n}: {w}");
        let t = c.call("pane.capture", json!({ "target": p, "scrollback": true }));
        let t = t["text"].as_str().unwrap();
        assert!(
            t.contains("line 0 ") && t.contains("finished"),
            "day {n}: {t}"
        );
    }
    let share = c.call("share.create", json!({ "pane": main, "expires_s": 3600 }));
    let share = share["share"]["id"].as_str().or(share["id"].as_str());
    c.call("share.revoke", json!({ "id": share.unwrap() }));
    c.call(
        "config.set",
        json!({ "key": "font.size", "value": 12 + n % 5 }),
    );
    c.call("session.kill", json!({ "session": name }));
}

#[test]
fn many_days_leave_nothing_behind() {
    let h = Home::new("soak");
    // Closed panes are kept for a while to be brought back; here they go at once.
    std::fs::write(
        h.dir.join("init.lua"),
        "ladybird.set { undo_close_s = 0, history = { retention_days = 30 } }\n",
    )
    .unwrap();
    let mut s = Server::start(&h);
    let keep = s.client().call(
        "session.create",
        json!({ "name": "stays", "command": ["/bin/sh", "-c", "echo I stay; exec cat"] }),
    );
    let keep = id(&keep);
    let shell = s
        .client()
        .call("session.create", json!({ "name": "shell" }));
    let shell = id(&shell);
    let clock = std::env::var_os("LB_CLOCK_FILE");
    let total = days(24);
    let warm = (total / 4).max(5);
    let mut first = None;
    let mut last = None;
    let t = Instant::now();
    for n in 0..total {
        day(&s, n);
        type_command(&s, &shell, n);
        // A clean stop and a crash early on; then one server has to last for all the rest.
        if n == 1 || n == 3 {
            if n == 1 {
                s.stop();
            } else {
                s.kill9();
            }
            s = Server::start(&h);
        }
        if let Some(f) = &clock {
            std::fs::write(f, ((n + 1) * 86_400).to_string()).unwrap();
            // The server does this once an hour of its own time.
            s.client().call("history.prune", json!({}));
        }
        let st = s.client().call("state.get", json!({}));
        assert_eq!(st["sessions"].as_array().unwrap().len(), 2, "day {n}: {st}");
        assert_eq!(st["panes"].as_object().unwrap().len(), 2, "day {n}");
        if n + 1 == warm {
            first = Some(settled(&s));
        }
        if (n + 1) % (total / 10).max(1) == 0 {
            let now = settled(&s);
            println!("day {}: {now:?}, {:?}", n + 1, t.elapsed());
            last = Some(now);
        }
    }
    let (a, b) = (first.unwrap(), last.unwrap());
    let why = format!("after {warm} days {a:?}, after {total} {b:?}");
    assert!(b.files <= a.files + 4, "descriptors: {why}");
    assert!(b.scrollbacks <= 2, "scrollback files: {why}");
    // The journal, the log and the history have limits of their own.
    assert!(b.disk_kib <= a.disk_kib + 8192, "disk: {why}");
    assert!(b.rss_mib <= a.rss_mib + 40, "memory: {why}");
    s.client().wait_text(&keep, "I stay", 5);
    let stats = s.client().call("history.stats", json!({}));
    println!("history: {stats}");
    let count = stats["count"].as_u64().unwrap() as usize;
    if clock.is_some() {
        assert!(count <= 40, "commands of more than 30 days ago: {stats}");
    } else {
        assert!(count >= total / 2, "{stats}");
    }
}

/// A command in a shell that stays open for all the days: it goes into the history.
fn type_command(s: &Server, shell: &str, n: usize) {
    let mut c = s.client();
    let text = format!("echo day-''{n}.\r");
    c.call("pane.input", json!({ "target": shell, "data": text }));
    c.wait_text(shell, &format!("day-{n}."), 20);
}

/// [`held`] once the work of the last day is over.
fn settled(s: &Server) -> Held {
    let t = Instant::now();
    let mut best = held(s);
    while t.elapsed() < Duration::from_secs(5) && (best.scrollbacks > 2 || best.files > 40) {
        std::thread::sleep(Duration::from_millis(200));
        best = held(s);
    }
    best
}

/// Far more panes than anybody has open: all of them work, and all survive a crash.
#[test]
fn hundreds_of_panes_work_and_survive_a_crash() {
    let h = Home::new("many");
    let mut s = Server::start(&h);
    let mut c = s.client();
    let want = days(12) * 25;
    let want = want.min(600);
    let mut ids = Vec::new();
    for i in 0..want {
        let r = c.call(
            "run",
            json!({ "command": ["/bin/sh", "-c", format!("echo ready {i}.; exec cat")],
                    "label": format!("m{i}") }),
        );
        ids.push(id(&r));
    }
    for (i, p) in ids.iter().enumerate() {
        c.call(
            "pane.input",
            json!({ "target": p, "data": format!("typed {i}.\n") }),
        );
    }
    let mut slowest = Duration::ZERO;
    for (i, p) in ids.iter().enumerate() {
        c.wait_text(p, &format!("typed {i}."), 30);
        let t = Instant::now();
        c.call("pane.capture", json!({ "target": p }));
        slowest = slowest.max(t.elapsed());
    }
    println!("{want} panes: {:?}, slowest capture {slowest:?}", held(&s));
    // The scrollback is written every two seconds.
    std::thread::sleep(Duration::from_secs(4));
    s.kill9();
    let t = Instant::now();
    let mut s = Server::start(&h);
    let mut c = s.client();
    let st = c.call("state.get", json!({}));
    println!("back after {:?}", t.elapsed());
    let panes = st["panes"].as_object().unwrap();
    assert_eq!(panes.len(), want);
    for (i, p) in ids.iter().enumerate() {
        assert_eq!(panes[p]["label"], format!("m{i}"));
    }
    for i in [0, want / 2, want - 1] {
        c.wait_text(&ids[i], &format!("ready {i}."), 10);
    }
    s.stop();
}
