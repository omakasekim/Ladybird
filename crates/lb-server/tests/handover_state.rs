//! What another server program knows after it took over (src/handover), besides the terminals: commands and
//! their history, questions of agents, guests, uploads, closed panes, scripts. And what keeps it from taking
//! over: a script that is busy, a full disk, a program that hangs.
#![cfg(any(target_os = "macos", target_os = "linux"))]

#[path = "common/change.rs"]
mod change;
mod common;

use change::{BIN, children, refused, repo, restart, run, script, until};
use common::{Client, Frame, Home, Server, Stray, alive, b64};
use lb_common::standins::{self, StandIns};
use lb_proto::frame::{KIND_TCP, decode_data, encode_data};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use tungstenite::{Message, WebSocket};

/// A shell that says when a command begins and ends, once it is ready; its pane.
fn shell(home: &Home, c: &mut Client) -> String {
    let set = r#"ladybird.set { shell = { "/bin/bash", "-l" } }"#;
    std::fs::write(home.dir.join("init.lua"), set).unwrap();
    c.call("config.reload", json!({}));
    let r = c.call("session.create", json!({ "name": "work" }));
    let id = r["pane"]["id"].as_str().unwrap().to_string();
    until("the prompt", 15, || !blocks(c, &id).is_empty());
    id
}

fn blocks(c: &mut Client, pane: &str) -> Vec<Value> {
    let r = c.call("pane.blocks", json!({ "target": pane }));
    r["blocks"].as_array().unwrap().clone()
}

/// Everything about sessions and panes, without the time of the question.
/// What a change must leave alone. Not in it: the time, and whether a pane counts as busy. That goes by when it last
/// printed, and can turn in the very moment of a look.
fn state(c: &mut Client) -> Value {
    let mut v = c.call("state.get", json!({}));
    v.as_object_mut().unwrap().remove("now");
    for pane in v["panes"].as_object_mut().unwrap().values_mut() {
        assert_eq!(pane["status"]["source"], "heuristic", "{pane}");
        pane["status"].as_object_mut().unwrap().remove("state");
    }
    v
}

fn types(c: &mut Client, pane: &str, line: &str) {
    let data = format!("{line}\n");
    c.call("pane.input", json!({ "target": pane, "data": data }));
}

/// A command that ends, one that goes on over the change, and what the history says about both.
#[test]
fn commands_keep_their_marks_and_their_history() {
    let home = Home::new("hocmds");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let id = shell(&home, &mut c);
    let found = |c: &mut Client, command: &str| {
        let p = json!({ "limit": 100, "output": true });
        let r = c.call("history.search", p);
        let e = r["entries"].as_array().unwrap().iter();
        let e = e.filter(|e| e["command"] == command).cloned();
        e.collect::<Vec<Value>>()
    };
    let go = home.dir.join("go");
    let long = format!(
        "echo begins; while [ ! -e {} ]; do sleep 0.02; done; echo ends; (exit 4)",
        go.display()
    );
    types(&mut c, &id, "echo one; seq 1 50");
    until("the first command", 15, || {
        found(&mut c, "echo one; seq 1 50").len() == 1
    });
    types(&mut c, &id, &long);
    c.wait_text(&id, "\nbegins", 15);
    let before = blocks(&mut c, &id);
    for _ in 0..3 {
        restart(&mut c);
        assert_eq!(blocks(&mut c, &id), before);
    }
    std::fs::write(go, "").unwrap();
    until("the second command", 15, || found(&mut c, &long).len() == 1);
    let e = found(&mut c, &long).remove(0);
    assert_eq!(e["exit"], 4, "{e}");
    assert_eq!(e["output_head"], "begins\nends", "{e}");
    assert!(e["duration_ms"].as_u64().unwrap() > 0, "{e}");
    let after = blocks(&mut c, &id);
    let ends = after
        .iter()
        .find(|b| b["id"] == before.last().unwrap()["id"]);
    assert_eq!(ends.unwrap()["exit_code"], 4, "{after:?}");
    // Once, and what the first server wrote is still there.
    assert_eq!(found(&mut c, "echo one; seq 1 50").len(), 1);
}

