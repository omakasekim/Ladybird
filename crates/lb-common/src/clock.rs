//! How much time has passed, on a clock nobody can set.
//!
//! The computer's clock can be set, by hand or by a time server, and then "now minus the start"
//! is wrong. The time since the computer started goes on in sleep and nothing sets it. It only
//! compares within one start of the computer, so what is saved says which one it means.

use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

/// Both clocks, read together.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Reading {
    /// The computer's clock, milliseconds since 1970.
    pub wall_ms: u64,
    /// Milliseconds since the computer started, time asleep included.
    pub up_ms: u64,
    /// Which start of the computer `up_ms` counts from.
    pub boot: String,
}

/// A moment, as it is saved.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamp {
    pub up_ms: u64,
    pub boot: String,
}

impl From<Reading> for Stamp {
    fn from(r: Reading) -> Stamp {
        Stamp {
            up_ms: r.up_ms,
            boot: r.boot,
        }
    }
}

impl Stamp {
    /// Seconds from this moment to `now`; `None` when the computer was restarted in between.
    pub fn seconds(&self, now: &Reading) -> Option<f64> {
        (self.boot == now.boot).then(|| now.up_ms.saturating_sub(self.up_ms) as f64 / 1000.0)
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
    // No such clock here: count from the start of this program, as if it were a start of the
    // computer.
    static START: OnceLock<(std::time::Instant, String)> = OnceLock::new();
    let (start, id) = START.get_or_init(|| {
        let id = format!("server-{wall_ms}");
        (std::time::Instant::now(), id)
    });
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

    #[test]
    fn a_stamp_counts_whatever_the_clock_says() {
        let mut t = now();
        let s = Stamp::from(t.clone());
        t.up_ms += 61_500;
        t.wall_ms = 0;
        assert_eq!(s.seconds(&t), Some(61.5));
        t.boot.push('x');
        assert_eq!(s.seconds(&t), None);
    }

    #[test]
    fn the_time_since_the_start_goes_on() {
        let a = now();
        std::thread::sleep(std::time::Duration::from_millis(30));
        let b = now();
        assert_eq!(a.boot, b.boot);
        assert!((25..5000).contains(&(b.up_ms - a.up_ms)));
    }
}
