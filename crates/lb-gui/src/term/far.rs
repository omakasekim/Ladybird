//! A view that has only some of its pane's lines: which ones it lacks, when to ask for them, and how
//! it goes on when the pane starts anew. The asking is in app/lines.rs.

use std::time::{Duration, Instant};

use lb_term::{Place, Same, Terminal};

use super::{PaneTerm, PaneView};

/// Lines to have ready above the view: more than anybody scrolls while the next ones come.
const NEAR: i64 = 300;
/// Bytes to ask for while nobody waits for them. What is typed meanwhile has to wait until they are
/// through, and that is a tenth of a second at 100 KB/s.
const FEW: usize = 8 << 10;
/// Bytes to ask for when somebody does: the first time, at least, and at most.
const FIRST: usize = 32 << 10;
const LEAST: usize = 16 << 10;
const MOST: usize = 1 << 20;
/// How long those should take, in seconds, if the link is as fast as it was the last time.
const SPAN: f64 = 0.4;
/// A key was typed: its echo comes first.
const TYPING: Duration = Duration::from_secs(1);
/// After an answer that did not help, this long at first, and twice as long every next time.
const PAUSE: Duration = Duration::from_secs(1);
const LONGEST_PAUSE: Duration = Duration::from_secs(60);

/// How much comes for a pane, half of it forgotten after [`Traffic::HALF`].
#[derive(Clone, Copy, Debug, Default)]
pub struct Traffic {
    at: Option<Instant>,
    bytes: f64,
}

impl Traffic {
    const HALF: Duration = Duration::from_millis(300);
    /// A spinner does not count.
    const LITTLE: f64 = 4096.0;

    fn left(&self, now: Instant) -> f64 {
        let ago = self.at.map_or(Duration::ZERO, |t| now.duration_since(t));
        self.bytes * 0.5f64.powf(ago.as_secs_f64() / Traffic::HALF.as_secs_f64())
    }

    pub fn count(&mut self, bytes: usize, now: Instant) {
        self.bytes = self.left(now) + bytes as f64;
        self.at = Some(now);
    }

    /// When there is little of it, if no more comes.
    pub fn calm(&self, now: Instant) -> Instant {
        let halves = (self.left(now) / Traffic::LITTLE).log2().max(0.0);
        now + Traffic::HALF.mul_f64(halves)
    }
}

/// A request for older lines that is on its way.
#[derive(Debug)]
pub struct Asked {
    pub id: u64,
    /// The first lines here: the ones above are what is asked for.
    pub place: Place,
    at: Instant,
}

/// The lines of a pane above the first one here.
#[derive(Debug, Default)]
pub struct Rest {
    /// There are some, as far as is known.
    pub more: bool,
    pub asked: Option<Asked>,
    /// They came, and the parser is putting them where they belong.
    pub placing: bool,
    /// The line somebody waits for; `i64::MIN`: all of them.
    pub wanted: Option<i64>,
    /// Bytes to ask for when somebody waits. 0: not known yet.
    bytes: usize,
    /// Not before then, and how long that pause is.
    pause: Option<(Instant, Duration)>,
}

/// How a view looks at its lines.
#[derive(Clone, Copy, Debug)]
pub struct Look {
    /// The number of the first line here.
    first: i64,
    /// Lines above the first one in view.
    above: i64,
    /// Scrolled back.
    up: bool,
    /// The scrollback here is full, or a full-screen program hides it.
    full: bool,
    hidden: bool,
}

impl Look {
    pub fn of(t: &Terminal) -> Look {
        let first = t.first_stored_line();
        Look {
            first,
            above: t.viewport_to_abs(0) - first,
            up: t.display_offset() > 0,
            full: t.primary_history() >= t.scrollback_limit(),
            hidden: t.modes().alt_screen,
        }
    }
}

/// What to do about the lines that are missing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Due {
    Nothing,
    /// Look again then.
    At(Instant),
    /// Ask for this many bytes.
    Now(usize),
}

impl Rest {
    /// Some are not here yet: nobody has asked for them, they are on their way, or the parser is at it.
    pub fn missing(&self) -> bool {
        self.more || self.placing
    }

