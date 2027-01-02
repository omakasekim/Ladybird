//! A web page on a slow link while a pane floods. After ctrl+c the screen has to follow within a
//! few seconds, whatever was printed; other panes and other connections must not wait for the flood,
//! and what was left out must be there in the end.
//!
//! The client here takes a limited number of bytes a second and acks them as the page does
//! (`web/app.js`). A terminal behind it shows what the user would see.

mod common;

use common::{Client, Frame, Home, Server};
use lb_proto::frame::{KIND_OUTPUT, KIND_SNAPSHOT, KIND_SNAPSHOT_Z, decode_data};
use lb_term::Terminal;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::ErrorKind;
use std::sync::{PoisonError, RwLock, RwLockReadGuard};
use std::time::{Duration, Instant};

/// What the page asks for.
const WINDOW: u32 = 128 * 1024;
const LINES: usize = 5000;
/// What a phone gets on a bad day, in bytes a second.
const RATE: f64 = 100_000.0;
const LAN: f64 = 1e9;

struct View {
    term: Terminal,
    unacked: u32,
    output: usize,
    snapshots: Vec<usize>,
}

struct Page {
    c: Client,
    rate: f64,
    /// When the link is free again.
    free: Instant,
    views: HashMap<u32, View>,
    /// Requests on their way: id → pane.
    attaching: HashMap<u64, u32>,
    next: u64,
}

impl Page {
    fn open(srv: &Server, rate: f64) -> Page {
        let mut c = srv.client();
        c.call("conn.binary", json!({ "deflate": true }));
        c.call("conn.flow", json!({ "window": WINDOW, "lines": LINES }));
        c.s.set_read_timeout(Some(Duration::from_millis(5)))
            .unwrap();
        Page {
            c,
            rate,
            free: Instant::now(),
            views: HashMap::new(),
            attaching: HashMap::new(),
            next: 1 << 32,
        }
    }

    /// The first time not more than takes a moment, and `whole` when somebody scrolls up that far.
    /// Returns once the answer is there.
    fn attach(&mut self, pane: &str, whole: bool) -> u32 {
        let n: u32 = pane[1..].parse().unwrap();
        let mut params = json!({ "target": pane, "lines": LINES });
        if !whole {
            params["bytes"] = json!(WINDOW);
        }
        self.next += 1;
        let id = self.next;
        self.c
            .send_json(&json!({ "id": id, "method": "pane.attach", "params": params }));
        self.attaching.insert(id, n);
        let t = Instant::now();
        while self.attaching.contains_key(&id) {
            self.pump(Duration::from_millis(5));
            assert!(t.elapsed() < Duration::from_secs(60), "no answer");
        }
        n
    }

