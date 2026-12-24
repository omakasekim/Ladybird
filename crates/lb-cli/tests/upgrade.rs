//! The files that `lb` itself keeps in the home (plans, worktree records, servers, trust), as the
//! real 0.6.0, 0.7.0 and 0.7.1 wrote them (lb-server/tests/fixtures/full-*).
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
    for version in ["0.6.0", "0.7.0", "0.7.1"] {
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
