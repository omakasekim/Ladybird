//! Homes written by the real 0.5.0 and 0.6.0 servers, ended with `kill -9` (tests/fixtures/
//! home-*): sessions, tabs, splits, labels, scrollback, history, settings, shares and layouts
//! have to come through the upgrade. The prompt, user and folder in them are made up.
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
