//! Command history (history.rs) and live scrollback search (search.rs) against a real
//! ladybirdd and real shells with integration, in temp homes.

mod common;

use common::{Client, Home, Server};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

fn wait_prompt(c: &mut Client, id: &str) {
    let t = Instant::now();
    loop {
        let b = c.call("pane.blocks", json!({ "target": id }));
        if !b["blocks"].as_array().unwrap().is_empty() {
            return;
        }
        assert!(
            t.elapsed() < Duration::from_secs(15),
            "no OSC 133 prompt: {b}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Poll history.search until an entry for `cmd` shows up.
fn wait_entry(c: &mut Client, pane: &str, cmd: &str) -> Value {
    let t = Instant::now();
    loop {
        let r = c.call(
            "history.search",
            json!({ "pane": pane, "limit": 1000, "output": true }),
        );
        if let Some(e) = r["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["command"] == cmd)
        {
            return e.clone();
        }
        assert!(
            t.elapsed() < Duration::from_secs(15),
            "no history entry for {cmd:?}: {r}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn commands(c: &mut Client, params: Value) -> Vec<String> {
    c.call("history.search", params)["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["command"].as_str().unwrap().to_string())
        .collect()
}

fn run(c: &mut Client, id: &str, line: &str) {
    c.call(
        "pane.input",
        json!({ "target": id, "data": format!("{line}\n") }),
    );
}

fn shell_records(name: &str, shell: &str) {
    let home = Home::new(&format!("hist-{name}"));
    std::fs::write(
        home.dir.join("init.lua"),
        format!(
            r#"ladybird.set {{ shell = {{ {shell} }}, history = {{ exclude = {{ "^deploy-prod" }} }} }}"#
        ),
    )
    .unwrap();
    let work = home.dir.join("user/work");
    std::fs::create_dir_all(&work).unwrap();
    let mut srv = Server::start(&home);
    let mut c = srv.client();
    let r = c.call(
        "session.create",
        json!({ "name": "hs", "cwd": work.to_str().unwrap() }),
    );
    let id = r["pane"]["id"].as_str().unwrap().to_string();
    wait_prompt(&mut c, &id);

    run(&mut c, &id, "echo hello-hist; seq 1 100");
    let e = wait_entry(&mut c, &id, "echo hello-hist; seq 1 100");
    assert_eq!(e["exit"], 0, "{e}");
    assert!(e["cwd"].as_str().unwrap().ends_with("/work"), "{e}");
    assert_eq!(e["session"], "hs");
    assert_eq!(e["pane"], id.as_str());
    assert!(e["host"].as_str().is_some_and(|h| !h.is_empty()));
    assert!(e["duration_ms"].as_i64().is_some(), "{e}");
    let head = e["output_head"].as_str().unwrap();
    let tail = e["output_tail"].as_str().unwrap();
    assert!(head.starts_with("hello-hist\n1\n2"), "{head:?}");
    assert!(tail.ends_with("99\n100"), "{tail:?}");
    assert!(
        !head.contains("\n50\n") && !tail.contains("\n50\n"),
        "middle not stored"
    );
    assert_eq!(e["output_lines"], 101);

    // Leading space: not recorded. Excluded patterns: not recorded. Failures: exit code.
    run(&mut c, &id, " echo space-secret");
    run(&mut c, &id, "export MY_API_TOKEN=abc123def");
    run(&mut c, &id, "deploy-prod --now 2>/dev/null");
    run(&mut c, &id, "sh -c 'exit 3'");
    let e = wait_entry(&mut c, &id, "sh -c 'exit 3'");
    assert_eq!(e["exit"], 3);
    run(&mut c, &id, "echo after-all");
    wait_entry(&mut c, &id, "echo after-all");
    let all = commands(&mut c, json!({ "limit": 100 }));
    assert!(!all.iter().any(|c| c.contains("space-secret")), "{all:?}");
    assert!(!all.iter().any(|c| c.contains("abc123def")), "{all:?}");
    assert!(!all.iter().any(|c| c.contains("deploy-prod")), "{all:?}");
    // Output secrets are redacted (the command itself does not look like a secret).
    run(&mut c, &id, "printf 'pass%sword=hunter2-xyz ok\\n' ''");
    let e = wait_entry(&mut c, &id, "printf 'pass%sword=hunter2-xyz ok\\n' ''");
    let head = e["output_head"].as_str().unwrap();
    assert!(!head.contains("hunter2"), "{head:?}");
    assert!(head.contains("[redacted]"), "{head:?}");

    // FTS queries and filters.
    assert_eq!(
        commands(&mut c, json!({ "query": "HELLO-hist" })),
        ["echo hello-hist; seq 1 100"]
    );
    assert_eq!(
        commands(&mut c, json!({ "failed": true })),
        ["sh -c 'exit 3'"]
    );
    assert!(commands(&mut c, json!({ "cwd": "/nonexistent" })).is_empty());
    let out = commands(&mut c, json!({ "query": "hello", "output": true }));
    assert!(
        out.contains(&"echo hello-hist; seq 1 100".to_string()),
        "{out:?}"
    );

    // Private pane: commands recorded, output never stored.
    let r = c.call("history.private", json!({ "target": id, "on": true }));
    assert_eq!(r["private"], true);
    run(&mut c, &id, "echo private-out-123");
    let e = wait_entry(&mut c, &id, "echo private-out-123");
    assert_eq!(e["output_head"], "", "{e}");
    assert_eq!(e["output_tail"], "");

    // The store is private and survives a restart.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let m = std::fs::metadata(home.dir.join("history.db"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(m & 0o777, 0o600);
    }
    let st = c.call("history.stats", json!({}));
    assert!(st["count"].as_i64().unwrap() >= 4, "{st}");
    assert_eq!(st["dropped"], 0);
    srv.stop();
    let srv2 = Server::start(&home);
    let mut c = srv2.client();
    let all = commands(&mut c, json!({ "limit": 100, "unique": true }));
    assert!(all.contains(&"echo after-all".to_string()), "{all:?}");
    // The pane is restored with its private flag.
    let r = c.call("history.private", json!({ "target": id }));
    assert_eq!(r["private"], false, "toggle without `on` flips it: was on");
}

#[test]
fn zsh_history_records_blocks() {
    shell_records("zsh", r#""/bin/zsh", "-l""#);
}

/// Nothing loads zsh's line editor before its first prompt: no /etc/zshrc with its bindkey and no .zshrc.
#[test]
fn a_bare_zsh_records_its_first_command() {
    shell_records("zsh-bare", r#""/bin/zsh", "-d", "-l""#);
}

#[test]
fn bash_history_records_blocks() {
    shell_records("bash", r#""/bin/bash", "-l""#);
}

#[test]
fn scrollback_search_across_panes() {
    let home = Home::new("hsearch");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let r = c.call("session.create", json!({ "name": "a" }));
    let p1 = r["pane"]["id"].as_str().unwrap().to_string();
    let r = c.call(
        "pane.split",
        json!({ "target": p1, "direction": "right", "command": ["/bin/sh", "-c", "i=0; while [ $i -lt 3000 ]; do echo row-$i; i=$((i+1)); done; echo found-in-p2 needle-777; sleep 30"] }),
    );
    let p2 = r["pane"]["id"].as_str().unwrap().to_string();
    let r = c.call(
        "session.create",
        json!({ "name": "b", "command": ["/bin/sh", "-c", "echo NEEDLE-777 in b; sleep 30"] }),
    );
    let p3 = r["pane"]["id"].as_str().unwrap().to_string();
    c.wait_text(&p2, "found-in-p2", 15);
    c.wait_text(&p3, "in b", 15);
    let r = c.call("search.scrollback", json!({ "pattern": r"needle-7+" }));
    let m = r["matches"].as_array().unwrap();
    let panes: Vec<&str> = m.iter().map(|x| x["pane"].as_str().unwrap()).collect();
    assert!(
        panes.contains(&p2.as_str()) && panes.contains(&p3.as_str()),
        "{r}"
    );
    assert!(!panes.contains(&p1.as_str()));
    assert!(r["lines"].as_u64().unwrap() >= 3000, "{r}");
    let hit = m.iter().find(|x| x["pane"] == p2.as_str()).unwrap();
    assert_eq!(hit["text"], "found-in-p2 needle-777");
    assert_eq!(hit["col"], 12);
    assert_eq!(hit["session"], "a");
    // The line is absolute: row-0 is 3000 lines above.
    let r0 = c.call(
        "search.scrollback",
        json!({ "pattern": "^row-0$", "panes": [p2], "case_sensitive": true }),
    );
    let l0 = r0["matches"][0]["line"].as_i64().unwrap();
    assert_eq!(hit["line"].as_i64().unwrap() - l0, 3000, "{r0}");
    // Case sensitivity, session filter, literal mode, limits.
    let r = c.call(
        "search.scrollback",
        json!({ "pattern": "NEEDLE-777", "case_sensitive": true }),
    );
    assert_eq!(r["matches"].as_array().unwrap().len(), 1);
    let r = c.call(
        "search.scrollback",
        json!({ "pattern": "needle", "session": "b" }),
    );
    assert_eq!(r["matches"][0]["pane"], p3.as_str());
    let r = c.call(
        "search.scrollback",
        json!({ "pattern": "row-1", "literal": true, "limit": 5 }),
    );
    assert_eq!(r["matches"].as_array().unwrap().len(), 5);
    assert_eq!(r["truncated"], true);
    // `per_pane`: the newest of each pane, how many there were, and where the hit is.
    let r = c.call(
        "search.scrollback",
        json!({ "pattern": "row-|needle", "per_pane": 2 }),
    );
    let m = r["matches"].as_array().unwrap();
    let texts: Vec<&str> = m.iter().map(|x| x["text"].as_str().unwrap()).collect();
    assert_eq!(
        texts,
        ["row-2999", "found-in-p2 needle-777", "NEEDLE-777 in b"],
        "{r}"
    );
    assert_eq!(r["counts"], json!({ p2.as_str(): 3001, p3.as_str(): 1 }));
    assert_eq!(m[1]["span"], json!([12, 18]));
    assert_eq!(r["truncated"], true);
    // Text taken apart, as macOS writes file names, is the same text; the answer has it as it is.
    let r = c.call(
        "pane.split",
        json!({ "target": p2, "direction": "down", "command": ["/bin/sh", "-c", "printf 'x \\341\\204\\222\\341\\205\\241\\341\\206\\253.txt cafe\\314\\201 end\\n한 café\\n'; sleep 30"] }),
    );
    let p4 = r["pane"]["id"].as_str().unwrap().to_string();
    c.wait_text(&p4, "end", 15);
    let nfd = "x \u{1112}\u{1161}\u{11ab}.txt cafe\u{301} end";
    for (pattern, literal, hit, other) in [
        ("한.", false, "\u{1112}\u{1161}\u{11ab}.", "한 "),
        (
            "\u{1112}\u{1161}\u{11ab}",
            true,
            "\u{1112}\u{1161}\u{11ab}",
            "한",
        ),
        ("fé", true, "fe\u{301}", "fé"),
        ("fe\u{301}", false, "fe\u{301}", "fé"),
    ] {
        let r = c.call(
            "search.scrollback",
            json!({ "pattern": pattern, "literal": literal, "panes": [p4] }),
        );
        let m = r["matches"].as_array().unwrap();
        let found: Vec<&str> = m
            .iter()
            .map(|m| {
                let at = |i: usize| m["span"][i].as_u64().unwrap() as usize;
                &m["text"].as_str().unwrap()[at(0)..at(1)]
            })
            .collect();
        assert_eq!(found, [hit, other], "{pattern:?}: {r}");
        assert_eq!(m[0]["text"], nfd);
    }
    let bad = c.call_raw("search.scrollback", json!({ "pattern": "(" }));
    assert!(bad.get("error").is_some());
    // Reveal: focuses the pane and broadcasts the line.
    let r = c.call("pane.reveal", json!({ "target": p2, "line": l0 }));
    assert_eq!(r["pane"], p2.as_str());
}
