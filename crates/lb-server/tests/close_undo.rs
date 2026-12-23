//! Undoable close (v0.7, src/closed.rs): a closed pane, tab or session comes back with its
//! running process; without the undo it is closed for good, and nothing leaks.
#![cfg(unix)]

mod common;

use common::{Client, Home, Server};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

fn str_of(v: &Value) -> String {
    v.as_str()
        .unwrap_or_else(|| panic!("no string: {v}"))
        .into()
}

fn alive(pid: u64) -> bool {
    // SAFETY: kill(2) takes no pointers; signal 0 only asks whether the process is there.
    unsafe { libc::kill(pid as i32, 0) == 0 }
}

fn until(what: &str, secs: u64, mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(secs), "timeout: {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn pid(c: &mut Client, pane: &str) -> u64 {
    c.call("state.get", json!({}))["panes"][pane]["pid"]
        .as_u64()
        .unwrap_or_else(|| panic!("no pid for {pane}"))
}

#[test]
fn a_closed_pane_comes_back_with_its_process() {
    let home = Home::new("undo");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let r = c.call("session.create", json!({ "name": "main" }));
    let p1 = str_of(&r["pane"]["id"]);
    let tab = str_of(&r["session"]["tabs"][0]["id"]);
    let r = c.call(
        "pane.split",
        json!({ "target": p1, "direction": "below", "label": "job", "ratio": 0.3,
                "command": ["sh", "-c", "echo first-line; read x; echo got-$x; sleep 300"] }),
    );
    let p2 = str_of(&r["pane"]["id"]);
    c.wait_text(&p2, "first-line", 10);
    let layout =
        |c: &mut Client| c.call("state.get", json!({}))["sessions"][0]["tabs"][0]["layout"].clone();
    let before = layout(&mut c);
    let job = pid(&mut c, &p2);

    let r = c.call("pane.close", json!({ "target": p2, "undo_s": 30 }));
    assert_eq!(r["undo_s"], 30.0);
    let undo = str_of(&r["undo"]);
    // Gone for everyone, but the process lives.
    let e = c.call_raw("pane.input", json!({ "target": p2, "data": "x\n" }));
    assert_eq!(e["error"]["code"], "not_found");
    let e = c.call_raw("pane.capture", json!({ "target": "job" }));
    assert_eq!(e["error"]["code"], "not_found");
    assert_eq!(layout(&mut c), json!({ "pane": p1 }));
    assert!(alive(job));

    let r = c.call("close.undo", json!({ "undo": undo }));
    assert_eq!(r["tab"], tab.as_str());
    assert_eq!(r["panes"], json!([p2]));
    assert_eq!(layout(&mut c), before);
    assert_eq!(pid(&mut c, &p2), job, "the same process");
    c.call("pane.input", json!({ "target": p2, "data": "undone\n" }));
    let text = c.wait_text(&p2, "got-undone", 10);
    assert!(text.contains("first-line"), "{text}");
    // Used up.
    let e = c.call_raw("close.undo", json!({ "undo": undo }));
    assert_eq!(e["error"]["code"], "not_found");
    let e = c.call_raw("close.undo", json!({}));
    assert_eq!(e["error"]["code"], "not_found");
}

#[test]
fn the_last_tab_and_session_come_back_and_time_runs_out() {
    let home = Home::new("undo2");
    let mut srv = Server::start(&home);
    let mut c = srv.client();
    let r = c.call("session.create", json!({ "name": "only" }));
    let (p1, tab) = (
        str_of(&r["pane"]["id"]),
        str_of(&r["session"]["tabs"][0]["id"]),
    );
    c.call(
        "pane.input",
        json!({ "target": p1, "data": "echo kept-$((40+2))\n" }),
    );
    c.wait_text(&p1, "kept-42", 15);
    let shell = pid(&mut c, &p1);

    // Closing the only tab removes the session; the undo recreates it under the same id.
    c.call("tab.close", json!({ "tab": tab, "undo_s": 30 }));
    let st = c.call("state.get", json!({}));
    assert_eq!(st["sessions"], json!([]));
    let r2 = c.call("close.undo", json!({}));
    assert_eq!(r2["session"], r["session"]["id"]);
    let st = c.call("state.get", json!({}));
    assert_eq!(st["sessions"][0]["name"], "only");
    assert_eq!(st["sessions"][0]["tabs"][0]["id"], tab.as_str());
    c.wait_text(&p1, "kept-42", 5);
    assert_eq!(pid(&mut c, &p1), shell);

    // Not undone in time: killed, scrollback deleted.
    let id = str_of(&r["session"]["id"]);
    let u = c.call("session.kill", json!({ "session": id, "undo_s": 0.5 }));
    assert!(u["undo"].is_string());
    until("the shell to end", 10, || !alive(shell));
    let e = c.call_raw("close.undo", json!({}));
    assert_eq!(e["error"]["code"], "not_found");
    let file = home.dir.join(format!("scrollback/{p1}.bin"));
    until("the scrollback to go", 5, || !file.exists());

    // A plain close still kills at once, and bad values change nothing.
    let r = c.call("session.create", json!({}));
    let p = str_of(&r["pane"]["id"]);
    let e = c.call_raw("pane.close", json!({ "target": p, "undo_s": -1 }));
    assert_eq!(e["error"]["code"], "bad_request");
    let shell = pid(&mut c, &p);
    assert_eq!(c.call("pane.close", json!({ "target": p })), json!({}));
    until("a plain close to end the shell", 10, || !alive(shell));

    // The server stops within the undo time: the pane does not come back.
    let r = c.call("session.create", json!({ "name": "late" }));
    let (p, s) = (str_of(&r["pane"]["id"]), str_of(&r["session"]["id"]));
    let shell = pid(&mut c, &p);
    c.call("session.kill", json!({ "session": s, "undo_s": 60 }));
    drop(c);
    srv.stop();
    assert!(!alive(shell), "stopping the server ends kept panes");
    assert!(!home.dir.join(format!("scrollback/{p}.bin")).exists());
    let srv = Server::start(&home);
    let st = srv.client().call("state.get", json!({}));
    assert_eq!(st["sessions"], json!([]));
}

