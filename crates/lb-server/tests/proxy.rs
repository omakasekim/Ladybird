//! The web client behind a reverse proxy (`tailscale serve`): docs/web.md "Behind a reverse
//! proxy", src/hosts.rs. The proxy here is a small real one: it takes a connection, reads the
//! request head, adds the headers such proxies add, and passes everything on to the loopback
//! listener. TLS would end in it; the server never sees that part.
#![cfg(feature = "web")]

mod common;

use common::{Home, Server};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const NAME: &str = "mac.tail1234.ts.net";
const WS: &str = "Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n";

fn read_head(s: &mut TcpStream) -> Option<(Vec<u8>, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut b = [0u8; 4096];
    loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let rest = buf.split_off(i + 4);
            return Some((buf, rest));
        }
        match common::read_on(s, &mut b) {
            Ok(0) | Err(_) => return None,
            Ok(n) => buf.extend_from_slice(&b[..n]),
        }
    }
}

fn pipe(mut from: TcpStream, mut to: TcpStream) {
    let _ = std::io::copy(&mut from, &mut to);
    let _ = to.shutdown(std::net::Shutdown::Both);
    let _ = from.shutdown(std::net::Shutdown::Both);
}

/// A reverse proxy on a loopback port.
struct Proxy {
    port: u16,
    stop: Arc<AtomicBool>,
}

impl Proxy {
    /// `rewrite`: send the backend's own address as `Host`, as nginx's `proxy_pass` does unless
    /// told otherwise. Without it `Host` goes through unchanged, as with `tailscale serve`.
    fn start(backend: u16, rewrite: bool) -> Proxy {
        Proxy::under(backend, rewrite, "")
    }

    /// `strip`: a path it takes off, as `tailscale serve --set-path` does.
    fn under(backend: u16, rewrite: bool, strip: &'static str) -> Proxy {
        let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = l.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        std::thread::spawn(move || {
            for c in l.incoming() {
                if stopped.load(Ordering::SeqCst) {
                    return;
                }
                let Ok(mut c) = c else { return };
                std::thread::spawn(move || {
                    let Some((head, rest)) = read_head(&mut c) else {
                        return;
                    };
                    let head = String::from_utf8(head).unwrap();
                    let mut out = String::new();
                    let head = match head.strip_prefix(&format!("GET {strip}")) {
                        Some(rest) if rest.starts_with('/') => format!("GET {rest}"),
                        Some(rest) if !strip.is_empty() => format!("GET /{rest}"),
                        _ => head,
                    };
                    for (i, l) in head.trim_end().split("\r\n").enumerate() {
                        let is_host = i > 0 && l.to_ascii_lowercase().starts_with("host:");
                        if is_host && rewrite {
                            out.push_str(&format!("Host: 127.0.0.1:{backend}\r\n"));
                        } else {
                            out.push_str(l);
                            out.push_str("\r\n");
                        }
                    }
                    // What the client claimed stays in front: a proxy that appends is the worst
                    // case for a server that believes the first one.
                    out.push_str(
                        "X-Forwarded-For: 100.64.0.9\r\nX-Forwarded-Proto: https\r\n\
                         X-Forwarded-Host: mac.tail1234.ts.net\r\n\
                         Tailscale-User-Login: owner@example.com\r\n\r\n",
                    );
                    let mut s = TcpStream::connect(("127.0.0.1", backend)).unwrap();
                    s.write_all(out.as_bytes()).unwrap();
                    s.write_all(&rest).unwrap();
                    let (c2, s2) = (c.try_clone().unwrap(), s.try_clone().unwrap());
                    std::thread::spawn(move || pipe(c2, s2));
                    pipe(s, c);
                });
            }
        });
        Proxy { port, stop }
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
    }
}

