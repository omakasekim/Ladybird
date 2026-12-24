//! `backups/` follows what the user removes (docs/SECURITY.md, "Copies of the state").

#![cfg(unix)]

mod common;

use common::*;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Two panes with text of their own, saved by this version, and a copy as another one left it.
fn two_panes(home: &Home) -> (Server, [String; 2]) {
    let mut s = Server::start(home);
    let mut c = s.client();
    let ids = ["ALPHA", "BRAVO"].map(|word| {
        let r = c.call(
            "session.create",
            json!({ "command": ["/bin/sh", "-c", format!("echo {word}-text; exec cat")] }),
        );
        let id = r["pane"]["id"].as_str().unwrap().to_string();
        shows(&mut c, &id, word);
        id
    });
    s.stop();
    // As after a stop of another version, which is a folder like this one's.
    let dir = home.dir.join("backups");
    let own = dir.join(lb_proto::VERSION);
    let other = dir.join("0.1.0");
    copy(&own, &other);
    assert_eq!(copies(home, "ALPHA").len(), 2);
    assert_eq!(copies(home, "BRAVO").len(), 2);
    (Server::start(home), ids)
}

fn shows(c: &mut Client, id: &str, word: &str) {
    for _ in 0..200 {
        let t = c.call("pane.capture", json!({ "target": id, "scrollback": true }));
        if t["text"].as_str().unwrap().contains(word) {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("{id} does not show {word}");
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        if e.path().is_dir() {
            copy(&e.path(), &to.join(e.file_name()));
        } else {
            std::fs::copy(e.path(), to.join(e.file_name())).unwrap();
        }
    }
}

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        out.push(e.path());
        if e.path().is_dir() {
            files(&e.path(), out);
        }
    }
}

/// The files with saved text below `backups/` that hold `word`.
fn copies(home: &Home, word: &str) -> Vec<PathBuf> {
    let mut all = Vec::new();
    files(&home.dir.join("backups"), &mut all);
    all.retain(|p| {
        p.extension().is_some_and(|e| e == "bin")
            && std::fs::read(p).is_ok_and(|b| b.windows(word.len()).any(|w| w == word.as_bytes()))
    });
    all
}

fn gone(home: &Home, word: &str) {
    for _ in 0..200 {
        if copies(home, word).is_empty() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("still there: {:?}", copies(home, word));
}

#[test]
fn a_closed_pane_leaves_no_text_in_the_backups() {
    let home = Home::new("bkclose");
    let (s, [a, b]) = two_panes(&home);
    let mut c = s.client();
    c.call("pane.close", json!({ "target": a }));
    assert_eq!(copies(&home, "ALPHA"), Vec::<PathBuf>::new());
    assert_eq!(
        copies(&home, "BRAVO").len(),
        2,
        "the other pane is as it was"
    );
    // With an undo it goes when the time is up.
    c.call("pane.close", json!({ "target": b, "undo_s": 1 }));
    assert_eq!(copies(&home, "BRAVO").len(), 2);
    gone(&home, "BRAVO");
}

#[test]
fn a_pane_closed_right_before_the_server_stops_leaves_no_text() {
    let home = Home::new("bkundo");
    let (mut s, [a, _]) = two_panes(&home);
    s.client()
        .call("pane.close", json!({ "target": a, "undo_s": 60 }));
    s.stop();
    assert_eq!(copies(&home, "ALPHA"), Vec::<PathBuf>::new());
    assert_eq!(copies(&home, "BRAVO").len(), 2);
}

#[test]
fn cleared_text_leaves_the_backups() {
    let home = Home::new("bkclear");
    let (s, [a, b]) = two_panes(&home);
    let mut c = s.client();
    // cmd+k.
    c.call("pane.clear", json!({ "target": a }));
    assert_eq!(copies(&home, "ALPHA"), Vec::<PathBuf>::new());
    let live = home.dir.join("scrollback").join(format!("{a}.bin"));
    assert!(
        std::fs::read(live).map_or(true, |t| !t.windows(5).any(|w| w == b"ALPHA")),
        "nor is it in the home"
    );
    // Output alone removes nothing.
    c.call("pane.input", json!({ "target": b, "data": "more\n" }));
    shows(&mut c, &b, "more");
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(copies(&home, "BRAVO").len(), 2);
    // What the command `clear` prints, followed at the next save.
    c.call(
        "pane.input",
        json!({ "target": b, "data": "printf '\\033[H\\033[2J\\033[3J'\n" }),
    );
    gone(&home, "BRAVO");
}

#[test]
fn backups_are_private() {
    let home = Home::new("bkmode");
    let mut s = Server::start(&home);
    s.client()
        .call("session.create", json!({ "command": ["/bin/cat"] }));
    s.stop();
    // Wider, as an old version or a restore from elsewhere may have left them.
    let mode = |p: &Path, m: u32| {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
    };
    std::fs::create_dir_all(home.dir.join("fleets")).unwrap();
    std::fs::write(home.dir.join("fleets/x.json"), "{}").unwrap();
    for f in ["state.json", "state.journal", "fleets/x.json"] {
        if home.dir.join(f).exists() {
            mode(&home.dir.join(f), 0o644);
        }
    }
    let state = home.dir.join("state.json");
    let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(&state).unwrap()).unwrap();
    v["saved_by"] = json!("0.1.0");
    std::fs::write(&state, v.to_string()).unwrap();
    let mut s = Server::start(&home);
    s.stop();
    let mut all = vec![home.dir.join("backups")];
    files(&home.dir.join("backups"), &mut all);
    assert!(
        all.iter().any(|p| p.ends_with("0.1.0/fleets/x.json")),
        "{all:?}"
    );
    for p in all {
        let m = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
        let want = if p.is_dir() { 0o700 } else { 0o600 };
        assert_eq!(m, want, "{}", p.display());
    }
}

/// The server died after a pane was closed and before its text was deleted.
#[test]
fn a_start_deletes_what_a_dead_server_left() {
    let home = Home::new("bkdead");
    let (mut s, [a, _]) = two_panes(&home);
    s.client().call("pane.close", json!({ "target": a }));
    s.stop();
    let name = format!("scrollback/{a}.bin");
    let own = home.dir.join("backups").join(lb_proto::VERSION).join(&name);
    let state = home.dir.join("state.json");
    let last_used_by = |version: &str, schema: Option<u32>| {
        let mut v: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&state).unwrap()).unwrap();
        v["saved_by"] = json!(version);
        if let Some(n) = schema {
            v["schema"] = json!(n);
        }
        std::fs::write(&state, v.to_string()).unwrap();
        std::fs::write(home.dir.join(&name), "ALPHA").unwrap();
    };

    // This version.
    std::fs::write(&own, "ALPHA").unwrap();
    let mut s = restored(&home);
    assert!(!own.exists());
    assert_eq!(copies(&home, "BRAVO").len(), 2);
    s.stop();

    // Another one: the copy made of what it left has none either.
    last_used_by("0.2.0", None);
    let mut s = restored(&home);
    let kept = home.dir.join("backups/0.2.0");
    assert!(kept.join("state.json").exists() && !kept.join(&name).exists());
    s.stop();

    // One whose state is not fully understood here: nothing is taken for closed.
    last_used_by("99.0.0", Some(99));
    let _s = restored(&home);
    assert!(home.dir.join("backups/99.0.0").join(&name).exists());
}

/// A server that is done with its start: the socket is there before the state is read, and calls
/// are answered after.
fn restored(home: &Home) -> Server {
    let s = Server::start(home);
    s.client().call("state.get", json!({}));
    s
}
