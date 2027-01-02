//! Security regressions for the TCP listener (docs/SECURITY.md): DNS rebinding (Host check) and
//! cross-site WebSocket hijacking (Origin check), plus the unix socket and data-dir modes.

mod common;

use common::{Home, Server};
use std::io::Write;
use std::time::Duration;

const WS: &str = "Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n";

fn get(port: u16, path: &str, headers: &str) -> String {
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    // Whoever is refused early finds the connection closed while it still writes.
    let _ = write!(s, "GET {path} HTTP/1.1\r\n{headers}\r\n");
    let mut buf = vec![0u8; 4096];
    let n = common::read_on(&mut s, &mut buf).unwrap_or(0);
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

#[test]
fn tcp_refuses_browser_origins_and_rebound_hosts() {
    let home = Home::new("sec");
    let srv = Server::start(&home);
    let info = srv.info();
    let port = info["port"].as_u64().unwrap() as u16;
    let token = info["token"].as_str().unwrap().to_string();
    let ws = format!("/ws?token={token}");

    // Native client: no Origin, loopback Host → upgrade.
    let ok = get(port, &ws, &format!("Host: 127.0.0.1:{port}\r\n{WS}"));
    assert!(ok.starts_with("HTTP/1.1 101"), "{ok}");
    let ok = get(port, &ws, &format!("Host: localhost:{port}\r\n{WS}"));
    assert!(ok.starts_with("HTTP/1.1 101"), "{ok}");

    // A web page, even with a stolen token, is refused by Origin.
    for origin in ["https://evil.example", "null", "http://localhost:3000"] {
        let r = get(
            port,
            &ws,
            &format!("Host: 127.0.0.1:{port}\r\nOrigin: {origin}\r\n{WS}"),
        );
        assert!(r.starts_with("HTTP/1.1 403"), "{origin}: {r}");
    }

    // DNS rebinding: the browser keeps the attacker's name in Host.
    let r = get(port, "/health", "Host: evil.example\r\n");
    assert!(r.starts_with("HTTP/1.1 403"), "{r}");
    let r = get(port, &ws, &format!("Host: evil.example:{port}\r\n{WS}"));
    assert!(r.starts_with("HTTP/1.1 403"), "{r}");

    // Origin is checked before the token, and a bad token is still 401.
    let r = get(port, "/ws?token=bad", &format!("Host: 127.0.0.1\r\n{WS}"));
    assert!(r.starts_with("HTTP/1.1 401"), "{r}");

    // Oversized heads are rejected, not buffered forever.
    let big = format!("Host: 127.0.0.1\r\nX: {}\r\n", "a".repeat(20 * 1024));
    let r = get(port, "/health", &big);
    assert!(r.is_empty() || r.starts_with("HTTP/1.1 400"), "{r}");

    // Data dir is private; server.json and the socket are owner-only.
    use std::os::unix::fs::PermissionsExt;
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&home.dir), 0o700);
    assert_eq!(mode(&home.dir.join("server.json")), 0o600);
    assert_eq!(mode(&home.dir.join("ladybird.sock")) & 0o077, 0);
}

#[test]
fn printed_resume_commands_cannot_hijack_restore() {
    use serde_json::json;
    let home = Home::new("secres");
    let srv = Server::start(&home);
    let mut c = srv.client();
    c.call("session.create", json!({ "name": "s" }));
    // Output that names another program (what `cat evil.txt` would print).
    let evil = c.call(
        "run",
        json!({ "command": ["sh", "-c", "printf '\\033]7711;resume=touch PWNED\\007'; echo evil-done; sleep 30"], "label": "evil" }),
    );
    let evil_id = evil["pane"]["id"].as_str().unwrap().to_string();
    // A script that names itself, like an agent does.
    let script = home.dir.join("user/agent.sh");
    std::fs::write(
        &script,
        "#!/bin/sh\nprintf '\\033]7711;resume=sh %s resumed\\007' \"$0\"\necho agent-ok\nsleep 30\n",
    )
    .unwrap();
    let good = c.call(
        "run",
        json!({ "command": ["sh", script.to_str().unwrap()], "label": "good" }),
    );
    let good_id = good["pane"]["id"].as_str().unwrap().to_string();
    c.wait_text("evil", "evil-done", 10);
    c.wait_text("good", "agent-ok", 10);
    std::thread::sleep(Duration::from_millis(300));
    let st = c.call("state.get", json!({}));
    assert!(
        st["panes"][&evil_id]["resume"].is_null(),
        "{}",
        st["panes"][&evil_id]
    );
    assert_eq!(
        st["panes"][&good_id]["resume"],
        json!(["sh", script.to_str().unwrap(), "resumed"])
    );
}
