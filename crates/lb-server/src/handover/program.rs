//! The files of the two programs: the one that is to take over, and the one that runs now, which has to be
//! there again if the other one fails.

use crate::server::ApiErr;
use lb_common::version::numbers;
use serde::Deserialize;
use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Longest that a program may take to say its version. The system may have to look through the file first,
/// which it does once for each.
const VERSION_WITHIN: Duration = Duration::from_secs(30);
/// Longest that a rehearsal may take. This server goes on meanwhile.
const REHEARSED_WITHIN: Duration = Duration::from_secs(60);
/// Most that is read of what a program prints.
const MOST_OUTPUT: u64 = 64 << 10;

/// Tells one file from another, and from itself after a change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stamp {
    dev: u64,
    ino: u64,
    size: u64,
    mtime: (i64, i64),
}

impl Stamp {
    fn of(m: &std::fs::Metadata) -> Stamp {
        Stamp {
            dev: m.dev(),
            ino: m.ino(),
            size: m.size(),
            mtime: (m.mtime(), m.mtime_nsec()),
        }
    }
}

pub(super) fn c_path(p: &Path) -> io::Result<CString> {
    CString::new(p.as_os_str().as_bytes()).map_err(io::Error::other)
}

/// The program of this process.
pub struct Running {
    /// Open since the start, because the file may be replaced or deleted while it runs.
    file: Option<File>,
    path: PathBuf,
}

/// Where a copy of the running program is put when its file is not there any more. Whoever goes on deletes it.
const COPY: &str = ".ladybirdd-before";