/// Send one request; the socket and everything up to the end (or the head of a 101).
fn ask(port: u16, path: &str, headers: &str) -> (TcpStream, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    write!(s, "GET {path} HTTP/1.1\r\n{headers}\r\n").unwrap();
    let Some((head, rest)) = read_head(&mut s) else {
        return (s, String::new());
    };
    let mut text = String::from_utf8_lossy(&head).into_owned();
    if !text.starts_with("HTTP/1.1 101") {
        let mut body = rest;
        let _ = s.read_to_end(&mut body);
        text.push_str(&String::from_utf8_lossy(&body));
    }
    (s, text)
}

fn status(port: u16, path: &str, headers: &str) -> u16 {
    let (_s, r) = ask(port, path, headers);
    r.split(' ')
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0)
}

fn proto(t: &str) -> String {
    format!("Sec-WebSocket-Protocol: ladybird, lb.token.{t}\r\n{WS}")
}

struct Setup {
    srv: Server,
    port: u16,
    token: String,
    share: String,
    _home: Home,
}

fn setup(name: &str) -> Setup {
    let home = Home::new(name);
    let srv = Server::start(&home);
    let info = srv.info();
    let mut c = srv.client();
    c.call("session.create", json!({ "name": "w" }));
    let share = c.call("share.create", json!({ "read_only": true }));
    assert_eq!(share["web_hosts"], json!([]));
    Setup {
        port: info["port"].as_u64().unwrap() as u16,
        token: info["token"].as_str().unwrap().into(),
        share: share["token"].as_str().unwrap().into(),
        srv,
        _home: home,
    }
}

#[test]
fn a_proxied_name_is_closed_until_the_owner_adds_it() {
    let s = setup("pxclosed");
    let px = Proxy::start(s.port, false);
    let host = format!("Host: {NAME}\r\n");
    let origin = format!("Origin: https://{NAME}\r\n");
    let ws = format!("{host}{origin}{}", proto(&s.token));

    // Default: closed on every path, with the right token too.
    for path in ["/app", "/app/app.js", "/health", "/ws"] {
        assert_eq!(status(px.port, path, &host), 403, "{path}");
    }
    assert_eq!(status(px.port, "/ws", &ws), 403);

    let mut c = s.srv.client();
    let r = c.call(
        "share.host_add",
        json!({ "host": format!("https://{NAME}/") }),
    );
    assert_eq!(r["host"], NAME);
    let (_, page) = ask(px.port, "/app/", &host);
    assert!(page.starts_with("HTTP/1.1 200"), "{page}");
    // The page may talk to the name it was asked for, over TLS, and to nothing else.
    assert!(
        page.contains(&format!("connect-src 'self' wss://{NAME};")),
        "{page}"
    );
    assert!(!page.contains(" ws://"), "{page}");
    let (_open, r) = ask(px.port, "/ws", &ws);
    assert!(r.starts_with("HTTP/1.1 101"), "{r}");
    assert!(!r.contains(&s.token), "the token is not echoed");
    let guest = format!("{host}{origin}{}", proto(&s.share));
    assert_eq!(status(px.port, "/ws", &guest), 101);
    assert_eq!(
        status(
            px.port,
            "/ws",
            &format!("{host}{origin}{}", proto("lbs_no"))
        ),
        401
    );

    // The listener's own names are what they were.
    let own = format!("Host: 127.0.0.1:{}\r\n", s.port);
    assert_eq!(status(s.port, "/app/", &own), 200);
    let own_ws = format!(
        "{own}Origin: http://127.0.0.1:{}\r\n{}",
        s.port,
        proto(&s.token)
    );
    assert_eq!(status(s.port, "/ws", &own_ws), 101);

    // A share link made now is told the name.
    let share = c.call("share.create", json!({ "read_only": true }));
    assert_eq!(share["web_hosts"], json!([NAME]));
}

