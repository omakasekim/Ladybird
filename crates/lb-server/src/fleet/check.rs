//! The check command of a fleet: `$SHELL -lc CMD` in an attempt's worktree, output in a log file.
//!
//! The log is locked (`flock`) for as long as any process of the check has it open. After a
//! `kill -9` of the server the lock tells whether the check is still running, so it can be stopped
//! before it is started again, and the recorded process group is only ever signalled while the
//! lock proves it is still ours.

use crate::handover::gate::{Gate, Pass};
use crate::pty::signal_group;
use serde::{Deserialize, Serialize};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// A check that writes more than this is stopped: it would fill the disk.
const MAX_LOG: u64 = 64 << 20;
/// How much of the log's end is read for [`Check::tail`], and what is kept of it.
const TAIL_BYTES: u64 = 32 << 10;
const TAIL_LINES: usize = 20;
const TAIL_COLS: usize = 300;
/// SIGTERM, then this long until SIGKILL.
pub const GRACE: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Running,
    Passed,
    Failed,
    TimedOut,
    Stopped,
    /// It could not run, or was stopped for writing too much.
    Error,
}

/// The last check of an attempt.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Check {
    pub state: Outcome,
    #[serde(default)]
    pub exit_code: Option<i32>,
    /// Why, when the exit code does not say it.
    #[serde(default)]
    pub reason: Option<String>,
    pub started_at: u64,
    #[serde(default)]
    pub secs: f64,
    /// The last lines of its output.
    #[serde(default)]
    pub tail: Vec<String>,
    /// Its process group while it runs.
    #[serde(default)]
    pub pgid: Option<u32>,
    /// The worktree it looked at (`worktree::fingerprint`): the same one is not checked twice.
    #[serde(default)]
    pub tree: String,
}

/// Whether a check still has the log open. `probe` gets the lock this takes to find out.
///
/// A shared lock, not an exclusive one: a program that another thread starts at this very moment
/// has a copy of every open file until it is executed, and with it the lock of the probe. The
/// next probe would take that for a running check.
fn held(log: &Path, probe: impl FnOnce(std::fs::File)) -> bool {
    let Ok(f) = std::fs::File::open(log) else {
        return false;
    };
    if matches!(f.try_lock_shared(), Err(std::fs::TryLockError::WouldBlock)) {
        return true;
    }
    probe(f);
    false
}

/// Stop what is left of a check from before the server was killed. The caller starts it again.
pub fn stop_orphan(log: &Path, pgid: Option<u32>) {
    let alive = || held(log, drop);
    let Some(pgid) = pgid else { return };
    for kill in [false, true] {
        if !alive() || !signal_group(pgid, kill) {
            return;
        }
        let t = Instant::now();
        while alive() && t.elapsed() < GRACE {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

pub struct Run<'a> {
    pub command: &'a str,
    pub shell: &'a str,
    pub cwd: &'a Path,
    pub env: &'a [(&'a str, String)],
    pub log: &'a Path,
    pub timeout: Duration,
    /// Set from another thread to stop it.
    pub cancel: &'a AtomicBool,
    /// Another server can take over while it runs, but not between its end and what is made of it.
    pub gate: &'a Arc<Gate>,
}

/// The process of a check: started here, or by the server before this one.
pub trait Process {
    fn ended(&mut self) -> std::io::Result<Option<ExitStatus>>;
    fn kill(&mut self);
}

impl Process for Child {
    fn ended(&mut self) -> std::io::Result<Option<ExitStatus>> {
        self.try_wait()
    }
    fn kill(&mut self) {
        let _ = Child::kill(self);
    }
}

/// A child that this program knows by its number only.
#[cfg(unix)]
pub struct Adopted(pub u32);

