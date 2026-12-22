//! Pure, allocation-free idle/blink scheduler for the GUI event loop.
//!
//! Keeps wakeup policy separate from winit so it can be exercised directly with a simulated clock.

use std::time::{Duration, Instant};

pub const BLINK_PERIOD: Duration = Duration::from_millis(530);
pub const IDLE_CUTOFF: Duration = Duration::from_secs(30);
pub const PASTE_DELAY: Duration = Duration::from_millis(1);

/// Plain snapshot of the conditions that influence event-loop deadlines and blink wakes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Inputs {
    pub focused_window: bool,
    pub blink_enabled: bool,
    pub cursor_blinks: bool,
    pub redraw_at: Option<Instant>,
    pub resize_at: Option<Instant>,
    pub paste_pending: bool,
    pub pump_pending: bool,
    pub search_running: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlinkAction {
    Nothing,
    ToggleBlink,
    ForceCursorVisible,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wake {
    pub clear_redraw_at: bool,
    pub blink: BlinkAction,
}

impl Wake {
    pub fn should_redraw(self) -> bool {
        self.clear_redraw_at || self.blink != BlinkAction::Nothing
    }
}

/// Cursor blink state and timing parameters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sched {
    pub blink_on: bool,
    pub blink_at: Instant,
    pub last_input: Instant,
    pub blink_period: Duration,
    pub idle_cutoff: Duration,
}

impl Sched {
    #[cfg(test)]
    pub fn new(now: Instant) -> Self {
        Self::with_state(true, now, now)
    }

    pub fn with_state(blink_on: bool, blink_at: Instant, last_input: Instant) -> Self {
        Self {
            blink_on,
            blink_at,
            last_input,
            blink_period: BLINK_PERIOD,
            idle_cutoff: IDLE_CUTOFF,
        }
    }

    /// Return the earliest deadline that requires waking the event loop, or `None` to sleep
    /// indefinitely (`ControlFlow::Wait`).
    pub fn next_deadline(&self, now: Instant, inputs: &Inputs) -> Option<Instant> {
        let mut d: Option<Instant> = inputs.redraw_at;
        let mut min = |t: Instant| d = Some(d.map_or(t, |x| x.min(t)));

        if let Some(t) = inputs.resize_at {
            min(t);
        }

        if let Some(t) = self.blink_deadline(now, inputs) {
            min(t);
        }

        if inputs.paste_pending
            && let Some(t) = now.checked_add(PASTE_DELAY)
        {
            min(t);
        }

        if inputs.pump_pending || inputs.search_running {
            min(now);
        }

        d
    }

    fn blink_deadline(&self, now: Instant, inputs: &Inputs) -> Option<Instant> {
        let next = self.blink_at.checked_add(self.blink_period)?;
        if !self.blink_on {
            // Leave no window stuck with the cursor blinked off: wake once to restore it visible
            // even if focus was lost, blink was disabled, cursor stopped blinking, or idle cutoff
            // has elapsed.
            return Some(next);
        }
        if inputs.focused_window
            && inputs.blink_enabled
            && inputs.cursor_blinks
            && now.saturating_duration_since(self.last_input) < self.idle_cutoff
        {
            // Skip a dead final wake that would only fire after the idle cutoff when the cursor is
            // already visible.
            if let Some(cutoff) = self.last_input.checked_add(self.idle_cutoff)
                && next >= cutoff
            {
                return None;
            }
            return Some(next);
        }
        None
    }

    /// Apply timer transitions due at `now` and report what the caller should do.
    pub fn on_wake(&mut self, now: Instant, inputs: &Inputs) -> Wake {
        let clear_redraw_at = inputs.redraw_at.is_some_and(|t| t <= now);
        let blink = self.step_blink(now, inputs);
        Wake {
            clear_redraw_at,
            blink,
        }
    }