    /// The pane starts anew. How fast the link is stays known, and that asking was in vain.
    pub fn again(&mut self, more: bool) {
        *self = Rest {
            more,
            bytes: self.bytes,
            pause: self.pause,
            ..Rest::default()
        };
    }

    /// `typed`: when the last key was.
    pub fn due(&mut self, look: Look, traffic: &Traffic, typed: Instant, now: Instant) -> Due {
        if look.full {
            self.more = false;
        }
        if !self.more || self.asked.is_some() || self.placing {
            return Due::Nothing;
        }
        let near = !look.hidden && look.above < NEAR;
        let waits = self.wanted.is_some_and(|l| l < look.first) || near && look.up;
        if let Some((t, _)) = self.pause
            && now < t
        {
            return if waits || near {
                Due::At(t)
            } else {
                Due::Nothing
            };
        }
        if waits {
            return Due::Now(if self.bytes == 0 { FIRST } else { self.bytes });
        }
        if !near {
            return Due::Nothing;
        }
        let calm = traffic.calm(now).max(typed + TYPING);
        if calm > now {
            Due::At(calm)
        } else {
            Due::Now(FEW)
        }
    }

    pub fn ask(&mut self, id: u64, place: Place, now: Instant) {
        self.asked = Some(Asked { id, place, at: now });
    }

    /// The answer to a request came with `bytes` bytes of lines, over a link with this round trip.
    pub fn answered(&mut self, asked: &Asked, bytes: usize, rtt: Duration, now: Instant) {
        self.pause = None;
        let took = now.duration_since(asked.at).saturating_sub(rtt);
        // Little is through at once, however fast the link is.
        if bytes >= FEW / 2 {
            let speed = bytes as f64 / took.as_secs_f64().max(0.001);
            self.bytes = ((speed * SPAN) as usize).clamp(LEAST, MOST);
        }
    }

    /// The answer did not help: the lines here are others by now, or the pane there has another
    /// width. That may be over soon.
    pub fn refused(&mut self, now: Instant) {
        let wait = self
            .pause
            .map_or(PAUSE, |(_, d)| (d * 2).min(LONGEST_PAUSE));
        self.pause = Some((now + wait, wait));
    }
}

/// A pane as it is now, for a view that shows what it was.
pub struct Next {
    /// Its lines have the numbers they have on the server.
    pub term: Terminal,
    /// The number of the oldest line there.
    pub oldest: i64,
    /// Bytes the server waits to hear about.
    pub credit: usize,
}

impl Next {
    /// Whether there are lines above the first one here.
    pub fn more(&self) -> bool {
        self.oldest < self.term.first_stored_line()
    }

    /// Output that came since.
    pub fn feed(&mut self, data: &[u8]) {
        self.credit += data.len();
        self.term.feed_into(data, &mut Vec::new());
    }
}

/// The lines of a view that the server has as well.
pub struct Join {
    pub same: Same,
    /// [`lb_term::Held::end`] when the view said what it has.
    pub end: i64,
}

impl PaneView {
    /// Nothing comes for it any more: the connection broke, or it is not on screen.
    pub fn cut_off(&mut self) {
        self.stale = true;
        self.next = None;
        let more = self.rest.more;
        self.rest.again(more);
    }

    /// Whether the user reads further up.
    pub fn scrolled_back(&self) -> bool {
        self.term.lock().display_offset() > 0
    }

