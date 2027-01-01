//! `lb attach`: one pane in the user's own terminal. Detach with ctrl+\. Pane output goes through
//! [`filter::Filter`] unless `--raw` is given (docs/SECURITY.md).
//!
//! A pane may print faster than the terminal, or the link to it, takes: with flow control
//! (`conn.flow`) the server knows by how much, leaves output out and sends the screen as it is now
//! ([`Session::anew`]).
//!
//! The server may be far away (`--server`, `lb ssh`), and so may the terminal (`lb` runs in an
//! `ssh`). Then the screen comes first, and right after it as much of the history as the link takes in
//! a moment ([`Session::fill`]): a terminal takes lines only in their order, so the screen is drawn
//! again below them. What a far server sends goes into a terminal in here as well ([`Mirror`]). When
//! the connection breaks and there is a way back ([`Back`]), the server hears which lines are here, and
//! sends only what is new.

mod filter;
mod keys;
mod link;

use crate::conn::{Conn, Frame, Incoming};
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use lb_proto::frame::{
    KIND_LINES, KIND_OUTPUT, KIND_SNAPSHOT, KIND_SNAPSHOT_Z, Lines, decode_data,
};
use lb_term::{Held, Place, Same, Terminal};
#[cfg(unix)]
use rustix::termios::{self, OptionalActions, Termios};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::Write;
#[cfg(unix)]
use std::os::fd::AsFd;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

#[cfg(windows)]
use crate::windows::RawMode;

/// Output on its way to this terminal at most. On a slow link the server sends less ahead.
const WINDOW: u32 = 1 << 20;
/// All the history there may be.
const LINES: u32 = 1_000_000;
/// The same for a [`Mirror`].
const MIRROR: usize = 20_000;
/// Lines above the screen that a server on another computer sends with it. When output was left out, what
/// the terminal lacks is often among them.
const FEW: u32 = 64;

/// Pictures larger than this are not part of a first screen from far away. The next one has them.
const FIRST: usize = 64 * 1024;
/// How long history is waited for, once there is a screen, and to be shown at most.
const FILLING: Duration = Duration::from_millis(700);
/// Bytes of history to ask a far server for: before anything is known about the link, and then for
/// as long as [`SPAN`].
const PIECE: usize = 32 * 1024;
const PIECES: (usize, usize) = (16 * 1024, 1 << 20);
/// How long a part of the history should take, and all of it in the terminal.
const SPAN: f64 = 0.4;
/// What there is time for when nobody says how fast the terminal is, or a server that does not send
/// history in parts.
const UNKNOWN: usize = 64 * 1024;
/// What a terminal far away gets of it, at least and at most.
const ROOM: (usize, usize) = (16 * 1024, 4 << 20);
/// How long to wait for that.
const TELLING: Duration = Duration::from_secs(1);
/// Its speed is measured with at least so many bytes, and nothing takes less than that.
const SAMPLE: usize = 4096;
const SHORTEST: Duration = Duration::from_millis(5);
/// How long answers that are still on their way are waited for in the end, so that no shell gets
/// them.
const LAST_ANSWERS: Duration = Duration::from_secs(3);
/// How long a message stays on the screen.
const NOTICE: Duration = Duration::from_secs(4);
/// The most that anything from the server may be, unpacked.
const MOST_UNPACKED: usize = 256 << 20;

#[cfg(unix)]
pub(crate) struct RawMode {
    orig: Termios,
}

#[cfg(unix)]
impl RawMode {
    pub(crate) fn enter() -> Result<RawMode> {
        let stdin = std::io::stdin();
        let orig =
            termios::tcgetattr(stdin.as_fd()).context("lb attach needs a terminal on stdin")?;
        let mut raw = orig.clone();
        raw.make_raw();
        termios::tcsetattr(stdin.as_fd(), OptionalActions::Flush, &raw)?;
        Ok(RawMode { orig })
    }
}

#[cfg(unix)]
impl Drop for RawMode {
    fn drop(&mut self) {
        let _ = termios::tcsetattr(std::io::stdin().as_fd(), OptionalActions::Flush, &self.orig);
    }
}

#[cfg(unix)]
pub(crate) fn is_tty() -> bool {
    termios::isatty(std::io::stdin().as_fd())
}

#[cfg(windows)]
pub(crate) fn is_tty() -> bool {
    crate::windows::is_tty()
}

#[cfg(unix)]
pub(crate) fn term_size() -> Option<(u16, u16)> {
    let ws = termios::tcgetwinsize(std::io::stdout().as_fd()).ok()?;
    (ws.ws_col > 0 && ws.ws_row > 0).then_some((ws.ws_col, ws.ws_row))
}

#[cfg(windows)]
pub(crate) fn term_size() -> Option<(u16, u16)> {
    crate::windows::term_size()
}

/// The terminal, without the line buffer of std: what is written at once arrives at once.
#[cfg(unix)]
fn terminal() -> std::io::Result<std::fs::File> {
    Ok(std::io::stdout().as_fd().try_clone_to_owned()?.into())
}

/// The console takes only what std makes of UTF-8.
#[cfg(windows)]
fn terminal() -> std::io::Result<std::io::Stdout> {
    Ok(std::io::stdout())
}

/// What matters first: a phone has room for half of it. `when`: of the next try, if that is known.
fn lost(name: &str, when: Option<&str>) -> String {
    let when = when.map(|w| format!(", {w}")).unwrap_or_default();
    format!("Connection lost, trying again (ctrl+c: do not wait): {name}{when}")
}

