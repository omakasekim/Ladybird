//! A window whose server is on another computer, behind a slow link (`lb_remote::testing::link`).

use super::*;

const EN: &str = "ladybird.set { locale = 'en' }\n";
const SIZE: (u32, u32) = (1100, 700);

/// `n` lines as a build prints them, with colours. They compress about as well as real ones.
fn build_log(n: usize) -> String {
    const WORDS: [&str; 24] = [
        "serde", "tokio", "regex", "parser", "render", "socket", "window", "layout", "buffer",
        "stream", "config", "search", "cursor", "signal", "thread", "handle", "digest", "string",
        "memory", "vector", "import", "module", "launch", "output",
    ];
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 33) as usize % n
    };
    let mut out = String::new();
    for i in 0..n {
        let (a, b, c) = (WORDS[next(24)], WORDS[next(24)], WORDS[next(24)]);
        let (x, y, z) = (next(40), next(400), next(90));
        out.push_str(&match next(4) {
            0 => format!("\x1b[1;32m   Compiling\x1b[0m {a}-{b} v{x}.{z}.{y}"),
            1 => format!("test {a}::{b}::{c}_{y} ... \x1b[32mok\x1b[0m"),
            2 => format!("\x1b[33mwarning\x1b[0m: unused variable `{a}` in src/{b}/{c}.rs:{y}:{z}"),
            _ => format!("[{i:>6}] {a} {b} {c}: {y} files, {x}.{z} s"),
        });
        out.push('\n');
    }
    out
}

/// Three panes with 10,000 lines each, two of them side by side in the first tab. Their shells are
/// p1, p2 and p3.
fn three_logs(s: &mut Direct) {
    let info = s.call("server.info", json!({}));
    let log = Path::new(info["home"].as_str().unwrap()).join("build.log");
    std::fs::write(&log, build_log(10_000)).unwrap();
    let show = format!(
        "cat {}; echo end of the log; exec /bin/zsh -i",
        log.display()
    );
    let command = json!(["/bin/sh", "-c", show]);
    s.call(
        "session.create",
        json!({ "name": "main", "command": command }),
    );
    s.call(
        "run",
        json!({ "command": command, "split": "right", "target": "p1" }),
    );
    s.call("run", json!({ "command": command, "split": "tab" }));
    s.call("pane.focus", json!({ "target": "p1" }));
    for p in ["p1", "p2", "p3"] {
        s.shows(p, "end of the log\n$");
    }
}

/// The last lines of a pane as the window shows it; empty when it does not.
fn tail(a: &App, pane: &str) -> String {
    let v = a.panes.get(&(FAR.to_owned(), pane.to_owned()));
    v.map(|v| v.term.lock().text(false, Some(5)))
        .unwrap_or_default()
}

/// Lines above the screen that the window has of a pane.
fn above(a: &App, pane: &str) -> usize {
    let v = a.panes.get(&(FAR.to_owned(), pane.to_owned()));
    v.map_or(0, |v| v.term.lock().history_size())
}

fn prompt(a: &App, pane: &str) -> bool {
    tail(a, pane).trim_end().ends_with('$')
}

impl Drive {
    fn way(&self) -> &SlowLink {
        self.link.as_ref().expect("a window of Drive::far")
    }

    /// [`until`](Drive::until) for things that take long.
    #[track_caller]
    fn at_last(&mut self, what: &str, ok: impl Fn(&App) -> bool) {
        let t = Instant::now();
        while !ok(&self.app) || self.app.needs_redraw {
            assert!(
                t.elapsed() < Duration::from_secs(180),
                "waited for {what}; on screen:\n{}",
                self.screen()
            );
            self.turn();
            std::thread::sleep(Duration::from_millis(4));
        }
    }

    /// Until nothing has come over the link for two seconds: one second after the last key the window asks for older
    /// lines, and what the end of a command means for its pane comes 1.3 s after it.
    fn quiet(&mut self) {
        let mut last = (Instant::now(), self.way().from_server());
        while last.0.elapsed() < Duration::from_secs(2) {
            self.rest(20);
            let n = self.way().from_server();
            if n != last.1 {
                last = (Instant::now(), n);
            }
        }
    }
}

