//! Numbered lines (`conn.binary {lines: true}`): a client starts with the end of a pane, asks for the
//! older lines when it needs them, and gets only what is new when it comes back. Whatever it does, it
//! has in the end what the server has.

mod common;

use common::{Client, Frame, Home, Server};
use lb_proto::frame::{KIND_LINES, KIND_OUTPUT, Lines, decode_data};
use lb_term::{Block, Held, Same, Terminal};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

/// Numbered lines, put together from their parts.
struct Got {
    pane: u32,
    re: u64,
    first: i64,
    oldest: i64,
    size: (u16, u16),
    data: Vec<u8>,
    /// Bytes on the way.
    packed: usize,
}

struct Window {
    c: Client,
    id: u64,
    /// The parts of what is not all there yet.
    part: Vec<u8>,
    /// What came between answers.
    came: Vec<Got>,
    output: Vec<u8>,
}

impl Window {
    fn open(srv: &Server, deflate: bool) -> Window {
        let mut c = srv.client();
        let on = c.call("conn.binary", json!({ "lines": true, "deflate": deflate }));
        assert_eq!(on, json!({ "lines": true, "deflate": deflate }));
        Window {
            c,
            id: 1 << 32,
            part: Vec::new(),
            came: Vec::new(),
            output: Vec::new(),
        }
    }

    fn take(&mut self, frame: &[u8]) {
        let (kind, pane, data) = decode_data(frame).unwrap();
        if kind == KIND_OUTPUT {
            return self.output.extend_from_slice(data);
        }
        assert_eq!(kind, KIND_LINES, "nothing else comes in binary");
        let l = Lines::decode(data).unwrap();
        assert!(l.bytes.len() <= Lines::PART);
        self.part.extend_from_slice(l.bytes);
        if l.more {
            return;
        }
        let bytes = std::mem::take(&mut self.part);
        self.came.push(Got {
            pane,
            re: l.re,
            first: l.first,
            oldest: l.oldest,
            size: l.size,
            packed: bytes.len(),
            data: match l.deflated {
                true => miniz_oxide::inflate::decompress_to_vec(&bytes).unwrap(),
                false => bytes,
            },
        });
    }

    /// The answer, and the lines that came for it.
    fn ask(&mut self, method: &str, params: Value) -> (Value, Option<Got>) {
        self.id += 1;
        let id = self.id;
        self.c
            .send_json(&json!({ "id": id, "method": method, "params": params }));
        loop {
            match self.c.read_frame() {
                Frame::Json(v) if v["id"] == id => {
                    assert!(v["error"].is_null(), "{method}: {v}");
                    // They come first, and all of them.
                    assert!(self.part.is_empty());
                    let at = self.came.iter().position(|g| g.re == id);
                    return (v["result"].clone(), at.map(|i| self.came.remove(i)));
                }
                Frame::Json(_) => {}
                Frame::Bin(p) => self.take(&p),
            }
        }
    }

    fn attach(&mut self, params: Value) -> (Mirror, Option<Same>, usize) {
        let (v, got) = self.ask("pane.attach", params);
        assert!(v["snapshot_b64"].is_null() && v["snapshot_z_b64"].is_null());
        let got = got.expect("the lines before the answer");
        assert_eq!(v["first_line"], got.first);
        assert_eq!(v["oldest_line"], got.oldest);
        let kept: Option<Same> = serde_json::from_value(v["kept"].clone()).unwrap();
        let mut t = Terminal::new(got.size.0, got.size.1, 1_000_000);
        t.feed_snapshot_at(&got.data, got.first);
        t.import_blocks(&blocks(&v), 0);
        let mirror = Mirror {
            t,
            oldest: got.oldest,
        };
        (mirror, kept, got.packed)
    }

