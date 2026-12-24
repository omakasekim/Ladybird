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

/// Who asks for the exit code gets what a shell would say: 128 and the signal, if one ended the program.
#[test]
fn a_signal_is_in_the_exit_code() {
    let home = Home::new("exitsig");
    let srv = Server::start(&home);
    let mut c = srv.client();
    for (sig, code) in [(1, 129), (2, 130), (9, 137), (15, 143)] {
        let sh = format!("kill -{sig} $$; sleep 9");
        let r = c.call("run", json!({ "command": ["sh", "-c", sh] }));
        let w = c.call(
            "wait",
            json!({ "target": r["pane"]["id"], "timeout_s": 20 }),
        );
        assert_eq!(w["exit_code"], code, "signal {sig}: {w}");
        assert_eq!(w["status"]["state"], "failed", "signal {sig}: {w}");
    }
    // A program that says so itself.
    let r = c.call("run", json!({ "command": ["sh", "-c", "exit 129"] }));
    let w = c.call(
        "wait",
        json!({ "target": r["pane"]["id"], "timeout_s": 20 }),
    );
    assert_eq!(w["exit_code"], 129, "{w}");
}

/// What a script starts can be asked to end like any other program. The server's own threads do not hear these signals
/// (src/handover/signals.rs), and a program inherits that from the thread that starts it.
#[test]
fn programs_of_scripts_hear_signals() {
    let home = Home::new("exitlua");
    let srv = Server::start(&home);
    let code = r#"
        local ok, how, n = os.execute("kill -TERM $$; exit 3")
        local p = io.popen("kill -TERM $$; echo went on")
        local said, _, why = p:read("a"), p:close()
        return table.concat({ tostring(ok), how, n, said, why }, " ")
    "#;
    let r = srv.client().call("lua.exec", json!({ "code": code }));
    assert_eq!(r["result"], "nil signal 15  signal");
}
