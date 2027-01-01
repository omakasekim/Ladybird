//! The parts of `lb attach` against a server that is played here, for what a server of today does not
//! do. tests/attach.rs and tests/attach_far.rs run the program itself against a real one.

use super::*;
use crate::conn::FrameReader;
use lb_proto::frame::{FRAME_BINARY, FRAME_JSON, encode_data, encode_frame};
use std::os::unix::net::UnixStream;

/// What was written to the terminal.
#[derive(Clone, Default)]
struct Out(Arc<Mutex<Vec<u8>>>);

impl Write for Out {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

const SIZE: (u16, u16) = (40, 6);

/// A server from before lines had numbers, with one pane, p3.
struct Old {
    stream: UnixStream,
    reader: FrameReader,
    pane: Terminal,
    /// It has heard of `conn.flow`.
    flow: bool,
    /// The pane is there, and its program has ended with this.
    there: bool,
    exit_code: Option<i32>,
    /// Every request, as `method params`.
    asked: Vec<String>,
}

impl Old {
    fn new() -> (Old, Conn) {
        let (ours, theirs) = UnixStream::pair().unwrap();
        ours.set_read_timeout(Some(Duration::from_millis(5)))
            .unwrap();
        let old = Old {
            stream: ours,
            reader: FrameReader::new(),
            pane: Terminal::new(SIZE.0, SIZE.1, 1000),
            flow: true,
            there: true,
            exit_code: None,
            asked: Vec::new(),
        };
        (old, Conn::from_unix_stream(theirs))
    }

    fn json(&mut self, v: &Value) {
        self.frame(FRAME_JSON, v.to_string().as_bytes());
    }

    fn frame(&mut self, kind: u8, payload: &[u8]) {
        let mut f = Vec::new();
        encode_frame(kind, payload, &mut f);
        match self.stream.write_all(&f) {
            // It has all it needs, and does not wait for more.
            Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => {}
            r => r.unwrap(),
        }
    }

    fn binary(&mut self, kind: u8, pane: u32, data: &[u8]) {
        let mut p = Vec::new();
        encode_data(kind, pane, data, &mut p);
        self.frame(FRAME_BINARY, &p);
    }

    /// The program in the pane prints this.
    fn prints(&mut self, text: &str) {
        self.pane.feed(text.as_bytes());
        self.binary(KIND_OUTPUT, 3, text.as_bytes());
    }

    /// Answers the next request, if there is one.
    fn answer(&mut self) {
        let Ok(Some((FRAME_JSON, p))) = self.reader.read(&mut self.stream) else {
            return;
        };
        let v: Value = serde_json::from_slice(&p).unwrap();
        let (method, params) = (v["method"].as_str().unwrap(), &v["params"]);
        self.asked.push(format!("{method} {params}"));
        let r = match method {
            "conn.flow" if !self.flow => {
                let e = json!({ "code": "not_found", "message": "unknown method" });
                return self.json(&json!({ "id": v["id"], "error": e }));
            }
            "pane.attach" | "pane.resize" if !self.there => {
                let e = json!({ "code": "not_found", "message": "no pane p3" });
                return self.json(&json!({ "id": v["id"], "error": e }));
            }
            "pane.attach" => {
                let lines = params["lines"].as_u64().unwrap() as usize;
                let s = self.pane.snapshot_within(lines, usize::MAX);
                let s = base64::engine::general_purpose::STANDARD.encode(s);
                let pane = json!({ "id": "p3", "exit_code": self.exit_code });
                json!({ "pane": pane, "snapshot_b64": s })
            }
            _ => json!({}),
        };
        self.json(&json!({ "id": v["id"], "result": r }));
    }
}

/// A session, and the terminal it writes to.
struct Rig {
    to: Sender<Event>,
    out: Out,
    shown: usize,
    term: Terminal,
    ended: Receiver<Result<End>>,
}

impl Rig {
    fn start(conn: Conn, back: Option<Back>) -> Rig {
        let (to, events) = channel();
        let (tx, ended) = channel();
        let out = Out::default();
        let wire = keys::Shared::default();
        let mut s = Session::new(out.clone(), "work", false, back, to.clone(), wire);
        s.measure = || Some(SIZE);
        std::thread::spawn(move || {
            let end = s.run(conn, &events);
            s.leave(&events);
            let _ = tx.send(end);
        });
        Rig {
            to,
            out,
            shown: 0,
            term: Terminal::new(SIZE.0, SIZE.1, 1000),
            ended,
        }
    }

