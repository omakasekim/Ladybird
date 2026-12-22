use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use lb_proto::ErrorCode;
use lb_proto::frame::KIND_OUTPUT;
use serde_json::json;

use super::conn::KIND_SNAPSHOT;
use super::mock::{Got, Mock, pattern};
use super::*;

fn start() -> (Net, Arc<AtomicUsize>) {
    let wakes = Arc::new(AtomicUsize::new(0));
    let w = wakes.clone();
    let net = Net::start(Arc::new(move || {
        w.fetch_add(1, Ordering::SeqCst);
    }));
    (net, wakes)
}

/// Short temp dir (Unix socket paths are limited to ~104 bytes on macOS).
fn short_dir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("lbn")
        .tempdir_in("/tmp")
        .unwrap()
}

fn write_server_json(home: &Path, socket: &Path) {
    let sf = lb_proto::ServerFile {
        pid: 1,
        port: 0,
        token: "t".into(),
        socket: socket.display().to_string(),
        version: "mock".into(),
        tls: false,
        fingerprint: None,
    };
    std::fs::write(
        home.join("server.json"),
        serde_json::to_string(&sf).unwrap(),
    )
    .unwrap();
}

/// Drain until `pred` matches an event; returns everything drained (including the match).
fn wait_for(net: &Net, what: &str, mut pred: impl FnMut(&NetEvent) -> bool) -> Vec<NetEvent> {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut all = Vec::new();
    let mut seen = 0;
    loop {
        net.drain(&mut all);
        while seen < all.len() {
            if pred(&all[seen]) {
                return all;
            }
            seen += 1;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {what}: {all:?}"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn is_response(ev: &NetEvent, want: u64) -> bool {
    matches!(ev, NetEvent::Response { id, .. } if *id == want)
}

fn response(evs: &[NetEvent], want: u64) -> &Result<serde_json::Value, lb_proto::RpcError> {
    evs.iter()
        .find_map(|e| match e {
            NetEvent::Response { id, result, .. } if *id == want => Some(result),
            _ => None,
        })
        .unwrap()
}

fn recv_bin(mock: &Mock) -> (u8, u32, Vec<u8>) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match mock.got.recv_timeout(left).unwrap() {
            Got::Bin { kind, pane, data } => return (kind, pane, data),
            Got::Req { .. } => {}
        }
    }
}

fn unix_setup() -> (tempfile::TempDir, PathBuf, Mock) {
    let dir = short_dir();
    let sock = dir.path().join("a.sock");
    let mock = Mock::unix(sock.clone());
    write_server_json(dir.path(), &sock);
    (dir, sock, mock)
}

fn connect_local(net: &Net, home: &Path) {
    net.connect(
        "s".into(),
        Endpoint::Local {
            home: home.to_path_buf(),
            spawn: false,
        },
    );
    wait_for(net, "Connected", |e| {
        matches!(e, NetEvent::Connected { .. })
    });
}

