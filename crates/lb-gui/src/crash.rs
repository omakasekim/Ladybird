//! Local crash reports for the GUI: the same format and directory as `lb_server::crash`
//! (`$LADYBIRD_HOME/crashes/ladybird-<unix>-<pid>-<n>.txt`, 0600), so `lb doctor` lists them.
//! The report holds program, version, OS/arch, thread, a scrubbed panic message, location and
//! backtrace. Never environment variables, never terminal contents, nothing printed to the
//! terminal beyond Rust's default panic message, and nothing is ever sent anywhere.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const DIR: &str = "crashes";
/// Oldest reports beyond this many are deleted (shared with the server's reports).
const KEEP: usize = 50;
const MAX_MESSAGE: usize = 512;
const PROGRAM: &str = "ladybird";

/// Drop every backtick span (panic messages may quote terminal text), control characters,
/// and cap the length.
fn scrub(msg: &str) -> String {
    let mut out = String::with_capacity(msg.len().min(MAX_MESSAGE));
    let mut in_tick = false;
    for c in msg.chars() {
        if c == '`' {
            if !in_tick {
                out.push_str("`<redacted>`");
            }
            in_tick = !in_tick;
            continue;
        }
        if in_tick {
            continue;
        }
        out.push(if c.is_control() { ' ' } else { c });
        if out.len() >= MAX_MESSAGE {
            out.push_str("...");
            break;
        }
    }
    out
}

/// RFC 3339 UTC time, as in the server's logs.
fn timestamp(t: SystemTime) -> String {
    let d = t.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = d.as_secs() as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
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

fn report(thread: &str, message: &str, location: &str, backtrace: &str) -> String {
    format!(
        "Ladybird crash report (local only, never sent)\n\
         program: {PROGRAM}\n\
         version: {}\n\
         time: {}\n\
         pid: {}\n\
         os: {} {}\n\
         thread: {}\n\
         panic: {}\n\
         location: {location}\n\
         \n\
         backtrace:\n{backtrace}\n",
        env!("CARGO_PKG_VERSION"),
        timestamp(SystemTime::now()),
        std::process::id(),
        std::env::consts::OS,
        std::env::consts::ARCH,
        scrub(thread),
        scrub(message),
    )
}

fn write_report(home: &Path, text: &str) -> std::io::Result<PathBuf> {
    #[cfg(unix)]
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = home.join(DIR);
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    b.mode(0o700);
    b.create(&dir)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let p = dir.join(format!(
        "{PROGRAM}-{now}-{}-{}.txt",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    o.mode(0o600);
    let mut f = o.open(&p)?;
    f.write_all(text.as_bytes())?;
    let _ = f.sync_all();
    prune(&dir);
    Ok(p)
}

fn prune(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(SystemTime, PathBuf)> = rd
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "txt"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    if files.len() <= KEEP {
        return;
    }
    files.sort();
    for (_, p) in &files[..files.len() - KEEP] {
        let _ = std::fs::remove_file(p);
    }
}

/// Install the panic hook (before the default one, which still prints its usual message).
pub fn install(home: PathBuf) {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "(non-string panic payload)".into());
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_default();
        let t = std::thread::current();
        let bt = std::backtrace::Backtrace::force_capture().to_string();
        let text = report(t.name().unwrap_or("<unnamed>"), &message, &location, &bt);
        let _ = write_report(&home, &text);
        prev(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrub_redacts_quoted_data() {
        let s = scrub("byte index 3 is inside `secret terminal text`");
        assert!(!s.contains("secret"));
        assert!(s.contains("`<redacted>`"));
        assert!(scrub(&"x".repeat(5000)).len() < 600);
        assert_eq!(scrub("a\x1b[31mb"), "a [31mb");
    }

    #[test]
    fn report_matches_server_format_without_environment() {
        let r = report("main", "boom `pane text`", "src/x.rs:1:1", "0: frame");
        assert!(r.contains("program: ladybird\n"));
        assert!(r.contains("version: "));
        assert!(r.contains("time: 20"));
        assert!(r.contains("panic: boom `<redacted>`\n"));
        assert!(r.contains("backtrace:\n0: frame"));
        assert!(!r.contains("pane text"));
        if let Some(h) = std::env::var_os("HOME") {
            assert!(!r.contains(&*h.to_string_lossy()));
        }
        assert_eq!(&timestamp(UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
    }

    #[test]
    fn writes_private_file_and_prunes() {
        let home = tempfile::tempdir().unwrap();
        let p = write_report(home.path(), "r").unwrap();
        assert!(
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("ladybird-")
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&p).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        for i in 0..(KEEP + 5) {
            write_report(home.path(), &format!("r{i}")).unwrap();
        }
        assert_eq!(
            std::fs::read_dir(home.path().join(DIR)).unwrap().count(),
            KEEP
        );
    }
}
