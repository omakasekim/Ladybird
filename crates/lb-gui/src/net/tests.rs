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
        listen: None,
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

// ---------------------------------------------------------------- flow control (real ladybirdd)

struct FlowRun {
    lat_ms: Vec<f64>,
    lost: usize,
    flood_mib: f64,
    secs: f64,
    granted: u32,
    snapshots: usize,
}

impl FlowRun {
    fn pct(&self, p: usize) -> f64 {
        crate::perfbench::percentile(&self.lat_ms, p)
    }
    fn print(&self, tag: &str) {
        println!(
            "{tag}: window {} snapshots {} echoes {} lost {}, echo p50 {:.2} ms p90 {:.2} p99 {:.2} max {:.2}; pane A {:.1} MiB in {:.1} s = {:.1} MiB/s",
            self.granted,
            self.snapshots,
            self.lat_ms.len(),
            self.lost,
            self.pct(50),
            self.pct(90),
            self.pct(99),
            self.lat_ms.last().copied().unwrap_or(0.0),
            self.flood_mib,
            self.secs,
            self.flood_mib / self.secs.max(1e-9),
        );
    }
}

/// A real ladybirdd, the real Net client and a real parse thread (term/pane_term.rs) for pane A,
/// consumed the way App::pump does (legacy: stop draining while A's held output is over
/// `app::parse::HELD_LIMIT`; flow: keep draining, ack as A's parser consumes). Pane A runs
/// `yes`; keys go to pane B (`cat`, so the tty echoes them) one at a time, and the latency is
/// key sent → its echo drained from the net queue.
fn flow_echo_run(window: Option<u32>, secs: f64) -> FlowRun {
    use crate::term::PaneTerm;
    let srv = RealServer::start(false);
    let (net, _) = start();
    net.set_flow_request(window);
    net.connect(
        "s".into(),
        Endpoint::Local {
            home: srv.home(),
            spawn: false,
        },
    );
    wait_connected(&net, "s");
    let call = |m: &str, p: serde_json::Value| -> serde_json::Value {
        let id = net.call("s", m, p);
        let evs = wait_for(&net, m, |e| is_response(e, id));
        response(&evs, id)
            .clone()
            .unwrap_or_else(|e| panic!("{m}: {e:?}"))
    };
    let num =
        |v: &serde_json::Value| -> u32 { v["pane"]["id"].as_str().unwrap()[1..].parse().unwrap() };
    let na = num(&call("session.create", json!({ "command": ["sh"] })));
    let nb = num(&call(
        "pane.split",
        json!({ "target": format!("p{na}"), "direction": "right", "command": ["sh"] }),
    ));
    call("conn.binary", json!({}));
    let granted = net.flow_window("s");
    assert_eq!(
        granted > 0,
        window.is_some(),
        "flow control granted {granted}"
    );
    call("pane.attach", json!({ "target": format!("p{na}") }));
    call("pane.attach", json!({ "target": format!("p{nb}") }));
    let mut term = lb_term::Terminal::new(120, 40, 10_000);
    term.set_replies(false);
    let mut a = PaneTerm::new(term);
    a.start_parser("flow-a", Arc::new(|| {}));
    let ack_b = net.acker("s", nb).unwrap();
    if let Some(ack) = net.acker("s", na) {
        a.set_ack(Box::new(move |n, idle| ack.consumed(n, idle)));
    }
    net.input("s", nb, b"exec cat > /dev/null\n");
    std::thread::sleep(Duration::from_millis(300));
    net.input("s", na, b"yes 0123456789abcdefghijklmnopqrstuvwxyz\n");
    std::thread::sleep(Duration::from_millis(300));

    let mut evs = Vec::new();
    let mut tevs = Vec::new();
    let mut lat_ms = Vec::new();
    let mut lost = 0usize;
    let mut flood = 0usize;
    let mut snapshots = 0usize;
    let mut ks_seen = 0usize;
    let mut ks_sent = 0usize;
    let mut key_at: Option<Instant> = None;
    let mut next_key = Instant::now();
    let t0 = Instant::now();
    let end = t0 + Duration::from_secs_f64(secs);
    while Instant::now() < end {
        let now = Instant::now();
        if key_at.is_none() && now >= next_key {
            // Every 40 keys a newline, so cat's line never grows long.
            let k: &[u8] = if ks_sent % 40 == 39 { b"k\n" } else { b"k" };
            net.input("s", nb, k);
            ks_sent += 1;
            key_at = Some(now);
        }
        if window.is_some() || a.held_bytes() <= crate::app::parse::HELD_LIMIT {
            net.drain(&mut evs);
        }
        for e in evs.drain(..) {
            match e {
                NetEvent::Output { pane, data, .. } if pane == na => {
                    flood += data.len();
                    a.push(data, &mut tevs);
                }
                NetEvent::Snapshot { pane, data, .. } if pane == na => {
                    flood += data.len();
                    snapshots += 1;
                    a.push_reset(data, &mut tevs);
                }
                NetEvent::Output { pane, data, .. } | NetEvent::Snapshot { pane, data, .. }
                    if pane == nb =>
                {
                    ack_b.consumed(data.len(), true);
                    ks_seen += data.iter().filter(|&&c| c == b'k').count();
                }
                _ => {}
            }
        }
        tevs.clear();
        a.flush_held(&mut tevs);
        a.collect(&mut tevs);
        if let Some(t) = key_at {
            if ks_seen >= ks_sent {
                lat_ms.push(t.elapsed().as_secs_f64() * 1e3);
                key_at = None;
                next_key = Instant::now() + Duration::from_millis(30);
            } else if t.elapsed() > Duration::from_secs(2) {
                lost += 1;
                ks_seen = ks_sent; // give up on it
                key_at = None;
                next_key = Instant::now();
            }
        }
        std::thread::sleep(Duration::from_micros(300));
    }
    let secs = t0.elapsed().as_secs_f64();
    net.input("s", na, b"\x03");
    lat_ms.sort_by(f64::total_cmp);
    FlowRun {
        lat_ms,
        lost,
        flood_mib: flood as f64 / 1048576.0,
        secs,
        granted,
        snapshots,
    }
}

