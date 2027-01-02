//! Workspaces (v0.6, docs/sessions.md): `ladybird.layout` specs, `layout.save/load/list`, and
//! what layout panes do after ladybirdd restarts (graceful stop, `kill -9`, also mid-write).
#![cfg(unix)]

mod common;

use common::{Home, Server};
use lb_proto::frame::{self, FRAME_JSON};
use serde_json::{Value, json};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

fn write_init(home: &Home, lua: &str) {
    std::fs::write(home.dir.join("init.lua"), lua).unwrap();
}

fn user(home: &Home) -> String {
    home.dir.join("user").to_str().unwrap().to_string()
}

const DEV: &str = r#"
ladybird.layout("dev", {
  cwd = "~/proj",
  env = { LB_X = "hello-env" },
  tabs = {
    { title = "code", layout = { split = "row", ratios = { 0.7, 0.3 }, children = {
      { title = "editor", focus = true,
        command = { "sh", "-c", "printf '\033]0;retitled\007'; echo env-$LB_X-$LB_Y; pwd; sleep 300" },
        env = { LB_Y = "pane" } },
      { label = "tests", command = "echo should-not-run", run = false },
    } } },
    { title = "shell", cwd = "sub" },
  },
})
"#;

fn pane_by<'a>(st: &'a Value, key: &str, val: &str) -> &'a Value {
    st["panes"]
        .as_object()
        .unwrap()
        .values()
        .find(|p| p[key] == val)
        .unwrap_or_else(|| panic!("no pane with {key}={val}: {st}"))
}

#[test]
fn layout_load_builds_tabs_splits_cwd_env_and_titles() {
    let home = Home::new("wsload");
    std::fs::create_dir_all(home.dir.join("user/proj/sub")).unwrap();
    write_init(&home, DEV);
    let srv = Server::start(&home);
    let mut c = srv.client();

    let l = c.call("layout.list", json!({}));
    assert_eq!(
        l["layouts"],
        json!([{ "name": "dev", "source": "config", "tabs": 2, "panes": 3 }])
    );
    let r = c.call("layout.load", json!({ "name": "dev" }));
    assert_eq!(r["created"], true, "{r}");
    assert_eq!(r["failed"], json!([]));
    let s = &r["session"];
    assert_eq!(s["name"], "dev");
    assert_eq!(s["tabs"][0]["title"], "code");
    assert_eq!(s["tabs"][1]["title"], "shell");
    let lay = &s["tabs"][0]["layout"];
    assert_eq!(lay["split"], "row");
    let ratios: Vec<f64> = lay["ratios"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_f64().unwrap())
        .collect();
    assert!((ratios[0] - 0.7).abs() < 1e-4 && (ratios[1] - 0.3).abs() < 1e-4);
    let editor = lay["children"][0]["pane"].as_str().unwrap().to_string();
    assert_eq!(s["tabs"][0]["active_pane"], editor.as_str());

    let proj = format!("{}/proj", user(&home));
    let same = |a: &Value, b: &str| {
        std::fs::canonicalize(a.as_str().unwrap_or("")).ok() == std::fs::canonicalize(b).ok()
    };
    c.wait_text(&editor, "env-hello-env-pane", 10);
    c.wait_text(&editor, &proj, 10);
    // The pinned title survives the program's OSC 0.
    std::thread::sleep(Duration::from_millis(300));
    let st = c.call("state.get", json!({}));
    assert_eq!(st["panes"][&editor]["title"], "editor");
    // run = false: a shell with the command as a hint, not run.
    let tests = pane_by(&st, "label", "tests")["id"]
        .as_str()
        .unwrap()
        .to_string();
    let text = c.wait_text(&tests, "not started", 10);
    assert!(text.contains("echo should-not-run"), "{text}");
    assert!(
        !text.lines().any(|l| l.trim() == "should-not-run"),
        "{text}"
    );
    assert!(
        same(&st["panes"][&tests]["cwd"], &proj),
        "{}",
        st["panes"][&tests]
    );
    // Relative tab cwd.
    let shell_tab = s["tabs"][1]["layout"]["pane"].as_str().unwrap();
    assert!(same(&st["panes"][shell_tab]["cwd"], &format!("{proj}/sub")));

    // Loading again returns the open session.
    let again = c.call("layout.load", json!({ "name": "dev" }));
    assert_eq!(again["created"], false);
    assert_eq!(again["session"]["id"], s["id"]);
    // --new makes another, with unique labels.
    let n = c.call(
        "layout.load",
        json!({ "name": "dev", "new": true, "run": false }),
    );
    assert_eq!(n["created"], true);
    let st = c.call("state.get", json!({}));
    pane_by(&st, "label", "tests-2");

    // Errors.
    let e = c.call_raw("layout.load", json!({ "name": "nope" }));
    assert_eq!(e["error"]["code"], "not_found");
    let e = c.call_raw("layout.load", json!({ "name": "../etc/passwd" }));
    assert_eq!(e["error"]["code"], "bad_request");
    // api.list documents the methods.
    let api = c.call("api.list", json!({}));
    let names: Vec<&str> = api["methods"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["name"].as_str())
        .collect();
    for m in [
        "layout.list",
        "layout.get",
        "layout.save",
        "layout.load",
        "layout.delete",
    ] {
        assert!(names.contains(&m), "{m}");
    }
}

