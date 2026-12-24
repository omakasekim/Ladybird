//! What comes from the terminal: keys for the pane, the key that detaches, and answers to the
//! question how far it is with what was written to it ([`Pace`]).

use super::Event;
use super::link::Link;
use crate::conn::Frame;
use lb_proto::frame::{KIND_INPUT, encode_ack, encode_data};
use std::collections::VecDeque;
use std::io::Read;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// ctrl+\ (FS).
const DETACH: u8 = 0x1c;
/// ctrl+c (ETX).
const INTERRUPT: u8 = 0x03;

/// "Is everything all right?" (DSR 5). A terminal comes to it after all that was written before, and
/// then sends the [`ANSWER`].
pub(super) const QUESTION: &[u8] = b"\x1b[5n";
const ANSWER: &[u8] = b"\x1b[0n";
/// The beginning of an answer that does not go on is a key: the next one, or Escape alone.
const KEY: Duration = Duration::from_millis(30);

/// Ack after so many bytes when the server is on this computer.
const ACK: u32 = 32 * 1024;
/// The same, and ask the terminal again, when one of them is not: often enough for the server to
/// measure a slow link by it.
const EVERY: u32 = 8 * 1024;
/// Questions on their way at most. What is written meanwhile belongs to the next one.
const MOST_OPEN: usize = 8;
/// A terminal that has never answered in this time does not know the question.
const PATIENCE: Duration = Duration::from_secs(3);
/// And one that has lost an answer (somebody reset it) does not hold up the server for longer.
const LOST: Duration = Duration::from_secs(20);

/// How far the terminal is.
///
/// `lb` may run on a computer far from it, in an `ssh`. What it writes then waits in buffers on the way
/// that hold megabytes, and a prompt after ctrl+c would come behind all of that. So the server does not
/// hear of output when it is written, but when the terminal has answered a question that was written
/// behind it.
#[derive(Default)]
pub(super) struct Pace {
    /// Off: what is written counts as shown.
    on: bool,
    answers: bool,
    /// Bytes behind the last question.
    unasked: u32,
    /// Questions without an answer: when they were asked, and the bytes in front of each.
    open: VecDeque<(Instant, u32)>,
    /// Answers that nobody waits for any more. They are no keys, should they come.
    late: usize,
}

impl Pace {
    /// So many bytes are about to be written. True: with a question behind them, if there can be one.
    fn write(&mut self, bytes: u32) -> bool {
        self.unasked = self.unasked.saturating_add(bytes);
        self.on && self.unasked >= EVERY && self.open.len() < MOST_OPEN
    }

    fn ask(&mut self, now: Instant) {
        self.open
            .push_back((now, std::mem::take(&mut self.unasked)));
    }

    /// Bytes the server can hear about without a question.
    fn written(&mut self) -> u32 {
        match self.on {
            true => 0,
            false => std::mem::take(&mut self.unasked),
        }
    }

    /// An answer: since when it was waited for, and the bytes that are on screen now.
    fn answer(&mut self) -> Option<(Instant, u32)> {
        self.answers = true;
        if self.late > 0 {
            self.late -= 1;
            return None;
        }
        self.open.pop_front()
    }

    fn expected(&self) -> usize {
        self.open.len() + self.late
    }

    /// Bytes behind questions that will not be answered.
    fn give_up(&mut self, now: Instant) -> u32 {
        let most = if self.answers { LOST } else { PATIENCE };
        let old = self
            .open
            .front()
            .is_some_and(|(t, _)| now.duration_since(*t) > most);
        if !old {
            return 0;
        }
        self.on = self.answers;
        self.late += self.open.len();
        self.open.drain(..).map(|(_, n)| n).sum::<u32>() + self.written()
    }
}

/// The way to the pane, for the threads that need it.
#[derive(Default)]
pub(super) struct Wire {
    pub link: Option<Link>,
    /// The number of the pane; 0: not known yet.
    pub pane: u32,
    /// The server counts acks.
    pub acks: bool,
    /// It is on another computer.
    far: bool,
    unacked: u32,
    pace: Pace,
    /// Typed before the pane was known.
    early: Vec<u8>,
    /// The user has left the pane. It gets no more keys.
    left: bool,
}

