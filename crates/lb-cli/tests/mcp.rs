//! `lb mcp` driven by a scripted JSON-RPC client over stdio, against a real ladybirdd in a temp
//! home. Covers both protocol eras (2026-07-28 per-request metadata, legacy `initialize`), the
//! protocol error paths, and every tool end to end (fake agents only).

mod common;

use common::{Mcp, Server};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

#[test]
#[ignore]
fn __serve() {
    common::serve_if_asked()
}

fn meta() -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientInfo": { "name": "test-client", "version": "1" },
        "io.modelcontextprotocol/clientCapabilities": {}
    })
}

/// Modern tools/call; returns the `result`.
fn call(m: &mut Mcp, id: i64, name: &str, args: Value) -> Value {
    let r = m.request(
        json!(id),
        "tools/call",
        json!({ "name": name, "arguments": args, "_meta": meta() }),
    );
    assert!(r.get("error").is_none(), "{name}: {r}");
    let res = r["result"].clone();
    assert_eq!(res["resultType"], "complete", "{res}");
    res
}

fn call_ok(m: &mut Mcp, id: i64, name: &str, args: Value) -> Value {
    let res = call(m, id, name, args);
    assert_eq!(res["isError"], false, "{name}: {res}");
    // Structured content is mirrored as JSON text (or plain text for capture).
    assert_eq!(res["content"][0]["type"], "text");
    res["structuredContent"].clone()
}

#[test]
fn legacy_handshake() {
    let srv = Server::start("mcp-legacy");
    let mut m = Mcp::start(&srv, &[], &[]);
    let r = m.request(
        json!(1),
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "legacy", "version": "0" }
        }),
    );
    let res = &r["result"];
    assert_eq!(res["protocolVersion"], "2025-06-18");
    assert_eq!(res["serverInfo"]["name"], "ladybird");
    assert!(res["capabilities"]["tools"].is_object());
    assert!(
        res.get("resultType").is_none(),
        "legacy results stay legacy"
    );
    // Unknown legacy version: we offer our newest legacy one.
    let r = m.request(
        json!("x"),
        "initialize",
        json!({ "protocolVersion": "2099-01-01", "capabilities": {} }),
    );
    assert_eq!(r["id"], "x");
    assert_eq!(r["result"]["protocolVersion"], "2025-11-25");
    m.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
    let r = m.request(json!(2), "tools/list", json!({}));
    let tools = r["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    for want in [
        "list_panes",
        "run",
        "wait",
        "capture",
        "send",
        "set_status",
        "notify",
        "fork_pane",
        "session_tree",
        "pending_prompts",
    ] {
        assert!(names.contains(&want), "missing tool {want}");
    }
    for t in tools {
        assert_eq!(t["inputSchema"]["type"], "object");
        assert!(t["description"].as_str().unwrap().len() > 20);
    }
    let r = m.request(json!(3), "ping", json!({}));
    assert_eq!(r["result"], json!({}));
    assert!(m.finish().success());
}

