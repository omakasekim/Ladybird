use super::crypt::browser::Browser;
use super::*;
use lb_common::testdir::TestDir;
use std::sync::atomic::AtomicUsize;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

fn w(pane: u32, since: u64) -> Waiting {
    Waiting {
        pane,
        since,
        ..Waiting::default()
    }
}

fn device(b: &Browser, path: &str) -> Value {
    json!({
        "endpoint": format!("https://fcm.googleapis.com/fcm/send/{path}"), "p256dh": b.p256dh, "auth": b.auth,
        "name": "iPhone",
    })
}

fn server(name: &str) -> (TestDir, Arc<Server>) {
    let home = TestDir::new(name);
    let srv = Server::new(
        home.to_path_buf(),
        "t".into(),
        tokio::runtime::Handle::current(),
    );
    (home, Arc::new(srv))
}

async fn ask(srv: &Arc<Server>, method: &str, p: Value) -> ApiResult<Value> {
    call(srv, None, method, &p).await
}

/// A pane `p1` named `build` in which Claude asks something.
fn add_pane(srv: &Server, num: u32, since: u64) {
    let pane = json!({
        "id": format!("p{num}"), "label": "build", "title": "secret title", "cwd": "/secret/path",
        "command": ["claude"], "pid": null, "cols": 80, "rows": 24,
        "status": { "state": "waiting", "reason": "Run rm -rf /secret?", "since": since, "source": "protocol" },
        "agent": "claude", "exit_code": null, "resume": null, "created_at": 0,
        "attention": { "need": "approval", "since": since },
    });
    let pane = serde_json::from_value(pane).unwrap();
    srv.model.lock().panes.insert(num, pane);
}

#[test]
fn when_an_alert_goes_out() {
    let t0 = Instant::now();
    let s = |n: u64| t0 + Duration::from_secs(n);
    let mut p = Plan::after(TIMES, &[], 0);
    assert_eq!(p.look(s(0), &[], None), (false, None));
    assert_eq!(p.look(s(1), &[w(1, 100)], None), (false, Some(s(9))));
    assert_eq!(p.look(s(3), &[], None), (false, None), "answered at once");
    assert_eq!(
        p.look(s(4), &[w(1, 103)], None),
        (false, Some(s(12))),
        "another question"
    );
    assert_eq!(p.look(s(12), &[w(1, 103)], None), (true, None));
    assert_eq!(
        p.look(s(13), &[w(1, 103)], None),
        (false, None),
        "once for a question"
    );
    // What comes soon after waits for its turn, and goes together.
    let more = [w(1, 103), w(2, 120), w(3, 125)];
    assert_eq!(p.look(s(20), &more[..2], None), (false, Some(s(72))));
    assert_eq!(p.look(s(25), &more, None), (false, Some(s(72))));
    assert_eq!(p.look(s(72), &more, None), (true, None));
    assert_eq!(p.look(s(200), &more, None), (false, None));
    // The same pane asks the next thing.
    assert_eq!(p.look(s(300), &[w(1, 500)], None), (false, Some(s(308))));
    assert_eq!(p.look(s(308), &[w(1, 500)], None), (true, None));
}

#[test]
fn nobody_is_alerted_while_typing() {
    let t0 = Instant::now();
    let s = |n: u64| t0 + Duration::from_secs(n);
    let mut p = Plan::after(TIMES, &[], 0);
    let one = [w(1, 100)];
    assert_eq!(p.look(s(100), &one, Some(s(95))), (false, Some(s(125))));
    assert_eq!(p.look(s(125), &one, Some(s(120))), (false, Some(s(150))));
    assert_eq!(p.look(s(150), &one, Some(s(120))), (true, None));
}

#[test]
fn the_next_server_does_not_repeat_it() {
    let all = [w(1, 100), w(2, 990)];
    let mut p = Plan::after(TIMES, &all, 1000);
    let now = Instant::now();
    assert_eq!(p.look(now, &all[..1], None), (false, None));
    let mut p = Plan::after(TIMES, &all, 1000);
    assert_eq!(
        p.look(now, &all, None),
        (false, Some(now + TIMES.waited)),
        "p2 is new"
    );
}

