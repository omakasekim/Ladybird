//! Another server program takes over (src/handover) on a computer that has something to do: real programs that
//! print, draw and start others, and a disk that is slow.
#![cfg(any(target_os = "macos", target_os = "linux"))]

#[path = "common/change.rs"]
mod change;
mod common;

use change::{counted, counts, num, numbers, restart, run, text, until, window};
use common::{Client, Frame, Home, Server};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

fn paused(done: &Value) -> u64 {
    done["paused_ms"].as_u64().unwrap()
}

/// Does `each` again and again with a connection of its own, until it is told to stop. Returns how often.
struct Again {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<u64>,
}

impl Again {
    fn start(mut c: Client, mut each: impl FnMut(&mut Client, u64) + Send + 'static) -> Again {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let thread = std::thread::spawn(move || {
            let mut n = 0;
            while !stopped.load(Ordering::Relaxed) {
                n += 1;
                each(&mut c, n);
            }
            // What it has sent last is read before the connection ends.
            c.call("server.info", json!({}));
            n
        });
        Again { stop, thread }
    }

    fn stop(self) -> u64 {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.join().unwrap()
    }
}

/// So many C files for `make`.
const FILES: usize = 150;

fn sources(dir: &Path) {
    std::fs::create_dir(dir).unwrap();
    let all = |f: &dyn Fn(usize) -> String| (0..FILES).map(f).collect::<String>();
    for i in 0..FILES {
        let c = format!(
            "#include <stdio.h>\n#include <stdlib.h>\n#include <string.h>\nint f{i}(void) {{ return {i}; }}\n"
        );
        std::fs::write(dir.join(format!("f{i}.c")), c).unwrap();
    }
    let main = format!(
        "#include <stdio.h>\n{}int main(void) {{ int n = 0;\n{}printf(\"sum %d\\n\", n); return 5; }}\n",
        all(&|i| format!("int f{i}(void);\n")),
        all(&|i| format!("n += f{i}();\n"))
    );
    std::fs::write(dir.join("main.c"), main).unwrap();
    let make = format!(
        "prog: main.o{}\n\tcc -o $@ $^\n%.o: %.c\n\tcc -O1 -c -o $@ $<\n",
        all(&|i| format!(" f{i}.o"))
    );
    std::fs::write(dir.join("Makefile"), make).unwrap();
}

/// A flood of output, an editor in which somebody types, and a build that starts hundreds of programs, all at
/// once and all over several changes. What each of them is to do is done in the end, to the last letter.
#[test]
fn real_programs_go_on() {
    let home = Home::new("holoads");
    let srv = Server::start(&home);
    let mut c = srv.client();

    let stop = home.dir.join("stop");
    let floods = [0, 1].map(|_| run(&mut c, &counts(":", &stop)));
    let windows = floods.clone().map(|p| {
        let mut w = window(&srv, &p);
        std::thread::spawn(move || {
            w.until("bye");
            w
        })
    });

    let dir = home.dir.join("src");
    sources(&dir);
    let build = run(
        &mut c,
        &format!(
            "cd {} && make -j3 && ./prog; e=$?; touch built; exit $e",
            dir.display()
        ),
    );
    let mut waiting = srv.client();
    let p = json!({ "target": build, "timeout_s": 300 });
    waiting.send_json(&json!({ "id": 900, "method": "wait", "params": p }));

    let file = home.dir.join("typed.txt");
    let vim = [
        "/usr/bin/vim",
        "/opt/homebrew/bin/vim",
        "/usr/local/bin/vim",
    ];
    let vim = vim.into_iter().find(|v| Path::new(v).exists());
    // Where every change of the source is tried, it has to be there.
    assert!(vim.is_some() || std::env::var_os("CI").is_none(), "no vim");
    let editor = vim.map(|vim| {
        let sh = format!("exec {vim} -u NONE -i NONE -N -n {}", file.display());
        let pane = run(&mut c, &sh);
        c.wait_text(&pane, "typed.txt", 20);
        let n = num(&pane);
        c.send_input(n, b"i");
        // Somebody else types the rest, and could be faster.
        c.wait_text(&pane, "-- INSERT --", 20);
        let typing = Again::start(srv.client(), move |c, i| {
            c.send_input(n, format!("n{i}\r").as_bytes());
            std::thread::sleep(Duration::from_millis(3));
        });
        (pane, typing)
    });
    if editor.is_none() {
        eprintln!("no vim here: tried without an editor");
    }

    let t = Instant::now();
    let mut pauses = Vec::new();
    while pauses.len() < 5 || !dir.join("built").exists() {
        assert!(t.elapsed() < Duration::from_secs(240), "{pauses:?}");
        std::thread::sleep(Duration::from_millis(200));
        pauses.push(paused(&restart(&mut c)));
    }
    eprintln!("nothing moved for {pauses:?} ms");

    let Frame::Json(v) = waiting.read_frame() else {
        panic!("nothing is attached");
    };
    assert_eq!(
        (&v["id"], &v["result"]["exit_code"]),
        (&json!(900), &json!(5))
    );
    let said = text(&mut c, &build);
    assert!(
        said.contains(&format!("sum {}", FILES * (FILES - 1) / 2)),
        "{said}"
    );
    for i in 0..FILES {
        let line = format!("cc -O1 -c -o f{i}.o f{i}.c");
        assert_eq!(said.lines().filter(|l| *l == line).count(), 1, "{line}");
    }

    if let Some((pane, typing)) = editor {
        let last = typing.stop();
        let n = num(&pane);
        c.send_input(n, b"\x1b:echo 'as' 'it' 'is'\r");
        let before = c.wait_text(&pane, "as it is", 60);
        // What the editor draws anew is what was there.
        c.send_input(n, b"\x0c:echo 'drawn' 'anew'\r");
        let after = c.wait_text(&pane, "drawn anew", 60);
        assert_eq!(before.replace("as it is", "drawn anew"), after);
        assert!(before.contains(&format!("n{last}\n")), "{before}");
        c.send_input(n, b":wq\r");
        let w = c.call("wait", json!({ "target": pane, "timeout_s": 60 }));
        assert_eq!(w["exit_code"], 0, "{w}");
        let typed = std::fs::read_to_string(&file).unwrap();
        assert_eq!(numbers(&typed), (1, last), "{typed}");
        assert_eq!(typed.lines().count() as u64, last + 1);
    }

    std::fs::write(&stop, "").unwrap();
    for (p, w) in floods.iter().zip(windows) {
        let (_, last) = counted(&mut c, p);
        c.send_input(num(p), b"bye");
        // It may have left something out in between, but what it shows now is right.
        let shown = w.join().unwrap().term.text(false, None);
        assert!(shown.contains(&format!("end{last}\nbye")), "{shown}");
        assert!(text(&mut c, p).ends_with(shown.trim()), "{shown}");
    }
}