    /// Read for `d`, as fast as the link.
    fn pump(&mut self, d: Duration) {
        let end = Instant::now() + d;
        let mut tmp = [0u8; 4096];
        while Instant::now() < end {
            match common::read_on(&mut self.c.s, &mut tmp) {
                Ok(0) => panic!("server closed the connection"),
                Ok(n) => {
                    self.c.buf_extend(&tmp[..n]);
                    // After a sleep that took too long (a virtual Mac may take 100 ms for 20) the next reads
                    // make up for it.
                    self.free += Duration::from_secs_f64(n as f64 / self.rate);
                    std::thread::sleep(self.free.saturating_duration_since(Instant::now()));
                }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    self.free = Instant::now();
                }
                Err(e) => panic!("read: {e}"),
            }
            while let Some(f) = self.c.next_buffered() {
                match f {
                    Frame::Json(v) => self.answer(&v),
                    Frame::Bin(p) => self.data(&p),
                }
            }
        }
    }

    fn answer(&mut self, v: &Value) {
        let id = v["id"].as_u64().unwrap_or(0);
        let Some(pane) = self.attaching.remove(&id) else {
            return;
        };
        let r = &v["result"];
        let size = |k: &str| r["pane"][k].as_u64().unwrap_or_else(|| panic!("{v}")) as u16;
        let z = r["snapshot_z_b64"].as_str();
        let text = z.unwrap_or_else(|| r["snapshot_b64"].as_str().unwrap());
        let bytes = common::unb64(text);
        let mut term = Terminal::new(size("cols"), size("rows"), LINES);
        match z {
            Some(_) => term.feed(&inflate(&bytes)),
            None => term.feed(&bytes),
        };
        let view = View {
            term,
            unacked: 0,
            output: 0,
            snapshots: Vec::new(),
        };
        self.views.insert(pane, view);
        self.ack(pane, text.len());
    }

    fn ack(&mut self, pane: u32, bytes: usize) {
        let v = self.views.get_mut(&pane).unwrap();
        v.unacked += bytes as u32;
        if v.unacked >= WINDOW / 4 {
            self.c.send_ack(pane, v.unacked);
            v.unacked = 0;
        }
    }

    fn data(&mut self, p: &[u8]) {
        let Some((kind, pane, data)) = decode_data(p) else {
            return;
        };
        let Some(v) = self.views.get_mut(&pane) else {
            return;
        };
        match kind {
            KIND_OUTPUT => {
                v.output += data.len();
                v.term.feed(data);
            }
            KIND_SNAPSHOT | KIND_SNAPSHOT_Z => {
                v.snapshots.push(data.len());
                let (cols, rows) = (v.term.cols(), v.term.rows());
                v.term = Terminal::new(cols, rows, LINES);
                if kind == KIND_SNAPSHOT {
                    v.term.feed(data);
                } else {
                    v.term.feed(&inflate(data));
                }
            }
            _ => return,
        }
        self.ack(pane, data.len());
    }

    /// Read until `pane` shows `text`; how long that took.
    fn until(&mut self, pane: u32, text: &str, most: Duration) -> Option<Duration> {
        let t = Instant::now();
        while t.elapsed() < most {
            self.pump(Duration::from_millis(10));
            if self.views[&pane].term.text(false, None).contains(text) {
                return Some(t.elapsed());
            }
        }
        None
    }

    /// Press ctrl+c and give the next command: how long until its answer is on the screen.
    fn stop(&mut self, pane: u32, name: &str) -> Duration {
        let v = self.views.get_mut(&pane).unwrap();
        (v.output, v.snapshots) = (0, Vec::new());
        self.c.send_input(pane, b"\x03");
        let line = format!("echo stopped-{name}-$((1+1))\n");
        self.c.send_input(pane, line.as_bytes());
        let answer = format!("stopped-{name}-2");
        let took = self.until(pane, &answer, Duration::from_secs(60));
        let v = &self.views[&pane];
        eprintln!(
            "{name}: the answer after {took:?}; {} bytes of output and snapshots of {:?} bytes until then",
            v.output, v.snapshots
        );
        took.unwrap_or(Duration::MAX)
    }

    /// Once the pane is quiet: what the page has is the end of what the server has.
    fn same_as(&mut self, c: &mut Client, pane: u32) {
        self.pump(Duration::from_millis(700));
        let r = c.call(
            "pane.capture",
            json!({ "target": format!("p{pane}"), "scrollback": true }),
        );
        let all = r["text"].as_str().unwrap().trim_end().to_string();
        let term = &self.views[&pane].term;
        let here = term.text(true, None);
        let here = here.trim_end();
        assert!(
            all.ends_with(here),
            "{} lines here, {} there, which end so:\n{}\n---\n{}",
            here.lines().count(),
            all.lines().count(),
            tail(here),
            tail(&all)
        );
    }
}

fn tail(s: &str) -> String {
    let lines: Vec<&str> = s.lines().collect();
    lines[lines.len().saturating_sub(30)..].join("\n")
}

fn inflate(z: &[u8]) -> Vec<u8> {
    miniz_oxide::inflate::decompress_to_vec(z).unwrap()
}

fn shell(c: &mut Client) -> String {
    let r = c.call("session.create", json!({ "command": ["sh"] }));
    r["pane"]["id"].as_str().unwrap().to_string()
}