/// Time and bytes since something began.
struct Watch {
    name: String,
    t: Instant,
    bytes: u64,
}

impl Watch {
    fn begin(&mut self, d: &Drive) {
        (self.t, self.bytes) = (Instant::now(), d.way().from_server());
    }

    fn end(&self, d: &Drive, what: &str) {
        let (ms, all) = (self.t.elapsed().as_millis(), d.way().from_server());
        println!(
            "{}: {what:<44} {ms:>7} ms {:>9} bytes",
            self.name,
            all - self.bytes
        );
    }
}

/// Not a test: what the user waits for at `LB_KB` (100) thousand bytes a second, an answer taking
/// `LB_PING` (150) ms, `LB_RUNS` (3) times. Each line: what, milliseconds, bytes from the server.
#[test]
#[ignore = "a measurement"]
fn waiting_at_a_slow_link() {
    let env = |name: &str, or: u32| std::env::var(name).map_or(or, |v| v.parse().unwrap());
    let (kb, ping) = (env("LB_KB", 100), env("LB_PING", 150));
    let speed = Speed::new(kb, Duration::from_millis(u64::from(ping)));
    for run in 1..=env("LB_RUNS", 3) {
        let Some(mut d) = Drive::far("far", SIZE, EN, speed, three_logs) else {
            return;
        };
        let mut w = Watch {
            name: format!("far {kb} KB/s {ping} ms, run {run}"),
            t: Instant::now(),
            bytes: 0,
        };
        d.at_last("the first pane", |a| prompt(a, "p1"));
        w.end(&d, "window opened: its first pane is there");
        d.at_last("the second pane", |a| prompt(a, "p2"));
        w.end(&d, "window opened: both panes are there");
        d.quiet();
        w.end(&d, "window opened: at rest (a second later)");

        w.begin(&d);
        d.key("cmd+shift+]");
        d.at_last("the other tab", |a| prompt(a, "p3"));
        w.end(&d, "another tab, for the first time");
        d.quiet();
        w.begin(&d);
        d.key("cmd+shift+[");
        d.at_last("the first tab", |a| prompt(a, "p1") && prompt(a, "p2"));
        w.end(&d, "back to the first tab");
        d.quiet();

        for flood in ["yes some words", "LC_ALL=C tr -dc 'a-z \\n' < /dev/urandom"] {
            d.typed(flood);
            d.key("enter");
            d.rest(4000);
            w.begin(&d);
            d.key("ctrl+c");
            d.at_last("the prompt", |a| prompt(a, "p1"));
            w.end(&d, &format!("ctrl+c to the prompt: {}", &flood[..6]));
            d.quiet();
        }

        w.begin(&d);
        d.way().cut();
        let hello = json!({ "target": "p1", "data": "echo after the cut\r" });
        d.direct().call("pane.input", hello);
        d.at_last("the connection", |a| {
            tail(a, "p1").contains("\nafter the cut") && prompt(a, "p2")
        });
        w.end(&d, "connection lost: the panes are current again");
        d.quiet();
        w.end(&d, "connection lost: at rest (a second later)");
    }
}

/// Fast enough for a test, and slow enough to tell what is sent too much.
const TEST: Speed = Speed {
    rate: 400_000.0,
    delay: Duration::from_millis(10),
    buffer: 16 * 1024,
};

impl Drive {
    /// [`three_logs`] at rest, the first tab in the window.
    fn logs(name: &str) -> Option<Drive> {
        let mut d = Drive::far(name, SIZE, EN, TEST, three_logs)?;
        d.at_last("both panes", |a| prompt(a, "p1") && prompt(a, "p2"));
        d.quiet();
        Some(d)
    }

    fn view(&mut self, pane: &str) -> &mut crate::term::PaneView {
        let key = (FAR.to_owned(), pane.to_owned());
        self.app.panes.get_mut(&key).expect("on screen")
    }

