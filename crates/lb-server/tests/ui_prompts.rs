//! Lua `ui.pick` / `ui.input`: `timeout_s` is honoured, and a connection that cannot answer
//! (an `lb do` client with no event subscription) gets null at once instead of blocking the Lua
//! thread.

mod common;

use common::{Frame, Home, Server};
use serde_json::json;
use std::time::{Duration, Instant};

#[test]
fn unsubscribed_connection_gets_null_immediately() {
    let home = Home::new("uinull");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let t = Instant::now();
    let r = c.call(
        "lua.exec",
        json!({ "code": "return tostring(ladybird.ui.pick { title = 'x', items = { 'a' } })" }),
    );
    assert_eq!(r["result"], "nil", "{r}");
    let r = c.call(
        "lua.exec",
        json!({ "code": "return tostring(ladybird.ui.input { title = 'x' })" }),
    );
    assert_eq!(r["result"], "nil", "{r}");
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
    // The Lua thread is free: a following chunk runs right away.
    assert_eq!(
        c.call("lua.exec", json!({ "code": "return 1 + 1" }))["result"],
        2
    );
}

#[test]
fn subscribed_connection_times_out_after_timeout_s() {
    let home = Home::new("uitimeout");
    let srv = Server::start(&home);
    let mut c = srv.client();
    c.call("events.subscribe", json!({ "kinds": ["notify"] }));
    let t = Instant::now();
    c.send_json(&json!({ "id": 700, "method": "lua.exec", "params": {
        "code": "return tostring(ladybird.ui.pick { title = 'x', items = { 'a' }, timeout = 1 })" } }));
    let mut asked = false;
    let res = loop {
        assert!(t.elapsed() < Duration::from_secs(20), "no answer");
        match c.read_frame() {
            Frame::Json(v) if v["event"] == "ui.request" => asked = true,
            Frame::Json(v) if v["id"] == 700 => break v,
            _ => {}
        }
    };
    assert!(asked, "the subscribed client is asked");
    assert_eq!(res["result"]["result"], "nil", "{res}");
    let e = t.elapsed();
    assert!(
        e >= Duration::from_millis(900) && e < Duration::from_secs(10),
        "{e:?}"
    );
}
