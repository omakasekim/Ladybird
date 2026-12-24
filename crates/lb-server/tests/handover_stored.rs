//! Every later version has to go on from what the first one writes that can do it (src/handover): otherwise an
//! update ends all programs after all. `fixtures/handover-1.deflate` is such a document, with some of everything
//! in it.
#![cfg(any(target_os = "macos", target_os = "linux"))]

#[path = "common/change.rs"]
mod change;
mod common;

use change::{BIN, num, repo, run, until};
use common::{Client, Home, Server, b64};
use lb_common::standins::{self, StandIns};
use serde_json::{Value, json};
use std::io::Write;
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const STORED: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/handover-1.deflate"
);
/// The magic, the format, four bytes that are 0, and two lengths.
const HEAD: usize = 32;

/// The text of a document, and what is behind it.
fn parts(all: &[u8]) -> (Value, &[u8]) {
    let len = |at: usize| u64::from_le_bytes(all[at..at + 8].try_into().unwrap()) as usize;
    let (text, data) = all[HEAD..].split_at(len(16));
    (serde_json::from_slice(text).unwrap(), &data[..len(24)])
}

/// `ladybirdd --rehearse` with a document: it builds everything from it, and nothing starts anew.
fn rehearse(home: &Home, all: &[u8]) {
    let file = home.dir.join("rehearsed");
    std::fs::write(&file, all).unwrap();
    let mut cmd = Command::new(BIN);
    cmd.arg("--rehearse")
        .stdin(std::fs::File::open(file).unwrap());
    let o = cmd.output().unwrap();
    let said = String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success() && said.is_empty(), "{said}");
    let panes = parts(all).0["model"]["panes"].as_object().unwrap().len();
    assert!(panes > 9, "{panes}");
    let answer: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(answer, json!({ "panes": panes }));
}

/// When this fails, an update from that version says "cannot take over", and nothing changes: keep what is
/// there as it was, and give new fields a default. Only if there is no way, count up `FORMAT` in
/// src/handover/doc.rs, and say everywhere that this update needs `lb kill-server`.
#[test]
fn the_first_document_is_understood() {
    let stored = std::fs::read(STORED).unwrap();
    let all = miniz_oxide::inflate::decompress_to_vec(&stored).unwrap();
    rehearse(&Home::new("hostored"), &all);
}

/// The program that takes over, and keeps the document before it does.
fn recorder(home: &Home, out: &Path) -> PathBuf {
    let text = format!(
        "#!/usr/bin/env python3\n\
         import mmap, os, sys\n\
         given = os.environ.get('LADYBIRDD_HANDOVER')\n\
         if given:\n\
         \x20   fd = int(given.split()[0])\n\
         \x20   with mmap.mmap(fd, os.fstat(fd).st_size, prot=mmap.PROT_READ) as m:\n\
         \x20       open('{}', 'wb').write(m[:])\n\
         os.execv('{BIN}', sys.argv)\n",
        out.display()
    );
    let p = home.dir.join("recorder");
    std::fs::write(&p, text).unwrap();
    std::fs::set_permissions(&p, PermissionsExt::from_mode(0o700)).unwrap();
    p
}

fn id(answer: &Value) -> String {
    answer["pane"]["id"].as_str().unwrap().to_string()
}

fn types(c: &mut Client, pane: &str, line: &str) {
    let data = format!("{line}\n");
    c.call("pane.input", json!({ "target": pane, "data": data }));
}

/// Wait until the program in `pane` asks something with these words.
fn asks_for(c: &mut Client, pane: &str, words: &str) {
    until(words, 20, || {
        let a = c.call("attention.list", json!({ "needs": true }));
        let mut all = a["panes"].as_array().unwrap().iter();
        let row = all.find(|r| r["pane"] == pane);
        row.is_some_and(|r| {
            r["ask"]["lines"].to_string().contains(words) && there(r.pointer("/ask/choices/0"))
        })
    });
}

/// Title, screen, modes, colours, a link, margins, a saved cursor, tab stops, an image.
const DRAWS: &str = r"\033]2;a title\007first\r\n\033[?1049h\033[2J\033[?2004h\033[?1002;1006h\033[=5u\033[4 q\033[38;2;1;2;3;48;5;17;1;4:3mwords \033]8;;https://example.invalid/\007a link\033]8;;\007\033[3;10r\033[?6h\0337\033[3g\033[9G\033H\033_Ga=T,f=24,s=1,v=1,i=5;/wAA\033\\";

