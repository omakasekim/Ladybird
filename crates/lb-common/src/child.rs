//! Starting other programs, so that they get what they need of this one and nothing else.

use std::io;
use std::marker::PhantomData;
use std::process::{Child, Command, ExitStatus, Output};

/// While it lives, programs that this thread starts hear the signals that ask a program to end.
///
/// The server lets only one of its threads hear them (`handover::signals` in lb-server), and a program inherits
/// that from the thread that starts it: `kill`, `timeout` and ctrl+c would do nothing to it.
pub struct Hears {
    #[cfg(unix)]
    before: Option<libc::sigset_t>,
    /// It is about the thread that made it.
    _here: PhantomData<*const ()>,
}

#[cfg(unix)]
pub fn hears_signals() -> Hears {
    // SAFETY: both sets are plain C structs, filled in by sigemptyset and pthread_sigmask.
    let before = unsafe {
        let (mut stop, mut before) = (std::mem::zeroed(), std::mem::zeroed());
        libc::sigemptyset(&mut stop);
        for s in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            libc::sigaddset(&mut stop, s);
        }
        let r = libc::pthread_sigmask(libc::SIG_UNBLOCK, &stop, &mut before);
        (r == 0).then_some(before)
    };
    Hears {
        before,
        _here: PhantomData,
    }
}

#[cfg(not(unix))]
pub fn hears_signals() -> Hears {
    Hears { _here: PhantomData }
}

#[cfg(unix)]
impl Drop for Hears {
    fn drop(&mut self) {
        if let Some(before) = &self.before {
            // SAFETY: `before` is what this thread had.
            unsafe { libc::pthread_sigmask(libc::SIG_SETMASK, before, std::ptr::null_mut()) };
        }
    }
}

/// [`Command::spawn`] of a program that [`Hears`].
pub fn spawn(c: &mut Command) -> io::Result<Child> {
    let _hears = hears_signals();
    c.spawn()
}

/// [`Command::output`], likewise.
pub fn output(c: &mut Command) -> io::Result<Output> {
    let _hears = hears_signals();
    c.output()
}

/// [`Command::status`], likewise.
pub fn status(c: &mut Command) -> io::Result<ExitStatus> {
    let _hears = hears_signals();
    c.status()
}

/// The program gets its three standard streams and nothing else of ours. For one that goes on for long: the
/// server, a plan's runner, a fleet's check.
///
/// Files are closed for a new program by a flag, and macOS cannot make a pipe that has the flag
/// from the start. A program that another thread starts in that moment gets the pipe as well, and
/// so do the programs it starts: whoever waits for the end of that pipe then waits until the last
/// of them is gone.
#[cfg(unix)]
pub fn only_stdio(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    // A limit can be "none".
    const MOST: libc::c_int = 65_536;
    // SAFETY: getdtablesize and fcntl on plain numbers are all that runs between fork and exec;
    // neither allocates nor locks. A number that is no open file is refused.
    unsafe {
        cmd.pre_exec(|| {
            for fd in 3..libc::getdtablesize().min(MOST) {
                libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
            }
            Ok(())
        });
    }
}

#[cfg(not(unix))]
pub fn only_stdio(_: &mut Command) {}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::Read;
    use std::os::fd::AsRawFd;
    use std::os::unix::process::ExitStatusExt;
    use std::process::Stdio;

    /// How a program ends that asks itself to.
    fn ends(
        start: fn(&mut Command) -> io::Result<ExitStatus>,
        signal: &str,
    ) -> (Option<i32>, Option<i32>) {
        let mut c = Command::new("/bin/sh");
        let s = start(c.args(["-c", &format!("kill -{signal} $$; exit 3")])).unwrap();
        (s.code(), s.signal())
    }

    #[test]
    fn a_program_hears_what_its_starter_does_not() {
        // In a thread of its own, which ends with what it blocks.
        let t = std::thread::spawn(|| {
            // SAFETY: plain C structs that the calls fill in.
            let blocked = |how: Option<libc::c_int>| unsafe {
                let (mut term, mut now): (libc::sigset_t, _) = std::mem::zeroed();
                libc::sigemptyset(&mut term);
                libc::sigaddset(&mut term, libc::SIGTERM);
                let what = if how.is_some() {
                    &raw const term
                } else {
                    std::ptr::null()
                };
                assert_eq!(libc::pthread_sigmask(how.unwrap_or(0), what, &mut now), 0);
                libc::sigismember(&now, libc::SIGTERM) == 1
            };
            assert_eq!(ends(status, "TERM"), (None, Some(libc::SIGTERM)));
            assert!(!blocked(Some(libc::SIG_BLOCK)));
            assert_eq!(ends(Command::status, "TERM"), (Some(3), None));
            for (name, signal) in [("TERM", 15), ("INT", 2), ("HUP", 1)] {
                assert_eq!(ends(status, name), (None, Some(signal)));
            }
            assert!(blocked(None), "this thread has to stay as it was");
        });
        t.join().unwrap();
    }

    #[test]
    fn a_pipe_of_another_thread_is_not_passed_on() {
        let (mut r, w) = std::io::pipe().unwrap();
        // As in the moment between making the pipe and setting its flag.
        // SAFETY: `w` is open.
        assert_eq!(unsafe { libc::fcntl(w.as_raw_fd(), libc::F_SETFD, 0) }, 0);
        let mut cmd = Command::new("/bin/sleep");
        cmd.arg("20").stdin(Stdio::null());
        only_stdio(&mut cmd);
        let mut child = cmd.spawn().unwrap();
        drop(w);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(r.read_to_end(&mut Vec::new()).unwrap()));
        let end = rx.recv_timeout(std::time::Duration::from_secs(5));
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(end, Ok(0), "the program holds the pipe");
    }
}