    /// Types into a pane past the link, and waits until it says `shows` there.
    fn elsewhere(&mut self, pane: &str, text: &str, shows: &str) {
        let mut s = self.direct();
        s.call("pane.input", json!({ "target": pane, "data": text }));
        s.shows(pane, shows);
    }

    /// All text of a pane, as its server has it.
    fn there(&mut self, pane: &str) -> String {
        let params = json!({ "target": pane, "scrollback": true });
        let v = self.direct().call("pane.capture", params);
        v["text"].as_str().unwrap().trim_end().to_owned()
    }

    /// The same, as far as the window has it.
    fn here(&mut self, pane: &str) -> String {
        let text = self.view(pane).term.lock().text(true, None);
        text.trim_end().to_owned()
    }

    /// What the window has of a pane is the end of what the server has.
    #[track_caller]
    fn same_end(&mut self, pane: &str) {
        let (here, there) = (self.here(pane), self.there(pane));
        if !there.ends_with(&here) {
            let last = |s: &str| s.lines().rev().take(30).collect::<Vec<_>>().join("\n");
            panic!(
                "{pane}, upwards:\n{}\n--- there:\n{}",
                last(&here),
                last(&there)
            );
        }
    }

    /// Scrolls up to the first line there is.
    fn scroll_to_top(&mut self, pane: &str) {
        let key = (FAR.to_owned(), pane.to_owned());
        let t = Instant::now();
        loop {
            let v = self.view(pane);
            v.term.lock().scroll_to_top();
            v.invalidate();
            self.app.redraw();
            self.turn();
            if !self.app.panes[&key].rest.missing() {
                self.rest(50);
                return;
            }
            assert!(t.elapsed() < Duration::from_secs(60), "no end of it");
            std::thread::sleep(Duration::from_millis(4));
        }
    }
}

/// Two screens are there after a few KB, a little more follows, and everything else when somebody
/// scrolls up or searches.
#[test]
fn a_pane_starts_with_its_screen() {
    let Some(mut d) = Drive::far("farfew", SIZE, EN, TEST, three_logs) else {
        return;
    };
    d.at_last("both panes", |a| prompt(a, "p1") && prompt(a, "p2"));
    let bytes = d.way().from_server();
    assert!(bytes < 40_000, "{bytes} bytes for two screens");
    d.at_last("some lines more", |a| {
        above(a, "p1") >= 300 && above(a, "p2") >= 300
    });
    d.quiet();
    let bytes = d.way().from_server();
    assert!(bytes < 80_000, "{bytes} bytes and nobody asked");
    for p in ["p1", "p2"] {
        let lines = above(&d.app, p);
        assert!(lines < 2000, "{p}: {lines} lines");
        d.same_end(p);
    }

    // The view stays on the lines it is on while others come above them.
    let had = above(&d.app, "p1");
    d.view("p1").term.lock().scroll(had as i32 - 100);
    d.app.redraw();
    let view = d.screen();
    d.at_last("older lines", |a| above(a, "p1") > had);
    assert_eq!(d.screen(), view);
    d.scroll_to_top("p1");
    assert_eq!(d.here("p1"), d.there("p1"));

    // The other pane is searched to its beginning.
    d.key("cmd+alt+right");
    d.until("the other pane", |a| {
        a.focused_key().is_some_and(|k| k.1 == "p2")
    });
    d.key("cmd+f");
    d.typed("unused variable");
    let all = d.there("p2").matches("unused variable").count();
    d.at_last("the whole search", |a| {
        let s = a.state.search.as_ref();
        s.is_some_and(|s| !s.busy && s.total == all)
    });
    assert_eq!(d.here("p2"), d.there("p2"));
}

/// The other computer has themes of its own, which this window does not offer.
#[test]
fn the_themes_are_those_of_this_computer() {
    let one = |s: &mut Direct| {
        s.call("session.create", json!({ "command": ["sh"] }));
    };
    let Some(mut d) = Drive::far("farthemes", SIZE, EN, TEST, one) else {
        return;
    };
    let mut theme = crate::theme::presets::night();
    theme.name = "There".into();
    let its = d.dir.join("far/themes");
    std::fs::create_dir_all(&its).unwrap();
    std::fs::write(its.join("a.json"), serde_json::to_vec(&theme).unwrap()).unwrap();
    d.at_last("its pane", |a| !a.panes.is_empty());
    d.quiet();
    let there = d.direct().call("themes.list", json!({}));
    let mut there = there["themes"].as_array().unwrap().iter();
    assert!(there.any(|t| t["name"] == "There"));
    assert!(d.app.state.themes.iter().all(|t| t.name != "There"));
}

