//! Runs the real `lb` binary against a mock server on a Unix socket (J/B framing), checking
//! the requests it sends and how it prints responses. The real-server tests live in tests/e2e.

use lb_common::testdir;
use lb_proto::frame::{FRAME_BINARY, FRAME_JSON, decode_frame, encode_frame};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type Log = Arc<Mutex<Vec<Value>>>;

struct Mock {
    home: PathBuf,
    log: Log,
}

impl Drop for Mock {
    fn drop(&mut self) {
        testdir::remove(&self.home);
    }
}

fn send(s: &mut UnixStream, v: &Value) {
    let mut out = Vec::new();
    encode_frame(FRAME_JSON, &serde_json::to_vec(v).unwrap(), &mut out);
    let _ = s.write_all(&out);
}

fn respond(method: &str, params: &Value) -> Result<Value, (&'static str, String)> {
    Ok(match method {
        "server.info" => {
            json!({"version":"0.4.0","pid":std::process::id(),"hostname":"mock","home":"/x","started_at":0,"uptime_s":5})
        }
        "state.get" => json!({
            "sessions":[{"id":"s1","name":"main","active_tab":"t1","created_at":0,"tabs":[
                {"id":"t1","title":"agents","active_pane":"p1","zoomed":null,"layout":{"pane":"p1"}}]}],
            "panes":{"p1":{"id":"p1","label":"job","title":"zsh","cwd":"/tmp","command":["zsh"],"pid":1,
                "cols":80,"rows":24,"status":{"state":"working","reason":null,"since":0,"source":"heuristic"},
                "agent":null,"exit_code":null,"resume":null,"created_at":0}}}),
        "run" => json!({"pane":{"id":"p7","label":params.get("label")}}),
        "wait" => {
            if params.get("timeout_s").is_some() {
                return Err(("conflict", "timeout".into()));
            }
            json!({"exit_code":3,"status":{"state":"failed"}})
        }
        "pane.capture" => {
            json!({"text": format!("captured {}", params["target"].as_str().unwrap_or(""))})
        }
        "pane.blocks" => {
            json!({"blocks":[{"id":4,"output_start":1,"output_end":3,"exit_code":0,"command":"git diff"}]})
        }
        "fs.upload" => {
            if params.get("upload_id").is_some() || params.get("more") == Some(&json!(true)) {
                json!({"path":"/up/big.bin","upload_id":"u1"})
            } else {
                json!({"path":"/up/f.txt"})
            }
        }
        "api.list" => {
            json!({"methods":[{"name":"run","summary":"Run a command"},{"name":"wait","summary":"Wait"}]})
        }
        "nope" => return Err(("not_found", "unknown method nope".into())),
        _ => json!({}),
    })
}

fn serve(mut s: UnixStream, log: Log, info: &Value) {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 65536];
    loop {
        let n = match s.read(&mut tmp) {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        buf.extend_from_slice(&tmp[..n]);
        while let Ok(Some((kind, payload, used))) = decode_frame(&buf) {
            if kind == FRAME_BINARY {
                log.lock().unwrap().push(json!({"binary": payload.len()}));
            } else {
                let req: Value = serde_json::from_slice(payload).unwrap();
                log.lock().unwrap().push(req.clone());
                let id = req["id"].clone();
                let method = req["method"].as_str().unwrap_or("").to_string();
                let answer = respond(&method, &req["params"]).map(|mut r| {
                    if method == "server.info"
                        && let (Some(r), Some(extra)) = (r.as_object_mut(), info.as_object())
                    {
                        r.extend(extra.clone());
                    }
                    r
                });
                match answer {
                    Ok(r) => send(&mut s, &json!({"id": id, "result": r})),
                    Err((code, msg)) => send(
                        &mut s,
                        &json!({"id": id, "error": {"code": code, "message": msg}}),
                    ),
                }
                if method == "events.subscribe" {
                    send(&mut s, &json!({"event":"pane.status","data":{"pane":"p1"}}));
                    // Binary output must be skipped by `lb events`.
                    let mut out = Vec::new();
                    encode_frame(FRAME_BINARY, &[1, 1, 0, 0, 0, b'x'], &mut out);
                    let _ = s.write_all(&out);
                    send(&mut s, &json!({"event":"notify","data":{"title":"t"}}));
                    return; // close: lb events exits
                }
                if method == "server.stop" {
                    // Nobody answers there any more, like after a real stop.
                    if let Some(p) = s.local_addr().ok().as_ref().and_then(|a| a.as_pathname()) {
                        let _ = std::fs::remove_file(p);
                    }
                    return;
                }
            }
            buf.drain(..used);
        }
    }
}