#[test]
fn other_names_and_origins_stay_out() {
    let s = setup("pxother");
    let px = Proxy::start(s.port, false);
    let mut c = s.srv.client();
    c.call("share.host_add", json!({ "host": NAME }));
    c.call(
        "share.host_add",
        json!({ "host": "mac.tail1234.ts.net:8443" }),
    );

    // DNS rebinding: any other name, with or without the proxy in between.
    for h in [
        "evil.example".to_string(),
        format!("{NAME}.evil.example"),
        format!("evil.{NAME}"),
        format!("{NAME}."),
        format!("{NAME}:7711"),
        format!("{NAME}:80"),
        format!("{NAME}:{}", s.port),
        format!("{NAME}, evil.example"),
        "tail1234.ts.net".to_string(),
    ] {
        for port in [s.port, px.port] {
            for path in ["/app", "/health"] {
                let st = status(port, path, &format!("Host: {h}\r\n"));
                assert_eq!(st, 403, "{h} {path}");
            }
            let good = format!("Host: {h}\r\nOrigin: https://{h}\r\n{}", proto(&s.token));
            assert_eq!(status(port, "/ws", &good), 403, "{h}");
        }
    }
    // Cross-site pages, and the right name with a wrong scheme or port. The proxied name is
    // https only: a page somebody serves as http://NAME is not ours.
    for o in [
        "https://evil.example".to_string(),
        "null".to_string(),
        format!("http://{NAME}"),
        format!("http://{NAME}:443"),
        format!("https://{NAME}:8443"),
        format!("https://{NAME}.evil.example"),
        format!("http://127.0.0.1:{}", s.port),
        format!("https://127.0.0.1:{}", s.port),
        "http://localhost".to_string(),
        String::new(),
    ] {
        let h = format!("Host: {NAME}\r\nOrigin: {o}\r\n{}", proto(&s.token));
        assert_eq!(status(px.port, "/ws", &h), 403, "{o}");
    }
    // The page of the proxy may not reach the listener by its loopback name either.
    let h = format!(
        "Host: 127.0.0.1:{}\r\nOrigin: https://{NAME}\r\n{}",
        s.port,
        proto(&s.token)
    );
    assert_eq!(status(s.port, "/ws", &h), 403);
    // Another port is another origin, and has its own entry.
    let h = format!(
        "Host: {NAME}:8443\r\nOrigin: https://{NAME}:8443\r\n{}",
        proto(&s.token)
    );
    assert_eq!(status(px.port, "/ws", &h), 101);
}

#[test]
fn forwarding_headers_are_never_believed() {
    let s = setup("pxforward");
    let px = Proxy::start(s.port, false);
    let hidden = Proxy::start(s.port, true);
    let mut c = s.srv.client();
    c.call("share.host_add", json!({ "host": NAME }));
    let claims = format!(
        "X-Forwarded-Host: {NAME}\r\nX-Forwarded-Proto: https\r\nX-Forwarded-For: 127.0.0.1\r\n\
         Forwarded: for=127.0.0.1;host={NAME};proto=https\r\nX-Real-IP: 127.0.0.1\r\n"
    );
    // They do not open a name that is not on the list.
    let evil = format!("Host: evil.example\r\n{claims}");
    for port in [s.port, px.port] {
        assert_eq!(status(port, "/app", &evil), 403);
        let ws = format!("{evil}Origin: https://{NAME}\r\n{}", proto(&s.token));
        assert_eq!(status(port, "/ws", &ws), 403);
    }
    // They do not turn a plain origin into an https one, or the other way around.
    let http = format!(
        "Host: {NAME}\r\nX-Forwarded-Proto: http\r\nOrigin: http://{NAME}\r\n{}",
        proto(&s.token)
    );
    assert_eq!(status(px.port, "/ws", &http), 403);
    // Who the proxy says it is does not stand in for a token.
    let login = format!(
        "Host: {NAME}\r\nOrigin: https://{NAME}\r\nTailscale-User-Login: owner@example.com\r\n\
         Cookie: token={}\r\nSec-WebSocket-Protocol: ladybird\r\n{WS}",
        s.token
    );
    assert_eq!(status(px.port, "/ws", &login), 401);

    // A proxy that puts the listener's own address in Host hides which name was asked for:
    // refused, whoever is behind it, with the token too.
    let h = format!("Host: {NAME}\r\n");
    for path in ["/app", "/health"] {
        assert_eq!(status(hidden.port, path, &h), 403, "{path}");
    }
    let native = format!("{h}Authorization: Bearer {}\r\n{WS}", s.token);
    assert_eq!(status(hidden.port, "/ws", &native), 403);
    // And so is a client of a good proxy that names loopback itself.
    for h in ["127.0.0.1", "localhost", "[::1]"] {
        assert_eq!(
            status(px.port, "/app", &format!("Host: {h}\r\n")),
            403,
            "{h}"
        );
    }
}

