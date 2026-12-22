//! Local crash reports, shared by ladybirdd and the GUI. A panic hook writes
//! `$LADYBIRD_HOME/crashes/<program>-<unix>-<pid>-<n>.txt` (0600): program, version, OS/arch,
//! thread, a scrubbed panic message, location and backtrace. Never environment variables, never
//! terminal contents, and nothing is ever sent anywhere. `lb doctor` lists them.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub const DIR: &str = "crashes";
/// Oldest reports beyond this many are deleted (all programs together).
pub const KEEP: usize = 50;
const MAX_MESSAGE: usize = 512;

/// Panic messages may quote data (`str` slicing quotes the string in backticks, which could be
/// terminal text): drop every backtick span, control characters, and cap the length.
///
/// ```
/// use lb_common::crash::scrub;
/// assert_eq!(scrub("inside `secret` here"), "inside `<redacted>` here");
/// assert_eq!(scrub("a\x1b[31mb"), "a [31mb");
/// ```
pub fn scrub(msg: &str) -> String {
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

/// The report text.
pub fn report(
    program: &str,
    thread: &str,
    message: &str,
    location: &str,
    backtrace: &str,
) -> String {
    format!(
        "Ladybird crash report (local only, never sent)\n\
         program: {program}\n\
         version: {}\n\
         time: {}\n\
         pid: {}\n\
         os: {} {}\n\
         thread: {}\n\
         panic: {}\n\
         location: {location}\n\
         \n\
         backtrace:\n{backtrace}\n",
        crate::VERSION,
        crate::time::timestamp(std::time::SystemTime::now()),
        std::process::id(),
        std::env::consts::OS,
        std::env::consts::ARCH,
        scrub(thread),
        scrub(message),
    )
}

/// Write a report; returns its path. Keeps at most [`KEEP`] reports.
pub fn write_report(home: &Path, program: &str, text: &str) -> std::io::Result<PathBuf> {
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt;
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = home.join(DIR);
    crate::fs::make_private_dir(&dir)?;
    let p = dir.join(format!(
        "{program}-{}-{}-{}.txt",
        crate::time::now_s(),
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
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = rd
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

/// Install the panic hook. It writes a report, then calls `after(thread, location, result)`
/// (the server logs the path there), then the previous hook, which still prints Rust's usual
/// message to stderr.
pub fn install<F>(home: &Path, program: &'static str, after: F)
where
    F: Fn(&str, &str, &std::io::Result<PathBuf>) + Send + Sync + 'static,
{
    let home = home.to_path_buf();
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
        let thread = t.name().unwrap_or("<unnamed>");
        let bt = std::backtrace::Backtrace::force_capture().to_string();
        let text = report(program, thread, &message, &location, &bt);
        let written = write_report(&home, program, &text);
        after(thread, &location, &written);
        prev(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrub_redacts_quoted_data() {
        let m = "byte index 3 is not a char boundary; it is inside 'é' (bytes 2..4) of `secret terminal text`";
        let s = scrub(m);
        assert!(!s.contains("secret"));
        assert!(s.contains("`<redacted>`"));
        assert!(scrub(&"x".repeat(5000)).len() < 600);
        assert_eq!(scrub("a\x1b[31mb"), "a [31mb");
    }

    #[test]
    fn report_has_no_environment() {
        let r = report(
            "ladybird",
            "main",
            "boom `pane text`",
            "src/x.rs:1:1",
            "0: frame",
        );
        assert!(r.contains("program: ladybird\n"));
        assert!(r.contains(&format!("version: {}\n", crate::VERSION)));
        assert!(r.contains("time: 20"));
        assert!(r.contains("panic: boom `<redacted>`\n"));
        assert!(r.contains("backtrace:\n0: frame"));
        assert!(!r.contains("pane text"));
        if let Some(h) = std::env::var_os("HOME") {
            assert!(!r.contains(&*h.to_string_lossy()));
        }
    }

    #[test]
    fn writes_private_files_and_prunes() {
        let home = std::env::temp_dir().join(format!("lb-common-crash-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let p = write_report(&home, "ladybird", "r").unwrap();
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
            write_report(&home, "t", &format!("r{i}")).unwrap();
        }
        assert_eq!(std::fs::read_dir(home.join(DIR)).unwrap().count(), KEEP);
        let _ = std::fs::remove_dir_all(&home);
    }
}