fn start() -> Mock {
    start_with(json!({}))
}

/// A mock whose `server.info` has these fields on top.
fn start_with(info: Value) -> Mock {
    let home = testdir::short_root().join(format!("lbm{}-{}", std::process::id(), rand_suffix()));
    std::fs::create_dir_all(&home).unwrap();
    let listener = UnixListener::bind(home.join("ladybird.sock")).unwrap();
    let log: Log = Default::default();
    let l2 = log.clone();
    std::thread::spawn(move || {
        for s in listener.incoming().flatten() {
            let (l, info) = (l2.clone(), info.clone());
            std::thread::spawn(move || serve(s, l, &info));
        }
    });
    Mock { home, log }
}

fn rand_suffix() -> usize {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

fn lb(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_lb"))
        .args(args)
        .env("LADYBIRD_HOME", home)
        .env_remove("LADYBIRD_PANE")
        .env_remove("LADYBIRD_SERVER")
        .env("NO_COLOR", "1")
        .output()
        .unwrap()
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn last_req(m: &Mock, method: &str) -> Value {
    m.log
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|v| v["method"] == method)
        .cloned()
        .unwrap_or(Value::Null)
}

#[test]
fn ls_human_and_json() {
    let m = start();
    let o = lb(&m.home, &["ls"]);
    assert!(o.status.success(), "{o:?}");
    assert!(
        stdout(&o).contains("p1   working [job] zsh"),
        "{}",
        stdout(&o)
    );
    let o = lb(&m.home, &["ls", "--json"]);
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["sessions"][0]["name"], "main");
}

#[test]
fn run_wait_capture_send() {
    let m = start();
    let o = lb(
        &m.home,
        &[
            "run",
            "--label",
            "t",
            "--split",
            "below",
            "-e",
            "A=1",
            "--",
            "make test",
        ],
    );
    assert_eq!(stdout(&o).trim(), "p7 t");
    let r = last_req(&m, "run");
    assert_eq!(r["params"]["command"], "make test");
    assert_eq!(r["params"]["split"], "below");
    assert_eq!(r["params"]["env"]["A"], "1");
    assert!(r["params"]["cwd"].is_string());

    lb(&m.home, &["run", "--", "ls", "-la"]);
    assert_eq!(
        last_req(&m, "run")["params"]["command"],
        json!(["ls", "-la"])
    );

    let o = lb(&m.home, &["wait", "t"]);
    assert_eq!(o.status.code(), Some(3));
    assert_eq!(stdout(&o).trim(), "failed (exit 3)");
    let o = lb(&m.home, &["wait", "t", "--timeout", "0.5"]);
    assert_eq!(o.status.code(), Some(124));

    let o = lb(&m.home, &["capture", "t", "--last-block"]);
    assert_eq!(stdout(&o).trim(), "captured t");
    assert_eq!(last_req(&m, "pane.capture")["params"]["block"], "last");
    lb(&m.home, &["capture", "t", "-n", "5", "--block", "4"]);
    let c = last_req(&m, "pane.capture");
    assert_eq!(
        (c["params"]["lines"].clone(), c["params"]["block"].clone()),
        (json!(5), json!(4))
    );

    lb(&m.home, &["send", "t", r"ls\n", "--enter"]);
    assert_eq!(last_req(&m, "pane.input")["params"]["data"], "ls\n\r");
    lb(&m.home, &["send", "--raw", "t", r"a\n"]);
    assert_eq!(last_req(&m, "pane.input")["params"]["data"], r"a\n");
}

