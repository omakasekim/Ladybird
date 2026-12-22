//! Threading model (perf): panes share the I/O loops and the parse pool, so the server's
//! thread count does not grow with the number of panes (it used to be 4 threads per pane).
#![cfg(any(target_os = "macos", target_os = "linux"))]
mod common;
use common::*;
use serde_json::json;
use std::time::Duration;

#[cfg(target_os = "macos")]
fn threads(pid: u32) -> usize {
    let out = std::process::Command::new("ps")
        .args(["-M", "-p", &pid.to_string()])
        .output()
        .unwrap();
    // Header line, then one line per thread.
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .count()
        .saturating_sub(1)
}

/// Linux: one /proc/<pid>/task entry per thread. Exits are watched with pidfds there (no waiter
/// thread per pane), so the same bound holds.
#[cfg(target_os = "linux")]
fn threads(pid: u32) -> usize {
    std::fs::read_dir(format!("/proc/{pid}/task"))
        .map(|d| d.count())
        .unwrap_or(0)
}

#[test]
fn fifty_panes_use_a_handful_of_threads() {
    let home = Home::new("threads");
    let srv = Server::start(&home);
    let mut c = srv.client();
    for i in 0..50 {
        c.call(
            "run",
            json!({ "command": ["sh", "-c", "echo up; exec cat"], "label": format!("t{i}") }),
        );
    }
    // Output, input and exit all still work on every pane.
    c.wait_text("t49", "up", 10);
    c.call(
        "pane.input",
        json!({ "target": "t7", "data": "echo-through-loop\n" }),
    );
    c.wait_text("t7", "echo-through-loop", 10);
    std::thread::sleep(Duration::from_millis(300));
    let n = threads(srv.pid());
    eprintln!("ladybirdd threads with 50 panes: {n}");
    // tokio (2 + blocking), lua, main, ≤ 4 I/O loops, ≤ 6 parse workers, some slack.
    assert!(n <= 24, "{n} threads for 50 panes");
    for i in 0..50 {
        c.call(
            "pane.input",
            json!({ "target": format!("t{i}"), "data": "\u{4}" }),
        );
    }
    let w = c.call("wait", json!({ "target": "t49", "timeout_s": 10 }));
    assert_eq!(w["exit_code"], 0);
}
