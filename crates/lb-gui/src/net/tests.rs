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