#[test]
fn send_binary_is_chunked_base64() {
    let m = start();
    let mut child = Command::new(env!("CARGO_BIN_EXE_lb"))
        .args(["send", "p1", "-"])
        .env("LADYBIRD_HOME", &m.home)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let data: Vec<u8> = (0..9 * 1024 * 1024u32).map(|i| (i % 251) as u8).collect();
    child.stdin.take().unwrap().write_all(&data).unwrap();
    assert!(child.wait_with_output().unwrap().status.success());
    let log = m.log.lock().unwrap();
    let chunks: Vec<&Value> = log.iter().filter(|v| v["method"] == "pane.input").collect();
    assert_eq!(chunks.len(), 3);
    use base64::Engine as _;
    let mut joined = Vec::new();
    for c in chunks {
        joined.extend(
            base64::engine::general_purpose::STANDARD
                .decode(c["params"]["data_b64"].as_str().unwrap())
                .unwrap(),
        );
    }
    assert_eq!(joined, data);
}

#[test]
fn status_uses_ladybird_pane() {
    let m = start();
    let o = Command::new(env!("CARGO_BIN_EXE_lb"))
        .args(["status", "waiting", "--reason", "input"])
        .env("LADYBIRD_HOME", &m.home)
        .env("LADYBIRD_PANE", "p9")
        .output()
        .unwrap();
    assert!(o.status.success(), "{o:?}");
    let r = last_req(&m, "status.set");
    assert_eq!(
        r["params"],
        json!({"target":"p9","state":"waiting","reason":"input"})
    );
    // Without the env var and without a target it is a clear error.
    let o = lb(&m.home, &["status", "done"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("no target"));
    let o = lb(&m.home, &["status", "p1", "bogus"]);
    assert_eq!(o.status.code(), Some(1));
}

#[test]
fn events_stream_json_lines() {
    let m = start();
    let o = lb(
        &m.home,
        &["events", "--kind", "pane.status", "--kind", "notify"],
    );
    let lines: Vec<&str> = std::str::from_utf8(&o.stdout).unwrap().lines().collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].contains("pane.status"));
    assert_eq!(
        last_req(&m, "events.subscribe")["params"]["kinds"],
        json!(["pane.status", "notify"])
    );
}

#[test]
fn errors_upload_api_blocks_stop() {
    let m = start();
    let o = lb(&m.home, &["call", "nope"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("not_found: unknown method nope"));

    let f = m.home.join("f.txt");
    std::fs::write(&f, b"hello").unwrap();
    let o = lb(&m.home, &["upload", f.to_str().unwrap()]);
    assert_eq!(stdout(&o).trim(), "/up/f.txt");
    let big = m.home.join("big.bin");
    std::fs::write(&big, vec![7u8; 9 * 1024 * 1024]).unwrap();
    let o = lb(&m.home, &["upload", big.to_str().unwrap()]);
    assert_eq!(stdout(&o).trim(), "/up/big.bin");
    let ups: Vec<Value> = m
        .log
        .lock()
        .unwrap()
        .iter()
        .filter(|v| v["method"] == "fs.upload")
        .cloned()
        .collect();
    assert_eq!(ups.len(), 4);
    assert_eq!(ups[1]["params"]["name"], "big.bin");
    assert_eq!(ups[1]["params"]["more"], true);
    assert_eq!(ups[3]["params"]["upload_id"], "u1");
    assert_eq!(ups[3]["params"]["more"], false);

    let o = lb(&m.home, &["api"]);
    assert!(stdout(&o).contains("run   Run a command"));
    let o = lb(&m.home, &["blocks", "p1"]);
    assert!(stdout(&o).contains("git diff"));

    let o = lb(&m.home, &["--json", "server", "status"]);
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["hostname"], "mock");
}