/// Whoever floods has the computer together with others, but not with the one client that has to keep up.
static COMPUTER: RwLock<()> = RwLock::new(());

fn with_others() -> RwLockReadGuard<'static, ()> {
    COMPUTER.read().unwrap_or_else(PoisonError::into_inner)
}

const YES: &str = "yes \"$(seq 1 40 | tr '\\n' ' ')\"";
/// Not a loop of the shell: ctrl+c between two commands can get lost there, and the loop goes on.
const RANDOM: &str = "yes random.txt | xargs cat";

/// 10,000 lines that shrink by a quarter at best.
fn random_lines(home: &Home) {
    let digits = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut x = 0x2545_f491_4f6c_dd1d_u64;
    let mut out = Vec::with_capacity(780_000);
    for _ in 0..10_000 {
        for _ in 0..77 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            out.push(digits[(x >> 32) as usize % 64]);
        }
        out.push(b'\n');
    }
    std::fs::write(home.dir.join("user/random.txt"), out).unwrap();
}

/// Not more than a few seconds, every time.
const SOON: Duration = Duration::from_secs(4);

/// Run `cmd` for a few seconds and stop it, five times.
fn out_of_a_flood(name: &str, cmd: &str) {
    let _shared = with_others();
    let home = Home::new(name);
    random_lines(&home);
    let srv = Server::start(&home);
    let mut page = Page::open(&srv, RATE);
    let mut c = srv.client();
    let id = shell(&mut c);
    let pane = page.attach(&id, false);
    let mut took = Vec::new();
    for k in 0..5 {
        page.c.send_input(pane, format!("{cmd}\n").as_bytes());
        let t = Instant::now();
        page.pump(Duration::from_millis(2500 + 170 * k));
        // Too much for this link: output was left out, or a lot of it came.
        let flood =
            |p: &Page| !p.views[&pane].snapshots.is_empty() || p.views[&pane].output > 150_000;
        while !flood(&page) {
            page.pump(Duration::from_millis(50));
            assert!(
                t.elapsed() < Duration::from_secs(60),
                "round {k}: neither a snapshot nor much output has come through in a minute"
            );
        }
        took.push(page.stop(pane, &format!("{name}-{k}")));
        assert!(took[k as usize] < Duration::MAX, "{took:?}");
        page.same_as(&mut c, pane);
    }
    assert!(took.iter().all(|t| *t < SOON), "{took:?}");
    // The rest of the history when somebody scrolls up that far.
    page.attach(&id, true);
    page.same_as(&mut c, pane);
    assert_eq!(page.views[&pane].term.history_size(), LINES);
}

#[test]
fn the_screen_follows_ctrl_c_out_of_a_flood() {
    out_of_a_flood("slowlink", YES);
}

/// The same with a history that is big even when it is compressed.
#[test]
fn a_history_that_compresses_badly_does_not_hold_it_up() {
    out_of_a_flood("slowrand", RANDOM);
}

/// A phone finds the network again, or somebody opens the page to look what is going on.
#[test]
fn a_page_that_comes_in_the_middle_of_a_flood() {
    let _shared = with_others();
    for (name, cmd) in [("lateyes", YES), ("laterandom", RANDOM)] {
        let home = Home::new(name);
        random_lines(&home);
        let srv = Server::start(&home);
        let mut c = srv.client();
        let id = shell(&mut c);
        c.call(
            "pane.input",
            json!({ "target": id, "data": format!("{cmd}\n") }),
        );
        std::thread::sleep(Duration::from_secs(3));
        let mut page = Page::open(&srv, RATE);
        let t = Instant::now();
        let pane = page.attach(&id, false);
        let there = t.elapsed();
        eprintln!("{name}: attached after {there:?}");
        let took = page.stop(pane, name);
        assert!(there < SOON && took < SOON, "{there:?}, {took:?}");
        page.same_as(&mut c, pane);
    }
}

