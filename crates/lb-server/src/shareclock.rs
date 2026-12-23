//! How long a share still has, on a clock nobody can set.
//!
//! The computer's clock can be set back, by hand or by a bad time server, and a share that ends at
//! "15:00" would then go on. So each share also counts down what is left of it on the time since
//! the computer started, which goes on in sleep and which nothing sets. The count is saved with the
//! share ([`Mark`]), so it goes on in the next server too:
//!
//! - **Same start of the computer:** exact, also for the time no server ran.
//! - **After a restart of the computer:** at least the time since it started has passed. Time spent
//!   switched off can only be read from the computer's clock. When that clock is behind the last
//!   time seen, it was set back, and the share is refused until the clock is right again.
//!
//! What no program can notice without asking another computer: the clock was set back while the
//! computer was off, by less than the time it was off.

use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

/// How far the computer's clock may be behind after a restart before it counts as set back:
/// hardware clocks drift until a time server corrects them.
const DRIFT_MS: u64 = 120_000;

/// Both clocks, read together.
#[derive(Clone, Debug)]
pub struct Reading {
    /// The computer's clock, milliseconds since 1970.
    pub wall_ms: u64,
    /// Milliseconds since the computer started, time asleep included.
    pub up_ms: u64,
    /// Which start of the computer `up_ms` counts from.
    pub boot: String,
}

/// What was left of a share at one moment. Stored in `shares.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mark {
    pub left_ms: u64,
    pub wall_ms: u64,
    pub up_ms: u64,
    pub boot: String,
}

impl Mark {
    pub fn new(left_ms: u64, at: &Reading) -> Mark {
        Mark {
            left_ms,
            wall_ms: at.wall_ms,
            up_ms: at.up_ms,
            boot: at.boot.clone(),
        }
    }

    /// The time that has passed since the mark for certain.
    fn passed(&self, now: &Reading) -> u64 {
        if self.boot == now.boot {
            now.up_ms.saturating_sub(self.up_ms)
        } else {
            now.up_ms
        }
    }

    /// What is left now. The computer's clock has no say in it.
    pub fn left(&self, now: &Reading) -> u64 {
        self.left_ms.saturating_sub(self.passed(now))
    }

    /// The computer restarted and its clock is behind the last time seen.
    pub fn set_back(&self, now: &Reading) -> bool {
        self.boot != now.boot
            && now.wall_ms.saturating_add(DRIFT_MS) < self.wall_ms.saturating_add(self.passed(now))
    }

    /// The same mark, moved to `now`. One whose clock was set back stays as it is, so the next
    /// server can tell as well.
    pub fn moved(&self, now: &Reading) -> Mark {
        if self.set_back(now) {
            return self.clone();
        }
        let mut m = Mark::new(self.left(now), now);
        if self.boot != now.boot {
            // Drift must not add up over many restarts.
            m.wall_ms = m.wall_ms.max(self.wall_ms.saturating_add(self.passed(now)));
        }
        m
    }
}