/// `wait` with `fresh` is about the command that was typed last, whichever server sees its end.
#[test]
fn a_wait_is_about_what_was_typed_last() {
    let home = Home::new("hofresh");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let id = shell(&home, &mut c);
    let wait = json!({ "target": id, "until": "prompt", "fresh": true, "timeout_s": 15 });
    for round in 0..3 {
        // It has ended before the change, and nobody has asked yet.
        let code = round + 3;
        let line = format!("sh -c 'exit {code}'");
        types(&mut c, &id, &line);
        until("its end", 15, || {
            let all = blocks(&mut c, &id);
            all.iter()
                .any(|b| b["command"] == line && b["exit_code"] == code)
        });
        restart(&mut c);
        let w = c.call("wait", wait.clone());
        assert_eq!(w["attention"]["finished"], code, "{w}");
        // Somebody has asked before the change, and it ends after that.
        let go = home.dir.join(format!("go{round}"));
        let line = format!(
            "while [ ! -e {} ]; do sleep 0.02; done; (exit {})",
            go.display(),
            code + 10
        );
        let mut asks = srv.client();
        types(&mut asks, &id, &line);
        asks.send_json(&json!({ "id": 77, "method": "wait", "params": wait }));
        restart(&mut c);
        std::fs::write(&go, "").unwrap();
        let Frame::Json(v) = asks.read_frame() else {
            panic!("nothing is attached");
        };
        assert_eq!(v["id"], 77);
        assert_eq!(v["result"]["attention"]["finished"], code + 10, "{v}");
    }
}

/// Clients from before the change and new ones ask all at once. Each gets the answers to what it has asked.
#[test]
fn everybody_gets_their_own_answers() {
    const EACH: u64 = 50;
    let home = Home::new("hoown");
    let srv = Server::start(&home);
    let mut all: Vec<Client> = (0..8).map(|_| srv.client()).collect();
    for c in &mut all {
        c.call("server.info", json!({}));
    }
    all[0].call("session.create", json!({ "command": ["cat"] }));
    let tab = state(&mut all[0])["sessions"][0]["tabs"][0]["id"].clone();
    assert!(tab.is_string());
    restart(&mut all[0]);
    all.extend((0..8).map(|_| srv.client()));
    for (i, c) in (0..).zip(&mut all) {
        for k in 0..EACH {
            let p = json!({ "tab": tab, "title": format!("{i}, {k}") });
            c.send_json(&json!({ "id": 1000 * i + k, "method": "tab.rename", "params": p }));
        }
    }
    for (i, c) in (0..).zip(&mut all) {
        for k in 0..EACH {
            let Frame::Json(v) = c.read_frame() else {
                panic!("nothing is attached");
            };
            assert_eq!(v, json!({ "id": 1000 * i + k, "result": {} }));
        }
    }
}

/// The files that the version before has saved are kept, as at the start of any other version (src/backup.rs).
#[test]
fn what_the_version_before_has_saved_is_kept() {
    let home = Home::new("hokept");
    let srv = Server::start(&home);
    let mut c = srv.client();
    c.call("session.create", json!({ "name": "kept" }));
    let file = home.dir.join("state.json");
    until("the state", 20, || file.exists());
    let mut saved: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(saved["saved_by"], lb_proto::VERSION, "{saved}");
    saved["saved_by"] = json!("0.0.9");
    let earlier = home.dir.join("earlier");
    std::fs::write(&earlier, saved.to_string()).unwrap();
    std::fs::rename(earlier, file).unwrap();
    restart(&mut c);
    let copy = home.dir.join("backups/0.0.9/state.json");
    until("the copy", 20, || copy.exists());
    assert!(std::fs::read_to_string(copy).unwrap().contains("kept"));
}

/// What was cleared from a pane goes from the copies as well, and only then: a change is no reason.
#[test]
fn a_cleared_pane_is_cleared_once() {
    let home = Home::new("hocleared");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let pane = run(&mut c, "echo first; cat");
    let saved = home.dir.join("scrollback").join(format!("{pane}.bin"));
    let next = |c: &mut Client, before: &str, word: &str| {
        types(c, &pane, &format!("{before}{word}"));
        until("it to be saved", 30, || {
            let text = std::fs::read(&saved).unwrap_or_default();
            String::from_utf8_lossy(&text).contains(word)
        });
    };
    let clear = "\x1b[3J";
    next(&mut c, clear, "second");
    next(&mut c, "", "third");
    let copies = home.dir.join("backups/0.0.9/scrollback");
    std::fs::create_dir_all(&copies).unwrap();
    let copy = copies.join(format!("{pane}.bin"));
    std::fs::write(&copy, "x").unwrap();
    restart(&mut c);
    next(&mut c, "", "fourth");
    assert!(copy.exists(), "nothing was cleared since then");
    next(&mut c, clear, "fifth");
    next(&mut c, "", "sixth");
    assert!(!copy.exists());
}

