//! Another server program takes over while programs run (src/handover). Nothing that a program prints and
//! nothing that is typed gets lost or comes twice, no program ends, and whatever goes wrong with the new one,
//! somebody goes on.
//!
//! The faults come from `LADYBIRDD_FAULT` (src/handover/fault.rs), which only debug builds know.
#![cfg(any(target_os = "macos", target_os = "linux"))]

#[path = "common/change.rs"]
mod change;
mod common;

use change::{
    BIN, Window, counted, counts, num, numbers, refused, restart, run, script, text, until, window,
};
use common::{Frame, Home, Server, Stray, b64, open_files, unb64};
use lb_proto::frame;
use serde_json::{Value, json};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// This `ladybirdd`, which says that it is another version.
fn version(home: &Home, v: &str) -> PathBuf {
    script(
        home,
        &format!("ladybirdd-{v}"),
        &format!(
            r#"if [ "$1" = --version ]; then echo "ladybirdd {v}"; exit; fi; exec "{BIN}" "$@""#
        ),
    )
}

fn program(path: &Path) -> Value {
    json!({ "program": path.to_str().unwrap() })
}

#[test]
fn a_client_sees_every_byte_once() {
    let home = Home::new("hoseen");
    let srv = Server::start(&home);
    let t = Instant::now();
    let mut c = srv.client();
    let info = c.call("server.info", json!({}));
    let stop = home.dir.join("stop");
    let pane = run(&mut c, &counts("sleep 0.002", &stop));
    // The second one gets events instead of binary frames.
    let mut both = [window(&srv, &pane), Window::open(srv.client(), &pane)];
    let mut pauses = Vec::new();
    for _ in 0..5 {
        std::thread::sleep(Duration::from_millis(150));
        pauses.push(restart(&mut c)["paused_ms"].as_u64().unwrap());
    }
    std::thread::sleep(Duration::from_secs(1));
    // Still the process that the test has started, and it has run since then.
    let now = c.call("server.info", json!({}));
    assert_eq!(now["pid"], srv.pid());
    assert_eq!(now["started_at"], info["started_at"]);
    let up = now["uptime_s"].as_u64().unwrap();
    assert!((1..=t.elapsed().as_secs() + 11).contains(&up), "{up}");
    std::fs::write(&stop, "").unwrap();
    let (first, last) = counted(&mut c, &pane);
    assert_eq!(first, 1);
    for w in &mut both {
        let seen = w.until(&format!("end{last}"));
        // The first line may be half in the snapshot that it began with.
        assert_eq!(numbers(&seen[seen.find('\n').unwrap()..]).1, last);
        assert_eq!(w.anew, 0, "it had to draw the pane anew");
        assert_eq!(w.text(), text(&mut c, &pane));
    }
    eprintln!("nothing moved for {pauses:?} ms");
}

#[test]
fn a_flood_goes_on_without_a_gap() {
    let home = Home::new("hoflood");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let stop = home.dir.join("stop");
    let panes: Vec<String> = (0..4).map(|_| run(&mut c, &counts(":", &stop))).collect();
    let mut before = 0;
    for _ in 0..5 {
        std::thread::sleep(Duration::from_millis(200));
        restart(&mut c);
        let (_, last) = numbers(&text(&mut c, &panes[0]));
        assert!(last > before, "it does not count any more");
        before = last;
    }
    std::fs::write(&stop, "").unwrap();
    for p in &panes {
        counted(&mut c, p);
    }
}

/// What is typed while nobody reads it, before, during and after.
#[test]
fn every_key_arrives_once() {
    let home = Home::new("hokeys");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let got = home.dir.join("got");
    let pane = run(
        &mut c,
        &format!("stty -echo; echo ready; cat > {}", got.display()),
    );
    c.wait_text(&pane, "ready", 10);
    let n = num(&pane);
    let mut typist = srv.client();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let typing = {
        let stop = stop.clone();
        std::thread::spawn(move || {
            let mut i = 0;
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                i += 1;
                typist.send_input(n, format!("n{i}\n").as_bytes());
                std::thread::sleep(Duration::from_micros(500));
            }
            typist.send_input(n, format!("end{i}\n\x04").as_bytes());
            (typist, i)
        })
    };
    for _ in 0..5 {
        std::thread::sleep(Duration::from_millis(100));
        restart(&mut c);
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let (_typist, sent) = typing.join().unwrap();
    let w = c.call("wait", json!({ "target": pane, "timeout_s": 20 }));
    assert_eq!(w["exit_code"], 0, "{w}");
    let got = std::fs::read_to_string(got).unwrap();
    assert_eq!(numbers(&got), (1, sent));
    assert!(got.ends_with(&format!("end{sent}\n")));
}