/// Whether the terminal is on another computer than this command, and can be asked how far it is
/// ([`keys::Pace`]). Not with `--raw`: the pane gets all answers then.
fn far_terminal(raw: bool) -> bool {
    let set = |k| std::env::var_os(k).is_some_and(|v| !v.is_empty());
    cfg!(unix) && !raw && (set("SSH_CONNECTION") || set("SSH_TTY"))
}

pub(crate) enum End {
    Detached,
    Exited(Option<i64>),
    /// The connection is gone, and why, if that is known.
    Closed(Option<anyhow::Error>),
    /// The same, and it could not be made again. None: the user did not want to wait.
    Lost(Option<anyhow::Error>),
}

/// The way back to the server after the connection has broken.
#[derive(Clone)]
pub(crate) struct Back {
    /// May take as long as it is worth to try.
    pub connect: Arc<dyn Fn() -> Result<Conn> + Send + Sync>,
    /// What the user calls the server.
    pub name: String,
    /// The command that attaches to a pane there, up to the pane.
    pub command: String,
}

enum Event {
    /// From the connection with this number.
    Came(u32, Incoming),
    /// It is gone.
    Lost(u32, Option<anyhow::Error>),
    /// There is a new one, or there will be none.
    Again(Result<Conn>),
    /// The terminal has shown everything up to a question: when it was asked, and answered.
    Here(Instant, Instant),
    /// The user wants to go.
    Detach,
    /// The terminal is gone.
    Gone,
    /// It has another size.
    Size,
    /// Something to tell the user.
    Notice(String),
    /// The connection could not be made again yet: when it is tried next.
    Next(String),
}

/// Where messages for the user go while a pane has the terminal.
static NOTICES: Mutex<Option<Sender<Event>>> = Mutex::new(None);

fn notices() -> std::sync::MutexGuard<'static, Option<Sender<Event>>> {
    NOTICES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Shows a message in the last line, if a pane has the terminal.
pub(crate) fn notice(text: &str) -> bool {
    let to = notices();
    to.as_ref()
        .is_some_and(|to| to.send(Event::Notice(text.to_owned())).is_ok())
}

/// Says when the connection is tried next, in the line that says that it is lost. False when no pane has the terminal.
pub(crate) fn next_try(when: &str) -> bool {
    let to = notices();
    to.as_ref()
        .is_some_and(|to| to.send(Event::Next(when.to_owned())).is_ok())
}

/// Whether a pane has the terminal, so that nobody can be asked anything.
pub(crate) fn active() -> bool {
    notices().is_some()
}

/// What is written to the terminal: filtered pane output, or all of it with `--raw`.
struct Sink<W: Write> {
    out: W,
    filter: Option<filter::Filter>,
    buf: Vec<u8>,
    wire: keys::Shared,
}

impl<W: Write> Sink<W> {
    fn new(out: W, raw: bool, wire: keys::Shared) -> Sink<W> {
        Sink {
            out,
            filter: (!raw).then(filter::Filter::new),
            buf: Vec::new(),
            wire,
        }
    }

    /// `credit`: what the server counts for these bytes. `ask`: the terminal has to say when they are
    /// on screen. Returns when it was asked, if it was.
    fn write(&mut self, data: &[u8], credit: usize, ask: bool) -> std::io::Result<Option<Instant>> {
        let credit = u32::try_from(credit).unwrap_or(u32::MAX);
        let Some(f) = &mut self.filter else {
            self.wire.write(credit, false, false);
            self.out.write_all(data)?;
            self.out.flush()?;
            self.wire.written();
            return Ok(None);
        };
        f.feed(data, &mut self.buf);
        let asked = self.wire.write(credit, f.whole(), ask);
        if asked.is_some() {
            self.buf.extend_from_slice(keys::QUESTION);
        }
        self.send()?;
        Ok(asked)
    }

    /// What waits in the buffer.
    fn send(&mut self) -> std::io::Result<()> {
        if !self.buf.is_empty() {
            self.out.write_all(&self.buf)?;
            self.out.flush()?;
            self.buf.clear();
        }
        self.wire.written();
        Ok(())
    }

    /// The pane as it is now, from its snapshot, after output was left out or for the first time. The
    /// lines above the screen stay as they are.
    fn screen(
        &mut self,
        snapshot: &[u8],
        credit: usize,
        ask: bool,
    ) -> std::io::Result<Option<Instant>> {
        // What was written last may be the beginning of a sequence.
        self.buf.extend_from_slice(b"\x18\x1b\\");
        self.buf.extend_from_slice(&self.reset());
        // A cursor saved earlier is no longer the pane's: it is home unless the snapshot has one.
        self.buf.extend_from_slice(b"\x1b[?6l\x1b[H\x1b[J\x1b7");
        if let Some(f) = &mut self.filter {
            f.restart();
        } else {
            self.send()?;
        }
        self.write(snapshot, credit, ask)
    }

    fn reset(&self) -> Vec<u8> {
        match &self.filter {
            Some(f) => f.reset_bytes(),
            None => filter::Filter::new().reset_bytes(),
        }
    }

    /// Undo modes and colours the pane may have left on in the user's terminal.
    fn finish(&mut self) {
        self.buf.extend_from_slice(&self.reset());
        self.buf.extend_from_slice(b"\r\n");
        let _ = self.send();
    }

