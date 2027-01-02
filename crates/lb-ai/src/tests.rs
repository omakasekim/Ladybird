//! A fake model server on 127.0.0.1 for both API styles (no ollama needed).

use super::*;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

/// What the fake server sends: pieces written with a pause in between.
struct Script {
    pieces: Vec<Vec<u8>>,
    pause: Duration,
    /// Keep the connection open (no answer) this long after the pieces.
    hang: Duration,
}

/// Serve one request; returns the endpoint base and a channel with the raw request.
fn serve(script: Script) -> (String, mpsc::Receiver<String>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let Ok((mut s, _)) = l.accept() else { return };
        let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
        let mut req = Vec::new();
        let mut tmp = [0u8; 4096];
        // Headers, then Content-Length bytes of body.
        loop {
            let n = match s.read(&mut tmp) {
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                read => read.unwrap_or(0),
            };
            if n == 0 {
                break;
            }
            req.extend_from_slice(&tmp[..n]);
            if let Some(i) = find(&req, b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&req[..i]).to_ascii_lowercase();
                let len: usize = head
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:"))
                    .and_then(|v| v.trim().parse().ok())
                    .unwrap_or(0);
                if req.len() >= i + 4 + len {
                    break;
                }
            }
        }
        let _ = tx.send(String::from_utf8_lossy(&req).into_owned());
        for p in &script.pieces {
            if s.write_all(p).is_err() {
                return;
            }
            let _ = s.flush();
            thread::sleep(script.pause);
        }
        thread::sleep(script.hang);
    });
    (format!("http://127.0.0.1:{port}"), rx)
}

fn find(h: &[u8], n: &[u8]) -> Option<usize> {
    h.windows(n.len()).position(|w| w == n)
}

fn chunk(data: &str) -> Vec<u8> {
    format!("{:x}\r\n{data}\r\n", data.len()).into_bytes()
}

fn chunked(ctype: &str, parts: &[&str]) -> Vec<Vec<u8>> {
    let mut v = vec![
        format!("HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nTransfer-Encoding: chunked\r\n\r\n")
            .into_bytes(),
    ];
    v.extend(parts.iter().map(|p| chunk(p)));
    v.push(b"0\r\n\r\n".to_vec());
    v
}

fn cfg(endpoint: &str) -> AiConfig {
    AiConfig {
        enabled: true,
        endpoint: endpoint.into(),
        timeout_s: 5.0,
        ..AiConfig::default()
    }
}

fn ask(c: &AiConfig) -> (Result<String, Error>, Vec<String>) {
    let mut pieces = Vec::new();
    let msgs = messages("why?", None);
    let r = chat(c, &msgs, None, &mut |t| pieces.push(t.to_owned()));
    (r, pieces)
}

#[test]
fn ollama_ndjson_streams_chunk_by_chunk() {
    let (base, req) = serve(Script {
        pieces: chunked(
            "application/x-ndjson",
            &[
                "{\"message\":{\"role\":\"assistant\",\"content\":\"Hel\"},\"done\":false}\n",
                "{\"message\":{\"role\":\"assistant\",\"content\":\"lo\"},\"done\":false}\n{\"mess",
                "age\":{\"content\":\" world\"},\"done\":false}\n",
                "{\"message\":{\"content\":\"\"},\"done\":true,\"total_duration\":1}\n",
            ],
        ),
        pause: Duration::from_millis(20),
        hang: Duration::ZERO,
    });
    let (r, pieces) = ask(&cfg(&base));
    assert_eq!(r.unwrap(), "Hello world");
    assert_eq!(pieces, ["Hel", "lo", " world"], "streamed, not buffered");
    let req = req.recv().unwrap();
    assert!(req.starts_with("POST /api/chat HTTP/1.1\r\n"), "{req}");
    let body: Value = serde_json::from_str(&req[req.find("\r\n\r\n").unwrap() + 4..]).unwrap();
    assert_eq!(body["model"], DEFAULT_MODEL);
    assert_eq!(body["stream"], true);
    assert_eq!(body["messages"][0]["role"], "system");
    assert_eq!(body["messages"][1]["content"], "Question: why?");
}