    /// Shows what was written so far. The whole text of the terminal.
    fn text(&mut self) -> String {
        let out = self.out.0.lock().unwrap();
        self.term.feed(&out[self.shown..]);
        self.shown = out.len();
        self.term.text(true, None).trim_end().to_owned()
    }

    /// The server answers until the terminal shows this and nothing else.
    #[track_caller]
    fn shows(&mut self, server: &mut Old, text: &str) {
        let t = Instant::now();
        while self.text() != text {
            server.answer();
            assert!(
                t.elapsed() < Duration::from_secs(20),
                "{:?} is not {text:?}",
                self.text()
            );
        }
    }

    fn end(&self) -> End {
        let end = self.ended.recv_timeout(Duration::from_secs(20));
        end.unwrap().unwrap()
    }

    /// The server answers until it is over.
    #[track_caller]
    fn ends(&self, server: &mut Old) -> End {
        let t = Instant::now();
        loop {
            if let Ok(end) = self.ended.try_recv() {
                return end.unwrap();
            }
            server.answer();
            assert!(t.elapsed() < Duration::from_secs(20), "it goes on");
        }
    }
}

/// The connections to come back with.
fn way_back() -> (Sender<Conn>, Back) {
    let (next, conns) = channel::<Conn>();
    let conns = Mutex::new(conns);
    let back = Back {
        connect: Arc::new(move || Ok(conns.lock().unwrap().recv()?)),
        name: "box".into(),
        command: "lb ssh box --attach".into(),
    };
    (next, back)
}

fn numbers(from: u32, to: u32) -> String {
    let lines: Vec<String> = (from..=to).map(|n| format!("line {n}")).collect();
    lines.join("\r\n")
}

/// Far away: the screen, and then all of it; and after a break only what is on the screen.
#[test]
fn a_server_that_numbers_no_lines() {
    let (mut old, conn) = Old::new();
    old.pane.feed(numbers(1, 100).as_bytes());
    let (next, back) = way_back();
    let mut rig = Rig::start(conn, Some(back));
    // Everything it wants to know, before there is a single answer.
    while old.asked.len() < 5 {
        old.answer();
    }
    let methods: Vec<&str> = old
        .asked
        .iter()
        .map(|a| a.split(' ').next().unwrap())
        .collect();
    assert_eq!(
        methods,
        [
            "conn.binary",
            "conn.flow",
            "events.subscribe",
            "pane.resize",
            "pane.attach"
        ]
    );
    let all = numbers(1, 100).replace('\r', "");
    rig.shows(&mut old, &all);
    let attached = |old: &Old| {
        let all = old.asked.iter().filter(|a| a.starts_with("pane.attach"));
        all.cloned().collect::<Vec<_>>()
    };
    let asked = attached(&old);
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert!(asked[0].contains("\"lines\":64"), "{asked:?}");
    assert!(asked[1].contains("\"lines\":1000000"), "{asked:?}");
    old.prints("\r\nmore");
    rig.shows(&mut old, &format!("{all}\nmore"));

    let (mut new, conn) = Old::new();
    new.pane.feed(numbers(1, 103).as_bytes());
    drop(old);
    next.send(conn).unwrap();
    // The lines above the screen are as they were.
    let text = [numbers(1, 95), numbers(98, 103)].join("\r\n");
    rig.shows(&mut new, &text.replace('\r', ""));
    assert_eq!(attached(&new).len(), 1);
    rig.to.send(Event::Detach).unwrap();
    assert!(matches!(rig.end(), End::Detached));
}

/// Output as text in events, other panes, no flow control, and the end.
#[test]
fn what_a_server_may_say() {
    let (mut old, conn) = Old::new();
    old.flow = false;
    old.pane.feed(b"here");
    let mut rig = Rig::start(conn, None);
    rig.shows(&mut old, "here");
    old.binary(KIND_OUTPUT, 4, b" not ours");
    let other = json!({ "pane": "p4", "data_b64": "aGk=", "exit_code": 9 });
    old.json(&json!({ "event": "pane.output", "data": other }));
    old.json(&json!({ "event": "pane.exited", "data": other }));
    old.json(&json!({ "event": "pane.output", "data": { "pane": "p3", "data_b64": "IGhp" } }));
    rig.shows(&mut old, "here hi");
    old.binary(KIND_SNAPSHOT, 3, b"all new");
    rig.shows(&mut old, "all new");
    let exited = json!({ "pane": "p3", "exit_code": 2 });
    old.json(&json!({ "event": "pane.exited", "data": exited }));
    assert!(matches!(rig.end(), End::Exited(Some(2))));
}

/// The pane ends while there is no connection: it says its last words, or is not there any more. One that had
/// ended before is only looked at, and stays until the user goes.
#[test]
fn a_pane_that_ended_meanwhile() {
    let comes_back = |before: Option<i32>, there: bool| {
        let (mut old, conn) = Old::new();
        old.pane.feed(b"here");
        old.exit_code = before;
        let (next, back) = way_back();
        let mut rig = Rig::start(conn, Some(back));
        rig.shows(&mut old, "here");
        drop(old);
        let (mut new, conn) = Old::new();
        new.pane.feed(b"here\r\nlast words");
        (new.exit_code, new.there) = (Some(3), there);
        next.send(conn).unwrap();
        (rig, new)
    };
    let (mut rig, mut new) = comes_back(None, true);
    assert!(matches!(rig.ends(&mut new), End::Exited(Some(3))));
    assert_eq!(rig.text(), "here\nlast words");

    let (mut rig, mut new) = comes_back(None, false);
    assert!(matches!(rig.ends(&mut new), End::Exited(None)));
    let lost = "Connection lost, trying again (ctrl+c:";
    assert_eq!(rig.text().replace('\n', ""), format!("here{lost}"));

    let (mut rig, mut new) = comes_back(Some(3), true);
    rig.shows(&mut new, "here\nlast words");
    rig.to.send(Event::Detach).unwrap();
    assert!(matches!(rig.ends(&mut new), End::Detached));
}

/// The connection breaks when the screen is there and its history is not: the message about it is not left behind in
/// the terminal's own history.
#[test]
fn a_break_before_the_history_came() {
    let (mut old, conn) = Old::new();
    old.pane.feed(b"here");
    let (next, back) = way_back();
    let mut rig = Rig::start(conn, Some(back));
    while !old.asked.iter().any(|a| a.starts_with("pane.attach")) {
        old.answer();
    }
    // It asks for the rest now, and gets no answer.
    let t = Instant::now();
    while rig.text() != "here" {
        assert!(t.elapsed() < Duration::from_secs(20), "{:?}", rig.text());
    }
    drop(old);
    while !rig.text().contains("Connection lost") {
        assert!(t.elapsed() < Duration::from_secs(20), "{:?}", rig.text());
    }
    rig.to.send(Event::Next("in 1.0 s".into())).unwrap();
    let (mut new, conn) = Old::new();
    new.pane.feed(numbers(1, 9).as_bytes());
    next.send(conn).unwrap();
    rig.shows(&mut new, &numbers(1, 9).replace('\r', ""));
    rig.to.send(Event::Detach).unwrap();
    assert!(matches!(rig.end(), End::Detached));
}

/// The line of a broken connection keeps how to stop waiting, whatever else there is to say about it. With a pane that is
/// there nothing is said about tries.
#[test]
fn the_next_try_stands_behind_the_way_out() {
    assert_eq!(
        lost("box", Some("in 1.0 s (attempt 3)")),
        "Connection lost, trying again (ctrl+c: do not wait): box, in 1.0 s (attempt 3)"
    );
    let (mut old, conn) = Old::new();
    old.pane.feed(b"here");
    let (_next, back) = way_back();
    let mut rig = Rig::start(conn, Some(back));
    rig.shows(&mut old, "here");
    rig.to.send(Event::Next("in 1.0 s".into())).unwrap();
    old.prints("!");
    rig.shows(&mut old, "here!");
    rig.to.send(Event::Detach).unwrap();
    assert!(matches!(rig.ends(&mut old), End::Detached));
}

/// Nobody needs to be told why, but a server that breaks off is not a pane that ended.
#[test]
fn a_connection_without_a_way_back() {
    let (mut old, conn) = Old::new();
    old.pane.feed(b"here");
    let mut rig = Rig::start(conn, None);
    rig.shows(&mut old, "here");
    drop(old);
    assert!(matches!(rig.end(), End::Closed(_)));
}

/// A message is in the last line for a while, and then the pane's own is there again.
#[test]
fn a_message_goes_away() {
    let (mut old, conn) = Old::new();
    old.pane.feed(numbers(1, 6).as_bytes());
    let mut rig = Rig::start(conn, None);
    let all = numbers(1, 6).replace('\r', "");
    rig.shows(&mut old, &all);
    let long = "연결이 끊어졌습니다, ".repeat(5) + "\x1b[31m";
    rig.to.send(Event::Notice(long)).unwrap();
    // Within the line, whatever its characters are wide.
    let line = "연결이 끊어졌습니다, 연결이 끊어졌습니";
    rig.shows(&mut old, &all.replace("line 6", line));
    let t = Instant::now();
    rig.shows(&mut old, &all);
    assert!(t.elapsed() > NOTICE / 2);
}

/// Whatever the output was in the middle of, a snapshot is what the terminal shows after it.
#[test]
fn a_screen_replaces_what_was_there() {
    let after = |before: &[u8], raw: bool| {
        let mut sink = Sink::new(Vec::new(), raw, keys::Shared::default());
        sink.write(b"above\r\n\r\n\r\n\r\n\r\n", 0, false).unwrap();
        sink.write(before, 0, false).unwrap();
        sink.screen("한글\r\nnew".as_bytes(), 0, false).unwrap();
        let mut term = Terminal::new(20, 4, 100);
        term.feed(&sink.out);
        assert_eq!(term.text(false, None), "한글\nnew");
        assert!(term.text(true, None).starts_with("above\n"));
        String::from_utf8(term.snapshot()).unwrap()
    };
    for before in [
        &b"old \x1b[31"[..],
        b"old \x1b[31;7;4mtext",
        b"old \x1bPq#0;2;0;0;0#0~~",
        b"old \xed\x95",
        b"old \x1b]8;;https://a.example/",
        b"old \x1b]8;;https://a.example/\x1b\\link",
        b"\x1b[?1049hold\x1b[?1000h\x1b[?25l\x1b[2;3r",
        b"\x1b[?1049h\x1b[?1h\x1b=\x1b[4h\x1b[?7l\x1b[?6h\x1b[5 qold",
        b"\x1b)0\x0e\x1b[31mold\x1b[2;3r\x1b[?6h\x1b7",
    ] {
        for raw in [false, true] {
            let what = String::from_utf8_lossy(before);
            assert_eq!(after(before, raw), after(b"", raw), "{what:?}, raw {raw}");
        }
    }
}

/// A question stands between sequences, never within one.
#[test]
fn a_question_is_between_sequences() {
    let wire = keys::Shared::default();
    wire.ask_the_terminal();
    let mut sink = Sink::new(Vec::new(), false, wire);
    let ask = |sink: &mut Sink<Vec<u8>>, data: &[u8]| {
        sink.out.clear();
        let asked = sink.write(data, data.len(), true).unwrap().is_some();
        (asked, sink.out.escape_ascii().to_string())
    };
    let with = |text: &str| (true, format!("{text}\\x1b[5n"));
    assert_eq!(ask(&mut sink, b"text"), with("text"));
    // The filter keeps what is not complete, so the terminal has nothing of it yet.
    assert_eq!(ask(&mut sink, b"a\x1b[3"), with("a"));
    assert_eq!(ask(&mut sink, b"1m"), with("\\x1b[31m"));
    // Half a character, and a picture.
    assert_eq!(ask(&mut sink, b"\xed\x95"), (false, "\\xed\\x95".into()));
    assert_eq!(ask(&mut sink, b"\x9c"), with("\\x9c"));
    assert!(!ask(&mut sink, b"\x1bPq#0;2;0;0;0#0~~").0);
    assert!(ask(&mut sink, b"\x1b\\").0);
}

/// `lb attach` in the same room asks nothing.
#[test]
fn a_near_terminal_is_not_asked() {
    let mut sink = Sink::new(Vec::new(), false, keys::Shared::default());
    let text = vec![b'x'; 100_000];
    assert!(sink.write(&text, text.len(), true).unwrap().is_none());
    assert_eq!(sink.out, text);
}
