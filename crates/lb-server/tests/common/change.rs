//! Another server program takes over: what the tests of that have in common.
#![allow(dead_code)]

use crate::common::{Client, Frame, Home, Server, unb64};
use lb_proto::frame::{self, KIND_OUTPUT, KIND_SNAPSHOT};
use lb_term::Terminal;
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

pub const BIN: &str = env!("CARGO_BIN_EXE_ladybirdd");

/// A computer with more to do than it can may keep the server busy for so long that it refuses and says to try again,
/// which is what this does.
pub fn restart(c: &mut Client) -> Value {
    let t = std::time::Instant::now();
    loop {
        let v = c.call_raw("server.restart", json!({}));
        let why = v["error"]["message"].as_str().unwrap_or_default();
        if why.contains("the server is busy") && t.elapsed().as_secs() < 30 {
            continue;
        }
        let done = &v["result"];
        assert_eq!(done["version"], lb_proto::VERSION, "{v}");
        return done.clone();
    }
}

pub fn refused(c: &mut Client, params: Value) -> String {
    let v = c.call_raw("server.restart", params);
    let e = &v["error"]["message"];
    e.as_str().unwrap_or_else(|| panic!("{v}")).to_string()
}

/// A program in a new tab; its pane.
pub fn run(c: &mut Client, command: &str) -> String {
    let r = c.call("run", json!({ "command": ["/bin/sh", "-c", command] }));
    r["pane"]["id"].as_str().unwrap().to_string()
}

pub fn num(pane: &str) -> u32 {
    pane[1..].parse().unwrap()
}

pub fn text(c: &mut Client, pane: &str) -> String {
    let p = json!({ "target": pane, "scrollback": true });
    c.call("pane.capture", p)["text"]
        .as_str()
        .unwrap()
        .to_string()
}