/// An agent that somebody typed into a shell is at work while the servers change. The next one knows who that is,
/// and says that there is something to see when it is done.
#[test]
fn an_agent_in_a_shell_goes_on_as_one() {
    let home = Home::new("hotyped");
    let its = StandIns::new(&home.dir.join("user")).unwrap();
    let env = [("PATH", Some(standins::PATH)), ("SHELL", Some("/bin/bash"))];
    let srv = Server::start_env(&home, &[], &env);
    let mut c = srv.client();
    let r = c.call("session.create", json!({}));
    let id = r["pane"]["id"].as_str().unwrap().to_string();
    let types = |c: &mut Client, line: &str| types(c, &id, line);
    let pane = |c: &mut Client| c.call("state.get", json!({}))["panes"][&id].clone();
    let is = |c: &mut Client, agent: Value, state: &str| {
        until(&format!("{agent}, {state}"), 20, || {
            let p = pane(c);
            p["agent"] == agent && p["status"]["state"] == state
        });
    };
    types(&mut c, "command -v claude");
    c.wait_text(&id, its.path("claude").to_str().unwrap(), 20);
    types(&mut c, "claude");
    is(&mut c, json!("claude"), "done");
    assert!(pane(&mut c)["attention"].get("unread").is_none());
    types(&mut c, "one");
    is(&mut c, json!("claude"), "working");
    restart(&mut c);
    is(&mut c, json!("claude"), "working");
    c.wait_text(&id, "claude finished one", 20);
    is(&mut c, json!("claude"), "done");
    let news = |c: &mut Client| pane(c)["attention"]["unread"].clone();
    assert_eq!(news(&mut c), true, "{}", pane(&mut c));
    restart(&mut c);
    assert_eq!(news(&mut c), true, "{}", pane(&mut c));
    types(&mut c, "/exit");
    until("the shell", 20, || {
        let p = pane(&mut c);
        p["agent"].is_null() && p["attention"]["need"] == "prompt"
    });
}

/// An agent asks, and gets its answer from the next server. It is the same question.
#[test]
fn a_question_is_answered_by_the_next_server() {
    let home = Home::new("hoasks");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let r = c.call(
        "run",
        json!({
            "command": ["/bin/bash", "-c",
                "stty -icanon -echo min 1; for i in 1 2 3; do \
                 printf '\\033[H\\033[2JDo you want to run step %s?\\n❯ 1. Yes\\n  2. No\\n' $i; \
                 k=$(dd bs=1 count=1 2>/dev/null); echo \"$i $k\" >>\"$LOG\"; done; sleep 60"],
            "env": { "LOG": home.dir.join("keys").to_str().unwrap() },
            "agent": "claude",
        }),
    );
    let pane = r["pane"]["id"].as_str().unwrap().to_string();
    let asked =
        |c: &mut Client| c.call("attention.list", json!({ "needs": true }))["panes"][0].clone();
    for step in 1..=3 {
        let want = format!("step {step}?");
        until("the question", 20, || {
            let a = asked(&mut c);
            a["ask"]["lines"].to_string().contains(&want) && a["ask"]["choices"] != json!([])
        });
        let before = asked(&mut c);
        restart(&mut c);
        let after = asked(&mut c);
        assert_eq!(before["ask"], after["ask"]);
        assert_eq!(before["pane"], after["pane"]);
        let p = json!({ "target": pane, "ask": before["ask"]["id"], "choice": "1" });
        c.call("attention.answer", p);
    }
    until("the keys", 10, || {
        std::fs::read_to_string(home.dir.join("keys")).is_ok_and(|k| k == "1 1\n2 1\n3 1\n")
    });
}

/// How long a question has been waiting is counted from the first server on, also when its pane is closed and
/// comes back.
#[test]
fn a_question_does_not_get_younger() {
    let home = Home::new("hosince");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let sh = "printf 'Do you want to go on?\\n❯ 1. Yes\\n  2. No\\n'; cat";
    let p = json!({ "command": ["/bin/sh", "-c", sh], "agent": "claude" });
    let pane = c.call("run", p)["pane"]["id"].as_str().unwrap().to_string();
    let status = |c: &mut Client| c.call("state.get", json!({}))["panes"][&pane]["status"].clone();
    until("the question", 20, || status(&mut c)["state"] == "waiting");
    let before = status(&mut c);
    std::thread::sleep(Duration::from_millis(2100));
    restart(&mut c);
    assert_eq!(status(&mut c), before);
    let undo = c.call("pane.close", json!({ "target": pane, "undo_s": 60 }))["undo"].clone();
    c.call("close.undo", json!({ "undo": undo }));
    assert_eq!(status(&mut c), before);
}