/// The pane that was on screen before is there at once, and only what it printed since then comes.
#[test]
fn a_tab_that_was_shown_before() {
    let Some(mut d) = Drive::logs("fartab") else {
        return;
    };
    d.scroll_to_top("p1");
    let all = above(&d.app, "p1");
    assert!(all > 9000, "{all} lines");
    let whole = d.way().from_server();
    d.key("cmd+shift+]");
    d.at_last("the other tab", |a| prompt(a, "p3"));
    d.quiet();
    d.elsewhere("p1", "echo while away\r", "\nwhile away\n$");
    d.quiet();
    let bytes = d.way().from_server();
    d.key("cmd+shift+[");
    assert!(prompt(&d.app, "p1") && prompt(&d.app, "p2"), "at once");
    d.at_last("what is new", |a| tail(a, "p1").contains("\nwhile away\n$"));
    d.quiet();
    let bytes = d.way().from_server() - bytes;
    // Both screens and the state of the panes come along, and on a busy computer some of that more than once.
    assert!(
        bytes * 4 < whole,
        "{bytes} bytes for two lines, and {whole} for all of them"
    );
    let now = above(&d.app, "p1");
    assert!(now >= all, "{now} of {all} lines");
    for p in ["p1", "p2"] {
        d.same_end(p);
    }
}

/// The same after a broken connection. Until there is one again, the panes show what they showed.
#[test]
fn a_connection_that_broke() {
    let Some(mut d) = Drive::logs("farcut") else {
        return;
    };
    d.scroll_to_top("p2");
    let before = ["p1", "p2"].map(|p| above(&d.app, p));
    let bytes = d.way().from_server();
    d.way().down(true);
    d.way().cut();
    d.until("the loss", |a| !a.server_online(FAR));
    d.rest(100);
    assert!(prompt(&d.app, "p1") && prompt(&d.app, "p2"));
    d.elsewhere("p1", "seq 1 100\r", "\n100\n$");
    d.way().down(false);
    d.at_last("the connection", |a| tail(a, "p1").contains("\n100\n$"));
    d.quiet();
    let bytes = d.way().from_server() - bytes;
    assert!(bytes < 25_000, "{bytes} bytes for a hundred short lines");
    let now = ["p1", "p2"].map(|p| above(&d.app, p));
    assert!(
        now[0] >= before[0] + 100 && now[1] >= before[1],
        "{before:?}, {now:?}"
    );
    for p in ["p1", "p2"] {
        d.same_end(p);
    }
    // It goes on as before.
    d.run("echo typed", "\ntyped");
}

/// Somebody reads further up while the pane is flooded, and while the connection breaks: what they
/// read stays. Back at the end they see how it is now.
#[test]
fn a_reader_keeps_their_place() {
    let slow = Speed::new(100, Duration::from_millis(50));
    let Some(mut d) = Drive::far("farread", SIZE, EN, slow, three_logs) else {
        return;
    };
    d.at_last("both panes", |a| prompt(a, "p1") && prompt(a, "p2"));
    d.quiet();
    d.view("p1").term.lock().scroll(150);
    d.app.redraw();
    d.rest(50);
    let view = d.screen();
    // More than the pane keeps, and nothing that packs well: however slow the computer is, the connection is slower.
    // A window that got all of it would have lost what somebody reads there, like any other pane.
    let flood =
        "LC_ALL=C tr -dc 'a-z \\n' </dev/urandom | head -c 3000000; echo; echo it is over\r";
    d.elsewhere("p1", flood, "\nit is over\n$");
    d.quiet();
    assert_eq!(d.screen(), view, "after a flood");
    d.way().down(true);
    d.way().cut();
    d.until("the loss", |a| !a.server_online(FAR));
    d.elsewhere("p1", "echo after the cut\r", "\nafter the cut\n$");
    d.way().down(false);
    d.until("the connection", |a| a.server_online(FAR));
    d.quiet();
    assert_eq!(d.screen(), view, "after a cut");
    d.view("p1").term.lock().scroll_to_bottom();
    d.app.redraw();
    d.at_last("the end", |a| tail(a, "p1").contains("\nafter the cut\n$"));
    d.quiet();
    d.same_end("p1");
    // What was there before the flood is not mixed into it.
    assert!(!d.here("p1").contains("unused variable"));
}

