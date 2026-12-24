//! `lb attach` and `lb ssh` when the server is far away, or the terminal, or both: how soon the screen
//! is there, that the history comes behind it whole, what a broken connection costs, and that ctrl+c
//! does not wait for everything that is still under way.
//!
//! The way is a slow one ([`SlowLink`], [`Way`]), and where a real one is needed a private OpenSSH
//! server stands at its end. [`waiting`] measures instead of testing (docs/speed.md).
#![cfg(unix)]

mod common;

use common::Server;
use common::tty::{ROWS, Tty, Way};
use lb_common::testdir::TestDir;
use lb_remote::testing::link::{SlowLink, Speed};
use lb_remote::testing::openssh::{self, KeyFormat, KeyType, Options, Sshd};
use serde_json::json;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

#[test]
#[ignore]
fn __serve() {
    common::serve_if_asked()
}

const PING: Duration = Duration::from_millis(150);
/// Whatever has to be there at once, with everything a busy computer adds.
const SOON: Duration = Duration::from_secs(5);

/// The output of a build, so many lines of it.
fn log(lines: u32) -> String {
    let crates = r#""%5d   Compiling crate-%d v0.%d.%d (%06x)\n", i, rand() * 999, rand() * 99, rand() * 99"#;
    format!(
        "awk 'BEGIN {{ srand(7); for (i = 1; i <= {lines}; i++) printf {crates}, rand() * 16777215 }}'"
    )
}

/// The shell of the pane runs `command`, and is back at its prompt. Returns what the screen ends in then,
/// which is something else every time.
fn run(srv: &Server, pane: &str, command: &str) -> String {
    static RUNS: AtomicU32 = AtomicU32::new(0);
    let n = RUNS.fetch_add(1, Ordering::Relaxed);
    let line = format!("{command}; echo done-$(({n}+0))\r");
    srv.call("pane.input", json!({ "target": pane, "data": line }));
    let end = format!("\ndone-{n}\n$");
    srv.until(60, command, || {
        srv.capture(pane).trim_end().ends_with(&end).then_some(())
    });
    end
}

/// A pane with a shell, and the output of a long build above its prompt.
fn built(srv: &Server, lines: u32) -> String {
    let r = srv.call("session.create", json!({ "command": ["sh"] }));
    let pane = r["pane"]["id"].as_str().unwrap().to_string();
    srv.call(
        "pane.resize",
        json!({ "target": pane, "cols": 100, "rows": 30 }),
    );
    run(srv, &pane, "PS1='$ '");
    run(srv, &pane, &log(lines));
    pane
}

/// The terminal's scrollback and screen are the end of what the pane has: nothing is there twice, and
/// nothing is left out. Returns the number of lines.
#[track_caller]
fn same_end(tty: &mut Tty, srv: &Server, pane: &str) -> usize {
    let params = json!({ "target": pane, "scrollback": true });
    let there = srv.call("pane.capture", params);
    let there = there["text"].as_str().unwrap().trim_end();
    let here = tty.term.text(true, None);
    let here = here.trim_end();
    if !there.ends_with(here) {
        let same = here.lines().rev().zip(there.lines().rev());
        let same = same.take_while(|(a, b)| a == b).count();
        let parts = |s: &str| {
            let up: Vec<&str> = s.lines().rev().skip(same.saturating_sub(3)).collect();
            up[..up.len().min(8)].join("\n")
        };
        panic!(
            "the last {same} lines are the same. Further up in the terminal:\n{}\n--- in the pane:\n{}",
            parts(here),
            parts(there)
        );
    }
    here.lines().count()
}

/// The history is there too. It comes after the screen, when all of it is here.
#[track_caller]
fn filled(tty: &mut Tty) {
    let rows = usize::from(ROWS);
    let took = tty.until(SOON, |t| t.text(true, None).lines().count() > rows);
    assert!(took.is_some(), "no history");
    tty.quiet();
}

/// `lb attach` in an `ssh` to the computer with the server.
fn in_an_ssh(srv: &Server, pane: &str) -> Command {
    let mut c = srv.lb_cmd();
    c.args(["attach", pane])
        .env("SSH_CONNECTION", "192.0.2.1 50000 192.0.2.2 22");
    c
}