    /// The pane starts anew with `new`. Lines that are here already come along if they join
    /// (`join`). If they do not, and somebody is `reading` here, `new` waits in [`PaneView::next`].
    /// Returns the bytes that the server can hear about now.
    pub fn renew(&mut self, mut new: Next, join: Option<Join>, reading: bool) -> usize {
        new.credit += self.next.take().map_or(0, |n| n.credit);
        let (mut marked, mut moved) = (self.blocks.marked(&self.term.lock()), 0);
        let mut joined = false;
        let join = join.filter(|j| {
            // What is read has to be among the lines that come along.
            let line = self.term.lock().viewport_to_abs(0) + j.same.moved(j.end);
            !reading || line >= j.same.first
        });
        if let Some(Join { same, end }) = join {
            let mut old = self.term.lock();
            moved = same.moved(end);
            let top = (old.display_offset() > 0).then(|| old.viewport_to_abs(0) + moved);
            joined = new.term.take_held(&mut old, end, &same);
            if joined && let Some(line) = top {
                new.term.scroll_to_abs_line(line);
            }
        }
        self.stale = false;
        if reading && !joined {
            self.next = Some(Box::new(new));
            return 0;
        }
        if !joined {
            marked.selected = None;
        }
        self.blocks.mark_again(&new.term, &marked, moved);
        self.rest.again(new.more());
        self.term = PaneTerm::new(new.term);
        self.line_delta = 0;
        self.has_snapshot = true;
        self.palette_dirty = true;
        self.hover = None;
        self.sync_started = None;
        self.scroll.stop();
        self.predict.forget();
        if let Some(s) = &mut self.search {
            s.touch(true);
        }
        self.invalidate();
        new.credit
    }

