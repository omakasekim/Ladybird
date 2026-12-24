//! `tcp.forward`: TCP channels multiplexed over a client connection (binary kind 4, `KIND_TCP`).
//!
//! The client picks a channel id and sends `tcp.forward { channel, port, host? }`; the server connects
//! to `host:port` on its own loopback interface and answers `{ channel }` (or an error). Bytes flow as
//! kind-4 payloads `u8 4, u32 LE channel, bytes` in both directions. A zero-length payload is EOF for
//! that direction; the channel is gone once both directions ended, on an I/O error, or on `tcp.close`.
//!
//! Flow control: target → client data goes through one bounded queue per connection that the
//! connection writer drains, so a slow client stops our reads from the target (no unbounded buffering).
//! Client → target data goes through a bounded queue per channel; when a target is slow, the
//! connection's reader waits (like a single TCP stream would).

use crate::conn::ConnQueue;
use lb_proto::frame::{KIND_TCP, encode_data};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio::task::AbortHandle;

/// Payloads (already kind-4 encoded) waiting for the connection writer.
pub const OUT_QUEUE: usize = 64;
const IN_QUEUE: usize = 32;
const READ_BUF: usize = 64 * 1024;
const MAX_CHANNELS: usize = 256;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

struct Chan {
    /// The `tcp.forward` that made it, until that has its answer.
    asked: Option<u64>,
    /// To the task writing into the target socket. `None` after the client's EOF.
    tx: Option<mpsc::Sender<Vec<u8>>>,
    tasks: Vec<AbortHandle>,
    /// Directions finished (client EOF, target EOF); 2 = remove.
    done: u8,
}

pub struct TcpMux {
    chans: Mutex<HashMap<u32, Chan>>,
    out: mpsc::Sender<Vec<u8>>,
}

fn allowed_host(h: &str) -> Option<&'static str> {
    match h {
        "" | "127.0.0.1" | "localhost" => Some("127.0.0.1"),
        "::1" | "[::1]" => Some("::1"),
        _ => None,
    }
}

pub(crate) fn eof_frame(channel: u32) -> Vec<u8> {
    let mut v = Vec::with_capacity(5);
    encode_data(KIND_TCP, channel, &[], &mut v);
    v
}

fn reply(conn: &ConnQueue, id: u64, r: Result<Value, (&str, String)>) {
    let msg = match r {
        Ok(v) => json!({ "id": id, "result": v }),
        Err((code, message)) => json!({ "id": id, "error": { "code": code, "message": message } }),
    };
    conn.push_json(msg.to_string().into());
}

impl TcpMux {
    pub fn new() -> (Arc<TcpMux>, mpsc::Receiver<Vec<u8>>) {
        let (out, rx) = mpsc::channel(OUT_QUEUE);
        (
            Arc::new(TcpMux {
                chans: Mutex::new(HashMap::new()),
                out,
            }),
            rx,
        )
    }