/// `lb attach` on another computer than the server, which is at `port` here.
fn from_elsewhere(srv: &Server, port: u16, pane: &str) -> Command {
    let mut c = srv.lb_cmd();
    let v = server_file(srv);
    c.args(["--server", &format!("ws://127.0.0.1:{port}")])
        .args(["--token", v["token"].as_str().unwrap()])
        .args(["attach", pane]);
    c
}

fn server_file(srv: &Server) -> serde_json::Value {
    let file = std::fs::read_to_string(srv.home.join("server.json")).unwrap();
    serde_json::from_str(&file).unwrap()
}

/// A slow link to the port of the server.
fn link_to(srv: &Server, speed: Speed) -> SlowLink {
    let port = server_file(srv)["port"].as_u64().unwrap();
    SlowLink::tcp(port as u16, speed).unwrap()
}

/// The server's computer: a real sshd there, and a slow link to it.
struct Remote {
    link: SlowLink,
    sshd: Sshd,
    /// $HOME of the one who comes from elsewhere.
    home: PathBuf,
    key: PathBuf,
    _dir: TestDir,
}

impl Remote {
    fn start(test: &str, speed: Speed) -> Option<Remote> {
        let bin = openssh::find(test)?;
        let dir = TestDir::short("far");
        let (home, files) = (dir.join("u"), dir.join("s"));
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        std::fs::create_dir(&files).unwrap();
        let key = home.join(".ssh/id_ed25519");
        openssh::keygen(&key, KeyType::Ed25519, KeyFormat::OpenSsh, "").unwrap();
        let options = Options {
            authorized: std::fs::read_to_string(home.join(".ssh/id_ed25519.pub")).unwrap(),
            ..Options::default()
        };
        let sshd = Sshd::start(&bin, &files, &options).unwrap();
        let link = SlowLink::tcp(sshd.port(), speed).unwrap();
        let known = sshd.known_hosts("127.0.0.1", KeyType::Ed25519).unwrap();
        let known = known.replace(&format!(":{} ", sshd.port()), &format!(":{} ", link.port()));
        std::fs::write(home.join(".ssh/known_hosts"), known).unwrap();
        Some(Remote {
            link,
            sshd,
            home,
            key,
            _dir: dir,
        })
    }

    /// `lb ssh` from elsewhere.
    fn lb_ssh(&self, srv: &Server, pane: &str) -> Command {
        let mut c = Command::new(srv.lb_cmd().get_program());
        c.arg("--home")
            .arg(self.home.join("lb"))
            .args(["ssh", "-p", &self.link.port().to_string()])
            .args(["-l", &openssh::user().unwrap(), "127.0.0.1"])
            .args(["--remote-home", srv.home.to_str().unwrap()])
            .args(["--no-agent", "--attach", pane])
            .env("HOME", &self.home)
            .env("LB_SSH_NO_TTY", "1")
            .env("LADYBIRD_NO_OSASCRIPT", "1")
            .current_dir(&self.home);
        for k in [
            "SSH_AUTH_SOCK",
            "SSH_CONNECTION",
            "SSH_TTY",
            "LADYBIRD_SSH",
            "LADYBIRD_SSH_CONFIG",
            "LADYBIRD_SERVER",
            "LADYBIRD_PANE",
            "LADYBIRD_HOME",
        ] {
            c.env_remove(k);
        }
        c
    }

    /// OpenSSH's `ssh`, with `lb attach` at the other end.
    fn ssh(&self, srv: &Server, pane: &str) -> Command {
        let lb = srv.lb_cmd();
        let lb = lb.get_program().to_str().unwrap();
        let mut c = Command::new("ssh");
        c.args([
            "-F",
            "/dev/null",
            "-tt",
            "-p",
            &self.link.port().to_string(),
        ])
        .args(["-l", &openssh::user().unwrap(), "-i"])
        .arg(&self.key)
        .args(["-o", "IdentitiesOnly=yes", "-o", "IdentityAgent=none", "-o"])
        .arg(format!(
            "UserKnownHostsFile={}",
            self.home.join(".ssh/known_hosts").display()
        ))
        .arg("127.0.0.1")
        .arg(format!(
            "LADYBIRD_NO_OSASCRIPT=1 exec '{lb}' --home '{}' attach {pane}",
            srv.home.display()
        ))
        .env_remove("SSH_AUTH_SOCK");
        c
    }
}