/// Not much more than a second's worth comes before the prompt, whatever the flood is.
#[test]
fn ctrl_c_ends_a_flood() {
    let slow = Speed::new(100, Duration::from_millis(50));
    let Some(mut d) = Drive::far("farstop", SIZE, EN, slow, three_logs) else {
        return;
    };
    d.at_last("both panes", |a| prompt(a, "p1") && prompt(a, "p2"));
    d.quiet();
    for flood in ["yes some words", "LC_ALL=C tr -dc 'a-z \\n' < /dev/urandom"] {
        // On a busy computer the key takes longer, and more comes meanwhile: the least of three times counts.
        let mut least = u64::MAX;
        for _ in 0..3 {
            d.typed(flood);
            d.key("enter");
            // Before it has begun there is nothing to end, and the shell takes the key for nothing.
            d.at_last("the flood", |a| !tail(a, "p1").contains('$'));
            d.rest(3000);
            let bytes = d.way().from_server();
            d.key("ctrl+c");
            d.at_last("the prompt", |a| prompt(a, "p1"));
            least = least.min(d.way().from_server() - bytes);
            d.quiet();
            d.same_end("p1");
            if least < 160_000 {
                break;
            }
        }
        assert!(least < 160_000, "{flood}: {least} bytes before the prompt");
    }
}

/// A view that has only the end of a pane is wrapped anew like the pane.
#[test]
fn another_size() {
    let Some(mut d) = Drive::logs("farsize") else {
        return;
    };
    for size in [(700, 700), (1100, 300), (1100, 900), (500, 500)] {
        let size = winit::dpi::PhysicalSize::new(size.0, size.1);
        d.app.on_window_event(WindowEvent::Resized(size));
        d.rest(300);
        d.quiet();
        for p in ["p1", "p2"] {
            d.same_end(p);
        }
    }
    d.scroll_to_top("p1");
    d.same_end("p1");
    let (here, there) = (d.here("p1"), d.there("p1"));
    // The first line may be the end of a long one that is not all there any more.
    assert!(
        there.len() - here.len() < 200,
        "{} of {}",
        here.len(),
        there.len()
    );
}