/// With flow control a flooding pane's output never sits in front of another pane's echo.
#[test]
fn real_flow_echo_with_flooding_neighbour() {
    let r = flow_echo_run(Some(super::FLOW_WINDOW), 2.0);
    r.print("real_flow_echo_with_flooding_neighbour");
    assert_eq!(r.granted, super::FLOW_WINDOW);
    assert!(r.lat_ms.len() >= 10, "echoes {}", r.lat_ms.len());
    assert!(r.flood_mib > 1.0, "the flood moved: {} MiB", r.flood_mib);
    // Loose (debug build, loaded machine): the median echo is not stuck behind the flood.
    let p50 = r.pct(50);
    assert!(p50 < 100.0, "echo p50 {p50:.1} ms");
}

/// Old servers (the mock answers `conn.flow` without a window) stay in the legacy mode: no acks.
#[test]
fn flow_not_granted_by_old_server() {
    let (net, _) = start();
    let (dir, _sock, mock) = unix_setup();
    connect_local(&net, dir.path());
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Got::Req { method } = mock.got.recv_timeout(Duration::from_secs(5)).unwrap()
            && method == "conn.flow"
        {
            break;
        }
        assert!(Instant::now() < deadline);
    }
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(net.flow_window("s"), 0);
    let ack = net.acker("s", 3).unwrap();
    ack.consumed(10 << 20, true);
    let id = net.call("s", "server.info", json!({}));
    wait_for(&net, "server.info", |e| is_response(e, id));
    while let Ok(g) = mock.got.try_recv() {
        assert!(
            !matches!(
                g,
                Got::Bin {
                    kind: lb_proto::frame::KIND_ACK,
                    ..
                }
            ),
            "acked a legacy server"
        );
    }
}