/// Something that never ends and does not repeat, so that packing it is of little use.
const LETTERS: &str = "LC_ALL=C tr -dc 'a-z \\n' < /dev/urandom";

/// Lets `command` flood the pane for a while. Returns how long it takes from ctrl+c to the prompt.
fn out_of(tty: &mut Tty, command: &str) -> Duration {
    tty.send(&format!("{command}\r"));
    tty.pump(Duration::from_secs(4));
    let read = tty.read;
    tty.send("\x03");
    let took = tty.until(Duration::from_secs(60), |t| {
        t.text(false, None).trim_end().ends_with("\n$")
    });
    let took = took.unwrap_or_else(|| panic!("no prompt after {command}"));
    eprintln!("{command:.10}: {took:?} and {} bytes", tty.read - read);
    tty.quiet();
    took
}

/// 440 KB of history over a link of 100 KB/s, whose buffers hold 2 MiB.
#[test]
fn a_terminal_far_away() {
    let srv = Server::start("farterm");
    let pane = built(&srv, 8000);
    let mut tty = Tty::start(in_an_ssh(&srv, &pane), Way::ssh(100, PING));
    let first = tty.shows("done-");
    let bytes = tty.read;
    assert!(first < SOON && bytes < 10_000, "{first:?}, {bytes} bytes");
    // As much history as comes in a moment, in its place.
    filled(&mut tty);
    let lines = same_end(&mut tty, &srv, &pane);
    assert!((300..3000).contains(&lines), "{lines} lines");
    assert!(tty.read < 100_000, "{} bytes", tty.read);
    // Ctrl+c, with 2 MiB of buffers on the way.
    for command in ["yes some words", LETTERS] {
        let took = out_of(&mut tty, command);
        assert!(took < SOON, "{command}: {took:?}");
    }
    // Another size.
    tty.resize(80, 24);
    tty.send("echo narrow\r");
    tty.shows("\nnarrow\n$");
    tty.quiet();
    assert_eq!(
        tty.term.text(false, None).trim_end(),
        srv.capture(&pane).trim_end()
    );
    // Away in the middle of it. What the terminal still answers is not for the shell behind.
    tty.send("yes\r");
    tty.pump(Duration::from_secs(1));
    tty.send("\x1c");
    let status = tty.ended(SOON);
    assert!(status.success(), "{status}");
    assert_eq!(tty.left_over(), "");
    // And none of it was for the pane.
    srv.call("pane.input", json!({ "target": pane, "data": "\u{3}" }));
    run(&srv, &pane, "cat -v < /dev/null");
    assert!(!srv.capture(&pane).contains("0n"), "{}", srv.capture(&pane));
}

/// A terminal that never says anything gets the same, only later.
#[test]
fn a_terminal_that_does_not_answer() {
    let srv = Server::start("farmute");
    let pane = built(&srv, 4000);
    let mut tty = Tty::start(in_an_ssh(&srv, &pane), Way::ssh(1000, PING));
    tty.answers = false;
    tty.shows("done-");
    tty.quiet();
    // Until it is clear that no answer comes.
    tty.pump(Duration::from_secs(4));
    let lines = same_end(&mut tty, &srv, &pane);
    assert!((300..3000).contains(&lines), "{lines} lines");
    let took = out_of(&mut tty, "yes some words");
    assert!(took < Duration::from_secs(10), "{took:?}");
    tty.send("\x1c");
    assert!(tty.ended(SOON).success());
    assert_eq!(tty.left_over(), "");
}

#[test]
fn a_server_far_away() {
    let srv = Server::start("farsrv");
    let pane = built(&srv, 8000);
    let link = link_to(&srv, Speed::new(100, PING));
    let mut tty = Tty::start(from_elsewhere(&srv, link.port(), &pane), Way::NEAR);
    let first = tty.shows("done-");
    let bytes = link.from_server();
    assert!(first < SOON && bytes < 10_000, "{first:?}, {bytes} bytes");
    filled(&mut tty);
    let lines = same_end(&mut tty, &srv, &pane);
    assert!(lines > 300, "{lines} lines");
    assert!(link.from_server() < 200_000, "{} bytes", link.from_server());
    for command in ["yes some words", LETTERS] {
        let took = out_of(&mut tty, command);
        assert!(took < SOON, "{command}: {took:?}");
    }
    same_screen(&mut tty, &srv, &pane);
    tty.send("\x1c");
    assert!(tty.ended(SOON).success());
}