impl Wire {
    fn ack(&mut self, bytes: u32, least: u32) {
        self.unacked = self.unacked.saturating_add(bytes);
        let Some(link) = self.link.as_ref().filter(|_| self.acks) else {
            return;
        };
        if self.unacked >= least.max(1) {
            let mut p = Vec::with_capacity(9);
            encode_ack(self.pane, std::mem::take(&mut self.unacked), &mut p);
            link.send(Frame::Binary(p));
        }
    }

    /// Bytes that are done with, as soon as they are worth a message.
    fn done(&mut self, bytes: u32) {
        self.ack(bytes, if self.far { EVERY } else { ACK });
    }

    fn input(&mut self, keys: &[u8]) {
        match &self.link {
            _ if self.left => {}
            Some(link) if self.pane != 0 => {
                let mut p = Vec::with_capacity(keys.len() + 5);
                encode_data(KIND_INPUT, self.pane, keys, &mut p);
                link.send(Frame::Binary(p));
            }
            Some(_) => self.early.extend_from_slice(keys),
            None => {}
        }
    }
}

/// [`Wire`], shared by the thread that shows output and the one that reads keys.
#[derive(Clone, Default)]
pub(super) struct Shared(Arc<Mutex<Wire>>);

impl Shared {
    pub fn get(&self) -> MutexGuard<'_, Wire> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The terminal is far away, and shows what is written when it can.
    pub fn ask_the_terminal(&self) {
        self.get().pace.on = true;
    }

    pub fn asks(&self) -> bool {
        self.get().pace.on
    }

    /// The pane is known, and what was typed until now goes there.
    pub fn found(&self, pane: u32) {
        let mut w = self.get();
        w.pane = pane;
        let early = std::mem::take(&mut w.early);
        if !early.is_empty() {
            w.input(&early);
        }
    }

    /// Another connection, or none. `far`: to another computer.
    pub fn connect(&self, link: Option<Link>, far: bool) {
        let mut w = self.get();
        (w.link, w.far, w.unacked) = (link, far, 0);
        // What the server of the last one waits for does not matter any more.
        w.pace.unasked = 0;
        w.pace.open.iter_mut().for_each(|(_, n)| *n = 0);
    }

    /// `bytes` that the server waits to hear about are about to be written. Returns when the question
    /// behind them was asked, if there has to be one. `can`: they end where one can stand. `wanted`:
    /// also when it is not time for one yet.
    pub fn write(&self, bytes: u32, can: bool, wanted: bool) -> Option<Instant> {
        let mut w = self.get();
        let due = w.pace.write(bytes);
        if due && !can {
            // The middle of a picture. The server must not wait for its end, which it still has.
            let bytes = std::mem::take(&mut w.pace.unasked);
            w.done(bytes);
        }
        if !can || !(due || wanted && w.pace.on) {
            return None;
        }
        let now = Instant::now();
        w.pace.ask(now);
        Some(now)
    }

    pub fn written(&self) {
        let mut w = self.get();
        let bytes = w.pace.written();
        w.done(bytes);
    }

    /// Bytes that nobody writes to the terminal.
    pub fn skipped(&self, bytes: usize) {
        self.get().done(u32::try_from(bytes).unwrap_or(u32::MAX));
    }

    /// Whether the terminal still has to answer.
    pub fn waits(&self) -> bool {
        !self.get().pace.open.is_empty()
    }

    /// To be called now and then: a terminal that does not answer.
    pub fn give_up(&self) -> bool {
        let mut w = self.get();
        let bytes = w.pace.give_up(Instant::now());
        w.ack(bytes, 1);
        !w.pace.on
    }

    fn answered(&self) -> Option<Instant> {
        let mut w = self.get();
        let (asked, bytes) = w.pace.answer()?;
        w.ack(bytes, 1);
        Some(asked)
    }
}

/// Takes the [`ANSWER`]s out of what is typed.
#[derive(Default)]
struct Answers {
    /// What may be the beginning of one.
    held: Vec<u8>,
}

