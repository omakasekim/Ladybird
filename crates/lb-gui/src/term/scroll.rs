//! Smooth scrolling of the scrollback (setting `smooth_scroll`, on by default, off under
//! `reduce_motion`). A trackpad moves the rows by exact pixels; a wheel notch glides whole
//! lines. The terminal itself still scrolls by lines: this keeps the part of a line between
//! them, which the pane draws as a pixel offset (`PaneView::shift`).
//!
//! At rest the rows always sit on whole lines, so selections, hints and copy mode never see a
//! half line, and [`Glide::wake`] asks for no frame at all.

use std::time::{Duration, Instant};

/// Time constant of the ease-out: 95 % of the way in three of these.
const TAU: f32 = 0.035;
/// A trackpad this long without a movement lets the rows settle on the nearest line.
const SETTLE: Duration = Duration::from_millis(150);
/// Closer than this (physical px) counts as arrived.
const NEAR: f64 = 0.5;

#[derive(Clone, Copy, Debug, Default)]
pub struct Glide {
    /// How far the rows are pushed down (physical px), from 0 to under one line.
    frac: f64,
    /// Pixels to move at the next step, at once (a finger on the trackpad).
    jump: f64,
    /// Pixels still to glide, positive towards the history.
    left: f64,
    /// What the finger moved beyond the line the rows settled on; the next movement gets it.
    owed: f64,
    /// Last step of a glide.
    stepped: Option<Instant>,
    /// Last trackpad movement not settled yet.
    touched: Option<Instant>,
    /// (line at the top, display offset) after the last step: something else that scrolls the
    /// view meanwhile wins.
    seen: Option<(i64, usize)>,
}

/// What the terminal shows before a step.
#[derive(Clone, Copy, Debug)]
pub struct View {
    /// Absolute line on the first row.
    pub top: i64,
    /// Lines scrolled up from the live screen, and the most there are.
    pub offset: usize,
    pub history: usize,
}

impl Glide {
    /// Nothing moves and nothing waits to.
    pub fn at_rest(&self) -> bool {
        self.frac == 0.0 && self.jump == 0.0 && self.left == 0.0
    }

    /// A trackpad moved by `px`.
    pub fn pixels(&mut self, px: f32, now: Instant) {
        self.jump += f64::from(px) + self.left + self.owed;
        self.left = 0.0;
        self.owed = 0.0;
        self.touched = Some(now);
    }

    /// A wheel turned by `n` lines of `cell_h` px.
    pub fn lines(&mut self, n: i32, cell_h: f32, now: Instant) {
        if self.left == 0.0 {
            self.stepped = Some(now);
        }
        self.left += f64::from(n) * f64::from(cell_h);
        self.owed = 0.0;
    }

    /// Forget all movement: the rows are back on whole lines.
    pub fn stop(&mut self) {
        *self = Glide::default();
    }

    /// Advances to `now` and returns the lines the terminal has to scroll by. Call
    /// [`moved`](Self::moved) once it did.
    pub fn step(&mut self, v: View, cell_h: f32, now: Instant) -> i32 {
        let cell = f64::from(cell_h);
        if self.at_rest() || cell < 1.0 {
            return 0;
        }
        // Scrolled by something else (a jump to a prompt, typing): that position stands. At the
        // live screen new output moves the top line without anyone scrolling.
        if let Some((top, offset)) = self.seen
            && top != v.top
            && (offset, v.offset) != (0, 0)
        {
            self.stop();
            return 0;
        }
        let mut by = std::mem::take(&mut self.jump);
        if self.left == 0.0 && by == 0.0 && self.touched.is_none_or(|t| now >= t + SETTLE) {
            let to = if self.frac * 2.0 < cell { 0.0 } else { cell };
            self.left = to - self.frac;
            self.owed = -self.left;
            self.touched = None;
            self.stepped = Some(now);
        }
        if self.left != 0.0 {
            let dt = self
                .stepped
                .map_or(0.0, |t| now.saturating_duration_since(t).as_secs_f32());
            let mut s = self.left * f64::from(1.0 - (-dt / TAU).exp());
            if (self.left - s).abs() < NEAR {
                s = self.left;
            }
            self.left -= s;
            self.stepped = Some(now);
            by += s;
        }
        let max = v.history as f64 * cell;
        let want = v.offset as f64 * cell + self.frac + by;
        let pos = want.clamp(0.0, max);
        if pos != want {
            // The end of the scrollback, either one.
            self.left = 0.0;
            self.owed = 0.0;
        }
        let mut line = (pos / cell).floor();
        self.frac = pos - line * cell;
        // Rounding errors of many steps add up to far less than this.
        if self.frac > cell - 0.01 {
            line += 1.0;
            self.frac = 0.0;
        } else if self.frac < 0.01 {
            self.frac = 0.0;
        }
        (line as i64 - v.offset as i64) as i32
    }