#[test]
fn tokens_through_a_proxy_stay_out_of_urls_and_cookies() {
    let s = setup("pxtoken");
    let px = Proxy::start(s.port, false);
    let mut c = s.srv.client();
    c.call("share.host_add", json!({ "host": NAME }));
    let host = format!("Host: {NAME}\r\n");
    let (_, r) = ask(
        px.port,
        &format!("/ws?token={}", s.token),
        &format!("{host}{WS}"),
    );
    assert!(
        r.starts_with("HTTP/1.1 400") && r.contains("token_in_url"),
        "{r}"
    );
    // `lb --server wss://NAME:443` sends it as a header and no Origin.
    let bearer = format!("{host}Authorization: Bearer {}\r\n{WS}", s.token);
    assert_eq!(status(px.port, "/ws", &bearer), 101);
    // Straight to the listener both ways work as before.
    let own = format!("Host: 127.0.0.1:{}\r\n{WS}", s.port);
    assert_eq!(status(s.port, &format!("/ws?token={}", s.token), &own), 101);

    // No cookies, ever: nothing a browser would add by itself says who it is.
    for path in ["/app", "/app/app.js", "/health", "/ws", "/nope"] {
        let (_, r) = ask(px.port, path, &format!("{host}Cookie: a=b\r\n"));
        assert!(
            !r.to_ascii_lowercase().contains("\r\nset-cookie:"),
            "{path}"
        );
        assert!(
            !r.to_ascii_lowercase().contains("access-control-allow"),
            "{path}"
        );
    }
}

#[test]
fn ambiguous_requests_are_refused() {
    let s = setup("pxtwice");
    let px = Proxy::start(s.port, false);
    s.srv
        .client()
        .call("share.host_add", json!({ "host": NAME }));
    let ok = format!(
        "Host: {NAME}\r\nOrigin: https://{NAME}\r\n{}",
        proto(&s.token)
    );
    assert_eq!(status(px.port, "/ws", &ok), 101);
    for extra in [
        "Host: evil.example\r\n",
        "host: evil.example\r\n",
        "Origin: https://evil.example\r\n",
        "Sec-WebSocket-Protocol: chat\r\n",
        // Read as `Host` by some, as part of the line before or as nothing by others.
        "X-A: b\r\n Host: evil.example\r\n",
        "Host : evil.example\r\n",
    ] {
        for port in [s.port, px.port] {
            assert_eq!(
                status(port, "/ws", &format!("{extra}{ok}")),
                400,
                "{extra:?}"
            );
            assert_eq!(
                status(port, "/ws", &format!("{ok}{extra}")),
                400,
                "{extra:?}"
            );
        }
    }
}

fn hosts(c: &mut common::Client) -> Value {
    c.call("share.hosts", json!({}))["hosts"].clone()
}

/// A client's WebSocket text frame.
fn masked(data: &[u8]) -> Vec<u8> {
    assert!(data.len() < 126);
    let mut f = vec![0x81, 0x80 | data.len() as u8, 0, 0, 0, 0];
    f.extend_from_slice(data);
    f
}

/// Does the other side end the connection? With a reset too, which is what a proxy's end becomes
/// when something written to it was not read; macOS then refuses options on the socket (EINVAL).
fn ends(mut s: TcpStream) -> bool {
    if let Err(e) = s.set_read_timeout(Some(Duration::from_secs(5))) {
        assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput, "{e}");
        return true;
    }
    let t = Instant::now();
    let mut b = [0u8; 4096];
    while t.elapsed() < Duration::from_secs(5) {
        match common::read_on(&mut s, &mut b) {
            Ok(0) => return true,
            Ok(_) => {}
            Err(e) => return e.kind() == std::io::ErrorKind::ConnectionReset,
        }
    }
    false
}