/// Shared checks for an already-connected server "s".
fn exercise(net: &Net, mock: &Mock, chunk: usize) {
    let id = net.call("s", "server.info", json!({}));
    let evs = wait_for(net, "server.info", |e| is_response(e, id));
    assert_eq!(
        response(&evs, id).as_ref().unwrap(),
        &json!({"version": "mock"})
    );

    let id = net.call("s", "fail", json!({}));
    let evs = wait_for(net, "fail", |e| is_response(e, id));
    assert_eq!(
        response(&evs, id).as_ref().unwrap_err().code,
        ErrorCode::NotFound
    );

    // Unparseable JSON is skipped; the connection survives.
    mock.garbage();
    mock.event("pane.title", json!({"pane": "p3", "title": "vim"}));
    let evs = wait_for(net, "event", |e| matches!(e, NetEvent::Event { .. }));
    match evs.last().unwrap() {
        NetEvent::Event { event, data, .. } => {
            assert_eq!(event, "pane.title");
            assert_eq!(data["title"], "vim");
        }
        _ => unreachable!(),
    }

    // Output split into tiny writes, with a snapshot in between: order kept, snapshot not merged.
    let a = pattern(0, 300).to_vec();
    let b = pattern(7, 50).to_vec();
    let c = pattern(300, 200).to_vec();
    mock.output(KIND_OUTPUT, 17, &a, chunk);
    mock.output(KIND_SNAPSHOT, 17, &b, chunk);
    mock.output(KIND_OUTPUT, 17, &c[..100], chunk);
    mock.output(9, 17, b"unknown kind", chunk);
    mock.output(KIND_OUTPUT, 17, &c[100..], chunk);
    mock.event("done", json!(null));
    let evs = wait_for(
        net,
        "done",
        |e| matches!(e, NetEvent::Event { event, .. } if event == "done"),
    );
    let mut seq: Vec<(char, Vec<u8>)> = Vec::new();
    for e in evs {
        match e {
            NetEvent::Output { pane: 17, data, .. } => match seq.last_mut() {
                Some(('o', d)) => d.extend_from_slice(&data),
                _ => seq.push(('o', data)),
            },
            NetEvent::Snapshot { pane: 17, data, .. } => seq.push(('s', data)),
            _ => {}
        }
    }
    assert_eq!(seq, vec![('o', a), ('s', b), ('o', c)]);

    net.input("s", 42, b"ls -la\r");
    assert_eq!(recv_bin(mock), (2, 42, b"ls -la\r".to_vec()));
}

#[test]
fn unix_basic() {
    let (net, _) = start();
    let (dir, _sock, mock) = unix_setup();
    connect_local(&net, dir.path());
    assert!(net.is_connected("s"));
    exercise(&net, &mock, 3);
}

#[test]
fn reconnect_and_pending_offline() {
    let (net, _) = start();
    let (dir, _sock, mock) = unix_setup();
    connect_local(&net, dir.path());
    let hang = net.call("s", "hang", json!({}));
    // Make sure the request reached the mock before killing it.
    loop {
        if let Got::Req { method } = mock.got.recv_timeout(Duration::from_secs(5)).unwrap()
            && method == "hang"
        {
            break;
        }
    }
    drop(mock);
    let evs = wait_for(&net, "Disconnected", |e| {
        matches!(e, NetEvent::Disconnected { .. })
    });
    assert_eq!(
        response(&evs, hang).as_ref().unwrap_err().message,
        "offline"
    );
    match evs.last().unwrap() {
        NetEvent::Disconnected { retry_in_ms, .. } => assert_eq!(*retry_in_ms, 100),
        _ => unreachable!(),
    }
    // Server comes back on a new socket.
    let sock2 = dir.path().join("b.sock");
    let mock2 = Mock::unix(sock2.clone());
    write_server_json(dir.path(), &sock2);
    wait_for(&net, "Connected", |e| {
        matches!(e, NetEvent::Connected { .. })
    });
    let id = net.call("s", "server.info", json!({}));
    let evs = wait_for(&net, "server.info", |e| is_response(e, id));
    assert!(response(&evs, id).is_ok());
    drop(mock2);
}

#[test]
fn offline_call_and_backoff() {
    let (net, _) = start();
    let id = net.call("nowhere", "server.info", json!({}));
    let mut evs = Vec::new();
    net.drain(&mut evs);
    assert_eq!(evs.len(), 1, "offline error is queued immediately");
    assert_eq!(response(&evs, id).as_ref().unwrap_err().message, "offline");
    assert_eq!(
        response(&evs, id).as_ref().unwrap_err().code,
        ErrorCode::Internal
    );
    net.input("nowhere", 1, b"x"); // silently dropped

    // No server.json: retries with doubling backoff.
    let dir = short_dir();
    net.connect(
        "s".into(),
        Endpoint::Local {
            home: dir.path().to_path_buf(),
            spawn: false,
        },
    );
    let mut retries = Vec::new();
    wait_for(&net, "3 failures", |e| {
        if let NetEvent::Disconnected { retry_in_ms, .. } = e {
            retries.push(*retry_in_ms);
        }
        retries.len() == 3
    });
    assert_eq!(retries, vec![100, 200, 400]);
    net.disconnect("s");
}