#[test]
fn not_running_status_and_fast_roundtrip() {
    let home = std::env::temp_dir().join(format!("lbm-none-{}", std::process::id()));
    let o = lb(&home, &["server", "status"]);
    assert_eq!(o.status.code(), Some(3));
    assert_eq!(stdout(&o).trim(), "not running");
    let o = lb(&home, &["version"]);
    assert!(stdout(&o).starts_with(&format!("lb {}", env!("CARGO_PKG_VERSION"))));
    let _ = std::fs::remove_dir_all(&home);

    // A local round trip (process start + connect + request + print) should be a few ms.
    let m = start();
    lb(&m.home, &["ls"]);
    let mut best = Duration::MAX;
    for _ in 0..10 {
        let t = Instant::now();
        let o = lb(&m.home, &["ls"]);
        assert!(o.status.success());
        best = best.min(t.elapsed());
    }
    eprintln!("lb ls round trip (best of 10): {best:?}");
    assert!(best < Duration::from_millis(50), "{best:?}");
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// A server started before an upgrade: what it does not know is explained, and an option it
/// would silently ignore is refused.
#[test]
fn an_older_server_is_named_in_the_error() {
    let m = start(); // server.info says 0.4.0
    let o = lb(&m.home, &["call", "nope"]);
    let e = stderr(&o);
    assert!(!o.status.success());
    for want in [
        "unknown method nope",
        "Ladybird 0.4.0",
        lb_proto::VERSION,
        "lb kill-server",
    ] {
        assert!(e.contains(want), "{want:?} missing in {e}");
    }
    let o = lb(&m.home, &["wait", "p1", "--until", "prompt"]);
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("does not know --until"),
        "{}",
        stderr(&o)
    );
    let sent = m.log.lock().unwrap();
    assert!(!sent.iter().any(|r| r["method"] == "wait"), "{sent:?}");
    drop(sent);
    // The same version: only the server's own words.
    let m = start_with(json!({ "version": lb_proto::VERSION }));
    let e = stderr(&lb(&m.home, &["call", "nope"]));
    assert!(
        e.contains("unknown method nope") && !e.contains("kill-server"),
        "{e}"
    );
}

/// A server from before `server.restart` is not asked for it. What it can do is said, with what that costs.
#[test]
fn a_server_that_cannot_be_replaced_is_told_apart() {
    for info in [
        json!({ "version": "1.0.0" }),
        json!({ "version": lb_proto::VERSION, "hands_over": false }),
    ] {
        let m = start_with(info.clone());
        let o = lb(&m.home, &["server", "restart"]);
        assert_eq!(o.status.code(), Some(1));
        let e = stderr(&o);
        let version = info["version"].as_str().unwrap();
        for want in [
            version,
            "lb kill-server",
            "everything else that runs in a pane ends",
        ] {
            assert!(e.contains(want), "{want:?} missing in {e}");
        }
        let sent = m.log.lock().unwrap();
        assert!(
            !sent.iter().any(|r| r["method"] == "server.restart"),
            "{sent:?}"
        );
    }
    // One that can, and is older than this `lb`.
    let m = start_with(json!({ "hands_over": true }));
    let e = stderr(&lb(&m.home, &["call", "nope"]));
    assert!(
        e.contains("lb server restart") && !e.contains("kill-server"),
        "{e}"
    );
}

/// Stopping a server that cannot save would throw away changes it already accepted.
#[test]
fn a_server_that_cannot_save_is_not_stopped_without_force() {
    let m = start_with(json!({ "save_error": "layout: No space left on device" }));
    for args in [&["kill-server"][..], &["server", "stop"]] {
        let o = lb(&m.home, args);
        assert!(!o.status.success());
        let e = stderr(&o);
        assert!(e.contains("No space left") && e.contains("--force"), "{e}");
    }
    let stopped = |m: &Mock| {
        let log = m.log.lock().unwrap();
        log.iter().any(|r| r["method"] == "server.stop")
    };
    assert!(!stopped(&m));
    let o = lb(&m.home, &["server", "status"]);
    assert!(stdout(&o).contains("No space left"), "{}", stdout(&o));
    let o = lb(&m.home, &["kill-server", "--force"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(stopped(&m));
}
