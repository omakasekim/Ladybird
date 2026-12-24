//! [`Instant`]s that are written down, for a program that takes over from another one while it runs
//! (`ladybirdd`, docs/ARCHITECTURE.md "Replacing the server while programs run").
//!
//! An `Instant` has no number of its own. It is written as nanoseconds on the clock that it is read
//! from, which every program on this computer reads alike until the computer is started again.
//!
//! ```
//! use std::time::Instant;
//! #[derive(serde::Serialize, serde::Deserialize)]
//! struct Seen {
//!     #[serde(with = "lb_common::mono")]
//!     first: Instant,
//!     #[serde(default, with = "lb_common::mono::opt")]
//!     last: Option<Instant>,
//! }
//! let a = Seen { first: Instant::now(), last: None };
//! let b: Seen = serde_json::from_str(&serde_json::to_string(&a).unwrap()).unwrap();
//! assert!(a.first.max(b.first) - a.first.min(b.first) < std::time::Duration::from_millis(1));
//! assert!(b.last.is_none());
//! ```

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// The clock of `Instant`, in nanoseconds.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn clock() -> u64 {
    #[cfg(target_os = "macos")]
    const CLOCK: libc::clockid_t = libc::CLOCK_UPTIME_RAW;
    #[cfg(target_os = "linux")]
    const CLOCK: libc::clockid_t = libc::CLOCK_MONOTONIC;
    let mut t = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `t` is a valid timespec to write to. Both clocks always exist.
    unsafe { libc::clock_gettime(CLOCK, &mut t) };
    let s = u64::try_from(t.tv_sec).unwrap_or(0);
    let ns = u64::try_from(t.tv_nsec).unwrap_or(0);
    s.saturating_mul(1_000_000_000).saturating_add(ns)
}

/// Elsewhere only this program can read what it wrote.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn clock() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    let start = START.get_or_init(Instant::now);
    nanos(start.elapsed()).saturating_add(1 << 60)
}

fn nanos(d: Duration) -> u64 {
    u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)
}

/// One moment on both, so that the same `Instant` always gets the same number.
fn origin() -> (Instant, u64) {
    static ORIGIN: OnceLock<(Instant, u64)> = OnceLock::new();
    *ORIGIN.get_or_init(|| (Instant::now(), clock()))
}

/// The number of `t`.
pub fn number(t: Instant) -> u64 {
    let (at, n) = origin();
    match t.checked_duration_since(at) {
        Some(after) => n.saturating_add(nanos(after)),
        None => n.saturating_sub(nanos(at.saturating_duration_since(t))),
    }
}

/// The moment with this number. One that this system cannot express (before the computer was started)
/// is the earliest that it can.
pub fn moment(n: u64) -> Instant {
    let (at, o) = origin();
    if n >= o {
        return at.checked_add(Duration::from_nanos(n - o)).unwrap_or(at);
    }
    let mut back = Duration::from_nanos(o - n);
    loop {
        match at.checked_sub(back) {
            Some(t) => return t,
            None => back /= 2,
        }
    }
}

pub fn serialize<S: Serializer>(t: &Instant, s: S) -> Result<S::Ok, S::Error> {
    number(*t).serialize(s)
}

pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Instant, D::Error> {
    u64::deserialize(d).map(moment)
}

/// The same for an `Option<Instant>`.
pub mod opt {
    use super::{Deserialize, Deserializer, Instant, Serialize, Serializer};

    pub fn serialize<S: Serializer>(t: &Option<Instant>, s: S) -> Result<S::Ok, S::Error> {
        t.map(super::number).serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Instant>, D::Error> {
        Ok(Option::<u64>::deserialize(d)?.map(super::moment))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn past_and_future_come_back() {
        let now = Instant::now();
        for t in [
            now,
            now + Duration::from_secs(3600),
            now.checked_sub(Duration::from_millis(1500)).unwrap_or(now),
        ] {
            assert_eq!(moment(number(t)), t);
        }
        assert!(number(now + Duration::from_nanos(1)) > number(now));
    }

    #[test]
    fn what_is_too_long_ago_is_the_earliest_there_is() {
        let now = Instant::now();
        assert!(moment(0) <= now);
        assert!(moment(u64::MAX) >= moment(0));
    }

    /// What this is for: another program reads the same moment.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn the_number_is_that_of_the_system_clock() {
        let a = clock();
        let n = number(Instant::now());
        let b = clock();
        // Reading `Instant` and the clock is not one step.
        let slack = 50_000_000;
        assert!(
            a.saturating_sub(slack) <= n && n <= b + slack,
            "{a} {n} {b}"
        );
    }
}