fn guest(port: u16, token: &str) -> tungstenite::Result<WebSocket<TcpStream>> {
    let tcp = TcpStream::connect(("127.0.0.1", port))?;
    tcp.set_read_timeout(Some(Duration::from_secs(10)))?;
    let url = format!("ws://127.0.0.1:{port}/ws?token={token}");
    match tungstenite::client::client(url, tcp) {
        Ok((ws, _)) => Ok(ws),
        Err(tungstenite::HandshakeError::Failure(e)) => Err(e),
        Err(e) => panic!("{e}"),
    }
}

fn ask(ws: &mut WebSocket<TcpStream>, method: &str, params: Value) -> Value {
    let m = json!({ "id": 1, "method": method, "params": params });
    ws.send(Message::text(m.to_string())).unwrap();
    loop {
        if let Message::Text(t) = common::message(ws).unwrap() {
            let v: Value = serde_json::from_str(t.as_str()).unwrap();
            if v["id"] == 1 {
                return v;
            }
        }
    }
}

/// Browsers and guests lose their connection, and come back with the same address and token.
#[test]
fn guests_come_back_with_what_they_have() {
    let home = Home::new("hoguests");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let file = std::fs::read(home.dir.join("server.json")).unwrap();
    let port = srv.info()["port"].as_u64().unwrap() as u16;
    let r = c.call(
        "session.create",
        json!({ "name": "one", "command": ["cat"] }),
    );
    let pane = r["pane"]["id"].as_str().unwrap().to_string();
    let p = json!({ "session": "one", "read_only": true, "label": "alice" });
    let share = c.call("share.create", p);
    let token = share["token"].as_str().unwrap().to_string();
    let mut ws = guest(port, &token).unwrap();
    assert_eq!(
        ask(&mut ws, "pane.attach", json!({ "target": pane }))["result"]["pane"]["id"],
        pane.as_str()
    );
    let shares = c.call("share.list", json!({}));
    restart(&mut c);
    // It is told at once, and does not have to find out.
    let t = Instant::now();
    while !matches!(common::message(&mut ws), Err(_) | Ok(Message::Close(_))) {}
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
    assert_eq!(std::fs::read(home.dir.join("server.json")).unwrap(), file);
    let mut ws = guest(port, &token).unwrap();
    let a = ask(&mut ws, "pane.attach", json!({ "target": pane }));
    assert_eq!(a["result"]["pane"]["id"], pane.as_str(), "{a}");
    // Still a guest who only looks.
    let r = ask(
        &mut ws,
        "pane.input",
        json!({ "target": pane, "data": "x" }),
    );
    assert_eq!(r["error"]["code"], "unauthorized", "{r}");
    let now = c.call("share.list", json!({}));
    let ids = |v: &Value| {
        let s = v["shares"].as_array().unwrap().iter();
        s.map(|s| s["id"].clone()).collect::<Vec<Value>>()
    };
    assert_eq!(ids(&shares), ids(&now), "{now}");
    c.call("share.revoke", json!({ "id": share["id"] }));
    restart(&mut c);
    assert!(guest(port, &token).is_err(), "taken back for good");
}

#[test]
fn an_upload_in_parts_goes_on() {
    let home = Home::new("houpload");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let mut p = json!({ "name": "parts.bin", "data_b64": b64(b"part 0\n"), "more": true });
    let id = c.call("fs.upload", p.clone())["upload_id"].clone();
    for n in 1..4 {
        restart(&mut c);
        let data = b64(format!("part {n}\n").as_bytes());
        p = json!({ "upload_id": id, "data_b64": data, "more": n < 3 });
        c.call("fs.upload", p.clone());
    }
    let got = std::fs::read_to_string(home.dir.join("uploads/parts.bin")).unwrap();
    assert_eq!(got, "part 0\npart 1\npart 2\npart 3\n");
    assert_eq!(c.call_raw("fs.upload", p)["error"]["code"], "not_found");
}

