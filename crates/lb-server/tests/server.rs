mod common;
use common::*;
use serde_json::{Value, json};
use std::io::Write;
use std::time::{Duration, Instant};

fn pane_num(id: &str) -> u32 {
    id.trim_start_matches('p').parse().unwrap()
}

#[test]
fn create_split_run_wait_capture() {
    let home = Home::new("basic");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let api = c.call("api.list", json!({}));
    assert!(api["methods"].as_array().unwrap().len() > 30);
    let r = c.call("session.create", json!({ "name": "main" }));
    let p1 = r["pane"]["id"].as_str().unwrap().to_string();
    assert_eq!(r["session"]["name"], "main");
    let r = c.call("pane.split", json!({ "target": p1, "direction": "right" }));
    let p2 = r["pane"]["id"].as_str().unwrap().to_string();
    let st = c.call("state.get", json!({}));
    let layout = &st["sessions"][0]["tabs"][0]["layout"];
    assert_eq!(layout["split"], "row");
    assert_eq!(layout["children"][1]["pane"], p2.as_str());

    let r = c.call(
        "run",
        json!({ "command": ["sh", "-c", "echo hello-ladybird; exit 3"], "label": "job", "split": "below" }),
    );
    assert_eq!(r["pane"]["label"], "job");
    let w = c.call("wait", json!({ "target": "job", "timeout_s": 10 }));
    assert_eq!(w["exit_code"], 3);
    assert_eq!(w["status"]["state"], "failed");
    let text = c.call("pane.capture", json!({ "target": "job" }))["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(text.contains("hello-ladybird"), "{text}");

    // Shell input + capture.
    c.call(
        "pane.input",
        json!({ "target": p1, "data": "echo typed-$((40+2))\n" }),
    );
    c.wait_text(&p1, "typed-42", 10);

    // Focus by direction, zoom, labels, close with collapse.
    let f = c.call("pane.focus", json!({ "target": p2, "direction": "left" }));
    assert_eq!(f["pane"], p1.as_str());
    // Trade places with the neighbour, and back; nothing is on the outer side.
    let left = json!({ "target": p2, "direction": "left" });
    assert_eq!(c.call("pane.swap", left.clone())["with"], p1.as_str());
    let st = c.call("state.get", json!({}));
    let layout = st["sessions"][0]["tabs"][0]["layout"].to_string();
    assert!(layout.find(&p2) < layout.find(&p1), "{layout}");
    assert_eq!(c.call("pane.swap", left)["moved"], false);
    c.call("pane.swap", json!({ "target": p1, "direction": "left" }));
    assert_eq!(c.call("pane.zoom", json!({ "target": p1 }))["zoomed"], true);
    let e = c.call_raw("pane.label", json!({ "target": p1, "label": "job" }));
    assert_eq!(e["error"]["code"], "conflict");
    c.call("pane.close", json!({ "target": "job" }));
    c.call("pane.close", json!({ "target": p2 }));
    let st = c.call("state.get", json!({}));
    assert_eq!(
        st["sessions"][0]["tabs"][0]["layout"],
        json!({ "pane": p1 })
    );
    c.call(
        "run",
        json!({ "command": ["sleep", "30"], "label": "sleeper" }),
    );
    let e = c.call_raw("wait", json!({ "target": "sleeper", "timeout_s": 0.2 }));
    assert_eq!(e["error"]["message"], "timeout");
    let e = c.call_raw("nope", json!({}));
    assert_eq!(e["error"]["code"], "not_found");
}

#[test]
fn ws_auth_and_health() {
    let home = Home::new("ws");
    let srv = Server::start(&home);
    let info = srv.info();
    let port = info["port"].as_u64().unwrap();
    let token = info["token"].as_str().unwrap().to_string();
    assert_eq!(token.len(), 64);
    let get = |path: &str, ws: bool| -> String {
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port as u16)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let extra = if ws {
            "Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n"
        } else {
            ""
        };
        write!(s, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n{extra}\r\n").unwrap();
        let mut buf = vec![0u8; 4096];
        let n = common::read_on(&mut s, &mut buf).unwrap();
        String::from_utf8_lossy(&buf[..n]).into_owned()
    };
    let h = get("/health", false);
    assert!(
        h.starts_with("HTTP/1.1 200") && h.contains(r#""ok":true"#),
        "{h}"
    );
    assert!(get("/ws?token=bad", true).starts_with("HTTP/1.1 401"));
    assert!(get("/ws", true).starts_with("HTTP/1.1 401"));
    let ok = get(&format!("/ws?token={token}"), true);
    assert!(
        ok.starts_with("HTTP/1.1 101") && ok.contains("s3pPLMBiTxaQ9kYGzzhZRbK+xOo="),
        "{ok}"
    );
    assert!(get("/other", false).starts_with("HTTP/1.1 404"));
    // server.json is private
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(home.dir.join("server.json"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
    let mode = std::fs::metadata(home.dir.join("ladybird.sock"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode & 0o077, 0);
}

#[test]
fn binary_output_frames() {
    let home = Home::new("bin");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let r = c.call("session.create", json!({ "command": ["sh"] }));
    let id = r["pane"]["id"].as_str().unwrap().to_string();
    let n = pane_num(&id);
    c.call("conn.binary", json!({}));
    let a = c.call("pane.attach", json!({ "target": id }));
    assert!(a["snapshot_b64"].is_string());
    // The cell size images are measured in (the web client places kitty images with it).
    assert_eq!(a["cell_px"], json!([8, 16]));
    c.send_input(n, b"echo bin-$((6*7))\n");
    let t = Instant::now();
    let mut got = Vec::new();
    while !String::from_utf8_lossy(&got).contains("bin-42") {
        assert!(t.elapsed() < Duration::from_secs(10), "no binary output");
        match c.read_frame() {
            Frame::Bin(p) => {
                assert_eq!(p[0], 1);
                assert_eq!(u32::from_le_bytes([p[1], p[2], p[3], p[4]]), n);
                got.extend_from_slice(&p[5..]);
            }
            Frame::Json(v) => assert_ne!(v["event"], "pane.output", "JSON output in binary mode"),
        }
    }
    // A second JSON-mode connection gets pane.output events.
    let mut j = srv.client();
    j.call("pane.attach", json!({ "target": id }));
    j.call(
        "pane.input",
        json!({ "target": id, "data": "echo json-$((5*5))\n" }),
    );
    let mut out = Vec::new();
    while !String::from_utf8_lossy(&out).contains("json-25") {
        // It can come before the answer to the input.
        let f = j.backlog.pop_front().unwrap_or_else(|| j.read_frame());
        if let Frame::Json(v) = f
            && v["event"] == "pane.output"
        {
            out.extend(unb64(v["data"]["data_b64"].as_str().unwrap()));
        }
    }
}

#[test]
fn restart_restores_layout_and_scrollback() {
    let home = Home::new("restore");
    let mut srv = Server::start(&home);
    let mut c = srv.client();
    let r = c.call("session.create", json!({ "name": "keep" }));
    let p1 = r["pane"]["id"].as_str().unwrap().to_string();
    let p2 = c.call(
        "pane.split",
        json!({ "target": p1, "direction": "below", "label": "second" }),
    )["pane"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    c.call(
        "pane.input",
        json!({ "target": p1, "data": "echo persisted-$((1+1))xyz\n" }),
    );
    c.wait_text(&p1, "persisted-2xyz", 10);
    let before = c.call("state.get", json!({}));
    drop(c);
    srv.stop();
    assert!(home.dir.join("state.json").exists());
    assert!(home.dir.join(format!("scrollback/{p1}.bin")).exists());

    let srv2 = Server::start(&home);
    let mut c = srv2.client();
    let after = c.call("state.get", json!({}));
    assert_eq!(after["sessions"][0]["name"], "keep");
    assert_eq!(
        after["sessions"][0]["tabs"][0]["layout"],
        before["sessions"][0]["tabs"][0]["layout"]
    );
    assert_eq!(after["panes"][&p2]["label"], "second");
    c.wait_text(&p1, "persisted-2xyz", 10);
    // Restored shell is live.
    c.call(
        "pane.input",
        json!({ "target": p1, "data": "echo alive-$((2+3))\n" }),
    );
    c.wait_text(&p1, "alive-5", 10);
    // IDs keep counting.
    let p3 = c.call("pane.split", json!({ "target": p1, "direction": "right" }))["pane"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(pane_num(&p3) > pane_num(&p2));

    // --no-restore starts empty.
    drop(c);
    drop(srv2);
    let srv3 = Server::start_args(&home, &["--no-restore"]);
    let mut c = srv3.client();
    assert_eq!(c.call("state.get", json!({}))["sessions"], json!([]));
}

#[test]
fn single_instance() {
    let home = Home::new("single");
    let _srv = Server::start(&home);
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_ladybirdd"))
        .args(["--home", home.dir.to_str().unwrap(), "--port", "0"])
        .env("LADYBIRD_NO_OSASCRIPT", "1")
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("already running"));
}

/// Per-pane flow control (`conn.flow` + kind 5 acks): a flooding pane that is not acked stops at
/// its window (plus resync snapshots), while another pane's echo still arrives at once; acks
/// release more: a snapshot first, as output was left out meanwhile.
#[test]
fn flow_control_bounds_unacked_pane() {
    let home = Home::new("flow");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let r = c.call("session.create", json!({ "command": ["sh"] }));
    let a = r["pane"]["id"].as_str().unwrap().to_string();
    let r = c.call(
        "pane.split",
        json!({ "target": a, "direction": "right", "command": ["sh"] }),
    );
    let b = r["pane"]["id"].as_str().unwrap().to_string();
    let (na, nb) = (pane_num(&a), pane_num(&b));
    c.call("conn.binary", json!({}));
    let e = c.call_raw("conn.flow", json!({ "window": "big" }));
    assert_eq!(e["error"]["code"], "bad_request", "{e}");
    let window = 64 * 1024;
    let r = c.call("conn.flow", json!({ "window": window }));
    assert_eq!(r["window"], window);
    c.call("pane.attach", json!({ "target": a }));
    c.call("pane.attach", json!({ "target": b }));
    c.send_input(na, b"yes 0123456789abcdefghijklmnopqrstuvwxyz\n");
    // Read without acking pane A for a while.
    let mut out_a = 0usize;
    let mut snap_a = 0usize;
    let mut text_b = Vec::new();
    let read_for = |c: &mut Client,
                    d: Duration,
                    out_a: &mut usize,
                    snap_a: &mut usize,
                    text_b: &mut Vec<u8>| {
        c.s.set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        let t = Instant::now();
        while t.elapsed() < d {
            let mut tmp = [0u8; 65536];
            match common::read_on(&mut c.s, &mut tmp) {
                Ok(0) => panic!("server closed"),
                Ok(n) => c.buf_extend(&tmp[..n]),
                Err(_) => {}
            }
            while let Some(f) = c.next_buffered() {
                if let Frame::Bin(p) = f {
                    let pane = u32::from_le_bytes([p[1], p[2], p[3], p[4]]);
                    let n = p.len() - 5;
                    match (p[0], pane) {
                        (1, x) if x == na => *out_a += n,
                        (3, x) if x == na => *snap_a += n,
                        (1 | 3, x) if x == nb => text_b.extend_from_slice(&p[5..]),
                        _ => {}
                    }
                }
            }
        }
    };
    read_for(
        &mut c,
        Duration::from_millis(1000),
        &mut out_a,
        &mut snap_a,
        &mut text_b,
    );
    eprintln!("flow: unacked pane A got {out_a} output + {snap_a} snapshot bytes in 1 s");
    assert!(out_a > 0, "the flood started");
    // In flight at most the window plus one PTY read (64 KiB); a full hold resyncs instead.
    assert!(
        out_a <= window + 64 * 1024,
        "output past the window: {out_a}"
    );
    // Pane B is not behind pane A.
    let t = Instant::now();
    c.send_input(nb, b"echo flow-$((6*7))\n");
    while !String::from_utf8_lossy(&text_b).contains("flow-42") {
        assert!(t.elapsed() < Duration::from_secs(5), "no echo from pane B");
        read_for(
            &mut c,
            Duration::from_millis(20),
            &mut out_a,
            &mut snap_a,
            &mut text_b,
        );
    }
    eprintln!(
        "flow: pane B echo after {:?} with pane A stalled",
        t.elapsed()
    );
    // Acks release more of pane A.
    let before = out_a;
    for _ in 0..20 {
        let credit = (out_a + snap_a) as u32;
        c.send_ack(na, credit);
        read_for(
            &mut c,
            Duration::from_millis(50),
            &mut out_a,
            &mut snap_a,
            &mut text_b,
        );
        if out_a + snap_a > before + 4 * window {
            break;
        }
    }
    assert!(
        out_a + snap_a > before + window,
        "acks released nothing: {before} -> {out_a} output + {snap_a} snapshot bytes"
    );
}

#[test]
fn slow_client_does_not_stall_pty() {
    let home = Home::new("slow");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let r = c.call("session.create", json!({ "command": ["sh"] }));
    let id = r["pane"]["id"].as_str().unwrap().to_string();
    // The slow client attaches and never reads.
    let mut slow = srv.client();
    slow.call("conn.binary", json!({}));
    slow.call("pane.attach", json!({ "target": id }));
    let t = Instant::now();
    let r = c.call("run", json!({ "command": ["sh", "-c", "awk 'BEGIN{for(i=1;i<=2000000;i++)print i}'"], "split": "right", "label": "flood" }));
    let flood = r["pane"]["id"].as_str().unwrap().to_string();
    slow.call("pane.attach", json!({ "target": flood }));
    let w = c.call("wait", json!({ "target": "flood", "timeout_s": 60 }));
    assert_eq!(w["exit_code"], 0);
    let secs = t.elapsed().as_secs_f64();
    let text = c.call("pane.capture", json!({ "target": "flood" }))["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(text.contains("2000000"), "{text}");
    let rss = srv.rss_kb();
    eprintln!(
        "slow client: 13.8 MB through a pane in {secs:.2}s with a stalled client; server RSS {rss} KiB"
    );
    assert!(rss < 200_000, "server RSS {rss} KiB");
    // The slow client now drains: it gets a resync snapshot (kind 3) eventually.
    let mut saw_snapshot = false;
    slow.s
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    for _ in 0..100_000 {
        match slow.read_frame() {
            Frame::Bin(p) if p[0] == 3 => {
                saw_snapshot = true;
                break;
            }
            _ => {}
        }
    }
    assert!(saw_snapshot, "no resync snapshot");
}

#[test]
fn upload_sanitizes_names() {
    let home = Home::new("upload");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let r = c.call(
        "fs.upload",
        json!({ "name": "../../evil.sh", "data_b64": b64(b"#!/bin/sh\n") }),
    );
    let path = std::path::PathBuf::from(r["path"].as_str().unwrap());
    assert_eq!(path.parent().unwrap(), home.dir.join("uploads"));
    assert_eq!(path.file_name().unwrap(), "evil.sh");
    let r = c.call(
        "fs.upload",
        json!({ "name": "../../evil.sh", "data_b64": b64(b"x") }),
    );
    assert!(r["path"].as_str().unwrap().ends_with("evil-1.sh"));
    // Chunked
    let r = c.call(
        "fs.upload",
        json!({ "name": "big.bin", "data_b64": b64(b"abc"), "more": true }),
    );
    let uid = r["upload_id"].as_str().unwrap().to_string();
    c.call(
        "fs.upload",
        json!({ "upload_id": uid, "data_b64": b64(b"def"), "more": false }),
    );
    assert_eq!(
        std::fs::read(home.dir.join("uploads/big.bin")).unwrap(),
        b"abcdef"
    );
    let e = c.call_raw(
        "fs.upload",
        json!({ "upload_id": uid, "data_b64": b64(b"x") }),
    );
    assert_eq!(e["error"]["code"], "not_found");
}

#[test]
fn kill9_recovery_restores_agents() {
    let home = Home::new("kill9");
    let mut srv = Server::start(&home);
    let mut c = srv.client();
    c.call("session.create", json!({ "name": "agents" }));
    // A fake agent: reports status and how to resume itself, prints output, keeps running.
    let script = home.dir.join("user/fake-agent.sh");
    std::fs::write(
        &script,
        "#!/bin/sh\nif [ \"$1\" = resumed ]; then echo resumed-ok; sleep 300; fi\nprintf '\\033]7711;resume=sh %s resumed\\007' \"$0\"\nprintf '\\033]7711;status=working;reason=thinking\\007'\necho agent-before-crash\nsleep 300\n",
    )
    .unwrap();
    let s = script.to_str().unwrap();
    c.call(
        "run",
        json!({ "command": ["sh", s], "label": "agent", "split": "right" }),
    );
    c.wait_text("agent", "agent-before-crash", 10);
    let t = Instant::now();
    loop {
        let st = c.call("state.get", json!({}));
        let p = st["panes"]
            .as_object()
            .unwrap()
            .values()
            .find(|p| p["label"] == "agent")
            .unwrap()
            .clone();
        if p["resume"].is_array() && p["status"]["source"] == "protocol" {
            assert_eq!(p["status"]["state"], "working");
            assert_eq!(p["status"]["reason"], "thinking");
            break;
        }
        assert!(
            t.elapsed() < Duration::from_secs(5),
            "no protocol status: {p}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let before = c.call("state.get", json!({}));
    // Let the debounced state and the 2 s scrollback flush happen, then crash hard.
    std::thread::sleep(Duration::from_millis(2800));
    drop(c);
    srv.kill9();

    let srv2 = Server::start(&home);
    let mut c = srv2.client();
    let after = c.call("state.get", json!({}));
    assert_eq!(
        after["sessions"][0]["tabs"][0]["layout"],
        before["sessions"][0]["tabs"][0]["layout"]
    );
    c.wait_text("agent", "agent-before-crash", 10);
    c.wait_text("agent", "resumed-ok", 10);
}

#[test]
fn huge_binary_paste_is_chunked() {
    let home = Home::new("paste");
    let srv = Server::start(&home);
    let mut c = srv.client();
    const N: usize = 50 * 1024 * 1024;
    let r = c.call(
        "session.create",
        json!({ "command": ["sh", "-c", format!("stty raw -echo -ixon -ixany; head -c {N} | wc -c | tr -d ' ' > out.txt; echo paste-done")], "cwd": home.dir.to_str().unwrap() }),
    );
    let id = r["pane"]["id"].as_str().unwrap().to_string();
    std::thread::sleep(Duration::from_millis(300)); // let stty run
    // Pseudo-random bytes including NULs and control characters.
    let mut x: u32 = 12345;
    let data: Vec<u8> = (0..N)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        })
        .collect();
    let t = Instant::now();
    let mut peak = 0;
    for chunk in data.chunks(4 << 20) {
        c.call(
            "pane.input",
            json!({ "target": id, "data_b64": b64(chunk) }),
        );
        peak = peak.max(srv.rss_kb());
    }
    let w = c.call("wait", json!({ "target": id, "timeout_s": 60 }));
    assert_eq!(w["exit_code"], 0);
    let n: usize = std::fs::read_to_string(home.dir.join("out.txt"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_eq!(n, N);
    eprintln!(
        "50 MiB paste in {:.2}s, server peak RSS {} KiB",
        t.elapsed().as_secs_f64(),
        peak
    );
    assert!(peak < 300_000, "peak RSS {peak} KiB");
}

#[test]
fn urandom_flood_is_bounded_and_isolated() {
    let home = Home::new("flood");
    let srv = Server::start(&home);
    let mut c = srv.client();
    c.call("session.create", json!({ "command": ["sh"] }));
    let t = Instant::now();
    c.call("run", json!({ "command": ["sh", "-c", "head -c 200000000 /dev/urandom"], "label": "noise", "split": "right" }));
    std::thread::sleep(Duration::from_millis(500));
    // Another pane stays responsive while the flood runs.
    let t2 = Instant::now();
    c.call("run", json!({ "command": ["sh", "-c", "echo still-responsive"], "label": "probe", "split": "below" }));
    let w = c.call("wait", json!({ "target": "probe", "timeout_s": 10 }));
    assert_eq!(w["exit_code"], 0);
    let probe = t2.elapsed();
    let (mut shown, mut moved) = (Value::Null, Instant::now());
    let mut peak = 0;
    let w = loop {
        peak = peak.max(srv.rss_kb());
        let r = c.call_raw("wait", json!({ "target": "noise", "timeout_s": 0.5 }));
        if r.get("result").is_some() {
            break r["result"].clone();
        }
        // How long it takes depends on what else the computer does, but it goes on.
        let now = c.call("pane.capture", json!({ "target": "noise" }));
        if now != shown {
            (shown, moved) = (now, Instant::now());
        }
        assert!(
            moved.elapsed() < Duration::from_secs(30),
            "the flood stopped after {:?}",
            t.elapsed()
        );
    };
    assert!(w["exit_code"].is_number());
    let secs = t.elapsed().as_secs_f64();
    eprintln!(
        "200 MB urandom in {secs:.1}s ({:.0} MB/s), probe {:?}, peak RSS {peak} KiB",
        200.0 / secs,
        probe
    );
    assert!(probe < Duration::from_secs(5));
    assert!(peak < 300_000, "peak RSS {peak} KiB");
}

#[test]
fn events_and_status() {
    let home = Home::new("events");
    let srv = Server::start(&home);
    let mut c = srv.client();
    c.call(
        "events.subscribe",
        json!({ "kinds": ["pane.status", "state.changed", "notify", "pane.exited"] }),
    );
    let r = c.call(
        "run",
        json!({ "command": ["sh", "-c", "sleep 0.3; exit 0"], "label": "e" }),
    );
    let id = r["pane"]["id"].as_str().unwrap().to_string();
    c.call("notify", json!({ "title": "hi", "body": "there" }));
    let mut seen = std::collections::HashSet::new();
    let t = Instant::now();
    // A lost event has to be named, not end in a read timeout.
    c.s.set_read_timeout(Some(Duration::from_millis(200)))
        .unwrap();
    while !(seen.contains("pane.exited")
        && seen.contains("notify")
        && seen.contains("state.changed"))
    {
        assert!(
            t.elapsed() < Duration::from_secs(30),
            "events seen: {seen:?}; state: {}",
            srv.client().call("state.get", json!({}))
        );
        let Some(f) = c.backlog.pop_front().or_else(|| c.try_read_frame()) else {
            continue;
        };
        if let Frame::Json(v) = f
            && let Some(e) = v["event"].as_str()
        {
            if e == "pane.exited" {
                assert_eq!(v["data"]["pane"], id.as_str());
            }
            seen.insert(e.to_string());
        }
    }
    c.s.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
    let r = c.call("run", json!({ "command": ["sleep", "30"], "label": "s" }));
    let _ = r;
    c.call(
        "status.set",
        json!({ "target": "s", "state": "waiting", "reason": "input" }),
    );
    let st: Value = c.call("state.get", json!({}));
    let p = st["panes"]
        .as_object()
        .unwrap()
        .values()
        .find(|p| p["label"] == "s")
        .unwrap();
    assert_eq!(p["status"]["state"], "waiting");
    assert_eq!(p["status"]["source"], "protocol");
}

/// The window finds the function under the name that the keymap has for it.
#[test]
fn a_key_that_is_bound_to_a_function_runs_it() {
    let home = Home::new("bound");
    std::fs::write(
        home.dir.join("init.lua"),
        r#"ladybird.bind("ctrl+b g", function(ctx) ladybird.send(ctx.pane, "echo bound-$((1+1))\r") end)"#,
    )
    .unwrap();
    let srv = Server::start(&home);
    let mut c = srv.client();
    let r = c.call("session.create", json!({ "command": ["sh"] }));
    let id = r["pane"]["id"].as_str().unwrap().to_string();
    let cfg = c.call("config.get", json!({}));
    let keymap = cfg["keymap"].as_array().unwrap();
    let key = keymap.iter().find(|b| b["keys"] == "ctrl+b g").unwrap();
    let run = json!({ "name": key["action"], "args": null, "context": { "pane": id } });
    c.call("action.run", run);
    c.wait_text(&id, "bound-2", 10);
    // There is no second one.
    let r = c.call_raw("action.run", json!({ "name": "lua.bind.2" }));
    assert_eq!(r["error"]["code"], "not_found", "{r}");
}

#[test]
fn lua_action_with_ui_pick_and_handlers() {
    let home = Home::new("lua");
    std::fs::write(
        home.dir.join("init.lua"),
        r#"
local lb = ladybird
lb.bind("cmd+k", "deploy")
lb.action("deploy", "Run deploy in a split", function(ctx)
  local env = lb.ui.pick { title = "Environment", items = { "staging", "production" } }
  if env then lb.run { command = { "sh", "-c", "echo deploying-" .. env }, label = "deploy" } end
  return env
end)
lb.on("pane.exited", function(ev) lb.notify { title = "exited", body = ev.pane } end)
"#,
    )
    .unwrap();
    let srv = Server::start(&home);
    let mut c = srv.client();
    let cfg = c.call("config.get", json!({}));
    assert!(
        cfg["actions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["name"] == "deploy"),
        "{cfg}"
    );
    c.call("events.subscribe", json!({ "kinds": ["notify"] }));
    assert_eq!(
        c.call("action.run", json!({ "name": "split.right" }))["builtin"],
        true
    );
    c.send_json(&json!({ "id": 900, "method": "action.run", "params": { "name": "deploy", "context": {} } }));
    // The action asks this connection to pick.
    let rid = loop {
        if let Frame::Json(v) = c.read_frame()
            && v["event"] == "ui.request"
        {
            assert_eq!(v["data"]["kind"], "pick");
            assert_eq!(v["data"]["items"][1], "production");
            break v["data"]["request_id"].as_str().unwrap().to_string();
        }
    };
    c.call(
        "ui.respond",
        json!({ "request_id": rid, "value": "staging" }),
    );
    let res = loop {
        match c.read_frame() {
            Frame::Json(v) if v["id"] == 900 => break v,
            other => c.backlog.push_back(other),
        }
    };
    assert_eq!(res["result"]["result"], "staging", "{res}");
    c.wait_text("deploy", "deploying-staging", 10);
    // on("pane.exited") handler → notify event.
    let t = Instant::now();
    loop {
        assert!(
            t.elapsed() < Duration::from_secs(10),
            "no notify from Lua handler"
        );
        let f = c.backlog.pop_front().unwrap_or_else(|| c.read_frame());
        if let Frame::Json(v) = f
            && v["event"] == "notify"
            && v["data"]["title"] == "exited"
        {
            break;
        }
    }
    let r = c.call("config.reload", json!({}));
    assert_eq!(r["ok"], true);
    let r = c.call("lua.exec", json!({ "code": "return 1 + 2" }));
    assert_eq!(r["result"], 3);
    assert!(
        !c.call("themes.list", json!({}))["themes"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn websocket_json_and_binary() {
    use tungstenite::Message;
    let home = Home::new("wsflow");
    let srv = Server::start(&home);
    let info = srv.info();
    let port = info["port"].as_u64().unwrap() as u16;
    let token = info["token"].as_str().unwrap();
    let tcp = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let (mut ws, _) =
        tungstenite::client::client(format!("ws://127.0.0.1:{port}/ws?token={token}"), tcp)
            .unwrap();
    let call = |ws: &mut tungstenite::WebSocket<std::net::TcpStream>,
                id: u64,
                m: &str,
                p: Value|
     -> Value {
        ws.send(Message::text(
            json!({ "id": id, "method": m, "params": p }).to_string(),
        ))
        .unwrap();
        loop {
            if let Message::Text(t) = common::message(ws).unwrap() {
                let v: Value = serde_json::from_str(t.as_str()).unwrap();
                if v["id"] == id {
                    return v["result"].clone();
                }
            }
        }
    };
    let r = call(&mut ws, 1, "session.create", json!({ "command": ["sh"] }));
    let id = r["pane"]["id"].as_str().unwrap().to_string();
    let n = pane_num(&id);
    call(&mut ws, 2, "conn.binary", json!({}));
    call(&mut ws, 3, "pane.attach", json!({ "target": id }));
    let mut input = vec![2u8];
    input.extend_from_slice(&n.to_le_bytes());
    input.extend_from_slice(b"echo ws-$((3*3))\n");
    ws.send(Message::binary(input)).unwrap();
    let mut got = Vec::new();
    while !String::from_utf8_lossy(&got).contains("ws-9") {
        if let Message::Binary(b) = common::message(&mut ws).unwrap() {
            assert_eq!(b[0], 1);
            got.extend_from_slice(&b[5..]);
        }
    }
}

#[test]
fn shell_integration_blocks_and_git() {
    let home = Home::new("blocks");
    let repo = home.dir.join("user/myrepo");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        assert!(
            std::process::Command::new("git")
                .args(args)
                .current_dir(&repo)
                .output()
                .unwrap()
                .status
                .success()
        );
    };
    git(&["init", "-q", "-b", "main"]);
    git(&[
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@t",
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        "x",
    ]);
    let srv = Server::start(&home);
    let mut c = srv.client();
    let r = c.call("session.create", json!({ "cwd": repo.to_str().unwrap() }));
    let id = r["pane"]["id"].as_str().unwrap().to_string();
    // Wait for the first prompt, then run two commands.
    let t = Instant::now();
    loop {
        let b = c.call("pane.blocks", json!({ "target": id }));
        if !b["blocks"].as_array().unwrap().is_empty() {
            break;
        }
        assert!(
            t.elapsed() < Duration::from_secs(10),
            "no OSC 133 blocks: {b}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    c.call(
        "pane.input",
        json!({ "target": id, "data": "echo first-out\n" }),
    );
    c.wait_text(&id, "first-out", 10);
    c.call(
        "pane.input",
        json!({ "target": id, "data": "echo second-out; false\n" }),
    );
    let t = Instant::now();
    let last = loop {
        let b = c.call("pane.blocks", json!({ "target": id }));
        let v = b["blocks"].as_array().unwrap().clone();
        if v.iter().any(|b| b["exit_code"] == 1) {
            break v;
        }
        assert!(
            t.elapsed() < Duration::from_secs(10),
            "no failed block: {b}"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(last.len() >= 2);
    let out = c.call("pane.capture", json!({ "target": id, "block": "last" }))["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        out.contains("second-out") && !out.contains("first-out"),
        "{out:?}"
    );
    // OSC 133 exit status drives the pane status, which the server publishes a moment after the block.
    let t = Instant::now();
    loop {
        let st = c.call("state.get", json!({}));
        let s = &st["panes"][&id]["status"]["state"];
        if s == "failed" {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(10), "{s}");
        std::thread::sleep(Duration::from_millis(20));
    }
    // Git info, computed off-thread.
    let t = Instant::now();
    loop {
        let st = c.call("state.get", json!({}));
        let g = &st["panes"][&id]["git"];
        if g.is_object() {
            assert_eq!(g["repo"], "myrepo");
            assert_eq!(g["branch"], "main");
            assert_eq!(g["dirty"], false);
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(10), "no git info");
        std::thread::sleep(Duration::from_millis(100));
    }
    // cwd from OSC 7 → splits inherit it.
    c.call("pane.input", json!({ "target": id, "data": "cd /tmp\n" }));
    let t = Instant::now();
    while c.call("state.get", json!({}))["panes"][&id]["cwd"]
        .as_str()
        .unwrap()
        .trim_end_matches('/')
        != "/tmp"
        && c.call("state.get", json!({}))["panes"][&id]["cwd"]
            .as_str()
            .unwrap()
            != "/private/tmp"
    {
        assert!(t.elapsed() < Duration::from_secs(10), "cwd not tracked");
        std::thread::sleep(Duration::from_millis(50));
    }
    let p = c.call("pane.split", json!({ "target": id, "direction": "right" }));
    assert!(p["pane"]["cwd"].as_str().unwrap().ends_with("tmp"), "{p}");
}

fn wait_blocks(c: &mut common::Client, id: &str, n: usize) -> Vec<Value> {
    let t = Instant::now();
    loop {
        let b = c.call("pane.blocks", json!({ "target": id }));
        let v = b["blocks"].as_array().unwrap().clone();
        if v.len() >= n {
            return v;
        }
        assert!(
            t.elapsed() < Duration::from_secs(10),
            "no OSC 133 blocks: {b}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn explicit_shells_settings_shell_and_clear() {
    let home = Home::new("bashblk");
    // settings.shell is the default pane command.
    std::fs::write(
        home.dir.join("init.lua"),
        r#"ladybird.set { shell = { "/bin/bash", "-l" } }"#,
    )
    .unwrap();
    let mut srv = Server::start(&home);
    let mut c = srv.client();
    let r = c.call("session.create", json!({}));
    let def = r["pane"]["id"].as_str().unwrap().to_string();
    assert_eq!(r["pane"]["command"], json!(["/bin/bash", "-l"]));
    wait_blocks(&mut c, &def, 1);
    // Explicit interactive shells, as `lb run -- bash` and `lb run -- bash -i` send them.
    for cmd in [json!("bash"), json!(["bash", "-i"]), json!("zsh")] {
        let r = c.call(
            "pane.split",
            json!({ "target": def, "direction": "right", "command": cmd }),
        );
        let id = r["pane"]["id"].as_str().unwrap().to_string();
        wait_blocks(&mut c, &id, 1);
        c.call(
            "pane.input",
            json!({ "target": id, "data": "echo blk-out\n" }),
        );
        c.wait_text(&id, "blk-out", 10);
        let v = wait_blocks(&mut c, &id, 2);
        assert!(v.iter().any(|b| b["exit_code"] == 0), "{cmd}: {v:?}");
    }
    // A script argument or -c is not interactive: no injection, runs as given.
    let r = c.call(
        "pane.split",
        json!({ "target": def, "direction": "down", "command": ["bash", "-c", "echo [$PROMPT_COMMAND]; sleep 5"] }),
    );
    let id = r["pane"]["id"].as_str().unwrap().to_string();
    c.wait_text(&id, "[]", 10);
    // pane.clear drops screen, scrollback and blocks.
    c.call(
        "pane.input",
        json!({ "target": def, "data": "echo before-clear\n" }),
    );
    c.wait_text(&def, "before-clear", 10);
    c.call("pane.clear", json!({ "target": def }));
    let cap = c.call("pane.capture", json!({ "target": def, "lines": 1000 }));
    assert!(
        !cap["text"].as_str().unwrap().contains("before-clear"),
        "{cap}"
    );
    // Finished blocks are gone (a prompt printed after the clear may start a new one).
    let b = c.call("pane.blocks", json!({ "target": def }));
    assert!(
        b["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|b| b["exit_code"].is_null()),
        "{b}"
    );
    srv.stop();
}

/// `api.rs` `call` dispatches by method group: every listed method must reach a handler (an
/// empty-params call may fail on its parameters, never with "unknown method").
#[test]
fn every_listed_method_is_routed() {
    let home = Home::new("routed");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let api = c.call("api.list", json!({}));
    let names: Vec<String> = api["methods"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["name"].as_str().unwrap().to_string())
        .collect();
    let mut checked = 0;
    for name in &names {
        // server.stop would end the test server; the others are handled before `call`.
        if matches!(
            name.as_str(),
            "server.stop" | "pane.attach" | "pane.lines" | "tcp.forward" | "tcp.close"
        ) {
            continue;
        }
        let v = c.call_raw(name, json!({}));
        let msg = v["error"]["message"].as_str().unwrap_or("");
        assert!(!msg.contains("unknown method"), "{name}: {v}");
        checked += 1;
    }
    assert!(checked > 40, "{checked}");
    let v = c.call_raw("no.such.method", json!({}));
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("unknown method"),
        "{v}"
    );
}