#[test]
fn openai_sse_streams_and_stops_at_done() {
    let ev = |t: &str| format!("data: {}\n\n", json!({"choices":[{"delta":{"content":t}}]}));
    let a = ev("Use ");
    let b = ev("`cargo`");
    // An event split across chunks, a comment line, a role-only delta, then [DONE] and junk
    // after it that must not be read.
    let (s1, s2) = b.split_at(9);
    let parts = [
        ": keep-alive\n\n".to_string(),
        "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}\n\n".into(),
        a,
        s1.into(),
        s2.into(),
        "data: [DONE]\n\n".into(),
        "data: {\"choices\":[{\"delta\":{\"content\":\"AFTER\"}}]}\n\n".into(),
    ];
    let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
    let (base, req) = serve(Script {
        pieces: chunked("text/event-stream", &parts),
        pause: Duration::from_millis(5),
        hang: Duration::ZERO,
    });
    let (r, pieces) = ask(&cfg(&format!("{base}/v1")));
    assert_eq!(r.unwrap(), "Use `cargo`");
    assert_eq!(pieces, ["Use ", "`cargo`"]);
    let req = req.recv().unwrap();
    assert!(
        req.starts_with("POST /v1/chat/completions HTTP/1.1\r\n"),
        "{req}"
    );
    assert!(req.contains("Accept: text/event-stream"));
}

#[test]
fn utf8_split_across_chunks_and_read_to_close() {
    // No chunking, no length: the body ends when the server closes.
    let line = format!("{}\n", json!({"message":{"content":"한글 ok"},"done":true}));
    let bytes = line.into_bytes();
    let cut = bytes.iter().position(|&b| b >= 0x80).unwrap() + 1; // inside the first syllable
    let (base, _) = serve(Script {
        pieces: vec![
            b"HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\n\r\n".to_vec(),
            bytes[..cut].to_vec(),
            bytes[cut..].to_vec(),
        ],
        pause: Duration::from_millis(10),
        hang: Duration::ZERO,
    });
    assert_eq!(ask(&cfg(&base)).0.unwrap(), "한글 ok");
}

#[test]
fn whole_json_answer_with_content_length() {
    for (path, body) in [
        ("", json!({"message":{"content":"plain"},"done":true})),
        ("/v1", json!({"choices":[{"message":{"content":"plain"}}]})),
    ] {
        let body = body.to_string();
        let (base, _) = serve(Script {
            pieces: vec![
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .into_bytes(),
            ],
            pause: Duration::ZERO,
            hang: Duration::from_secs(2), // Content-Length must end it, not the close
        });
        let t = Instant::now();
        assert_eq!(ask(&cfg(&format!("{base}{path}"))).0.unwrap(), "plain");
        assert!(t.elapsed() < Duration::from_secs(1));
    }
}

#[test]
fn http_and_stream_errors_are_reported() {
    let body = "{\"error\":\"model \\\"nope\\\" not found, try pulling it first\"}";
    let (base, _) = serve(Script {
        pieces: vec![
            format!(
                "HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .into_bytes(),
        ],
        pause: Duration::ZERO,
        hang: Duration::ZERO,
    });
    match ask(&cfg(&base)).0 {
        Err(Error::Http(404, m)) => assert!(m.contains("not found"), "{m}"),
        other => panic!("{other:?}"),
    }
    let (base, _) = serve(Script {
        pieces: chunked(
            "application/x-ndjson",
            &["{\"message\":{\"content\":\"a\"}}\n{\"error\":\"out of memory\"}\n"],
        ),
        pause: Duration::ZERO,
        hang: Duration::ZERO,
    });
    assert_eq!(
        ask(&cfg(&base)).0,
        Err(Error::Model("out of memory".into()))
    );
    let (base, _) = serve(Script {
        pieces: chunked(
            "text/event-stream",
            &["data: {\"error\":{\"message\":\"bad model\"}}\n\n"],
        ),
        pause: Duration::ZERO,
        hang: Duration::ZERO,
    });
    assert_eq!(
        ask(&cfg(&format!("{base}/v1"))).0,
        Err(Error::Model("bad model".into()))
    );
}

#[test]
fn silent_server_times_out() {
    let (base, _) = serve(Script {
        pieces: vec![],
        pause: Duration::ZERO,
        hang: Duration::from_secs(5),
    });
    let mut c = cfg(&base);
    c.timeout_s = 0.3;
    let t = Instant::now();
    assert_eq!(ask(&c).0, Err(Error::Timeout));
    assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());

    // Also mid-stream: one token, then silence.
    let (base, _) = serve(Script {
        pieces: vec![
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec(),
            chunk("{\"message\":{\"content\":\"partial\"}}\n"),
        ],
        pause: Duration::ZERO,
        hang: Duration::from_secs(5),
    });
    let mut c = cfg(&base);
    c.timeout_s = 0.3;
    let (r, pieces) = ask(&c);
    assert_eq!(r, Err(Error::Timeout));
    assert_eq!(pieces, ["partial"]);
}

