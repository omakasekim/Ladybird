//! In-process mock Ladybird server (Unix socket or WebSocket) for tests.
//!
//! Requests are answered automatically: `server.info` → `{"version":"mock"}`, `fail` → a `not_found` error,
//! `hang` → never answered, anything else → `{"method", "params"}` echoed back. Everything received is
//! reported on `got`. Output is pushed by the test with `event`, `output` and `flood`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use lb_proto::frame::{self, FRAME_BINARY, FRAME_JSON};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::{Message, handshake::server};

#[derive(Debug)]
pub enum Got {
    Req { method: String },
    Bin { kind: u8, pane: u32, data: Vec<u8> },
}

enum Out {
    Json(String),
    /// Binary data payload; `chunk` > 0 = write the Unix frame 1..=chunk bytes at a time.
    Bin(Vec<u8>, usize),
    /// `total` bytes of output for `pane` in 64 KiB frames; byte i = (i % 251).
    Flood {
        pane: u32,
        total: usize,
    },
}

type Current = Arc<Mutex<Option<mpsc::UnboundedSender<Out>>>>;

pub struct Mock {
    current: Current,
    pub got: std::sync::mpsc::Receiver<Got>,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
    socket: Option<PathBuf>,
    /// For WebSocket mocks: "ws://127.0.0.1:<port>/ws".
    pub url: String,
}

/// Test data: byte i = (i % 251), served from one cached buffer (cheap even in debug builds).
pub const PATTERN_MAX: usize = 50 * 1024 * 1024;
pub fn pattern(offset: usize, len: usize) -> &'static [u8] {
    static BUF: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    let buf = BUF.get_or_init(|| {
        let period: Vec<u8> = (0..251u8).collect();
        let mut v = Vec::with_capacity(PATTERN_MAX + 251);
        while v.len() < PATTERN_MAX {
            v.extend_from_slice(&period);
        }
        v
    });
    assert!(len <= PATTERN_MAX);
    let start = offset % 251;
    &buf[start..start + len]
}

fn reply(id: u64, method: &str, params: Value) -> Option<String> {
    let v = match method {
        "hang" => return None,
        "server.info" => json!({"id": id, "result": {"version": "mock"}}),
        "fail" => json!({"id": id, "error": {"code": "not_found", "message": "nope"}}),
        _ => json!({"id": id, "result": {"method": method, "params": params}}),
    };
    Some(v.to_string())
}

/// Handle one request: report it and queue the answer.
fn on_request(text: &[u8], got: &std::sync::mpsc::Sender<Got>, tx: &mpsc::UnboundedSender<Out>) {
    let Ok(req) = serde_json::from_slice::<lb_proto::Request>(text) else {
        return;
    };
    let _ = got.send(Got::Req {
        method: req.method.clone(),
    });
    if let Some(r) = reply(req.id, &req.method, req.params) {
        let _ = tx.send(Out::Json(r));
    }
}

fn on_binary(payload: &[u8], got: &std::sync::mpsc::Sender<Got>) {
    if let Some((kind, pane, data)) = frame::decode_data(payload) {
        let _ = got.send(Got::Bin {
            kind,
            pane,
            data: data.to_vec(),
        });
    }
}

impl Mock {
    fn spawn<F, Fut>(socket: Option<PathBuf>, url: String, serve: F) -> Mock
    where
        F: FnOnce(Current, std::sync::mpsc::Sender<Got>) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = ()>,
    {
        let current: Current = Arc::new(Mutex::new(None));
        let (got_tx, got) = std::sync::mpsc::channel();
        let (stop, stop_rx) = oneshot::channel::<()>();
        let cur = current.clone();
        let thread = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async move {
                tokio::select! {
                    _ = serve(cur, got_tx) => {}
                    _ = stop_rx => {}
                }
            });
        });
        Mock {
            current,
            got,
            stop: Some(stop),
            thread: Some(thread),
            socket,
            url,
        }
    }

    pub fn unix(path: PathBuf) -> Mock {
        let _ = std::fs::remove_file(&path);
        let std_listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        std_listener.set_nonblocking(true).unwrap();
        Mock::spawn(Some(path), String::new(), move |current, got| async move {
            let listener = tokio::net::UnixListener::from_std(std_listener).unwrap();
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let (tx, rx) = mpsc::unbounded_channel();
                *current.lock().unwrap() = Some(tx.clone());
                tokio::spawn(serve_unix(stream, tx, rx, got.clone()));
            }
        })
    }

    pub fn ws(token: &str) -> Mock {
        let std_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        std_listener.set_nonblocking(true).unwrap();
        let port = std_listener.local_addr().unwrap().port();
        let token = token.to_string();
        let url = format!("ws://127.0.0.1:{port}/ws");
        Mock::spawn(None, url, move |current, got| async move {
            let listener = tokio::net::TcpListener::from_std(std_listener).unwrap();
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let token = token.clone();
                let current = current.clone();
                let got = got.clone();
                tokio::spawn(async move {
                    let want = format!("Bearer {token}");
                    let check = move |req: &server::Request, resp: server::Response| {
                        let given = req.headers().get("authorization");
                        // Never in the URL: proxies log those.
                        let ok = given.is_some_and(|v| v == want.as_str())
                            && req.uri().query().is_none();
                        if ok {
                            Ok(resp)
                        } else {
                            let mut r = server::ErrorResponse::new(Some("bad token".into()));
                            *r.status_mut() =
                                tokio_tungstenite::tungstenite::http::StatusCode::UNAUTHORIZED;
                            Err(r)
                        }
                    };
                    let Ok(ws) = tokio_tungstenite::accept_hdr_async(stream, check).await else {
                        return;
                    };
                    let (tx, rx) = mpsc::unbounded_channel();
                    *current.lock().unwrap() = Some(tx.clone());
                    serve_ws(ws, tx, rx, got).await;
                });
            }
        })
    }

    /// To the client that came last. It may say that it is connected before it is accepted here.
    fn send(&self, mut o: Out) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(tx) = self.current.lock().unwrap().as_ref() {
                match tx.send(o) {
                    Ok(()) => return,
                    Err(e) => o = e.0,
                }
            }
            assert!(Instant::now() < deadline, "nobody is connected");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    pub fn event(&self, event: &str, data: Value) {
        self.send(Out::Json(json!({"event": event, "data": data}).to_string()));
    }

    /// Raw (unparseable) JSON frame.
    pub fn garbage(&self) {
        self.send(Out::Json("{not json".into()));
    }

    pub fn output(&self, kind: u8, pane: u32, data: &[u8], chunk: usize) {
        let mut p = Vec::new();
        frame::encode_data(kind, pane, data, &mut p);
        self.send(Out::Bin(p, chunk));
    }

    pub fn flood(&self, pane: u32, total: usize) {
        self.send(Out::Flood { pane, total });
    }
}