/// A server on a disk that is as slow or as full as the file says (`fixtures/slow_disk.c`).
fn on_that_disk(home: &Home) -> (Server, PathBuf) {
    let source = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/slow_disk.c");
    let (variable, name, kind) = if cfg!(target_os = "macos") {
        ("DYLD_INSERT_LIBRARIES", "slow.dylib", "-dynamiclib")
    } else {
        ("LD_PRELOAD", "slow.so", "-shared")
    };
    let library = home.dir.join(name);
    let o = Command::new("cc")
        .args([kind, "-fPIC", "-O1", "-o"])
        .arg(&library)
        .args([source, "-ldl"])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let disk = home.dir.join("disk");
    let env = [(variable, library.to_str()), ("LB_DISK", disk.to_str())];
    (Server::start_env(home, &[], &env), disk)
}

/// A program in a new tab of a server on that disk; its pane. The disk is that of the server alone: where macOS does
/// not protect its own programs, as on GitHub's computers, they do not start with such a library.
fn run_there(c: &mut Client, command: &str) -> String {
    let env = json!({ "DYLD_INSERT_LIBRARIES": "", "LD_PRELOAD": "" });
    let p = json!({ "command": ["/bin/sh", "-c", command], "env": env });
    c.call("run", p)["pane"]["id"].as_str().unwrap().to_string()
}

/// The tab of a pane.
fn tab(c: &mut Client, pane: &str) -> Value {
    let state = c.call("state.get", json!({}));
    let all = state["sessions"].as_array().unwrap().iter();
    let mut tabs = all.flat_map(|s| s["tabs"].as_array().unwrap());
    tabs.find(|t| t["active_pane"] == pane).unwrap().clone()
}

