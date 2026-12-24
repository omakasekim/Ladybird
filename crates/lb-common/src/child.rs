//! Programs that go on for long after they were started: the server, a plan's runner, a fleet's
//! check.

use std::process::Command;

/// The program gets its three standard streams and nothing else of ours.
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
    use std::process::Stdio;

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