impl Answers {
    /// `most`: so many can come. Puts the keys into `keys` and returns how many came.
    fn take(&mut self, bytes: &[u8], most: usize, keys: &mut Vec<u8>) -> usize {
        let mut n = 0;
        for &b in bytes {
            if n == most || b != ANSWER[self.held.len()] {
                keys.append(&mut self.held);
            }
            if n < most && b == ANSWER[self.held.len()] {
                self.held.push(b);
            } else {
                keys.push(b);
            }
            if self.held.len() == ANSWER.len() {
                self.held.clear();
                n += 1;
            }
        }
        if n == most {
            keys.append(&mut self.held);
        }
        n
    }
}

/// The keys before the one that detaches, and whether that one was there.
fn split_detach(buf: &[u8]) -> (&[u8], bool) {
    match buf.iter().position(|&b| b == DETACH) {
        Some(i) => (&buf[..i], true),
        None => (buf, false),
    }
}

/// Reads the terminal as long as the command runs, whatever happens to the connection.
pub(super) fn listen(wire: Shared, events: Sender<Event>) -> std::io::Result<()> {
    let read = move || {
        let mut stdin = std::io::stdin().lock();
        let mut buf = vec![0u8; 16 * 1024];
        let mut answers = Answers::default();
        let mut keys = Vec::new();
        loop {
            keys.clear();
            if !answers.held.is_empty() && !more_within(KEY) {
                keys.append(&mut answers.held);
            } else {
                let n = match stdin.read(&mut buf) {
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Ok(0) | Err(_) => {
                        let _ = events.send(Event::Gone);
                        return;
                    }
                    Ok(n) => n,
                };
                let most = wire.get().pace.expected();
                for _ in 0..answers.take(&buf[..n], most, &mut keys) {
                    if let Some(asked) = wire.answered()
                        && events.send(Event::Here(asked, Instant::now())).is_err()
                    {
                        return;
                    }
                }
            }
            let (data, detach) = split_detach(&keys);
            let mut w = wire.get();
            if !data.is_empty() {
                w.input(data);
            }
            let leaves = detach || w.link.is_none() && data.contains(&INTERRUPT);
            // Whatever comes now, only answers are still of interest.
            let first = leaves && !w.left;
            w.left |= leaves;
            drop(w);
            if first && events.send(Event::Detach).is_err() {
                return;
            }
        }
    };
    std::thread::Builder::new()
        .name("lb-keys".into())
        .spawn(read)
        .map(drop)
}

/// Whether more comes from the terminal in this time.
#[cfg(unix)]
fn more_within(d: Duration) -> bool {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let stdin = std::io::stdin();
    let mut fds = [PollFd::new(&stdin, PollFlags::IN)];
    let end = Instant::now() + d;
    loop {
        let left = end.saturating_duration_since(Instant::now());
        let left = Timespec::try_from(left).ok();
        match poll(&mut fds, left.as_ref()) {
            Err(rustix::io::Errno::INTR) => {}
            r => return !matches!(r, Ok(0)),
        }
    }
}

/// Only Unix asks questions ([`super::far_terminal`]).
#[cfg(not(unix))]
fn more_within(_: Duration) -> bool {
    false
}

/// Tells about every change of the terminal's size.
#[cfg(unix)]
pub(super) fn watch_size(events: Sender<Event>) {
    let Ok(mut signals) = signal_hook::iterator::Signals::new([signal_hook::consts::SIGWINCH])
    else {
        return;
    };
    std::thread::spawn(move || {
        for _ in signals.forever() {
            if events.send(Event::Size).is_err() {
                return;
            }
        }
    });
}