    /// A message in the last line. The next [`screen`](Self::screen) takes it away.
    fn notice(&mut self, text: &str, cols: u16) -> std::io::Result<()> {
        let mut line = String::new();
        let mut room = usize::from(cols).saturating_sub(1);
        for c in text.chars().filter(|c| !c.is_control()) {
            let w = unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
            if w > room {
                break;
            }
            room -= w;
            line.push(c);
        }
        let text = format!("\x18\x1b\\\x1b7\x1b[?6l\x1b[999;1H\x1b[0;7m\x1b[2K{line}\x1b[0m\x1b8");
        self.buf.extend_from_slice(text.as_bytes());
        self.send()
    }
}

/// A pane as it was at one moment.
struct Snapshot {
    data: Vec<u8>,
    /// Its size on the way, which is what the server counts.
    credit: usize,
    at: Option<Numbers>,
}

#[derive(Clone, Copy)]
struct Numbers {
    /// Of the first line, and of the oldest one the server has.
    first: i64,
    oldest: i64,
    size: (u16, u16),
}

impl Snapshot {
    fn of(data: Vec<u8>, packed: bool, credit: usize, at: Option<Numbers>) -> Result<Snapshot> {
        let data = match packed {
            false => data,
            true => miniz_oxide::inflate::decompress_to_vec_with_limit(&data, MOST_UNPACKED)
                .map_err(|e| anyhow!("protocol error from server: a damaged screen: {e}"))?,
        };
        Ok(Snapshot { data, credit, at })
    }

    /// As text in an answer, from a server that does not number its lines or was not asked to.
    fn in_answer(v: &Value) -> Result<Option<Snapshot>> {
        for (key, packed) in [("snapshot_b64", false), ("snapshot_z_b64", true)] {
            if let Some(text) = v.get(key).and_then(Value::as_str) {
                let data = base64::engine::general_purpose::STANDARD.decode(text)?;
                return Snapshot::of(data, packed, text.len(), None).map(Some);
            }
        }
        Ok(None)
    }
}

/// The pane as the server has it, with the lines of it that are here.
struct Mirror {
    term: Terminal,
    /// The number of the oldest line there.
    oldest: i64,
    /// The first line that is on the screen of the user's terminal, or below it: the ones above are in
    /// its scrollback.
    shown: i64,
}

fn mirror(cols: u16, rows: u16) -> Terminal {
    let mut t = Terminal::new(cols.max(1), rows.max(1), MIRROR);
    t.set_replies(false);
    t
}

impl Mirror {
    fn feed(&mut self, data: &[u8]) {
        self.term.feed_into(data, &mut Vec::new());
    }

    /// The user's terminal has another size. What is above its screen it has.
    fn resize(&mut self, (cols, rows): (u16, u16)) {
        self.term.resize_mirror(cols, rows);
        self.shown = self.term.top_line();
    }

    /// Line `here` is line `there` of the server.
    fn number(&mut self, here: i64, there: i64) {
        self.shown += self.term.set_top_line(self.term.top_line() + there - here);
    }

    /// Lines that have left the screen and are not in the scrollback of the user's terminal.
    fn news(&self) -> usize {
        let from = self.shown.max(self.term.first_stored_line());
        usize::try_from(self.term.top_line() - from).unwrap_or(0)
    }

    /// The screen, and as many lines above it as `lines` and `room` bytes allow.
    fn picture(&mut self, lines: usize, room: usize) -> Vec<u8> {
        let mut n = lines.min(self.term.primary_history());
        loop {
            let s = self.term.snapshot_within(n, room);
            if s.len() <= room || n == 0 {
                self.shown = self.term.top_line();
                return s;
            }
            // What is above the screen is most of it. A little less than would fit, not to come here
            // too often.
            n = (n as f64 * 0.9 * room as f64 / s.len() as f64) as usize;
        }
    }
}

/// A request on its way.
enum Ask {
    /// `conn.binary`, the first of all: since when.
    Binary(Instant),
    /// `conn.flow`
    Flow,
    /// What only its failure would tell.
    Quiet,
    /// `pane.attach`; what the mirror said it has.
    Attach(Option<Held>),
    /// The same once more, with the history: from a server that does not number its lines.
    Rest,
    /// `pane.lines`: since when, and what is here.
    Older(Instant, Place),
    /// The same without lines, only for the number that this place has there. When the size changes, every
    /// line is wrapped anew, and the server has more of them than the mirror.
    Where(Place),
}

enum Stage {
    /// The pane was asked for.
    Coming,
    /// The screen is there, and history on its way. There is a [`Mirror`].
    Filling(Fill),
    Live,
    /// There is no connection.
    Away,
}

struct Fill {
    /// The screen is there since then.
    since: Instant,
    /// The server sends history in parts. One that does not number its lines sends everything again
    /// ([`Ask::Rest`]).
    parts: bool,
    /// Bytes the terminal can take.
    room: Option<usize>,
    /// A request for more is on its way.
    asked: bool,
    /// Bytes to ask for next.
    piece: usize,
    /// Bytes of history that are here.
    here: usize,
    /// A line has left the screen. The terminal gets nothing more until it has those above.
    behind: bool,
}

impl Fill {
    fn begin(parts: bool) -> Stage {
        Stage::Filling(Fill {
            since: Instant::now(),
            parts,
            room: None,
            asked: false,
            piece: PIECE,
            here: 0,
            behind: false,
        })
    }
}

