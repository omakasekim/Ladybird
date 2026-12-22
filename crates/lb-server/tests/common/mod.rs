//! Test harness: a ladybirdd in a temp LADYBIRD_HOME and a tiny blocking socket client.
#![allow(dead_code)]

use base64::Engine;
use lb_proto::frame::{self, FRAME_BINARY, FRAME_JSON};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

pub fn b64(d: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(d)
}
pub fn unb64(s: &str) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode(s).unwrap()
}

static N: AtomicU32 = AtomicU32::new(0);

pub struct Home {
    pub dir: PathBuf,
}

impl Home {
    pub fn new(name: &str) -> Home {
        // Short path: Unix socket paths are limited to ~104 bytes.
        let dir = PathBuf::from(format!(
            "/tmp/lbt-{}-{}-{}",
            name,
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("user")).unwrap();
        Home { dir }
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

pub struct Server {
    pub child: Option<Child>,
    pub home: PathBuf,
}

impl Server {
    pub fn start(home: &Home) -> Server {
        Self::start_args(home, &[])
    }
    pub fn start_args(home: &Home, extra: &[&str]) -> Server {
        let _ = std::fs::remove_file(home.dir.join("server.json"));
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ladybirdd"));
        cmd.args(["--home", home.dir.to_str().unwrap(), "--port", "0"])
            .args(extra)
            .env("HOME", home.dir.join("user"))
            .env("SHELL", "/bin/zsh")
            .env("LADYBIRD_NO_OSASCRIPT", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit());
        let child = cmd.spawn().unwrap();
        let t = Instant::now();
        while !home.dir.join("server.json").exists() {
            assert!(
                t.elapsed() < Duration::from_secs(10),
                "server did not start"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        Server {
            child: Some(child),
            home: home.dir.clone(),
        }
    }

    pub fn pid(&self) -> u32 {
        self.child.as_ref().unwrap().id()
    }

    pub fn info(&self) -> Value {
        serde_json::from_slice(&std::fs::read(self.home.join("server.json")).unwrap()).unwrap()
    }

    pub fn client(&self) -> Client {
        Client::connect(&self.home.join("ladybird.sock"))
    }

    /// Graceful stop via server.stop; waits for exit.
    pub fn stop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ =
                Client::connect(&self.home.join("ladybird.sock")).call("server.stop", json!({}));
            let t = Instant::now();
            loop {
                if c.try_wait().unwrap().is_some() {
                    break;
                }
                if t.elapsed() > Duration::from_secs(10) {
                    let _ = c.kill();
                    let _ = c.wait();
                    panic!("server did not stop");
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }

    pub fn kill9(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    /// Resident set size in KiB.
    pub fn rss_kb(&self) -> u64 {
        rss_kb(self.pid())
    }
}

pub fn rss_kb(pid: u32) -> u64 {
    let out = Command::new("ps")
        .args(["-o", "rss=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse()
        .unwrap_or(0)
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            // SIGTERM for a graceful exit, then make sure.
            let _ = Command::new("kill").arg(c.id().to_string()).status();
            let t = Instant::now();
            while t.elapsed() < Duration::from_secs(5) {
                if let Ok(Some(_)) = c.try_wait() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

pub enum Frame {
    Json(Value),
    Bin(Vec<u8>),
}

pub struct Client {
    pub s: UnixStream,
    buf: Vec<u8>,
    next: u64,
    pub backlog: VecDeque<Frame>,
}

impl Client {
    pub fn connect(path: &Path) -> Client {
        let s = UnixStream::connect(path).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
        Client {
            s,
            buf: Vec::new(),
            next: 0,
            backlog: VecDeque::new(),
        }
    }

    pub fn send_json(&mut self, v: &Value) {
        let mut out = Vec::new();
        frame::encode_frame(FRAME_JSON, v.to_string().as_bytes(), &mut out);
        self.s.write_all(&out).unwrap();
    }

    pub fn send_input(&mut self, pane: u32, data: &[u8]) {
        let mut p = Vec::new();
        frame::encode_data(frame::KIND_INPUT, pane, data, &mut p);
        let mut out = Vec::new();
        frame::encode_frame(FRAME_BINARY, &p, &mut out);
        self.s.write_all(&out).unwrap();
    }

    /// Flow-control credit (binary kind 5).
    pub fn send_ack(&mut self, pane: u32, bytes: u32) {
        let mut p = Vec::new();
        frame::encode_ack(pane, bytes, &mut p);
        let mut out = Vec::new();
        frame::encode_frame(FRAME_BINARY, &p, &mut out);
        self.s.write_all(&out).unwrap();
    }

    pub fn buf_extend(&mut self, b: &[u8]) {
        self.buf.extend_from_slice(b);
    }

    /// The next complete frame already read (backlog first), without reading the socket.
    pub fn next_buffered(&mut self) -> Option<Frame> {
        if let Some(f) = self.backlog.pop_front() {
            return Some(f);
        }
        let (k, p, used) = frame::decode_frame(&self.buf).unwrap()?;
        let f = if k == FRAME_JSON {
            Frame::Json(serde_json::from_slice(p).unwrap())
        } else {
            Frame::Bin(p.to_vec())
        };
        self.buf.drain(..used);
        Some(f)
    }

    pub fn read_frame(&mut self) -> Frame {
        loop {
            if let Some((k, p, used)) = frame::decode_frame(&self.buf).unwrap() {
                let f = if k == FRAME_JSON {
                    Frame::Json(serde_json::from_slice(p).unwrap())
                } else {
                    Frame::Bin(p.to_vec())
                };
                self.buf.drain(..used);
                return f;
            }
            let mut tmp = [0u8; 65536];
            let n = self.s.read(&mut tmp).expect("read");
            assert!(n > 0, "server closed connection");
            self.buf.extend_from_slice(&tmp[..n]);
        }
    }

    pub fn call_raw(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let id = self.next;
        self.send_json(&json!({ "id": id, "method": method, "params": params }));
        loop {
            match self.read_frame() {
                Frame::Json(v) if v.get("id").and_then(Value::as_u64) == Some(id) => return v,
                other => self.backlog.push_back(other),
            }
        }
    }

    pub fn call(&mut self, method: &str, params: Value) -> Value {
        let v = self.call_raw(method, params);
        assert!(v.get("error").is_none(), "{method} failed: {v}");
        v["result"].clone()
    }

    /// Poll `pane.capture` until it contains `needle`.
    pub fn wait_text(&mut self, target: &str, needle: &str, secs: u64) -> String {
        let t = Instant::now();
        loop {
            let text = self.call(
                "pane.capture",
                json!({ "target": target, "scrollback": true }),
            )["text"]
                .as_str()
                .unwrap()
                .to_string();
            if text.contains(needle) {
                return text;
            }
            assert!(
                t.elapsed() < Duration::from_secs(secs),
                "timeout waiting for {needle:?} in {target}; got:\n{text}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}