    /// Asks for the lines above those of `m`; false when there are none.
    fn older(&mut self, m: &mut Mirror, pane: &str, lines: usize, bytes: usize) -> bool {
        let place = m.t.place();
        let (v, got) = self.ask(
            "pane.lines",
            json!({ "target": pane, "place": place, "lines": lines, "bytes": bytes }),
        );
        assert_eq!(v["line"], place.line, "{v}");
        assert_eq!(v["cols"], m.t.cols());
        let Some(got) = got else {
            assert_eq!(v["oldest_line"], place.line);
            return false;
        };
        let count = (place.line - got.first) as usize;
        assert!(count > 0 && count <= lines);
        assert!(got.packed <= bytes || count <= 64, "{} bytes", got.packed);
        let mut part = Terminal::new(m.t.cols(), 1, count + 1);
        part.feed_snapshot(&got.data);
        assert_eq!(part.top_line(), count as i64);
        assert_eq!(m.t.put_above(place.line, &mut part, 0..count as i64), count);
        m.t.import_blocks(&blocks(&v), 0);
        m.oldest = got.oldest;
        true
    }
}

fn blocks(v: &Value) -> Vec<Block> {
    serde_json::from_value(v["blocks"].clone()).unwrap()
}

/// A pane as a client has it.
struct Mirror {
    t: Terminal,
    oldest: i64,
}

impl Mirror {
    fn text(&self) -> String {
        self.t.text(true, None).trim_end().to_owned()
    }
}

fn run(c: &mut Client, cmd: &str) -> String {
    let r = c.call("session.create", json!({ "command": ["sh", "-c", cmd] }));
    r["pane"]["id"].as_str().unwrap().to_string()
}

fn text(c: &mut Client, pane: &str) -> String {
    let r = c.call(
        "pane.capture",
        json!({ "target": pane, "scrollback": true }),
    );
    r["text"].as_str().unwrap().trim_end().to_string()
}