/// A closed pane comes back with its program, or ends when its time is over: the time that the first server
/// gave it.
#[test]
fn a_closed_pane_keeps_its_time() {
    let home = Home::new("hoclosed");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let pid = |c: &mut Client, pane: &str| {
        let s = c.call("state.get", json!({}));
        s["panes"][pane]["pid"].as_u64().unwrap() as u32
    };
    run(&mut c, "cat");
    let back = run(&mut c, "echo first; read x; echo got $x; cat");
    c.wait_text(&back, "first", 10);
    let gone = run(&mut c, "cat");
    let (back_pid, gone_pid) = (pid(&mut c, &back), pid(&mut c, &gone));
    let undo = c.call("pane.close", json!({ "target": back, "undo_s": 60 }))["undo"].clone();
    c.call("pane.close", json!({ "target": gone, "undo_s": 2 }));
    let t = Instant::now();
    restart(&mut c);
    assert!(alive(back_pid) && alive(gone_pid));
    until("its end", 20, || !alive(gone_pid));
    assert!(
        t.elapsed() > Duration::from_millis(1500),
        "{:?}",
        t.elapsed()
    );
    restart(&mut c);
    let r = c.call("close.undo", json!({ "undo": undo }));
    assert_eq!(r["panes"], json!([back]));
    assert_eq!(pid(&mut c, &back), back_pid);
    c.call("pane.input", json!({ "target": back, "data": "it\n" }));
    let text = c.wait_text(&back, "got it", 10);
    assert!(text.starts_with("first"), "{text}");
}

/// What goes through the server to a port of this computer ends, and says so. The next one works.
#[test]
fn forwarded_connections_end_and_can_be_made_again() {
    let echo = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = echo.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in echo.incoming().take(2) {
            std::thread::spawn(move || {
                let mut s = s.unwrap();
                let mut b = [0; 100];
                while let Ok(n @ 1..) = s.read(&mut b) {
                    s.write_all(&b[..n]).unwrap();
                }
            });
        }
    });
    let home = Home::new("hoforward");
    let srv = Server::start(&home);
    let mut c = srv.client();
    c.call("conn.binary", json!({}));
    let answer = |c: &mut Client, channel: u32, data: &[u8]| {
        let mut p = Vec::new();
        encode_data(KIND_TCP, channel, data, &mut p);
        let mut f = Vec::new();
        lb_proto::frame::encode_frame(lb_proto::frame::FRAME_BINARY, &p, &mut f);
        c.s.write_all(&f).unwrap();
    };
    let next = |c: &mut Client, channel: u32| loop {
        let f = c.backlog.pop_front().unwrap_or_else(|| c.read_frame());
        if let Frame::Bin(b) = f
            && let Some((KIND_TCP, ch, data)) = decode_data(&b)
        {
            assert_eq!(ch, channel);
            return data.to_vec();
        }
    };
    c.call("tcp.forward", json!({ "channel": 1, "port": port }));
    answer(&mut c, 1, b"hello");
    assert_eq!(next(&mut c, 1), b"hello");
    restart(&mut c);
    assert_eq!(next(&mut c, 1), b"", "the end of it");
    c.call("tcp.forward", json!({ "channel": 2, "port": port }));
    answer(&mut c, 2, b"again");
    assert_eq!(next(&mut c, 2), b"again");
}

/// The attempts of a fleet begin while servers change, each of them once. (In a debug build the moment in which
/// nothing may begin any more is made longer than it is.)
#[test]
fn every_attempt_of_a_fleet_begins_once() {
    const ALL: usize = 12;
    let home = Home::new("hofleet");
    let env = [("LADYBIRDD_FAULT", Some("guarded:slow"))];
    let srv = Server::start_env(&home, &[], &env);
    let mut c = srv.client();
    let begun = home.dir.join("begun");
    let attempt = |n: usize| {
        let sh = format!("echo {n} >> {}; sleep 0.05", begun.display());
        json!({ "kind": "other", "command": ["/bin/sh", "-c", sh] })
    };
    let attempts: Vec<Value> = (0..ALL).map(attempt).collect();
    let p =
        json!({ "prompt": "a task", "cwd": repo(&home), "attempts": attempts, "max_parallel": 2 });
    c.call("fleet.run", p);
    let fleet = |c: &mut Client| c.call("fleet.get", json!({}))["fleet"].clone();
    let t = Instant::now();
    while fleet(&mut c)["state"] != "finished" {
        restart(&mut c);
        assert!(t.elapsed() < Duration::from_secs(120), "{}", fleet(&mut c));
    }
    let f = fleet(&mut c);
    let states = f["attempts"].as_array().unwrap().iter();
    assert!(states.map(|a| &a["state"]).all(|s| s == "done"), "{f}");
    let all = std::fs::read_to_string(&begun).unwrap();
    let mut all: Vec<usize> = all.lines().map(|l| l.parse().unwrap()).collect();
    all.sort_unstable();
    assert_eq!(all, (0..ALL).collect::<Vec<usize>>());
}

