//! Server-level integration tests for v0.2 session-tree methods (`pane.fork`, `run` lineage/agent/
//! resume/target params, `session.tree`, `session.export`, `session.import`) and `Pane.lineage`
//! backwards compatibility.

mod common;
use common::*;
use lb_proto::frame::{self, FRAME_JSON};
use lb_proto::model::Pane;
use serde_json::{Value, json};
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};

fn wait_for<F, T>(timeout_s: u64, what: &str, mut f: F) -> T
where
    F: FnMut() -> Option<T>,
{
    let t = Instant::now();
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(
            t.elapsed() < Duration::from_secs(timeout_s),
            "timeout waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn find_tab_of<'a>(state: &'a Value, pane_id: &str) -> Option<&'a Value> {
    fn contains(node: &Value, pane_id: &str) -> bool {
        if node.get("pane").and_then(Value::as_str) == Some(pane_id) {
            return true;
        }
        node.get("children")
            .and_then(Value::as_array)
            .is_some_and(|kids| kids.iter().any(|k| contains(k, pane_id)))
    }
    for s in state["sessions"].as_array()? {
        for t in s["tabs"].as_array()? {
            if contains(&t["layout"], pane_id) {
                return Some(t);
            }
        }
    }
    None
}

fn collect_panes(node: &Value, out: &mut Vec<String>) {
    if let Some(id) = node.get("pane").and_then(Value::as_str) {
        out.push(id.to_string());
    }
    if let Some(kids) = node.get("children").and_then(Value::as_array) {
        for k in kids {
            collect_panes(k, out);
        }
    }
}

#[test]
fn fork_records_lineage() {
    let home = Home::new("st-fork");
    let mut srv = Server::start(&home);
    let mut c = srv.client();

    let root = c.call(
        "run",
        json!({ "command": ["sleep", "300"], "label": "root" }),
    )["pane"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    let br1 = c.call("pane.fork", json!({ "target": "root", "label": "br1" }))["pane"].clone();
    let br1_id = br1["id"].as_str().unwrap().to_string();
    assert_eq!(br1["label"], "br1");
    assert_eq!(br1["lineage"]["parent"], root);
    assert_eq!(br1["lineage"]["label"], "br1");
    assert!(br1["lineage"].get("block").is_none() || br1["lineage"]["block"].is_null());
    assert!(br1["lineage"]["forked_at"].as_u64().is_some());

    // Label that looks like a pane id -> bad_request.
    let e = c.call_raw("pane.fork", json!({ "target": "root", "label": "p9" }));
    assert_eq!(e["error"]["code"], "bad_request", "{e}");

    // Duplicate label -> conflict.
    let e = c.call_raw("pane.fork", json!({ "target": "root", "label": "br1" }));
    assert_eq!(e["error"]["code"], "conflict", "{e}");

    let st = c.call("state.get", json!({}));
    assert_eq!(st["panes"][&br1_id]["lineage"]["parent"], root);
    assert_eq!(st["panes"][&br1_id]["lineage"]["label"], "br1");
    assert!(
        st["panes"][&br1_id]["lineage"].get("block").is_none()
            || st["panes"][&br1_id]["lineage"]["block"].is_null()
    );

    // Lineage persists across graceful restart via state.json.
    drop(c);
    srv.stop();
    let state_json: Value =
        serde_json::from_slice(&std::fs::read(home.dir.join("state.json")).unwrap()).unwrap();
    let persisted = state_json["panes"]
        .as_object()
        .unwrap()
        .values()
        .find(|p| p["id"] == br1_id)
        .expect("br1 persisted in state.json");
    assert_eq!(persisted["lineage"]["parent"], root);
    assert_eq!(persisted["lineage"]["label"], "br1");

    let srv2 = Server::start(&home);
    let mut c2 = srv2.client();
    let st2 = c2.call("state.get", json!({}));
    assert_eq!(st2["panes"][&br1_id]["label"], "br1");
    assert_eq!(st2["panes"][&br1_id]["lineage"]["parent"], root);
    assert_eq!(st2["panes"][&br1_id]["lineage"]["label"], "br1");
    assert!(
        st2["panes"][&br1_id]["lineage"].get("block").is_none()
            || st2["panes"][&br1_id]["lineage"]["block"].is_null()
    );
}

#[test]
fn fork_block_from_shell() {
    let home = Home::new("st-block");
    let srv = Server::start(&home);
    let mut c = srv.client();

    let sh = c.call("run", json!({ "command": "zsh" }))["pane"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Wait for initial OSC 133 prompt block so the shell is ready.
    wait_for(10, "initial OSC 133 prompt block", || {
        let b = c.call("pane.blocks", json!({ "target": sh }));
        (!b["blocks"].as_array().unwrap().is_empty()).then_some(())
    });

    c.call("pane.input", json!({ "target": sh, "data": "echo one\r" }));
    let finished_id = wait_for(10, "finished OSC 133 block", || {
        let b = c.call("pane.blocks", json!({ "target": sh }));
        b["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|blk| blk["output_end"].is_number())
            .and_then(|blk| blk["id"].as_u64())
    });

    let f1 = c.call("pane.fork", json!({ "target": sh }))["pane"].clone();
    assert_eq!(f1["lineage"]["block"], finished_id, "{f1}");

    let f2 = c.call("pane.fork", json!({ "target": sh, "block": 99 }))["pane"].clone();
    assert_eq!(f2["lineage"]["block"], 99, "{f2}");

    let e = c.call_raw("pane.fork", json!({ "target": sh, "block": "x" }));
    assert_eq!(e["error"]["code"], "bad_request", "{e}");
}

#[test]
fn fork_claude_uses_fork_session() {
    let home = Home::new("st-claude");
    let script = home.dir.join("user/claude");
    std::fs::write(
        &script,
        "#!/usr/bin/env bash\necho \"FAKE_CLAUDE_ARGS:$*\"\nsleep 300\n",
    )
    .unwrap();
    let mut perms = std::fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script, perms).unwrap();
    let path = script.to_str().unwrap().to_string();

    let srv = Server::start(&home);
    let mut c = srv.client();

    let orig = c.call("run", json!({ "command": [path] }))["pane"].clone();
    assert_eq!(orig["agent"], "claude", "{orig}");
    let orig_id = orig["id"].as_str().unwrap().to_string();

    let forked = c.call("pane.fork", json!({ "target": orig_id }))["pane"].clone();
    assert_eq!(
        forked["command"],
        json!([path, "--continue", "--fork-session"]),
        "{forked}"
    );
}

#[test]
fn run_params() {
    let home = Home::new("st-run");
    let srv = Server::start(&home);
    let mut c = srv.client();

    let p_root = c.call(
        "run",
        json!({ "command": ["sleep", "300"], "label": "p-root" }),
    )["pane"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    let child = c.call(
        "run",
        json!({
            "command": ["sleep", "300"],
            "resume": ["x", "--continue"],
            "agent": "codex",
            "lineage": { "parent": "p-root", "label": "l" },
        }),
    )["pane"]
        .clone();
    let child_id = child["id"].as_str().unwrap().to_string();
    assert_eq!(child["resume"], json!(["x", "--continue"]));
    assert_eq!(child["agent"], "codex");
    assert_eq!(child["lineage"]["parent"], p_root);
    assert_eq!(child["lineage"]["label"], "l");
    assert!(child["lineage"].get("origin").is_none() || child["lineage"]["origin"].is_null());

    // Unknown parent without origin -> not_found.
    let e = c.call_raw(
        "run",
        json!({
            "command": ["sleep", "300"],
            "lineage": { "parent": "no-such-pane" },
        }),
    );
    assert_eq!(e["error"]["code"], "not_found", "{e}");

    // Unknown parent with origin -> parent stored verbatim and origin kept.
    let remote = c.call(
        "run",
        json!({
            "command": ["sleep", "300"],
            "lineage": { "parent": "remote-42", "origin": "otherhost" },
        }),
    )["pane"]
        .clone();
    assert_eq!(remote["lineage"]["parent"], "remote-42");
    assert_eq!(remote["lineage"]["origin"], "otherhost");

    // Bogus agent -> bad_request.
    let e = c.call_raw(
        "run",
        json!({ "command": ["sleep", "300"], "agent": "bogus" }),
    );
    assert_eq!(e["error"]["code"], "bad_request", "{e}");

    // target + split:"below" splits the target pane (same tab as target), not the active pane.
    let st_before = c.call("state.get", json!({}));
    let target_tab_id = find_tab_of(&st_before, &p_root).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let active_tab_id = find_tab_of(&st_before, remote["id"].as_str().unwrap()).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(target_tab_id, active_tab_id);

    let split_pane = c.call(
        "run",
        json!({
            "command": ["sleep", "300"],
            "target": p_root,
            "split": "below",
        }),
    )["pane"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let st_after = c.call("state.get", json!({}));
    let split_tab = find_tab_of(&st_after, &split_pane).unwrap();
    assert_eq!(split_tab["id"], target_tab_id);
    assert_eq!(split_tab["layout"]["split"], "column");
    let mut leaves = Vec::new();
    collect_panes(&split_tab["layout"], &mut leaves);
    assert!(leaves.contains(&p_root));
    assert!(leaves.contains(&split_pane));
    // Also verify child metadata is visible in state.get.
    assert_eq!(st_after["panes"][&child_id]["agent"], "codex");
}

#[test]
fn tree_shape() {
    let home = Home::new("st-tree");
    let srv = Server::start(&home);
    let mut c = srv.client();

    let sess = c.call(
        "session.create",
        json!({ "name": "work", "command": ["sleep", "300"] }),
    );
    let root = sess["pane"]["id"].as_str().unwrap().to_string();
    c.call("pane.label", json!({ "target": root, "label": "root" }));

    let a = c.call("pane.fork", json!({ "target": "root", "label": "a" }))["pane"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let b = c.call("pane.fork", json!({ "target": "a", "label": "b" }))["pane"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let c_id = c.call("pane.fork", json!({ "target": "root", "label": "c" }))["pane"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    let gone = c.call(
        "run",
        json!({ "command": ["sleep", "300"], "label": "gone", "split": "right" }),
    )["pane"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let orphan = c.call("pane.fork", json!({ "target": "gone", "label": "orphan" }))["pane"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    c.call("pane.close", json!({ "target": "gone" }));

    let t = c.call("session.tree", json!({}));
    let sessions = t["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["name"], "work");
    let roots = sessions[0]["roots"].as_array().unwrap();
    assert_eq!(roots.len(), 2, "{t}");

    let r0 = &roots[0];
    assert_eq!(r0["pane"], root);
    let r0_kids = r0["children"].as_array().unwrap();
    assert_eq!(r0_kids.len(), 2);
    assert_eq!(r0_kids[0]["pane"], a);
    assert_eq!(r0_kids[0]["children"][0]["pane"], b);
    assert_eq!(r0_kids[1]["pane"], c_id);

    let r1 = &roots[1];
    assert_eq!(r1["pane"], orphan);
    assert_eq!(r1["detached"], true);
    assert_eq!(r1["parent"], gone);

    // Filter by session name works.
    let tf = c.call("session.tree", json!({ "session": "work" }));
    assert_eq!(tf["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(tf["sessions"][0]["name"], "work");
    assert_eq!(tf["sessions"][0]["roots"], t["sessions"][0]["roots"]);

    // Unknown session -> not_found.
    let e = c.call_raw("session.tree", json!({ "session": "no-such-session" }));
    assert_eq!(e["error"]["code"], "not_found", "{e}");
}

#[test]
fn export_import_roundtrip() {
    let home = Home::new("st-expimp");
    let srv = Server::start(&home);
    let mut c = srv.client();

    let e1_cmd = json!([
        "sh",
        "-c",
        r#"printf "\033[1;31mRED\033[0m hello\n"; sleep 300"#
    ]);
    let e1_id = c.call("run", json!({ "command": e1_cmd, "label": "e1" }))["pane"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let e2_id = c.call(
        "run",
        json!({ "command": ["sleep", "300"], "label": "e2", "split": "right" }),
    )["pane"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    c.wait_text("e1", "hello", 10);

    let doc = c.call("session.export", json!({}));
    assert_eq!(doc["format"], "ladybird.session");
    assert_eq!(doc["version"], 1);
    let panes = doc["panes"].as_object().unwrap();
    assert_eq!(panes.len(), 2);
    assert!(panes[&e1_id]["scrollback_b64"].is_string());
    assert!(panes[&e2_id]["scrollback_b64"].is_string());
    assert_eq!(panes[&e1_id]["label"], "e1");
    assert_eq!(panes[&e2_id]["label"], "e2");
    assert_eq!(panes[&e1_id]["command"], e1_cmd);
    assert_eq!(panes[&e2_id]["command"], json!(["sleep", "300"]));
    assert_eq!(doc["session"]["tabs"][0]["layout"]["split"], "row");

    let doc_no_sb = c.call("session.export", json!({ "scrollback": false }));
    for (_id, p) in doc_no_sb["panes"].as_object().unwrap() {
        assert!(p.get("scrollback_b64").is_none(), "{p}");
    }

    // Import without run: copies get a shell + hint + sanitized scrollback.
    let imp = c.call("session.import", json!({ "doc": doc, "name": "copy" }));
    assert_eq!(imp["session"]["name"], "copy");
    let map = imp["panes"].as_object().unwrap();
    assert_eq!(map.len(), 2);
    let e1_copy = map[&e1_id].as_str().unwrap().to_string();
    let e2_copy = map[&e2_id].as_str().unwrap().to_string();

    let cap = c.wait_text(&e1_copy, "imported; was running", 10);
    assert!(cap.contains("hello"), "expected hello in copy:\n{cap}");

    let st = c.call("state.get", json!({}));
    assert_eq!(st["panes"][&e1_copy]["label"], "e1-2");
    assert_eq!(st["panes"][&e2_copy]["label"], "e2-2");
    assert_ne!(st["panes"][&e1_copy]["command"], e1_cmd);
    assert_ne!(st["panes"][&e2_copy]["command"], json!(["sleep", "300"]));
    let copy_layout = &imp["session"]["tabs"][0]["layout"];
    assert_eq!(copy_layout["split"], "row");
    assert_eq!(copy_layout["children"][0]["pane"], e1_copy);
    assert_eq!(copy_layout["children"][1]["pane"], e2_copy);

    // Import with run:true runs the original command (hello appears twice).
    let imp_run = c.call("session.import", json!({ "doc": doc, "run": true }));
    let e1_run = imp_run["panes"][&e1_id].as_str().unwrap().to_string();
    let cap_run = wait_for(10, "hello appearing twice in run:true import", || {
        let text = c.call(
            "pane.capture",
            json!({ "target": e1_run, "scrollback": true }),
        )["text"]
            .as_str()
            .unwrap()
            .to_string();
        (text.matches("hello").count() >= 2).then_some(text)
    });
    assert!(cap_run.matches("hello").count() >= 2, "{cap_run}");
}

#[test]
fn import_rejects_bad_docs() {
    let home = Home::new("st-badimp");
    let srv = Server::start(&home);
    let mut c = srv.client();

    let p1 = c.call("run", json!({ "command": ["sleep", "300"] }))["pane"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let valid = c.call("session.export", json!({}));
    let before_count = c.call("state.get", json!({}))["sessions"]
        .as_array()
        .unwrap()
        .len();

    // Missing doc.
    let e = c.call_raw("session.import", json!({}));
    assert_eq!(e["error"]["code"], "bad_request", "{e}");

    // Wrong format.
    let mut d = valid.clone();
    d["format"] = json!("wrong.format");
    let e = c.call_raw("session.import", json!({ "doc": d }));
    assert_eq!(e["error"]["code"], "bad_request", "{e}");

    // Version 2.
    let mut d = valid.clone();
    d["version"] = json!(2);
    let e = c.call_raw("session.import", json!({ "doc": d }));
    assert_eq!(e["error"]["code"], "bad_request", "{e}");

    // Layout naming an unknown pane.
    let mut d = valid.clone();
    d["session"]["tabs"][0]["layout"] = json!({ "pane": "p999" });
    let e = c.call_raw("session.import", json!({ "doc": d }));
    assert_eq!(e["error"]["code"], "bad_request", "{e}");

    // Same pane used twice in layout.
    let mut d = valid.clone();
    d["session"]["tabs"][0]["layout"] = json!({
        "split": "row",
        "ratios": [0.5, 0.5],
        "children": [{ "pane": p1 }, { "pane": p1 }],
    });
    let e = c.call_raw("session.import", json!({ "doc": d }));
    assert_eq!(e["error"]["code"], "bad_request", "{e}");

    // > 64 tabs.
    let mut d = valid.clone();
    let tabs: Vec<Value> = (0..65)
        .map(|i| {
            json!({
                "title": format!("t{i}"),
                "layout": { "pane": p1 },
                "active_pane": p1,
                "zoomed": null,
            })
        })
        .collect();
    d["session"]["tabs"] = Value::Array(tabs);
    let e = c.call_raw("session.import", json!({ "doc": d }));
    assert_eq!(e["error"]["code"], "bad_request", "{e}");

    let after_count = c.call("state.get", json!({}))["sessions"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(after_count, before_count);
}

/// `into` adds the tabs to a session that is there. What the user looks at stays as it is.
#[test]
fn import_into_a_session_adds_tabs_and_moves_nothing() {
    let home = Home::new("st-into");
    let srv = Server::start(&home);
    let mut c = srv.client();
    c.call(
        "run",
        json!({ "command": ["sleep", "300"], "label": "one" }),
    );
    let doc = c.call("session.export", json!({ "scrollback": false }));
    c.call("session.create", json!({ "name": "other" }));
    let before = c.call("state.get", json!({}));
    let first = before["sessions"][0].clone();
    // Without a name, `session.export` takes the session that was shown last.
    let last = json!({ "scrollback": false });
    let shown = c.call("session.export", last.clone());
    assert_eq!(shown["session"]["name"], "other");

    // By its id and by its name; `name` is for a new session and changes nothing here.
    for (n, into) in [(2, &first["id"]), (3, &first["name"])] {
        let r = c.call(
            "session.import",
            json!({ "doc": doc, "into": into, "name": "unused" }),
        );
        assert_eq!(r["session"]["id"], first["id"]);
        assert_eq!(r["session"]["tabs"].as_array().unwrap().len(), n);
        assert_eq!(r["failed"], json!([]));
    }
    let after = c.call("state.get", json!({}));
    assert_eq!(after["sessions"].as_array().unwrap().len(), 2);
    let s = &after["sessions"][0];
    assert_eq!(s["name"], first["name"]);
    assert_eq!(s["tabs"][0], first["tabs"][0]);
    assert_eq!(s["active_tab"], first["active_tab"]);
    assert_eq!(c.call("session.export", last)["session"], shown["session"]);
    for (i, label) in [(1, "one-2"), (2, "one-3")] {
        let pane = s["tabs"][i]["layout"]["pane"].as_str().unwrap();
        assert_eq!(after["panes"][pane]["label"], label);
    }
}

/// Everything is checked before the first pane is made, so a refused document leaves nothing.
#[test]
fn a_refused_import_leaves_no_pane_behind() {
    let home = Home::new("st-refused");
    let srv = Server::start(&home);
    let mut c = srv.client();
    c.call("run", json!({ "command": ["sleep", "300"] }));
    let p2 = c.call(
        "run",
        json!({ "command": ["sleep", "300"], "split": "right" }),
    )["pane"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let doc = c.call("session.export", json!({}));
    let there = |c: &mut Client| {
        let st = c.call("state.get", json!({}));
        let count = |v: &Value| v.as_object().map_or(0, serde_json::Map::len);
        (
            count(&st["panes"]),
            st["sessions"].as_array().unwrap().len(),
        )
    };
    assert_eq!(there(&mut c), (2, 1));

    let e = c.call_raw("session.import", json!({ "doc": doc, "into": "nowhere" }));
    assert_eq!(e["error"]["code"], "not_found", "{e}");
    assert_eq!(there(&mut c), (2, 1));

    // Only the second pane's text is broken: the first one was made by then.
    let mut d = doc.clone();
    d["panes"][&p2]["scrollback_b64"] = json!("not base64!");
    let e = c.call_raw("session.import", json!({ "doc": d }));
    assert_eq!(e["error"]["code"], "bad_request", "{e}");
    assert_eq!(there(&mut c), (2, 1));
}

#[test]
fn import_sanitizes_scrollback() {
    let home = Home::new("st-sanitize");
    let srv = Server::start(&home);
    let mut c = srv.client();

    let orig = c.call("session.create", json!({}))["pane"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let mut doc = c.call("session.export", json!({}));
    let evil = b"\x1b]7711;resume=touch PWNED\x07\x1b]52;c;aGk=\x07\x1b]0;evil-title\x07\x1b[6n\x1b[21tSAFE-TEXT\r\n";
    doc["panes"][&orig]["scrollback_b64"] = json!(b64(evil));

    // Separate client subscribed to clipboard events.
    let mut sub = srv.client();
    sub.call("events.subscribe", json!({ "kinds": ["clipboard"] }));
    sub.s
        .set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();

    let imp = c.call("session.import", json!({ "doc": doc, "name": "sanitized" }));
    let copy_id = imp["panes"][&orig].as_str().unwrap().to_string();

    let cap = c.wait_text(&copy_id, "SAFE-TEXT", 10);

    // Ensure no clipboard event arrives within 1 s.
    let mut buf = Vec::new();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(1) {
        if let Some(f) = sub.backlog.pop_front() {
            if let Frame::Json(v) = f {
                assert_ne!(v["event"], "clipboard", "unexpected clipboard event: {v}");
            }
            continue;
        }
        let mut tmp = [0u8; 4096];
        match common::read_on(&mut sub.s, &mut tmp) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                while let Some((k, p, used)) = frame::decode_frame(&buf).unwrap() {
                    if k == FRAME_JSON {
                        let v: Value = serde_json::from_slice(p).unwrap();
                        assert_ne!(v["event"], "clipboard", "unexpected clipboard event: {v}");
                    }
                    buf.drain(..used);
                }
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(e) => panic!("subscriber read failed: {e}"),
        }
    }

    let st = c.call("state.get", json!({}));
    let p = &st["panes"][&copy_id];
    assert!(p["resume"].is_null(), "resume should be null: {p}");
    assert_ne!(
        p["title"], "evil-title",
        "title should not be evil-title: {p}"
    );

    let cap_latest = c.call(
        "pane.capture",
        json!({ "target": copy_id, "scrollback": true }),
    )["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(cap.contains("SAFE-TEXT") && cap_latest.contains("SAFE-TEXT"));
    assert!(
        !cap_latest.contains("^[["),
        "unexpected escape echo in shell:\n{cap_latest}"
    );
    assert!(
        !cap_latest.contains("[1;1R"),
        "unexpected cursor report in shell:\n{cap_latest}"
    );
    assert!(
        !cap_latest.contains(";1R") && !cap_latest.contains(";2R"),
        "unexpected DSR report in shell:\n{cap_latest}"
    );
}

#[test]
fn lineage_lb_proto_compat() {
    let old_json = json!({
        "id": "p1",
        "label": null,
        "title": "zsh",
        "cwd": "/tmp",
        "command": ["zsh"],
        "pid": 1234,
        "cols": 80,
        "rows": 24,
        "status": {
            "state": "idle",
            "reason": null,
            "since": 0,
            "source": "heuristic"
        },
        "agent": null,
        "exit_code": null,
        "resume": null,
        "created_at": 0
    });
    let pane: Pane = serde_json::from_value(old_json).unwrap();
    assert!(pane.lineage.is_none());

    let serialized = serde_json::to_value(&pane).unwrap();
    assert!(
        serialized.get("lineage").is_none(),
        "lineage key should be omitted when None: {serialized}"
    );
}
