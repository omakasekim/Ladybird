//! The status of a program that ended is final: output parsed just before the exit must not put
//! an older status back.
#![cfg(unix)]

mod common;

use common::{Home, Server};
use serde_json::json;
use std::time::Duration;

#[test]
fn a_late_status_never_replaces_the_exit() {
    let home = Home::new("exitst");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let mut wrong = Vec::new();
    for round in 0..40 {
        let panes: Vec<String> = (0..8)
            .map(|i| {
                let r = c.call(
                    "run",
                    json!({ "command": ["sh", "-c", "echo hi; exit 3"], "label": format!("x{i}") }),
                );
                r["pane"]["id"].as_str().unwrap().to_string()
            })
            .collect();
        for p in &panes {
            let w = c.call("wait", json!({ "target": p, "timeout_s": 20 }));
            if w["status"]["state"] != "failed" {
                wrong.push(format!("round {round} {p}, wait: {}", w["status"]));
            }
        }
        std::thread::sleep(Duration::from_millis(30));
        let state = c.call("state.get", json!({}));
        for p in &panes {
            let s = &state["panes"][p.as_str()]["status"];
            if s["state"] != "failed" {
                wrong.push(format!("round {round} {p}, afterwards: {s}"));
            }
            c.call("pane.close", json!({ "target": p }));
        }
    }
    assert!(wrong.is_empty(), "{} of 320: {wrong:#?}", wrong.len());
}