#[test]
fn a_shell_that_exits_meanwhile_is_not_brought_back() {
    let home = Home::new("undo3");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let r = c.call("session.create", json!({}));
    let p1 = str_of(&r["pane"]["id"]);
    let r = c.call(
        "pane.split",
        json!({ "target": p1, "direction": "right",
                "command": ["sh", "-c", "echo up; sleep 1; exit 7"] }),
    );
    let p2 = str_of(&r["pane"]["id"]);
    c.wait_text(&p2, "up", 10);
    let job = pid(&mut c, &p2);
    c.call("pane.close", json!({ "target": p2, "undo_s": 30 }));
    until("the command to end", 10, || !alive(job));
    std::thread::sleep(Duration::from_millis(300));
    // A command that ended keeps its output and exit code.
    c.call("close.undo", json!({}));
    let st = c.call("state.get", json!({}));
    assert_eq!(st["panes"][&p2]["exit_code"], 7);
    assert_eq!(st["panes"][&p2]["status"]["state"], "failed");
    c.wait_text(&p2, "up", 5);

    // A shell that ended would have closed its pane anyway.
    c.call(
        "pane.input",
        json!({ "target": p1, "data": "sleep 1; exit\n" }),
    );
    std::thread::sleep(Duration::from_millis(200));
    let shell = pid(&mut c, &p1);
    c.call("pane.close", json!({ "target": p1, "undo_s": 30 }));
    until("the shell to end", 15, || !alive(shell));
    std::thread::sleep(Duration::from_millis(300));
    let e = c.call_raw("close.undo", json!({}));
    assert_eq!(e["error"]["code"], "not_found");
}

#[test]
fn what_happened_while_a_pane_was_closed_is_there_after_the_undo() {
    let home = Home::new("undomiss");
    let srv = Server::start(&home);
    let mut c = srv.client();
    c.call("session.create", json!({ "name": "main" }));
    let mut run = |script: &str| {
        let r = c.call("run", json!({ "command": ["sh", "-c", script] }));
        str_of(&r["pane"]["id"])
    };
    let ends = run("echo one; sleep 1.5; exit 4");
    let quiet = run("for i in 1 2 3 4 5 6; do echo $i; sleep 0.2; done; sleep 300");
    c.wait_text(&ends, "one", 10);
    until("working", 10, || {
        c.call("state.get", json!({}))["panes"][&quiet]["status"]["state"] == "working"
    });
    let mut waiter = srv.client();
    let target = ends.clone();
    let waiting = std::thread::spawn(move || {
        waiter.call(
            "wait",
            json!({ "target": target, "until": "exit", "timeout_s": 20 }),
        )
    });
    std::thread::sleep(Duration::from_millis(200));
    for p in [&ends, &quiet] {
        c.call("pane.close", json!({ "target": p, "undo_s": 60 }));
    }
    // The exit of a closed pane still answers who waits for it.
    assert_eq!(waiting.join().unwrap()["exit_code"], 4);
    // Four quiet seconds after its last output the other one counts as done.
    std::thread::sleep(Duration::from_millis(6500));
    c.call("close.undo", json!({}));
    c.call("close.undo", json!({}));
    let state = c.call("state.get", json!({}));
    let p = &state["panes"][&ends];
    assert_eq!(p["exit_code"], 4, "{p}");
    assert_eq!(p["status"]["state"], "failed", "{p}");
    assert_eq!(p["attention"]["finished"], 4, "{p}");
    let p = &state["panes"][&quiet];
    assert_ne!(p["status"]["state"], "working", "{p}");
}