#[test]
fn what_it_says() {
    let b = Browser::new();
    let d = |details| {
        let v = json!({
            "id": "d1", "name": "", "endpoint": "https://fcm.googleapis.com/x", "p256dh": b.p256dh,
            "auth": b.auth, "details": details, "lang": "ko", "since": 0,
        });
        serde_json::from_value::<Device>(v).unwrap()
    };
    let one = Waiting {
        name: "build".into(),
        agent: Some("Claude"),
        ask: "Run rm -rf /secret?".into(),
        ..w(3, 1)
    };
    let read = |b: Vec<u8>| serde_json::from_slice::<Value>(&b).unwrap();
    assert_eq!(
        read(text(&d(false), std::slice::from_ref(&one))),
        json!({ "v": 1, "lang": "ko", "panes": [{ "id": "p3", "name": "build", "agent": "Claude" }], "more": 0 })
    );
    let v = read(text(&d(true), std::slice::from_ref(&one)));
    assert_eq!(v["panes"][0]["ask"], "Run rm -rf /secret?");
    // The longest there can be still fits.
    let long = Waiting {
        name: short(&"한".repeat(500), MAX_NAME),
        ask: short(&"\u{1F600}\"".repeat(500), MAX_ASK),
        ..one
    };
    let b = text(&d(true), &vec![long; 30]);
    assert!(b.len() <= crypt::MAX_TEXT, "{}", b.len());
    let v = read(b);
    let named = v["panes"].as_array().unwrap().len();
    assert!(named >= 1);
    assert_eq!(v["more"], 30 - named);
}

#[test]
fn one_short_line() {
    assert_eq!(short("  a\n\tb\x1b[1m c ", 20), "a b [1m c");
    assert_eq!(short("한국어로 묻는다", 4), "한국어로…");
    assert_eq!(short("한국어로 묻는다", 5), "한국어로…");
    assert_eq!(short("same", 4), "same");
    assert_eq!(short("\u{7}", 4), "");
}

#[test]
fn what_services_answer() {
    let a = |code, retry_after| judge(Answer { code, retry_after }, "h");
    assert_eq!(a(201, None), Ok(()));
    assert_eq!(a(410, None), Err(Failed::Gone));
    assert_eq!(a(404, None), Err(Failed::Gone));
    assert_eq!(
        a(429, Some(5)),
        Err(Failed::Later(5, "h answered 429".into()))
    );
    assert_eq!(a(503, None), Err(Failed::Now("h answered 503".into())));
    assert_eq!(a(403, None), Err(Failed::For("h answered 403".into())));
    assert_eq!(
        a(301, None),
        Err(Failed::For("h answered 301".into())),
        "nowhere else"
    );
}

