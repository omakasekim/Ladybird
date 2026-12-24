//! `lb attach` in a slow terminal (a phone's ssh, a far away host) while the pane floods: ctrl+c has
//! to be followed by the prompt within a few seconds, and the screen must be the pane's.
//!
//! `lb` runs on a pseudo-terminal that is read at 100 KB/s, with a terminal behind it that shows what
//! the user would see. tests/attach_far.rs has a longer way, with buffers on it.
#![cfg(unix)]

mod common;

use common::Server;
use common::tty::{Tty, Way};
use lb_common::standins::{self, StandIns};
use serde_json::{Value, json};
use std::process::Command;
use std::time::{Duration, Instant};

#[test]
#[ignore]
fn __serve() {
    common::serve_if_asked()
}

const SLOW: Way = Way {
    rate: 100_000.0,
    delay: Duration::ZERO,
    buffer: 0,
};
/// Not more than a few seconds, every time.
const SOON: Duration = Duration::from_secs(4);

fn attach(mut cmd: Command, pane: &str) -> Tty {
    cmd.args(["attach", pane]);
    let mut a = Tty::start(cmd, SLOW);
    // It throws away what was typed before it had the terminal, which it then clears.
    let t = Instant::now();
    while a.read == 0 {
        a.pump(Duration::from_millis(10));
        assert!(t.elapsed() < Duration::from_secs(20), "lb wrote nothing");
    }
    a
}

fn floods(name: &str, lb: impl Fn(&Server) -> Command) {
    let srv = Server::start(name);
    let r = srv.call("session.create", json!({ "command": ["sh"] }));
    let pane = r["pane"]["id"].as_str().unwrap().to_string();
    let mut a = attach(lb(&srv), &pane);
    a.send("echo ready-$((1+1))\r");
    a.until_text("ready-2", Duration::from_secs(20))
        .expect("attached");
    let mut took = Vec::new();
    for k in 0..4 {
        a.send("yes \"$(seq 1 40 | tr '\\n' ' ')\"\r");
        a.pump(Duration::from_millis(3000 + 170 * k));
        let read = a.read;
        a.send("\x03");
        a.send(&format!("echo stopped-{k}-$((1+1))\r"));
        let t = a.until_text(&format!("stopped-{k}-2"), Duration::from_secs(90));
        eprintln!(
            "{name}, round {k}: the answer after {t:?} and {} bytes",
            a.read - read
        );
        took.push(t.unwrap_or(Duration::MAX));
        // What the terminal shows is what the pane shows.
        a.pump(Duration::from_millis(700));
        let (here, there) = (a.term.text(false, None), srv.capture(&pane));
        assert_eq!(here.trim_end(), there.trim_end(), "round {k}");
    }
    assert!(took.iter().all(|t| *t < SOON), "{took:?}");
    // ctrl+\ detaches, and the flood that goes on meanwhile does not matter.
    a.send("yes\r");
    a.pump(Duration::from_secs(1));
    a.send("\x1c");
    let status = a.ended(SOON);
    assert!(status.success(), "{status}");
}

#[test]
fn the_screen_follows_ctrl_c_out_of_a_flood() {
    floods("attach", Server::lb_cmd);
}

/// The same over a WebSocket, as to another computer.
#[test]
fn the_screen_follows_ctrl_c_out_of_a_flood_over_a_websocket() {
    floods("attachws", |srv| {
        let file = std::fs::read_to_string(srv.home.join("server.json")).unwrap();
        let v: Value = serde_json::from_str(&file).unwrap();
        let mut c = srv.lb_cmd();
        c.args(["--server", &format!("ws://127.0.0.1:{}", v["port"])]);
        c.args(["--token", v["token"].as_str().unwrap()]);
        c
    });
}

/// An agent that is typed into a shell here is the pane's agent for everybody, at work and done, put aside with
/// ctrl+z and brought back.
#[test]
fn an_agent_that_is_typed_into_the_shell() {
    let mut srv = Server::prepare("attachagent");
    let its = StandIns::new(&srv.user).unwrap();
    srv.spawn_with(&[("PATH", standins::PATH)]);
    let r = srv.call("session.create", json!({}));
    let pane = r["pane"]["id"].as_str().unwrap().to_string();
    let until = |what: &str, is: &dyn Fn(&Value) -> bool| {
        srv.until(20, what, || Some(srv.pane(&pane)).filter(|p| is(p)))
    };
    let mut a = attach(srv.lb_cmd(), &pane);
    a.send("command -v claude\r");
    let there = its.path("claude");
    a.until_text(there.to_str().unwrap(), Duration::from_secs(20))
        .expect("the stand-in");
    a.send("claude\r");
    until("known and at rest", &|p| {
        p["agent"] == "claude" && p["status"]["state"] == "done"
    });
    a.until_text("in claude", SOON).expect("its first words");
    a.send("one\r");
    until("at work", &|p| p["status"]["state"] == "working");
    until("done", &|p| p["status"]["state"] == "done");
    a.until_text("claude finished one", SOON)
        .expect("its last words");
    a.send("\x1a");
    until("a shell", &|p| {
        p["agent"].is_null() && p["status"]["state"] == "idle"
    });
    a.send("fg\r");
    until("back", &|p| p["agent"] == "claude");
    a.send("/exit\r");
    until("a shell again", &|p| p["agent"].is_null());
}
