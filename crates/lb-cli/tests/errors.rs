//! Errors people run into, as `lb` prints them: what went wrong, and what to do next.
#![cfg(unix)]

mod common;

use common::Server;
use std::process::Output;

#[test]
#[ignore]
fn __serve() {
    common::serve_if_asked()
}

/// It failed with `code`, and its error has all of `parts`.
fn says(out: &Output, code: i32, parts: &[&str]) {
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(code), "{err}");
    for p in parts {
        assert!(err.contains(p), "no {p:?} in: {err}");
    }
    assert!(!err.contains("panicked"), "{err}");
}

#[test]
fn common_mistakes_name_the_next_step() {
    let s = Server::start("errors");
    s.json(&["run", "--label", "taken", "--", "sleep", "600"]);
    let cases: &[(&[&str], i32, &[&str])] = &[
        (&["capture", "p99"], 1, &["no pane p99", "lb ls"]),
        (&["send", "nobody", "x"], 1, &["no pane nobody", "lb ls"]),
        (&["kill-session", "nope"], 1, &["session", "lb ls"]),
        (
            &["layout", "show", "nope"],
            1,
            &["layout nope", "lb layout ls"],
        ),
        (
            &["fleet", "show", "nope"],
            1,
            &["no fleet nope", "lb fleet ls"],
        ),
        (
            &["share", "revoke", "nope"],
            1,
            &["no share nope", "lb share ls"],
        ),
        (&["plan", "status"], 1, &["no plans yet", "lb plan run"]),
        (
            &["plan", "run", "nope.toml"],
            1,
            &["nope.toml", "check the path"],
        ),
        (
            &["call", "no.such"],
            1,
            &["unknown method no.such", "lb api"],
        ),
        (
            &["run", "--label", "taken", "--", "true"],
            1,
            &["label taken is taken", "lb label"],
        ),
        (
            &["wait", "taken", "--timeout", "1", "--until", "exit"],
            124,
            &["timeout", "--timeout", "lb capture"],
        ),
        (
            &["--server", "ws://127.0.0.1:1", "ls"],
            1,
            &["127.0.0.1:1", "nothing listens there"],
        ),
    ];
    for (args, code, parts) in cases {
        eprintln!("lb {args:?}");
        says(&s.lb(args), *code, parts);
    }
}

#[test]
fn a_server_that_cannot_start_says_where_to_look() {
    let mut s = Server::start("errors-down");
    s.stop();
    let out = s
        .lb_cmd()
        .arg("ls")
        .env("LADYBIRD_NO_AUTOSTART", "1")
        .output()
        .unwrap();
    says(&out, 1, &["ladybirdd is not running", "lb server start"]);
}

#[test]
fn a_wrong_token_says_where_the_right_one_is() {
    let s = Server::start("errors-token");
    let v: serde_json::Value =
        serde_json::from_slice(&std::fs::read(s.home.join("server.json")).unwrap()).unwrap();
    let url = format!("ws://127.0.0.1:{}", v["port"]);
    let out = s.lb(&["--server", &url, "--token", "wrong", "ls"]);
    says(&out, 1, &["unauthorized", "token"]);
}