/// `init.lua` is read again. A script that runs is not cut off, and what happens while none can run comes to them
/// afterwards. (In a debug build that moment is made longer than it is.)
#[test]
fn scripts_hear_of_everything() {
    let home = Home::new("hoscripts");
    let log = home.dir.join("heard");
    std::fs::write(
        home.dir.join("init.lua"),
        format!(
            r#"
            local function note(s)
              local f = io.open("{log}", "a"); f:write(s .. "\n"); f:close()
            end
            ladybird.on("pane.exited", function(e) note("exit " .. e.exit_code) end)
            ladybird.every(0.05, function()
              note("tick")
              local till = os.clock() + 0.04
              while os.clock() < till do end
              note("tock")
            end)
            note("start")
            "#,
            log = log.display()
        ),
    )
    .unwrap();
    let env = [("LADYBIRDD_FAULT", Some("paused:slow"))];
    let srv = Server::start_env(&home, &[], &env);
    let mut c = srv.client();
    let heard = || std::fs::read_to_string(&log).unwrap_or_default();
    let count = |what: &str| heard().lines().filter(|l| *l == what).count();
    let go = home.dir.join("go");
    let sh = format!("while [ ! -e {} ]; do sleep 0.01; done;", go.display());
    for n in 0..20 {
        run(&mut c, &format!("{sh} sleep 0.{:02}; exit 7", n * 3));
    }
    std::fs::write(&go, "").unwrap();
    for n in 2..5 {
        restart(&mut c);
        until("the script", 10, || count("start") == n);
        let ticks = count("tick");
        until("its timer", 10, || count("tick") > ticks + 2);
    }
    until("all of them", 20, || count("exit 7") >= 20);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(count("exit 7"), 20, "each of them once");
    let all = heard();
    let timers: Vec<&str> = all.lines().filter(|l| l.starts_with("t")).collect();
    for both in timers.as_chunks::<2>().0 {
        assert_eq!(*both, ["tick", "tock"], "{all}");
    }
}

/// Somebody has a script open that waits for an answer: it is not cut off, and the server says what is.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "the short wait is in debug builds only"
)]
fn a_script_that_waits_is_not_cut_off() {
    let home = Home::new("hobusy");
    let env = [("LADYBIRDD_PATIENCE_MS", Some("2500"))];
    let srv = Server::start_env(&home, &[], &env);
    let mut c = srv.client();
    let mut other = srv.client();
    other.call("events.subscribe", json!({ "kinds": ["notify"] }));
    let code = "return ladybird.ui.pick { title = 'x', items = { 'a' }, timeout = 60 }";
    let pick = |c: &mut Client, id: u64| {
        c.send_json(&json!({ "id": id, "method": "lua.exec", "params": { "code": code } }));
        loop {
            if let Frame::Json(v) = c.read_frame()
                && v["event"] == "ui.request"
            {
                break v["data"]["request_id"].clone();
            }
        }
    };
    let request = pick(&mut other, 700);
    std::thread::sleep(Duration::from_millis(300));
    let why = refused(&mut c, json!({}));
    assert!(
        why.contains("busy: lua.exec") && why.contains("Nothing has changed"),
        "{why}"
    );
    // One change at a time, and this one comes as soon as the script is done.
    c.send_json(&json!({ "id": 901, "method": "server.restart", "params": {} }));
    std::thread::sleep(Duration::from_millis(500));
    let mut third = srv.client();
    let why = refused(&mut third, json!({}));
    assert!(why.contains("already"), "{why}");
    let first = json!({ "request_id": request, "value": "a" });
    third.call("ui.respond", first.clone());
    let answer = |c: &mut Client, id: u64| loop {
        if let Frame::Json(v) = c.read_frame()
            && v["id"] == id
        {
            return v;
        }
    };
    assert_eq!(answer(&mut other, 700)["result"]["result"], "a");
    let done = answer(&mut c, 901);
    assert_eq!(done["result"]["version"], lb_proto::VERSION, "{done}");
    // An answer to that question is none to the next one, which another server asks.
    let request = pick(&mut other, 702);
    assert_eq!(
        c.call_raw("ui.respond", first)["error"]["code"],
        "not_found"
    );
    c.call("ui.respond", json!({ "request_id": request, "value": "b" }));
    assert_eq!(answer(&mut other, 702)["result"]["result"], "b");
}