#[cfg(unix)]
impl Process for Adopted {
    fn ended(&mut self) -> std::io::Result<Option<ExitStatus>> {
        use std::os::unix::process::ExitStatusExt;
        let pid = libc::pid_t::try_from(self.0).map_err(std::io::Error::other)?;
        let mut status = 0;
        // SAFETY: waitpid writes one int.
        match unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) } {
            0 => Ok(None),
            r if r == pid => Ok(Some(ExitStatus::from_raw(status))),
            _ => Err(std::io::Error::last_os_error()),
        }
    }
    fn kill(&mut self) {
        signal_group(self.0, true);
    }
}

/// How a check ended: outcome, exit code, reason.
pub type Ended = (Outcome, Option<i32>, Option<String>);

/// Run a check to its end. `started` gets its process group before the command begins; when it
/// cannot be recorded the command never runs. `pass` is given back while the command runs, and whoever
/// records how it ended has one again until that is done.
pub fn run(r: &Run<'_>, pass: Pass, started: impl FnOnce(u32) -> bool) -> (Ended, Pass) {
    match begin(r, started) {
        Ok(child) => {
            let pgid = child.id();
            drop(pass);
            watch(r, child, pgid, Instant::now())
        }
        Err(e) => (e, pass),
    }
}

fn begin(r: &Run<'_>, started: impl FnOnce(u32) -> bool) -> Result<Child, Ended> {
    let failed =
        |what: &str, e: std::io::Error| (Outcome::Error, None, Some(format!("{what}: {e}")));
    let log = match open_log(r.log) {
        Ok(f) => f,
        Err(e) => return Err(failed("its log", e)),
    };
    let (out, err) = match (log.try_clone(), log.try_clone()) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(e), _) | (_, Err(e)) => return Err(failed("its log", e)),
    };
    let mut c = shell_command(r.shell, r.command);
    lb_common::worktree::clean_env(&mut c);
    lb_common::child::only_stdio(&mut c);
    c.current_dir(r.cwd)
        .envs(r.env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::piped())
        .stdout(out)
        .stderr(err);
    let mut child = match crate::handover::spawn(&mut c) {
        Ok(c) => c,
        Err(e) => return Err(failed(r.shell, e)),
    };
    // From here only the check's own processes hold the lock.
    drop(c);
    drop(log);
    let pgid = child.id();
    // It waits for this line. Without one (not recorded, or the server is killed right here) its
    // input ends and it exits without running anything.
    if started(pgid)
        && let Some(mut i) = child.stdin.take()
    {
        let _ = i.write_all(b"\n");
    }
    drop(child.stdin.take());
    Ok(child)
}

/// Wait for the end of a check that began at `t`.
pub fn watch(r: &Run<'_>, mut child: impl Process, pgid: u32, t: Instant) -> (Ended, Pass) {
    let mut nap = Duration::from_millis(10);
    let mut why: Option<Ended> = None;
    let mut killed: Option<Instant> = None;
    let (status, pass) = loop {
        let pass = r.gate.enter_blocking("the end of a check");
        match child.ended() {
            Ok(Some(s)) => break (Some(s), pass),
            Ok(None) => drop(pass),
            Err(_) => break (None, pass),
        }
        if why.is_none() {
            why = if r.cancel.load(Ordering::SeqCst) {
                Some((Outcome::Stopped, None, None))
            } else if t.elapsed() > r.timeout {
                let s = super::seconds(r.timeout.as_secs_f64());
                Some((Outcome::TimedOut, None, Some(format!("not done after {s}"))))
            } else if std::fs::metadata(r.log).is_ok_and(|m| m.len() > MAX_LOG) {
                let mb = MAX_LOG >> 20;
                Some((
                    Outcome::Error,
                    None,
                    Some(format!("stopped: it printed more than {mb} MB")),
                ))
            } else {
                None
            };
            if why.is_some() {
                killed = Some(Instant::now());
                if !signal_group(pgid, false) {
                    child.kill();
                }
            }
        } else if killed.is_some_and(|k| k.elapsed() > GRACE) {
            signal_group(pgid, true);
            child.kill();
        }
        std::thread::sleep(nap);
        nap = (nap * 2).min(Duration::from_millis(200));
    };
    // Anything it left running in the background goes with it.
    stop_orphan(r.log, Some(pgid));
    if let Some(w) = why {
        return (w, pass);
    }
    let ended = match status {
        Some(s) if s.success() => (Outcome::Passed, Some(0), None),
        Some(s) => {
            let reason = s.code().is_none().then(|| s.to_string());
            (Outcome::Failed, s.code(), reason)
        }
        None => (
            Outcome::Error,
            None,
            Some("it could not be waited for".into()),
        ),
    };
    (ended, pass)
}