    /// Handle `tcp.forward` / `tcp.close`. Answers on `conn` (the forward answer comes once connected).
    pub fn request(self: &Arc<Self>, conn: &Arc<ConnQueue>, id: u64, method: &str, p: &Value) {
        let Some(channel) = p
            .get("channel")
            .and_then(Value::as_u64)
            .and_then(|c| u32::try_from(c).ok())
        else {
            return reply(
                conn,
                id,
                Err(("bad_request", "channel (u32) required".into())),
            );
        };
        if method == "tcp.close" {
            self.remove(channel);
            return reply(conn, id, Ok(json!({})));
        }
        let Some(port) = p
            .get("port")
            .and_then(Value::as_u64)
            .and_then(|c| u16::try_from(c).ok())
            .filter(|p| *p != 0)
        else {
            return reply(
                conn,
                id,
                Err(("bad_request", "port (1-65535) required".into())),
            );
        };
        let host = p.get("host").and_then(Value::as_str).unwrap_or("");
        let Some(host) = allowed_host(host) else {
            return reply(
                conn,
                id,
                Err((
                    "bad_request",
                    format!("tcp.forward only reaches this server's loopback (got host {host:?})"),
                )),
            );
        };
        let (tx, rx) = mpsc::channel::<Vec<u8>>(IN_QUEUE);
        {
            let mut chans = self.chans.lock();
            if chans.contains_key(&channel) {
                drop(chans);
                return reply(
                    conn,
                    id,
                    Err(("conflict", format!("channel {channel} is in use"))),
                );
            }
            if chans.len() >= MAX_CHANNELS {
                drop(chans);
                return reply(
                    conn,
                    id,
                    Err(("conflict", "too many forwarded connections".into())),
                );
            }
            chans.insert(
                channel,
                Chan {
                    asked: Some(id),
                    tx: Some(tx),
                    tasks: Vec::new(),
                    done: 0,
                },
            );
        }
        let mux = self.clone();
        let conn = conn.clone();
        let task = tokio::spawn(async move {
            let addr = (host, port);
            let stream =
                match tokio::time::timeout(CONNECT_TIMEOUT, tokio::net::TcpStream::connect(addr))
                    .await
                {
                    Ok(Ok(s)) => s,
                    Ok(Err(e)) => {
                        mux.chans.lock().remove(&channel);
                        return reply(
                            &conn,
                            id,
                            Err(("not_found", format!("connect {host}:{port}: {e}"))),
                        );
                    }
                    Err(_) => {
                        mux.chans.lock().remove(&channel);
                        return reply(
                            &conn,
                            id,
                            Err(("conflict", format!("connect {host}:{port}: timeout"))),
                        );
                    }
                };
            let _ = stream.set_nodelay(true);
            reply(&conn, id, Ok(json!({ "channel": channel })));
            if let Some(c) = mux.chans.lock().get_mut(&channel) {
                c.asked = None;
            }
            let (rd, wr) = stream.into_split();
            mux.run(channel, rd, wr, rx).await;
        });
        if let Some(c) = self.chans.lock().get_mut(&channel) {
            c.tasks.push(task.abort_handle());
        }
    }

