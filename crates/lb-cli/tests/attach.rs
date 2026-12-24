//! `lb attach` in a slow terminal (a phone's ssh, a far away host) while the pane floods: ctrl+c has
//! to be followed by the prompt within a few seconds, and the screen must be the pane's.
//!
//! `lb` runs on a pseudo-terminal that is read at 100 KB/s, with a terminal behind it that shows what
//! the user would see.
#![cfg(unix)]

mod common;

use common::Server;
use lb_common::standins::{self, StandIns};
use lb_term::Terminal;
use serde_json::{Value, json};
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

#[test]
#[ignore]
fn __serve() {
    common::serve_if_asked()
}

const COLS: u16 = 100;
const ROWS: u16 = 30;
/// Bytes a second.
const RATE: f64 = 100_000.0;
/// Not more than a few seconds, every time.
const SOON: Duration = Duration::from_secs(4);

struct Attached {
    child: Child,
    pty: File,
    term: Terminal,
    read: usize,
    /// When the link is free again.
    free: Instant,
}

impl Attached {
    fn start(mut lb: Command) -> Attached {
        let size = libc::winsize {
            ws_row: ROWS,
            ws_col: COLS,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let (mut master, mut slave) = (-1, -1);
        // SAFETY: both pointers are to live integers, `size` outlives the call, and null means the
        // default name and settings.
        let r = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::from_ref(&size).cast_mut(),
            )
        };
        assert_eq!(r, 0, "openpty: {}", std::io::Error::last_os_error());
        // SAFETY: openpty has just made them, and nobody else has them.
        let (pty, slave) = unsafe { (File::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
        // SAFETY: plain flags on a descriptor of our own.
        let r = unsafe { libc::fcntl(pty.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) };
        assert_eq!(r, 0, "fcntl: {}", std::io::Error::last_os_error());
        let child = lb
            .stdin(slave.try_clone().unwrap())
            .stdout(slave)
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        Attached {
            child,
            pty,
            term: Terminal::new(COLS, ROWS, 1000),
            read: 0,
            free: Instant::now(),
        }
    }

    fn send(&mut self, s: &str) {
        self.pty.write_all(s.as_bytes()).unwrap();
    }

    /// Read for `d`, as fast as the link.
    fn pump(&mut self, d: Duration) {
        let end = Instant::now() + d;
        let mut buf = [0u8; 2048];
        while Instant::now() < end {
            match self.pty.read(&mut buf) {
                Ok(n) if n > 0 => {
                    self.read += n;
                    self.term.feed(&buf[..n]);
                    // After a sleep that took too long (a virtual Mac may take 100 ms for 20) the next reads
                    // make up for it.
                    self.free += Duration::from_secs_f64(n as f64 / RATE);
                    std::thread::sleep(self.free.saturating_duration_since(Instant::now()));
                }
                // Nothing now, or (after `lb` has ended) nothing any more.
                _ => {
                    std::thread::sleep(Duration::from_millis(2));
                    self.free = Instant::now();
                }
            }
        }
    }

    fn until(&mut self, text: &str, most: Duration) -> Option<Duration> {
        let t = Instant::now();
        while t.elapsed() < most {
            self.pump(Duration::from_millis(10));
            if self.term.text(false, None).contains(text) {
                return Some(t.elapsed());
            }
        }
        None
    }
}

impl Drop for Attached {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn attach(mut cmd: Command, pane: &str) -> Attached {
    cmd.args(["attach", pane]);
    let mut a = Attached::start(cmd);
    // It throws away what was typed before it had the terminal, which it then clears.
    let t = Instant::now();
    while a.read == 0 {
        a.pump(Duration::from_millis(10));
        assert!(t.elapsed() < Duration::from_secs(20), "lb wrote nothing");
    }
    a
}

fn floods(name: &str, lb: impl Fn(&Server) -> Command) {
    let srv = Server::start(name);
    let r = srv.call("session.create", json!({ "command": ["sh"] }));
    let pane = r["pane"]["id"].as_str().unwrap().to_string();
    let mut a = attach(lb(&srv), &pane);
    a.send("echo ready-$((1+1))\r");
    a.until("ready-2", Duration::from_secs(20))
        .expect("attached");
    let mut took = Vec::new();
    for k in 0..4 {
        a.send("yes \"$(seq 1 40 | tr '\\n' ' ')\"\r");
        a.pump(Duration::from_millis(3000 + 170 * k));
        a.read = 0;
        a.send("\x03");
        a.send(&format!("echo stopped-{k}-$((1+1))\r"));
        let t = a.until(&format!("stopped-{k}-2"), Duration::from_secs(90));
        eprintln!(
            "{name}, round {k}: the answer after {t:?} and {} bytes",
            a.read
        );
        took.push(t.unwrap_or(Duration::MAX));
        // What the terminal shows is what the pane shows.
        a.pump(Duration::from_millis(700));
        let there = srv.call("pane.capture", json!({ "target": pane }));
        let there = there["text"].as_str().unwrap().trim_end().to_string();
        let here = a.term.text(false, None);
        assert_eq!(here.trim_end(), there, "round {k}");
    }
    assert!(took.iter().all(|t| *t < SOON), "{took:?}");
    // ctrl+\ detaches, and the flood that goes on meanwhile does not matter.
    a.send("yes\r");
    a.pump(Duration::from_secs(1));
    a.send("\x1c");
    let t = Instant::now();
    let status = loop {
        a.pump(Duration::from_millis(20));
        if let Some(s) = a.child.try_wait().unwrap() {
            break s;
        }
        assert!(t.elapsed() < SOON, "still attached");
    };
    assert!(status.success(), "{status}");
}

#[test]
fn the_screen_follows_ctrl_c_out_of_a_flood() {
    floods("attach", Server::lb_cmd);
}

/// The same over a WebSocket, as to another computer.
#[test]
fn the_screen_follows_ctrl_c_out_of_a_flood_over_a_websocket() {
    floods("attachws", |srv| {
        let file = std::fs::read_to_string(srv.home.join("server.json")).unwrap();
        let v: serde_json::Value = serde_json::from_str(&file).unwrap();
        let mut c = srv.lb_cmd();
        c.args(["--server", &format!("ws://127.0.0.1:{}", v["port"])]);
        c.args(["--token", v["token"].as_str().unwrap()]);
        c
    });
}

/// An agent that is typed into a shell here is the pane's agent for everybody, at work and done, put aside with
/// ctrl+z and brought back.
#[test]
fn an_agent_that_is_typed_into_the_shell() {
    let mut srv = Server::prepare("attachagent");
    let its = StandIns::new(&srv.user).unwrap();
    srv.spawn_with(&[("PATH", standins::PATH)]);
    let r = srv.call("session.create", json!({}));
    let pane = r["pane"]["id"].as_str().unwrap().to_string();
    let until = |what: &str, is: &dyn Fn(&Value) -> bool| {
        srv.until(20, what, || Some(srv.pane(&pane)).filter(|p| is(p)))
    };
    let mut a = attach(srv.lb_cmd(), &pane);
    a.send("command -v claude\r");
    let there = its.path("claude");
    a.until(there.to_str().unwrap(), Duration::from_secs(20))
        .expect("the stand-in");
    a.send("claude\r");
    until("known and at rest", &|p| {
        p["agent"] == "claude" && p["status"]["state"] == "done"
    });
    a.until("in claude", SOON).expect("its first words");
    a.send("one\r");
    until("at work", &|p| p["status"]["state"] == "working");
    until("done", &|p| p["status"]["state"] == "done");
    a.until("claude finished one", SOON)
        .expect("its last words");
    a.send("\x1a");
    until("a shell", &|p| {
        p["agent"].is_null() && p["status"]["state"] == "idle"
    });
    a.send("fg\r");
    until("back", &|p| p["agent"] == "claude");
    a.send("/exit\r");
    until("a shell again", &|p| p["agent"].is_null());
}
