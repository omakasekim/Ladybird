//! `lb ask` / `lb explain` (localai v0.5) against a real ladybirdd + zsh and a fake local
//! model server (Ollama NDJSON) on 127.0.0.1. No real model is needed.

mod common;

use common::Server;
use serde_json::{Value, json};
use std::io::Write;
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[test]
#[ignore]
fn __serve() {
    common::serve_if_asked()
}

fn text(o: &std::process::Output) -> (String, String) {
    (
        String::from_utf8_lossy(&o.stdout).into_owned(),
        String::from_utf8_lossy(&o.stderr).into_owned(),
    )
}

/// A fake Ollama: every request gets the same streamed answer. Returns its base URL and the
/// request bodies seen.
fn fake_model(answer_parts: &'static [&'static str]) -> (String, Arc<Mutex<Vec<String>>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s2 = seen.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
            let mut req = Vec::new();
            let mut tmp = [0u8; 8192];
            let body = loop {
                let n = common::read_on(&mut s, &mut tmp).unwrap_or(0);
                if n == 0 {
                    break String::new();
                }
                req.extend_from_slice(&tmp[..n]);
                let r = String::from_utf8_lossy(&req).into_owned();
                if let Some(i) = r.find("\r\n\r\n") {
                    let len: usize = r[..i]
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().to_owned())
                        })
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(0);
                    if req.len() >= i + 4 + len {
                        break r[i + 4..].to_owned();
                    }
                }
            };
            s2.lock().unwrap().push(body);
            let _ = s.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nTransfer-Encoding: chunked\r\n\r\n",
            );
            for p in answer_parts {
                let line = format!("{}\n", json!({"message":{"content":p},"done":false}));
                let _ = s.write_all(format!("{:x}\r\n{line}\r\n", line.len()).as_bytes());
                let _ = s.flush();
                std::thread::sleep(Duration::from_millis(10));
            }
            let done = format!("{}\n", json!({"message":{"content":""},"done":true}));
            let _ = s.write_all(format!("{:x}\r\n{done}\r\n0\r\n\r\n", done.len()).as_bytes());
        }
    });
    (base, seen)
}

fn set_ai(srv: &Server, ai: &str) {
    std::fs::write(
        srv.home.join("init.lua"),
        format!("ladybird.set {{ ai = {ai} }}\n"),
    )
    .unwrap();
    let r = srv.call("config.reload", json!({}));
    assert_eq!(r["ok"], true, "{r}");
}