/// One `lb attach`, over all its connections.
struct Session<W: Write> {
    /// The pane as the user calls it, and then its id and its number.
    target: String,
    pane: u32,
    raw: bool,
    back: Option<Back>,
    to: Sender<Event>,
    wire: keys::Shared,
    sink: Sink<W>,
    size: Option<(u16, u16)>,
    /// What it is now.
    measure: fn() -> Option<(u16, u16)>,
    /// Connections so far. Events of earlier ones do not count.
    number: u32,
    far: bool,
    /// How long the server takes to answer.
    trip: Duration,
    asks: HashMap<u64, Ask>,
    last_id: u64,
    /// Numbered lines, which come before the answer they belong to, and the beginning of more.
    came: Option<(u64, Snapshot)>,
    part: Vec<u8>,
    stage: Stage,
    /// There is something of the pane in the terminal, and all it gets of the history.
    seen: bool,
    filled: bool,
    /// The program in the pane was running when the pane was asked for last.
    runs: bool,
    mirror: Option<Mirror>,
    /// How long the terminal takes to answer. The first screen, by which its speed is measured: when
    /// it was asked about it, and the bytes.
    answer: Option<Duration>,
    sample: Option<(Instant, usize)>,
    /// A message for the user, and how long it stays.
    notice: Option<(Instant, String)>,
}

/// The terminal and the pane in it, until the user goes, the pane ends, or the connection does.
/// Returns the pane's id and how it ended.
fn session(conn: Conn, target: &str, raw: bool, back: Option<Back>) -> Result<(String, End)> {
    if !is_tty() {
        bail!("lb attach needs an interactive terminal");
    }
    let raw_mode = RawMode::enter()?;
    let (to, events) = channel();
    let wire = keys::Shared::default();
    keys::listen(wire.clone(), to.clone())?;
    keys::watch_size(to.clone());
    *notices() = Some(to.clone());
    let mut s = Session::new(terminal()?, target, raw, back, to, wire);
    let end = s.run(conn, &events);
    *notices() = None;
    s.leave(&events);
    drop(raw_mode);
    Ok((s.target, end?))
}

impl<W: Write> Session<W> {
    fn new(
        out: W,
        target: &str,
        raw: bool,
        back: Option<Back>,
        to: Sender<Event>,
        wire: keys::Shared,
    ) -> Session<W> {
        Session {
            target: target.to_owned(),
            pane: 0,
            raw,
            back,
            to,
            sink: Sink::new(out, raw, wire.clone()),
            wire,
            size: None,
            measure: term_size,
            number: 0,
            far: false,
            trip: Duration::ZERO,
            asks: HashMap::new(),
            last_id: 1 << 20,
            came: None,
            part: Vec::new(),
            stage: Stage::Coming,
            seen: false,
            filled: false,
            runs: false,
            mirror: None,
            answer: None,
            sample: None,
            notice: None,
        }
    }