#[test]
fn modern_discover_and_version_errors() {
    let srv = Server::start("mcp-modern");
    let mut m = Mcp::start(&srv, &[], &[]);
    let r = m.request(json!("d1"), "server/discover", json!({ "_meta": meta() }));
    let res = &r["result"];
    assert_eq!(res["resultType"], "complete");
    let versions: Vec<&str> = res["supportedVersions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(versions[0], "2026-07-28");
    assert!(versions.contains(&"2025-06-18"));
    assert!(res["capabilities"]["tools"].is_object());
    assert_eq!(
        res["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
        "ladybird"
    );
    assert!(res["instructions"].as_str().unwrap().contains("Ladybird"));

    let r = m.request(json!(2), "tools/list", json!({ "_meta": meta() }));
    assert_eq!(r["result"]["resultType"], "complete");
    assert!(r["result"]["tools"].as_array().unwrap().len() >= 10);

    let mut bad = meta();
    bad["io.modelcontextprotocol/protocolVersion"] = json!("1900-01-01");
    let r = m.request(json!(3), "tools/list", json!({ "_meta": bad }));
    assert_eq!(r["error"]["code"], -32022);
    assert_eq!(r["error"]["data"]["requested"], "1900-01-01");
    assert!(
        r["error"]["data"]["supported"]
            .as_array()
            .unwrap()
            .contains(&json!("2026-07-28"))
    );

    let mut nocaps = meta();
    nocaps
        .as_object_mut()
        .unwrap()
        .remove("io.modelcontextprotocol/clientCapabilities");
    let r = m.request(json!(4), "tools/list", json!({ "_meta": nocaps }));
    assert_eq!(r["error"]["code"], -32602);
    assert!(m.finish().success());
}

#[test]
fn protocol_errors() {
    let srv = Server::start("mcp-errors");
    let mut m = Mcp::start(&srv, &[], &[]);
    m.send_raw("{not json");
    let r = m.recv();
    assert_eq!(r["error"]["code"], -32700);
    assert_eq!(r["id"], Value::Null);

    m.send(&json!([{ "jsonrpc": "2.0", "id": 1, "method": "ping" }]));
    assert_eq!(m.recv()["error"]["code"], -32600);

    let r = m.request(json!(5), "no/such", json!({ "_meta": meta() }));
    assert_eq!(r["error"]["code"], -32601);

    let r = m.request(
        json!(6),
        "tools/call",
        json!({ "name": "rm_rf", "arguments": {}, "_meta": meta() }),
    );
    assert_eq!(r["error"]["code"], -32602);

    // Notifications get no response: the next message is the ping's.
    m.send(&json!({ "jsonrpc": "2.0", "method": "notifications/whatever", "params": {} }));
    let r = m.request(json!(7), "ping", json!({ "_meta": meta() }));
    assert_eq!(r["id"], 7);

    // A tool execution error is a result with isError, not a protocol error.
    let res = call(&mut m, 8, "capture", json!({ "target": "p999" }));
    assert_eq!(res["isError"], true);
    assert!(
        res["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("not_found")
    );
    let res = call(&mut m, 9, "capture", json!({}));
    assert_eq!(res["isError"], true);
    assert!(m.finish().success());
}

#[test]
fn tools_end_to_end() {
    let srv = Server::start("mcp-tools");
    let mut m = Mcp::start(&srv, &[], &[]);

    // run + wait: output comes back in one call.
    let r = call_ok(
        &mut m,
        1,
        "run",
        json!({ "argv": ["sh", "-c", "echo mcp-marker-$((40+2)); exit 3"], "label": "job",
                "wait": true, "timeout_s": 20 }),
    );
    assert_eq!(r["exit_code"], 3, "{r}");
    assert_eq!(r["state"], "failed");
    assert!(
        r["output"].as_str().unwrap().contains("mcp-marker-42"),
        "{r}"
    );
    let job = r["pane"]["id"].as_str().unwrap().to_string();
    assert_eq!(r["pane"]["label"], "job");

    // A long-lived pane to type into.
    let r = call_ok(
        &mut m,
        2,
        "run",
        json!({ "command": "read x; echo got:$x; sleep 300", "label": "reader", "split": "right",
                "target": "job" }),
    );
    let reader = r["pane"]["id"].as_str().unwrap().to_string();
    std::thread::sleep(Duration::from_millis(300));
    let r = call_ok(
        &mut m,
        3,
        "send",
        json!({ "target": "reader", "text": "hello", "enter": true }),
    );
    assert_eq!(r["sent"], 6);
    srv.until(10, "reader echoes", || {
        let r = call_ok(
            &mut m,
            4,
            "capture",
            json!({ "target": "reader", "lines": 20 }),
        );
        r["text"]
            .as_str()
            .unwrap()
            .contains("got:hello")
            .then_some(())
    });

    // list_panes: both panes, same tab, with status.
    let r = call_ok(&mut m, 5, "list_panes", json!({}));
    let panes = r["panes"].as_array().unwrap();
    let find = |id: &str| panes.iter().find(|p| p["id"] == id).cloned().unwrap();
    assert_eq!(find(&job)["status"]["state"], "failed");
    assert_eq!(find(&reader)["label"], "reader");
    assert_eq!(find(&job)["tab"], find(&reader)["tab"]);
    assert!(find(&reader).get("pid").is_none(), "brief pane only");

    // set_status / notify against an explicit target.
    call_ok(
        &mut m,
        6,
        "set_status",
        json!({ "target": "reader", "state": "waiting", "reason": "needs review" }),
    );
    let p = srv.pane(&reader);
    assert_eq!(p["status"]["state"], "waiting");
    assert_eq!(p["status"]["reason"], "needs review");
    call_ok(
        &mut m,
        7,
        "notify",
        json!({ "title": "t", "body": "b", "target": "reader" }),
    );
    // set_status with no target and no $LADYBIRD_PANE: a tool error that says why.
    let res = call(&mut m, 8, "set_status", json!({ "state": "done" }));
    assert_eq!(res["isError"], true);

    // fork_pane records lineage; session_tree shows it.
    let r = call_ok(
        &mut m,
        9,
        "fork_pane",
        json!({ "target": "reader", "label": "alt", "direction": "below" }),
    );
    let fork = r["pane"]["id"].as_str().unwrap().to_string();
    assert_eq!(r["pane"]["lineage"]["parent"], reader.as_str());
    assert_eq!(r["pane"]["lineage"]["label"], "alt");
    let t = call_ok(&mut m, 10, "session_tree", json!({}));
    let s = t.to_string();
    assert!(s.contains(&format!("\"pane\":\"{fork}\"")), "{s}");

    // wait (exit) with a timeout on a pane that keeps running → tool error naming its state.
    let t0 = Instant::now();
    let res = call(
        &mut m,
        11,
        "wait",
        json!({ "target": "reader", "timeout_s": 1 }),
    );
    assert_eq!(res["isError"], true);
    assert!(
        res["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("timed out")
    );
    assert!(t0.elapsed() < Duration::from_secs(5));

    // capture of the last block of a non-shell pane: not_found as a tool error.
    let res = call(
        &mut m,
        12,
        "capture",
        json!({ "target": "job", "block": "last" }),
    );
    assert_eq!(res["isError"], true);
    assert!(m.finish().success());
}

#[test]
fn agent_prompts_and_answers() {
    let srv = Server::start("mcp-agent");
    let claude = srv.script("claude", common::FAKE_AGENT);
    let mut m = Mcp::start(&srv, &[], &[]);
    let r = call_ok(
        &mut m,
        1,
        "run",
        json!({ "argv": [common::path_str(&claude), "do it"], "label": "worker" }),
    );
    let id = r["pane"]["id"].as_str().unwrap().to_string();
    assert_eq!(r["pane"]["agent"], "claude");
    let r = call_ok(
        &mut m,
        2,
        "wait",
        json!({ "target": "worker", "states": ["waiting"], "timeout_s": 15 }),
    );
    assert_eq!(r["state"], "waiting");
    assert_eq!(r["pane"], id.as_str());
    let r = call_ok(&mut m, 3, "pending_prompts", json!({}));
    let pending = r["pending"].as_array().unwrap();
    assert_eq!(pending.len(), 1, "{r}");
    let prompt = pending[0]["prompt"].as_str().unwrap();
    assert!(prompt.contains("Do you want to make this edit"), "{prompt}");
    assert!(prompt.contains("1. Yes"), "{prompt}");
    call_ok(
        &mut m,
        4,
        "send",
        json!({ "target": "worker", "text": "1" }),
    );
    let r = call_ok(
        &mut m,
        5,
        "wait",
        json!({ "target": "worker", "states": ["done", "failed"], "timeout_s": 15 }),
    );
    assert_eq!(r["state"], "done");
    let r = call_ok(&mut m, 6, "capture", json!({ "target": "worker" }));
    assert!(r["text"].as_str().unwrap().contains("answered: 1"));
    let r = call_ok(&mut m, 7, "pending_prompts", json!({}));
    assert_eq!(r["pending"], json!([]));
    assert!(m.finish().success());
}

#[test]
fn calls_run_concurrently_and_cancel() {
    let srv = Server::start("mcp-conc");
    let mut m = Mcp::start(&srv, &[], &[]);
    call_ok(
        &mut m,
        1,
        "run",
        json!({ "argv": ["sleep", "300"], "label": "slow" }),
    );
    // A 3 s wait in flight must not hold up a capture sent after it.
    m.send(&json!({ "jsonrpc": "2.0", "id": 10, "method": "tools/call",
        "params": { "name": "wait", "arguments": { "target": "slow", "timeout_s": 3 }, "_meta": meta() } }));
    m.send(&json!({ "jsonrpc": "2.0", "id": 11, "method": "tools/call",
        "params": { "name": "capture", "arguments": { "target": "slow" }, "_meta": meta() } }));
    let first = m.recv();
    assert_eq!(first["id"], 11, "capture answered first: {first}");
    // Cancel the wait: its response must never be sent.
    m.send(
        &json!({ "jsonrpc": "2.0", "method": "notifications/cancelled",
        "params": { "requestId": 10, "reason": "test" } }),
    );
    std::thread::sleep(Duration::from_millis(3500));
    let r = m.request(json!(12), "ping", json!({}));
    assert_eq!(r["id"], 12, "the cancelled wait must not answer: {r}");
    assert!(m.finish().success());
}

#[test]
fn read_only_mode() {
    let srv = Server::start("mcp-ro");
    let mut m = Mcp::start(&srv, &["--read-only"], &[]);
    let r = m.request(json!(1), "tools/list", json!({ "_meta": meta() }));
    let names: Vec<String> = r["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        names,
        [
            "list_panes",
            "wait",
            "capture",
            "session_tree",
            "attention",
            "pending_prompts",
            "plan_status",
            "search_history",
            "search_scrollback",
            // These read git without hooks, fsmonitor or external diff (worktree::read_command).
            "fleet_list",
            "fleet_show",
            "fleet_compare"
        ]
    );
    let r = m.request(
        json!(2),
        "tools/call",
        json!({ "name": "run", "arguments": { "command": "true" }, "_meta": meta() }),
    );
    assert_eq!(r["error"]["code"], -32602);
    let st = srv.call("state.get", json!({}));
    assert_eq!(st["panes"], json!({}), "nothing was run");
    assert!(m.finish().success());
}

#[test]
fn own_pane_defaults_from_env() {
    let srv = Server::start("mcp-self");
    let r = srv.call("run", json!({ "command": ["sleep", "300"], "label": "me" }));
    let me = r["pane"]["id"].as_str().unwrap().to_string();
    // As if the agent's MCP server runs inside pane `me`.
    let mut m = Mcp::start(&srv, &[], &[("LADYBIRD_PANE", me.as_str())]);
    call_ok(
        &mut m,
        1,
        "set_status",
        json!({ "state": "working", "reason": "compiling" }),
    );
    assert_eq!(srv.pane(&me)["status"]["reason"], "compiling");
    // Panes it runs become its children in the session tree.
    let r = call_ok(&mut m, 2, "run", json!({ "argv": ["sleep", "300"] }));
    assert_eq!(r["pane"]["lineage"]["parent"], me.as_str());
    let r = call_ok(&mut m, 3, "list_panes", json!({ "blocks": 0 }));
    let mine = r["panes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == me.as_str())
        .cloned()
        .unwrap();
    assert_eq!(mine["self"], true);
    assert!(m.finish().success());
}

#[test]
fn attention_tools_and_wait_until() {
    let srv = Server::start("mcp-attn");
    let claude = srv.script("claude", common::FAKE_AGENT);
    let mut m = Mcp::start(&srv, &[], &[]);
    let r = call_ok(
        &mut m,
        1,
        "run",
        json!({ "argv": [common::path_str(&claude)], "label": "asker" }),
    );
    let id = r["pane"]["id"].as_str().unwrap().to_string();
    let r = call_ok(
        &mut m,
        2,
        "wait",
        json!({ "target": "asker", "until": "prompt", "timeout_s": 15 }),
    );
    assert_eq!(r["attention"]["need"], "approval", "{r}");
    let r = call_ok(&mut m, 3, "attention", json!({ "agents": true }));
    let rows = r["panes"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{r}");
    assert_eq!(rows[0]["pane"], id.as_str());
    assert!(
        rows[0]["last_line"]
            .as_str()
            .unwrap()
            .contains("Do you want to make this edit"),
        "{r}"
    );
    call_ok(&mut m, 4, "send", json!({ "target": "asker", "text": "1" }));
    let r = call_ok(
        &mut m,
        5,
        "wait",
        json!({ "target": "asker", "until": "idle", "timeout_s": 15 }),
    );
    assert_ne!(r["state"], "working", "{r}");
    call_ok(&mut m, 6, "ack_attention", json!({ "target": "asker" }));
    let res = call(
        &mut m,
        7,
        "wait",
        json!({ "target": "asker", "until": "later" }),
    );
    assert_eq!(res["isError"], true);
    let res = call(
        &mut m,
        8,
        "wait",
        json!({ "target": "asker", "until": "idle", "states": ["done"] }),
    );
    assert_eq!(res["isError"], true);
    assert!(m.finish().success());
}