#[tokio::test]
async fn off_until_a_device_asks_for_it() {
    let (home, srv) = server("push-off");
    assert_eq!(
        ask(&srv, "push.status", json!({})).await.unwrap(),
        json!({ "devices": [], "this": null })
    );
    assert!(
        !home.join(FILE).exists(),
        "nothing is made before somebody wants it"
    );
    let b = Browser::new();
    let e = ask(&srv, "push.subscribe", device(&b, "a"))
        .await
        .unwrap_err();
    assert!(e.message.contains("another key"), "{}", e.message);
    let key = ask(&srv, "push.key", json!({})).await.unwrap()["key"].clone();
    assert_eq!(key, ask(&srv, "push.key", json!({})).await.unwrap()["key"]);
    assert!(!srv.push.on.load(Ordering::Relaxed));
    let d = ask(&srv, "push.subscribe", device(&b, "a")).await.unwrap();
    assert_eq!(
        (
            &d["device"]["id"],
            &d["device"]["service"],
            &d["device"]["details"]
        ),
        (&json!("d1"), &json!("Google"), &json!(false))
    );
    let here = json!({ "device": "https://fcm.googleapis.com/fcm/send/a" });
    let all = ask(&srv, "push.status", here).await.unwrap();
    assert_eq!(all["this"], "d1");
    let all = all.to_string();
    assert!(!all.contains(&b.auth) && !all.contains("fcm/send"), "{all}");

    // The same address again changes the device.
    let mut again = device(&b, "a");
    again["details"] = json!(true);
    again["lang"] = json!("ko");
    let d = ask(&srv, "push.subscribe", again).await.unwrap();
    assert_eq!(
        (&d["device"]["id"], &d["device"]["lang"]),
        (&json!("d1"), &json!("ko"))
    );
    assert_eq!(
        ask(&srv, "push.subscribe", device(&b, "b")).await.unwrap()["device"]["id"],
        "d2"
    );

    // Another server on the same home has it all, with the same key.
    let next = Push::load(&home);
    assert_eq!(json!(next.key().unwrap()), key);
    assert_eq!(next.st.lock().devices.len(), 2);
    assert!(next.st.lock().devices[0].details);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(home.join(FILE))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    ask(&srv, "push.unsubscribe", json!({ "device": "d1" }))
        .await
        .unwrap();
    let b2 = json!({ "device": "https://fcm.googleapis.com/fcm/send/b" });
    ask(&srv, "push.unsubscribe", b2.clone()).await.unwrap();
    assert!(!srv.push.on.load(Ordering::Relaxed));
    assert!(ask(&srv, "push.unsubscribe", b2).await.is_err());
    assert!(
        ask(&srv, "push.test", json!({ "device": "d1" }))
            .await
            .is_err()
    );
    assert_eq!(Push::load(&home).st.lock().devices.len(), 0);
}

#[tokio::test]
async fn nowhere_but_to_a_browser() {
    let (_home, srv) = server("push-where");
    ask(&srv, "push.key", json!({})).await.unwrap();
    let b = Browser::new();
    for (k, v) in [
        ("endpoint", "https://127.0.0.1/x"),
        ("endpoint", "https://evil.example/x"),
        ("endpoint", "http://fcm.googleapis.com/x"),
        ("endpoint", "https://fcm.googleapis.com/x\r\nA: b"),
        ("p256dh", "AAAA"),
        ("auth", ""),
    ] {
        let mut d = device(&b, "a");
        d[k] = json!(v);
        assert!(ask(&srv, "push.subscribe", d).await.is_err(), "{k} {v:?}");
    }
    for i in 0..MAX_DEVICES {
        ask(&srv, "push.subscribe", device(&b, &i.to_string()))
            .await
            .unwrap();
    }
    assert!(
        ask(&srv, "push.subscribe", device(&b, "more"))
            .await
            .is_err()
    );
    assert!(
        ask(&srv, "push.subscribe", device(&b, "3")).await.is_ok(),
        "one that is there"
    );
}

#[test]
fn a_damaged_file_sends_nothing() {
    let home = TestDir::new("push-bad");
    for bad in ["{", r#"{"version":1,"key":"AAAA","devices":[]}"#] {
        std::fs::write(home.join(FILE), bad).unwrap();
        let p = Push::load(&home);
        assert!(!p.on.load(Ordering::Relaxed) && p.st.lock().sender.is_none());
        assert!(!home.join(FILE).exists(), "it is kept under another name");
    }
}

/// What a service gets: the head of the request, and its body.
type Got = tokio::sync::mpsc::UnboundedReceiver<(String, Vec<u8>)>;