/// What a window has is the end of what the server has, or `all` of it. A window gets output before it is on the server's
/// own screen (`pty.rs`), so it may be ahead for a moment. If they do not come together, this says from where on they differ.
fn agree(c: &mut Client, pane: &str, m: &Mirror, all: bool) {
    let window = m.text();
    let until = Instant::now() + Duration::from_secs(20);
    let server = loop {
        let server = text(c, pane);
        if server.ends_with(&window) && (!all || server.len() == window.len()) {
            return;
        }
        if Instant::now() > until {
            break server;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let same = (server.bytes().rev())
        .zip(window.bytes().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let around = |t: &str| {
        let at = t.len() - same;
        let from = at.saturating_sub(200)..(at + 100).min(t.len());
        String::from_utf8_lossy(&t.as_bytes()[from]).into_owned()
    };
    panic!(
        "only the last {same} bytes are the same, of {} in the server and {} in the window\n\
         --- the server\n{}\n--- the window\n{}",
        server.len(),
        window.len(),
        around(&server),
        around(&window)
    );
}

/// Says that it is ready, and prints what it is told.
const ECHO: &str = "stty -echo; echo ready; while read -r l; do eval \"$l\"; done";

/// A command with its marks, as a shell with integration prints them.
const COMMAND: &str = "printf '\\033]133;A\\007$ \\033]133;B\\007'; echo a command; \
     printf '\\033]133;C\\007'; seq 5001 8000; printf '\\033]133;D;3\\007'";

#[test]
fn the_end_first_and_the_rest_on_demand() {
    let home = Home::new("numbered");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let p = run(&mut c, &format!("seq 1 3000; {COMMAND}; {ECHO}"));
    c.wait_text(&p, "\nready", 20);
    for deflate in [false, true] {
        let whole = text(&mut c, &p);
        let mut w = Window::open(&srv, deflate);
        let (mut m, kept, size) = w.attach(json!({ "target": p, "lines": 100 }));
        assert!(kept.is_none() && size < 2000, "{size}");
        assert_eq!((m.t.history_size(), m.oldest), (100, 0));
        assert!(whole.ends_with(&m.text()));
        // The command that is on the screen, whose prompt line is not here.
        assert_eq!(m.t.blocks_iter().count(), 1);
        let mut parts = 0;
        while w.older(&mut m, &p, 700, if parts < 3 { 1000 } else { 1 << 20 }) {
            parts += 1;
        }
        assert!((8..40).contains(&parts), "{parts} parts");
        agree(&mut c, &p, &m, true);
        let b = m.t.blocks_iter().next().unwrap().clone();
        assert_eq!((b.exit_code, b.output_start), (Some(3), b.prompt_line + 1));
        assert!(
            m.t.text_abs(b.prompt_line, b.prompt_line)
                .ends_with("$ a command")
        );
        // What is printed now comes as output, and everything fits together.
        w.c.send_input(p[1..].parse().unwrap(), b"seq 1 50; echo done\n");
        while !String::from_utf8_lossy(&w.output).contains("done") {
            match w.c.read_frame() {
                Frame::Bin(f) => w.take(&f),
                Frame::Json(_) => {}
            }
        }
        m.t.feed(&std::mem::take(&mut w.output));
        agree(&mut c, &p, &m, true);
    }
}

/// With all lines at once, as a client on this computer wants them. The old way stays as it was.
#[test]
fn without_limits_everything_comes_at_once() {
    let home = Home::new("numball");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let p = run(&mut c, &format!("seq 1 3000; {ECHO}"));
    let whole = c.wait_text(&p, "\nready", 20);
    let mut w = Window::open(&srv, false);
    let (m, _, _) = w.attach(json!({ "target": p }));
    assert_eq!(
        (m.text(), m.oldest),
        (whole.clone(), m.t.first_stored_line())
    );
    let v = c.call("pane.attach", json!({ "target": p }));
    let mut t = Terminal::new(80, 24, 10_000);
    t.feed_snapshot(&common::unb64(v["snapshot_b64"].as_str().unwrap()));
    assert_eq!(t.text(true, None).trim_end(), whole);
    // Switched off again.
    let on = w.c.call("conn.binary", json!({ "lines": false }));
    assert_eq!(on, json!({ "lines": false, "deflate": false }));
    let v = w.c.call("pane.attach", json!({ "target": p }));
    assert!(v["snapshot_b64"].is_string());
}

/// A client says what it has, and gets what it has not: after its connection broke, and also from a
/// server that was started again meanwhile and counts from somewhere else.
#[test]
fn only_what_is_new_for_one_that_was_here() {
    let home = Home::new("numheld");
    let mut srv = Server::start(&home);
    let mut c = srv.client();
    let p = run(&mut c, &format!("seq 1 3000; {ECHO}"));
    c.wait_text(&p, "\nready", 20);
    let mut w = Window::open(&srv, true);
    let (mut old, _, _) = w.attach(json!({ "target": p, "lines": 1500 }));
    drop(w);
    let more = |c: &mut Client, n: u32, end: &str| {
        let data = format!("seq 1 {n}; echo {end}\n");
        c.call("pane.input", json!({ "target": p, "data": data }));
        c.wait_text(&p, &format!("\n{end}"), 20);
    };
    more(&mut c, 200, "one");
    let again = |w: &mut Window, old: &mut Terminal, held: &Held, most: usize| {
        let params = json!({ "target": p, "lines": most, "held": held });
        let (mut m, kept, _) = w.attach(params);
        let joined = kept.is_some_and(|k| m.t.take_held(old, held.end, &k));
        (m, joined)
    };
    let held = old.t.held().unwrap();
    let mut w = Window::open(&srv, true);
    let (m, joined) = again(&mut w, &mut old.t, &held, 1000);
    assert!(joined);
    assert_eq!(m.t.first_stored_line(), held.end - 1500);
    agree(&mut c, &p, &m, false);

    // Too much is new for what it wants: the end of it, as if it had nothing.
    let mut old = m;
    let held = old.t.held().unwrap();
    more(&mut c, 2000, "two");
    let mut w = Window::open(&srv, true);
    let (m, joined) = again(&mut w, &mut old.t, &held, 1000);
    assert!(!joined);
    assert_eq!(m.t.history_size(), 1000);

    // Of another pane: nothing in it is the same.
    let q = run(&mut c, &format!("seq 7001 9900; {ECHO}"));
    c.wait_text(&q, "\nready", 20);
    let mut old = m;
    let held = old.t.held().unwrap();
    let (v, _) = w.ask(
        "pane.attach",
        json!({ "target": q, "lines": 10, "held": held }),
    );
    assert!(v["kept"].is_null(), "{v}");

    // The server goes and comes back. The pane has its lines, and a new shell below them.
    drop((w, c));
    srv.stop();
    let srv = Server::start(&home);
    let mut c = srv.client();
    c.wait_text(&p, "\ntwo", 20);
    // Nothing comes behind that any more, so what the window gets is all there is.
    let data = "exec sh -c 'echo three; exec sleep 100'\n";
    c.call("pane.input", json!({ "target": p, "data": data }));
    c.wait_text(&p, "\nthree", 20);
    let mut w = Window::open(&srv, true);
    let (m, joined) = again(&mut w, &mut old.t, &held, 1000);
    assert!(joined);
    assert!(m.t.history_size() >= 1000);
    agree(&mut c, &p, &m, false);
}

/// With another width the server wraps more lines anew than a client that has only the last ones, and
/// counts them all. The client can ask for the number of a place alone.
#[test]
fn another_width_and_other_numbers() {
    let home = Home::new("numsize");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let long = "seq -f 'line %.0f of a text that does not fit into forty columns' 1 3000";
    let p = run(&mut c, &format!("{long}; {ECHO}"));
    c.wait_text(&p, "\nready", 20);
    let mut w = Window::open(&srv, true);
    let (mut m, _, _) = w.attach(json!({ "target": p, "lines": 100 }));
    c.call(
        "pane.resize",
        json!({ "target": p, "cols": 40, "rows": 24 }),
    );
    assert!(m.t.resize_mirror(40, 24));
    let place = m.t.place();
    let ask = |lines: u32| json!({ "target": p, "place": place, "lines": lines });
    let (v, got) = w.ask("pane.lines", ask(0));
    assert!(got.is_none(), "nobody asked for lines");
    let line = v["line"].as_i64().unwrap();
    assert!(line > place.line + 2000, "{line}, here {}", place.line);
    assert_eq!(
        (&v["first_line"], &v["oldest_line"]),
        (&json!(line), &json!(0))
    );
    // The same place, with everything above it.
    let (v, got) = w.ask("pane.lines", ask(10_000));
    assert_eq!(v["line"], line);
    let mut part = Terminal::new(40, 1, 10_000);
    part.feed_snapshot(&got.unwrap().data);
    m.t.set_top_line(m.t.top_line() + line - place.line);
    let end = part.top_line();
    assert!(m.t.put_above(line, &mut part, 0..end) > 5000);
    agree(&mut c, &p, &m, true);
}

/// A client that does not keep up gets the pane anew, with numbers and without a request.
#[test]
fn one_that_falls_behind_starts_anew() {
    falls_behind("numflow", |_| ());
}

/// The same when the server that it could not keep up with is gone: the next one knows it all.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn one_that_fell_behind_starts_anew_with_the_next_server() {
    falls_behind("numnextflow", |c| {
        c.call("server.restart", json!({}));
    });
}

/// `then`: what happens while it is behind.
fn falls_behind(name: &str, then: fn(&mut Client)) {
    let home = Home::new(name);
    let srv = Server::start(&home);
    let mut c = srv.client();
    let p = run(&mut c, ECHO);
    let n: u32 = p[1..].parse().unwrap();
    c.wait_text(&p, "ready", 20);
    let mut w = Window::open(&srv, true);
    w.c.call("conn.flow", json!({ "window": 65536, "lines": 200 }));
    let (_, _, size) = w.attach(json!({ "target": p, "lines": 100 }));
    w.c.send_ack(n, size as u32);
    w.c.send_input(n, b"seq 1 400000; echo done\n");
    c.wait_text(&p, "\ndone", 60);
    then(&mut c);
    // Nothing was acked: not more than the window is on its way.
    let mut m: Option<Mirror> = None;
    let mut before = 0;
    while !m.as_ref().is_some_and(|m| m.text().ends_with("\ndone")) {
        match w.c.read_frame() {
            Frame::Bin(f) => w.take(&f),
            Frame::Json(_) => continue,
        }
        if m.is_none() {
            before += w.output.len();
        }
        let mut bytes = w.output.len();
        if let Some(m) = &mut m {
            m.t.feed(&w.output);
        }
        w.output.clear();
        for g in w.came.drain(..) {
            assert_eq!((g.pane, g.re), (n, 0));
            assert!(g.first - g.oldest > 5000 && g.packed < 8192, "{}", g.packed);
            let mut t = Terminal::new(g.size.0, g.size.1, 1_000_000);
            t.feed_snapshot_at(&g.data, g.first);
            assert_eq!(t.first_stored_line(), g.first);
            m = Some(Mirror {
                t,
                oldest: g.oldest,
            });
            bytes += g.packed;
        }
        w.c.send_ack(n, bytes as u32);
    }
    assert!(before < 4 * 65536, "{before} bytes of a flood");
    let mut m = m.unwrap();
    agree(&mut c, &p, &m, false);
    assert!(w.older(&mut m, &p, 5000, 1 << 20));
    agree(&mut c, &p, &m, false);
    assert!(m.t.history_size() > 5000);
}

/// More than any frame holds: the newest lines at first, and the others as they are asked for. A
/// client that knows nothing of numbers gets as many as fit.
#[test]
fn a_scrollback_larger_than_a_frame() {
    let home = Home::new("numbig");
    let lua = "ladybird.set { scrollback_lines = 300000 }";
    std::fs::write(home.dir.join("init.lua"), lua).unwrap();
    let srv = Server::start(&home);
    let mut c = srv.client();
    let line = "x".repeat(70);
    let p = run(&mut c, &format!("seq -f '%.0f {line}' 1 280000; {ECHO}"));
    c.call(
        "pane.resize",
        json!({ "target": p, "cols": 100, "rows": 30 }),
    );
    // Not with all lines, as `wait_text` asks for them: they are too many for an answer.
    let t = Instant::now();
    while !c.call("pane.capture", json!({ "target": p }))["text"]
        .as_str()
        .is_some_and(|t| t.contains("\nready"))
    {
        assert!(t.elapsed() < Duration::from_secs(60));
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut w = Window::open(&srv, false);
    let (mut m, _, size) = w.attach(json!({ "target": p }));
    assert!((3 << 20..=4 << 20).contains(&size), "{size}");
    assert_eq!(m.oldest, 0);
    assert!(m.t.history_size() > 40_000, "{}", m.t.history_size());
    while w.older(&mut m, &p, 20_000, 1 << 20) {}
    let all = m.text();
    assert_eq!(all.lines().count(), 280_001);
    for (i, l) in all.lines().take(280_000).enumerate().step_by(997) {
        assert_eq!(l, format!("{} {line}", i + 1));
    }
    // As text they are no answer that a client could read, and it does not lose its connection.
    let v = c.call_raw("pane.capture", json!({ "target": p, "scrollback": true }));
    assert_eq!(v["error"]["code"], "bad_request", "{:.200}", v.to_string());
    let v = c.call("pane.attach", json!({ "target": p }));
    let mut t = Terminal::new(100, 30, 1_000_000);
    t.feed_snapshot(&common::unb64(v["snapshot_b64"].as_str().unwrap()));
    assert!(t.history_size() > 100_000, "{}", t.history_size());
    assert!(all.ends_with(t.text(true, None).trim_end()));
}

/// The same for pictures: in parts, or without them.
#[test]
fn pictures_larger_than_a_frame() {
    const SIDE: usize = 1600;
    let home = Home::new("numpic");
    let srv = Server::start(&home);
    let mut c = srv.client();
    // Noise does not get smaller.
    let mut x = 0x2545_f491_4f6c_dd1d_u64;
    let mut out = String::new();
    for id in 1..=3 {
        let px: Vec<u8> = (0..SIDE * SIDE / 2)
            .flat_map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x.to_le_bytes()
            })
            .collect();
        let text = common::b64(&px);
        let mut rest = text.as_bytes();
        let mut head = format!("a=T,q=2,f=32,i={id},s={SIDE},v={SIDE},c=10,r=3,");
        while !rest.is_empty() {
            let (part, more) = rest.split_at(rest.len().min(4096));
            let m = u8::from(!more.is_empty());
            let part = std::str::from_utf8(part).unwrap();
            out.push_str(&format!("\x1b_G{head}m={m};{part}\x1b\\"));
            (rest, head) = (more, String::new());
        }
        out.push_str("\r\n");
    }
    std::fs::write(home.dir.join("user/pictures"), out).unwrap();
    let p = run(&mut c, &format!("cat pictures; {ECHO}"));
    c.wait_text(&p, "ready", 60);
    let pictures = |t: &Terminal| t.graphics().placements().len();
    let mut w = Window::open(&srv, false);
    let (m, _, size) = w.attach(json!({ "target": p, "lines": 100 }));
    assert!(size > 3 * SIDE * SIDE * 4, "{size}");
    assert_eq!(pictures(&m.t), 3);
    let v = c.call("pane.attach", json!({ "target": p }));
    let mut t = Terminal::new(80, 24, 1000);
    t.feed_snapshot(&common::unb64(v["snapshot_b64"].as_str().unwrap()));
    assert_eq!(t.text(true, None), m.t.text(true, None));
    assert!(pictures(&t) < 3);
}

#[test]
fn what_is_wrong_is_refused() {
    let home = Home::new("numbad");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let p = run(&mut c, &format!("seq 1 100; {ECHO}"));
    c.wait_text(&p, "\nready", 20);
    let sum = "0123456789abcdef";
    let place = json!({ "cols": 80, "line": 0, "above": 10, "lines": 1, "sum": sum });
    let ask = |target: &str, place: &Value, lines: &Value| json!({ "target": target, "place": place, "lines": lines });
    let error = |c: &mut Client, m: &str, p: Value| {
        let v = c.call_raw(m, p);
        v["error"]["code"]
            .as_str()
            .unwrap_or_else(|| panic!("{v}"))
            .to_owned()
    };
    // Only after `conn.binary`.
    let ten = json!(10);
    assert_eq!(
        error(&mut c, "pane.lines", ask(&p, &place, &ten)),
        "conflict"
    );
    c.call("conn.binary", json!({ "lines": true }));
    for (place, lines) in [
        (&Value::Null, &ten),
        (&json!("x"), &ten),
        (&json!({ "cols": 80 }), &ten),
        (
            &json!({ "cols": 80, "line": 1.5, "above": 0, "lines": 1, "sum": sum }),
            &ten,
        ),
        (&place, &Value::Null),
        (&place, &json!(-1)),
        (&place, &json!("many")),
    ] {
        assert_eq!(
            error(&mut c, "pane.lines", ask(&p, place, lines)),
            "bad_request"
        );
    }
    assert_eq!(
        error(&mut c, "pane.lines", ask("p99", &place, &ten)),
        "not_found"
    );
    let held = json!({ "target": p, "held": [1, 2] });
    assert_eq!(error(&mut c, "pane.attach", held), "bad_request");
    // A place that is not there is no error.
    let v = c.call("pane.lines", ask(&p, &place, &ten));
    assert_eq!((&v["line"], &v["blocks"]), (&Value::Null, &json!([])));
    // Numbers out of this world.
    for n in [i64::MIN, i64::MAX] {
        let place = json!({ "cols": 80, "line": n, "above": n, "lines": 64, "sum": sum });
        let v = c.call("pane.lines", ask(&p, &place, &json!(u64::MAX)));
        assert!(v["line"].is_null());
        let held = json!({ "cols": 80, "end": n, "lines": 3000, "sums": sum.repeat(3) });
        let v = c.call("pane.attach", json!({ "target": p, "held": held }));
        assert!(v["kept"].is_null(), "{v}");
    }
}

/// Another server program takes over while a window reads and asks (docs/sessions.md, "Updating while programs run").
/// The lines keep their numbers, every request is answered once, and nothing is missing or there twice.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn the_next_server_goes_on_with_the_numbers() {
    let home = Home::new("numnext");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let p = run(&mut c, &format!("seq 1 9000; {ECHO}"));
    let n: u32 = p[1..].parse().unwrap();
    c.wait_text(&p, "\nready", 20);
    let mut w = Window::open(&srv, true);
    w.c.call("conn.flow", json!({ "window": 1 << 20, "lines": 200 }));
    let (mut m, _, size) = w.attach(json!({ "target": p, "lines": 100 }));
    w.c.send_ack(n, size as u32);
    let prints = "until [ -e stop ]; do i=$((i+1)); echo line $i; sleep 0.002; done; echo done";
    w.c.send_input(n, format!("{prints}\n").as_bytes());
    for _ in 0..4 {
        let place = m.t.place();
        let above = json!({ "target": p, "place": place, "lines": 500, "bytes": 1 << 20 });
        let mut other = srv.client();
        let change = std::thread::spawn(move || other.call("server.restart", json!({})));
        // All the time: before the change, in it and after it. Most answers are still on their way then.
        let mut asked = Vec::new();
        while !change.is_finished() || asked.len() < 20 {
            w.id += 1;
            asked.push(w.id);
            w.c.send_json(&json!({ "id": w.id, "method": "pane.lines", "params": above }));
            std::thread::sleep(Duration::from_millis(2));
        }
        change.join().unwrap();
        let mut answered = Vec::new();
        while answered.len() < asked.len() {
            match w.c.read_frame() {
                Frame::Bin(f) => w.take(&f),
                Frame::Json(v) => {
                    let id = v["id"].as_u64().unwrap();
                    assert_eq!(v["result"]["line"], place.line, "{v}");
                    let lines = w.came.iter().filter(|g| g.re == id);
                    assert_eq!(lines.count(), 1, "the lines of {id} before its answer");
                    answered.push(id);
                }
            }
        }
        answered.sort();
        assert_eq!(answered, asked);
        for g in w.came.drain(..) {
            assert_eq!((g.pane, g.first), (n, place.line - 500), "re {}", g.re);
        }
        // Nothing of all this comes a second time, and the next ones fit too.
        assert!(w.older(&mut m, &p, 500, 1 << 20));
        assert!(w.came.is_empty());
        let output = std::mem::take(&mut w.output);
        m.t.feed(&output);
        w.c.send_ack(n, output.len() as u32);
    }
    std::fs::write(home.dir.join("user/stop"), "").unwrap();
    while !String::from_utf8_lossy(&w.output).contains("done") {
        match w.c.read_frame() {
            Frame::Bin(f) => w.take(&f),
            Frame::Json(v) => panic!("nobody asked: {v}"),
        }
    }
    m.t.feed(&std::mem::take(&mut w.output));
    agree(&mut c, &p, &m, false);
    while w.older(&mut m, &p, 2000, 1 << 20) {}
    agree(&mut c, &p, &m, true);
    assert!(w.came.is_empty(), "it never fell behind");
}