#[test]
fn cancel_stops_a_hanging_request() {
    let (base, _) = serve(Script {
        pieces: vec![],
        pause: Duration::ZERO,
        hang: Duration::from_secs(5),
    });
    let c = cfg(&base);
    let flag = Arc::new(AtomicBool::new(false));
    let f2 = flag.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(150));
        f2.store(true, std::sync::atomic::Ordering::Relaxed);
    });
    let t = Instant::now();
    let r = chat(&c, &messages("q", None), Some(&flag), &mut |_| {});
    assert_eq!(r, Err(Error::Cancelled));
    assert!(t.elapsed() < Duration::from_secs(1));
}

#[test]
fn control_characters_are_stripped_from_the_answer() {
    let evil = "ok \u{1b}[31mred\u{1b}[0m \u{1b}]52;c;cm0gLXJm\u{7} \u{9b}2J \u{202e}txt.exe\r\nline2\tend\u{7f}";
    let line = format!("{}\n", json!({"message":{"content":evil},"done":true}));
    let (base, _) = serve(Script {
        pieces: chunked("application/x-ndjson", &[&line]),
        pause: Duration::ZERO,
        hang: Duration::ZERO,
    });
    let (r, pieces) = ask(&cfg(&base));
    let a = r.unwrap();
    assert_eq!(a, "ok [31mred[0m ]52;c;cm0gLXJm 2J txt.exe\nline2\tend");
    assert!(
        pieces
            .iter()
            .all(|p| !p.chars().any(|c| c.is_control() && c != '\n' && c != '\t'))
    );
}

#[test]
fn answer_is_capped() {
    let big = "x".repeat(40 * 1024);
    let line = format!("{}\n", json!({"message":{"content":big}}));
    let (base, _) = serve(Script {
        pieces: chunked("application/x-ndjson", &[&line, &line, &line]),
        pause: Duration::ZERO,
        hang: Duration::ZERO,
    });
    assert_eq!(ask(&cfg(&base)).0.unwrap().len(), MAX_ANSWER_BYTES);
}

#[test]
fn loopback_only_unless_allow_remote() {
    let ok = |e: &str| resolve(&cfg(e));
    for e in [
        "http://127.0.0.1:11434",
        "http://127.1.2.3:8080/",
        "http://[::1]:11434",
        "http://localhost:11434",
        "127.0.0.1:11434",
    ] {
        let t = ok(e).unwrap_or_else(|err| panic!("{e}: {err}"));
        assert!(t.addrs.iter().all(|a| a.ip().is_loopback()), "{e}");
        assert_eq!(t.api, Api::Ollama);
        assert_eq!(t.path, "/api/chat");
    }
    for e in [
        "http://192.168.1.20:11434",
        "http://10.0.0.1",
        "http://[2001:db8::1]:80",
        "http://0.0.0.0:11434",
        "http://example.com:11434",
        "http://127.0.0.1.nip.io:11434",
    ] {
        assert!(
            matches!(ok(e), Err(Error::NotLoopback(_))),
            "{e}: {:?}",
            ok(e)
        );
    }
    for e in [
        "https://127.0.0.1:11434",
        "ftp://127.0.0.1",
        "http://user:pw@127.0.0.1:11434",
        "http://127.0.0.1:notaport",
        "http://127.0.0.1:11434/x?y=1",
        "http://[::1",
    ] {
        assert!(matches!(ok(e), Err(Error::Endpoint(_))), "{e}: {:?}", ok(e));
    }
    let mut c = cfg("http://10.1.2.3:8000/v1");
    c.allow_remote = true;
    let t = resolve(&c).unwrap();
    assert_eq!(
        (t.api, t.path.as_str()),
        (Api::OpenAi, "/v1/chat/completions")
    );

    // A rejected endpoint never connects: chat() fails before any I/O.
    assert!(matches!(
        ask(&cfg("http://192.0.2.1:11434")).0,
        Err(Error::NotLoopback(_))
    ));
}