/// More than a terminal takes, and more than the server keeps for it, for a program that is busy with something
/// else.
#[test]
fn input_that_waits_goes_over() {
    const SENT: u32 = 2_500_000;
    let home = Home::new("howaits");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let (go, got) = (home.dir.join("go"), home.dir.join("got"));
    let pane = run(
        &mut c,
        &format!(
            "stty raw -echo; echo ready; while [ ! -e {} ]; do sleep 0.05; done; head -c {SENT} > {}; echo done",
            go.display(),
            got.display()
        ),
    );
    c.wait_text(&pane, "ready", 10);
    let sent: Vec<u8> = (0..SENT).map(|i| b'a' + (i / 7 % 26) as u8).collect();
    let mut typist = srv.client();
    let (n, all) = (num(&pane), sent.clone());
    let typing = std::thread::spawn(move || {
        for part in all.chunks(10_000) {
            typist.send_input(n, part);
        }
        typist
    });
    for _ in 0..3 {
        std::thread::sleep(Duration::from_millis(300));
        restart(&mut c);
    }
    std::fs::write(go, "").unwrap();
    let _typist = typing.join().unwrap();
    c.wait_text(&pane, "done", 20);
    assert!(std::fs::read(got).unwrap() == sent, "not the same bytes");
}

/// Half an escape sequence, half a character, half a title: the other half comes after the change.
#[test]
fn half_read_sequences_are_read_on() {
    let home = Home::new("hohalf");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let go = home.dir.join("go");
    let halves = [
        (r"\033[3", r"1mred\033[0m."),
        (r"\355\225", r"\234."),
        (r"\033]2;ti", r"tle\007."),
        (r"\033[?20", r"04h."),
        (r"\033P1$r", r"junk\033\\."),
    ];
    let panes: Vec<String> = halves
        .iter()
        .map(|(a, b)| {
            let sh = format!(
                "printf 'ready{a}'; while [ ! -e {} ]; do sleep 0.02; done; printf '{b}'; cat",
                go.display()
            );
            run(&mut c, &sh)
        })
        .collect();
    for p in &panes {
        c.wait_text(p, "ready", 10);
    }
    std::thread::sleep(Duration::from_millis(100));
    restart(&mut c);
    std::fs::write(go, "").unwrap();
    for (p, want) in panes
        .iter()
        .zip(["readyred.", "ready한.", "ready.", "ready.", "ready."])
    {
        c.wait_text(p, ".", 10);
        assert_eq!(text(&mut c, p).trim_end(), want, "{p}");
    }
    let state = c.call("state.get", json!({}));
    assert_eq!(state["panes"][&panes[2]]["title"], "title", "{state}");
}

/// Half a command for an image in a file. The server reads such files for the program, so it keeps the command
/// back until it is whole.
#[test]
fn half_a_command_for_an_image_is_read_on() {
    let home = Home::new("hoimage");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let (image, go) = (home.dir.join("pixel"), home.dir.join("go"));
    std::fs::write(&image, [1, 2, 3]).unwrap();
    let path = b64(image.to_str().unwrap().as_bytes());
    let (one, two) = path.split_at(9);
    let sh = format!(
        r#"stty raw -echo; printf 'ready\033_Gi=31,a=q,t=f,f=24,s=1,v=1;{one}'
           while [ ! -e {} ]; do sleep 0.02; done; printf '{two}\033\\'
           x=$(dd bs=1 count=12 2>/dev/null | tr -d '\033'); printf ' said %s.' "$x"; cat"#,
        go.display()
    );
    let pane = run(&mut c, &sh);
    c.wait_text(&pane, "ready", 10);
    std::thread::sleep(Duration::from_millis(100));
    restart(&mut c);
    std::fs::write(go, "").unwrap();
    let text = c.wait_text(&pane, ".", 10);
    assert_eq!(text.trim_end(), r"ready said _Gi=31;OK\.");
}