    async fn run(
        self: Arc<Self>,
        channel: u32,
        mut rd: tokio::net::tcp::OwnedReadHalf,
        mut wr: tokio::net::tcp::OwnedWriteHalf,
        mut rx: mpsc::Receiver<Vec<u8>>,
    ) {
        let me = self.clone();
        let writer = tokio::spawn(async move {
            while let Some(b) = rx.recv().await {
                if wr.write_all(&b).await.is_err() {
                    return false;
                }
            }
            let _ = wr.shutdown().await; // client EOF → half-close toward the target
            true
        });
        if let Some(c) = self.chans.lock().get_mut(&channel) {
            c.tasks.push(writer.abort_handle());
        }
        let mut buf = vec![0u8; READ_BUF];
        loop {
            match rd.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let mut frame = Vec::with_capacity(5 + n);
                    encode_data(KIND_TCP, channel, &buf[..n], &mut frame);
                    if me.out.send(frame).await.is_err() {
                        return;
                    }
                }
            }
        }
        let _ = me.out.send(eof_frame(channel)).await;
        me.finish(channel);
        match writer.await {
            Ok(true) => {}
            // Write error or abort: the client side is useless now.
            _ => me.remove(channel),
        }
    }

    /// One direction ended; drop the channel when both have.
    fn finish(&self, channel: u32) {
        let mut chans = self.chans.lock();
        if let Some(c) = chans.get_mut(&channel) {
            c.done += 1;
            if c.done >= 2 {
                chans.remove(&channel);
            }
        }
    }

    /// Client → target bytes (kind 4 from the client). Empty = client EOF.
    pub async fn data(&self, channel: u32, bytes: &[u8]) {
        let tx = {
            let mut chans = self.chans.lock();
            let Some(c) = chans.get_mut(&channel) else {
                return;
            };
            if bytes.is_empty() {
                c.tx = None; // the writer task drains, then shuts down the write half
                drop(chans);
                self.finish(channel);
                return;
            }
            match &c.tx {
                Some(tx) => tx.clone(),
                None => return,
            }
        };
        let _ = tx.send(bytes.to_vec()).await;
    }

    /// Drop a channel and stop its tasks (closes the target socket).
    pub fn remove(&self, channel: u32) {
        if let Some(c) = self.chans.lock().remove(&channel) {
            for t in c.tasks {
                t.abort();
            }
        }
    }

    /// The client connection is gone.
    pub fn shutdown(&self) {
        for (_, c) in self.chans.lock().drain() {
            for t in c.tasks {
                t.abort();
            }
        }
    }

    /// All channels, and the requests for those that are not connected yet.
    #[cfg(unix)]
    pub(crate) fn open(&self) -> (Vec<u32>, Vec<u64>) {
        let chans = self.chans.lock();
        let asked = chans.values().filter_map(|c| c.asked).collect();
        (chans.keys().copied().collect(), asked)
    }

    pub fn channels(&self) -> usize {
        self.chans.lock().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts() {
        assert_eq!(allowed_host(""), Some("127.0.0.1"));
        assert_eq!(allowed_host("localhost"), Some("127.0.0.1"));
        assert_eq!(allowed_host("[::1]"), Some("::1"));
        assert_eq!(allowed_host("10.0.0.1"), None);
        assert_eq!(allowed_host("example.com"), None);
    }

    #[tokio::test]
    async fn round_trip_and_eof() {
        let target = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = target.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = target.accept().await.unwrap();
            let mut got = Vec::new();
            s.read_to_end(&mut got).await.unwrap(); // until our half-close
            s.write_all(&got).await.unwrap();
            s.write_all(b"!").await.unwrap();
        });
        let conn = ConnQueue::new(1);
        let (mux, mut out) = TcpMux::new();
        mux.request(
            &conn,
            7,
            "tcp.forward",
            &json!({ "channel": 3, "port": port }),
        );
        let big = vec![b'x'; 300_000];
        mux.data(3, &big).await;
        mux.data(3, b"").await;
        let mut got = Vec::new();
        loop {
            let f = tokio::time::timeout(Duration::from_secs(5), out.recv())
                .await
                .unwrap()
                .unwrap();
            let (k, ch, d) = lb_proto::frame::decode_data(&f).unwrap();
            assert_eq!((k, ch), (KIND_TCP, 3));
            if d.is_empty() {
                break;
            }
            got.extend_from_slice(d);
        }
        assert_eq!(got.len(), big.len() + 1);
        assert_eq!(got.last(), Some(&b'!'));
        let mut items = std::collections::VecDeque::new();
        conn.take(&mut items);
        let ok = items
            .iter()
            .any(|o| matches!(o, crate::conn::Out::Json(s) if s.contains("\"channel\":3")));
        assert!(ok);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(mux.channels(), 0, "both directions ended");
    }

    #[tokio::test]
    async fn refused_and_rejected() {
        let conn = ConnQueue::new(1);
        let (mux, _out) = TcpMux::new();
        // A port nobody listens on. One that was free a moment ago may be another program's by now;
        // the system never hands out this one.
        let port = 1;
        mux.request(
            &conn,
            1,
            "tcp.forward",
            &json!({ "channel": 1, "port": port }),
        );
        mux.request(
            &conn,
            2,
            "tcp.forward",
            &json!({ "channel": 2, "port": 80, "host": "10.0.0.1" }),
        );
        mux.request(&conn, 3, "tcp.forward", &json!({ "port": 80 }));
        tokio::time::sleep(Duration::from_millis(200)).await;
        let mut items = std::collections::VecDeque::new();
        conn.take(&mut items);
        let texts: Vec<String> = items
            .iter()
            .filter_map(|o| match o {
                crate::conn::Out::Json(s) => Some(s.to_string()),
                _ => None,
            })
            .collect();
        assert_eq!(texts.len(), 3, "{texts:?}");
        assert!(texts.iter().all(|t| t.contains("\"error\"")), "{texts:?}");
        assert!(texts.iter().any(|t| t.contains("loopback")));
        assert_eq!(mux.channels(), 0);
    }
}
