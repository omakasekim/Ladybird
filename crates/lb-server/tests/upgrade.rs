//! Homes written by the real 0.5.0 and 0.6.0 servers, ended with `kill -9` (tests/fixtures/
//! home-*): sessions, tabs, splits, labels, scrollback, history, settings, shares and layouts
//! have to come through the upgrade. The prompt, user and folder in them are made up.
//! `full-*` are homes of 0.6.0, 0.7.0 and 0.7.1 with everything those versions keep, written by
//! `fixtures/make_home.py`, which can also write one for the next version.
#![cfg(unix)]

mod common;

use common::{Client, Home, Server};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn fixture(version: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(format!("home-{version}"))
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let dst = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy(&e.path(), &dst);
        } else {
            std::fs::copy(e.path(), dst).unwrap();
        }
    }
}

/// Everything the old home held, as the new server reports it.
fn check(c: &mut Client, version: &str) {
    let st = c.call("state.get", json!({}));
    let sessions = st["sessions"].as_array().unwrap();
    let names: Vec<_> = sessions
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(names[..2], ["alpha", "beta"], "{version}");
    let split = &sessions[0]["tabs"][0]["layout"];
    assert_eq!(split["split"], "row", "{version}: {split}");
    assert_eq!(
        split["children"],
        json!([{ "pane": "p1" }, { "pane": "p3" }])
    );
    let panes = st["panes"].as_object().unwrap();
    for p in ["p1", "p2", "p3", "p4"] {
        assert!(panes.contains_key(p), "{version}: {p}");
    }
    assert_eq!(panes["p4"]["label"], "worker", "{version}");

    let text = c.call(
        "pane.capture",
        json!({ "target": "p1", "scrollback": true }),
    );
    assert!(
        text["text"]
            .as_str()
            .unwrap()
            .contains("MARK-IN-SCROLLBACK"),
        "{version}: {text}"
    );
    let found = c.call("history.search", json!({ "query": "MARK-IN" }));
    let shares = c.call("share.list", json!({}));
    let cfg = c.call("config.get", json!({}));
    assert_eq!(cfg["font"]["size"], 17.0, "{version}");
    assert_eq!(cfg["theme"], "Ladybird Day", "{version}");
    let n = |v: &Value| v.as_array().map_or(0, Vec::len);
    assert_eq!(n(&shares["shares"]), 1, "{version}: {shares}");
    // `/bin/sh` has no shell integration, so the old server recorded nothing: opening its
    // database (an older schema) without an error is what counts.
    assert!(found.is_object(), "{version}: {found}");
}

#[test]
fn homes_of_older_versions_are_kept() {
    for version in ["0.5.0", "0.6.0"] {
        let h = Home::new(&format!("up{}", version.replace('.', "")));
        copy(&fixture(version), &h.dir);
        let mut s = Server::start(&h);
        let mut c = s.client();
        check(&mut c, version);
        if version == "0.6.0" {
            let l = c.call("layout.get", json!({ "name": "kept" }));
            assert!(l.to_string().contains("tabs"), "{l}");
        }
        let info = c.call("server.info", json!({}));
        assert!(info.get("save_error").is_none(), "{version}: {info}");
        c.call("session.create", json!({ "name": "gamma" }));
        // And again from what this version wrote.
        s.stop();
        let mut s = Server::start(&h);
        let mut c = s.client();
        check(&mut c, version);
        s.stop();
        let bad: Vec<_> = std::fs::read_dir(&h.dir)
            .unwrap()
            .filter_map(|e| e.unwrap().file_name().into_string().ok())
            .filter(|n| n.contains(".bad"))
            .collect();
        assert!(bad.is_empty(), "{version}: set aside as damaged: {bad:?}");
    }
}