#[track_caller]
fn same_screen(tty: &mut Tty, srv: &Server, pane: &str) {
    let (here, there) = (tty.term.text(false, None), srv.capture(pane));
    assert_eq!(here.trim_end(), there.trim_end());
}

/// What the pane says while its history is still on the way comes after that.
#[test]
fn output_while_the_history_comes() {
    let srv = Server::start("farbusy");
    let pane = built(&srv, 8000);
    let link = link_to(&srv, Speed::new(100, PING));
    let mut tty = Tty::start(from_elsewhere(&srv, link.port(), &pane), Way::NEAR);
    tty.shows("done-");
    let more = json!({ "target": pane, "data": "seq 1 200\r" });
    srv.call("pane.input", more);
    tty.shows("\n200\n$");
    tty.quiet();
    let lines = same_end(&mut tty, &srv, &pane);
    assert!(lines > 300, "{lines} lines");
}

/// It ends while history is on the way: the last words are not lost.
#[test]
fn a_pane_that_ends_while_the_history_comes() {
    let srv = Server::start("farend");
    let pane = built(&srv, 8000);
    let link = link_to(&srv, Speed::new(50, PING));
    let mut tty = Tty::start(from_elsewhere(&srv, link.port(), &pane), Way::NEAR);
    tty.shows("done-");
    // Not the `exit` of the shell itself: some say that word then.
    let end = "exec sh -c 'seq 1 60; echo last words; exit 3'\r";
    srv.call("pane.input", json!({ "target": pane, "data": end }));
    let status = tty.ended(Duration::from_secs(20));
    assert_eq!(status.code(), Some(3));
    let text = tty.term.text(true, None);
    let end = format!("\n59\n60\nlast words\n\n[{pane} exited with 3]");
    assert!(text.trim_end().ends_with(&end), "{text}");
}

/// The window changes its size before the first screen is there, and again right after it.
#[test]
fn another_size_while_the_history_comes() {
    let srv = Server::start("farsize");
    let pane = built(&srv, 4000);
    let link = link_to(&srv, Speed::new(100, PING));
    let mut tty = Tty::start(from_elsewhere(&srv, link.port(), &pane), Way::NEAR);
    tty.pump(Duration::from_millis(400));
    tty.resize(90, 28);
    tty.shows("done-");
    tty.resize(70, 20);
    tty.quiet();
    tty.send("echo narrow\r");
    tty.shows("\nnarrow\n$");
    tty.quiet();
    same_screen(&mut tty, &srv, &pane);
    let lines = tty.term.text(true, None).lines().count();
    assert!(lines > 300, "{lines} lines");
}

/// All lines are wrapped anew then, which are more on the server than here, so they have other numbers.
/// The end of a flood is behind what the terminal has all the same: no line comes twice, and none
/// of the last ones is left out.
#[test]
fn another_size_and_then_a_flood() {
    const WORDS: &str = " and as many words as it takes for a line that is on its way for a while";
    let srv = Server::start("farwrap");
    let pane = built(&srv, 8000);
    let link = link_to(&srv, Speed::new(100, PING));
    let mut tty = Tty::start(from_elsewhere(&srv, link.port(), &pane), Way::NEAR);
    tty.shows("done-");
    filled(&mut tty);
    // Too much for the link, and fewer lines than the server has less of when the window gets wide.
    for (cols, name) in [(30, "narrow"), (100, "wide"), (36, "again")] {
        tty.resize(cols, 30);
        tty.quiet();
        tty.send(&format!(
            "awk 'BEGIN {{ for (i = 1; i <= 5000; i++) print i \"{WORDS}\" }}'; echo {name}\r"
        ));
        tty.shows(&format!("\n{name}\n$"));
        tty.quiet();
        same_screen(&mut tty, &srv, &pane);
        let text = tty.term.text(true, None);
        let up = text.trim_end().lines().rev().skip(2);
        let numbers: Vec<usize> = up
            .map_while(|l| l.strip_suffix(WORDS)?.parse().ok())
            .collect();
        let end = numbers.iter().zip((1..=5000).rev());
        let end = end.take_while(|(a, b)| **a == *b).count();
        // 64 rows come with the screen, and the first line of them may be cut.
        let whole = (64 + 28) / (4 + WORDS.len()).div_ceil(cols.into()) - 1;
        eprintln!("{name}: {} lines, {end} of them at the end", numbers.len());
        assert!(end >= whole, "{name}: only {end} of {whole} are there");
        assert!(numbers.is_sorted_by(|a, b| a > b), "{name}: {numbers:?}");
    }
}