impl Running {
    /// To be called early, while the file is still the one that was started.
    pub fn now() -> Running {
        let mut path = std::env::current_exe().unwrap_or_default();
        #[cfg(target_os = "linux")]
        let file = File::open("/proc/self/exe");
        #[cfg(not(target_os = "linux"))]
        let file = File::open(&path);
        // Started again from a copy: its first argument says where the program belongs.
        if (path.ends_with(COPY) || !path.exists())
            && let Some(name) = std::env::args_os().next().map(PathBuf::from)
            && name.is_absolute()
        {
            path = name;
        }
        Running {
            file: file.ok(),
            path,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// A file that this program can be executed from again. `None` when there is none, and none can be made.
    pub(super) fn again(&self, home: &Path) -> Option<CString> {
        let file = self.file.as_ref()?;
        let own = Stamp::of(&file.metadata().ok()?);
        if std::fs::metadata(&self.path).is_ok_and(|m| Stamp::of(&m) == own) {
            return c_path(&self.path).ok();
        }
        match copy(file, &home.join(COPY)) {
            Ok(p) => Some(p),
            Err(e) => {
                crate::log(&format!("no copy of the running program: {e}"));
                still_open(file)
            }
        }
    }
}

/// Linux can execute a file that has no name any more.
#[cfg(target_os = "linux")]
fn still_open(file: &File) -> Option<CString> {
    c_path(&PathBuf::from(format!(
        "/proc/self/fd/{}",
        file.as_raw_fd()
    )))
    .ok()
}

#[cfg(not(target_os = "linux"))]
fn still_open(_: &File) -> Option<CString> {
    None
}

/// Another file with the content of `from`, which may have been deleted.
fn copy(from: &File, to: &Path) -> io::Result<CString> {
    let _ = std::fs::remove_file(to);
    let name = c_path(to)?;
    #[cfg(target_os = "macos")]
    {
        // Costs no space, and works on a full disk.
        // SAFETY: `name` is NUL-terminated, and `from` is open.
        let r = unsafe { libc::fclonefileat(from.as_raw_fd(), libc::AT_FDCWD, name.as_ptr(), 0) };
        if r == 0 {
            return Ok(name);
        }
    }
    let mut o = std::fs::OpenOptions::new();
    let mut f = o.write(true).create_new(true).mode(0o700).open(to)?;
    let done = whole(from).and_then(|b| io::Write::write_all(&mut f, &b));
    if let Err(e) = done {
        let _ = std::fs::remove_file(to);
        return Err(e);
    }
    Ok(name)
}

/// The content of an open file, wherever it was read last.
fn whole(f: &File) -> io::Result<Vec<u8>> {
    use std::os::unix::fs::FileExt;
    let len = usize::try_from(f.metadata()?.len()).map_err(io::Error::other)?;
    let mut b = vec![0; len];
    f.read_exact_at(&mut b, 0)?;
    Ok(b)
}

/// The copy is not needed any more.
pub(crate) fn forget_copy(home: &Path) {
    let _ = std::fs::remove_file(home.join(COPY));
}

/// The program that is to take over.
#[derive(Debug)]
pub(super) struct Candidate {
    pub path: PathBuf,
    pub version: String,
    stamp: Stamp,
}

/// What a rehearsal says ([`super::rehearse`]).
#[derive(Debug, Deserialize)]
pub(super) struct Rehearsed {
    pub panes: usize,
}

fn text(b: &[u8]) -> String {
    let s = lb_term::clean_text(&String::from_utf8_lossy(b));
    s.trim().to_string()
}

impl Candidate {
    /// Look at the file, and ask it for its version.
    pub fn find(path: &Path) -> Result<Candidate, ApiErr> {
        let shown = path.display();
        let missing = |e: io::Error| ApiErr::not_found(format!("{shown} cannot be used: {e}"));
        if !path.is_absolute() {
            return Err(ApiErr::bad(format!("{shown} is not a whole path")));
        }
        let path = path.canonicalize().map_err(missing)?;
        let m = std::fs::metadata(&path).map_err(missing)?;
        if !m.is_file() || m.permissions().mode() & 0o111 == 0 {
            return Err(ApiErr::bad(format!("{shown} is not a program")));
        }
        // SAFETY: geteuid has no arguments and cannot fail.
        let me = unsafe { libc::geteuid() };
        if (m.uid() != 0 && m.uid() != me) || m.permissions().mode() & 0o002 != 0 {
            return Err(ApiErr::bad(format!(
                "{shown} belongs to somebody else, or anybody can change it: it is not run"
            )));
        }
        let mut c = Command::new(&path);
        c.arg("--version").stdin(Stdio::null());
        let failed = |e| ApiErr::conflict(format!("{shown} does not run: {e}"));
        let out = run(c, VERSION_WITHIN).map_err(failed)?;
        if out.status.code().is_none() {
            // macOS ends a program that it does not want to run.
            return Err(failed(out.status.to_string()));
        }
        let said = text(&out.stdout);
        let version = said
            .strip_prefix("ladybirdd ")
            .filter(|v| numbers(v).is_some());
        let Some(version) = version.filter(|_| out.status.success()) else {
            return Err(ApiErr::bad(format!("{shown} is not a ladybirdd")));
        };
        if numbers(version) < numbers(lb_proto::VERSION) {
            return Err(ApiErr::conflict(format!(
                "{shown} is version {version}, older than the running server ({}): it does not know all that \
                 this one does. Going back works only with `lb kill-server`, which ends the programs in all \
                 panes, and then any `lb` command of the older version",
                lb_proto::VERSION
            )));
        }
        Ok(Candidate {
            version: version.to_string(),
            stamp: Stamp::of(&m),
            path,
        })
    }

    /// Whether the file is still the one that was looked at.
    pub fn check(&self) -> Result<(), ApiErr> {
        if std::fs::metadata(&self.path).is_ok_and(|m| Stamp::of(&m) == self.stamp) {
            return Ok(());
        }
        Err(ApiErr::conflict(format!(
            "{} has changed in this moment: try again",
            self.path.display()
        )))
    }

    /// Let it take over from `document` in a process of its own, where it touches nothing.
    pub fn rehearse(&self, args: &[CString], document: OwnedFd) -> Result<Rehearsed, ApiErr> {
        let mut c = Command::new(&self.path);
        c.args(
            args.iter()
                .map(|a| std::ffi::OsStr::from_bytes(CStr::to_bytes(a))),
        )
        .arg("--rehearse")
        .stdin(Stdio::from(document));
        let version = &self.version;
        let failed = |e| {
            ApiErr::conflict(format!(
                "ladybirdd {version} was tried and cannot take over: {e}. Nothing has changed"
            ))
        };
        let out = run(c, super::fault::patience(REHEARSED_WITHIN)).map_err(failed)?;
        if out.status.success()
            && let Ok(r) = serde_json::from_slice(&out.stdout)
        {
            return Ok(r);
        }
        let said = text(&out.stderr);
        let last = said.lines().rfind(|l| !l.trim().is_empty());
        Err(failed(match last {
            Some(l) => format!("{} ({l})", out.status),
            None => out.status.to_string(),
        }))
    }
}

struct Output {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// Run a program to its end, but not for longer than `within`.
fn run(mut c: Command, within: Duration) -> Result<Output, String> {
    let until = Instant::now() + within;
    c.stdout(Stdio::piped()).stderr(Stdio::piped());
    lb_common::child::only_stdio(&mut c);
    let mut child = lb_common::child::spawn(&mut c).map_err(|e| e.to_string())?;
    let (tx, rx) = mpsc::channel();
    let collect = |from: Option<Box<dyn Read + Send>>, i: usize| {
        let tx = tx.clone();
        // A program that it has started may keep the pipe open: nobody waits for this thread.
        std::thread::Builder::new().spawn(move || {
            let mut b = Vec::new();
            if let Some(f) = from {
                let _ = f.take(MOST_OUTPUT).read_to_end(&mut b);
            }
            let _ = tx.send((i, b));
        })
    };
    let out = collect(child.stdout.take().map(|o| Box::new(o) as _), 0);
    let err = collect(child.stderr.take().map(|o| Box::new(o) as _), 1);
    if let Err(e) = out.and(err) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!("no thread for it: {e}"));
    }
    let mut nap = Duration::from_millis(1);
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if Instant::now() < until => {
                std::thread::sleep(nap);
                nap = (nap * 2).min(Duration::from_millis(20));
            }
            r => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(match r {
                    Err(e) => e.to_string(),
                    _ => format!("no answer after {} s", within.as_secs()),
                });
            }
        }
    };
    let mut parts = [Vec::new(), Vec::new()];
    for _ in 0..2 {
        if let Ok((i, b)) = rx.recv_timeout(Duration::from_secs(1)) {
            parts[i] = b;
        }
    }
    let [stdout, stderr] = parts;
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lb_common::testdir::TestDir;

    fn script(dir: &Path, name: &str, text: &str) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{text}\n")).unwrap();
        std::fs::set_permissions(&p, PermissionsExt::from_mode(0o700)).unwrap();
        p
    }

    #[test]
    fn only_a_ladybirdd_that_is_not_older() {
        let d = TestDir::new("candidate");
        let why = |p: &Path| Candidate::find(p).unwrap_err().message;
        assert!(why(Path::new("ladybirdd")).contains("not a whole path"));
        assert!(why(&d.join("none")).contains("cannot be used"));
        std::fs::write(d.join("text"), "x").unwrap();
        assert!(why(&d.join("text")).contains("not a program"));
        assert!(why(&script(&d, "other", "echo other 9.9.9")).contains("not a ladybirdd"));
        assert!(why(&script(&d, "dev", "echo ladybirdd dev")).contains("not a ladybirdd"));
        assert!(
            why(&script(&d, "fails", "echo ladybirdd 9.9.9; exit 1")).contains("not a ladybirdd")
        );
        let killed = why(&script(&d, "killed", "kill -9 $$"));
        assert!(killed.contains("does not run: signal: 9"), "{killed}");
        let old = why(&script(&d, "old", "echo ladybirdd 0.0.1"));
        assert!(
            old.contains("0.0.1") && old.contains("lb kill-server"),
            "{old}"
        );
        let open = script(&d, "open", "echo ladybirdd 9.9.9");
        std::fs::set_permissions(&open, PermissionsExt::from_mode(0o707)).unwrap();
        assert!(why(&open).contains("anybody can change it"));
        let new = script(&d, "new", "echo ladybirdd 9.9.9");
        let c = Candidate::find(&new).unwrap();
        assert_eq!(c.version, "9.9.9");
        assert!(c.check().is_ok());
        script(&d, "next", "echo ladybirdd 9.9.10");
        std::fs::rename(d.join("next"), &new).unwrap();
        assert!(c.check().is_err());
        // The one that runs is good enough for itself.
        let same = format!("echo ladybirdd {}", lb_proto::VERSION);
        assert!(Candidate::find(&script(&d, "same", &same)).is_ok());
    }

    #[test]
    fn a_program_is_not_waited_for_forever() {
        let d = TestDir::new("waits");
        let c = Command::new(script(&d, "hangs", "sleep 60"));
        let t = Instant::now();
        let e = run(c, Duration::from_millis(100)).map(|_| ()).unwrap_err();
        assert!(e.contains("no answer"), "{e}");
        // Nor for what it leaves behind.
        let c = Command::new(script(
            &d,
            "leaves",
            "echo a; echo b >&2; sleep 30 & exit 3",
        ));
        let out = run(c, Duration::from_secs(10)).unwrap();
        assert_eq!(out.status.code(), Some(3));
        assert!(t.elapsed() < Duration::from_secs(20));
    }

    /// The file of the running program can be replaced or deleted at any time.
    #[test]
    fn the_program_that_runs_is_kept() {
        let d = TestDir::new("kept");
        let path = script(&d, "ladybirdd", "exit 7");
        let running = Running {
            file: File::open(&path).ok(),
            path: path.clone(),
        };
        let runs = |c: CString| {
            let p = Path::new(std::ffi::OsStr::from_bytes(c.to_bytes())).to_path_buf();
            (Command::new(&p).status().unwrap().code(), p)
        };
        assert_eq!(runs(running.again(&d).unwrap()), (Some(7), path.clone()));
        script(&d, "next", "exit 8");
        std::fs::rename(d.join("next"), &path).unwrap();
        let copy = d.join(COPY);
        assert_eq!(runs(running.again(&d).unwrap()), (Some(7), copy.clone()));
        std::fs::remove_file(&path).unwrap();
        assert_eq!(runs(running.again(&d).unwrap()), (Some(7), copy.clone()));
        forget_copy(&d);
        assert!(!copy.exists());
        let gone = Running {
            file: None,
            path: path.clone(),
        };
        assert!(gone.again(&d).is_none());
    }
}
