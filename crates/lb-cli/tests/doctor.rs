//! `lb doctor` against a live headless server, then offline (it must never start one).

mod common;

use common::Server;
use serde_json::Value;

#[test]
#[ignore]
fn __serve() {
    common::serve_if_asked()
}

fn check<'a>(r: &'a Value, id: &str) -> &'a Value {
    r["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == id)
        .unwrap_or_else(|| panic!("no check {id} in {r}"))
}

#[test]
fn doctor_reports_live_server_and_journal_then_stays_offline() {
    let mut srv = Server::start("doctor");
    srv.json(&["new", "doc"]);
    let r = srv.json(&["doctor", "--no-probe"]);
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(check(&r, "server")["level"], "ok", "{r}");
    assert!(
        check(&r, "server")["summary"]
            .as_str()
            .unwrap()
            .contains(lb_proto::VERSION)
    );
    assert_eq!(check(&r, "locks")["level"], "ok");
    let state = check(&r, "state")["summary"].as_str().unwrap().to_string();
    assert!(state.contains("1 session"), "{state}");
    assert!(state.contains("journal"), "{state}");
    assert_eq!(check(&r, "gpu")["level"], "skip");
    srv.stop();

    let out = srv.lb(&["doctor", "--no-probe"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("not running"), "{text}");
    assert!(
        !srv.home.join("server.json").exists(),
        "doctor started a server"
    );
}