/// Columns, rows, and both in pixels, as the terminal tells them to a program.
fn size(tty: &str) -> [u16; 4] {
    let mut o = std::fs::OpenOptions::new();
    let f = o.read(true).custom_flags(libc::O_NOCTTY).open(tty).unwrap();
    // SAFETY: a plain C struct that TIOCGWINSZ fills in.
    let ws = unsafe {
        let mut ws: libc::winsize = std::mem::zeroed();
        assert_eq!(libc::ioctl(f.as_raw_fd(), libc::TIOCGWINSZ, &mut ws), 0);
        ws
    };
    [ws.ws_col, ws.ws_row, ws.ws_xpixel, ws.ws_ypixel]
}

/// A window is made bigger or smaller by the next server, which knows how big a letter is.
#[test]
fn sizes_are_right_in_pixels_too() {
    let home = Home::new("hosize");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let pane = run(
        &mut c,
        r#"trap 'echo "is $(stty size)."' WINCH; echo "at $(tty) it"; while :; do sleep 0.05; done"#,
    );
    let text = c.wait_text(&pane, " it", 10);
    let tty = text.trim().strip_prefix("at ").unwrap();
    let tty = tty.strip_suffix(" it").unwrap().to_string();
    let p = json!({ "target": pane, "cols": 100, "rows": 30, "cell_w": 9, "cell_h": 20 });
    c.call("pane.resize", p);
    c.wait_text(&pane, "is 30 100.", 10);
    assert_eq!(size(&tty), [100, 30, 900, 600]);
    restart(&mut c);
    assert_eq!(size(&tty), [100, 30, 900, 600]);
    c.call(
        "pane.resize",
        json!({ "target": pane, "cols": 90, "rows": 25 }),
    );
    c.wait_text(&pane, "is 25 90.", 10);
    assert_eq!(size(&tty), [90, 25, 810, 500]);
}

/// A program on the alternate screen, with a mouse, keys of its own and a title: all of that is there
/// afterwards, and when it leaves, the shell's screen is.
#[test]
fn a_full_screen_program_stays() {
    let home = Home::new("hofull");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let pane = run(
        &mut c,
        r"stty raw -echo; printf 'before\r\n'
          printf '\033]2;editor\007\033[?1049h\033[?1006h\033[?1002h\033[?1h\033[?2004h\033[?25l'
          printf '\033[2;3H\033[1;4;38;2;10;20;30mbold\033[0m\033[5;10Hready'
          x=$(dd bs=1 count=1 2>/dev/null); printf '\033[7;1Hgot %s' $x
          x=$(dd bs=1 count=1 2>/dev/null); printf '\033[?1049lafter'; cat",
    );
    c.wait_text(&pane, "ready", 10);
    // The bytes that a window would be drawn from.
    let shot = || {
        let a = srv.client().call("pane.attach", json!({ "target": pane }));
        let bytes = unb64(a["snapshot_b64"].as_str().unwrap());
        String::from_utf8(bytes).unwrap()
    };
    let before = shot();
    let state = c.call("state.get", json!({}))["panes"][&pane].clone();
    restart(&mut c);
    let after = shot();
    assert_eq!(before, after);
    let now = c.call("state.get", json!({}))["panes"][&pane].clone();
    assert_eq!(state, now);
    assert_eq!(now["title"], "editor");
    c.send_input(num(&pane), b"q");
    c.wait_text(&pane, "got q", 10);
    restart(&mut c);
    c.send_input(num(&pane), b"x");
    let shown = c.wait_text(&pane, "after", 10);
    assert!(
        shown.starts_with("before\n") && !shown.contains("bold"),
        "{shown}"
    );
}

