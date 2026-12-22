//! Startup phase timings behind `LB_TIMING=1` (`LADYBIRD_STARTUP` and `LADYBIRD_TRACE` also
//! turn them on). Each line on stderr is `timing: <phase> <ms>`:
//! - `process-start->main`: from the kernel's process start time to `main` (dyld, static
//!   initializers). macOS: microseconds; Linux: `/proc` clock ticks (10 ms resolution).
//! - phase durations (`fonts`, `gpu-instance`, `gpu-adapter`, `gpu-device`, `gpu-pipeline`,
//!   `gpu-join-wait`) in ms;
//! - milestones ending in `@` (`window-created@`, `surface-configured@`,
//!   `first-frame-submitted@`, `menu-built@`) in ms since process start (or since `main`
//!   when the start time is unknown).
//!
//! Cheap when off: one relaxed atomic load per call.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

static ON: AtomicBool = AtomicBool::new(false);
/// `main` entry, and the process age at that point.
static MAIN: OnceLock<(Instant, Option<Duration>)> = OnceLock::new();

/// Call first thing in `main`.
pub fn init() {
    let now = Instant::now();
    let on = ["LB_TIMING", "LADYBIRD_STARTUP", "LADYBIRD_TRACE"]
        .iter()
        .any(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty() && v != "0"));
    let age = if on { process_age() } else { None };
    let _ = MAIN.set((now, age));
    ON.store(on, Ordering::Relaxed);
    if on {
        match age {
            Some(a) => line("process-start->main", a.as_secs_f64() * 1e3),
            None => eprintln!("timing: process-start->main n/a"),
        }
    }
}

pub fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

fn line(phase: &str, ms: f64) {
    eprintln!("timing: {phase} {ms:.2}");
}

/// A phase that took `d`.
pub fn phase(name: &str, d: Duration) {
    if on() {
        line(name, d.as_secs_f64() * 1e3);
    }
}

/// A milestone, in ms since process start (since `main` if unknown). `name` should end in `@`.
pub fn mark(name: &str) {
    if !on() {
        return;
    }
    if let Some((t0, age)) = MAIN.get() {
        let ms = (t0.elapsed() + age.unwrap_or_default()).as_secs_f64() * 1e3;
        line(name, ms);
    }
}

/// How long ago this process started, from the kernel's record.
#[cfg(target_os = "macos")]
fn process_age() -> Option<Duration> {
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: `info` is a writable buffer of exactly `size` bytes for PROC_PIDTBSDINFO, which
    // fills a `proc_bsdinfo`; the call returns the number of bytes written (or <= 0 on error).
    let n = unsafe {
        libc::proc_pidinfo(
            std::process::id() as libc::c_int,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if n != size {
        return None;
    }
    // SAFETY: fully written by the successful call above (and zero-initialized before).
    let info = unsafe { info.assume_init() };
    let start = std::time::UNIX_EPOCH
        + Duration::from_secs(info.pbi_start_tvsec)
        + Duration::from_micros(info.pbi_start_tvusec);
    std::time::SystemTime::now().duration_since(start).ok()
}

/// How long ago this process started: `/proc/self/stat` start ticks vs `/proc/uptime`.
#[cfg(all(unix, not(target_os = "macos")))]
fn process_age() -> Option<Duration> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    let uptime = std::fs::read_to_string("/proc/uptime").ok()?;
    process_age_from(&stat, &uptime, 100)
}

#[cfg(not(unix))]
fn process_age() -> Option<Duration> {
    None
}

/// Parse `/proc/self/stat` (field 22, start time in clock ticks since boot) and `/proc/uptime`.
#[cfg(any(test, all(unix, not(target_os = "macos"))))]
fn process_age_from(stat: &str, uptime: &str, ticks_per_s: u64) -> Option<Duration> {
    // The command name (field 2) is in parentheses and may contain spaces.
    let rest = &stat[stat.rfind(')')? + 1..];
    // After ')': field 3 is the first; start time is field 22.
    let start_ticks: u64 = rest.split_whitespace().nth(22 - 3)?.parse().ok()?;
    let up: f64 = uptime.split_whitespace().next()?.parse().ok()?;
    let start = start_ticks as f64 / ticks_per_s as f64;
    (up >= start).then(|| Duration::from_secs_f64(up - start))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proc_stat_parse() {
        // pid (comm with ") spaces") state ppid ... field 22 = 5000 ticks = 50 s.
        let mut fields = vec!["1"; 30];
        fields[22 - 3] = "5000";
        let stat = format!("42 (a) b) {}", fields.join(" "));
        let age = process_age_from(&stat, "51.25 100.0\n", 100).map(|d| d.as_millis());
        assert_eq!(age, Some(1250));
        assert_eq!(process_age_from(&stat, "10.0 1.0", 100), None);
        assert_eq!(process_age_from("garbage", "1.0", 100), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn process_age_is_plausible() {
        let a = process_age().expect("proc_pidinfo");
        assert!(a < Duration::from_secs(3600), "{a:?}");
    }
}