/// The shell first waits for one line on its input (see [`run`]), then runs the command with none.
#[cfg(unix)]
fn shell_command(shell: &str, command: &str) -> Command {
    use std::os::unix::process::CommandExt;
    let mut c = Command::new("/bin/sh");
    c.args([
        "-c",
        r#"read -r _ || exit 125; exec "$0" -lc "$1" </dev/null"#,
        shell,
        command,
    ])
    .process_group(0);
    c
}

#[cfg(not(unix))]
fn shell_command(shell: &str, command: &str) -> Command {
    let mut c = Command::new(shell);
    c.args(["/D", "/C", command]);
    c
}

/// An empty, private, locked log.
fn open_log(p: &Path) -> std::io::Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let f = o.open(p)?;
    // Windows locks are mandatory and would block the check itself; its processes are found by
    // their handle there.
    #[cfg(unix)]
    f.lock()?;
    f.set_len(0)?;
    Ok(f)
}

/// The last lines of a log, as plain text.
pub fn tail(log: &Path) -> Vec<String> {
    let read = || -> std::io::Result<(Vec<u8>, bool)> {
        let mut f = std::fs::File::open(log)?;
        let len = f.metadata()?.len();
        let from = len.saturating_sub(TAIL_BYTES);
        f.seek(SeekFrom::Start(from))?;
        let mut b = Vec::new();
        f.take(TAIL_BYTES).read_to_end(&mut b)?;
        Ok((b, from > 0))
    };
    let Ok((b, cut)) = read() else {
        return Vec::new();
    };
    let text = plain(&String::from_utf8_lossy(&b));
    let mut lines: Vec<String> = text
        .lines()
        .skip(usize::from(cut))
        // A progress line redraws itself with CR: the last state counts.
        .map(|l| l.trim_end_matches('\r').rsplit('\r').next().unwrap_or(""))
        .map(|l| {
            l.trim_end()
                .chars()
                .map(|c| if c == '\t' { ' ' } else { c })
                .take(TAIL_COLS)
                .collect::<String>()
        })
        .map(|l| lb_term::clean_text(&l))
        .collect();
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines.split_off(lines.len().saturating_sub(TAIL_LINES))
}