    fn step_blink(&mut self, now: Instant, inputs: &Inputs) -> BlinkAction {
        if now.saturating_duration_since(self.blink_at) < self.blink_period {
            return BlinkAction::Nothing;
        }
        let active = inputs.focused_window
            && inputs.blink_enabled
            && inputs.cursor_blinks
            && now.saturating_duration_since(self.last_input) < self.idle_cutoff;
        if active {
            self.blink_on = !self.blink_on;
            self.blink_at = now;
            BlinkAction::ToggleBlink
        } else if !self.blink_on {
            // Blinking stopped (idle, unfocused, disabled, or cursor hidden): leave cursor visible.
            self.blink_on = true;
            self.blink_at = now;
            BlinkAction::ForceCursorVisible
        } else {
            BlinkAction::Nothing
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEN_MIN: Duration = Duration::from_secs(10 * 60);

    #[derive(Debug)]
    struct SimResult {
        wakes: usize,
        toggles: usize,
        restores: usize,
        redraws: usize,
        resizes: usize,
        infinite_sleep: bool,
        last_wake: Option<Instant>,
    }

    fn simulate(
        start: Instant,
        horizon: Duration,
        sched: &mut Sched,
        inputs: &mut Inputs,
    ) -> SimResult {
        let end = start + horizon;
        let mut now = start;
        let mut res = SimResult {
            wakes: 0,
            toggles: 0,
            restores: 0,
            redraws: 0,
            resizes: 0,
            infinite_sleep: false,
            last_wake: None,
        };
        loop {
            let Some(d) = sched.next_deadline(now, inputs) else {
                res.infinite_sleep = true;
                break;
            };
            if d > end {
                break;
            }
            assert!(d >= now, "deadline moved backwards: {d:?} < {now:?}");
            now = d;
            res.wakes += 1;
            res.last_wake = Some(now);
            if inputs.resize_at.is_some_and(|t| t <= now) {
                inputs.resize_at = None;
                res.resizes += 1;
            }
            let w = sched.on_wake(now, inputs);
            if w.clear_redraw_at {
                inputs.redraw_at = None;
            }
            match w.blink {
                BlinkAction::ToggleBlink => res.toggles += 1,
                BlinkAction::ForceCursorVisible => res.restores += 1,
                BlinkAction::Nothing => {}
            }
            if w.should_redraw() {
                res.redraws += 1;
            }
            assert!(res.wakes < 10_000, "unexpected wake storm");
        }
        res
    }

    #[test]
    fn unfocused_idle_ten_minutes_zero_wakes() {
        let t0 = Instant::now();
        let mut sched = Sched::new(t0);
        let mut inputs = Inputs {
            focused_window: false,
            blink_enabled: true,
            cursor_blinks: true,
            ..Default::default()
        };
        let r = simulate(t0, TEN_MIN, &mut sched, &mut inputs);
        println!(
            "(a) unfocused 10m idle: wakes={} infinite_sleep={}",
            r.wakes, r.infinite_sleep
        );
        assert_eq!(r.wakes, 0);
        assert!(r.infinite_sleep);
        assert!(sched.blink_on);
    }

    #[test]
    fn focused_blink_idle_ten_minutes_stops_after_30s() {
        let t0 = Instant::now();
        let mut sched = Sched::new(t0);
        let mut inputs = Inputs {
            focused_window: true,
            blink_enabled: true,
            cursor_blinks: true,
            ..Default::default()
        };
        let r = simulate(t0, TEN_MIN, &mut sched, &mut inputs);
        let expected_blinks = (IDLE_CUTOFF.as_millis() / BLINK_PERIOD.as_millis()) as usize;
        println!(
            "(b) focused blink 10m idle: wakes={} toggles={} restores={} expected_blinks={} infinite_sleep={}",
            r.wakes, r.toggles, r.restores, expected_blinks, r.infinite_sleep
        );
        // 30_000 / 530 = 56 (even), so the final blink lands with cursor visible and no extra
        // dead wake is scheduled after the idle cutoff.
        assert_eq!(expected_blinks, 56);
        assert_eq!(r.wakes, expected_blinks);
        assert_eq!(r.toggles, expected_blinks);
        assert_eq!(r.restores, 0);
        assert_eq!(r.redraws, expected_blinks);
        assert!(r.infinite_sleep);
        assert!(sched.blink_on);
        let last = r.last_wake.expect("expected blink wakes");
        assert!(last.duration_since(t0) < IDLE_CUTOFF);

        // Also check the odd-count path where the idle cutoff lands while the cursor is off:
        // exactly one extra wake restores the cursor visible, then infinite sleep.
        let mut sched_odd = Sched::with_state(true, t0, t0 + Duration::from_millis(530));
        let r_odd = simulate(t0, TEN_MIN, &mut sched_odd, &mut inputs);
        println!(
            "(b-odd) focused blink ending off: wakes={} toggles={} restores={} infinite_sleep={}",
            r_odd.wakes, r_odd.toggles, r_odd.restores, r_odd.infinite_sleep
        );
        assert_eq!(r_odd.toggles, 57);
        assert_eq!(r_odd.restores, 1);
        assert_eq!(r_odd.wakes, 58);
        assert!(r_odd.infinite_sleep);
        assert!(sched_odd.blink_on);
    }

    #[test]
    fn focused_blink_disabled_zero_wakes() {
        let t0 = Instant::now();
        let mut sched = Sched::new(t0);
        let mut inputs = Inputs {
            focused_window: true,
            blink_enabled: false,
            cursor_blinks: true,
            ..Default::default()
        };
        let r = simulate(t0, TEN_MIN, &mut sched, &mut inputs);
        println!(
            "(c) focused blink disabled: wakes={} infinite_sleep={}",
            r.wakes, r.infinite_sleep
        );
        assert_eq!(r.wakes, 0);
        assert!(r.infinite_sleep);
        assert!(sched.blink_on);
    }

    #[test]
    fn cursor_hidden_zero_wakes() {
        let t0 = Instant::now();
        let mut sched = Sched::new(t0);
        let mut inputs = Inputs {
            focused_window: true,
            blink_enabled: true,
            cursor_blinks: false,
            ..Default::default()
        };
        let r = simulate(t0, TEN_MIN, &mut sched, &mut inputs);
        println!(
            "(d) cursor hidden: wakes={} infinite_sleep={}",
            r.wakes, r.infinite_sleep
        );
        assert_eq!(r.wakes, 0);
        assert!(r.infinite_sleep);
        assert!(sched.blink_on);

        // Unrelated wake after >= 530ms must not flip blink_on or redraw when cursor is hidden.
        let later = t0 + BLINK_PERIOD + Duration::from_millis(10);
        let w = sched.on_wake(later, &inputs);
        assert_eq!(w.blink, BlinkAction::Nothing);
        assert!(!w.should_redraw());
        assert!(sched.blink_on);
    }

    #[test]
    fn focus_lost_mid_blink_restores_once_then_zero() {
        let t0 = Instant::now();
        let mut sched = Sched::new(t0);
        let mut inputs = Inputs {
            focused_window: true,
            blink_enabled: true,
            cursor_blinks: true,
            ..Default::default()
        };

        // Advance one blink so the cursor is currently hidden (blink_on = false).
        let d1 = sched
            .next_deadline(t0, &inputs)
            .expect("first blink deadline");
        let w1 = sched.on_wake(d1, &inputs);
        assert_eq!(w1.blink, BlinkAction::ToggleBlink);
        assert!(!sched.blink_on);

        // Lose focus while the cursor is off.
        inputs.focused_window = false;
        let r = simulate(d1, TEN_MIN, &mut sched, &mut inputs);
        println!(
            "(e) focus lost mid-blink: wakes={} restores={} toggles={} infinite_sleep={}",
            r.wakes, r.restores, r.toggles, r.infinite_sleep
        );
        assert_eq!(r.wakes, 1);
        assert_eq!(r.restores, 1);
        assert_eq!(r.toggles, 0);
        assert_eq!(r.redraws, 1);
        assert!(r.infinite_sleep);
        assert!(sched.blink_on);
    }

    #[test]
    fn pending_resize_deadline_wakes_once() {
        let t0 = Instant::now();
        let mut sched = Sched::new(t0);
        let mut inputs = Inputs {
            focused_window: false,
            blink_enabled: true,
            cursor_blinks: true,
            resize_at: Some(t0 + Duration::from_millis(40)),
            ..Default::default()
        };
        let r = simulate(t0, TEN_MIN, &mut sched, &mut inputs);
        println!(
            "(f) pending resize: wakes={} resizes={} infinite_sleep={}",
            r.wakes, r.resizes, r.infinite_sleep
        );
        assert_eq!(r.wakes, 1);
        assert_eq!(r.resizes, 1);
        assert!(r.infinite_sleep);
        assert!(inputs.resize_at.is_none());
    }
}