/// Somebody changes something all the time, a program prints all the time, and all of that has to be saved.
/// A change finds its moment nevertheless, nobody waits for the disk before it or in it, and what was said to be
/// safe is.
#[test]
fn a_slow_disk_is_not_waited_for() {
    const TAKES: u64 = 1000;
    let home = Home::new("hodisk");
    let (mut srv, disk) = on_that_disk(&home);
    let mut c = srv.client();
    let stop = home.dir.join("stop");
    let pane = run_there(&mut c, &counts("sleep 0.005", &stop));
    let id = tab(&mut c, &pane)["id"].clone();
    let types = run_there(&mut c, "cat");
    // How long somebody who types has waited for a letter, at worst.
    let worst = Arc::new(AtomicU64::new(0));
    let typing = {
        let (mut w, n, worst) = (window(&srv, &types), num(&types), worst.clone());
        Again::start(srv.client(), move |_, i| {
            let t = Instant::now();
            w.c.send_input(n, format!("x{i}\n").as_bytes());
            w.until(&format!("x{i}\r\n"));
            let t = t.elapsed().as_millis();
            worst.fetch_max(t.try_into().unwrap(), Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(5));
        })
    };

    std::fs::write(&disk, TAKES.to_string()).unwrap();
    let naming = Again::start(srv.client(), move |c, i| {
        let t = Instant::now();
        let p = json!({ "tab": id, "title": format!("name {i}") });
        c.call("tab.rename", p);
        let t = t.elapsed();
        assert!(t >= Duration::from_millis(TAKES), "not slow: {t:?}");
    });
    let mut pauses = Vec::new();
    let mut all = Vec::new();
    // Without a change, and with one.
    let mut letters = Vec::new();
    for _ in 0..3 {
        worst.store(0, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(1500));
        let usual = worst.swap(0, Ordering::Relaxed);
        let t = Instant::now();
        pauses.push(paused(&restart(&mut c)));
        all.push(t.elapsed().as_millis());
        std::thread::sleep(Duration::from_millis(100));
        letters.push((usual, worst.load(Ordering::Relaxed)));
    }
    eprintln!(
        "nothing moved for {pauses:?} ms, a letter took {letters:?} ms, all of it took {all:?} ms"
    );
    assert!(pauses.iter().all(|p| *p < TAKES), "{pauses:?}");
    // One that waits for the disk in vain would hold up everybody for half a second each time.
    let more = |(usual, then): &(u64, u64)| then.saturating_sub(*usual);
    letters.sort_unstable_by_key(more);
    assert!(more(&letters[1]) < 400, "{letters:?}");
    typing.stop();
    let last = naming.stop();
    assert!(last >= 3, "{last}");

    // The answer said that it is safe.
    srv.kill9();
    std::fs::write(&stop, "").unwrap();
    let srv = Server::start(&home);
    let mut c = srv.client();
    assert_eq!(tab(&mut c, &pane)["title"], format!("name {last}"));
    let (first, last) = numbers(&text(&mut c, &pane));
    assert!(first == 1 && last > 100, "{first} to {last}");
}

/// The disk is full when the servers change, as after an update that took the last room. Once there is some, the
/// next server saves what none could: a name, the text of a pane that prints nothing more, and a command. One that
/// ends before a server has opened the history is in it as well.
#[test]
fn what_could_not_be_saved_is_saved_later() {
    let home = Home::new("holater");
    let set = r#"ladybird.set { shell = { "/bin/bash", "-l" } }"#;
    std::fs::write(home.dir.join("init.lua"), set).unwrap();
    let (mut srv, disk) = on_that_disk(&home);
    let mut c = srv.client();
    let r = c.call("session.create", json!({}));
    let pane = r["pane"]["id"].as_str().unwrap();
    let id = tab(&mut c, pane)["id"].clone();
    let types = |c: &mut Client, line: &str| {
        let data = format!("{line}\n");
        c.call("pane.input", json!({ "target": pane, "data": data }));
    };
    // On a full disk a new server cannot open the history, and says so to everybody who asks.
    let found = |c: &mut Client, command: &str| {
        let r = c.call_raw("history.search", json!({ "limit": 100 }));
        let all = r["result"]["entries"].as_array().into_iter().flatten();
        all.filter(|e| e["command"] == command).count()
    };
    let error = |c: &mut Client| c.call("server.info", json!({}))["save_error"].clone();
    let first = "echo first-$((40+2))";
    types(&mut c, first);
    until("the first command", 20, || found(&mut c, first) == 1);

    std::fs::write(&disk, "full").unwrap();
    let later = "echo later-$((40+2))";
    types(&mut c, later);
    c.wait_text(pane, "later-42", 15);
    c.call("tab.rename", json!({ "tab": id, "title": "kept" }));
    for _ in 0..3 {
        until("the error", 30, || error(&mut c).is_string());
        restart(&mut c);
    }
    until("the error", 30, || error(&mut c).is_string());

    let room = std::time::SystemTime::now();
    std::fs::write(&disk, "").unwrap();
    let text_of = home.dir.join("scrollback").join(format!("{pane}.bin"));
    until("the text to be saved", 30, || {
        let m = std::fs::metadata(&text_of).and_then(|m| m.modified());
        m.is_ok_and(|t| t > room)
    });
    until("the command", 30, || found(&mut c, later) == 1);
    until("no error", 30, || error(&mut c).is_null());

    // The next server opens the history while the pane goes on already.
    std::fs::write(&disk, "1000").unwrap();
    restart(&mut c);
    let quick = "echo quick-$((40+2))";
    types(&mut c, quick);
    c.wait_text(pane, "quick-42", 15);
    until("the quick command", 30, || found(&mut c, quick) == 1);
    std::fs::write(&disk, "").unwrap();

    srv.kill9();
    let srv = Server::start(&home);
    let mut c = srv.client();
    assert_eq!(tab(&mut c, pane)["title"], "kept");
    let all = text(&mut c, pane);
    assert!(
        all.contains("first-42") && all.contains("later-42"),
        "{all}"
    );
    assert_eq!((found(&mut c, first), found(&mut c, later)), (1, 1));
}