#[test]
fn websocket() {
    let (net, _) = start();
    let mock = Mock::ws("s3cret/+ x");
    net.connect(
        "s".into(),
        Endpoint::Remote {
            url: mock.url.clone(),
            token: "wrong".into(),
            home: PathBuf::from("/nonexistent-lb-home"),
            fingerprint: None,
        },
    );
    let evs = wait_for(&net, "rejection", |e| {
        matches!(e, NetEvent::Disconnected { .. })
    });
    match evs.last().unwrap() {
        NetEvent::Disconnected {
            reason,
            retry_in_ms,
            ..
        } => {
            assert!(reason.contains("401"), "{reason}");
            assert!(*retry_in_ms > 0);
        }
        _ => unreachable!(),
    }
    assert!(!net.is_connected("s"));
    net.connect(
        "s".into(),
        Endpoint::Remote {
            url: mock.url.clone(),
            token: "s3cret/+ x".into(),
            home: PathBuf::from("/nonexistent-lb-home"),
            fingerprint: None,
        },
    );
    wait_for(&net, "Connected", |e| {
        matches!(e, NetEvent::Connected { .. })
    });
    exercise(&net, &mock, 0);
}

fn flood(remote: bool) {
    const TOTAL: usize = 50 * 1024 * 1024;
    let (net, _) = start();
    let (_dir, _sock, mock);
    if remote {
        mock = Mock::ws("t");
        net.connect(
            "s".into(),
            Endpoint::Remote {
                url: mock.url.clone(),
                token: "t".into(),
                home: PathBuf::from("/nonexistent-lb-home"),
                fingerprint: None,
            },
        );
        wait_for(&net, "Connected", |e| {
            matches!(e, NetEvent::Connected { .. })
        });
    } else {
        (_dir, _sock, mock) = unix_setup();
        connect_local(&net, _dir.path());
    }
    mock.flood(5, TOTAL);
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut got = 0usize;
    let mut evs = Vec::new();
    // Let the queue fill up before consuming: readers must pause at the limit.
    while net.queued_output_bytes() <= BACKPRESSURE_LIMIT {
        assert!(Instant::now() < deadline, "queue never filled");
        std::thread::sleep(Duration::from_millis(2));
    }
    std::thread::sleep(Duration::from_millis(50));
    let paused = net.queued_output_bytes() <= BACKPRESSURE_LIMIT + 1024 * 1024;
    while got < TOTAL {
        assert!(Instant::now() < deadline, "flood stalled at {got}");
        std::thread::sleep(Duration::from_millis(5)); // slow consumer
        evs.clear();
        net.drain(&mut evs);
        for e in &evs {
            if let NetEvent::Output { pane, data, .. } = e {
                assert_eq!(*pane, 5);
                assert!(
                    data.as_slice() == pattern(got, data.len()),
                    "bytes out of order at {got}"
                );
                got += data.len();
            }
        }
    }
    assert_eq!(got, TOTAL);
    let peak = net.shared.peak_bytes.load(Ordering::Relaxed);
    assert!(paused, "readers did not pause at the limit");
    assert!(
        peak <= BACKPRESSURE_LIMIT + 1024 * 1024,
        "queued output peaked at {peak} bytes"
    );
}

#[test]
fn backpressure_unix() {
    flood(false);
}

#[test]
fn backpressure_ws() {
    flood(true);
}