    fn run(&mut self, conn: Conn, events: &Receiver<Event>) -> Result<End> {
        if far_terminal(self.raw) {
            self.wire.ask_the_terminal();
            self.sink.write(b"", 0, true)?;
        }
        self.open(conn)?;
        loop {
            let until = self.step()?;
            let event = match until {
                None => events.recv().map_err(|_| RecvTimeoutError::Disconnected),
                Some(t) => events.recv_timeout(t.saturating_duration_since(Instant::now())),
            };
            match event {
                Ok(e) => {
                    if let Some(end) = self.on(e)? {
                        return Ok(end);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Ok(End::Closed(None)),
            }
        }
    }

    /// Gives the terminal back as it was.
    fn leave(&mut self, events: &Receiver<Event>) {
        let link = self.wire.get().link.take();
        if let Some(link) = link {
            link.close(Duration::from_secs(1));
        }
        if self.seen {
            self.sink.finish();
        }
        let end = Instant::now() + LAST_ANSWERS;
        while self.wire.waits() && !self.wire.give_up() {
            let left = end.saturating_duration_since(Instant::now());
            match events.recv_timeout(left.min(Duration::from_millis(50))) {
                Ok(Event::Gone) | Err(RecvTimeoutError::Disconnected) => return,
                _ if left.is_zero() => return,
                _ => {}
            }
        }
    }

    fn ask(&mut self, ask: Ask, method: &str, params: Value) {
        self.last_id += 1;
        let v = json!({ "id": self.last_id, "method": method, "params": params });
        self.asks.insert(self.last_id, ask);
        if let Some(link) = &self.wire.get().link {
            link.send(Frame::Json(v));
        }
    }

    /// Whether the screen comes first, and history when it can.
    fn slow(&self) -> bool {
        self.far || self.wire.asks()
    }

    /// Asks for the pane over a new connection: everything at once, without a word from the server.
    fn open(&mut self, conn: Conn) -> Result<()> {
        self.far = conn.far;
        self.number += 1;
        self.asks.clear();
        self.part.clear();
        self.came = None;
        self.stage = Stage::Coming;
        let link = link::Link::start(conn, self.number, self.to.clone())?;
        self.wire.connect(Some(link), self.far);
        let binary = match self.slow() {
            true => json!({ "lines": true, "deflate": self.far }),
            false => json!({}),
        };
        self.ask(Ask::Binary(Instant::now()), "conn.binary", binary);
        // A server from before 0.4 has no flow control.
        let few = if self.far { FEW } else { 0 };
        let flow = json!({ "window": WINDOW, "lines": few });
        self.ask(Ask::Flow, "conn.flow", flow);
        self.ask(
            Ask::Quiet,
            "events.subscribe",
            json!({ "kinds": ["pane.exited"] }),
        );
        self.size = (self.measure)();
        self.send_size();
        self.attach();
        Ok(())
    }

    fn send_size(&mut self) {
        if let Some((cols, rows)) = self.size {
            let size = json!({ "target": self.target, "cols": cols, "rows": rows });
            self.ask(Ask::Quiet, "pane.resize", size);
        }
    }

    fn attach(&mut self) {
        // The answer to this has the numbers too.
        self.asks.retain(|_, a| !matches!(a, Ask::Where(_)));
        let mut held = None;
        if let Some(m) = self.mirror.as_mut().filter(|_| self.filled) {
            // It is wrapped as the server's is, and has the lines that it has.
            if let Some(size) = self.size {
                m.resize(size);
            }
            held = m.term.held();
        }
        let lines = match () {
            // Only what is new comes then, however much that is.
            () if held.is_some() => MIRROR as u32,
            () if self.far => FEW,
            () if self.slow() || self.filled => 0,
            () => LINES,
        };
        let mut p = json!({ "target": self.target, "lines": lines });
        if self.slow() {
            p["bytes"] = if self.filled { PIECE } else { FIRST }.into();
        }
        if held.is_some() {
            p["held"] = json!(held);
        }
        self.ask(Ask::Attach(held), "pane.attach", p);
    }

    fn on(&mut self, e: Event) -> Result<Option<End>> {
        match e {
            Event::Came(n, m) if n == self.number => {
                let size = match &m {
                    Incoming::Binary(p) => p.len(),
                    Incoming::Json(_) => 0,
                };
                let end = self.message(m)?;
                if let Some(link) = &self.wire.get().link {
                    link.shown(size);
                }
                return Ok(end);
            }
            Event::Lost(n, why) if n == self.number => {
                self.wire.connect(None, false);
                let Some(back) = self.back.clone() else {
                    return Ok(Some(End::Closed(why)));
                };
                self.stage = Stage::Away;
                self.notice = None;
                self.tell(&lost(&back.name, None))?;
                let to = self.to.clone();
                std::thread::Builder::new()
                    .name("lb-again".into())
                    .spawn(move || to.send(Event::Again((back.connect)())))?;
            }
            Event::Came(..) | Event::Lost(..) => {}
            Event::Again(Ok(conn)) => self.open(conn)?,
            Event::Again(Err(e)) => return Ok(Some(End::Lost(Some(e)))),
            Event::Detach if matches!(self.stage, Stage::Away) => {
                return Ok(Some(End::Lost(None)));
            }
            Event::Detach | Event::Gone => return Ok(Some(End::Detached)),
            Event::Here(asked, now) => {
                self.answered(asked, now);
                // Output may be waiting for a question that did not fit before.
                self.sink.write(b"", 0, false)?;
            }
            Event::Size => {
                let size = (self.measure)();
                if size != self.size {
                    self.size = size;
                    self.resized()?;
                }
            }
            Event::Next(when) => {
                if let (Stage::Away, Some(back)) = (&self.stage, &self.back) {
                    let text = lost(&back.name, Some(&when));
                    self.tell(&text)?;
                }
            }
            Event::Notice(text) => {
                self.tell(&text)?;
                // The first screen after the connection is back has none.
                if !matches!(self.stage, Stage::Away) {
                    self.notice = Some((Instant::now() + NOTICE, text));
                }
            }
        }
        Ok(None)
    }

    fn tell(&mut self, text: &str) -> std::io::Result<()> {
        self.sink.notice(text, self.size.map_or(80, |s| s.0))
    }

    /// The next screen, whatever it is for.
    fn paint(&mut self, screen: &[u8], credit: usize, ask: bool) -> Result<Option<Instant>> {
        self.seen = true;
        let asked = self.sink.screen(screen, credit, ask)?;
        if let Some((_, text)) = &self.notice {
            self.tell(&text.clone())?;
        }
        Ok(asked)
    }

    fn resized(&mut self) -> Result<()> {
        if matches!(self.stage, Stage::Away) {
            return Ok(());
        }
        self.send_size();
        // A screen on its way is for the size before.
        let asked = self.asks.len();
        self.asks
            .retain(|_, a| !matches!(a, Ask::Attach(_) | Ask::Rest | Ask::Older(..)));
        let live = matches!(self.stage, Stage::Live);
        if !live {
            self.stage = Stage::Coming;
        }
        if !live || self.asks.len() < asked {
            self.attach();
        } else if let (Some(m), Some(size)) = (&mut self.mirror, self.size) {
            m.resize(size);
            let place = m.term.place();
            let p = json!({ "target": self.target, "place": place, "lines": 0 });
            self.ask(Ask::Where(place), "pane.lines", p);
        }
        Ok(())
    }

    /// The terminal has come to a question.
    fn answered(&mut self, asked: Instant, now: Instant) {
        let took = now.duration_since(asked);
        // Nothing was in front of the first one.
        let before = *self.answer.get_or_insert(took);
        if let Some((_, bytes)) = self.sample.take_if(|(at, _)| *at == asked)
            && let Stage::Filling(f) = &mut self.stage
        {
            let took = took.saturating_sub(before);
            // A little more or less is nothing but chance. In doubt the link is a slow one.
            let took = took.max(before / 5).max(SHORTEST);
            let room = bytes as f64 / took.as_secs_f64() * SPAN;
            f.room = Some((room as usize).clamp(ROOM.0, ROOM.1));
        }
    }

    fn message(&mut self, m: Incoming) -> Result<Option<End>> {
        let v = match m {
            Incoming::Json(v) => v,
            Incoming::Binary(p) => {
                let Some((kind, pane, data)) = decode_data(&p) else {
                    return Ok(None);
                };
                match kind {
                    KIND_LINES => {
                        self.found(pane);
                        self.lines(data)?;
                    }
                    _ if pane != self.pane => {}
                    KIND_OUTPUT => self.output(data)?,
                    KIND_SNAPSHOT | KIND_SNAPSHOT_Z => {
                        let packed = kind == KIND_SNAPSHOT_Z;
                        let s = Snapshot::of(data.to_vec(), packed, data.len(), None)?;
                        self.anew(s)?;
                    }
                    _ => {}
                }
                return Ok(None);
            }
        };
        if let Some(id) = v.get("id").and_then(Value::as_u64) {
            let came = self.came.take().filter(|(re, _)| *re == id);
            return match self.asks.remove(&id) {
                Some(ask) => self.reply(ask, &v, came.map(|(_, s)| s)),
                None => Ok(None),
            };
        }
        let data = |k: &str| v.get("data").and_then(|d| d.get(k));
        let ours = data("pane").and_then(Value::as_str) == Some(&self.target);
        match v.get("event").and_then(Value::as_str) {
            Some("pane.exited") if ours => {
                self.last_words()?;
                let code = data("exit_code").and_then(Value::as_i64);
                return Ok(Some(End::Exited(code)));
            }
            // From servers that know nothing of binary output.
            Some("pane.output") if ours => {
                let text = data("data_b64").and_then(Value::as_str).unwrap_or("");
                if let Ok(data) = base64::engine::general_purpose::STANDARD.decode(text) {
                    self.output(&data)?;
                }
            }
            _ => {}
        }
        Ok(None)
    }

    fn found(&mut self, pane: u32) {
        self.pane = pane;
        self.wire.found(pane);
    }

    /// The answer to a request. `came`: the lines in front of it.
    fn reply(&mut self, ask: Ask, v: &Value, came: Option<Snapshot>) -> Result<Option<End>> {
        let r = match v.get("error").filter(|e| !e.is_null()) {
            None => Ok(v.get("result").unwrap_or(&Value::Null)),
            Some(e) => Err(crate::conn::ServerError::from_json(e)),
        };
        let of_the_pane = matches!(ask, Ask::Attach(_) | Ask::Rest | Ask::Quiet);
        if self.seen && of_the_pane && r.as_ref().is_err_and(|e| e.code == "not_found") {
            // It has ended since it was last seen.
            return Ok(Some(End::Exited(None)));
        }
        match ask {
            Ask::Flow => self.wire.get().acks = r.is_ok(),
            Ask::Binary(since) => {
                r?;
                self.trip = since.elapsed();
            }
            Ask::Quiet => {
                r?;
            }
            Ask::Attach(held) => {
                let v = r?;
                if let Some(id) = v.pointer("/pane/id").and_then(Value::as_str) {
                    self.target = id.to_owned();
                }
                self.found(lb_proto::model::pane_number(&self.target).unwrap_or(0));
                let came = match came {
                    Some(s) => Some(s),
                    None => Snapshot::in_answer(v)?,
                };
                // Without one the next message is a newer one.
                if let Some(s) = came {
                    let kept = v.get("kept").cloned();
                    let same = kept.and_then(|k| serde_json::from_value(k).ok());
                    self.first(s, held.zip(same))?;
                }
                // Nobody was there to be told that it has ended. One that had ended before is only
                // looked at.
                let code = v.pointer("/pane/exit_code").and_then(Value::as_i64);
                if self.runs && code.is_some() {
                    self.last_words()?;
                    return Ok(Some(End::Exited(code)));
                }
                self.runs = code.is_none();
            }
            Ask::Rest => {
                if let Some(s) = Snapshot::in_answer(r?)?
                    && matches!(self.stage, Stage::Filling(_))
                {
                    self.live(None);
                    self.paint(&s.data, s.credit, false)?;
                }
            }
            // An error: the lines are not there any more. What is here will do.
            Ask::Older(since, place) => self.older(since, &place, r.ok(), came),
            Ask::Where(place) => {
                let line = r.ok().and_then(|v| v.get("line")).and_then(Value::as_i64);
                if let (Some(m), Some(line)) = (&mut self.mirror, line)
                    && m.term.has_place(&place)
                {
                    m.number(place.line, line);
                }
            }
        }
        Ok(None)
    }

    /// Numbered lines, or the next part of them.
    fn lines(&mut self, data: &[u8]) -> Result<()> {
        let l = Lines::decode(data)
            .ok_or_else(|| anyhow!("protocol error from server: damaged lines"))?;
        if self.part.len() + l.bytes.len() > MOST_UNPACKED {
            bail!("protocol error from server: too many lines at once");
        }
        self.part.extend_from_slice(l.bytes);
        if l.more {
            return Ok(());
        }
        let bytes = std::mem::take(&mut self.part);
        let credit = bytes.len();
        let at = Numbers {
            first: l.first,
            oldest: l.oldest,
            size: l.size,
        };
        let s = Snapshot::of(bytes, l.deflated, credit, Some(at))?;
        match l.re {
            0 => self.anew(s)?,
            re => self.came = Some((re, s)),
        }
        Ok(())
    }

    fn output(&mut self, data: &[u8]) -> Result<()> {
        if matches!(self.stage, Stage::Coming) {
            // It is part of the screen that comes.
            self.wire.skipped(data.len());
            return Ok(());
        }
        if let Some(m) = &mut self.mirror {
            m.feed(data);
        }
        if let Stage::Filling(f) = &mut self.stage {
            f.behind |= self.mirror.as_ref().is_some_and(|m| m.news() > 0);
            if f.behind {
                self.wire.skipped(data.len());
                return Ok(());
            }
        }
        self.sink.write(data, data.len(), false)?;
        if let Some(m) = &mut self.mirror {
            m.shown = m.term.top_line();
        }
        Ok(())
    }

    /// The pane has ended. What was held back is all there will be of it.
    fn last_words(&mut self) -> Result<()> {
        let near = !self.wire.asks();
        if let Stage::Filling(f) = &self.stage
            && f.behind
        {
            let room = f.room.unwrap_or(if near { usize::MAX } else { UNKNOWN });
            self.show_all(room)?;
        }
        Ok(())
    }

    /// The first screen of a connection. `join`: which of the lines that are here the server has too.
    fn first(&mut self, s: Snapshot, join: Option<(Held, Same)>) -> Result<()> {
        if !self.seen {
            // What the terminal showed before goes into its history. After that the screen is the pane's, and what a
            // break of the connection left on it goes nowhere.
            self.sink.buf.extend_from_slice(b"\x1b[H\x1b[2J");
        }
        if !self.slow() {
            // All there is.
            self.live(None);
            self.paint(&s.data, s.credit, false)?;
            return Ok(());
        }
        let parts = s.at.is_some();
        let mut new = self.mirror_of(&s);
        if !self.filled {
            let screen = new.picture(0, usize::MAX);
            self.mirror = Some(new);
            self.stage = Fill::begin(parts);
            return self.show_first(&screen, s.credit);
        }
        if let Some(mut old) = self.mirror.take() {
            // Lines keep their numbers as long as the pane has the same width.
            new.shown = old.shown;
            if let Some((held, same)) = join {
                new.term.take_held(&mut old.term, held.end, &same);
                new.shown += same.moved(held.end);
            }
        }
        let screen = new.picture(new.news(), usize::MAX);
        self.live(parts.then_some(new));
        self.paint(&screen, s.credit, false)?;
        Ok(())
    }

    /// The terminal has all it gets of the history. What happens to the pane from now on is only of
    /// use in here if there is a way back.
    fn live(&mut self, m: Option<Mirror>) {
        self.stage = Stage::Live;
        self.filled = true;
        self.mirror = m.filter(|_| self.back.is_some());
    }

    /// The pane that a snapshot is of. The snapshot has a few lines above the screen, and the terminal
    /// may have these already.
    fn mirror_of(&self, s: &Snapshot) -> Mirror {
        let size = self.size.unwrap_or((80, 24));
        let at = s.at.unwrap_or(Numbers {
            first: 0,
            oldest: 0,
            size,
        });
        let mut term = mirror(at.size.0, at.size.1);
        term.feed_snapshot_at(&s.data, at.first);
        if size != at.size {
            // It gets this size next.
            term.resize_mirror(size.0, size.1);
        }
        Mirror {
            shown: term.top_line(),
            oldest: at.oldest,
            term,
        }
    }

    /// A terminal far away tells with this how fast it is.
    fn show_first(&mut self, screen: &[u8], credit: usize) -> Result<()> {
        // Attributes are off already, so these are nothing but bytes.
        let few = match self.wire.asks() {
            true => SAMPLE.saturating_sub(screen.len()) / 3,
            false => 0,
        };
        self.sink.buf.extend_from_slice(&b"\x1b[m".repeat(few));
        let asked = self.paint(screen, credit, true)?;
        self.sample = asked.map(|at| (at, screen.len() + 3 * few));
        Ok(())
    }

    /// The server had to leave out output, and sends the screen as it is now.
    fn anew(&mut self, s: Snapshot) -> Result<()> {
        if matches!(self.stage, Stage::Coming) {
            return self.first(s, None);
        }
        if !self.slow() {
            self.paint(&s.data, s.credit, false)?;
            return Ok(());
        }
        let parts = s.at.is_some();
        let mut new = self.mirror_of(&s);
        if let Stage::Filling(f) = &mut self.stage {
            f.behind = true;
            self.wire.skipped(s.credit);
            self.mirror = Some(new);
            return Ok(());
        }
        if let Some(old) = self.mirror.take() {
            new.shown = old.shown;
        }
        // What was asked for the one before does not fit this one, which has the server's numbers.
        self.asks.retain(|_, a| !matches!(a, Ask::Where(_)));
        for a in self.asks.values_mut() {
            if let Ask::Attach(held) = a {
                *held = None;
            }
        }
        let screen = new.picture(new.news(), usize::MAX);
        self.live(parts.then_some(new));
        self.paint(&screen, s.credit, false)?;
        Ok(())
    }

    /// Lines from further up.
    fn older(&mut self, since: Instant, place: &Place, v: Option<&Value>, came: Option<Snapshot>) {
        let Stage::Filling(f) = &mut self.stage else {
            return;
        };
        f.asked = false;
        let Some(m) = &mut self.mirror else { return };
        if !m.term.has_place(place) {
            // The pane has started anew since. What is above it now is asked for next.
            return;
        }
        let number = |k: &str| v.and_then(|v| v.get(k)).and_then(Value::as_i64);
        let (Some(line), Some(s)) = (number("line"), came) else {
            m.oldest = i64::MAX;
            return;
        };
        let Some(at) = s.at else { return };
        f.here += s.data.len();
        if s.credit >= PIECES.0 / 2 {
            // Without the way there and back.
            let took = since.elapsed().saturating_sub(self.trip);
            let next = s.credit as f64 / took.as_secs_f64().max(0.001) * SPAN;
            f.piece = (next as usize).clamp(PIECES.0, PIECES.1);
        }
        m.number(place.line, line);
        let mut older = mirror(at.size.0, 1);
        older.feed_snapshot(&s.data);
        let end = older.top_line();
        m.term.put_above(line, &mut older, 0..end);
        m.oldest = at.oldest;
    }

    /// What is due. Returns when to look again.
    fn step(&mut self) -> Result<Option<Instant>> {
        let now = Instant::now();
        let mut next = None;
        match &self.notice {
            Some((t, _)) if *t <= now => {
                self.notice = None;
                // The pane's own last line again.
                match &mut self.stage {
                    Stage::Live => self.attach(),
                    Stage::Filling(f) => f.behind = true,
                    Stage::Coming | Stage::Away => {}
                }
            }
            Some((t, _)) => next = Some(*t),
            None => {}
        }
        if self.wire.waits() {
            self.wire.give_up();
            let t = now + Duration::from_secs(1);
            next = Some(next.map_or(t, |n| n.min(t)));
        }
        let t = self.fill(now)?;
        Ok([next, t].into_iter().flatten().min())
    }

    /// Asks for history as long as there is time, and shows it.
    fn fill(&mut self, now: Instant) -> Result<Option<Instant>> {
        let asks = self.wire.asks();
        let (Stage::Filling(f), Some(m)) = (&mut self.stage, &mut self.mirror) else {
            return Ok(None);
        };
        if f.asked {
            return Ok(None);
        }
        // Bytes the terminal takes in a moment.
        let told = f.since + TELLING;
        let room = match f.room {
            None if !asks => Some(usize::MAX),
            None if now >= told => Some(UNKNOWN),
            room => room,
        };
        if !f.parts {
            let Some(room) = room else {
                return Ok(Some(told));
            };
            f.asked = true;
            // Not in parts, so the user waits for all of it.
            let bytes = if self.far { room.min(UNKNOWN) } else { room };
            let p = json!({ "target": self.target, "lines": LINES, "bytes": bytes });
            self.ask(Ask::Rest, "pane.attach", p);
            return Ok(None);
        }
        let first = m.term.first_stored_line();
        let more = m.oldest < first && m.term.primary_history() < m.term.scrollback_limit();
        // A server on this computer sends all that fits at once.
        let enough = f.here > 0 && (!self.far || f.behind) || room.is_some_and(|r| f.here >= r);
        // While output waits, the user does as well.
        let late = self.far && now >= f.since + FILLING;
        if more && !enough && !late {
            let bytes = match room {
                _ if self.far => f.piece,
                Some(room) => room,
                None => return Ok(Some(told)),
            };
            f.asked = true;
            let place = m.term.place();
            let p = json!({
                "target": self.target,
                "place": place,
                "lines": MIRROR,
                "bytes": bytes,
            });
            self.ask(Ask::Older(now, place), "pane.lines", p);
            return Ok(None);
        }
        let Some(room) = room else {
            return Ok(Some(told));
        };
        if m.term.primary_history() == 0 && !f.behind {
            let m = self.mirror.take();
            self.live(m);
        } else {
            self.show_all(room)?;
        }
        Ok(None)
    }

    /// The history that is here, and the screen once more below it.
    fn show_all(&mut self, room: usize) -> Result<()> {
        let Some(mut m) = self.mirror.take() else {
            return Ok(());
        };
        let picture = m.picture(usize::MAX, room);
        self.live(Some(m));
        self.sink.buf.extend_from_slice(b"\x1b[?2026h");
        self.paint(&picture, 0, false)?;
        self.sink.buf.extend_from_slice(b"\x1b[?2026l");
        self.sink.send()?;
        Ok(())
    }
}

/// Attaches to a pane until the user goes, the pane ends, or the connection does and there is no way
/// back. Returns the exit code.
pub(crate) fn run(
    conn: Conn,
    target: &str,
    home_flag: Option<&std::path::Path>,
    raw_output: bool,
    back: Option<Back>,
) -> Result<i32> {
    #[cfg(windows)]
    let conn = by_websocket(conn, home_flag)?;
    #[cfg(not(windows))]
    let _ = home_flag;
    let command = back.as_ref().map(|b| b.command.clone());
    let (pane_id, end) = session(conn, target, raw_output, back)?;
    Ok(report(&pane_id, end, &command.unwrap_or_default()))
}

/// A named pipe cannot be read and written at the same time here.
#[cfg(windows)]
fn by_websocket(conn: Conn, home_flag: Option<&std::path::Path>) -> Result<Conn> {
    if !matches!(conn.transport, crate::conn::Transport::Unix { .. }) {
        return Ok(conn);
    }
    let home = crate::home::home_dir(home_flag)?;
    let sf = crate::home::read_server_file(&home)
        .with_context(|| format!("server.json missing in {}", home.display()))?;
    let url = format!("ws://127.0.0.1:{}", sf.port);
    Conn::websocket(&url, Some(&sf.token), &home, None)
}

/// The exit code for how an attach ended (and the line printed after it). `command`: see
/// [`Back::command`].
fn report(pane_id: &str, end: End, command: &str) -> i32 {
    match end {
        End::Detached => {
            eprintln!("[detached from {pane_id}]");
            0
        }
        End::Exited(code) => {
            eprintln!(
                "[{pane_id} exited{}]",
                code.map(|c| format!(" with {c}")).unwrap_or_default()
            );
            code.unwrap_or(0) as i32
        }
        End::Closed(None) => {
            eprintln!("[server closed the connection]");
            1
        }
        End::Closed(Some(why)) => {
            eprintln!("[the connection to the server broke: {why:#}]");
            1
        }
        End::Lost(why) => {
            let why = match why {
                Some(e) => format!("could not connect again: {e:#}"),
                None => "not connected any more".to_owned(),
            };
            eprintln!("[{why}; the pane keeps running: {command} {pane_id}]");
            1
        }
    }
}

#[cfg(all(test, unix))]
mod tests;