/// What a `full-*` home holds, as the new server reports it.
fn check_full(c: &mut Client, version: &str) {
    let st = c.call("state.get", json!({}));
    let sessions = st["sessions"].as_array().unwrap();
    let names: Vec<_> = sessions.iter().map(|s| s["name"].as_str()).collect();
    assert_eq!(names[..2], [Some("alpha"), Some("beta")], "{version}");
    let tabs = sessions[0]["tabs"].as_array().unwrap();
    assert!(tabs.iter().any(|t| t["title"] == "second"), "{version}");
    assert_eq!(tabs[0]["layout"]["split"], "row", "{version}: {}", tabs[0]);
    let panes = st["panes"].as_object().unwrap();
    let labels: Vec<&str> = panes.values().filter_map(|p| p["label"].as_str()).collect();
    let mut want = vec!["main", "worker", "fork", "helper", "kept-plan.a"];
    if version != "0.6.0" {
        want.extend(["race.claude-1", "race.claude-2"]);
    }
    for l in want {
        assert!(labels.contains(&l), "{version}: {l} is not in {labels:?}");
    }
    let tree = c.call("session.tree", json!({})).to_string();
    assert!(tree.contains("lb/helper"), "{version}: {tree}");

    // All of the scrollback, and more than plain text.
    let text = c.call(
        "pane.capture",
        json!({ "target": "main", "scrollback": true }),
    );
    let text = text["text"].as_str().unwrap();
    assert!(text.contains("RED-BOLD 한국어 😀 line"), "{version}");
    for i in 1..=3000 {
        assert!(
            text.contains(&format!("scroll line {i}\n")),
            "{version}: {i}"
        );
    }
    assert!(text.contains("MARK-IN-SCROLLBACK"), "{version}");

    let found = c.call("history.search", json!({ "query": "MARK-HISTORY" }));
    let found = &found["entries"][0];
    assert_eq!(found["command"], "echo MARK-HISTORY", "{version}: {found}");
    assert_eq!(found["exit"], 0, "{version}: {found}");
    let failed = c.call("history.search", json!({ "exit": 1 }));
    assert_eq!(failed["entries"][0]["command"], "false", "{version}");

    let shares = c.call("share.list", json!({}));
    let share = |l: &str| {
        let all = shares["shares"].as_array().unwrap();
        all.iter().find(|s| s["label"] == l).unwrap().clone()
    };
    assert_eq!(share("forever")["role"], "viewer", "{version}");
    assert_eq!(share("forever")["expired"], false, "{version}");
    assert_eq!(share("week")["role"], "controller", "{version}");
    assert!(share("week")["expires_at"].is_u64(), "{version}: {shares}");

    let cfg = c.call("config.get", json!({}));
    assert_eq!(cfg["font"]["size"], 17.0, "{version}");
    assert_eq!(cfg["theme"], "Ladybird Day", "{version}");
    let l = c.call("layout.get", json!({ "name": "kept" }));
    assert!(l.to_string().contains("second"), "{version}: {l}");

    let fleets = c.call("fleet.list", json!({}));
    let fleets = fleets["fleets"].as_array().unwrap();
    if version == "0.6.0" {
        assert!(fleets.is_empty());
    } else {
        assert_eq!(fleets[0]["id"], "race", "{version}");
        let attempts = fleets[0]["attempts"].as_array().unwrap();
        assert_eq!(attempts.len(), 2);
        assert!(attempts.iter().all(|a| a["state"] == "done"), "{version}");
    }
    let info = c.call("server.info", json!({}));
    assert!(info.get("save_error").is_none(), "{version}: {info}");
}

#[test]
fn everything_an_older_version_kept_comes_through() {
    for version in ["0.6.0", "0.7.0", "0.7.1"] {
        let h = Home::new(&format!("full{}", version.replace('.', "")));
        let from = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(format!("full-{version}"));
        copy(&from, &h.dir);
        let mut s = Server::start(&h);
        check_full(&mut s.client(), version);
        // From what this version wrote: once after a crash, once after a clean stop.
        s.client()
            .call("session.create", json!({ "name": "gamma" }));
        s.kill9();
        let mut s = Server::start(&h);
        check_full(&mut s.client(), version);
        s.stop();
        let mut s = Server::start(&h);
        let mut c = s.client();
        check_full(&mut c, version);
        let st = c.call("state.get", json!({}));
        assert_eq!(st["sessions"][2]["name"], "gamma", "{version}");
        s.stop();
        let bad: Vec<_> = std::fs::read_dir(&h.dir)
            .unwrap()
            .filter_map(|e| e.unwrap().file_name().into_string().ok())
            .filter(|n| n.contains(".bad"))
            .collect();
        assert!(bad.is_empty(), "{version}: set aside as damaged: {bad:?}");
    }
}
