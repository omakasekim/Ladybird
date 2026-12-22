//! The server log: `$LADYBIRD_HOME/logs/ladybirdd.log`, JSON lines, size-capped and rotated
//! (`ladybirdd.log`, `.1` ... `.4`: five files at most). Local only; nothing is ever sent anywhere.
//!
//! Line: `{"ts":"2026-12-23T10:11:12.345Z","level":"info","pid":123,"msg":"..."}`.

use parking_lot::Mutex;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const DIR: &str = "logs";
pub const NAME: &str = "ladybirdd.log";
/// Files kept, the live one included.
pub const KEEP: usize = 5;
/// Bytes per file (`LADYBIRD_LOG_BYTES` overrides).
pub const CAP: u64 = 1 << 20;

struct Rotating {
    dir: PathBuf,
    file: File,
    size: u64,
    cap: u64,
}

static LOG: Mutex<Option<Rotating>> = Mutex::new(None);

fn open(dir: &Path) -> std::io::Result<File> {
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt;
    let mut o = std::fs::OpenOptions::new();
    o.create(true).append(true);
    #[cfg(unix)]
    o.mode(0o600);
    o.open(dir.join(NAME))
}

/// Path of rotated file `i` (0 = live).
pub fn path(dir: &Path, i: usize) -> PathBuf {
    if i == 0 {
        dir.join(NAME)
    } else {
        dir.join(format!("{NAME}.{i}"))
    }
}

/// Start logging to `<home>/logs/`.
pub fn init(home: &Path) -> std::io::Result<()> {
    let dir = home.join(DIR);
    crate::make_private_dir(&dir)?;
    let cap = std::env::var("LADYBIRD_LOG_BYTES")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|&c: &u64| c >= 256)
        .unwrap_or(CAP);
    let file = open(&dir)?;
    let size = file.metadata().map(|m| m.len()).unwrap_or(0);
    *LOG.lock() = Some(Rotating {
        dir,
        file,
        size,
        cap,
    });
    Ok(())
}

fn rotate(r: &mut Rotating) -> std::io::Result<()> {
    for i in (1..KEEP).rev() {
        let from = path(&r.dir, i - 1);
        if from.exists() {
            std::fs::rename(&from, path(&r.dir, i))?;
        }
    }
    r.file = open(&r.dir)?;
    r.size = 0;
    Ok(())
}

/// UTC `YYYY-MM-DDTHH:MM:SS.mmmZ`.
pub fn timestamp(t: SystemTime) -> String {
    let d = t.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = d.as_secs() as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil from days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60,
        d.subsec_millis()
    )
}

/// One structured line.
pub fn line(level: &str, msg: &str) -> String {
    // Fixed key order (ts first) for people reading the file; values escaped by serde_json.
    let esc = |v: &str| serde_json::to_string(v).unwrap_or_else(|_| "\"\"".into());
    format!(
        "{{\"ts\":\"{}\",\"level\":{},\"pid\":{},\"msg\":{}}}\n",
        timestamp(SystemTime::now()),
        esc(level),
        std::process::id(),
        esc(msg)
    )
}

/// Append a line (no-op before [`init`]). Rotates first when the file would pass its cap.
pub fn write(level: &str, msg: &str) {
    let mut g = LOG.lock();
    let Some(r) = g.as_mut() else {
        return;
    };
    let l = line(level, msg);
    if r.size > 0 && r.size + l.len() as u64 > r.cap && rotate(r).is_err() {
        return;
    }
    if r.file.write_all(l.as_bytes()).is_ok() {
        r.size += l.len() as u64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps() {
        assert_eq!(timestamp(UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
        let t = UNIX_EPOCH + std::time::Duration::from_millis(1_798_027_872_345);
        assert_eq!(timestamp(t), "2026-12-23T12:11:12.345Z");
        let leap = UNIX_EPOCH + std::time::Duration::from_secs(951_782_400); // 2000-02-29
        assert_eq!(&timestamp(leap)[..10], "2000-02-29");
    }

    #[test]
    fn lines_are_json() {
        let l = line("warn", "a \"quoted\"\nline");
        assert!(l.ends_with('\n'));
        let v: serde_json::Value = serde_json::from_str(l.trim_end()).unwrap();
        assert_eq!(v["level"], "warn");
        assert_eq!(v["msg"], "a \"quoted\"\nline");
    }

    #[test]
    fn rotates_and_caps() {
        let home = std::env::temp_dir().join(format!("lb-logrot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let dir = home.join(DIR);
        std::fs::create_dir_all(&dir).unwrap();
        let mut r = Rotating {
            file: open(&dir).unwrap(),
            dir: dir.clone(),
            size: 0,
            cap: 1000,
        };
        for i in 0..400 {
            let l = line("info", &format!("message {i}"));
            if r.size > 0 && r.size + l.len() as u64 > r.cap {
                rotate(&mut r).unwrap();
            }
            r.file.write_all(l.as_bytes()).unwrap();
            r.size += l.len() as u64;
        }
        let files: Vec<_> = std::fs::read_dir(&dir).unwrap().collect();
        assert_eq!(files.len(), KEEP);
        for i in 0..KEEP {
            let len = std::fs::metadata(path(&dir, i)).unwrap().len();
            assert!(len <= 1000, "file {i} is {len} bytes");
        }
        let live = std::fs::read_to_string(path(&dir, 0)).unwrap();
        assert!(live.contains("message 399"));
        let _ = std::fs::remove_dir_all(&home);
    }
}
