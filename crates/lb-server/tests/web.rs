//! `/app` (the embedded web client, docs/web.md): assets, CSP and the same-origin WebSocket.
#![cfg(feature = "web")]

mod common;

use common::{Home, Server};
use serde_json::json;
use std::io::Write;
use std::time::Duration;

const WS: &str = "Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n";

/// One request; the whole response (head, body).
fn get(port: u16, path: &str, headers: &str) -> (String, Vec<u8>) {
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    write!(s, "GET {path} HTTP/1.1\r\n{headers}\r\n").unwrap();
    let mut buf = Vec::new();
    let mut chunk = [0u8; 65536];
    loop {
        match common::read_on(&mut s, &mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
        // A 101 never ends: stop at the end of its head.
        if buf.starts_with(b"HTTP/1.1 101") && buf.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    let end = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map_or(buf.len(), |i| i + 4);
    (
        String::from_utf8_lossy(&buf[..end]).into_owned(),
        buf[end..].to_vec(),
    )
}

fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim().eq_ignore_ascii_case(name).then(|| v.trim())
    })
}

fn gunzip(b: &[u8]) -> Vec<u8> {
    assert_eq!(&b[..3], &[0x1f, 0x8b, 8], "gzip magic");
    assert_eq!(b[3], 0, "no optional gzip fields (gzip -n)");
    miniz_oxide::inflate::decompress_to_vec(&b[10..b.len() - 8]).unwrap()
}

#[test]
fn serves_assets_with_a_strict_csp() {
    let home = Home::new("web");
    let srv = Server::start(&home);
    let port = srv.info()["port"].as_u64().unwrap() as u16;
    let host = format!("Host: 127.0.0.1:{port}\r\n");

    // The page's URLs are relative, so it needs its slash. The token is in the fragment, which the
    // browser keeps to itself and carries over.
    let (head, _) = get(port, "/app", &host);
    assert!(head.starts_with("HTTP/1.1 307"), "{head}");
    assert_eq!(header(&head, "location"), Some("/app/"));
    for path in ["/app/", "/app/index.html"] {
        let (head, body) = get(port, path, &format!("{host}Accept-Encoding: gzip, br\r\n"));
        assert!(head.starts_with("HTTP/1.1 200"), "{path}: {head}");
        assert_eq!(
            header(&head, "content-type"),
            Some("text/html; charset=utf-8")
        );
        assert_eq!(header(&head, "content-encoding"), Some("gzip"));
        let csp = header(&head, "content-security-policy").expect("CSP");
        for part in [
            "default-src 'none'",
            "script-src 'self' 'wasm-unsafe-eval'",
            "style-src 'self'",
            &format!("connect-src 'self' ws://127.0.0.1:{port}"),
            "frame-ancestors 'none'",
            "base-uri 'none'",
            "form-action 'none'",
            "worker-src 'self'",
        ] {
            assert!(csp.contains(part), "CSP lacks {part}: {csp}");
        }
        assert!(!csp.contains("unsafe-inline") && !csp.contains("https:") && !csp.contains('*'));
        assert_eq!(header(&head, "x-content-type-options"), Some("nosniff"));
        assert_eq!(header(&head, "x-frame-options"), Some("DENY"));
        assert_eq!(header(&head, "referrer-policy"), Some("no-referrer"));
        let html = String::from_utf8(gunzip(&body)).unwrap();
        assert!(html.contains("<title>Ladybird</title>"));
        // Nothing third-party, nothing inline.
        assert!(
            !html.contains("http://") && !html.contains("https://"),
            "{html}"
        );
        assert!(!html.contains("<script>") && !html.contains("style="));
    }

    // The PWA icons are real PNGs; the service worker caches the shell only, never /ws.
    for path in ["/app/icon-192.png", "/app/icon-512.png"] {
        let (head, body) = get(port, path, &host);
        assert_eq!(header(&head, "content-type"), Some("image/png"), "{path}");
        assert_eq!(&body[..8], b"\x89PNG\r\n\x1a\n", "{path}");
    }
    let (_, sw) = get(port, "/app/sw.js", &host);
    let sw = String::from_utf8(sw).unwrap();
    assert!(
        sw.contains("const SHELL = [") && !sw.contains("/ws"),
        "{sw}"
    );

    // No gzip: the server inflates. The wasm is real wasm, served as application/wasm.
    let (head, body) = get(port, "/app/lb_web_bg.wasm", &host);
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert_eq!(header(&head, "content-type"), Some("application/wasm"));
    assert!(header(&head, "content-encoding").is_none());
    assert_eq!(&body[..4], b"\0asm");
    assert_eq!(
        header(&head, "content-length").and_then(|v| v.parse::<usize>().ok()),
        Some(body.len())
    );
    for (path, ctype) in [
        ("/app/app.js", "text/javascript; charset=utf-8"),
        ("/app/lb_web.js", "text/javascript; charset=utf-8"),
        ("/app/app.css", "text/css; charset=utf-8"),
        ("/app/sw.js", "text/javascript; charset=utf-8"),
    ] {
        let (head, body) = get(port, path, &host);
        assert!(head.starts_with("HTTP/1.1 200"), "{path}: {head}");
        assert_eq!(header(&head, "content-type"), Some(ctype), "{path}");
        assert!(header(&head, "content-security-policy").is_some());
        let text = String::from_utf8(body).unwrap();
        assert!(!text.contains("http://") || path == "/app/lb_web.js" || path == "/app/app.js");
        assert!(
            !text.contains("https://"),
            "{path} references another origin"
        );
    }

    // Unknown names and traversal: 404, still with the CSP.
    for path in [
        "/app/nope.js",
        "/app/../server.json",
        "/app/%2e%2e/server.json",
        "/appx",
    ] {
        let (head, _) = get(port, path, &host);
        assert!(head.starts_with("HTTP/1.1 404"), "{path}: {head}");
    }

    // DNS rebinding: a page on evil.example rebound to 127.0.0.1 can't even load /app.
    let (head, _) = get(port, "/app", "Host: evil.example\r\n");
    assert!(head.starts_with("HTTP/1.1 403"), "{head}");
}