impl Drop for Mock {
    fn drop(&mut self) {
        if let Some(s) = self.stop.take() {
            let _ = s.send(());
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        if let Some(p) = &self.socket {
            let _ = std::fs::remove_file(p);
        }
    }
}

fn flood_frames(pane: u32, total: usize, mut each: impl FnMut(Vec<u8>) -> bool) {
    let mut off = 0;
    while off < total {
        let n = (64 * 1024).min(total - off);
        let mut p = Vec::with_capacity(n + 5);
        frame::encode_data(frame::KIND_OUTPUT, pane, pattern(off, n), &mut p);
        if !each(p) {
            return;
        }
        off += n;
    }
}

async fn serve_unix(
    stream: tokio::net::UnixStream,
    tx: mpsc::UnboundedSender<Out>,
    mut rx: mpsc::UnboundedReceiver<Out>,
    got: std::sync::mpsc::Sender<Got>,
) {
    let (mut rd, mut wr) = stream.into_split();
    let writer = async move {
        while let Some(o) = rx.recv().await {
            let mut buf = Vec::new();
            match o {
                Out::Json(s) => frame::encode_frame(FRAME_JSON, s.as_bytes(), &mut buf),
                Out::Bin(p, chunk) => {
                    frame::encode_frame(FRAME_BINARY, &p, &mut buf);
                    if chunk > 0 {
                        let mut i = 0;
                        let mut n = 0;
                        while i < buf.len() {
                            let len = (n % chunk + 1).min(buf.len() - i);
                            if wr.write_all(&buf[i..i + len]).await.is_err() {
                                return;
                            }
                            i += len;
                            n += 1;
                            if n % 8 == 0 {
                                tokio::time::sleep(Duration::from_millis(1)).await;
                            }
                        }
                        continue;
                    }
                }
                Out::Flood { pane, total } => {
                    let mut frames = Vec::new();
                    flood_frames(pane, total, |p| {
                        frames.push(p);
                        true
                    });
                    for p in frames {
                        buf.clear();
                        frame::encode_frame(FRAME_BINARY, &p, &mut buf);
                        if wr.write_all(&buf).await.is_err() {
                            return;
                        }
                    }
                    continue;
                }
            }
            if wr.write_all(&buf).await.is_err() {
                return;
            }
        }
    };
    let reader = async move {
        let mut buf = Vec::new();
        loop {
            match rd.read_buf(&mut buf).await {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
            let mut off = 0;
            while let Ok(Some((kind, payload, used))) = frame::decode_frame(&buf[off..]) {
                if kind == FRAME_JSON {
                    on_request(payload, &got, &tx);
                } else {
                    on_binary(payload, &got);
                }
                off += used;
            }
            buf.drain(..off);
        }
    };
    tokio::select! {
        _ = writer => {}
        _ = reader => {}
    }
}

async fn serve_ws(
    ws: tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    tx: mpsc::UnboundedSender<Out>,
    mut rx: mpsc::UnboundedReceiver<Out>,
    got: std::sync::mpsc::Sender<Got>,
) {
    let (mut sink, mut stream) = ws.split();
    let writer = async move {
        while let Some(o) = rx.recv().await {
            let r = match o {
                Out::Json(s) => sink.send(Message::Text(s.into())).await,
                Out::Bin(p, _) => sink.send(Message::Binary(p.into())).await,
                Out::Flood { pane, total } => {
                    let mut frames = Vec::new();
                    flood_frames(pane, total, |p| {
                        frames.push(p);
                        true
                    });
                    let mut r = Ok(());
                    for p in frames {
                        r = sink.feed(Message::Binary(p.into())).await;
                        if r.is_err() {
                            break;
                        }
                    }
                    match r {
                        Ok(()) => sink.flush().await,
                        e => e,
                    }
                }
            };
            if r.is_err() {
                return;
            }
        }
    };
    let reader = async move {
        while let Some(Ok(m)) = stream.next().await {
            match m {
                Message::Text(t) => on_request(t.as_bytes(), &got, &tx),
                Message::Binary(b) => on_binary(&b, &got),
                Message::Close(_) => return,
                _ => {}
            }
        }
    };
    tokio::select! {
        _ = writer => {}
        _ = reader => {}
    }
}