/// Remote connections report their round trip; this machine's server is not even asked.
#[test]
fn a_remote_connection_reports_its_round_trip() {
    let (net, _) = start();
    let mock = Mock::ws("tok");
    let dir = short_dir();
    net.connect(
        "r".into(),
        Endpoint::Remote {
            url: mock.url.clone(),
            token: "tok".into(),
            home: dir.path().to_path_buf(),
            fingerprint: None,
        },
    );
    let ev = wait_for(&net, "Link", |e| matches!(e, NetEvent::Link { .. }));
    match ev.last() {
        Some(NetEvent::Link {
            server,
            rtt_ms: Some(ms),
            stalled: false,
        }) if server == "r" => assert!((0.0..5000.0).contains(ms), "{ms}"),
        other => panic!("{other:?}"),
    }
    let (dir, _sock, mock) = unix_setup();
    connect_local(&net, dir.path());
    std::thread::sleep(Duration::from_millis(200));
    let mut all = Vec::new();
    net.drain(&mut all);
    assert!(
        !all.iter()
            .any(|e| matches!(e, NetEvent::Link { server, .. } if server == "s"))
    );
    while let Ok(g) = mock.got.try_recv() {
        assert!(!matches!(g, Got::Req { method } if method == "server.info"));
    }
}

/// The measurement itself, against a peer whose answers the test holds back.
#[test]
fn round_trips_are_paced_and_a_missing_answer_is_told() {
    use super::ping::{Pace, run};
    let (net, _) = start();
    let shared = net.shared.clone();
    lock(&shared.registry).gens.insert("r".into(), 1);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let typed = Arc::new(Notify::new());
    assert!(shared.register("r", 1, tx, Default::default(), typed));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let pace = Pace {
            active: Duration::from_millis(150),
            idle: Duration::from_secs(3600),
            late: Duration::from_millis(300),
        };
        let typed = lock(&shared.registry).live["r"].typed.clone();
        let ping = tokio::spawn(run(shared.clone(), "r".into(), typed, pace));
        // The next request's id, within `ms`.
        async fn asked(rx: &mut mpsc::UnboundedReceiver<Outgoing>, ms: u64) -> Option<u64> {
            match tokio::time::timeout(Duration::from_millis(ms), rx.recv()).await {
                Ok(Some(Outgoing::Json(t))) => {
                    Some(serde_json::from_str::<lb_proto::Request>(&t).unwrap().id)
                }
                Ok(_) => panic!("not a request"),
                Err(_) => None,
            }
        }
        let answer = |id: u64| {
            let mut ok = Some(Ok(json!({})));
            assert!(shared.take_internal("r", 1, id, &mut ok));
        };
        let link = || {
            let mut v = Vec::new();
            net.drain(&mut v);
            v.into_iter()
                .filter_map(|e| match e {
                    NetEvent::Link {
                        rtt_ms, stalled, ..
                    } => Some((rtt_ms, stalled)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let id = asked(&mut rx, 5000).await.unwrap();
        tokio::time::sleep(Duration::from_millis(60)).await;
        answer(id);
        // Nobody types: not asked again.
        assert_eq!(asked(&mut rx, 500).await, None);
        let l = link();
        assert!(matches!(l[..], [(Some(ms), false)] if ms >= 60.0), "{l:?}");
        // A key goes out: asked again, and this time the answer does not come.
        net.input("r", 1, b"x");
        assert!(matches!(rx.recv().await, Some(Outgoing::Binary(_))));
        let id = asked(&mut rx, 5000).await.unwrap();
        tokio::time::sleep(Duration::from_millis(500)).await;
        let l2 = link();
        assert_eq!(l2, [(l[0].0, true)], "the last known time stays");
        answer(id);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(matches!(link()[..], [(Some(_), false)]));
        // The connection ends, and so does this.
        shared.unregister("r", 1);
        tokio::time::timeout(Duration::from_secs(5), async {
            net.input("r", 1, b"x");
            ping.abort();
            let _ = ping.await;
        })
        .await
        .unwrap();
    });
}

/// Echo latency with a flooding neighbour pane, flow control on vs off (real ladybirdd, release):
/// `LADYBIRD_NO_OSASCRIPT=1 nice -n 15 cargo test --release -p lb_gui real_flow_bench -- --ignored --nocapture --test-threads=1`
/// Knobs: `LB_LAT_SECS` (default 8), `LB_FLOW_WINDOW`.
#[test]
#[ignore]
fn real_flow_bench() {
    let secs: f64 = std::env::var("LB_LAT_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(8.0);
    let window = std::env::var("LB_FLOW_WINDOW")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(super::FLOW_WINDOW);
    flow_echo_run(None, secs).print("real_flow_bench.legacy");
    flow_echo_run(Some(window), secs).print("real_flow_bench.flow");
}
