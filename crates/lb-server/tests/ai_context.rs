//! `ai.context` (localai v0.5): block selection, secret redaction, private-pane refusal,
//! against a real ladybirdd and zsh with shell integration in a temp home.

mod common;

use common::{Client, Home, Server};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

fn run(c: &mut Client, id: &str, line: &str) {
    c.call(
        "pane.input",
        json!({ "target": id, "data": format!("{line}\n") }),
    );
}

/// Wait until the newest finished block is `cmd`.
fn wait_block(c: &mut Client, id: &str, cmd: &str) -> Value {
    let t = Instant::now();
    loop {
        let b = c.call("pane.blocks", json!({ "target": id }));
        if let Some(x) = b["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|x| x["command"] == cmd && !x["output_end"].is_null())
        {
            return x.clone();
        }
        assert!(
            t.elapsed() < Duration::from_secs(15),
            "no finished block {cmd:?}: {b}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn ai_context_redacts_selects_and_refuses_private() {
    let home = Home::new("ai-ctx");
    std::fs::write(
        home.dir.join("init.lua"),
        r#"ladybird.set { shell = { "/bin/zsh", "-l" }, history = { exclude = { "corp-internal-[0-9]+" } } }"#,
    )
    .unwrap();
    let mut srv = Server::start(&home);
    let mut c = srv.client();
    let r = c.call("session.create", json!({ "name": "ai" }));
    let id = r["pane"]["id"].as_str().unwrap().to_string();
    let t = Instant::now();
    while c.call("pane.blocks", json!({ "target": id }))["blocks"]
        .as_array()
        .unwrap()
        .is_empty()
    {
        assert!(t.elapsed() < Duration::from_secs(15), "no prompt");
        std::thread::sleep(Duration::from_millis(50));
    }

    // A failing command whose output has secrets, then a passing one after it.
    let failing = "printf 'step %s\\n' 1 2 3; printf 'api_key=sk-ant-abcdefghijklmnopqrstuvwx\\nhost corp-internal-42 down\\nAuthorization: Bearer abc.def.ghi\\n'; sh -c 'exit 7'";
    run(&mut c, &id, failing);
    let fb = wait_block(&mut c, &id, failing);
    run(&mut c, &id, "echo fine");
    wait_block(&mut c, &id, "echo fine");

    // Default: the last finished block.
    let last = c.call("ai.context", json!({ "target": id }));
    assert_eq!(last["command"], "echo fine");
    assert_eq!(last["exit_code"], 0);
    assert_eq!(last["output"], "fine");

    // last_failed skips the passing one; secrets are redacted in the output.
    let f = c.call(
        "ai.context",
        json!({ "target": id, "block": "last_failed", "question": "why? my token=hunter2zz" }),
    );
    assert_eq!(f["block"], fb["id"]);
    assert_eq!(f["exit_code"], 7);
    let out = f["output"].as_str().unwrap();
    assert!(out.starts_with("step 1\nstep 2\nstep 3\n"), "{out:?}");
    for secret in ["sk-ant-abc", "corp-internal-42", "abc.def.ghi"] {
        assert!(!out.contains(secret), "{secret} leaked: {out:?}");
    }
    assert!(out.contains("[redacted]"), "{out:?}");
    assert!(
        !f["question"].as_str().unwrap().contains("hunter2zz"),
        "{f}"
    );
    assert!(f["redactions"].as_u64().unwrap() >= 4, "{f}");
    assert!(f["cwd"].as_str().is_some());

    // lines: only the tail, the rest counted.
    let t2 = c.call(
        "ai.context",
        json!({ "target": id, "block": fb["id"], "lines": 2 }),
    );
    assert_eq!(t2["omitted_lines"], 4, "{t2}");
    assert_eq!(t2["output"].as_str().unwrap().lines().count(), 2);

    // A leading-space command (kept out of history) is not sent either.
    run(&mut c, &id, " echo hidden-one");
    wait_block(&mut c, &id, "echo hidden-one");
    let e = c.call_raw("ai.context", json!({ "target": id, "block": "last" }));
    assert_eq!(e["error"]["code"], "conflict", "{e}");

    // Private pane: refused, with no text in the error.
    c.call("history.private", json!({ "target": id, "on": true }));
    let e = c.call_raw(
        "ai.context",
        json!({ "target": id, "block": "last_failed" }),
    );
    assert_eq!(e["error"]["code"], "conflict", "{e}");
    assert!(e["error"]["message"].as_str().unwrap().contains("private"));
    assert!(!e.to_string().contains("step 1"));
    c.call("history.private", json!({ "target": id, "on": false }));
    c.call(
        "ai.context",
        json!({ "target": id, "block": "last_failed" }),
    );

    // Global history.private refuses every pane.
    std::fs::write(
        home.dir.join("init.lua"),
        r#"ladybird.set { shell = { "/bin/zsh", "-l" }, history = { private = true } }"#,
    )
    .unwrap();
    c.call("config.reload", json!({}));
    let e = c.call_raw(
        "ai.context",
        json!({ "target": id, "block": "last_failed" }),
    );
    assert_eq!(e["error"]["code"], "conflict", "{e}");

    // No target: only the question is redacted.
    let q = c.call(
        "ai.context",
        json!({ "question": "is ghp_abcdefghijklmnopqrstuvwxyz0123456789 valid?" }),
    );
    assert_eq!(q["question"], "is [redacted] valid?");
    assert_eq!(q["redactions"], 1);

    // Bad params.
    let e = c.call_raw("ai.context", json!({ "target": "nope" }));
    assert_eq!(e["error"]["code"], "not_found");
    srv.stop();
}