/// The link is cut, more than once, and what the pane says meanwhile is all that comes when it is back:
/// not more than `most` bytes, however long the history is.
fn comes_back(tty: &mut Tty, link: &SlowLink, name: &str, srv: &Server, pane: &str, most: u64) {
    tty.shows("done-");
    filled(tty);
    let before = same_end(tty, srv, pane);
    assert!(before > 300, "{before} lines");
    let lost = format!("Connection lost, trying again (ctrl+c: do not wait): {name}");
    // Nothing new, a few lines, more than fit the screen.
    for lines in [0, 3, 120] {
        link.down(true);
        link.cut();
        tty.shows(&lost);
        // Typed at a time when it goes nowhere: not kept for later.
        tty.send("rm nothing\r");
        let end = run(srv, pane, &format!("seq 1 {lines}"));
        let bytes = link.from_server();
        link.down(false);
        tty.shows(&end);
        tty.until(SOON, |t| !t.text(false, None).contains(&lost));
        tty.quiet();
        let bytes = link.from_server() - bytes;
        eprintln!("{lines} lines: {bytes} bytes");
        assert!(bytes < most, "{lines} lines: {bytes} bytes");
        same_end(tty, srv, pane);
        assert!(!srv.capture(pane).contains("rm nothing"));
    }
    assert!(same_end(tty, srv, pane) > before + 100);
    // The window gets narrow meanwhile. The history is wrapped anew, and none of it comes again.
    let built = |t: &mut Tty| t.term.text(true, None).matches("Compiling").count();
    let had = built(tty);
    link.down(true);
    link.cut();
    tty.shows(&lost);
    tty.resize(40, 30);
    let end = run(srv, pane, "seq 1 50");
    link.down(false);
    tty.shows(&end);
    tty.quiet();
    same_screen(tty, srv, pane);
    assert_eq!(built(tty), had);
    let new: String = (1..=50).map(|n| format!("{n}\n")).collect();
    let text = tty.term.text(true, None);
    assert!(
        text.trim_end().ends_with(&(new + end.trim_start())),
        "{text}"
    );
    // So much that only the end of it comes.
    link.down(true);
    link.cut();
    tty.shows("Connection lost, trying again");
    let end = run(
        srv,
        pane,
        "awk 'BEGIN { for (i = 1; i <= 8000; i++) print \"row\", i, rand(), rand() }'",
    );
    let bytes = link.from_server();
    link.down(false);
    tty.shows(&end);
    tty.quiet();
    let bytes = link.from_server() - bytes;
    let text = tty.term.text(true, None);
    let row = |l: &str| l.strip_prefix("row ")?.split(' ').next()?.parse().ok();
    let rows: Vec<u32> = text.lines().filter_map(row).collect();
    eprintln!("8000 lines: {bytes} bytes, {} of the lines", rows.len());
    assert!(bytes < most + 40_000, "{bytes} bytes");
    assert!((1000..8000).contains(&rows.len()), "{} lines", rows.len());
    assert!(
        (1..=8000)
            .rev()
            .zip(rows.iter().rev())
            .all(|(a, b)| a == *b)
    );
    assert_eq!(built(tty), had);
    // The program ends while nobody is there.
    link.down(true);
    link.cut();
    // There is not more room for it now.
    tty.shows("Connection lost, trying again");
    let end = "exec sh -c 'echo last words; exit 3'\r";
    srv.call("pane.input", json!({ "target": pane, "data": end }));
    srv.until(20, "the end of the program", || {
        (srv.pane(pane)["exit_code"] == 3).then_some(())
    });
    link.down(false);
    assert_eq!(tty.ended(Duration::from_secs(30)).code(), Some(3));
    let text = tty.term.text(false, None);
    let end = format!("\nlast words\n\n[{pane} exited with 3]");
    assert!(text.trim_end().ends_with(&end), "{text}");
}