#[test]
fn wake_coalescing() {
    let (net, wakes) = start();
    let (dir, _sock, mock) = unix_setup();
    connect_local(&net, dir.path());
    let base = wakes.load(Ordering::SeqCst);
    for i in 0..1000 {
        mock.event("tick", json!(i));
    }
    // Do not drain until everything arrived: one wake for the whole burst.
    let deadline = Instant::now() + Duration::from_secs(5);
    while lock(&net.shared.queue).len() < 1000 {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(wakes.load(Ordering::SeqCst) - base, 1);
    let mut evs = Vec::new();
    net.drain(&mut evs);
    assert_eq!(evs.len(), 1000);
    // Next burst after a drain wakes again, still coalesced.
    for i in 0..1000 {
        mock.event("tick", json!(i));
    }
    let mut n = 0;
    let evs2 = wait_for(&net, "second burst", |_| {
        n += 1;
        n == 1000
    });
    assert_eq!(evs2.len(), 1000);
    let total = wakes.load(Ordering::SeqCst) - base;
    assert!((2..200).contains(&total), "{total} wakes for 2000 messages");
}

#[test]
fn replace_and_disconnect() {
    let (net, _) = start();
    let (dir, _sock, mock) = unix_setup();
    connect_local(&net, dir.path());
    let hang = net.call("s", "hang", json!({}));
    net.disconnect("s");
    let mut evs = Vec::new();
    net.drain(&mut evs);
    assert_eq!(
        response(&evs, hang).as_ref().unwrap_err().message,
        "offline"
    );
    assert!(!net.is_connected("s"));
    std::thread::sleep(Duration::from_millis(100));
    evs.clear();
    net.drain(&mut evs);
    assert!(
        !evs.iter().any(|e| matches!(
            e,
            NetEvent::Connected { .. } | NetEvent::Disconnected { .. }
        )),
        "disconnect is quiet: {evs:?}"
    );
    // Connecting again works.
    connect_local(&net, dir.path());
    exercise(&net, &mock, 2);
}

#[test]
fn url_encoding() {
    assert_eq!(conn::url_encode("aZ09-._~"), "aZ09-._~");
    assert_eq!(conn::url_encode("a b/+&="), "a%20b%2F%2B%26%3D");
}

// ---------------------------------------------------------------- real servers (headless ladybirdd)

/// A `ladybirdd` in a temp home (no window, LADYBIRD_NO_OSASCRIPT=1), killed on drop.
struct RealServer {
    child: std::process::Child,
    dir: tempfile::TempDir,
    sf: lb_proto::ServerFile,
}

fn ladybirdd_bin() -> PathBuf {
    static BIN: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    BIN.get_or_init(|| {
        // The test binary lives somewhere under target/<profile>/; ladybirdd sits in target/<profile>/.
        let find = || {
            let exe = std::env::current_exe().ok()?;
            exe.ancestors()
                .skip(1)
                .map(|d| d.join("ladybirdd"))
                .find(|p| p.is_file())
        };
        if let Some(p) = find() {
            return p;
        }
        let st = std::process::Command::new("nice")
            .args([
                "-n",
                "15",
                env!("CARGO"),
                "build",
                "-p",
                "lb_server",
                "--bin",
                "ladybirdd",
            ])
            .env("CARGO_BUILD_JOBS", "4")
            .status()
            .unwrap();
        assert!(st.success(), "building ladybirdd failed");
        find().expect("ladybirdd built but not found next to the test binary")
    })
    .clone()
}

impl RealServer {
    fn start(tls: bool) -> RealServer {
        let dir = short_dir();
        let home = dir.path().join("h");
        std::fs::create_dir_all(dir.path().join("u")).unwrap();
        let mut cmd = std::process::Command::new(ladybirdd_bin());
        cmd.args([
            "--home",
            home.to_str().unwrap(),
            "--port",
            "0",
            "--no-restore",
        ]);
        if tls {
            cmd.arg("--tls");
        }
        let child = cmd
            .env("HOME", dir.path().join("u"))
            .env("SHELL", "/bin/sh")
            .env("LADYBIRD_NO_OSASCRIPT", "1")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap_or_else(|e| panic!("spawning {}: {e}", ladybirdd_bin().display()));
        let deadline = Instant::now() + Duration::from_secs(10);
        let sf = loop {
            if let Ok(t) = std::fs::read_to_string(home.join("server.json"))
                && let Ok(sf) = serde_json::from_str::<lb_proto::ServerFile>(&t)
            {
                break sf;
            }
            assert!(Instant::now() < deadline, "ladybirdd did not start");
            std::thread::sleep(Duration::from_millis(10));
        };
        RealServer { child, dir, sf }
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("h")
    }
}

impl Drop for RealServer {
    fn drop(&mut self) {
        let _ = std::process::Command::new("kill")
            .args(["-TERM", &self.child.id().to_string()])
            .status();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn wait_connected(net: &Net, server: &str) {
    wait_for(net, "connected", |e| {
        if let NetEvent::Disconnected {
            server: s, reason, ..
        } = e
            && s == server
        {
            panic!("{server} disconnected: {reason}");
        }
        matches!(e, NetEvent::Connected { server: s } if s == server)
    });
}

#[test]
fn real_wss_pins_first_use_and_refuses_mismatch() {
    let srv = RealServer::start(true);
    assert!(srv.sf.tls);
    let fp = srv.sf.fingerprint.clone().unwrap();
    let client = short_dir();
    let url = format!("wss://127.0.0.1:{}/ws", srv.sf.port);
    let (net, _) = start();
    net.connect(
        "a".into(),
        Endpoint::Remote {
            url: url.clone(),
            token: srv.sf.token.clone(),
            home: client.path().to_path_buf(),
            fingerprint: None,
        },
    );
    wait_connected(&net, "a");
    let id = net.call("a", "server.info", json!({}));
    let evs = wait_for(&net, "server.info", |e| is_response(e, id));
    assert!(response(&evs, id).is_ok());
    let known = lb_remote::pin::KnownServers::load(client.path()).unwrap();
    assert_eq!(
        known
            .get(&format!("127.0.0.1:{}", srv.sf.port))
            .map(|k| k.fingerprint.clone()),
        Some(fp.clone()),
        "pinned on first use"
    );
    // A different certificate than the pinned one is refused, with the SSH-style message.
    let mut ks = lb_remote::pin::KnownServers::load(client.path()).unwrap();
    ks.insert(
        &format!("127.0.0.1:{}", srv.sf.port),
        &format!("sha256:{}", "0".repeat(64)),
    );
    ks.save().unwrap();
    net.connect(
        "b".into(),
        Endpoint::Remote {
            url,
            token: srv.sf.token.clone(),
            home: client.path().to_path_buf(),
            fingerprint: None,
        },
    );
    let evs = wait_for(
        &net,
        "refusal",
        |e| matches!(e, NetEvent::Disconnected { server, .. } if server == "b"),
    );
    let reason = evs
        .iter()
        .find_map(|e| match e {
            NetEvent::Disconnected { server, reason, .. } if server == "b" => Some(reason.clone()),
            _ => None,
        })
        .unwrap();
    assert!(
        reason.contains("does NOT match") && reason.contains(&fp),
        "{reason}"
    );
    assert!(!net.is_connected("b"));
}

#[test]
fn token_never_sent_in_clear_to_remote_hosts() {
    let (net, _) = start();
    let client = short_dir();
    net.connect(
        "x".into(),
        Endpoint::Remote {
            url: "ws://192.0.2.1:7711/ws".into(),
            token: "secret".into(),
            home: client.path().to_path_buf(),
            fingerprint: None,
        },
    );
    let t = Instant::now();
    let evs = wait_for(&net, "refusal", |e| {
        matches!(e, NetEvent::Disconnected { .. })
    });
    assert!(
        t.elapsed() < Duration::from_secs(2),
        "must not even try to connect"
    );
    assert!(
        evs.iter().any(
            |e| matches!(e, NetEvent::Disconnected { reason, .. } if reason.contains("clear text"))
        ),
        "{evs:?}"
    );
}

#[test]
fn real_chunked_upload_with_progress() {
    let srv = RealServer::start(false);
    let (net, _) = start();
    net.connect(
        "s".into(),
        Endpoint::Local {
            home: srv.home(),
            spawn: false,
        },
    );
    wait_connected(&net, "s");
    // 13 MiB + a bit: over the old 8/12 MB drag-and-drop cap, not a multiple of the chunk size.
    let src = short_dir();
    let path = src.path().join("big file.bin");
    let mut data = vec![0u8; 13 * 1024 * 1024 + 12345];
    let mut x: u64 = 0x9e3779b97f4a7c15;
    for b in data.iter_mut() {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *b = x as u8;
    }
    std::fs::write(&path, &data).unwrap();
    let id = net.upload("s", path, "big file.bin".into());
    let mut progress = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(30);
    let result = 'outer: loop {
        let mut evs = Vec::new();
        net.drain(&mut evs);
        for e in evs {
            if let NetEvent::Upload {
                id: i,
                sent,
                total,
                result,
                ..
            } = e
                && i == id
            {
                assert_eq!(total, data.len() as u64);
                progress.push(sent);
                if let Some(r) = result {
                    break 'outer r;
                }
            }
        }
        assert!(Instant::now() < deadline, "upload timed out: {progress:?}");
        std::thread::sleep(Duration::from_millis(5));
    };
    let stored = result.unwrap();
    assert!(stored.contains("uploads"), "{stored}");
    assert_eq!(
        std::fs::read(&stored).unwrap(),
        data,
        "byte-identical on the server"
    );
    assert!(progress.windows(2).all(|w| w[0] <= w[1]), "{progress:?}");
    assert_eq!(progress.last(), Some(&(data.len() as u64)));
    // Missing file: an error result, not a hang.
    let id = net.upload("s", src.path().join("nope"), "nope".into());
    let evs = wait_for(
        &net,
        "upload error",
        |e| matches!(e, NetEvent::Upload { id: i, result: Some(_), .. } if *i == id),
    );
    assert!(
        evs.iter()
            .any(|e| matches!(e, NetEvent::Upload { id: i, result: Some(Err(_)), .. } if *i == id))
    );
}

/// Clipboard sync end to end: two real servers, the GUI's Net plus its `ClipSync` rule (exactly what
/// app/events.rs runs), and another client setting the clipboard on one server.
#[test]
fn real_clipboard_sync_across_two_servers() {
    use super::clip::ClipSync;
    let a = RealServer::start(false);
    let b = RealServer::start(false);
    let (net, _) = start();
    for (id, s) in [("A", &a), ("B", &b)] {
        net.connect(
            id.into(),
            Endpoint::Local {
                home: s.home(),
                spawn: false,
            },
        );
        wait_connected(&net, id);
        let sub = net.call(id, "events.subscribe", json!({ "kinds": ["clipboard"] }));
        wait_for(&net, "subscribe", |e| is_response(e, sub));
    }
    // Another client on A (e.g. `lb` in a pane over there) copies something.
    let (other, _) = start();
    other.connect(
        "A".into(),
        Endpoint::Local {
            home: a.home(),
            spawn: false,
        },
    );
    wait_connected(&other, "A");
    let mut clip = ClipSync::new();
    let mut system_clipboard: Vec<String> = Vec::new();
    let mut events = 0usize;
    fn run(
        net: &Net,
        clip: &mut ClipSync,
        system_clipboard: &mut Vec<String>,
        events: &mut usize,
        ms: u64,
    ) {
        let until = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < until {
            let mut evs = Vec::new();
            net.drain(&mut evs);
            for e in evs {
                if let NetEvent::Event {
                    server,
                    event,
                    data,
                } = e
                    && event == "clipboard"
                {
                    *events += 1;
                    if let Some(text) = clip.incoming(&data).map(str::to_string) {
                        system_clipboard.push(text.clone());
                        let to = if server == "A" { "B" } else { "A" };
                        net.call(to, "clipboard.set", clip.params(&text));
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    other.call("A", "clipboard.set", json!({ "text": "from A" }));
    run(&net, &mut clip, &mut system_clipboard, &mut events, 800);
    // A's event (mirrored to B) + B's echo of our mirror (dropped by source id). Nothing more.
    assert_eq!(system_clipboard, vec!["from A".to_string()]);
    assert_eq!(events, 2, "no echo storm");
    // The reverse direction, through B.
    other.connect(
        "B".into(),
        Endpoint::Local {
            home: b.home(),
            spawn: false,
        },
    );
    wait_connected(&other, "B");
    other.call("B", "clipboard.set", json!({ "text": "from B 한글" }));
    run(&net, &mut clip, &mut system_clipboard, &mut events, 800);
    assert_eq!(
        system_clipboard,
        vec!["from A".to_string(), "from B 한글".to_string()]
    );
    assert_eq!(events, 4);
}