/// Read both clocks.
pub fn now() -> Reading {
    static BOOT: OnceLock<Option<String>> = OnceLock::new();
    let wall_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    if let (Some(up_ms), Some(boot)) = (since_boot_ms(), BOOT.get_or_init(boot_id)) {
        return Reading {
            wall_ms,
            up_ms,
            boot: boot.clone(),
        };
    }
    // No such clock here: count from the start of this server, as if it were a start of the
    // computer. Still never more than what was left.
    static START: OnceLock<(std::time::Instant, String)> = OnceLock::new();
    let (start, id) =
        START.get_or_init(|| (std::time::Instant::now(), format!("server-{wall_ms}")));
    Reading {
        wall_ms,
        up_ms: u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX),
        boot: id.clone(),
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn since_boot_ms() -> Option<u64> {
    // Both count time asleep and ignore changes to the computer's clock. `Instant` stops in sleep.
    #[cfg(target_os = "macos")]
    const CLOCK: libc::clockid_t = libc::CLOCK_MONOTONIC_RAW;
    #[cfg(target_os = "linux")]
    const CLOCK: libc::clockid_t = libc::CLOCK_BOOTTIME;
    let mut t = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `t` is a valid timespec to write to.
    if unsafe { libc::clock_gettime(CLOCK, &mut t) } != 0 {
        return None;
    }
    let s = u64::try_from(t.tv_sec).ok()?;
    let ns = u64::try_from(t.tv_nsec).ok()?;
    Some(s.saturating_mul(1000).saturating_add(ns / 1_000_000))
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn since_boot_ms() -> Option<u64> {
    None
}

#[cfg(target_os = "macos")]
fn boot_id() -> Option<String> {
    let mut buf = [0u8; 64];
    let mut len = buf.len();
    // SAFETY: the name is NUL-terminated, `buf` has `len` bytes, and nothing is set.
    let r = unsafe {
        libc::sysctlbyname(
            c"kern.bootsessionuuid".as_ptr(),
            buf.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if r != 0 {
        return None;
    }
    let s = std::ffi::CStr::from_bytes_until_nul(&buf)
        .ok()?
        .to_str()
        .ok()?;
    (!s.is_empty()).then(|| s.to_string())
}

#[cfg(target_os = "linux")]
fn boot_id() -> Option<String> {
    let s = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    let s = s.trim();
    (!s.is_empty()).then(|| s.to_string())
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn boot_id() -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: u64 = 60_000;
    const HOUR: u64 = 60 * MIN;
    const DAY: u64 = 1_800_000_000_000;

    fn at(boot: &str, wall_ms: u64, up_ms: u64) -> Reading {
        Reading {
            wall_ms,
            up_ms,
            boot: boot.into(),
        }
    }

    #[test]
    fn the_same_start_is_exact_whatever_the_clock_says() {
        let m = Mark::new(HOUR, &at("a", DAY, 5 * HOUR));
        for wall in [0, DAY - 24 * HOUR, DAY, DAY + 24 * HOUR] {
            let now = at("a", wall, 5 * HOUR + 40 * MIN);
            assert_eq!(m.left(&now), 20 * MIN);
            assert!(!m.set_back(&now));
            assert_eq!(m.left(&at("a", wall, 6 * HOUR)), 0);
        }
    }

    #[test]
    fn a_restart_counts_the_time_since_it_and_notices_a_clock_set_back() {
        let m = Mark::new(HOUR, &at("a", DAY, 5 * HOUR));
        // Off for 10 minutes, up for 5.
        let good = at("b", DAY + 15 * MIN, 5 * MIN);
        assert_eq!(m.left(&good), 55 * MIN);
        assert!(!m.set_back(&good));
        // A little behind is drift, more is not, and it ends when the clock is right again.
        assert!(!m.set_back(&at("b", DAY + 4 * MIN, 5 * MIN)));
        let bad = at("b", DAY - HOUR, 5 * MIN);
        assert!(m.set_back(&bad));
        assert!(!m.set_back(&at("b", DAY + 20 * MIN, 10 * MIN)));
        // Saved while the clock is wrong, it still tells the next server.
        assert_eq!(m.moved(&bad), m);
    }

    #[test]
    fn moving_a_mark_changes_nothing_but_the_moment() {
        let m = Mark::new(HOUR, &at("a", DAY, HOUR));
        let half = m.moved(&at("a", DAY - 9 * HOUR, HOUR + 30 * MIN));
        assert_eq!(half.left_ms, 30 * MIN);
        assert_eq!(half.left(&at("a", 0, HOUR + 45 * MIN)), 15 * MIN);
        let next = m.moved(&at("b", DAY + 10 * MIN, 10 * MIN));
        assert_eq!((next.boot.as_str(), next.left_ms), ("b", 50 * MIN));
        // A minute of drift at each of ten restarts does not add up to ten minutes.
        let mut d = m.clone();
        for i in 0..10u64 {
            d = d.moved(&at(&format!("r{i}"), d.wall_ms - MIN, 0));
        }
        assert_eq!(d.wall_ms, DAY);
    }

    #[test]
    fn this_computer_has_the_clock() {
        let (a, b) = (now(), now());
        assert_eq!(a.boot, b.boot);
        assert!(b.up_ms >= a.up_ms);
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        assert!(since_boot_ms().is_some() && boot_id().is_some());
    }
}