    /// The terminal scrolled as [`step`](Self::step) said and shows this now.
    pub fn moved(&mut self, top: i64, offset: usize) {
        self.seen = (!self.at_rest()).then_some((top, offset));
        if self.at_rest() {
            self.touched = None;
            self.stepped = None;
        }
    }

    /// How far to push the rows down, in whole physical px (text stays sharp).
    pub fn shift(&self) -> f32 {
        self.frac.round() as f32
    }

    /// When the next frame is due: the next display refresh while gliding, the settling after
    /// a trackpad movement, never at rest.
    pub fn wake(&self, now: Instant, refresh: Duration) -> Option<Instant> {
        if self.at_rest() {
            None
        } else if self.left != 0.0 || self.jump != 0.0 {
            Some(now + refresh)
        } else {
            Some(self.touched.map_or(now, |t| t + SETTLE).max(now + refresh))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CELL: f32 = 18.0;
    const FRAME: Duration = Duration::from_millis(8);

    /// A terminal as far as scrolling goes, with a clock.
    struct Rig {
        g: Glide,
        offset: usize,
        history: usize,
        now: Instant,
        frames: usize,
    }

    impl Rig {
        fn new(offset: usize) -> Rig {
            Rig {
                g: Glide::default(),
                offset,
                history: 100,
                now: Instant::now(),
                frames: 0,
            }
        }

        /// Draws one frame; returns the drawn position in px above the live screen.
        fn frame(&mut self) -> f32 {
            let v = View {
                top: 100 - self.offset as i64,
                offset: self.offset,
                history: self.history,
            };
            let n = self.g.step(v, CELL, self.now);
            self.offset = (self.offset as i64 + i64::from(n)) as usize;
            self.g.moved(100 - self.offset as i64, self.offset);
            self.frames += 1;
            self.at()
        }

        fn at(&self) -> f32 {
            self.offset as f32 * CELL + self.g.shift()
        }

        /// Frames as asked for, until none is; returns the positions.
        fn run(&mut self) -> Vec<f32> {
            let mut v = vec![self.frame()];
            while let Some(t) = self.g.wake(self.now, FRAME) {
                self.now = t;
                v.push(self.frame());
                assert!(v.len() < 200, "never comes to rest: {v:?}");
            }
            v
        }
    }

    #[test]
    fn a_wheel_notch_glides_whole_lines() {
        let mut r = Rig::new(10);
        r.g.lines(3, CELL, r.now);
        r.now += FRAME;
        let v = r.run();
        assert!(v.windows(2).all(|w| w[1] >= w[0]), "{v:?}");
        assert!(v.len() > 6, "it takes a few frames: {v:?}");
        assert!(v.len() < 40, "and not many: {v:?}");
        assert_eq!((r.offset, r.g.shift()), (13, 0.0));
        assert!(r.g.at_rest() && r.g.wake(r.now, FRAME).is_none());

        // Two notches add up, the second while the first still moves.
        r.g.lines(-3, CELL, r.now);
        r.now += FRAME;
        r.frame();
        r.g.lines(-3, CELL, r.now);
        r.run();
        assert_eq!((r.offset, r.g.shift()), (7, 0.0));
    }

    #[test]
    fn a_trackpad_moves_by_pixels_and_settles_on_a_line() {
        let mut r = Rig::new(10);
        r.g.pixels(7.0, r.now);
        assert_eq!(r.frame(), 187.0);
        r.g.pixels(20.0, r.now);
        assert_eq!(r.frame(), 207.0, "at once, across a line");
        assert_eq!(r.offset, 11);
        // One frame when it is time to settle, none before.
        let due = r.g.wake(r.now, FRAME).unwrap();
        assert_eq!(due, r.now + SETTLE);
        let v = r.run();
        assert_eq!(v.last(), Some(&216.0), "{v:?}");
        assert!(r.g.at_rest());
        // The finger was 9 px short of there: the next movement knows.
        r.g.pixels(-1.0, r.now);
        assert_eq!(r.frame(), 206.0);
    }

    /// Movements too slow to cross half a line before each settling still get somewhere.
    #[test]
    fn slow_fingers_add_up() {
        let mut r = Rig::new(10);
        for _ in 0..9 {
            r.g.pixels(4.0, r.now);
            r.run();
        }
        assert_eq!(r.at(), 216.0);
    }

    #[test]
    fn it_stops_at_both_ends() {
        let mut r = Rig::new(1);
        r.g.pixels(-500.0, r.now);
        assert_eq!(r.frame(), 0.0);
        assert!(r.g.at_rest(), "nothing owed below the live screen");
        r.offset = 99;
        r.g.lines(30, CELL, r.now);
        r.now += FRAME;
        r.run();
        assert_eq!((r.offset, r.g.at_rest()), (100, true));
        // Without any history (alternate screen) nothing moves.
        r.offset = 0;
        r.history = 0;
        r.g.pixels(50.0, r.now);
        assert_eq!(r.frame(), 0.0);
        assert!(r.g.at_rest());
    }

    /// A new font size in the middle of a glide: it still ends on a line, and ends.
    #[test]
    fn a_new_line_height_on_the_way() {
        let mut r = Rig::new(10);
        r.g.lines(3, CELL, r.now);
        r.now += FRAME;
        r.frame();
        let mut n = 0;
        while let Some(t) = r.g.wake(r.now, FRAME) {
            r.now = t;
            let v = View {
                top: 100 - r.offset as i64,
                offset: r.offset,
                history: 100,
            };
            r.offset = (r.offset as i64 + i64::from(r.g.step(v, 25.0, r.now))) as usize;
            r.g.moved(100 - r.offset as i64, r.offset);
            n += 1;
            assert!(n < 200, "never comes to rest");
        }
        assert_eq!(r.g.shift(), 0.0);
        assert!((11..=13).contains(&r.offset), "{}", r.offset);
    }

    #[test]
    fn other_scrolling_wins() {
        let mut r = Rig::new(50);
        r.g.lines(10, CELL, r.now);
        r.now += FRAME;
        r.frame();
        assert!(!r.g.at_rest());
        r.offset = 0; // typing jumped to the live screen
        r.now += FRAME;
        assert_eq!(r.frame(), 0.0);
        assert!(r.g.at_rest());
    }

    #[test]
    fn output_at_the_live_screen_does_not_stop_a_scroll() {
        let mut g = Glide::default();
        let now = Instant::now();
        g.pixels(5.0, now);
        let v = |top| View {
            top,
            offset: 0,
            history: 100,
        };
        assert_eq!(g.step(v(100), CELL, now), 0);
        g.moved(100, 0);
        g.pixels(5.0, now);
        assert_eq!(g.step(v(103), CELL, now), 0);
        assert_eq!(g.shift(), 10.0);
    }
}
