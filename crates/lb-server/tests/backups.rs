//! `backups/` follows what the user removes (docs/SECURITY.md, "Copies of the state").

#![cfg(unix)]

mod common;

use common::*;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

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

/// `kill -9`, or a computer that is switched off, while the server copies its state at a stop: at
/// the next start the copy is a whole one, the earlier or the new, whenever it happened.
#[test]
fn a_server_killed_while_it_copies_leaves_a_whole_copy() {
    const FILES: usize = 1500;
    let home = Home::new("bkkill");
    let mut s = Server::start(&home);
    s.client().call(
        "session.create",
        json!({ "name": "kept", "command": ["/bin/cat"] }),
    );
    // Enough of them that copying and deleting take a while. The server does not read these names.
    let many = home.dir.join("fleets");
    std::fs::create_dir_all(&many).unwrap();
    for i in 0..FILES {
        std::fs::write(many.join(format!(".x{i}.json")), "{}").unwrap();
    }
    s.stop();
    let dir = home.dir.join("backups");
    let own = dir.join(lb_proto::VERSION);
    let count = |d: &Path| std::fs::read_dir(d.join("fleets")).map_or(0, Iterator::count);
    assert_eq!(count(&own), FILES);

    let new = dir.join(format!(".new-{}", lb_proto::VERSION));
    let ends = |s: &mut Server, after: Option<Duration>| {
        let pid = s.pid() as i32;
        // SAFETY: the process is our child and has not been waited for.
        assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
        let t = Instant::now();
        // On a busy computer the server can be done before this looks again.
        while !new.exists() && s.child.as_mut().unwrap().try_wait().unwrap().is_none() {
            assert!(t.elapsed() < Duration::from_secs(20), "no copy was begun");
            std::thread::yield_now();
        }
        let t = Instant::now();
        match after {
            Some(d) => std::thread::sleep(d),
            None => {
                let c = s.child.as_mut().unwrap();
                while c.try_wait().unwrap().is_none() {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
        s.kill9();
        t.elapsed()
    };
    let whole = ends(&mut restored(&home), None);
    const TIMES: u32 = 8;
    let mut cut = 0;
    for i in 0..TIMES {
        let after = whole * i / TIMES;
        ends(&mut restored(&home), Some(after));
        cut += usize::from(new.exists() || !own.exists() || count(&own) != FILES);
        let _s = restored(&home);
        let state = std::fs::read(own.join("state.json"))
            .unwrap_or_else(|e| panic!("killed after {after:?} of {whole:?}: no copy: {e}"));
        let state: serde_json::Value = serde_json::from_slice(&state).unwrap();
        assert!(state.to_string().contains("\"kept\""));
        assert_eq!(count(&own), FILES, "killed after {after:?} of {whole:?}");
        let left: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().collect();
        assert_eq!(left.len(), 1, "{left:?}");
    }
    assert!(cut > 0, "no kill came in the middle");
}

/// No copy can be made, at a stop and at an upgrade, on a disk that takes no byte: the copies there
/// are stay whole, and the server starts and stops all the same. Links and clones need no room, so
/// the copy is made to fail with a file where its folder has to go.
#[test]
fn a_full_disk_costs_no_copy() {
    let home = Home::new("bkfull");
    let mut s = Server::start(&home);
    s.client().call(
        "session.create",
        json!({ "name": "kept", "command": ["/bin/cat"] }),
    );
    s.stop();
    let dir = home.dir.join("backups");
    let own = dir.join(lb_proto::VERSION);
    let names = || {
        let mut v: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| !n.starts_with(".new-"))
            .collect();
        v.sort();
        v
    };
    let before = std::fs::read(own.join("state.json")).unwrap();
    let in_the_way = |version: &str| dir.join(format!(".new-{version}"));

    let block = in_the_way(lb_proto::VERSION);
    std::fs::write(&block, "").unwrap();
    let mut s = full(&home);
    s.client().call("state.get", json!({}));
    // SAFETY: the process is our child and has not been waited for.
    unsafe { libc::kill(s.pid() as i32, libc::SIGTERM) };
    let status = s.child.as_mut().unwrap().wait().unwrap();
    s.child = None;
    assert!(status.success(), "{status}");
    assert_eq!(std::fs::read(own.join("state.json")).unwrap(), before);
    assert_eq!(names(), [lb_proto::VERSION]);
    std::fs::remove_file(block).unwrap();

    // Another version was here, and there is no room to keep what it left.
    let state = home.dir.join("state.json");
    let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(&state).unwrap()).unwrap();
    v["saved_by"] = json!("99.0.0");
    std::fs::remove_file(&state).unwrap();
    std::fs::write(&state, v.to_string()).unwrap();
    let block = in_the_way("99.0.0");
    std::fs::write(&block, "").unwrap();
    let mut s = full(&home);
    // The first one that listens is told.
    let mut c = s.client();
    c.call("events.subscribe", json!({ "events": ["notify"] }));
    let body = loop {
        let next = c.backlog.pop_front();
        if let Frame::Json(v) = next.unwrap_or_else(|| c.read_frame())
            && v["data"]["title"] == "Another Ladybird version used this home"
        {
            break v["data"]["body"].as_str().unwrap().to_string();
        }
    };
    assert!(
        body.contains("Keeping a copy of what it left failed"),
        "{body}"
    );
    let st = c.call("state.get", json!({}));
    assert!(st.to_string().contains("\"kept\""), "{st}");
    s.kill9();
    let earlier = format!("{}-earlier", lb_proto::VERSION);
    assert_eq!(names(), [earlier.as_str()]);
    let kept = std::fs::read(dir.join(&earlier).join("state.json")).unwrap();
    assert_eq!(kept, before);

    // With room again.
    std::fs::remove_file(block).unwrap();
    let mut s = restored(&home);
    assert!(dir.join("99.0.0/state.json").exists());
    s.stop();
    assert_eq!(names(), [lb_proto::VERSION, &earlier, "99.0.0"]);
}

/// A server that cannot write a single byte to any file, as on a full disk.
fn full(home: &Home) -> Server {
    use std::os::unix::process::CommandExt;
    let sock = home.dir.join("ladybird.sock");
    let _ = std::fs::remove_file(&sock);
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_ladybirdd"));
    cmd.args(["--home", home.dir.to_str().unwrap(), "--port", "0"])
        .env("HOME", home.dir.join("user"))
        .env("SHELL", "/bin/sh")
        .env("LADYBIRD_NO_OSASCRIPT", "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // SAFETY: only async-signal-safe calls between fork and exec.
    unsafe {
        cmd.pre_exec(|| {
            libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
            let none = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            match libc::setrlimit(libc::RLIMIT_FSIZE, &none) {
                0 => Ok(()),
                _ => Err(std::io::Error::last_os_error()),
            }
        });
    }
    let mut child = cmd.spawn().unwrap();
    let t = Instant::now();
    while std::os::unix::net::UnixStream::connect(&sock).is_err() {
        assert!(child.try_wait().unwrap().is_none(), "the server ended");
        assert!(t.elapsed() < Duration::from_secs(20), "it did not start");
        std::thread::sleep(Duration::from_millis(10));
    }
    Server {
        child: Some(child),
        home: home.dir.clone(),
    }
}
