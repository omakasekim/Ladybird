//! Test harness: a ladybirdd in a temp LADYBIRD_HOME and a tiny blocking socket client.
#![allow(dead_code)]

use base64::Engine;
use lb_common::testdir;
use lb_proto::frame::{self, FRAME_BINARY, FRAME_JSON};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

/// Reads like `from.read`, but goes on when a signal came in between. A socket with a time limit is not restarted by the
/// system itself then, so a test that takes such an error for an end fails now and then on a busy computer.
pub fn read_on(from: &mut impl Read, buf: &mut [u8]) -> std::io::Result<usize> {
    loop {
        match from.read(buf) {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            read => return read,
        }
    }
}

/// The next message of a WebSocket, in the same way.
#[cfg(feature = "web")]
pub fn message<S: Read + Write>(
    ws: &mut tungstenite::WebSocket<S>,
) -> tungstenite::Result<tungstenite::Message> {
    loop {
        match ws.read() {
            Err(tungstenite::Error::Io(e)) if e.kind() == std::io::ErrorKind::Interrupted => {}
            read => return read,
        }
    }
}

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
        let dir = testdir::short_root().join(format!(
            "lbt-{}-{}-{}",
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
        testdir::remove(&self.dir);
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
        Self::start_env(home, extra, &[])
    }
    /// `None` removes a variable the test runner may have.
    pub fn start_env(home: &Home, extra: &[&str], env: &[(&str, Option<&str>)]) -> Server {
        let bin = Path::new(env!("CARGO_BIN_EXE_ladybirdd"));
        Self::start_bin(bin, home, extra, env)
    }
    /// The `ladybirdd` of another version.
    pub fn start_bin(
        bin: &Path,
        home: &Home,
        extra: &[&str],
        env: &[(&str, Option<&str>)],
    ) -> Server {
        let _ = std::fs::remove_file(home.dir.join("server.json"));
        let mut cmd = Command::new(bin);
        cmd.args(["--home", home.dir.to_str().unwrap(), "--port", "0"])
            .args(extra)
            .env("HOME", home.dir.join("user"))
            // The shells read the files of this home, wherever those of the user are.
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("ZDOTDIR")
            .env("SHELL", "/bin/zsh")
            .env("LADYBIRD_NO_OSASCRIPT", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit());
        for (k, v) in env {
            match v {
                Some(v) => cmd.env(k, v),
                None => cmd.env_remove(k),
            };
        }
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

/// Stops the server of a home, whatever process that is by now.
#[cfg(unix)]
pub struct Stray(PathBuf);

#[cfg(unix)]
impl Stray {
    pub fn of(home: &Home) -> Stray {
        Stray(home.dir.clone())
    }

    /// The process that the home names, if it is still a server of this home. A server that was killed leaves its
    /// number behind, and somebody else's program may have that by now.
    fn pid(&self) -> Option<libc::pid_t> {
        let b = std::fs::read(self.0.join("server.json")).ok()?;
        let v = serde_json::from_slice::<Value>(&b).ok()?;
        let pid = libc::pid_t::try_from(v["pid"].as_u64()?).ok()?;
        let dir = self.0.to_str()?.as_bytes();
        let args = arguments(pid)?;
        (pid > 1 && args.split(|b| *b == 0).any(|a| a == dir)).then_some(pid)
    }
}

#[cfg(unix)]
impl Drop for Stray {
    fn drop(&mut self) {
        for signal in [libc::SIGTERM, libc::SIGKILL] {
            let t = Instant::now();
            let Some(pid) = self.pid() else { return };
            // SAFETY: kill(2) takes no pointers. It was a server of this test's own home a moment ago.
            unsafe { libc::kill(pid, signal) };
            while self.pid().is_some() && t.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

/// What a process was started with, each part ending with NUL. `None` when it is gone.
#[cfg(target_os = "macos")]
fn arguments(pid: libc::pid_t) -> Option<Vec<u8>> {
    let mut name = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    // The most that a program can be started with.
    let mut buf = vec![0u8; 1 << 20];
    let mut len = buf.len();
    let out = buf.as_mut_ptr().cast();
    // SAFETY: `name` has three numbers, and the call writes at most `len` bytes to the buffer.
    let r = unsafe { libc::sysctl(name.as_mut_ptr(), 3, out, &mut len, std::ptr::null_mut(), 0) };
    buf.truncate(len);
    (r == 0).then_some(buf)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn arguments(pid: libc::pid_t) -> Option<Vec<u8>> {
    std::fs::read(format!("/proc/{pid}/cmdline")).ok()
}

/// Whether there is such a process, also one that has ended and that nobody has waited for.
#[cfg(unix)]
pub fn alive(pid: u32) -> bool {
    // SAFETY: signal 0 only asks.
    unsafe { libc::kill(pid as i32, 0) == 0 }
}

/// Threads and resident memory, asked of the system itself: `ps` is setuid on macOS and does not
/// start inside a sandbox.
#[cfg(target_os = "macos")]
pub fn task_info(pid: u32) -> libc::proc_taskinfo {
    let mut info = std::mem::MaybeUninit::<libc::proc_taskinfo>::zeroed();
    let size = std::mem::size_of::<libc::proc_taskinfo>() as i32;
    // SAFETY: the struct belongs to the flavour asked for, its size is passed along, and zero
    // bytes are a valid value.
    unsafe {
        let n = libc::proc_pidinfo(
            pid as i32,
            libc::PROC_PIDTASKINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        );
        assert_eq!(n, size, "proc_pidinfo: no such process");
        info.assume_init()
    }
}

#[cfg(target_os = "macos")]
pub fn rss_kb(pid: u32) -> u64 {
    task_info(pid).pti_resident_size / 1024
}

#[cfg(target_os = "linux")]
pub fn rss_kb(pid: u32) -> u64 {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    status
        .lines()
        .find_map(|l| l.strip_prefix("VmRSS:"))
        .and_then(|l| l.trim().strip_suffix("kB"))
        .and_then(|n| n.trim().parse().ok())
        .expect("VmRSS")
}

/// Descriptors the process has open.
#[cfg(target_os = "macos")]
pub fn open_files(pid: u32) -> usize {
    // SAFETY: no buffer asks for the size it would need, as the call documents.
    let room = unsafe {
        libc::proc_pidinfo(
            pid as i32,
            libc::PROC_PIDLISTFDS,
            0,
            std::ptr::null_mut(),
            0,
        )
    };
    assert!(room > 0, "proc_pidinfo: no such process");
    let mut buf = vec![0u8; room as usize];
    // SAFETY: the buffer has the size passed along.
    let n = unsafe {
        libc::proc_pidinfo(
            pid as i32,
            libc::PROC_PIDLISTFDS,
            0,
            buf.as_mut_ptr().cast(),
            room,
        )
    };
    n.max(0) as usize / std::mem::size_of::<libc::proc_fdinfo>()
}

#[cfg(target_os = "linux")]
pub fn open_files(pid: u32) -> usize {
    std::fs::read_dir(format!("/proc/{pid}/fd"))
        .unwrap()
        .count()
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
            let n = match self.s.read(&mut tmp) {
                // Linux does that to a read with a time limit when a child of this process ends.
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                n => n.expect("read"),
            };
            assert!(n > 0, "server closed connection");
            self.buf.extend_from_slice(&tmp[..n]);
        }
    }

    /// The next frame, or `None` when nothing arrives within the socket's read timeout.
    pub fn try_read_frame(&mut self) -> Option<Frame> {
        let mut tmp = [0u8; 65536];
        loop {
            if frame::decode_frame(&self.buf).unwrap().is_some() {
                return Some(self.read_frame());
            }
            match self.s.read(&mut tmp) {
                Ok(0) => panic!("server closed connection"),
                Ok(n) => self.buf.extend_from_slice(&tmp[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return None,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => panic!("read: {e}"),
            }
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