/// Programs that end before, in and after the moment in which nobody looks.
#[test]
fn every_exit_code_arrives() {
    let home = Home::new("hoexit");
    let srv = Server::start(&home);
    let mut c = srv.client();
    for round in 0..4 {
        let go = home.dir.join(format!("go{round}"));
        let panes: Vec<(String, u64)> = (0..30)
            .map(|i| {
                // Half of them leave somebody behind who still has the terminal: that they have ended is known
                // before the end of the output (not on macOS, which takes it away from him).
                let stays = match i % 2 {
                    0 => "",
                    _ => "(trap '' HUP; exec sleep 1) & ",
                };
                let sh = format!(
                    "while [ ! -e {} ]; do sleep 0.01; done; sleep 0.{:03}; echo bye{i}; {stays}exit {i}",
                    go.display(),
                    i * 7
                );
                (run(&mut c, &sh), i)
            })
            .collect();
        // Some that end by a signal, before the change and right after it.
        let by = [
            (9, "sleep 0"),
            (15, "sleep 0.2"),
            (1, "sleep 0.4"),
            (2, "sleep 1"),
        ];
        let killed = by.map(|(sig, wait)| {
            let sh = format!(
                "while [ ! -e {} ]; do sleep 0.01; done; {wait}; kill -{sig} $$; sleep 9",
                go.display()
            );
            (run(&mut c, &sh), 128 + sig)
        });
        // Somebody waits for all of them, over the change.
        let mut waiter = srv.client();
        for (i, (p, _)) in panes.iter().enumerate() {
            let p = json!({ "target": p, "timeout_s": 30 });
            waiter.send_json(&json!({ "id": 1000 + i, "method": "wait", "params": p }));
        }
        std::fs::write(&go, "").unwrap();
        restart(&mut c);
        restart(&mut c);
        for _ in &panes {
            let Frame::Json(v) = waiter.read_frame() else {
                panic!("nothing is attached");
            };
            let Some(i) = v["id"].as_u64() else { continue };
            assert_eq!(v["result"]["exit_code"], i - 1000, "round {round}: {v}");
        }
        for (p, i) in &panes {
            let w = c.call("wait", json!({ "target": p, "timeout_s": 30 }));
            assert_eq!(w["exit_code"], *i, "round {round}, {p}: {w}");
            assert!(text(&mut c, p).contains(&format!("bye{i}")), "{p}");
        }
        for (p, code) in &killed {
            let w = c.call("wait", json!({ "target": p, "timeout_s": 30 }));
            assert_eq!(w["exit_code"], *code, "round {round}, {p}: {w}");
        }
    }
}

/// The new program ends, crashes or hangs at any of its stages, and the old one goes on.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "faults are in debug builds only")]
fn whatever_happens_to_the_new_program_the_old_one_goes_on() {
    let mut faults = vec!["guarded:kill".to_string()];
    for stage in ["start", "read", "panes", "ready"] {
        faults.extend(["kill", "crash", "exit", "hang"].map(|how| format!("{stage}:{how}")));
    }
    for fault in faults {
        let home = Home::new("horescue");
        let env = [
            ("LADYBIRDD_FAULT", Some(fault.as_str())),
            ("LADYBIRDD_PATIENCE_MS", Some("1500")),
        ];
        let mut srv = Server::start_env(&home, &[], &env);
        let _stray = Stray::of(&home);
        let mut c = srv.client();
        let stop = home.dir.join("stop");
        let counter = run(&mut c, &counts("sleep 0.002", &stop));
        let quits = run(&mut c, "read x; exit 7");
        let mut w = window(&srv, &counter);
        std::thread::sleep(Duration::from_millis(100));

        let why = refused(&mut c, json!({}));
        assert!(
            why.contains("All programs are still running"),
            "{fault}: {why}"
        );
        let pid = c.call("server.info", json!({}))["pid"].as_u64().unwrap();
        assert_ne!(
            pid,
            u64::from(srv.pid()),
            "{fault}: the guard is another process"
        );
        // The one that failed is gone for good.
        srv.child.take().unwrap().wait().unwrap();
        std::fs::write(&stop, "").unwrap();
        let (_, last) = counted(&mut c, &counter);
        let seen = w.until(&format!("end{last}"));
        assert_eq!(numbers(&seen[seen.find('\n').unwrap()..]).1, last);
        assert_eq!(w.anew, 0, "{fault}");
        assert_eq!(w.text(), text(&mut c, &counter), "{fault}");
        assert_eq!(numbers(&w.text()), (1, last), "{fault}");
        c.send_input(num(&quits), b"\n");
        let w = c.call("wait", json!({ "target": quits, "timeout_s": 20 }));
        // Linux does not tell strangers how a process ended.
        let want = if cfg!(target_os = "macos") { 7 } else { -1 };
        assert_eq!(w["exit_code"], want, "{fault}: {w}");
        // New programs start, and end as they should.
        let new = run(&mut c, "exit 5");
        let w = c.call("wait", json!({ "target": new, "timeout_s": 20 }));
        assert_eq!(w["exit_code"], 5, "{fault}: {w}");
    }
}