/// A server whose disk is full since it runs.
fn on_a_full_disk(home: &Home) -> Server {
    let log = home.dir.join("stderr.log");
    let mut cmd = Command::new(BIN);
    cmd.args(["--home", home.dir.to_str().unwrap(), "--port", "0"])
        .env("HOME", home.dir.join("user"))
        .env("SHELL", "/bin/sh")
        .env("LADYBIRD_NO_OSASCRIPT", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(log).unwrap());
    // SAFETY: only async-signal-safe calls between fork and exec. No file can grow beyond that size, which
    // is an error once the signal for it is ignored.
    unsafe {
        cmd.pre_exec(|| {
            libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
            let l = libc::rlimit {
                rlim_cur: 0,
                rlim_max: libc::RLIM_INFINITY,
            };
            match libc::setrlimit(libc::RLIMIT_FSIZE, &l) {
                0 => Ok(()),
                _ => Err(std::io::Error::last_os_error()),
            }
        });
    }
    let child = cmd.spawn().unwrap();
    let sock = home.dir.join("ladybird.sock");
    until("the server", 20, || {
        std::os::unix::net::UnixStream::connect(&sock).is_ok()
    });
    Server {
        child: Some(child),
        home: home.dir.clone(),
    }
}

/// Nothing can be written, also not a copy of the program, whose file is gone: nothing gets lost.
#[test]
fn a_full_disk_does_not_matter() {
    let home = Home::new("hofull");
    let srv = on_a_full_disk(&home);
    let mut c = srv.client();
    let pane = run(&mut c, "echo here; read x; echo got $x; exit 7");
    c.wait_text(&pane, "here", 10);
    let info = c.call("server.info", json!({}));
    assert!(info["save_error"].is_string(), "{info}");
    let before = state(&mut c);
    for _ in 0..3 {
        restart(&mut c);
        assert_eq!(state(&mut c), before);
    }
    until("the error", 20, || {
        c.call("server.info", json!({}))["save_error"].is_string()
    });
    c.call("pane.input", json!({ "target": pane, "data": "it\n" }));
    let w = c.call("wait", json!({ "target": pane, "timeout_s": 20 }));
    assert_eq!(w["exit_code"], 7);
    assert!(c.wait_text(&pane, "got it", 10).starts_with("here\n"));
}

/// The new program is asked in a process of its own whether it could. One that never answers is not waited
/// for, and one that crashes is not taken.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "faults are in debug builds only")]
fn a_program_that_fails_when_it_is_tried_is_not_taken() {
    for (how, want) in [
        ("hang", "no answer after"),
        ("crash", "cannot take over"),
        ("exit", "cannot take over"),
    ] {
        let home = Home::new("hotried");
        let fault = format!("rehearse:{how}");
        let env = [
            ("LADYBIRDD_FAULT", Some(fault.as_str())),
            ("LADYBIRDD_PATIENCE_MS", Some("1000")),
        ];
        let srv = Server::start_env(&home, &[], &env);
        let mut c = srv.client();
        let pane = run(&mut c, "read x; exit 7");
        let why = refused(&mut c, json!({}));
        assert!(
            why.contains(want) && why.contains("Nothing has changed"),
            "{why}"
        );
        assert_eq!(c.call("server.info", json!({}))["pid"], srv.pid());
        c.call("pane.input", json!({ "target": pane, "data": "\n" }));
        let w = c.call("wait", json!({ "target": pane, "timeout_s": 20 }));
        assert_eq!(w["exit_code"], 7);
    }
}

/// The new program has failed, and the old one goes on as another process. It can be replaced as well, by a
/// program without the fault.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "faults are in debug builds only")]
fn after_a_failure_the_next_change_works() {
    let home = Home::new("hoagain");
    let env = [("LADYBIRDD_FAULT", Some("ready:crash"))];
    let mut srv = Server::start_env(&home, &[], &env);
    let _stray = Stray::of(&home);
    let mut c = srv.client();
    let quits = run(&mut c, "read x; exit 7");
    let why = refused(&mut c, json!({}));
    assert!(why.contains("still running"), "{why}");
    srv.child.take().unwrap().wait().unwrap();
    let pid = c.call("server.info", json!({}))["pid"].as_u64().unwrap();
    let own = run(&mut c, "read x; exit 8");

    let good = format!("unset LADYBIRDD_FAULT; exec {BIN} \"$@\"");
    let good = script(&home, "good", &good);
    for _ in 0..2 {
        let done = c.call(
            "server.restart",
            json!({ "program": good.to_str().unwrap() }),
        );
        assert_eq!(done["panes"], 2);
        assert_eq!(c.call("server.info", json!({}))["pid"], pid);
    }
    // Nobody was there to hear that it failed. The first one who listens is told.
    let mut listens = srv.client();
    listens.call("events.subscribe", json!({ "kinds": ["notify"] }));
    // It comes before the answer.
    let Some(Frame::Json(v)) = listens.backlog.pop_front() else {
        panic!("nobody was told");
    };
    let title = v["data"]["title"].as_str().unwrap_or_default();
    assert!(title.contains("could not take over"), "{v}");
    for (pane, code) in [
        (quits, if cfg!(target_os = "macos") { 7 } else { -1 }),
        (own, 8),
    ] {
        c.call("pane.input", json!({ "target": pane, "data": "\n" }));
        let w = c.call("wait", json!({ "target": pane, "timeout_s": 20 }));
        assert_eq!(w["exit_code"], code, "{pane}: {w}");
    }
}