#[test]
fn lb_attach_comes_back_for_what_is_new() {
    let srv = Server::start("farwsback");
    let pane = built(&srv, 8000);
    let link = link_to(&srv, Speed::new(200, PING));
    let mut tty = Tty::start(from_elsewhere(&srv, link.port(), &pane), Way::NEAR);
    let name = format!("ws://127.0.0.1:{}", link.port());
    comes_back(&mut tty, &link, &name, &srv, &pane, 6_000);
}

/// The same with a real sshd at the end of the link, which takes some 7,000 bytes before it does
/// anything.
#[test]
fn lb_ssh_comes_back_for_what_is_new() {
    let Some(far) = Remote::start("lb_ssh_comes_back_for_what_is_new", Speed::new(200, PING))
    else {
        return;
    };
    let srv = Server::start("farback");
    let pane = built(&srv, 8000);
    let mut tty = Tty::start(far.lb_ssh(&srv, &pane), Way::NEAR);
    comes_back(&mut tty, &far.link, "127.0.0.1", &srv, &pane, 14_000);
}

/// Ctrl+c while there is no connection ends the waiting, and not what runs in the pane.
#[test]
fn nobody_has_to_wait_for_a_connection() {
    let Some(far) = Remote::start(
        "nobody_has_to_wait_for_a_connection",
        Speed::new(1000, PING),
    ) else {
        return;
    };
    let srv = Server::start("fargone");
    let pane = built(&srv, 100);
    let mut tty = Tty::start(far.lb_ssh(&srv, &pane), Way::NEAR);
    tty.shows("done-");
    tty.send("sleep 60\r");
    tty.quiet();
    far.link.down(true);
    far.link.cut();
    tty.shows("Connection lost, trying again (ctrl+c: do not wait): 127.0.0.1");
    tty.send("\x03");
    assert_eq!(tty.ended(SOON).code(), Some(1));
    let text = tty.term.text(false, None);
    let hint = format!("the pane keeps running: lb ssh 127.0.0.1 --attach {pane}");
    assert!(text.contains(&hint), "{text}");
    assert!(srv.capture(&pane).trim_end().ends_with("$ sleep 60"));
}

/// The whole way for real: OpenSSH's client and server, and all that is between them and the terminal.
#[test]
fn an_ssh_to_the_server() {
    let Some(far) = Remote::start("an_ssh_to_the_server", Speed::new(100, PING)) else {
        return;
    };
    let srv = Server::start("farssh");
    let pane = built(&srv, 8000);
    let mut tty = Tty::start(far.ssh(&srv, &pane), Way::NEAR);
    tty.shows("done-");
    filled(&mut tty);
    let lines = same_end(&mut tty, &srv, &pane);
    assert!((300..3000).contains(&lines), "{lines} lines");
    for command in ["yes some words", LETTERS] {
        let took = out_of(&mut tty, command);
        assert!(took < SOON, "{command}: {took:?}\n{}", far.sshd.log());
    }
    same_screen(&mut tty, &srv, &pane);
    tty.send("\x1c");
    assert!(tty.ended(SOON).success());
    assert_eq!(tty.left_over(), "");
}

/// This `lb` and the servers of earlier versions, which number no lines: `LB_OLD_BINS`, as in
/// tests/two_versions.rs.
#[test]
#[ignore = "needs the programs of earlier versions"]
fn real_older_servers() {
    let dir = std::env::var_os("LB_OLD_BINS").expect("LB_OLD_BINS=DIR");
    let mut all: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.join("ladybirdd").exists())
        .collect();
    all.sort();
    assert!(!all.is_empty(), "no VERSION/ladybirdd in LB_OLD_BINS");
    for bins in all {
        let version = bins.file_name().unwrap().to_string_lossy().into_owned();
        let mut srv = Server::of("farold", Some(bins));
        srv.bins = None;
        let link = link_to(&srv, Speed::new(400, PING));
        for who in ["server", "terminal"] {
            // Each time a pane of its own: a flood takes the place of the log.
            let pane = built(&srv, 2000);
            let (lb, way) = if who == "server" {
                (from_elsewhere(&srv, link.port(), &pane), Way::NEAR)
            } else {
                (in_an_ssh(&srv, &pane), Way::ssh(400, PING))
            };
            let mut tty = Tty::start(lb, way);
            let first = tty.shows("done-");
            filled(&mut tty);
            let lines = same_end(&mut tty, &srv, &pane);
            eprintln!("{version}, {who} far away: the screen after {first:?}, {lines} lines");
            assert!(lines > 300, "{version}, {who}: {lines} lines");
            let took = out_of(&mut tty, "yes some words");
            eprintln!("{version}, {who} far away: the prompt after {took:?}");
            same_screen(&mut tty, &srv, &pane);
            tty.send("\x1c");
            assert!(tty.ended(SOON).success());
        }
    }
}