/// What is wrong with a file is said before anything has happened.
#[test]
fn a_program_that_cannot_take_over_is_refused() {
    let home = Home::new("horefuse");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let stop = home.dir.join("stop");
    let pane = run(&mut c, &counts("sleep 0.002", &stop));
    let mut why = |p: &Path| refused(&mut c, program(p));
    assert!(why(&home.dir.join("none")).contains("none"), "missing");
    let old = why(&version(&home, "0.0.1"));
    assert!(
        old.contains("0.0.1") && old.contains("kill-server"),
        "{old}"
    );
    let other = why(&script(&home, "other", "echo something else"));
    assert!(other.contains("not a ladybirdd"), "{other}");
    // One that does not know what it is asked for, like those before this one.
    let strange = script(
        &home,
        "strange",
        r#"[ "$1" = --version ] && { echo "ladybirdd 9.9.9"; exit; }; echo "unknown argument" >&2; exit 2"#,
    );
    let strange = why(&strange);
    assert!(strange.contains("unknown argument"), "{strange}");
    assert!(strange.contains("Nothing has changed"), "{strange}");
    // One that is not the same any more when it has been tried.
    let moves = format!(
        r#"[ "$1" = --version ] && {{ echo "ladybirdd 9.9.9"; exit; }}; echo '# more' >> "$0"; exec "{BIN}" "$@""#
    );
    let moves = why(&script(&home, "moves", &moves));
    assert!(moves.contains("has changed in this moment"), "{moves}");
    // Nothing of that has touched the server.
    assert_eq!(c.call("server.info", json!({}))["pid"], srv.pid());
    std::fs::write(&stop, "").unwrap();
    counted(&mut c, &pane);
}

/// A later version takes over, and the one after that too.
#[test]
fn a_later_version_takes_over() {
    let home = Home::new("holater");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let pane = run(&mut c, "read x; exit 7");
    for v in ["9.9.8", "9.9.9"] {
        let done = c.call("server.restart", program(&version(&home, v)));
        assert_eq!(done["before"], lb_proto::VERSION);
        assert_eq!(done["panes"], 1);
    }
    c.send_input(num(&pane), b"\n");
    let w = c.call("wait", json!({ "target": pane, "timeout_s": 20 }));
    assert_eq!(w["exit_code"], 7, "{w}");
}

/// The system refuses to start it, at the last moment. The server that has stopped everything goes on, and
/// deletes the copy of itself that it has made, because an update has put another file in its place.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "faults are in debug builds only")]
fn a_change_that_is_off_leaves_no_trace() {
    let home = Home::new("hooff");
    let env = [("LADYBIRDD_FAULT", Some("exec:fail"))];
    let installed = home.dir.join("ladybirdd");
    std::fs::copy(BIN, &installed).unwrap();
    let srv = Server::start_bin(&installed, &home, &[], &env);
    let update = script(&home, "update", &format!("exec {BIN} \"$@\""));
    std::fs::rename(update, &installed).unwrap();
    let mut c = srv.client();
    let stop = home.dir.join("stop");
    let pane = run(&mut c, &counts("sleep 0.002", &stop));
    let quits = run(&mut c, "read x; exit 7");
    let mut w = window(&srv, &pane);
    for _ in 0..5 {
        std::thread::sleep(Duration::from_millis(50));
        let why = refused(&mut c, json!({}));
        assert!(why.contains("Nothing has changed"), "{why}");
        assert!(!home.dir.join(".ladybirdd-before").exists());
    }
    assert_eq!(c.call("server.info", json!({}))["pid"], srv.pid());
    std::fs::write(&stop, "").unwrap();
    let (_, last) = counted(&mut c, &pane);
    let seen = w.until(&format!("end{last}"));
    assert_eq!(numbers(&seen[seen.find('\n').unwrap()..]).1, last);
    assert_eq!(w.anew, 0);
    assert_eq!(w.text(), text(&mut c, &pane));
    c.send_input(num(&quits), b"\n");
    let w = c.call("wait", json!({ "target": quits, "timeout_s": 20 }));
    assert_eq!(w["exit_code"], 7, "{w}");
}

