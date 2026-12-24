//! `lb history`, `lb search` and the MCP `search_history` tool against a real ladybirdd and a
//! real zsh with shell integration, in a temp home.

mod common;

use common::{Mcp, Server};
use serde_json::{Value, json};

#[test]
#[ignore]
fn __serve() {
    common::serve_if_asked()
}

fn text(o: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

/// `lb history --json`, which ends with 1 while there is nothing to show.
fn found(srv: &Server, args: &[&str]) -> Value {
    let o = srv.lb(&[&["--json", "history"], args].concat());
    serde_json::from_slice(&o.stdout).unwrap_or_else(|e| panic!("{e}: {}", text(&o)))
}

#[test]
fn history_search_show_rerun_and_scrollback_search() {
    let srv = Server::start("hist-cli");
    let work = srv.user.join("proj");
    std::fs::create_dir_all(&work).unwrap();
    let r = srv.call(
        "session.create",
        json!({ "name": "w", "cwd": work.to_str().unwrap() }),
    );
    let id = r["pane"]["id"].as_str().unwrap().to_string();
    srv.until(15, "first prompt", || {
        let b = srv.call("pane.blocks", json!({ "target": id }));
        (!b["blocks"].as_array()?.is_empty()).then_some(())
    });
    for line in [
        "echo cli-hist-one",
        "ls /nonexistent-dir-xyz",
        " echo hidden-by-space",
        "echo marker-scroll-42",
    ] {
        srv.call(
            "pane.input",
            json!({ "target": id, "data": format!("{line}\n") }),
        );
    }
    let entries = srv.until(15, "4 history entries", || {
        let v = found(&srv, &["-n", "10"]);
        let e = v["entries"].as_array()?.clone();
        (e.len() >= 3 && e[0]["command"] == "echo marker-scroll-42").then_some(e)
    });
    let cmds: Vec<&str> = entries
        .iter()
        .map(|e| e["command"].as_str().unwrap())
        .collect();
    assert!(
        !cmds.iter().any(|c| c.contains("hidden-by-space")),
        "{cmds:?}"
    );
    // Human output: newest last, failed marked.
    let o = srv.lb(&["history", "-n", "10"]);
    let human = text(&o);
    assert!(o.status.success(), "{human}");
    let lines: Vec<&str> = human.lines().collect();
    assert!(
        lines.last().unwrap().contains("echo marker-scroll-42"),
        "{human}"
    );
    assert!(human.contains("✗"), "{human}");
    assert!(
        human.contains("~/proj") || human.contains("proj"),
        "{human}"
    );
    // Query + filters.
    let v = srv.json(&["history", "cli-hist"]);
    assert_eq!(v["entries"].as_array().unwrap().len(), 1, "{v}");
    let v = srv.json(&["history", "--failed"]);
    assert_eq!(v["entries"][0]["command"], "ls /nonexistent-dir-xyz", "{v}");
    let v = srv.json(&["history", "--cwd", work.to_str().unwrap(), "--since", "1h"]);
    assert!(v["entries"].as_array().unwrap().len() >= 3, "{v}");
    let o = srv.lb(&["history", "no-such-command-anywhere"]);
    assert_eq!(o.status.code(), Some(1));
    // Show with output.
    let one = entries
        .iter()
        .find(|e| e["command"] == "echo cli-hist-one")
        .unwrap();
    let hid = one["id"].as_i64().unwrap().to_string();
    let o = srv.lb(&["history", "--show", &hid]);
    let shown = text(&o);
    assert!(
        shown.contains("echo cli-hist-one") && shown.contains("\ncli-hist-one"),
        "{shown}"
    );
    // Re-run into a new pane (a new tab), in the recorded cwd.
    let v = srv.json(&["history", "--rerun", &hid]);
    let new_pane = v["pane"]["id"].as_str().unwrap().to_string();
    assert_ne!(new_pane, id);
    srv.until(15, "re-run recorded", || {
        let v = found(&srv, &["--pane", &new_pane]);
        (v["entries"][0]["command"] == "echo cli-hist-one").then_some(())
    });
    let p = srv.pane(&new_pane);
    assert!(p["cwd"].as_str().unwrap().ends_with("/proj"), "{p}");

    // Scrollback search across panes; jump focuses the pane.
    let o = srv.lb(&["search", "marker-scroll-\\d+"]);
    let out = text(&o);
    assert!(o.status.success(), "{out}");
    assert!(out.contains(&format!("{id}:")), "{out}");
    let v = srv.json(&["search", "cli-hist-one"]);
    let ms = v["servers"][0]["result"]["matches"]
        .as_array()
        .unwrap()
        .clone();
    let panes: Vec<&str> = ms.iter().map(|m| m["pane"].as_str().unwrap()).collect();
    assert!(
        panes.contains(&id.as_str()) && panes.contains(&new_pane.as_str()),
        "{v}"
    );
    let v = srv.json(&["search", "marker-scroll-42", "--jump", "1"]);
    assert_eq!(v["reveal"]["pane"], id.as_str(), "{v}");
    let o = srv.lb(&["search", "zzz-not-there-zzz"]);
    assert_eq!(o.status.code(), Some(1));

    // Private toggle from inside the pane.
    let o = srv.lb_env(&["history", "--private", "on"], &[("LADYBIRD_PANE", &id)]);
    assert!(text(&o).contains("private"), "{}", text(&o));

    // MCP: read-only search_history.
    let mut m = Mcp::start(&srv, &["--read-only"], &[]);
    let meta = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientInfo": { "name": "t", "version": "1" },
        "io.modelcontextprotocol/clientCapabilities": {}
    });
    let r = m.request(
        json!(1),
        "tools/call",
        json!({ "name": "search_history", "arguments": { "query": "cli-hist", "output": true }, "_meta": meta }),
    );
    let res = &r["result"];
    assert_eq!(res["isError"], false, "{r}");
    let e: &Value = &res["structuredContent"]["entries"][0];
    assert_eq!(e["command"], "echo cli-hist-one", "{r}");
    let t = res["content"][0]["text"].as_str().unwrap();
    assert!(
        t.contains("echo cli-hist-one") && t.contains("cli-hist-one\n"),
        "{t}"
    );
    let r = m.request(
        json!(2),
        "tools/call",
        json!({ "name": "search_scrollback", "arguments": { "pattern": "marker-scroll" }, "_meta": meta }),
    );
    assert!(
        r["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("marker-scroll-42"),
        "{r}"
    );
    assert!(m.finish().success());
}