/// `kill -9` in the moments that nobody can guard: it is like any other `kill -9`, and the next server starts
/// the saved panes again.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "faults are in debug builds only")]
fn killed_for_good_it_starts_as_after_any_crash() {
    for stage in ["rest", "up"] {
        let home = Home::new("hokilled");
        let fault = format!("{stage}:kill");
        let env = [("LADYBIRDD_FAULT", Some(fault.as_str()))];
        let mut srv = Server::start_env(&home, &[], &env);
        let _stray = Stray::of(&home);
        let mut c = srv.client();
        let r = c.call("session.create", json!({ "name": "kept" }));
        let pane = r["pane"]["id"].as_str().unwrap().to_string();
        let data = "echo said-$((40+2))\n";
        c.call("pane.input", json!({ "target": pane, "data": data }));
        c.wait_text(&pane, "said-42", 15);
        c.send_json(&json!({ "id": 9, "method": "server.restart", "params": {} }));
        srv.child.take().unwrap().wait().unwrap();
        drop(srv);
        // Nobody holds the home any more.
        let srv = Server::start(&home);
        let mut c = srv.client();
        let s = c.call("state.get", json!({}));
        assert_eq!(s["sessions"][0]["name"], "kept", "{stage}: {s}");
        c.wait_text(&pane, "said-42", 10);
        assert!(!home.dir.join(".ladybirdd-before").exists());
    }
}

/// The program file is replaced while the server runs, as an update does it, and then the new program fails:
/// the one that ran before goes on, although its file is not there any more.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "faults are in debug builds only")]
fn the_old_program_goes_on_without_its_file() {
    let home = Home::new("hocopy");
    let installed = home.dir.join("ladybirdd");
    std::fs::copy(BIN, &installed).unwrap();
    let mut srv = Server::start_bin(&installed, &home, &[], &[]);
    let _stray = Stray::of(&home);
    let mut c = srv.client();
    let pane = run(&mut c, "read x; exit 7");
    let bad = format!("export LADYBIRDD_FAULT=read:exit; exec {BIN} \"$@\"");
    let bad = script(&home, "bad", &bad);
    std::fs::rename(&bad, &installed).unwrap();
    let why = refused(&mut c, json!({}));
    assert!(why.contains("still running"), "{why}");
    srv.child.take().unwrap().wait().unwrap();
    until("the copy to go", 10, || {
        !home.dir.join(".ladybirdd-before").exists()
    });

    // It still knows where it belongs, and what is there now can do it.
    let good = script(&home, "good", &format!("exec {BIN} \"$@\""));
    std::fs::rename(&good, &installed).unwrap();
    assert_eq!(restart(&mut c)["panes"], 1);
    c.call("pane.input", json!({ "target": pane, "data": "\n" }));
    let w = c.call("wait", json!({ "target": pane, "timeout_s": 20 }));
    let want = if cfg!(target_os = "macos") { 7 } else { -1 };
    assert_eq!(w["exit_code"], want, "{w}");
}

/// Processes that the server has started besides the panes, and its memory.
#[test]
fn nothing_is_left_behind() {
    let home = Home::new("holeft");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let sh = "awk 'BEGIN { for (i = 1; i <= 20000; i++) print \"line\", i }'; echo ready; cat";
    let panes: Vec<String> = (0..5).map(|_| run(&mut c, sh)).collect();
    for p in &panes {
        c.wait_text(p, "ready", 30);
    }
    for _ in 0..3 {
        restart(&mut c);
    }
    // The old output of a pane is compressed about two seconds after a change, and then takes a third. Looked at once,
    // one time before that and one time after it, the same server would seem to have grown.
    let settled = || {
        let t = Instant::now();
        let mut least = srv.rss_kb();
        while t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(100));
            least = least.min(srv.rss_kb());
        }
        least
    };
    let before = settled();
    for _ in 0..20 {
        restart(&mut c);
    }
    until("the guards to go", 10, || {
        children(srv.pid()).len() == panes.len()
    });
    let after = settled();
    eprintln!("{before} KiB after 3 changes, {after} KiB after 23");
    assert!(after < before + before / 4, "{before} -> {after} KiB");
    assert!(!Path::new(&home.dir).join(".ladybirdd-before").exists());
}
