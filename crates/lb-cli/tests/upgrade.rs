//! The files that `lb` itself keeps in the home (plans, worktree records, servers, trust), as the
//! real 0.6.0, 0.7.0, 0.7.1 and 0.9.0 wrote them (lb-server/tests/fixtures/full-*).
#![cfg(unix)]

mod common;

use common::Server;
use std::path::Path;

#[test]
#[ignore]
fn __serve() {
    common::serve_if_asked()
}

#[test]
fn what_an_older_lb_kept_is_still_read() {
    for version in ["0.6.0", "0.7.0", "0.7.1", "0.9.0"] {
        let s = Server::start(&format!("up{}", version.replace('.', "")));
        let from = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../lb-server/tests/fixtures")
            .join(format!("full-{version}"));
        for f in ["plans", "worktrees"] {
            std::fs::create_dir_all(s.home.join(f)).unwrap();
            for e in std::fs::read_dir(from.join(f)).unwrap() {
                let e = e.unwrap();
                std::fs::copy(e.path(), s.home.join(f).join(e.file_name())).unwrap();
            }
        }
        for f in ["servers.json", "trusted.json"] {
            std::fs::copy(from.join(f), s.home.join(f)).unwrap();
        }
        let plan = s.json(&["plan", "status", "kept-plan"]).to_string();
        assert!(plan.contains("succeeded"), "{version}: {plan}");
        // Its repository is gone, which must not hide the record.
        let trees = s.json(&["agent", "worktrees"]).to_string();
        assert!(trees.contains("lb/helper"), "{version}: {trees}");
        let servers = s.json(&["servers"]).to_string();
        assert!(servers.contains("\"far\""), "{version}: {servers}");
        let out = s.lb(&["runbook", "ls"]);
        assert!(out.status.success(), "{version}: {out:?}");
    }
}

/// An `lb` that finds a newer version's home does not start its own server there by accident.
#[test]
fn an_older_lb_starts_no_server_on_a_newer_home() {
    let mut s = Server::start("newer");
    s.json(&["new", "kept"]);
    s.stop();
    let file = s.home.join("state.json");
    let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(v["saved_by"], lb_proto::VERSION);
    v["saved_by"] = "99.2.0".into();
    let newer = v.to_string();
    std::fs::write(&file, &newer).unwrap();

    let out = s
        .lb_cmd()
        .arg("ls")
        .env_remove("LADYBIRD_NO_AUTOSTART")
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    for part in ["last used by Ladybird 99.2.0", "--home", "lb server start"] {
        assert!(err.contains(part), "{err}");
    }
    assert!(!s.home.join("server.json").exists());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), newer, "untouched");

    // On purpose: what was there is kept.
    s.spawn();
    assert!(s.json(&["ls"]).to_string().contains("kept"));
    let copy = s.home.join("backups/99.2.0/state.json");
    assert_eq!(std::fs::read_to_string(copy).unwrap(), newer);
}