#[test]
fn ask_and_explain_end_to_end() {
    let srv = Server::start("ask");
    let (base, seen) = fake_model(&[
        "The flag is misspelled.\n",
        "\u{1b}[31mTry\u{1b}[0m:\n```sh\n",
        "ls /tmp\n```\n",
    ]);
    let r = srv.call("session.create", json!({ "name": "w" }));
    let id = r["pane"]["id"].as_str().unwrap().to_string();
    srv.until(15, "first prompt", || {
        let b = srv.call("pane.blocks", json!({ "target": id }));
        (!b["blocks"].as_array()?.is_empty()).then_some(())
    });
    let failing = "printf 'TOK''EN=%s%s\\nboom\\n' super secretvalue1; ls --bogus-flag /tmp";
    srv.call(
        "pane.input",
        json!({ "target": id, "data": format!("{failing}\n") }),
    );
    srv.until(15, "the failing block", || {
        let b = srv.call("pane.blocks", json!({ "target": id }));
        b["blocks"]
            .as_array()?
            .iter()
            // 1 from the `ls` of a Mac, 2 from GNU's.
            .any(|x| x["exit_code"].as_i64().is_some_and(|c| c != 0))
            .then_some(())
    });
    srv.call(
        "pane.input",
        json!({ "target": id, "data": "echo later-ok\n" }),
    );
    srv.until(15, "two finished blocks", || {
        let b = srv.call("pane.blocks", json!({ "target": id }));
        let bl = b["blocks"].as_array()?;
        bl.iter()
            .any(|x| x["command"] == "echo later-ok" && !x["output_end"].is_null())
            .then_some(())
    });

    // Off by default: refused, nothing sent.
    let o = srv.lb(&["explain", "--pane", &id]);
    let (_, err) = text(&o);
    assert_eq!(o.status.code(), Some(1), "{err}");
    assert!(err.contains("local AI is off"), "{err}");

    // --dry-run works while off and shows the redacted prompt.
    let o = srv.lb(&["explain", "--pane", &id, "--dry-run"]);
    let (out, err) = text(&o);
    assert!(o.status.success(), "{err}");
    assert!(out.contains("note: ai.enabled is false"), "{out}");
    assert!(out.contains("model: qwen2.5:1.5b"), "{out}");
    assert!(out.contains(&format!("$ {failing}")), "{out}");
    assert!(out.contains("boom"), "{out}");
    assert!(!out.contains("supersecretvalue1"), "{out}");
    assert!(out.contains("[redacted]"), "{out}");
    assert!(!out.contains("later-ok"), "last failed, not last: {out}");

    // Enabled, pointed at the fake: streams the cleaned answer.
    set_ai(
        &srv,
        &format!(r#"{{ enabled = true, endpoint = "{base}" }}"#),
    );
    let o = srv.lb(&["explain", "--pane", &id]);
    let (out, err) = text(&o);
    assert!(o.status.success(), "{err}");
    assert!(err.contains("asking qwen2.5:1.5b at 127.0.0.1:"), "{err}");
    assert_eq!(
        out,
        "The flag is misspelled.\n[31mTry[0m:\n```sh\nls /tmp\n```\n"
    );
    {
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        let body: Value = serde_json::from_str(&seen[0]).unwrap();
        let user = body["messages"][1]["content"].as_str().unwrap();
        assert!(
            user.contains("boom") && !user.contains("supersecretvalue1"),
            "{user}"
        );
        assert_eq!(body["model"], "qwen2.5:1.5b");
    }

    // --json: one object with the suggested command (single line, no newline).
    let v = srv.json(&[
        "ask",
        "--pane",
        &id,
        "--last-failed",
        "--model",
        "qwen2.5:7b",
        "what",
        "now?",
    ]);
    assert_eq!(v["suggested_command"], "ls /tmp");
    assert_eq!(v["pane"], id.as_str());
    let body: Value = serde_json::from_str(&seen.lock().unwrap()[1]).unwrap();
    assert_eq!(body["model"], "qwen2.5:7b");
    assert!(
        body["messages"][1]["content"]
            .as_str()
            .unwrap()
            .ends_with("Question: what now?")
    );

    // --no-context: only the (redacted) question.
    let o = srv.lb(&["ask", "--no-context", "is", "token=hunter2abc", "ok?"]);
    assert!(o.status.success(), "{}", text(&o).1);
    let body: Value = serde_json::from_str(&seen.lock().unwrap()[2]).unwrap();
    let user = body["messages"][1]["content"].as_str().unwrap();
    assert_eq!(user, "Question: is [redacted] ok?");

    // Private pane: refused before anything is sent.
    srv.call("history.private", json!({ "target": id, "on": true }));
    let o = srv.lb(&["explain", "--pane", &id]);
    assert_eq!(o.status.code(), Some(1));
    assert!(text(&o).1.contains("private"), "{}", text(&o).1);
    srv.call("history.private", json!({ "target": id, "on": false }));
    assert_eq!(seen.lock().unwrap().len(), 3);

    // A non-loopback endpoint is refused without allow_remote.
    set_ai(
        &srv,
        r#"{ enabled = true, endpoint = "http://192.0.2.7:11434" }"#,
    );
    let o = srv.lb(&["explain", "--pane", &id]);
    assert_eq!(o.status.code(), Some(1));
    assert!(
        text(&o).1.contains("not a loopback address"),
        "{}",
        text(&o).1
    );
    let o = srv.lb(&["explain", "--pane", &id, "--dry-run"]);
    assert!(
        text(&o).0.contains("note: would be refused"),
        "{}",
        text(&o).0
    );
    assert_eq!(seen.lock().unwrap().len(), 3);
}
