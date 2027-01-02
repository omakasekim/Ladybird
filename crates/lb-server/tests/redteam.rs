//! Adversarial regressions from the v0.4.0 red-team pass (docs/SECURITY.md, "Red team v0.4.0").

mod common;

use common::*;
use serde_json::{Value, json};

/// A crafted `state.json` (or journal record) asking for a 65535x65535 pane must not make the
/// server allocate billions of cells on restore: sizes are clamped like `pane.resize`.
#[test]
fn restore_clamps_crafted_pane_sizes() {
    let home = Home::new("rtsize");
    let mut srv = Server::start(&home);
    let mut c = srv.client();
    let r = c.call("session.create", json!({ "name": "x", "command": ["cat"] }));
    let pane = r["pane"]["id"].as_str().unwrap().to_string();
    srv.stop();
    let path = home.dir.join("state.json");
    let mut st: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let panes = st["panes"].as_object_mut().unwrap();
    assert!(!panes.is_empty());
    for (_, p) in panes.iter_mut() {
        p["cols"] = json!(65535);
        p["rows"] = json!(65535);
    }
    std::fs::write(&path, serde_json::to_vec(&st).unwrap()).unwrap();
    let _ = std::fs::remove_file(home.dir.join("state.journal"));
    let srv = Server::start(&home);
    let mut c = srv.client();
    let s = c.call("state.get", json!({}));
    let p = &s["panes"][&pane];
    assert!(p["cols"].as_u64().unwrap() <= 1000, "{p}");
    assert!(p["rows"].as_u64().unwrap() <= 500, "{p}");
    // The terminal itself is small: capture answers and RSS stays far below a gigabyte.
    c.call("pane.capture", json!({ "target": pane }));
    assert!(srv.rss_kb() < 1_000_000, "rss {} KiB", srv.rss_kb());
}

/// A share-token guest over the WebSocket.
fn guest(port: u16, token: &str) -> tungstenite::WebSocket<std::net::TcpStream> {
    let tcp = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    tcp.set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .unwrap();
    tungstenite::client::client(format!("ws://127.0.0.1:{port}/ws?token={token}"), tcp)
        .unwrap()
        .0
}

fn guest_call(
    ws: &mut tungstenite::WebSocket<std::net::TcpStream>,
    id: u64,
    m: &str,
    p: &Value,
) -> Value {
    ws.send(tungstenite::Message::text(
        json!({ "id": id, "method": m, "params": p }).to_string(),
    ))
    .unwrap();
    loop {
        if let tungstenite::Message::Text(t) = common::message(ws).unwrap() {
            let v: Value = serde_json::from_str(t.as_str()).unwrap();
            if v["id"] == id {
                return v;
            }
        }
    }
}

/// Every API method, called by a viewer and by a controller scoped to pane A, aimed at pane B
/// (another session) by id and by label: only the documented read methods answer, and none of
/// them reaches B. Binary input frames for B are dropped too. Then the server is still up and B
/// got nothing.
#[test]
fn share_guests_cannot_reach_out_of_scope_through_any_method() {
    let home = Home::new("rtscope");
    let srv = Server::start(&home);
    let port = srv.info()["port"].as_u64().unwrap() as u16;
    let mut owner = srv.client();
    let a = owner.call(
        "session.create",
        json!({ "name": "one", "command": ["cat"] }),
    );
    let b = owner.call(
        "session.create",
        json!({ "name": "two", "command": ["cat"] }),
    );
    let a_id = a["pane"]["id"].as_str().unwrap().to_string();
    let b_id = b["pane"]["id"].as_str().unwrap().to_string();
    owner.call(
        "pane.label",
        json!({ "target": b_id, "label": "secretpane" }),
    );
    let mut methods: Vec<String> = owner.call("api.list", json!({}))["methods"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["name"].as_str().unwrap().to_string())
        .collect();
    for extra in [
        "presence.set",
        "presence.list",
        "share.create",
        "share.list",
        "share.revoke",
        "pane.tap",
        "pane.feed",
        "tcp.forward",
        "tcp.close",
        "history.search",
        "history.get",
        "history.delete",
        "history.private",
        "search.scrollback",
        "lua.exec",
        "server.stop",
    ] {
        if !methods.iter().any(|m| m == extra) {
            methods.push(extra.into());
        }
    }
    // Methods a guest may call at all (share.rs `scoped_method`).
    let allowed = [
        "api.list",
        "server.info",
        "state.get",
        "presence.list",
        "presence.set",
        // Rows of the shared panes only; `attention.answer` on B has to fail.
        "attention.list",
        "conn.binary",
        "conn.flow",
        "events.subscribe",
        "pane.attach",
        "pane.lines",
        "pane.detach",
        "pane.capture",
        "pane.blocks",
        "wait",
        "pane.resize",
        "pane.input",
    ];
    for read_only in [true, false] {
        let r = owner.call(
            "share.create",
            json!({ "pane": a_id, "read_only": read_only }),
        );
        let mut g = guest(port, r["token"].as_str().unwrap());
        let mut id = 0;
        for m in &methods {
            for target in [b_id.as_str(), "secretpane"] {
                id += 1;
                let p = json!({
                    "target": target, "pane": target, "session": "two", "id": "x",
                    "name": "x", "data": "pwn\n", "data_b64": "cHduCg==", "focus": target,
                    "timeout_s": 0.2, "query": "x", "code": "return 1", "key": "x",
                    "value": 1, "command": ["true"], "label": "y", "on": true,
                    "host": "127.0.0.1", "port": 1, "channel": 1, "cols": 10, "rows": 5,
                });
                let v = guest_call(&mut g, id, m, &p);
                let text = v.to_string();
                if allowed.contains(&m.as_str()) {
                    // (An error may echo the target the guest sent; a result must not name B.)
                    let res = v["result"].to_string();
                    assert!(
                        !res.contains(&format!("\"{b_id}\"")) && !res.contains("secretpane"),
                        "{m} leaked pane B: {text}"
                    );
                    if matches!(
                        m.as_str(),
                        "pane.attach"
                            | "pane.lines"
                            | "pane.detach"
                            | "pane.capture"
                            | "pane.blocks"
                            | "wait"
                            | "pane.resize"
                            | "pane.input"
                    ) {
                        assert!(v.get("error").is_some(), "{m} on B answered: {text}");
                    }
                } else {
                    assert!(v.get("error").is_some(), "{m} answered a guest: {text}");
                }
            }
        }
        // Binary input frame for B.
        let mut frame = vec![2u8];
        frame.extend_from_slice(&lb_proto::model::pane_number(&b_id).unwrap().to_le_bytes());
        frame.extend_from_slice(b"binary-pwn\n");
        g.send(tungstenite::Message::binary(frame)).unwrap();
    }
    std::thread::sleep(std::time::Duration::from_millis(300));
    let cap = owner.call("pane.capture", json!({ "target": b_id }));
    let text = cap["text"].as_str().unwrap();
    assert!(!text.contains("pwn"), "pane B got guest input: {text:?}");
    // The server is still running and B still exists.
    let st = owner.call("state.get", json!({}));
    assert!(st["panes"].get(&b_id).is_some());
}