/// A signal to stop, at any moment of a change, stops whoever goes on.
#[test]
fn a_signal_in_between_is_not_lost() {
    for wait in 0..12 {
        let home = Home::new("hosignal");
        let mut srv = Server::start(&home);
        let mut c = srv.client();
        for _ in 0..10 {
            run(&mut c, "cat");
        }
        c.send_json(&json!({ "id": 99, "method": "server.restart", "params": {} }));
        std::thread::sleep(Duration::from_millis(wait * 25));
        // SAFETY: kill(2) takes no pointers. It is a child of this test.
        unsafe { libc::kill(srv.pid() as i32, libc::SIGTERM) };
        let mut child = srv.child.take().unwrap();
        let t = Instant::now();
        while child.try_wait().unwrap().is_none() {
            if t.elapsed() > Duration::from_secs(20) {
                let _ = child.kill();
                let _ = child.wait();
                panic!("the signal after {} ms was lost", wait * 25);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            !home.dir.join("server.json").exists(),
            "stopped as it should"
        );
    }
}

/// Changes one after the other leave nothing behind: no descriptor, no process, no thread.
#[test]
fn twenty_changes_in_a_row() {
    let home = Home::new("hotwenty");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let stop = home.dir.join("stop");
    let mut panes: Vec<String> = (0..9).map(|_| run(&mut c, "cat")).collect();
    panes.push(run(&mut c, &counts("sleep 0.002", &stop)));
    restart(&mut c);
    std::thread::sleep(Duration::from_secs(1));
    let before = open_files(srv.pid());
    let mut pauses = Vec::new();
    for i in 0..20 {
        let done = restart(&mut c);
        assert_eq!(done["panes"], 10);
        pauses.push(done["paused_ms"].as_u64().unwrap());
        c.send_input(num(&panes[i % 9]), format!("round {i}\n").as_bytes());
    }
    for i in 0..20 {
        c.wait_text(&panes[i % 9], &format!("round {i}\n"), 10);
    }
    std::fs::write(&stop, "").unwrap();
    assert_eq!(counted(&mut c, &panes[9]).0, 1);
    until("the descriptors to go", 10, || {
        open_files(srv.pid()) <= before
    });
    pauses.sort_unstable();
    eprintln!("nothing moved for {pauses:?} ms");
}

#[test]
fn a_hundred_panes() {
    let home = Home::new("hohundred");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let stop = home.dir.join("stop");
    let panes: Vec<String> = (0..100)
        .map(|i| {
            run(
                &mut c,
                &format!(
                    "awk 'BEGIN {{ for (i = 1; i <= 5000; i++) print \"line\", i, {i} }}'; echo ready; read x; exit {i}"
                ),
            )
        })
        .collect();
    for p in &panes {
        c.wait_text(p, "ready", 60);
    }
    let counter = run(&mut c, &counts("sleep 0.002", &stop));
    let shown: Vec<String> = panes.iter().map(|p| text(&mut c, p)).collect();
    let done = restart(&mut c);
    assert_eq!(done["panes"], 101);
    eprintln!("100 panes: {done}");
    for (i, p) in panes.iter().enumerate() {
        assert!(text(&mut c, p) == shown[i], "{p} is not the same");
        c.send_input(num(p), b"\n");
    }
    for (i, p) in panes.iter().enumerate() {
        let w = c.call("wait", json!({ "target": p, "timeout_s": 30 }));
        assert_eq!(w["exit_code"], i, "{p}: {w}");
    }
    std::fs::write(&stop, "").unwrap();
    assert_eq!(counted(&mut c, &counter).0, 1);
}

/// All that comes until nothing does for a second. The window does not say that it has taken it.
fn comes(w: &mut Window) -> u32 {
    let quiet = Duration::from_secs(1);
    w.c.s.set_read_timeout(Some(quiet)).unwrap();
    let mut bytes = 0;
    while let Some(f) = w.c.try_read_frame() {
        if let Frame::Bin(b) = &f {
            bytes += frame::decode_data(b).unwrap().2.len();
        }
        w.c.backlog.push_back(f);
    }
    bytes as u32
}

/// A window that says how much it takes at once gets no more than that from the next servers either, until it
/// has taken it.
#[test]
fn nobody_gets_more_than_they_take() {
    const WINDOW: u32 = 65_536;
    let home = Home::new("hoflow");
    let srv = Server::start(&home);
    let mut c = srv.client();
    // In small pieces, and in all so much that less than another WINDOW has to wait: that is always kept for a
    // window, also when it turns out to be slow, which it is here.
    let some = "awk -v a=$a 'BEGIN { for (i = a + 1; i <= a + 500; i++) print \"n\" i }'";
    let print = format!("a=0; while [ $a -lt 16000 ]; do {some}; a=$((a+500)); sleep 0.01; done");
    let pane = run(&mut c, &format!("read x; {print}; echo end16000; exec cat"));
    let mut w = srv.client();
    w.call("conn.binary", json!({}));
    let mut w = Window::with(w, &pane, Some(WINDOW));
    c.call("pane.input", json!({ "target": pane, "data": "\n" }));
    c.wait_text(&pane, "end16000", 60);
    for _ in 0..3 {
        restart(&mut c);
    }
    // The last piece may go beyond it.
    let all = comes(&mut w);
    let most = WINDOW + WINDOW / 2;
    assert!((WINDOW..most).contains(&all), "{all} bytes");
    // Now there is room for a quarter, and again the last piece may go beyond that.
    w.c.send_ack(num(&pane), all - WINDOW + WINDOW / 4);
    let quarter = comes(&mut w);
    let most = WINDOW / 4 + (16 << 10);
    assert!((WINDOW / 4..=most).contains(&quarter), "{quarter} bytes");
    // And in the end it has everything, once.
    let seen = w.until("end16000");
    assert_eq!(numbers(seen), (1, 16_000));
    assert_eq!(w.anew, 0);
}

/// A window that does not read: what is on its way to it goes over, in the right order. When that is more
/// than a server keeps for it, it shows the right thing in the end.
#[test]
fn a_slow_reader_misses_nothing() {
    for (flow, lines) in [
        (None, 9000),
        // Less than another window has to wait here: more is not kept for one that is known to be slow.
        (Some(65_536), 6000),
        (None, 900_000),
        (Some(65_536), 900_000),
    ] {
        let home = Home::new("hoslow");
        let srv = Server::start(&home);
        let mut c = srv.client();
        let (one, two) = (home.dir.join("one"), home.dir.join("two"));
        let part = |go: &Path, from: u32| {
            format!(
                "while [ ! -e {} ]; do sleep 0.02; done; \
                 awk 'BEGIN {{ for (i = {from}; i < {from} + {lines}; i++) print \"n\" i }}'; ",
                go.display()
            )
        };
        let end = format!("end{}", 2 * lines);
        let both = part(&one, 1) + "echo half; " + &part(&two, lines + 1);
        let pane = run(&mut c, &format!("{both} echo {end}; read x"));
        let mut slow = srv.client();
        slow.call("conn.binary", json!({}));
        let mut slow = Window::with(slow, &pane, flow);
        for (go, printed) in [(one, "half"), (two, end.as_str())] {
            std::fs::write(go, "").unwrap();
            c.wait_text(&pane, printed, 60);
            restart(&mut c);
        }
        // Now it reads.
        slow.until(&end);
        let what = format!("window {flow:?}, {lines} lines");
        assert_eq!(slow.anew > 0, lines > 9000, "{what}");
        if slow.anew == 0 {
            let seen = String::from_utf8(slow.seen.clone()).unwrap();
            let all = 2 * u64::from(lines);
            assert_eq!(numbers(&seen.replace("half\r\n", "")), (1, all));
        }
        let shown = text(&mut c, &pane);
        assert!(
            slow.text() == shown,
            "{what}: it does not show what is there"
        );
        assert_eq!(
            numbers(shown.rsplit("half\n").next().unwrap()).1,
            2 * u64::from(lines)
        );
    }
}