#[cfg(windows)]
pub(super) fn watch_size(events: Sender<Event>) {
    let mut last = super::term_size();
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_millis(250));
            let now = super::term_size();
            if now != last {
                last = now;
                if events.send(Event::Size).is_err() {
                    return;
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detach_key_splits_input() {
        assert_eq!(split_detach(b"abc"), (&b"abc"[..], false));
        assert_eq!(split_detach(b"ab\x1ccd"), (&b"ab"[..], true));
        assert_eq!(split_detach(b"\x1c"), (&b""[..], true));
        // Escape sequences pass through untouched.
        assert_eq!(split_detach(b"\x1b[A\x03"), (&b"\x1b[A\x03"[..], false));
    }

    /// Everything typed arrives in its order, and every answer is taken out, wherever a read ends.
    #[test]
    fn answers_are_no_keys() {
        let typed = b"a\x1b[0nb\x1b[A\x1b\x1b[0n\x1b[0m\x1b[0nc\x1b[";
        let without = b"ab\x1b[A\x1b\x1b[0mc\x1b[";
        for i in 0..=typed.len() {
            for j in i..=typed.len() {
                let (mut a, mut keys) = (Answers::default(), Vec::new());
                let mut left = 3;
                for part in [&typed[..i], &typed[i..j], &typed[j..]] {
                    left -= a.take(part, left, &mut keys);
                }
                keys.append(&mut a.held);
                assert_eq!(left, 0, "split at {i} and {j}");
                assert_eq!(keys, without, "split at {i} and {j}");
            }
        }
    }

    /// More of them than questions: somebody types them, or pastes.
    #[test]
    fn what_nobody_asked_for_is_a_key() {
        let (mut a, mut keys) = (Answers::default(), Vec::new());
        assert_eq!(a.take(b"\x1b[0n\x1b[0nx", 1, &mut keys), 1);
        assert_eq!(keys, b"\x1b[0nx");
        assert_eq!(a.take(b"\x1b", 0, &mut keys), 0);
        assert_eq!(keys, b"\x1b[0nx\x1b");
    }

    fn after(t: Instant, secs: u64) -> Instant {
        t + Duration::from_secs(secs)
    }

    /// The server hears of output when the terminal has it, and not before.
    #[test]
    fn output_counts_when_it_is_answered() {
        let t = Instant::now();
        let mut p = Pace {
            on: true,
            ..Pace::default()
        };
        assert!(!p.write(EVERY - 1));
        assert_eq!(p.written(), 0);
        assert!(p.write(1));
        p.ask(t);
        assert!(p.write(EVERY));
        p.ask(after(t, 1));
        assert_eq!((p.expected(), p.answer()), (2, Some((t, EVERY))));
        assert_eq!(p.answer(), Some((after(t, 1), EVERY)));
        assert_eq!((p.expected(), p.answer()), (0, None));
        // Not one question behind the other on a link that has enough to do.
        for _ in 0..MOST_OPEN {
            assert!(p.write(EVERY));
            p.ask(t);
        }
        assert!(!p.write(5 * EVERY));
        p.answer();
        assert!(p.write(0));
        p.ask(t);
        assert_eq!(p.open.back(), Some(&(t, 5 * EVERY)));
    }

    #[test]
    fn a_terminal_that_knows_no_questions() {
        let t = Instant::now();
        let mut p = Pace {
            on: true,
            ..Pace::default()
        };
        p.write(EVERY);
        p.ask(t);
        p.write(10);
        assert_eq!(p.give_up(after(t, 2)), 0);
        assert_eq!(p.give_up(after(t, 4)), EVERY + 10);
        assert!(!p.on);
        p.write(7);
        assert_eq!(p.written(), 7);
        // It comes to it after all: no key, and nothing counts twice.
        assert_eq!((p.expected(), p.answer(), p.expected()), (1, None, 0));
    }

    /// Somebody has reset it, and answers are lost. The next questions are asked all the same.
    #[test]
    fn a_terminal_that_lost_an_answer() {
        let t = Instant::now();
        let mut p = Pace {
            on: true,
            ..Pace::default()
        };
        p.ask(t);
        assert!(p.answer().is_some());
        p.write(EVERY);
        p.ask(t);
        assert_eq!(p.give_up(after(t, 19)), 0);
        assert_eq!(p.give_up(after(t, 21)), EVERY);
        assert!(p.on && p.write(EVERY));
    }

    #[test]
    fn a_picture_does_not_hold_up_the_server() {
        let wire = Shared::default();
        wire.ask_the_terminal();
        assert!(wire.write(EVERY / 2, false, false).is_none());
        assert_eq!(wire.get().unacked, 0);
        assert!(wire.write(EVERY / 2, false, true).is_none());
        assert_eq!(wire.get().unacked, EVERY);
        assert!(wire.write(3, true, true).is_some());
        assert_eq!(wire.get().unacked, EVERY);
        assert!(wire.answered().is_some());
        assert_eq!(wire.get().unacked, EVERY + 3);
    }
}
