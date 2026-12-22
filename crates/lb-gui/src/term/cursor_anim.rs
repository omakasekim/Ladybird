//! Smooth cursor (setting `cursor_smooth`, off by default): the drawn cursor glides from its
//! previous cell to the new one with a cubic ease-out. Positions are in cells, so a font or
//! padding change mid-glide needs no special case. Long jumps snap. No allocation.

use std::time::{Duration, Instant};

/// Glide length.
pub const DURATION: Duration = Duration::from_millis(90);
/// Moves of more rows than this snap (clear screen, `less` paging, scrolling far).
pub const MAX_ROWS: f32 = 8.0;

#[derive(Clone, Copy, Debug, Default)]
pub struct CursorAnim {
    /// Cell the cursor is heading to (col, row).
    target: Option<(f32, f32)>,
    /// Drawn position when the glide started.
    from: (f32, f32),
    /// Start of the running glide; `None` at rest.
    start: Option<Instant>,
}

/// Cubic ease-out on 0..=1.
pub fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let u = 1.0 - t;
    1.0 - u * u * u
}

impl CursorAnim {
    /// Where to draw the cursor (col, row) at `now`, heading to `target`.
    pub fn update(&mut self, target: (usize, usize), now: Instant) -> (f32, f32) {
        let t = (target.0 as f32, target.1 as f32);
        match self.target {
            Some(old) if old == t => {}
            Some(_) => {
                let cur = self.at(now);
                self.target = Some(t);
                if (t.1 - cur.1).abs() > MAX_ROWS {
                    self.start = None;
                } else {
                    self.from = cur;
                    self.start = Some(now);
                }
            }
            None => {
                self.target = Some(t);
                self.start = None;
            }
        }
        let p = self.at(now);
        if p == t {
            self.start = None;
        }
        p
    }

    /// Drawn position at `now` (the target when at rest).
    fn at(&self, now: Instant) -> (f32, f32) {
        let Some(t) = self.target else {
            return (0.0, 0.0);
        };
        let Some(s) = self.start else { return t };
        let k = now.saturating_duration_since(s).as_secs_f32() / DURATION.as_secs_f32();
        if k >= 1.0 {
            return t;
        }
        let e = ease(k);
        (
            self.from.0 + (t.0 - self.from.0) * e,
            self.from.1 + (t.1 - self.from.1) * e,
        )
    }

    /// A glide is running: the window needs another frame.
    pub fn animating(&self) -> bool {
        self.start.is_some()
    }

    /// A glide is due to draw at `now` (false for a glide left behind when the cursor was
    /// hidden mid-way, so a hidden cursor never keeps the window drawing).
    pub fn animating_at(&self, now: Instant) -> bool {
        self.start
            .is_some_and(|s| now.saturating_duration_since(s) < DURATION)
    }

    /// Forget the position: the next update draws in place (setting off, pane re-attached).
    pub fn reset(&mut self) {
        *self = CursorAnim::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn ease_endpoints_and_monotonic() {
        assert_eq!(ease(0.0), 0.0);
        assert_eq!(ease(1.0), 1.0);
        assert_eq!(ease(-1.0), 0.0);
        assert_eq!(ease(2.0), 1.0);
        let mut last = 0.0;
        for i in 1..=100 {
            let v = ease(i as f32 / 100.0);
            assert!(v > last, "monotonic at {i}");
            last = v;
        }
        // Ease-out: more than half the way at the half time.
        assert!(ease(0.5) > 0.8);
    }

    #[test]
    fn first_position_is_drawn_in_place() {
        let mut a = CursorAnim::default();
        let t0 = Instant::now();
        assert_eq!(a.update((3, 4), t0), (3.0, 4.0));
        assert!(!a.animating());
    }

    #[test]
    fn glides_from_old_to_new_and_stops() {
        let mut a = CursorAnim::default();
        let t0 = Instant::now();
        a.update((0, 2), t0);
        // Starts exactly at the old position.
        assert_eq!(a.update((10, 3), t0), (0.0, 2.0));
        assert!(a.animating());
        let mut last = (0.0, 2.0);
        for i in 1..9 {
            let p = a.update((10, 3), t0 + ms(i * 10));
            assert!(p.0 > last.0 && p.0 < 10.0, "monotonic x at {i}: {p:?}");
            assert!(p.1 >= last.1 && p.1 <= 3.0, "monotonic y at {i}: {p:?}");
            assert!(a.animating());
            last = p;
        }
        // Ends exactly on the new cell and reports done.
        assert_eq!(a.update((10, 3), t0 + DURATION), (10.0, 3.0));
        assert!(!a.animating());
        assert_eq!(a.update((10, 3), t0 + ms(500)), (10.0, 3.0));
        assert!(!a.animating());
        // A glide nobody draws any more (cursor hidden) stops asking for frames on its own.
        a.update((12, 3), t0 + ms(500));
        assert!(a.animating_at(t0 + ms(510)));
        assert!(!a.animating_at(t0 + ms(500) + DURATION));
    }

    #[test]
    fn retarget_mid_glide_continues_from_drawn_position() {
        let mut a = CursorAnim::default();
        let t0 = Instant::now();
        a.update((0, 0), t0);
        a.update((10, 0), t0);
        let mid = a.update((10, 0), t0 + ms(30));
        let p = a.update((20, 0), t0 + ms(30));
        assert_eq!(p, mid, "no jump when the target changes");
        assert_eq!(a.update((20, 0), t0 + ms(30) + DURATION), (20.0, 0.0));
    }

    #[test]
    fn big_jumps_snap() {
        let mut a = CursorAnim::default();
        let t0 = Instant::now();
        a.update((0, 0), t0);
        assert_eq!(a.update((0, 30), t0), (0.0, 30.0));
        assert!(!a.animating());
        // Within the limit it glides.
        a.update((0, 22), t0);
        assert!(a.animating());
    }

    #[test]
    fn reset_snaps() {
        let mut a = CursorAnim::default();
        let t0 = Instant::now();
        a.update((0, 0), t0);
        a.update((5, 0), t0);
        a.reset();
        assert!(!a.animating());
        assert_eq!(a.update((7, 1), t0), (7.0, 1.0));
    }
}
