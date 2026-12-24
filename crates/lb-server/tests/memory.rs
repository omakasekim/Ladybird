//! What a quiet server does to stay small (docs/ARCHITECTURE.md, "Memory"): old scrollback is
//! compressed without any reader noticing, and the malloc setting it runs with stays its own.
#![cfg(unix)]

mod common;

use common::{Client, Home, Server, unb64};
use lb_term::Terminal;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const LINES: usize = 9000;

/// MiB the process is charged for. Resident memory says little on macOS: freed pages stay in it
/// until the system wants them.
#[cfg(target_os = "macos")]
fn memory(srv: &Server) -> f64 {
    let mut info = std::mem::MaybeUninit::<libc::rusage_info_v2>::zeroed();
    // SAFETY: the struct belongs to the flavour asked for, and zero bytes are a valid value.
    let info = unsafe {
        let r = libc::proc_pid_rusage(
            srv.pid() as i32,
            libc::RUSAGE_INFO_V2,
            info.as_mut_ptr().cast(),
        );
        assert_eq!(r, 0, "proc_pid_rusage");
        info.assume_init()
    };
    info.ri_phys_footprint as f64 / 1048576.0
}

/// Without the pages of the program file, which a debug build has many of.
#[cfg(not(target_os = "macos"))]
fn memory(srv: &Server) -> f64 {
    let status = std::fs::read_to_string(format!("/proc/{}/status", srv.pid())).unwrap();
    let kb: f64 = status
        .lines()
        .find_map(|l| l.strip_prefix("RssAnon:"))
        .and_then(|l| l.trim().strip_suffix("kB"))
        .and_then(|n| n.trim().parse().ok())
        .expect("RssAnon");
    kb / 1024.0
}

struct Seen {
    text: String,
    found: Value,
    copy: Terminal,
}

/// Everything a client can read of the pane.
fn read(srv: &Server) -> Seen {
    let mut c: Client = srv.client();
    let at = json!({ "target": "big", "scrollback": true });
    let text = c.call("pane.capture", at)["text"].as_str().unwrap().into();
    let found = c.call(
        "search.scrollback",
        json!({ "pattern": "row 12", "target": "big" }),
    );
    // Without the time it took.
    let found = json!([found["matches"], found["lines"], found["truncated"]]);
    let a = c.call("pane.attach", json!({ "target": "big" }));
    let size = |k: &str| a["pane"][k].as_u64().unwrap() as u16;
    let mut copy = Terminal::new(size("cols"), size("rows"), 10_000);
    copy.feed_snapshot(&unb64(a["snapshot_b64"].as_str().unwrap()));
    Seen { text, found, copy }
}

#[test]
fn compressed_scrollback_is_smaller_and_reads_the_same() {
    let home = Home::new("memory");
    let config = home.dir.join("init.lua");
    std::fs::write(&config, "ladybird.set { scrollback_compress = false }\n").unwrap();
    let srv = Server::start(&home);
    let mut c = srv.client();
    let script = format!(
        "awk 'BEGIN {{ for (i = 1; i <= {LINES}; i++) \
         printf \"\\033[3%dmrow %d\\033[0m some words 한글 to fill the line with\\n\", i % 8, i; \
         print \"filled\" }}'; exec cat"
    );
    c.call(
        "run",
        json!({ "command": ["sh", "-c", script], "label": "big" }),
    );
    c.wait_text("big", "filled", 60);
    // Longer than a round of the flusher, which compresses when it may.
    std::thread::sleep(Duration::from_secs(5));
    let plain = memory(&srv);
    let mut before = read(&srv);
    assert!(before.text.contains("row 1 ") && before.text.contains(&format!("row {LINES} ")));

    std::fs::write(&config, "ladybird.set { scrollback_compress = true }\n").unwrap();
    let start = Instant::now();
    let mut now = plain;
    while now > plain * 0.7 {
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "{plain:.1} MiB before, still {now:.1} MiB"
        );
        std::thread::sleep(Duration::from_millis(200));
        now = memory(&srv);
    }
    eprintln!("{LINES} lines: {plain:.1} MiB plain, {now:.1} MiB compressed");
    let mut after = read(&srv);
    assert!(before.text == after.text, "the captured text changed");
    assert_eq!(before.found, after.found);
    assert_eq!(before.copy.difference(&mut after.copy, false), None);

    // The pane goes on, and what it prints lands behind the compressed lines.
    c.call("pane.input", json!({ "target": "big", "data": "more\n" }));
    let text = c.wait_text("big", "more", 10);
    assert!(text.starts_with(before.text.trim_end()));
}

/// The status loop once held on to every pane while all of them rested, so closing them gave
/// nothing back until another pane printed something.
#[test]
fn a_pane_closed_after_a_rest_gives_its_memory_back() {
    let home = Home::new("memclose");
    std::fs::write(
        home.dir.join("init.lua"),
        "ladybird.set { scrollback_compress = false }\n",
    )
    .unwrap();
    let srv = Server::start(&home);
    let mut c = srv.client();
    let empty = memory(&srv);
    let script = format!(
        "awk 'BEGIN {{ for (i = 1; i <= {LINES}; i++) print \"row\", i, \"to be forgotten\"; \
         print \"filled\" }}'; exec cat"
    );
    for label in ["one", "two"] {
        c.call(
            "run",
            json!({ "command": ["sh", "-c", script.as_str()], "label": label }),
        );
        c.wait_text(label, "filled", 60);
    }
    // Past every deadline of the status heuristics: nothing is due any more.
    std::thread::sleep(Duration::from_secs(8));
    let full = memory(&srv);
    assert!(full > empty + 15.0, "{empty:.1} MiB empty, {full:.1} full");
    for label in ["one", "two"] {
        c.call("pane.close", json!({ "target": label }));
    }
    let start = Instant::now();
    let mut now = full;
    while now > empty + (full - empty) * 0.4 {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "{empty:.1} MiB empty, {full:.1} full, still {now:.1} after closing"
        );
        std::thread::sleep(Duration::from_millis(200));
        now = memory(&srv);
    }
    eprintln!("{empty:.1} MiB empty, {full:.1} full, {now:.1} closed");
}

#[test]
fn panes_do_not_inherit_the_malloc_setting() {
    // `Some`: the user's own choice, which is passed on.
    for own in [None, Some("1")] {
        let home = Home::new("malloc");
        let srv = Server::start_env(&home, &[], &[("MallocSpaceEfficient", own)]);
        let mut c = srv.client();
        let script = "env; echo env-done; exec cat";
        c.call(
            "run",
            json!({ "command": ["sh", "-c", script], "label": "env" }),
        );
        let text = c.wait_text("env", "env-done", 20);
        assert_eq!(text.contains("MallocSpaceEfficient=1"), own.is_some());
        assert!(!text.contains("LADYBIRDD_MALLOC_SET"), "{text}");
    }
}