/// Not a test: what the user waits for at `LB_KB` (100) thousand bytes a second, an answer taking
/// `LB_PING` (150) ms, `LB_RUNS` (3) times. `LB_BINS`: a folder with `lb` and `ladybirdd` of another
/// version, to compare with. Each line: who is far away, what, milliseconds, bytes that came.
#[test]
#[ignore = "a measurement"]
fn waiting() {
    let env = |name: &str, or: u32| std::env::var(name).map_or(or, |v| v.parse().unwrap());
    let (kb, ping) = (env("LB_KB", 100), env("LB_PING", 150));
    let ping = Duration::from_millis(ping.into());
    let speed = Speed::new(kb, ping);
    let bins = std::env::var_os("LB_BINS").map(PathBuf::from);
    for run in 1..=env("LB_RUNS", 3) {
        let srv = Server::of("farwait", bins.clone());
        let name = |who: &str| format!("{who} {kb} KB/s, run {run}");

        // Each time a pane of its own: a flood takes the place of the log.
        let pane = built(&srv, 8000);
        let tty = || Tty::start(in_an_ssh(&srv, &pane), Way::ssh(kb, ping));
        waits(&name("terminal"), tty, &|tty| tty.read as u64);

        let pane = built(&srv, 8000);
        let link = link_to(&srv, speed);
        let tty = || Tty::start(from_elsewhere(&srv, link.port(), &pane), Way::NEAR);
        waits(&name("server"), tty, &|_| link.from_server());

        let pane = built(&srv, 8000);
        let far = Remote::start("waiting", speed).expect("an OpenSSH server");
        let tty = || Tty::start(far.lb_ssh(&srv, &pane), Way::NEAR);
        let bytes = |_: &Tty| far.link.from_server();
        let mut tty = waits(&name("lb ssh"), tty, &bytes);
        let before = far.link.from_server();
        far.link.cut();
        srv.call(
            "pane.input",
            json!({ "target": pane, "data": "echo after the cut\r" }),
        );
        let after = tty.shows("\nafter the cut\n$");
        let came = far.link.from_server() - before;
        print(
            &name("lb ssh"),
            "connection lost: current again",
            after,
            came,
        );
        tty.quiet();
        let came = far.link.from_server() - before;
        print(
            &name("lb ssh"),
            "connection lost: all that came",
            after,
            came,
        );
    }
}

fn print(name: &str, what: &str, took: Duration, bytes: u64) {
    println!(
        "far {name}: {what:<34} {:>7} ms {bytes:>9} bytes",
        took.as_millis()
    );
}

/// `bytes`: that came to the far end so far.
fn waits(name: &str, start: impl Fn() -> Tty, bytes: &dyn Fn(&Tty) -> u64) -> Tty {
    let t = std::time::Instant::now();
    let mut tty = start();
    let long = Duration::from_secs(120);
    let at_prompt = |t: &mut lb_term::Terminal| t.text(false, None).trim_end().ends_with("\n$");
    tty.until(long, |t| {
        t.text(false, None).contains("done-") && at_prompt(t)
    })
    .expect("the screen");
    print(name, "attached: the screen", t.elapsed(), bytes(&tty));
    let mut last = (t.elapsed(), tty.read);
    while t.elapsed() - last.0 < Duration::from_secs(2) {
        tty.pump(Duration::from_millis(10));
        if tty.read != last.1 {
            last = (t.elapsed(), tty.read);
        }
    }
    print(name, "attached: at rest", last.0, bytes(&tty));
    let lines = tty.term.text(true, None).lines().count();
    println!("far {name}: {lines} lines are there");
    for flood in ["yes some words", LETTERS] {
        tty.send(&format!("{flood}\r"));
        tty.pump(Duration::from_secs(4));
        let before = bytes(&tty);
        tty.send("\x03");
        let took = tty.until(long, at_prompt).expect("the prompt");
        let what = format!("ctrl+c to the prompt: {}", &flood[..6]);
        print(name, &what, took, bytes(&tty) - before);
        tty.quiet();
    }
    tty
}
