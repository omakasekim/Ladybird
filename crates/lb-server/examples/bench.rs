//! Throughput / idle / RSS bench against a running ladybirdd.
//! usage: bench <socket> throughput <file> | idle <n_panes> <seconds>
use lb_proto::frame::{self, FRAME_BINARY, FRAME_JSON};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

struct C {
    s: UnixStream,
    buf: Vec<u8>,
    id: u64,
    /// A snapshot frame arrived: this client fell behind and the server resynced it.
    resynced: bool,
}

impl C {
    fn new(p: &str) -> C {
        C {
            s: UnixStream::connect(p).expect("connect"),
            buf: Vec::new(),
            id: 0,
            resynced: false,
        }
    }
    fn send(&mut self, m: &str, p: Value) -> u64 {
        self.id += 1;
        let mut out = Vec::new();
        frame::encode_frame(
            FRAME_JSON,
            json!({"id": self.id, "method": m, "params": p})
                .to_string()
                .as_bytes(),
            &mut out,
        );
        self.s.write_all(&out).expect("write");
        self.id
    }
    /// Returns (json, binary payload bytes counted)
    fn next(&mut self) -> (Option<Value>, usize) {
        loop {
            if let Some((k, p, used)) = frame::decode_frame(&self.buf).expect("frame") {
                let r = if k == FRAME_JSON {
                    (Some(serde_json::from_slice(p).expect("json")), 0)
                } else if p.first() == Some(&frame::KIND_SNAPSHOT) {
                    self.resynced = true;
                    (None, 0)
                } else {
                    (None, p.len().saturating_sub(5))
                };
                debug_assert!(k == FRAME_JSON || k == FRAME_BINARY);
                self.buf.drain(..used);
                return r;
            }
            let mut tmp = vec![0u8; 1 << 20];
            let n = match self.s.read(&mut tmp) {
                Ok(n) => n,
                // Read timeout (throughput mode): let the caller check for the end.
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    return (None, 0);
                }
                Err(e) => panic!("read: {e}"),
            };
            assert!(n > 0);
            self.buf.extend_from_slice(&tmp[..n]);
        }
    }
    fn call(&mut self, m: &str, p: Value) -> Value {
        let id = self.send(m, p);
        loop {
            if let (Some(v), _) = self.next()
                && v["id"].as_u64() == Some(id)
            {
                return v["result"].clone();
            }
        }
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let sock = &a[1];
    match a[2].as_str() {
        "throughput" => {
            let file = &a[3];
            let size = std::fs::metadata(file).expect("file").len() as usize;
            let mut c = C::new(sock);
            // A pane that waits for a go signal, so we can attach before the output starts.
            let r = c.call(
                "run",
                json!({"command": ["sh", "-c", format!("read x; cat '{file}'")], "label": format!("bench{}", std::process::id())}),
            );
            let id = r["pane"]["id"].as_str().expect("id").to_string();
            c.call(
                "pane.resize",
                json!({"target": id, "cols": 200, "rows": 50}),
            );
            c.call("conn.binary", json!({}));
            c.call("pane.attach", json!({"target": id}));
            std::thread::sleep(Duration::from_millis(300));
            let t = Instant::now();
            c.send("pane.input", json!({"target": id, "data": "\n"}));
            let mut w = C::new(sock);
            let wid = w.send("wait", json!({"target": id, "timeout_s": 600}));
            let waiter = std::thread::spawn(move || {
                loop {
                    if let (Some(v), _) = w.next()
                        && v["id"].as_u64() == Some(wid)
                    {
                        return Instant::now();
                    }
                }
            });
            let mut got = 0usize;
            // Count until the program has exited and we have at least the file's bytes.
            c.s.set_read_timeout(Some(Duration::from_millis(500)))
                .expect("timeout");
            while got < size {
                if c.resynced && waiter.is_finished() {
                    let (_, n) = c.next();
                    got += n;
                    if n == 0 {
                        break;
                    }
                    continue;
                }
                got += c.next().1;
            }
            if c.resynced {
                println!(
                    "note: client fell behind; server dropped queued output and sent a snapshot (resync)"
                );
            }
            let client_done = t.elapsed();
            let exit_at = waiter.join().expect("waiter");
            let pty_done = exit_at.duration_since(t);
            let mb = size as f64 / 1e6;
            println!(
                "throughput: {mb:.0} MB; process done (server consumed) {:.2}s = {:.0} MB/s; client received {got} bytes in {:.2}s = {:.0} MB/s",
                pty_done.as_secs_f64(),
                mb / pty_done.as_secs_f64(),
                client_done.as_secs_f64(),
                mb / client_done.as_secs_f64()
            );
            c.call("pane.close", json!({"target": id}));
        }
        "flood" => {
            // N panes cat the file at once, nobody attached: server-side read + parse only.
            let file = a[3].clone();
            let n: usize = a[4].parse().expect("n");
            let size = std::fs::metadata(&file).expect("file").len() as f64 * n as f64;
            let mut c = C::new(sock);
            let ids: Vec<String> = (0..n)
                .map(|i| {
                    let r = c.call(
                        "run",
                        json!({"command": ["sh", "-c", format!("read x; cat '{file}'")], "label": format!("flood{}-{i}", std::process::id())}),
                    );
                    r["pane"]["id"].as_str().expect("id").to_string()
                })
                .collect();
            std::thread::sleep(Duration::from_millis(300));
            let t = Instant::now();
            for id in &ids {
                c.send("pane.input", json!({"target": id, "data": "\n"}));
            }
            let waits: Vec<_> = ids
                .iter()
                .map(|id| {
                    let mut w = C::new(sock);
                    let id = id.clone();
                    std::thread::spawn(move || {
                        let wid = w.send("wait", json!({"target": id, "timeout_s": 600}));
                        loop {
                            if let (Some(v), _) = w.next()
                                && v["id"].as_u64() == Some(wid)
                            {
                                return;
                            }
                        }
                    })
                })
                .collect();
            for w in waits {
                w.join().expect("wait");
            }
            let s = t.elapsed().as_secs_f64();
            println!(
                "flood: {n} panes x {:.0} MB in {s:.2}s = {:.0} MB/s aggregate",
                size / n as f64 / 1e6,
                size / 1e6 / s
            );
            for id in &ids {
                c.call("pane.close", json!({"target": id}));
            }
        }
        "idle" => {
            let n: usize = a[3].parse().expect("n");
            let mut c = C::new(sock);
            for i in 0..n {
                c.call(
                    "run",
                    json!({"command": ["sh"], "label": format!("idle{i}")}),
                );
            }
            println!("created {n} idle panes");
        }
        _ => eprintln!("unknown mode"),
    }
}
