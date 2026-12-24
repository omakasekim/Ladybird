//! Speed limits that hold on a busy machine: the CPU instructions a fixed piece of work takes, not
//! its time. Other programs, the scheduler and the clock speed change the time by tens of percent
//! and the instructions by less than one. See `src/main.rs` for the cases and docs/speed.md.
//!
//! Only macOS counts instructions per process without special rights, so only it is checked.

pub mod data;

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Value, json};

/// Instructions this process has executed so far, all threads. `None` where nobody counts them.
#[cfg(target_os = "macos")]
pub fn instructions() -> Option<u64> {
    let mut info = std::mem::MaybeUninit::<libc::rusage_info_v4>::zeroed();
    // SAFETY: with RUSAGE_INFO_V4 the call writes one `rusage_info_v4`, which is what `info` holds.
    let r = unsafe {
        libc::proc_pid_rusage(
            std::process::id() as libc::c_int,
            libc::RUSAGE_INFO_V4,
            info.as_mut_ptr().cast(),
        )
    };
    // SAFETY: plain integers, zeroed above and filled in by the call.
    let n = unsafe { info.assume_init() }.ri_instructions;
    (r == 0 && n > 0).then_some(n)
}

#[cfg(not(target_os = "macos"))]
pub fn instructions() -> Option<u64> {
    None
}

/// The fewest instructions of `runs` runs of `work`, each on a fresh `setup()`.
pub fn fewest<S, R>(
    runs: usize,
    mut setup: impl FnMut() -> S,
    mut work: impl FnMut(&mut S) -> R,
) -> Option<f64> {
    let mut best = u64::MAX;
    for _ in 0..runs {
        let mut state = setup();
        let before = instructions()?;
        let r = work(&mut state);
        let after = instructions()?;
        std::hint::black_box(r);
        best = best.min(after - before);
    }
    Some(best as f64)
}

/// One measured case.
pub struct Figure {
    pub name: String,
    pub value: f64,
    /// What `value` counts, for people: "instructions/byte".
    pub unit: &'static str,
    /// How far above the stored figure is still fine: 0.05 for 5%.
    pub slack: f64,
}

/// How a figure compares with the stored one.
#[derive(Debug, PartialEq)]
pub enum Verdict {
    Ok,
    /// Above the limit.
    Over,
    /// So far below the stored figure that a later loss would go unnoticed.
    Stale,
    /// No stored figure.
    New,
}

pub fn judge(value: f64, stored: Option<f64>, slack: f64) -> Verdict {
    match stored {
        None => Verdict::New,
        Some(s) if value > s * (1.0 + slack) => Verdict::Over,
        Some(s) if value < s * (1.0 - 2.0 * slack) => Verdict::Stale,
        Some(_) => Verdict::Ok,
    }
}

fn path() -> PathBuf {
    match std::env::var_os("LB_LIMITS_FILE") {
        Some(p) => p.into(),
        None => PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("limits.json"),
    }
}

fn platform() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

/// Print `figures` next to the stored ones and return whether all are within their limits. With
/// `LB_LIMITS=update` store them instead. `group` names the program that measured them.
pub fn check(group: &str, figures: &[Figure]) -> Result<bool, String> {
    let file = path();
    let mut all: Value = match std::fs::read_to_string(&file) {
        Ok(s) => serde_json::from_str(&s).map_err(|e| format!("{}: {e}", file.display()))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({}),
        Err(e) => return Err(format!("{}: {e}", file.display())),
    };
    let platform = platform();
    let stored: BTreeMap<String, f64> = all[&platform][group]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| Some((k.clone(), v.as_f64()?)))
        .collect();
    let update = std::env::var("LB_LIMITS").is_ok_and(|v| v == "update");
    let mut good = true;
    println!(
        "{:<22} {:>12} {:>12} {:>8}  {group}, {platform}",
        "case", "now", "stored", "change"
    );
    for f in figures {
        let old = stored.get(&f.name).copied();
        let verdict = judge(f.value, old, f.slack);
        good &= matches!(verdict, Verdict::Ok | Verdict::Stale);
        let note = match verdict {
            Verdict::Ok => String::new(),
            Verdict::Over => format!("  SLOWER than the limit (+{:.0}%)", f.slack * 100.0),
            Verdict::Stale => "  better: store it with LB_LIMITS=update".into(),
            Verdict::New => "  not stored".into(),
        };
        let (was, change) = old.map_or(("-".into(), "-".into()), |s| {
            (
                format!("{s:.2}"),
                format!("{:+.1}%", (f.value / s - 1.0) * 100.0),
            )
        });
        println!(
            "{:<22} {:>12.2} {was:>12} {change:>8}  {}{note}",
            f.name, f.value, f.unit
        );
    }
    for name in stored.keys() {
        if !figures.iter().any(|f| f.name == *name) {
            println!("{name:<22} stored, but not measured any more");
            good = false;
        }
    }
    if update {
        let new: serde_json::Map<String, Value> = figures
            .iter()
            .map(|f| (f.name.clone(), json!((f.value * 100.0).round() / 100.0)))
            .collect();
        all[&platform][group] = Value::Object(new);
        let text = serde_json::to_string_pretty(&all).map_err(|e| e.to_string())? + "\n";
        std::fs::write(&file, text).map_err(|e| format!("{}: {e}", file.display()))?;
        println!("stored in {}", file.display());
        return Ok(true);
    }
    Ok(good)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verdicts() {
        assert_eq!(judge(104.0, Some(100.0), 0.05), Verdict::Ok);
        assert_eq!(judge(106.0, Some(100.0), 0.05), Verdict::Over);
        assert_eq!(judge(80.0, Some(100.0), 0.05), Verdict::Stale);
        assert_eq!(judge(80.0, None, 0.05), Verdict::New);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn instructions_follow_the_work() {
        let work = |n: &mut u64| (0..*n).fold(0u64, |a, i| std::hint::black_box(a ^ i));
        let Some(one) = fewest(5, || 1_000_000, work) else {
            // The program says so too, and the gate fails when that happens to it.
            println!("not checked: nothing counts instructions here (a virtual Mac)");
            return;
        };
        let four = fewest(5, || 4_000_000, work).expect("counted");
        assert!((3.5..4.5).contains(&(four / one)), "{one} {four}");
    }
}