#[test]
fn removing_a_name_cuts_its_connections_and_only_the_owner_edits_the_list() {
    let mut s = setup("pxremove");
    let px = Proxy::start(s.port, false);
    let mut c = s.srv.client();
    c.call("share.host_add", json!({ "host": NAME }));
    let good = format!(
        "Host: {NAME}\r\nOrigin: https://{NAME}\r\n{}",
        proto(&s.token)
    );

    // The list survives a restart (with a new owner token); shares do too.
    drop(c);
    s.srv.stop();
    s.srv = Server::start(&s._home);
    let info = s.srv.info();
    let port = info["port"].as_u64().unwrap() as u16;
    let token = info["token"].as_str().unwrap().to_string();
    assert_ne!(token, s.token);
    drop(px);
    let px = Proxy::start(port, false);
    let mut c = s.srv.client();
    assert_eq!(hosts(&mut c), json!([NAME]));
    assert_eq!(status(px.port, "/ws", &good), 401, "the old owner token");

    // A guest can neither read nor change it.
    for role in [true, false] {
        let t = c.call("share.create", json!({ "read_only": role }))["token"].clone();
        let tcp = TcpStream::connect(("127.0.0.1", port)).unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let url = format!("ws://127.0.0.1:{port}/ws?token={}", t.as_str().unwrap());
        let (mut ws, _) = tungstenite::client::client(url, tcp).unwrap();
        for m in ["share.hosts", "share.host_add", "share.host_remove"] {
            let req = json!({ "id": 1, "method": m, "params": { "host": "evil.example" } });
            ws.send(tungstenite::Message::text(req.to_string()))
                .unwrap();
            let r: Value = loop {
                let m = common::message(&mut ws).unwrap();
                if let Ok(t) = m.to_text()
                    && let Ok(v) = serde_json::from_str::<Value>(t)
                    && v["id"] == 1
                {
                    break v;
                }
            };
            assert_eq!(r["error"]["code"], "unauthorized", "{m}: {r}");
        }
    }
    assert_eq!(hosts(&mut c), json!([NAME]));

    let good = format!(
        "Host: {NAME}\r\nOrigin: https://{NAME}\r\n{}",
        proto(&token)
    );
    let (mut via, r) = ask(px.port, "/ws", &good);
    assert!(r.starts_with("HTTP/1.1 101"), "{r}");
    let own = format!("Host: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n{WS}");
    let (mut direct, r) = ask(port, "/ws", &own);
    assert!(r.starts_with("HTTP/1.1 101"), "{r}");
    // Both are registered a moment after their 101.
    std::thread::sleep(Duration::from_millis(300));
    let r = c.call("share.host_remove", json!({ "host": NAME }));
    assert_eq!((&r["closed"], &r["hosts"]), (&json!(1), &json!([])), "{r}");
    // This client never answers the close frame, and tries one more order with its owner token.
    let order = json!({ "id": 9, "method": "session.create", "params": { "name": "late" } });
    let _ = via.write_all(&masked(order.to_string().as_bytes()));
    assert!(ends(via), "the proxied connection is closed");
    let st = c.call("state.get", json!({}));
    assert!(!st.to_string().contains("late"), "{st}");
    direct
        .set_read_timeout(Some(Duration::from_millis(300)))
        .unwrap();
    assert!(
        direct.read(&mut [0u8; 16]).is_err(),
        "the direct connection stays"
    );
    assert_eq!(status(px.port, "/app", &format!("Host: {NAME}\r\n")), 403);
}