#[test]
fn layout_save_round_trips_without_env_or_secrets() {
    let home = Home::new("wssave");
    write_init(&home, DEV);
    let srv = Server::start(&home);
    let mut c = srv.client();
    let r = c.call("session.create", json!({ "name": "work" }));
    let p1 = r["pane"]["id"].as_str().unwrap().to_string();
    c.call(
        "pane.split",
        json!({ "target": p1, "direction": "below", "label": "logs",
                "command": ["sh", "-c", "sleep 300"] }),
    );
    c.call(
        "run",
        json!({ "command": ["sh", "-c", "sleep 300 # --token=hunter2hunter2"], "split": "tab",
                "env": { "SECRET_ENV": "do-not-save" } }),
    );
    let r = c.call("layout.save", json!({ "name": "work" }));
    assert_eq!(r["tabs"], 2);
    assert_eq!(r["panes"], 3);
    assert_eq!(r["redacted"], 1);
    let path = home.dir.join("layouts/work.json");
    let raw = std::fs::read_to_string(&path).unwrap();
    assert!(!raw.contains("hunter2"), "{raw}");
    assert!(!raw.contains("do-not-save"), "{raw}");
    assert!(!raw.contains("\"env\""), "{raw}");
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let doc: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(doc["format"], "ladybird-layout");
    assert_eq!(doc["version"], 1);
    let tab0 = &doc["layout"]["tabs"][0]["layout"];
    assert_eq!(tab0["split"], "column");
    assert_eq!(tab0["children"][1]["label"], "logs");
    assert_eq!(
        tab0["children"][1]["command"],
        json!(["sh", "-c", "sleep 300"])
    );
    assert_eq!(tab0["children"][1]["run"], false);
    assert!(
        tab0["children"][0].get("command").is_none(),
        "shell pane: {tab0}"
    );
    assert_eq!(doc["layout"]["tabs"][1]["layout"]["redacted"], true);

    // Overwrite needs force; init.lua names are refused.
    let e = c.call_raw("layout.save", json!({ "name": "work" }));
    assert_eq!(e["error"]["code"], "conflict");
    c.call("layout.save", json!({ "name": "work", "force": true }));
    let e = c.call_raw("layout.save", json!({ "name": "dev" }));
    assert_eq!(e["error"]["code"], "conflict");

    let l = c.call("layout.list", json!({}));
    let names: Vec<(&str, &str)> = l["layouts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| (x["name"].as_str().unwrap(), x["source"].as_str().unwrap()))
        .collect();
    assert_eq!(names, vec![("dev", "config"), ("work", "saved")]);

    // Load the saved layout: same shape, commands not started (saved layouts say run=false),
    // and the redacted one never runs even with run=true.
    let r = c.call(
        "layout.load",
        json!({ "name": "work", "session_name": "work2", "run": true }),
    );
    assert_eq!(r["created"], true);
    let s = &r["session"];
    assert_eq!(s["tabs"][0]["layout"]["split"], "column");
    let red = s["tabs"][1]["layout"]["pane"].as_str().unwrap().to_string();
    let t = c.wait_text(&red, "secrets were redacted", 10);
    assert!(t.contains("[redacted]"), "{t}");
    let st = c.call("state.get", json!({}));
    assert_ne!(st["panes"][&red]["command"][0], "sh");
    // run=true started the unredacted command.
    let logs = pane_by(&st, "label", "logs-2");
    assert_eq!(logs["command"], json!(["sh", "-c", "sleep 300"]));

    let r = c.call("layout.delete", json!({ "name": "work" }));
    assert_eq!(r["deleted"], true);
    assert!(!path.exists());
    let e = c.call_raw("layout.delete", json!({ "name": "work" }));
    assert_eq!(e["error"]["code"], "not_found");

    // A corrupt or newer file is reported, not loaded.
    std::fs::write(
        home.dir.join("layouts/bad.json"),
        r#"{"format":"ladybird-layout","version":99,"layout":{}}"#,
    )
    .unwrap();
    let e = c.call_raw("layout.load", json!({ "name": "bad" }));
    assert_eq!(e["error"]["code"], "bad_request");
    assert!(
        e["error"]["message"]
            .as_str()
            .unwrap()
            .contains("version 99")
    );
    let l = c.call("layout.list", json!({}));
    assert!(l["layouts"][0]["error"].is_string() || l["layouts"][1]["error"].is_string());
}

const RERUN: &str = r#"
ladybird.layout("svc", {
  cwd = "~",
  env = { LB_X = "fromcfg" },
  tabs = {
    { title = "svc", layout = { split = "column", children = {
      { title = "server", restore = "rerun",
        command = { "sh", "-c", "echo run >> runs.txt; echo runs-$(wc -l < runs.txt | tr -d ' ')-$LB_X; sleep 300" } },
      { label = "once", command = { "sh", "-c", "echo ran-once; sleep 300" } },
    } } },
  },
})
"#;

fn wait_count(c: &mut common::Client, target: &str, n: usize) {
    c.wait_text(target, &format!("runs-{n}-fromcfg"), 15);
}

#[test]
fn rerun_panes_restart_after_kill9_and_others_become_shells() {
    let home = Home::new("wsrerun");
    write_init(&home, RERUN);
    let mut srv = Server::start(&home);
    let mut c = srv.client();
    let r = c.call("layout.load", json!({ "name": "svc" }));
    let s = &r["session"];
    let server = s["tabs"][0]["layout"]["children"][0]["pane"]
        .as_str()
        .unwrap()
        .to_string();
    wait_count(&mut c, &server, 1);
    c.wait_text("once", "ran-once", 10);
    // Scrollback flush is every 2 s.
    std::thread::sleep(Duration::from_millis(2600));
    drop(c);
    srv.kill9();

    // Env values are never written to disk.
    for f in ["state.json", "state.journal"] {
        let raw = std::fs::read(home.dir.join(f)).unwrap_or_default();
        assert!(
            !String::from_utf8_lossy(&raw).contains("fromcfg"),
            "{f} contains the layout env"
        );
    }

    let mut srv = Server::start(&home);
    let mut c = srv.client();
    // Re-run, with the env looked up again from init.lua.
    wait_count(&mut c, &server, 2);
    let st = c.call("state.get", json!({}));
    assert_eq!(st["panes"][&server]["title"], "server");
    assert_eq!(st["panes"][&server]["command"][0], "sh");
    // The plain command pane is a shell now, with the hint.
    let once = pane_by(&st, "label", "once")["id"]
        .as_str()
        .unwrap()
        .to_string();
    c.wait_text(&once, "(was running: sh -c", 10);
    let t = c.call(
        "pane.capture",
        json!({ "target": once, "scrollback": true }),
    );
    // Once in the restored scrollback, once in the hint: the command did not run again.
    assert_eq!(
        t["text"].as_str().unwrap().matches("ran-once").count(),
        2,
        "{t}"
    );
    // A graceful restart behaves the same.
    std::thread::sleep(Duration::from_millis(300));
    drop(c);
    srv.stop();
    let srv = Server::start(&home);
    let mut c = srv.client();
    wait_count(&mut c, &server, 3);
    let st = c.call("state.get", json!({}));
    assert_eq!(st["panes"][&server]["title"], "server");
}

/// A client that tolerates the server dying under it.
struct Raw {
    s: UnixStream,
    buf: Vec<u8>,
    id: u64,
}

impl Raw {
    fn connect(path: &Path) -> Raw {
        let s = UnixStream::connect(path).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        Raw {
            s,
            buf: Vec::new(),
            id: 0,
        }
    }
    /// The reply, or None once the server is gone.
    fn call(&mut self, method: &str, params: Value) -> Option<Value> {
        self.id += 1;
        let mut out = Vec::new();
        let msg = json!({ "id": self.id, "method": method, "params": params }).to_string();
        frame::encode_frame(FRAME_JSON, msg.as_bytes(), &mut out);
        self.s.write_all(&out).ok()?;
        loop {
            if let Ok(Some((k, p, used))) = frame::decode_frame(&self.buf) {
                let v = (k == FRAME_JSON)
                    .then(|| serde_json::from_slice::<Value>(p).ok())
                    .flatten();
                self.buf.drain(..used);
                match v {
                    Some(v) if v["id"] == self.id => return Some(v),
                    _ => continue,
                }
            }
            let mut tmp = [0u8; 65536];
            match common::read_on(&mut self.s, &mut tmp) {
                Ok(0) | Err(_) => return None,
                Ok(n) => self.buf.extend_from_slice(&tmp[..n]),
            }
        }
    }
}

/// `kill -9` at random points while layouts are being saved and loaded: every file under
/// layouts/ is a complete layout, and every acknowledged `layout.load` is restored with its
/// pinned titles and layout.
#[test]
fn layout_rename_moves_the_file_and_never_replaces_one() {
    let home = Home::new("wsren");
    write_init(&home, DEV);
    let srv = Server::start(&home);
    let mut c = srv.client();
    c.call("session.create", json!({ "name": "work" }));
    c.call("layout.save", json!({ "name": "one" }));
    c.call("layout.save", json!({ "name": "two" }));
    let code = |v: Value| v["error"]["code"].as_str().unwrap_or("ok").to_string();
    for (name, to, want) in [
        ("one", "two", "conflict"),
        ("one", "dev", "conflict"),
        ("dev", "other", "conflict"),
        ("none", "other", "not_found"),
        ("one", "../x", "bad_request"),
        ("one", ".hidden", "bad_request"),
    ] {
        let e = c.call_raw("layout.rename", json!({ "name": name, "to": to }));
        assert_eq!(code(e), want, "{name} -> {to}");
    }
    let spec = c.call("layout.get", json!({ "name": "one" }))["spec"].clone();
    let r = c.call("layout.rename", json!({ "name": "one", "to": "three" }));
    assert_eq!(r, json!({ "name": "three", "renamed": true }));
    assert!(!home.dir.join("layouts/one.json").exists());
    let g = c.call("layout.get", json!({ "name": "three" }));
    assert_eq!(g["spec"], spec);
    let raw = std::fs::read_to_string(home.dir.join("layouts/three.json")).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&raw).unwrap()["name"],
        "three"
    );
    // Only the case changes: one file on a case-insensitive disk, still there afterwards.
    c.call("layout.rename", json!({ "name": "three", "to": "Three" }));
    let l = c.call("layout.list", json!({}));
    let names: Vec<&str> = l["layouts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Three", "dev", "two"]);
}