/// The service of a browser, which answers with `codes`, one after another, and then with the last.
async fn service(srv: &Server, codes: &'static [&'static str]) -> Got {
    let made = rcgen::generate_simple_self_signed(vec!["fcm.googleapis.com".into()]).unwrap();
    let cert = made.cert.der().clone();
    let key = rustls::pki_types::PrivateKeyDer::try_from(made.signing_key.serialize_der()).unwrap();
    let ring = lb_remote::provider();
    let tls = rustls::ServerConfig::builder_with_provider(ring)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert.clone()], key)
        .unwrap();
    let tls = tokio_rustls::TlsAcceptor::from(Arc::new(tls));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert).unwrap();
    let post = Post::with(roots, Some(l.local_addr().unwrap())).unwrap();
    srv.push.st.lock().post = Some(Arc::new(post));
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let n = AtomicUsize::new(0);
    tokio::spawn(async move {
        loop {
            let (s, _) = l.accept().await.unwrap();
            let Ok(mut s) = tls.accept(s).await else {
                continue;
            };
            let mut got = Vec::new();
            let (head, len) = loop {
                let mut buf = [0; 4096];
                let n = s.read(&mut buf).await.unwrap();
                got.extend_from_slice(&buf[..n]);
                if let Some(i) = got.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8(got.drain(..i + 4).collect()).unwrap();
                    let len = head.split("Content-Length: ").nth(1).unwrap();
                    break (
                        head.clone(),
                        len.split("\r\n").next().unwrap().parse::<usize>().unwrap(),
                    );
                }
                assert!(n > 0);
            };
            while got.len() < len {
                let mut buf = [0; 4096];
                let n = s.read(&mut buf).await.unwrap();
                assert!(n > 0);
                got.extend_from_slice(&buf[..n]);
            }
            let i = n.fetch_add(1, Ordering::Relaxed).min(codes.len() - 1);
            let _ = tx.send((head, got));
            let _ = s
                .write_all(format!("HTTP/1.1 {}\r\n\r\n", codes[i]).as_bytes())
                .await;
            let _ = s.shutdown().await;
        }
    });
    rx
}

#[tokio::test]
async fn the_phone_gets_what_it_should_and_nothing_more() {
    let (_home, srv) = server("push-send");
    let mut got = service(&srv, &["201 Created"]).await;
    let key = ask(&srv, "push.key", json!({})).await.unwrap()["key"].clone();
    let b = Browser::new();
    ask(&srv, "push.subscribe", device(&b, "one"))
        .await
        .unwrap();
    add_pane(&srv, 1, 5);
    let d = srv.push.find("d1").unwrap();
    deliver(srv.clone(), d, waiting(&srv).into()).await;
    let (head, body) = got.recv().await.unwrap();
    assert!(
        head.starts_with("POST /fcm/send/one HTTP/1.1\r\nHost: fcm.googleapis.com\r\n"),
        "{head}"
    );
    for h in [
        "TTL: 1800\r\n",
        "Urgency: high\r\n",
        "Content-Encoding: aes128gcm\r\n",
    ] {
        assert!(head.contains(h), "{head}");
    }
    assert!(head.contains("Authorization: vapid t=ey"), "{head}");
    assert!(
        head.contains(&format!(", k={}\r\n", key.as_str().unwrap())),
        "{head}"
    );
    assert!(!head.contains(&srv.hostname), "{head}");
    assert!(!body.windows(5).any(|w| w == b"build"));
    let said: Value = serde_json::from_slice(&b.open(&body).unwrap()).unwrap();
    assert_eq!(
        said,
        json!({ "v": 1, "lang": "en", "panes": [{ "id": "p1", "name": "build", "agent": "Claude" }], "more": 0 }),
        "no question, title or folder"
    );
    let st = ask(&srv, "push.status", json!({})).await.unwrap();
    assert!(st["devices"][0]["last"]["at"].is_u64() && st["devices"][0]["last"]["error"].is_null());
    ask(&srv, "push.test", json!({ "device": "d1" }))
        .await
        .unwrap();
    assert!(got.recv().await.is_some());
}