/// `https://NAME/lady/`: the client under a path, behind proxies that take the path off and ones
/// that pass it on.
#[test]
fn a_path_in_front_of_the_client() {
    let s = setup("pxpath");
    let mut c = s.srv.client();
    let r = c.call(
        "share.host_add",
        json!({ "host": format!("https://{NAME}/lady/") }),
    );
    assert_eq!(r["host"], format!("{NAME}/lady"));
    let host = format!("Host: {NAME}\r\n");
    let origin = format!("Origin: https://{NAME}\r\n");
    for px in [
        Proxy::start(s.port, false),
        Proxy::under(s.port, false, "/lady"),
    ] {
        let (_, page) = ask(px.port, "/lady/app/", &host);
        assert!(page.starts_with("HTTP/1.1 200"), "{page}");
        // The policy names the origin: a path has no place in it.
        assert!(
            page.contains(&format!("connect-src 'self' wss://{NAME};")),
            "{page}"
        );
        assert_eq!(status(px.port, "/lady/app/app.js", &host), 200);
        assert_eq!(status(px.port, "/lady/health", &host), 200);
        // Without its slash the page's relative URLs would miss; the token stays in the browser.
        for short in ["/lady/app", "/lady/", "/lady"] {
            let (_, r) = ask(px.port, short, &host);
            assert!(
                r.starts_with("HTTP/1.1 307") && r.contains("\r\nLocation: /lady/app/\r\n"),
                "{short}: {r}"
            );
        }
        let ws = |t: &str| format!("{host}{origin}{}", proto(t));
        assert_eq!(status(px.port, "/lady/ws", &ws(&s.token)), 101);
        assert_eq!(status(px.port, "/lady/ws", &ws(&s.share)), 101);
        assert_eq!(status(px.port, "/lady/ws", &ws("lbs_no")), 401);
        let url = format!("/lady/ws?token={}", s.token);
        assert_eq!(
            status(px.port, &url, &format!("{host}{WS}")),
            400,
            "no token in a URL"
        );

        // The path is no key: every other name and origin stays out under it.
        let evil = format!("Host: evil.example\r\n{origin}{}", proto(&s.token));
        assert_eq!(status(px.port, "/lady/ws", &evil), 403);
        assert_eq!(status(px.port, "/lady/app/", "Host: evil.example\r\n"), 403);
        for o in [
            format!("https://{NAME}/lady"),
            format!("http://{NAME}"),
            "https://evil.example".into(),
            "null".into(),
        ] {
            let h = format!("{host}Origin: {o}\r\n{}", proto(&s.token));
            assert_eq!(status(px.port, "/lady/ws", &h), 403, "{o}");
        }
        // What the request says about a path is not evidence.
        let claim = format!("{host}X-Forwarded-Prefix: //evil.example\r\n");
        let (_, r) = ask(px.port, "/lady/app", &claim);
        assert!(!r.contains("evil"), "{r}");
        for odd in [
            "/lady/../app/",
            "/ladybird/app/",
            "/Lady/app/",
            "//lady/app/",
        ] {
            assert_ne!(status(px.port, odd, &host), 200, "{odd}");
        }
    }
    // On the listener itself there is no such path, and no redirect from its root.
    let own = format!("Host: 127.0.0.1:{}\r\n", s.port);
    assert_eq!(status(s.port, "/lady/app/", &own), 404);
    assert_eq!(status(s.port, "/", &own), 404);

    let share = c.call("share.create", json!({ "read_only": true }));
    assert_eq!(share["web_hosts"], json!([format!("{NAME}/lady")]));

    // Another path for the name is another entry: the old one has to go first, and whoever came
    // in by it goes with it.
    let e = c.call_raw("share.host_add", json!({ "host": NAME }));
    assert_eq!(e["error"]["code"], "bad_request", "{e}");
    let px = Proxy::start(s.port, false);
    let (via, r) = ask(
        px.port,
        "/lady/ws",
        &format!("{host}{origin}{}", proto(&s.token)),
    );
    assert!(r.starts_with("HTTP/1.1 101"), "{r}");
    std::thread::sleep(Duration::from_millis(300));
    c.call("share.host_remove", json!({ "host": NAME }));
    c.call("share.host_add", json!({ "host": NAME }));
    assert!(ends(via), "the connection by the old path is closed");
    assert_eq!(status(px.port, "/lady/app/", &host), 404);
    assert_eq!(status(px.port, "/app/", &host), 200);
}