    /// Gives back what is only there to draw it.
    pub fn shed(&mut self) {
        self.batch = Default::default();
        self.rows = Vec::new();
        self.row_dirty = Vec::new();
        self.peek = Vec::new();
        self.scratch = Vec::new();
        self.layouts = Vec::new();
        self.search_rows = Vec::new();
        self.search = None;
        self.img_start = 0;
        self.img_atlas_gen = None;
        self.invalidate();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    fn place() -> Place {
        let mut t = Terminal::new(20, 2, 100);
        t.feed(b"one\r\ntwo\r\nthree");
        t.place()
    }

    fn look(above: i64, up: bool) -> Look {
        Look {
            first: 5000,
            above,
            up,
            full: false,
            hidden: false,
        }
    }

    fn rest() -> Rest {
        Rest {
            more: true,
            ..Rest::default()
        }
    }

    #[test]
    fn traffic_is_forgotten_and_a_spinner_is_none() {
        let t = Instant::now();
        let mut a = Traffic::default();
        assert_eq!(a.calm(t), t);
        a.count(65536, t);
        // Four halves make 64 KiB to 4 KiB.
        let calm = a.calm(t) - t;
        assert!(
            calm > 1190 * MS && calm < 1210 * MS,
            "calm again after {calm:?}"
        );
        assert_eq!(a.calm(t + 1300 * MS), t + 1300 * MS);
        let mut spinner = Traffic::default();
        for i in 0..100 {
            spinner.count(300, t + i * 100 * MS);
        }
        assert_eq!(spinner.calm(t + 10_000 * MS), t + 10_000 * MS);
        let mut flood = Traffic::default();
        for i in 0..100 {
            flood.count(8000, t + i * 100 * MS);
        }
        assert!(flood.calm(t + 9_900 * MS) > t + 10_400 * MS);
    }

    #[test]
    fn a_few_lines_while_nobody_waits_and_many_when_somebody_does() {
        let t = Instant::now() + 10 * TYPING;
        let long_ago = t - 5 * TYPING;
        let calm = Traffic::default();
        let mut r = rest();
        assert_eq!(r.due(look(0, false), &calm, long_ago, t), Due::Now(FEW));
        // Not in the middle of typing, and not in the middle of a flood.
        let typed = t - 200 * MS;
        assert_eq!(
            r.due(look(0, false), &calm, typed, t),
            Due::At(typed + TYPING)
        );
        let mut flood = Traffic::default();
        flood.count(1 << 20, t);
        let Due::At(later) = r.due(look(0, false), &flood, long_ago, t) else {
            panic!("asked in a flood");
        };
        assert!(later > t + 2000 * MS && later < t + 3000 * MS);
        // Somebody who scrolls up does not wait for that.
        assert_eq!(r.due(look(100, true), &flood, typed, t), Due::Now(FIRST));
        // Enough lines are there.
        assert_eq!(r.due(look(NEAR, true), &calm, typed, t), Due::Nothing);
        assert_eq!(r.due(look(NEAR, false), &calm, long_ago, t), Due::Nothing);
        // A search wants them all, a jump those down from its line.
        r.wanted = Some(i64::MIN);
        assert_eq!(r.due(look(9999, false), &flood, typed, t), Due::Now(FIRST));
        r.wanted = Some(5000);
        assert_eq!(r.due(look(9999, false), &flood, typed, t), Due::Nothing);
        r.wanted = Some(4999);
        assert_eq!(r.due(look(9999, false), &flood, typed, t), Due::Now(FIRST));
        // One at a time, and the last ones are not here before they are in their place.
        r.wanted = Some(0);
        r.ask(7, place(), t);
        assert_eq!(r.due(look(0, true), &calm, long_ago, t), Due::Nothing);
        (r.asked, r.more, r.placing) = (None, false, true);
        assert!(r.missing());
        r.placing = false;
        assert!(!r.missing());
    }

    #[test]
    fn nothing_when_there_are_none_or_no_room_for_them() {
        let t = Instant::now() + 10 * TYPING;
        let long_ago = t - 5 * TYPING;
        let calm = Traffic::default();
        let mut r = Rest {
            wanted: Some(i64::MIN),
            ..Rest::default()
        };
        assert_eq!(r.due(look(0, true), &calm, long_ago, t), Due::Nothing);
        let mut r = rest();
        let hidden = Look {
            hidden: true,
            ..look(0, false)
        };
        assert_eq!(r.due(hidden, &calm, long_ago, t), Due::Nothing);
        let full = Look {
            full: true,
            ..look(0, true)
        };
        assert_eq!(r.due(full, &calm, long_ago, t), Due::Nothing);
        assert!(!r.more);
    }

    #[test]
    fn as_much_as_the_link_takes_in_a_moment() {
        let t = Instant::now() + 10 * TYPING;
        let up = look(0, true);
        let calm = Traffic::default();
        let mut r = rest();
        // 32 KiB in 330 ms and a round trip of 150: 100 KB/s.
        r.ask(1, place(), t);
        let asked = r.asked.take().unwrap();
        r.answered(&asked, FIRST, 150 * MS, t + 480 * MS);
        let Due::Now(n) = r.due(up, &calm, t, t) else {
            panic!()
        };
        assert!((38_000..41_000).contains(&n), "{n}");
        // A few bytes say nothing.
        r.answered(&asked, 100, 150 * MS, t + 480 * MS);
        assert_eq!(r.due(up, &calm, t, t), Due::Now(n));
        r.answered(&asked, 50_000, Duration::ZERO, t);
        assert_eq!(r.due(up, &calm, t, t), Due::Now(MOST));
        r.answered(&asked, 5_000, Duration::ZERO, t + 5000 * MS);
        assert_eq!(r.due(up, &calm, t, t), Due::Now(LEAST));
        // It is still known when the pane starts anew.
        r.again(true);
        assert_eq!(r.due(up, &calm, t, t), Due::Now(LEAST));
    }

    #[test]
    fn it_does_not_ask_again_and_again_in_vain() {
        let t = Instant::now() + 10 * TYPING;
        let up = look(0, true);
        let calm = Traffic::default();
        let mut r = rest();
        r.refused(t);
        assert_eq!(r.due(up, &calm, t, t), Due::At(t + PAUSE));
        assert_eq!(r.due(up, &calm, t, t + PAUSE), Due::Now(FIRST));
        r.refused(t);
        r.refused(t);
        assert_eq!(r.due(up, &calm, t, t), Due::At(t + 4 * PAUSE));
        for _ in 0..20 {
            r.refused(t);
        }
        assert_eq!(r.due(up, &calm, t, t), Due::At(t + LONGEST_PAUSE));
        // Not even when the pane starts anew, until there is an answer.
        r.again(true);
        assert_eq!(r.due(up, &calm, t, t), Due::At(t + LONGEST_PAUSE));
        r.ask(1, place(), t);
        let asked = r.asked.take().unwrap();
        r.answered(&asked, 100, Duration::ZERO, t);
        assert_eq!(r.due(up, &calm, t, t), Due::Now(FIRST));
    }
}