/// The loop that runs in a server: one alert for a question, another for the next, none for what is answered.
#[tokio::test]
async fn a_pane_that_waits_leads_to_one_alert() {
    let home = TestDir::new("push-run");
    let mut srv = Server::new(
        home.to_path_buf(),
        "t".into(),
        tokio::runtime::Handle::current(),
    );
    srv.push.times = Times {
        waited: Duration::from_millis(150),
        typed: Duration::from_millis(500),
        gap: Duration::from_millis(200),
    };
    let srv = Arc::new(srv);
    let mut got = service(&srv, &["201 Created"]).await;
    let task = tokio::spawn(run(srv.clone()));
    let quiet = Duration::from_millis(700);
    let soon = Duration::from_secs(10);

    // Nothing is on. What waits before the loop begins is the news of the server before this one.
    tokio::time::sleep(Duration::from_millis(50)).await;
    add_pane(&srv, 1, 5);
    srv.push.poke();
    assert!(tokio::time::timeout(quiet, got.recv()).await.is_err());

    ask(&srv, "push.key", json!({})).await.unwrap();
    let b = Browser::new();
    let start = Instant::now();
    ask(&srv, "push.subscribe", device(&b, "one"))
        .await
        .unwrap();
    assert!(
        tokio::time::timeout(soon, got.recv())
            .await
            .unwrap()
            .is_some()
    );
    assert!(start.elapsed() >= Duration::from_millis(150));
    srv.push.poke();
    assert!(
        tokio::time::timeout(quiet, got.recv()).await.is_err(),
        "once"
    );

    // Another question, while somebody types elsewhere.
    add_pane(&srv, 1, 6);
    let start = Instant::now();
    srv.push.typed();
    srv.push.poke();
    assert!(
        tokio::time::timeout(soon, got.recv())
            .await
            .unwrap()
            .is_some()
    );
    assert!(start.elapsed() >= Duration::from_millis(500));

    // One that is answered before it is time.
    add_pane(&srv, 2, 7);
    srv.push.poke();
    tokio::time::sleep(Duration::from_millis(20)).await;
    srv.model.lock().panes.remove(&2);
    srv.push.poke();
    assert!(tokio::time::timeout(quiet, got.recv()).await.is_err());
    task.abort();
}

#[tokio::test]
async fn a_browser_that_is_gone_gets_no_more() {
    let (home, srv) = server("push-gone");
    let mut got = service(&srv, &["403 Forbidden", "410 Gone"]).await;
    ask(&srv, "push.key", json!({})).await.unwrap();
    let b = Browser::new();
    ask(&srv, "push.subscribe", device(&b, "one"))
        .await
        .unwrap();
    let test = json!({ "device": "d1" });
    let e = ask(&srv, "push.test", test.clone()).await.unwrap_err();
    assert!(
        e.message.ends_with("fcm.googleapis.com answered 403"),
        "{}",
        e.message
    );
    let st = ask(&srv, "push.status", json!({})).await.unwrap();
    assert_eq!(
        st["devices"][0]["last"]["error"],
        "fcm.googleapis.com answered 403"
    );
    let e = ask(&srv, "push.test", test).await.unwrap_err();
    assert!(
        e.message.contains("turn the alerts on again"),
        "{}",
        e.message
    );
    assert_eq!(
        ask(&srv, "push.status", json!({})).await.unwrap(),
        json!({ "devices": [], "this": null })
    );
    assert_eq!(Push::load(&home).st.lock().devices.len(), 0);
    assert!(got.recv().await.is_some() && got.recv().await.is_some());
}

/// A certificate of somebody else ends it before anything is said.
#[tokio::test]
async fn only_the_real_service_is_told() {
    let (_home, srv) = server("push-fake");
    let mut got = service(&srv, &["201 Created"]).await;
    let to = srv.push.st.lock().post.clone().unwrap();
    let url = Url::parse("https://web.push.apple.com/x").unwrap();
    let e = to.send(&url, &[], b"hello").await.unwrap_err();
    assert!(e.starts_with("web.push.apple.com: "), "{e}");
    assert!(got.try_recv().is_err());
}