pub fn until(what: &str, secs: u64, mut ok: impl FnMut() -> bool) {
    let t = Instant::now();
    while !ok() {
        assert!(t.elapsed() < Duration::from_secs(secs), "timeout: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The numbers in the lines `n<number>` of a text, which must follow each other: the first and the last. The program
/// may be in the middle of printing one: that does not count.
pub fn numbers(text: &str) -> (u64, u64) {
    let mut all: Vec<u64> = text
        .lines()
        .filter_map(|l| l.trim_end().strip_prefix('n')?.parse().ok())
        .collect();
    if let [.., before, last] = all[..]
        && last <= before
        && (before + 1).to_string().starts_with(&last.to_string())
    {
        all.pop();
    }
    for w in all.windows(2) {
        assert_eq!(w[0] + 1, w[1], "of {} to {}", all[0], all[all.len() - 1]);
    }
    (all[0], all[all.len() - 1])
}

/// Prints `n1`, `n2` and so on, with `pause` in between, and at the end `end<number>`, when there is a file.
pub fn counts(pause: &str, stop: &Path) -> String {
    format!(
        "i=0; while [ ! -e {} ]; do i=$((i+1)); echo n$i; {pause}; done; echo end$i; read x",
        stop.display()
    )
}

/// Wait until a program with [`counts`] has printed everything: the first number that is still there, and the last.
pub fn counted(c: &mut Client, pane: &str) -> (u64, u64) {
    let mut found = (0, 0);
    until("the end of the numbers", 60, || {
        let all = text(c, pane);
        let Some((before, end)) = all.trim_end().rsplit_once("end") else {
            return false;
        };
        found = numbers(before);
        end.parse() == Ok(found.1)
    });
    found
}

pub fn script(home: &Home, name: &str, text: &str) -> PathBuf {
    let p = home.dir.join(name);
    std::fs::write(&p, format!("#!/bin/sh\n{text}\n")).unwrap();
    std::fs::set_permissions(&p, PermissionsExt::from_mode(0o700)).unwrap();
    p
}

/// The processes that `pid` has started, also those that have ended and that it has not waited for (`pgrep`
/// shows none of these on macOS).
#[cfg(target_os = "macos")]
pub fn children(pid: u32) -> Vec<u32> {
    /// `<libproc.h>`: processes by their parent.
    const BY_PARENT: u32 = 6;
    let mut pids: Vec<libc::pid_t> = vec![0; 4096];
    let size = (pids.len() * size_of::<libc::pid_t>()) as libc::c_int;
    // SAFETY: the call writes at most `size` bytes to the buffer, which has as many.
    let n = unsafe { libc::proc_listpids(BY_PARENT, pid, pids.as_mut_ptr().cast(), size) };
    pids.truncate(usize::try_from(n).unwrap() / size_of::<libc::pid_t>());
    pids.into_iter().map(|p| p as u32).collect()
}

/// As above: in `/proc/<pid>/stat` the parent is the second field after the name, which is in brackets.
#[cfg(target_os = "linux")]
pub fn children(pid: u32) -> Vec<u32> {
    let parent = |p: u32| -> Option<u32> {
        let s = std::fs::read_to_string(format!("/proc/{p}/stat")).ok()?;
        s.rsplit(')')
            .next()?
            .split_whitespace()
            .nth(1)?
            .parse()
            .ok()
    };
    let all = std::fs::read_dir("/proc").unwrap().flatten();
    let pids = all.filter_map(|e| e.file_name().to_str()?.parse().ok());
    pids.filter(|p| parent(*p) == Some(pid)).collect()
}

/// A git repository with one commit, for a fleet.
pub fn repo(home: &Home) -> PathBuf {
    let repo = home.dir.join("repo");
    std::fs::create_dir(&repo).unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["commit", "-q", "--allow-empty", "-m", "first"],
    ] {
        let mut git = Command::new("git");
        git.arg("-C")
            .arg(&repo)
            .env("GIT_CONFIG_GLOBAL", "/dev/null");
        git.args(["-c", "user.name=T", "-c", "user.email=t@example.invalid"]);
        assert!(git.args(args).status().unwrap().success(), "git {args:?}");
    }
    repo
}

/// A client that shows a pane, and what it got for that.
pub struct Window {
    pub c: Client,
    pub pane: String,
    pub term: Terminal,
    /// Output, without the snapshots.
    pub seen: Vec<u8>,
    /// How often it had to draw the pane anew.
    pub anew: u32,
    pub acks: bool,
    /// It has got output in binary frames, and wants nothing else from then on.
    pub binary: bool,
}

impl Window {
    pub fn open(c: Client, pane: &str) -> Window {
        Window::with(c, pane, None)
    }

    /// `flow`: it says what it has read, and gets no more than so many bytes before that.
    pub fn with(mut c: Client, pane: &str, flow: Option<u32>) -> Window {
        if let Some(window) = flow {
            c.call("conn.flow", json!({ "window": window }));
        }
        let r = c.call("pane.attach", json!({ "target": pane }));
        let size = |k: &str| r["pane"][k].as_u64().unwrap() as u16;
        let mut term = Terminal::new(size("cols"), size("rows"), 10_000);
        let snapshot = r["snapshot_b64"].as_str().unwrap();
        term.feed_snapshot(&unb64(snapshot));
        if flow.is_some() {
            c.send_ack(num(pane), snapshot.len() as u32);
        }
        Window {
            c,
            pane: pane.into(),
            term,
            seen: Vec::new(),
            anew: 0,
            acks: flow.is_some(),
            binary: false,
        }
    }

    /// Read until the pane has printed `end`.
    pub fn until(&mut self, end: &str) -> &str {
        let quiet = Duration::from_secs(5);
        self.c.s.set_read_timeout(Some(quiet)).unwrap();
        loop {
            let f = match self.c.backlog.pop_front() {
                Some(f) => f,
                None => self.c.try_read_frame().unwrap_or_else(|| {
                    let seen = String::from_utf8_lossy(&self.seen);
                    let from = seen.len().saturating_sub(2000);
                    let last = seen.get(from..).unwrap_or(&seen);
                    let (anew, text) = (self.anew, self.text());
                    panic!("no {end:?} in {last:?}, drawn anew {anew} times, on the screen: {text}")
                }),
            };
            let (kind, data) = match f {
                Frame::Bin(b) => {
                    let (kind, _, data) = frame::decode_data(&b).unwrap();
                    self.binary = true;
                    (kind, data.to_vec())
                }
                Frame::Json(v) => {
                    let of = |k: &str| v["data"][k].as_str().map(unb64);
                    let output = (of("data_b64"), of("snapshot_b64"));
                    assert!(!self.binary || output == (None, None), "{v}");
                    match output {
                        (Some(d), _) => (KIND_OUTPUT, d),
                        (_, Some(d)) => (KIND_SNAPSHOT, d),
                        _ => continue,
                    }
                }
            };
            if self.acks {
                self.c.send_ack(num(&self.pane), data.len() as u32);
            }
            let there = if kind == KIND_SNAPSHOT {
                self.anew += 1;
                self.term.reset();
                self.term.feed_snapshot(&data);
                self.text().contains(end)
            } else {
                let before = self.seen.len().saturating_sub(end.len());
                self.term.feed(&data);
                self.seen.extend_from_slice(&data);
                String::from_utf8_lossy(&self.seen[before..]).contains(end)
            };
            if there {
                return std::str::from_utf8(&self.seen).unwrap();
            }
        }
    }

    pub fn text(&self) -> String {
        self.term.text(true, None)
    }
}

/// One that gets output in binary frames, as windows do.
pub fn window(srv: &Server, pane: &str) -> Window {
    let mut c = srv.client();
    c.call("conn.binary", json!({}));
    Window::open(c, pane)
}