#[test]
fn websocket_takes_the_same_origin_and_a_subprotocol_token() {
    let home = Home::new("webws");
    let srv = Server::start(&home);
    let info = srv.info();
    let port = info["port"].as_u64().unwrap() as u16;
    let token = info["token"].as_str().unwrap().to_string();
    let host = format!("Host: 127.0.0.1:{port}\r\n");
    let proto = |t: &str| format!("Sec-WebSocket-Protocol: ladybird, lb.token.{t}\r\n");
    let same = format!("Origin: http://127.0.0.1:{port}\r\n");

    // The web client: same origin, token in the subprotocol, never in the URL.
    let (head, _) = get(port, "/ws", &format!("{host}{same}{}{WS}", proto(&token)));
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    assert_eq!(header(&head, "sec-websocket-protocol"), Some("ladybird"));
    assert!(!head.contains(&token), "the token is not echoed");

    // A share token works the same way.
    let mut c = srv.client();
    c.call("session.create", json!({ "name": "w" }));
    let share = c.call(
        "share.create",
        json!({ "read_only": true, "label": "phone" }),
    );
    let st = share["token"].as_str().unwrap().to_string();
    let (head, _) = get(port, "/ws", &format!("{host}{same}{}{WS}", proto(&st)));
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");

    // Wrong token from the right origin: 401.
    let (head, _) = get(
        port,
        "/ws",
        &format!("{host}{same}{}{WS}", proto("lbs_bad")),
    );
    assert!(head.starts_with("HTTP/1.1 401"), "{head}");

    // Cross-site pages, a scheme or port mismatch, and `null` are refused before the token.
    for origin in [
        "https://evil.example".to_string(),
        format!("https://127.0.0.1:{port}"),
        format!("http://127.0.0.1:{}", port.wrapping_add(1)),
        format!("http://localhost:{port}"),
        "null".to_string(),
    ] {
        let (head, _) = get(
            port,
            "/ws",
            &format!("{host}Origin: {origin}\r\n{}{WS}", proto(&token)),
        );
        assert!(head.starts_with("HTTP/1.1 403"), "{origin}: {head}");
    }

    // localhost works when the page was loaded from localhost.
    let (head, _) = get(
        port,
        "/ws",
        &format!(
            "Host: localhost:{port}\r\nOrigin: http://localhost:{port}\r\n{}{WS}",
            proto(&token)
        ),
    );
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");

    // Native clients are unchanged: no Origin, token as before, no subprotocol in the answer.
    let (head, _) = get(port, &format!("/ws?token={token}"), &format!("{host}{WS}"));
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    assert!(header(&head, "sec-websocket-protocol").is_none());
}

/// `conn.binary {"deflate": true}`: the same snapshot, compressed.
#[test]
fn attach_snapshots_compress() {
    let home = Home::new("webz");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let cmd = ["sh", "-c", "seq 1 5000; echo end-of-output; sleep 600"];
    let r = c.call("run", json!({ "command": cmd, "label": "z" }));
    let pane = r["pane"]["id"].as_str().unwrap().to_string();
    let t = std::time::Instant::now();
    loop {
        let s = c.call("pane.capture", json!({ "target": pane }));
        if s.to_string().contains("end-of-output") {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(10), "{s}");
        std::thread::sleep(Duration::from_millis(50));
    }
    let plain = c.call("pane.attach", json!({ "target": pane }));
    let plain = common::unb64(plain["snapshot_b64"].as_str().unwrap());
    let mut c = srv.client();
    c.call("conn.binary", json!({ "deflate": true }));
    let r = c.call("pane.attach", json!({ "target": pane }));
    assert!(r.get("snapshot_b64").is_none());
    let z = common::unb64(r["snapshot_z_b64"].as_str().unwrap());
    assert!(z.len() * 2 < plain.len(), "{} of {}", z.len(), plain.len());
    assert_eq!(miniz_oxide::inflate::decompress_to_vec(&z).unwrap(), plain);
}