#[test]
fn kill9_mid_write_never_tears_layouts_or_loses_acked_loads() {
    let home = Home::new("wskill");
    write_init(
        &home,
        r#"ladybird.layout("t", { tabs = { { title = "a", layout = { split = "row", children = {
             { title = "pinned-a", command = { "sleep", "600" } },
             { title = "pinned-b", command = { "sleep", "600" } } } } } } })"#,
    );
    let iters: u64 = std::env::var("LB_WS_ITERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(6);
    let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut total = 0usize;
    for round in 0..iters {
        let mut srv = Server::start(&home);
        let sock = home.dir.join("ladybird.sock");
        let worker = std::thread::spawn(move || {
            let mut acked = Vec::new();
            let mut c = Raw::connect(&sock);
            for i in 0..100_000u64 {
                // At most 12 sessions a round (each pane is a process); then only saves.
                if acked.len() < 12 {
                    let Some(v) = c.call("layout.load", json!({ "name": "t", "new": true })) else {
                        break;
                    };
                    if let Some(id) = v["result"]["session"]["id"].as_str() {
                        acked.push(id.to_string());
                    }
                }
                let save = json!({ "name": format!("s{}", i % 3), "session": "t", "force": true });
                if c.call("layout.save", save).is_none() {
                    break;
                }
            }
            acked
        });
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        std::thread::sleep(Duration::from_millis(60 + seed % 400));
        srv.kill9();
        let acked = worker.join().unwrap();
        total += acked.len();

        let mut srv2 = Server::start(&home);
        let mut c = srv2.client();
        let st = c.call("state.get", json!({}));
        for id in &acked {
            let s = st["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["id"] == id.as_str())
                .unwrap_or_else(|| panic!("round {round}: acked session {id} lost"));
            let lay = &s["tabs"][0]["layout"];
            assert_eq!(lay["split"], "row", "round {round}");
            let kids = lay["children"].as_array().unwrap();
            assert_eq!(kids.len(), 2, "round {round}");
            for (k, want) in kids.iter().zip(["pinned-a", "pinned-b"]) {
                let p = k["pane"].as_str().unwrap();
                assert_eq!(st["panes"][p]["title"], want, "round {round}");
            }
        }
        let l = c.call("layout.list", json!({}));
        for e in l["layouts"].as_array().unwrap() {
            assert!(e.get("error").is_none(), "round {round}: torn layout {e}");
        }
        for f in std::fs::read_dir(home.dir.join("layouts"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let n = f.file_name().to_string_lossy().into_owned();
            if n.ends_with(".json") && !n.starts_with('.') {
                let raw = std::fs::read(f.path()).unwrap();
                let v: Value = serde_json::from_slice(&raw)
                    .unwrap_or_else(|e| panic!("round {round}: {n} torn: {e}"));
                assert_eq!(v["format"], "ladybird-layout");
            }
        }
        // Close this round's sessions so the next restore stays small.
        for s in st["sessions"].as_array().unwrap() {
            c.call("session.kill", json!({ "session": s["id"] }));
        }
        drop(c);
        srv2.stop();
    }
    assert!(total > 0, "no load was acknowledged in {iters} rounds");
}