/// Text without terminal escape sequences.
fn plain(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match it.next() {
            // CSI: parameters, then one final byte.
            Some('[') => while it.next().is_some_and(|c| !('@'..='~').contains(&c)) {},
            // OSC, DCS, APC, PM, SOS: up to BEL or ST. A line break ends a broken one.
            Some(']' | 'P' | '_' | '^' | 'X') => {
                while let Some(&c) = it.peek() {
                    if c == '\n' {
                        break;
                    }
                    it.next();
                    if c == '\x07' {
                        break;
                    }
                    if c == '\x1b' {
                        it.next_if_eq(&'\\');
                        break;
                    }
                }
            }
            // Character set selection has one more byte.
            Some('(' | ')' | '*' | '+' | '#' | '%') => {
                it.next();
            }
            _ => {}
        }
    }
    out
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct Dir(PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn dir(tag: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("lb-check-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }

    fn go(d: &Path, command: &str, timeout: Duration, cancel: &AtomicBool) -> (Ended, u32) {
        let mut pg = 0;
        let gate = Arc::new(Gate::default());
        let (r, _) = run(
            &Run {
                command,
                shell: "/bin/sh",
                cwd: d,
                env: &[("LB_ATTEMPT", "claude-1".into())],
                log: &d.join("log"),
                timeout,
                cancel,
                gate: &gate,
            },
            gate.join("a test"),
            |p| {
                pg = p;
                true
            },
        );
        (r, pg)
    }

    fn locked(p: &Path) -> bool {
        assert!(p.exists());
        held(p, drop)
    }

    /// Whether nothing holds the log. The other tests start programs all the time, and each may
    /// have a copy of the check's own lock until it is executed, see [`held`].
    fn freed(p: &Path) -> bool {
        let t = Instant::now();
        while locked(p) && t.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(5));
        }
        !locked(p)
    }

    const LONG: Duration = Duration::from_secs(20);

    #[test]
    fn outcomes_and_tail() {
        let d = dir("out");
        let no = AtomicBool::new(false);
        let (r, _) = go(
            &d.0,
            "printf '\\033[32mok\\033[0m 1\\n\\033]0;t\\007a\\rb %s\\n' \"$LB_ATTEMPT\"; cat; pwd >&2",
            LONG,
            &no,
        );
        assert_eq!(r, (Outcome::Passed, Some(0), None));
        let t = tail(&d.0.join("log"));
        assert_eq!(t[..2], ["ok 1", "b claude-1"], "{t:?}");
        assert!(t[2].ends_with(d.0.file_name().unwrap().to_str().unwrap()));
        assert_eq!(
            go(&d.0, "exit 7", LONG, &no).0,
            (Outcome::Failed, Some(7), None)
        );
        assert!(
            tail(&d.0.join("log")).is_empty(),
            "each run starts a new log"
        );
        let (r, _) = go(&d.0, "kill -9 $$", LONG, &no);
        assert_eq!((r.0, r.1), (Outcome::Failed, None));
        assert!(r.2.unwrap().contains('9'));
        go(
            &d.0,
            "i=0; while [ $i -lt 5000 ]; do echo line $i; i=$((i+1)); done",
            LONG,
            &no,
        );
        let t = tail(&d.0.join("log"));
        assert_eq!(
            (t.len(), t[TAIL_LINES - 1].as_str()),
            (TAIL_LINES, "line 4999")
        );
    }

    #[test]
    fn it_is_stopped_with_everything_it_started() {
        let d = dir("stop");
        let no = AtomicBool::new(false);
        let t = Instant::now();
        let (r, _) = go(
            &d.0,
            "sleep 300 & sleep 300",
            Duration::from_millis(300),
            &no,
        );
        assert_eq!(r.0, Outcome::TimedOut);
        // One that ignores SIGTERM is killed.
        let (r, _) = go(
            &d.0,
            "trap '' TERM; while :; do sleep 0.1; done",
            Duration::from_millis(200),
            &no,
        );
        assert_eq!(r.0, Outcome::TimedOut);
        // A background process left behind by a check that is done.
        let (r, _) = go(&d.0, "sleep 300 & exit 0", LONG, &no);
        assert_eq!(r.0, Outcome::Passed);
        assert!(freed(&d.0.join("log")), "nothing holds the log any more");
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(200));
                no.store(true, Ordering::SeqCst);
            });
            assert_eq!(go(&d.0, "sleep 300", LONG, &no).0.0, Outcome::Stopped);
        });
        assert!(t.elapsed() < Duration::from_secs(15));
    }

    #[test]
    fn a_check_that_could_not_be_recorded_never_runs() {
        let d = dir("gate");
        let gate = Arc::new(Gate::default());
        let (r, _) = run(
            &Run {
                command: "touch ran",
                shell: "/bin/sh",
                cwd: &d.0,
                env: &[],
                log: &d.0.join("log"),
                timeout: LONG,
                cancel: &AtomicBool::new(false),
                gate: &gate,
            },
            gate.join("a test"),
            |_| false,
        );
        assert_eq!((r.0, r.1), (Outcome::Failed, Some(125)));
        assert!(!d.0.join("ran").exists());
    }

    /// Another server knows only its number, and gets everything that this one would have.
    #[test]
    fn a_check_goes_on_with_somebody_else() {
        let d = dir("goes-on");
        let gate = Arc::new(Gate::default());
        let no = AtomicBool::new(false);
        let log = d.0.join("log");
        let run = |timeout| Run {
            command: "sleep 0.4; echo done; exit 7",
            shell: "/bin/sh",
            cwd: &d.0,
            env: &[],
            log: &log,
            timeout,
            cancel: &no,
            gate: &gate,
        };
        let r = run(LONG);
        let child = begin(&r, |_| true).unwrap();
        let pgid = child.id();
        drop(child);
        let t = Instant::now();
        let (end, pass) = watch(&r, Adopted(pgid), pgid, t);
        assert_eq!(end, (Outcome::Failed, Some(7), None));
        assert_eq!(tail(&log), ["done"]);
        // Nobody can take over between the end and what is made of it.
        assert_eq!(gate.wait_empty(Instant::now()).unwrap_err().len(), 1);
        drop(pass);
        // The time before counts too.
        let r = run(Duration::from_millis(300));
        let child = begin(&r, |_| true).unwrap();
        let pgid = child.id();
        drop(child);
        let t = Instant::now() - Duration::from_millis(250);
        let (end, _) = watch(&r, Adopted(pgid), pgid, t);
        assert_eq!(end.0, Outcome::TimedOut);
    }

    #[test]
    fn an_orphan_is_stopped_only_while_it_holds_the_log() {
        let d = dir("orphan");
        let log = d.0.join("log");
        let f = open_log(&log).unwrap();
        let mut c = shell_command("/bin/sh", "sleep 300");
        c.stdin(Stdio::piped()).stdout(f.try_clone().unwrap());
        let mut child = c.spawn().unwrap();
        child.stdin.take().unwrap().write_all(b"\n").unwrap();
        drop((c, f));
        assert!(locked(&log));
        let pg = child.id();
        let reap = std::thread::spawn(move || child.wait());
        stop_orphan(&log, Some(pg));
        assert!(freed(&log));
        assert!(!reap.join().unwrap().unwrap().success());
        // Free lock: the number may belong to somebody else now and is not signalled.
        let mut other = Command::new("/bin/sleep").arg("300").spawn().unwrap();
        stop_orphan(&log, Some(other.id()));
        assert!(other.try_wait().unwrap().is_none());
        other.kill().unwrap();
        other.wait().unwrap();
    }

    /// See [`held`]: the copy of a probe's lock that a starting program has.
    #[test]
    fn a_probe_is_not_taken_for_a_check() {
        let d = dir("probe");
        let log = d.0.join("log");
        drop(open_log(&log).unwrap());
        assert!(freed(&log));
        let mut copy = None;
        assert!(!held(&log, |f| copy = Some(f)));
        assert!(!held(&log, drop), "only a probe holds it");
        drop(copy);
        let check = open_log(&log).unwrap();
        assert!(held(&log, drop));
        drop(check);
        assert!(freed(&log));
    }

    #[test]
    fn escapes_are_removed() {
        assert_eq!(plain("a\x1b[1;31mb\x1b[0mc\x1b(Bd"), "abcd");
        assert_eq!(plain("\x1b]8;;http://x\x1b\\link\x1b]8;;\x07!"), "link!");
        assert_eq!(plain("\x1b]0;never closed\nnext"), "\nnext");
        assert_eq!(plain("end\x1b"), "end");
        assert_eq!(plain("\x1b["), "");
    }
}