/// There is something: not null, not nothing.
fn there(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Number(n)) => n.as_u64() != Some(0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
        Some(Value::Bool(b)) => *b,
    }
}

/// Makes that document. Only for another `FORMAT`:
/// `cargo test -p lb_server --test handover_stored -- --ignored`
#[test]
#[ignore = "writes fixtures/handover-1.deflate"]
fn record() {
    let home = Home::new("horecord");
    let its = StandIns::new(&home.dir.join("user")).unwrap();
    let env = [("PATH", Some(standins::PATH)), ("SHELL", Some("/bin/bash"))];
    let srv = Server::start_env(&home, &[], &env);
    let mut client = srv.client();
    let c = &mut client;
    c.call("config.set", json!({ "key": "font.size", "value": 15 }));

    // A shell in which an agent asks, one with a command that goes on, and one split that will be closed.
    let asks = id(&c.call("session.create", json!({ "name": "work" })));
    types(c, &asks, "command -v claude");
    c.wait_text(&asks, its.path("claude").to_str().unwrap(), 20);
    types(c, &asks, "claude");
    c.wait_text(&asks, "in claude", 20);
    types(c, &asks, "ask");
    asks_for(c, &asks, "want to proceed");
    let p = json!({ "target": asks, "direction": "right", "ratio": 0.3, "label": "busy" });
    let busy = id(&c.call("pane.split", p));
    types(c, &busy, "echo one; (exit 3)");
    types(c, &busy, "echo runs; sleep 1000");
    c.wait_text(&busy, "\nruns", 20);
    let split = id(&c.call(
        "pane.split",
        json!({ "target": busy, "direction": "below" }),
    ));

    // One question right after the answer to another.
    let two = "printf 'Do you want to go on?\\n❯ 1. Yes\\n  2. No\\n'; read x; \
               printf '\\033[H\\033[JDo you want to make a file?\\n❯ 1. Yes\\n  2. No\\n'; exec cat";
    let two = json!({ "command": ["/bin/sh", "-c", two], "agent": "claude" });
    let two = id(&c.call("run", two));
    asks_for(c, &two, "go on");
    types(c, &two, "1");
    asks_for(c, &two, "make a file");

    // Everything that a program can set, and half of a character, of a sequence, of a command to show a file.
    for half in [r"\355\225", r"\033[38;5", r"\033_Ga=T,t=f,f=100;L3Rt"] {
        let p = run(c, &format!("printf '{DRAWS}{half}'; exec cat"));
        until("the drawing", 10, || {
            c.call("state.get", json!({}))["panes"][&p]["title"] == "a title"
        });
    }

    // One that does not read what is typed, one that has ended, one that goes on without a pause.
    let deaf = run(c, "stty raw -echo; echo deaf; exec sleep 1000");
    c.wait_text(&deaf, "deaf", 10);
    let much = "x".repeat(100_000);
    c.call("pane.input", json!({ "target": deaf, "data": much }));
    let over = run(c, "exit 7");
    let w = c.call("wait", json!({ "target": over, "timeout_s": 20 }));
    assert_eq!(w["exit_code"], 7);
    let flood = run(c, "exec yes it goes on and on");
    let long = "read x; awk 'BEGIN { for (i = 1; i < 40001; i++) print i }'; exec cat";
    let long = run(c, long);

    // A window that is behind, one that does not say that it has read anything, one that asks things, and half
    // of a frame.
    let mut behind = srv.client();
    behind.call("conn.binary", json!({}));
    behind.call("pane.attach", json!({ "target": flood }));
    let mut slow = srv.client();
    slow.call("conn.binary", json!({ "deflate": true }));
    slow.call("conn.flow", json!({ "window": 65536, "lines": 500 }));
    slow.call("pane.attach", json!({ "target": long }));
    types(c, &long, "");
    c.wait_text(&long, "40000", 20);
    let listens = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listens.local_addr().unwrap().port();
    let mut other = srv.client();
    other.call("tcp.forward", json!({ "channel": 1, "port": port }));
    let only = json!({ "kinds": ["pane.exited"], "session": "work" });
    other.call("events.subscribe", only);
    let here = json!({ "name": "somebody", "focus": busy, "cursor": [3, 4] });
    other.call("presence.set", here);
    let wait = json!({ "target": deaf, "until": "exit", "timeout_s": 600 });
    other.send_json(&json!({ "id": 700, "method": "wait", "params": wait }));
    other.s.write_all(&[9, 0]).unwrap();

    // A guest, an upload in parts, and a fleet with a check that runs.
    let share = json!({ "session": "work", "read_only": true, "label": "alice", "expires_s": 600 });
    c.call("share.create", share);
    let part = json!({ "name": "parts.bin", "data_b64": b64(b"part 0\n"), "more": true });
    c.call("fs.upload", part);
    let repo = repo(&home);
    let done = json!({ "kind": "other", "command": ["/bin/sh", "-c", "echo done > result"] });
    let fleet = json!({
        "name": "f", "prompt": "a task", "cwd": repo.to_str().unwrap(), "attempts": [done, done],
        "check": "sleep 1000", "check_timeout_s": 900, "timeout_s": 900, "max_parallel": 1,
    });
    c.call("fleet.run", fleet);
    until("the check", 30, || {
        let f = c.call("fleet.get", json!({}));
        f["fleet"]["attempts"][0]["check"]["state"] == "running"
    });

    // A split and a session that are closed, and could come back.
    c.call("pane.close", json!({ "target": split, "undo_s": 60 }));
    c.call(
        "session.create",
        json!({ "name": "closed", "command": ["cat"] }),
    );
    c.call("session.kill", json!({ "session": "closed", "undo_s": 60 }));
    // What is printed meanwhile has to be more than what may wait for a window that reads nothing.
    std::thread::sleep(Duration::from_secs(3));

    let out = home.dir.join("document");
    let program = recorder(&home, &out);
    let r = c.call(
        "server.restart",
        json!({ "program": program.to_str().unwrap() }),
    );
    assert_eq!(r["error"], Value::Null, "{r}");

    let all = std::fs::read(&out).unwrap();
    let (mut doc, data) = parts(&all);
    // What is there for a moment only: a program that has ended while its last output is on the way, an answer
    // that waits for the disk, what nobody has heard yet. And nothing that opens anything.
    let mut panes = doc["panes"].as_array_mut().unwrap().iter_mut();
    let ends = panes.find(|p| p["num"] == num(&deaf)).unwrap();
    ends["program"]["exit"] = json!(7);
    doc["conns"][0]["held"] = json!([r#"{"id":1,"result":{}}"#]);
    doc["notices"] = json!([["a title", "a text"]]);
    doc["events"] = json!([["pane.exited", { "pane": over, "exit_code": 7 }]]);
    doc["token"] = json!("0".repeat(64));
    // It is worth something only when nothing is missing in it.
    let mut missing = Vec::new();
    for (list, what) in [
        ("panes", "/input/len"),
        ("panes", "/program/exit"),
        ("panes", "/files/Payload"),
        ("panes", "/agent"),
        ("panes", "/agent_pid"),
        ("panes", "/sent"),
        ("panes", "/dirty"),
        ("panes", "/questions"),
        ("panes", "/tracker"),
        ("panes", "/attention"),
        ("panes", "/carry/open"),
        ("panes", "/carry/blocks/0"),
        ("conns", "/unread/len"),
        ("conns", "/unsent/len"),
        ("conns", "/held/0"),
        ("conns", "/open/0"),
        ("conns", "/deflate"),
        ("conns", "/filter/kinds/0"),
        ("conns", "/filter/session"),
        ("conns", "/attached/0"),
        ("conns", "/flow/lines"),
        ("conns", "/flow/panes/0/inflight"),
        ("conns", "/flow/panes/0/held/len"),
        ("conns", "/behind/0"),
        ("conns", "/channels/0"),
    ] {
        let mut all = doc[list].as_array().unwrap().iter();
        if !all.any(|e| there(e.pointer(what))) {
            missing.push(format!("{list}: {what}"));
        }
    }
    for what in [
        "/closes/list/1",
        "/uploads/0",
        "/history/starts/0",
        "/shares/recs/0",
        "/shares/presence/0",
        "/fleets/fleets/0/1/0/1/checking",
        "/config/result/settings",
    ] {
        if !there(doc.pointer(what)) {
            missing.push(what.into());
        }
    }
    println!("{doc:#}");
    assert!(missing.is_empty(), "missing: {missing:?}");
    // Nor which computer it was.
    let boot = doc.pointer("/shares/recs/0/mark/boot").unwrap();
    let boot = boot.as_str().unwrap();
    let nobodys = "00000000-0000-0000-0000-000000000000";
    let text = doc.to_string().replace(boot, nobodys).into_bytes();
    let len = (text.len() as u64).to_le_bytes();
    let stored = [&all[..16], &len, &all[24..HEAD], &text, data].concat();
    rehearse(&home, &stored);
    let small = miniz_oxide::deflate::compress_to_vec(&stored, 10);
    std::fs::write(STORED, small).unwrap();
}