/// Panes that do not flood: one beside the flood on the same slow link, one on another connection.
#[test]
fn a_flood_does_not_hold_up_other_panes() {
    let _shared = with_others();
    let home = Home::new("slowecho");
    let srv = Server::start(&home);
    let mut page = Page::open(&srv, RATE);
    let mut c = srv.client();
    let flood = shell(&mut c);
    let beside = shell(&mut c);
    let other = shell(&mut c);
    let flood = page.attach(&flood, false);
    let beside = page.attach(&beside, false);
    let mut near = Page::open(&srv, LAN);
    let other = near.attach(&other, false);
    page.c.send_input(flood, format!("{YES}\n").as_bytes());
    page.pump(Duration::from_secs(1));
    // The fast connection gets a thread of its own, or the slow link's sleeps would be measured.
    let fast = std::thread::spawn(move || {
        let mut worst = Duration::ZERO;
        for k in 0..60 {
            near.c
                .send_input(other, format!("echo near-{k}-$((1+1))\n").as_bytes());
            let t = near.until(other, &format!("near-{k}-2"), Duration::from_secs(30));
            worst = worst.max(t.expect("an echo on the other connection"));
            near.pump(Duration::from_millis(50));
        }
        worst
    });
    let mut worst = Duration::ZERO;
    for k in 0..4 {
        page.c
            .send_input(beside, format!("echo beside-{k}-$((1+1))\n").as_bytes());
        let t = page.until(beside, &format!("beside-{k}-2"), Duration::from_secs(60));
        worst = worst.max(t.expect("an echo beside the flood"));
        page.pump(Duration::from_millis(400));
    }
    let fast = fast.join().unwrap();
    eprintln!("beside a flood: {worst:?} at worst on its link, {fast:?} on another connection");
    assert!(worst < SOON, "beside the flood: {worst:?}");
    assert!(
        fast < Duration::from_secs(1),
        "another connection: {fast:?}"
    );
}

/// The snapshots for a slow page are made beside everything else, also when the server is told to stop.
#[test]
fn the_server_stops_in_the_middle_of_a_flood() {
    let _shared = with_others();
    for round in 0..4 {
        let home = Home::new("slowstop");
        let mut srv = Server::start(&home);
        let mut page = Page::open(&srv, RATE);
        let mut c = srv.client();
        let id = shell(&mut c);
        let pane = page.attach(&id, false);
        page.c.send_input(pane, format!("{YES}\n").as_bytes());
        let t = Instant::now();
        while page.views[&pane].snapshots.is_empty() {
            page.pump(Duration::from_millis(50));
            assert!(
                t.elapsed() < Duration::from_secs(60),
                "round {round}: no snapshot"
            );
        }
        // Another one is on its way or being made.
        page.pump(Duration::from_millis(130 * round));
        let t = Instant::now();
        srv.stop();
        let took = t.elapsed();
        assert!(took < SOON, "round {round}: stopped after {took:?}");
        let crashes = home.dir.join("crashes");
        assert!(!crashes.exists(), "round {round}: it left a crash report");
    }
}

/// On a link that takes what there is nothing is left out: 1.4 MB arrive as the output they are.
#[test]
fn a_normal_link_gets_every_byte() {
    // A client that gets no time from the computer is slow, and then something is left out.
    let _alone = COMPUTER.write().unwrap_or_else(PoisonError::into_inner);
    let home = Home::new("fastlink");
    let srv = Server::start(&home);
    let mut page = Page::open(&srv, LAN);
    let mut c = srv.client();
    let id = shell(&mut c);
    let pane = page.attach(&id, false);
    page.c
        .send_input(pane, b"PS1=; seq 1 200000; echo all-$((1+1))\n");
    let took = page.until(pane, "all-2", Duration::from_secs(60)).unwrap();
    let v = &page.views[&pane];
    eprintln!("{} bytes in {took:?}", v.output);
    assert!(v.snapshots.is_empty(), "{:?}", v.snapshots);
    // Each number, CR and LF.
    assert!(v.output > 1_288_895 + 200_000, "{} bytes", v.output);
    page.same_as(&mut c, pane);
}