/// What needs lines from further up gets them first: the first line in copy mode, the output of a
/// long command, a line found in another pane.
#[test]
fn what_needs_older_lines() {
    let block = |s: &mut Direct| {
        let mark = |s: &str| format!("printf '\\033]133;{s}\\007'");
        let cmd = [
            "seq 1 3000".to_owned(),
            format!("{}; printf '$ '; {}; echo a command", mark("A"), mark("B")),
            format!("{}; seq 5001 11500; {}", mark("C"), mark("D;0")),
            "exec /bin/zsh -i".to_owned(),
        ]
        .join("; ");
        let command = json!(["/bin/sh", "-c", cmd]);
        s.call(
            "session.create",
            json!({ "name": "main", "command": command }),
        );
        s.call("run", json!({ "command": command, "split": "tab" }));
        s.shows("p1", "\n11500\n$");
        s.shows("p2", "\n11500\n$");
        s.call("pane.focus", json!({ "target": "p1" }));
    };
    let Some(mut d) = Drive::far("farneed", SIZE, EN, TEST, block) else {
        return;
    };
    d.at_last("the pane", |a| prompt(a, "p1"));
    d.quiet();
    let had = above(&d.app, "p1");
    assert!(had < 6400, "{had}, and all of the output");
    d.app.run_action("block.copy_last_output", json!({}));
    assert_eq!(d.app.test_clipboard, None);
    d.at_last("the output", |a| a.test_clipboard.is_some());
    let copied = d.app.test_clipboard.take().unwrap();
    let want: Vec<String> = (5001..=11500).map(|n| n.to_string()).collect();
    assert_eq!(copied.trim_end().lines().collect::<Vec<_>>(), want);

    d.app.run_action("copy_mode.open", json!({}));
    d.key("g");
    d.key("g");
    let first = d.there("p1").lines().next().unwrap().to_owned();
    d.at_last("the first line", |a| {
        let v = &a.panes[&(FAR.to_owned(), "p1".to_owned())];
        !v.rest.missing() && v.term.lock().display_offset() > 9000
    });
    assert_eq!(d.screen().lines().next(), Some(&*first));
    d.key("escape");
    d.key("escape");

    // In a pane that was never on screen.
    d.direct()
        .call("pane.reveal", json!({ "target": "p2", "line": 1500 }));
    d.at_last("the line", |a| {
        let v = a.panes.get(&(FAR.to_owned(), "p2".to_owned()));
        v.is_some_and(|v| v.term.lock().display_offset() > 7500)
    });
    assert!(d.screen().contains("\n1501\n"), "{}", d.screen());
    assert_eq!(d.app.state.activity.len(), 0, "{:?}", d.app.state.activity);
}

/// A server that knows nothing of numbered lines sends whole snapshots, as it always did.
#[test]
fn a_server_from_before() {
    use std::os::unix::net::{UnixListener, UnixStream};
    let dir = TestDir::short("farold");
    let between = dir.join("s");
    let listener = UnixListener::bind(&between).unwrap();
    let there = dir.join("there");
    std::fs::create_dir(&there).unwrap();
    let scene = |s: &mut Direct| {
        three_logs(s);
        let info = s.call("server.info", json!({}));
        let home = info["home"].as_str().unwrap();
        std::os::unix::fs::symlink(Path::new(home).join("ladybird.sock"), there.join("s")).unwrap();
    };
    let target = there.join("s");
    // It does not hear the word `lines`, whoever says it.
    std::thread::spawn(move || {
        for near in listener.incoming() {
            let (Ok(mut near), Ok(mut far)) = (near, UnixStream::connect(&target)) else {
                return;
            };
            let (mut back, mut to) = (far.try_clone().unwrap(), near.try_clone().unwrap());
            std::thread::spawn(move || {
                let _ = std::io::copy(&mut back, &mut to);
                let _ = to.shutdown(std::net::Shutdown::Both);
            });
            std::thread::spawn(move || {
                use std::io::{Read as _, Write as _};
                let mut buf = vec![0u8; 1 << 16];
                while let Ok(n @ 1..) = near.read(&mut buf) {
                    let word = b"\"lines\":";
                    for i in 0..n.saturating_sub(word.len()) {
                        if buf[i..].starts_with(word) {
                            buf[i + 1..i + 6].copy_from_slice(b"senil");
                        }
                    }
                    if far.write_all(&buf[..n]).is_err() {
                        break;
                    }
                }
                let _ = far.shutdown(std::net::Shutdown::Both);
            });
        }
    });
    let Some(mut d) = Drive::far_by("farold2", SIZE, EN, TEST, scene, Some(&between)) else {
        return;
    };
    d.at_last("both panes", |a| prompt(a, "p1") && prompt(a, "p2"));
    d.quiet();
    for _ in 0..2 {
        for p in ["p1", "p2"] {
            assert_eq!(d.here(p), d.there(p));
        }
        d.way().cut();
        d.elsewhere("p1", "echo after the cut\r", "\nafter the cut\n$");
        d.at_last("the connection", |a| {
            tail(a, "p1").contains("\nafter the cut\n$")
        });
        d.quiet();
    }
    d.key("cmd+shift+]");
    d.at_last("the other tab", |a| prompt(a, "p3"));
    d.key("cmd+shift+[");
    d.at_last("the first tab", |a| prompt(a, "p1") && prompt(a, "p2"));
    d.run("echo typed", "\ntyped");
}