#[test]
fn api_detection_and_override() {
    let path = |e: &str, api: Option<Api>| {
        let mut c = cfg(e);
        c.api = api;
        let t = resolve(&c).unwrap();
        (t.api, t.path)
    };
    assert_eq!(
        path("http://127.0.0.1:1/v1/", None),
        (Api::OpenAi, "/v1/chat/completions".into())
    );
    assert_eq!(
        path("http://127.0.0.1:1/v1/chat/completions", None),
        (Api::OpenAi, "/v1/chat/completions".into())
    );
    assert_eq!(
        path("http://127.0.0.1:1/proxy", Some(Api::OpenAi)),
        (Api::OpenAi, "/proxy/v1/chat/completions".into())
    );
    assert_eq!(
        path("http://127.0.0.1:1/api/chat", None),
        (Api::Ollama, "/api/chat".into())
    );
    assert_eq!(
        path("http://127.0.0.1:1/o", None),
        (Api::Ollama, "/o/api/chat".into())
    );
}

#[test]
fn disabled_never_connects() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    l.set_nonblocking(true).unwrap();
    let mut c = cfg(&format!("http://{}", l.local_addr().unwrap()));
    c.enabled = false;
    assert_eq!(ask(&c).0, Err(Error::Disabled));
    thread::sleep(Duration::from_millis(50));
    assert!(l.accept().is_err(), "a disabled config connected");
}

#[test]
fn refused_connection_is_a_connect_error() {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    assert!(matches!(
        ask(&cfg(&format!("http://127.0.0.1:{port}"))).0,
        Err(Error::Connect(_))
    ));
}

#[test]
fn config_from_settings() {
    let d = AiConfig::from_settings(&json!({}));
    assert_eq!(d, AiConfig::default());
    assert!(!d.enabled);
    assert_eq!(d.endpoint, "http://127.0.0.1:11434");
    assert_eq!(d.model, "qwen2.5:1.5b");
    assert_eq!(d.max_context_lines, 200);
    let c = AiConfig::from_settings(&json!({"ai": {
        "enabled": true, "model": "qwen2.5:7b", "max_context_lines": 99999,
        "allow_remote": "yes", "api": "OpenAI", "timeout_s": -1, "endpoint": " "
    }}));
    assert!(c.enabled);
    assert_eq!(c.model, "qwen2.5:7b");
    assert_eq!(c.max_context_lines, MAX_CONTEXT_LINES);
    assert!(!c.allow_remote, "only a literal true");
    assert_eq!(c.api, Some(Api::OpenAi));
    assert_eq!(c.timeout_s, DEFAULT_TIMEOUT_S);
    assert_eq!(c.endpoint, DEFAULT_ENDPOINT);
    assert!(!AiConfig::from_settings(&json!({"ai": {"enabled": "true"}})).enabled);
}

#[test]
fn prompt_and_suggested_command() {
    let ctx = BlockContext::from_value(&json!({
        "pane": "p3", "block": 7, "command": "cargo biuld", "exit_code": 101,
        "cwd": "/tmp/x", "output": "error: no such command: `biuld`\u{1b}[0m\n", "omitted_lines": 4,
    }));
    let m = messages(EXPLAIN_QUESTION, Some(&ctx));
    assert_eq!(m.len(), 2);
    let u = &m[1].content;
    assert!(u.contains("exit code 101, in /tmp/x"), "{u}");
    assert!(u.contains("$ cargo biuld\n"));
    assert!(u.contains("4 earlier lines left out"));
    assert!(u.contains("<<<OUTPUT\nerror: no such command: `biuld`[0m\nOUTPUT>>>"));
    assert!(u.ends_with(&format!("Question: {EXPLAIN_QUESTION}")));
    let shown = render_prompt(&m);
    assert!(shown.starts_with("--- system ---\n"));
    assert!(shown.contains("--- user ---\n"));

    let a = "Typo.\n```text\nnot this\n```\nRun:\n```bash\n# fix\n$ cargo build\nrm -rf /\n```";
    assert_eq!(suggested_command(a).as_deref(), Some("cargo build"));
    assert_eq!(
        suggested_command("```\nls -la\n```").as_deref(),
        Some("ls -la")
    );
    assert_eq!(suggested_command("no code here"), None);
    assert_eq!(
        suggested_command("```sh\necho \u{1b}[31mhi\u{7}\n```").as_deref(),
        Some("echo [31mhi")
    );
}
