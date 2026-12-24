//! Faults a server meets in real life: a full disk at start and later, damaged files in the home,
//! programs that are gone, no file descriptors left. The rule in every case: nothing the user has
//! is lost, the server keeps running, and it says what is wrong.
//!
//! A full disk is injected with `RLIMIT_FSIZE` (every write past the limit fails with EFBIG once
//! SIGXFSZ is ignored) or by putting a directory where a file has to go. Both work without root
//! and never touch a real disk's free space.
#![cfg(unix)]

mod common;

use common::{Client, Frame, Home, Server};
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

// The resource type is i32 on macOS and u32 on Linux.
#[allow(clippy::unnecessary_cast)]
const FSIZE: i32 = libc::RLIMIT_FSIZE as i32;
#[allow(clippy::unnecessary_cast)]
const NOFILE: i32 = libc::RLIMIT_NOFILE as i32;

/// Start a server with extra environment and resource limits; waits for its socket, not for
/// `server.json` (which a full disk keeps it from writing).
fn start(home: &Home, env: &[(&str, &str)], limits: &[(i32, u64)]) -> Server {
    let both: Vec<_> = limits.iter().map(|&(what, n)| (what, n, n)).collect();
    start_soft(home, env, &both)
}

/// [`start`] with separate soft and hard limits.
fn start_soft(home: &Home, env: &[(&str, &str)], limits: &[(i32, u64, u64)]) -> Server {
    let sock = home.dir.join("ladybird.sock");
    let _ = std::fs::remove_file(&sock);
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(home.dir.join("stderr.log"))
        .unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ladybirdd"));
    cmd.args(["--home", home.dir.to_str().unwrap(), "--port", "0"])
        .env("HOME", home.dir.join("user"))
        .env("SHELL", "/bin/sh")
        .env("LADYBIRD_NO_OSASCRIPT", "1")
        .envs(env.iter().copied())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log);
    let limits = limits.to_vec();
    // SAFETY: only async-signal-safe calls (signal, setrlimit) between fork and exec.
    unsafe {
        cmd.pre_exec(move || {
            libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
            for (what, soft, hard) in &limits {
                let l = libc::rlimit {
                    rlim_cur: *soft as libc::rlim_t,
                    rlim_max: *hard as libc::rlim_t,
                };
                if libc::setrlimit(*what as _, &l) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn().unwrap();
    let t = Instant::now();
    while std::os::unix::net::UnixStream::connect(&sock).is_err() {
        if let Some(st) = child.try_wait().unwrap() {
            let log = std::fs::read_to_string(home.dir.join("stderr.log")).unwrap_or_default();
            panic!("the server ended with {st}; stderr:\n{log}");
        }
        assert!(
            t.elapsed() < Duration::from_secs(20),
            "server did not start"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    Server {
        child: Some(child),
        home: home.dir.clone(),
    }
}

fn names(c: &mut Client) -> Vec<String> {
    c.call("state.get", json!({}))["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap().to_string())
        .collect()
}

fn save_error(c: &mut Client) -> Option<String> {
    c.call("server.info", json!({}))["save_error"]
        .as_str()
        .map(String::from)
}

fn until(what: &str, secs: u64, mut ok: impl FnMut() -> bool) {
    let t = Instant::now();
    while !ok() {
        assert!(t.elapsed() < Duration::from_secs(secs), "timeout: {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The next `notify` event whose title is `title`; returns its body.
fn notice(c: &mut Client, title: &str) -> String {
    let t = Instant::now();
    loop {
        let f = match c.backlog.pop_front() {
            Some(f) => f,
            None => c.read_frame(),
        };
        if let Frame::Json(v) = f
            && v["event"] == "notify"
            && v["data"]["title"] == title
        {
            return v["data"]["body"].as_str().unwrap().to_string();
        }
        assert!(
            t.elapsed() < Duration::from_secs(30),
            "no {title:?} notice arrived"
        );
    }
}

fn subscribe(s: &Server) -> Client {
    let mut c = s.client();
    c.call("events.subscribe", json!({ "events": ["notify"] }));
    c
}

#[test]
fn starts_on_a_full_disk_and_keeps_the_saved_state() {
    let h = Home::new("full0");
    let mut s = start(&h, &[], &[]);
    let mut c = s.client();
    for n in ["one", "two"] {
        c.call("session.create", json!({ "name": n }));
    }
    drop(c);
    s.stop();
    let before = std::fs::read(h.dir.join("state.json")).unwrap();

    let mut s = start(&h, &[], &[(FSIZE, 0)]);
    let mut c = s.client();
    let got = names(&mut c);
    assert!(
        got.contains(&"one".into()) && got.contains(&"two".into()),
        "{got:?}"
    );
    let e = save_error(&mut c).expect("server.info says that saving fails");
    assert!(e.contains("server.json"), "{e}");
    // The server started with nobody listening; the first client still hears about it.
    let body = notice(&mut subscribe(&s), "Ladybird cannot save");
    assert!(body.contains(h.dir.to_str().unwrap()), "{body}");
    s.kill9();
    assert_eq!(std::fs::read(h.dir.join("state.json")).unwrap(), before);

    // With room again everything is there.
    let mut s = start(&h, &[], &[]);
    let mut c = s.client();
    assert_eq!(names(&mut c), got);
    assert_eq!(save_error(&mut c), None);
    s.stop();
}

#[test]
fn a_failed_save_is_reported_and_retried_until_it_works() {
    let h = Home::new("retry");
    // Every commit is a compaction, so every commit has to replace state.json.
    let env = [("LADYBIRD_JOURNAL_COMPACT_BYTES", "1")];
    let mut s = start(&h, &env, &[]);
    let mut c = s.client();
    c.call("session.create", json!({ "name": "before" }));
    let state = h.dir.join("state.json");
    until("the first save", 10, || state.is_file());
    let mut ev = subscribe(&s);

    // The fault: a directory where state.json has to go.
    // The server may be saving at this moment and put the file back in between.
    until("the directory", 10, || {
        let _ = std::fs::rename(&state, h.dir.join("state.keep"));
        std::fs::create_dir(&state).is_ok()
    });
    std::fs::write(state.join("x"), "").unwrap();
    c.call("session.create", json!({ "name": "during" }));
    let body = notice(&mut ev, "Ladybird cannot save");
    assert!(body.contains("layout"), "{body}");
    until("save_error", 10, || save_error(&mut c).is_some());

    // The fault goes away. No further change: the server has to retry by itself.
    std::fs::remove_dir_all(&state).unwrap();
    notice(&mut ev, "Ladybird is saving again");
    assert_eq!(save_error(&mut c), None);
    s.kill9();

    let s = start(&h, &env, &[]);
    let got = names(&mut s.client());
    assert!(
        got.contains(&"before".into()) && got.contains(&"during".into()),
        "an acknowledged change was lost: {got:?}"
    );
}

#[test]
fn a_damaged_snapshot_falls_back_to_its_copy() {
    let h = Home::new("damaged");
    // The first run of a new home already has a copy, and the journal continues it.
    let mut s = start(&h, &[], &[]);
    s.client()
        .call("session.create", json!({ "name": "precious" }));
    s.client()
        .call("session.create", json!({ "name": "later" }));
    s.kill9();

    let state = h.dir.join("state.json");
    let whole = std::fs::read(&state).unwrap();
    for (i, broken) in [
        whole[..whole.len() / 2].to_vec(),
        vec![0u8; whole.len()],
        Vec::new(),
    ]
    .into_iter()
    .enumerate()
    {
        std::fs::write(&state, &broken).unwrap();
        let mut s = start(&h, &[], &[]);
        let got = names(&mut s.client());
        for name in ["precious", "later"] {
            assert!(got.contains(&name.into()), "case {i}: {got:?}");
        }
        let body = notice(&mut subscribe(&s), "Ladybird recovered your sessions");
        assert!(body.contains("state.json.bad"), "{body}");
        s.stop();
        // Every damaged file is kept, not only the last one.
        let name = match i {
            0 => "state.json.bad".to_string(),
            i => format!("state.json.bad.{i}"),
        };
        assert_eq!(std::fs::read(h.dir.join(&name)).unwrap(), broken, "{name}");
    }
}

#[test]
fn starting_empty_keeps_the_old_sessions_in_a_file() {
    let h = Home::new("empty");
    let mut s = start(&h, &[], &[]);
    s.client().call("session.create", json!({ "name": "old" }));
    s.stop();
    let mut s = Server::start_args(&h, &["--no-restore"]);
    let mut c = s.client();
    assert!(!names(&mut c).contains(&"old".into()));
    c.call("session.create", json!({ "name": "new" }));
    s.stop();
    let old = std::fs::read_to_string(h.dir.join("state.json.old")).unwrap();
    assert!(old.contains("\"old\""));
}

#[test]
fn a_newer_state_file_is_kept_for_the_way_back() {
    let h = Home::new("newer");
    let mut s = start(&h, &[], &[]);
    s.client().call("session.create", json!({ "name": "x" }));
    s.stop();
    let state = h.dir.join("state.json");
    let mut v: Value = serde_json::from_slice(&std::fs::read(&state).unwrap()).unwrap();
    v["schema"] = json!(99);
    v["from_the_future"] = json!({ "a": 1 });
    std::fs::write(&state, v.to_string()).unwrap();
    let mut s = start(&h, &[], &[]);
    assert!(names(&mut s.client()).contains(&"x".into()));
    let body = notice(&mut subscribe(&s), "Older Ladybird server");
    assert!(body.contains("state.json.v99"), "{body}");
    s.stop();
    let kept: Value =
        serde_json::from_slice(&std::fs::read(h.dir.join("state.json.v99")).unwrap()).unwrap();
    assert_eq!(kept, v);
}

fn script(path: &Path) {
    std::fs::write(path, "#!/bin/sh\nexec /bin/sh \"$@\"\n").unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn a_pane_whose_shell_is_gone_survives_a_restart() {
    let h = Home::new("noshell");
    let shell = h.dir.join("user/oldshell");
    script(&shell);
    let shell = shell.to_str().unwrap();
    let mut s = start(&h, &[("SHELL", shell)], &[]);
    let mut c = s.client();
    c.call("session.create", json!({ "name": "work" }));
    let st = c.call("state.get", json!({}));
    let mut ids: Vec<String> = st["panes"].as_object().unwrap().keys().cloned().collect();
    ids.sort();
    let id = ids.last().unwrap().clone();
    c.call("pane.label", json!({ "target": id, "label": "mine" }));
    s.stop();
    std::fs::remove_file(shell).unwrap();

    // No shell at all: the panes stay, with the reason in them, and nothing is forgotten.
    let mut s = start(&h, &[("SHELL", shell)], &[]);
    let mut c = s.client();
    let st = c.call("state.get", json!({}));
    let mut now: Vec<String> = st["panes"].as_object().unwrap().keys().cloned().collect();
    now.sort();
    assert_eq!(now, ids, "a pane that cannot start must stay in the layout");
    assert_eq!(st["panes"][&id]["label"], "mine");
    assert_eq!(st["panes"][&id]["status"]["state"], "failed");
    c.wait_text(&id, "could not start", 10);
    // The shell is back: the pane starts again in place.
    script(Path::new(shell));
    c.call("pane.restart", json!({ "target": id }));
    c.call(
        "pane.input",
        json!({ "target": id, "data": "echo ba''ck\r" }),
    );
    c.wait_text(&id, "back", 10);
    std::fs::remove_file(shell).unwrap();
    s.stop();

    // A working default shell takes over.
    let mut s = start(&h, &[], &[]);
    let mut c = s.client();
    let st = c.call("state.get", json!({}));
    assert_eq!(st["panes"][&id]["label"], "mine");
    assert_eq!(st["panes"][&id]["command"][0], "/bin/sh");
    c.call(
        "pane.input",
        json!({ "target": id, "data": "echo al''ive\r" }),
    );
    c.wait_text(&id, "alive", 10);
    s.stop();
}

#[test]
fn a_damaged_history_is_set_aside() {
    let h = Home::new("histbad");
    let garbage = vec![0x5au8; 8192];
    std::fs::write(h.dir.join("history.db"), &garbage).unwrap();
    let mut s = start(&h, &[], &[]);
    let r = s.client().call_raw("history.search", json!({}));
    assert!(r.get("error").is_none(), "history works again: {r}");
    let body = notice(&mut subscribe(&s), "Command history was damaged");
    assert!(body.contains("history.db.bad"), "{body}");
    s.stop();
    assert_eq!(
        std::fs::read(h.dir.join("history.db.bad")).unwrap(),
        garbage
    );
}

#[test]
fn history_that_cannot_be_opened_comes_back_by_itself() {
    let h = Home::new("histwait");
    let db = h.dir.join("history.db");
    std::fs::create_dir(&db).unwrap();
    let mut s = start(&h, &[], &[]);
    let mut c = s.client();
    let t = Instant::now();
    let r = c.call_raw("history.search", json!({}));
    assert!(t.elapsed() < Duration::from_secs(3), "queries do not hang");
    let e = r["error"]["message"].as_str().unwrap();
    assert!(e.contains("history is unavailable"), "{e}");
    assert!(save_error(&mut c).unwrap().contains("command history"));
    std::fs::remove_dir(&db).unwrap();
    until("history to come back", 20, || save_error(&mut c).is_none());
    c.call("history.search", json!({}));
    s.stop();
}

#[test]
fn running_out_of_file_descriptors_is_survived() {
    let h = Home::new("nofile");
    let mut s = start(&h, &[], &[(NOFILE, 96)]);
    let mut c = s.client();
    c.call("session.create", json!({ "name": "keep" }));
    let sock = h.dir.join("ladybird.sock");
    let hold: Vec<_> = (0..200)
        .map_while(|_| std::os::unix::net::UnixStream::connect(&sock).ok())
        .collect();
    std::thread::sleep(Duration::from_millis(1500));
    // The connection from before still works; what needs a descriptor fails with an error.
    let r = c.call_raw("session.create", json!({ "name": "no room" }));
    let why = r["error"]["message"].as_str().unwrap_or_default();
    assert!(why.contains("too many open files (limit 96)"), "{r}");
    assert!(names(&mut c).contains(&"keep".into()));
    drop(hold);
    until("descriptors free again", 20, || {
        c.call_raw("session.create", json!({ "name": "room" }))
            .get("error")
            .is_none()
    });
    assert_eq!(s.client().call("server.info", json!({}))["pid"], s.pid());
    drop(c);
    s.stop();
    let log = std::fs::read_to_string(h.dir.join("stderr.log")).unwrap();
    let n = log.matches("unix accept").count();
    assert!(n <= 3, "{n} accept errors were logged");
}

#[test]
fn a_label_never_reads_as_a_pane_id() {
    let h = Home::new("label");
    let s = start(&h, &[], &[]);
    let mut c = s.client();
    let r = c.call_raw(
        "run",
        json!({ "command": ["/bin/sleep", "30"], "label": "p77" }),
    );
    assert!(
        r["error"]["message"].as_str().unwrap().contains("pane id"),
        "{r}"
    );
    // From program output (OSC 7711), which nobody typed.
    let p = c.call(
        "run",
        json!({ "command": ["/bin/sh", "-c",
            "printf '\\033]7711;label=p78\\007'; printf '\\033]7711;label=fine\\007'; sleep 30"] }),
    );
    let id = p["pane"]["id"]
        .as_str()
        .or(p["pane"].as_str())
        .unwrap()
        .to_string();
    until("the label", 10, || {
        c.call("state.get", json!({}))["panes"][&id]["label"] == "fine"
    });
    let r = c.call_raw("pane.capture", json!({ "target": "p78" }));
    assert_eq!(r["error"]["code"], "not_found", "{r}");
}

/// An app started from the Dock has a soft limit of 256 open files: the server raises its own.
#[test]
fn a_low_open_files_limit_is_raised() {
    let h = Home::new("nofile");
    let mut s = start_soft(&h, &[], &[(NOFILE, 256, 4096)]);
    let mut c = s.client();
    let r = c.call(
        "session.create",
        json!({ "command": ["/bin/sh", "-c", "ulimit -n; sleep 60"] }),
    );
    let id = r["pane"]["id"].as_str().unwrap().to_string();
    let t = Instant::now();
    loop {
        let text = c.call("pane.capture", json!({ "target": id }))["text"].to_string();
        if text.contains("4096") {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(10), "{text}");
        std::thread::sleep(Duration::from_millis(50));
    }
    s.stop();
}

/// macOS announces an exit a moment before the process can be reaped, about 1 in 100 times on a
/// busy machine. Such a pane looked as if its program ran forever.
#[test]
fn every_exit_is_reported() {
    let h = Home::new("exits");
    let mut s = start(&h, &[], &[]);
    // Something to compete with for the CPU.
    let mut load: Vec<_> = (0..6)
        .map(|_| {
            Command::new("/bin/sh")
                .args(["-c", "while :; do /usr/bin/true; done"])
                .spawn()
                .unwrap()
        })
        .collect();
    let mut c = s.client();
    let mut stuck = Vec::new();
    for round in 0..20 {
        let ids: Vec<String> = (0..20)
            .map(|_| {
                let r = c.call(
                    "run",
                    json!({ "command": ["/bin/sh", "-c", "sleep 0.2; exit 3"] }),
                );
                r["pane"]["id"].as_str().unwrap().to_string()
            })
            .collect();
        for id in ids {
            let r = c.call_raw(
                "wait",
                json!({ "target": id, "until": "exit", "timeout_s": 10 }),
            );
            if r["result"]["exit_code"] != 3 {
                stuck.push(format!("round {round}: {id}: {r}"));
            }
            c.call("pane.close", json!({ "target": id }));
        }
    }
    for l in &mut load {
        let _ = l.kill();
        let _ = l.wait();
    }
    assert!(stuck.is_empty(), "{} of 400: {stuck:#?}", stuck.len());
    s.stop();
}

/// `wait` answers with the exit code, the status and the attention state. They were stored one after
/// the other, with the waiters woken in between: "exit code 0, still working".
#[test]
fn wait_never_answers_with_half_an_exit() {
    let h = Home::new("half-exit");
    let mut s = start(&h, &[], &[]);
    let threads: Vec<_> = (0..8)
        .map(|t| {
            let mut c = s.client();
            std::thread::spawn(move || {
                let mut wrong = Vec::new();
                for i in 0..60 {
                    let code = i % 2;
                    let r = c.call(
                        "run",
                        json!({ "command": ["/bin/sh", "-c", format!("echo x; sleep 0.05; exit {code}")] }),
                    );
                    let id = r["pane"]["id"].as_str().unwrap().to_string();
                    let r = c.call("wait", json!({ "target": id, "timeout_s": 20 }));
                    let state = ["done", "failed"][code as usize];
                    if r["exit_code"] != code
                        || r["status"]["state"] != state
                        || r["status"]["source"] != "exit"
                        || r["attention"]["finished"] != code
                    {
                        wrong.push(format!("client {t}, run {i}: {r}"));
                    }
                    c.call("pane.close", json!({ "target": id }));
                }
                wrong
            })
        })
        .collect();
    let wrong: Vec<String> = threads
        .into_iter()
        .flat_map(|t| t.join().unwrap())
        .collect();
    assert!(
        wrong.is_empty(),
        "{} of 480, first: {}",
        wrong.len(),
        wrong[0]
    );
    s.stop();
}
