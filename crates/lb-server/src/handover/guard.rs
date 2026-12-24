//! For the moment in which the new program has everything and has not proven itself yet: a copy of the old
//! process that waits. When the new program says that it is up, the copy ends. When that one ends instead, or
//! says nothing for too long, the copy executes the old program, which goes on from the same document.
//!
//! The copy is made with `fork` and without executing anything, so that nothing has to be found, loaded or
//! allowed when it is needed. Only its own thread exists in it, and another one may have held any lock at
//! that moment. So it makes plain system calls and nothing else, on memory that was laid out before.

use std::ffi::CString;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};

/// What the new program says when it is up, and the old one when the change is off.
static UP: u8 = b'u';

/// How long the new program may take, in milliseconds. With a hundred full panes on a busy computer it takes a
/// second or two.
pub(super) const PATIENCE: libc::c_int = 30_000;
/// The guard looks this often.
const STEP_MS: libc::c_int = 100;

/// A C array of strings, NULL at its end.
pub(super) struct Strings {
    _of: Vec<CString>,
    pointers: Vec<*const libc::c_char>,
}

impl Strings {
    pub fn new(of: Vec<CString>) -> Strings {
        let mut pointers: Vec<_> = of.iter().map(|s| s.as_ptr()).collect();
        pointers.push(std::ptr::null());
        Strings { _of: of, pointers }
    }

    pub fn as_ptr(&self) -> *const *const libc::c_char {
        self.pointers.as_ptr()
    }
}

/// A program and how to start it.
pub(super) struct Start {
    pub program: CString,
    pub args: Strings,
    pub env: Strings,
}

/// Dropped, it goes away: the change is off.
pub(super) struct Guard {
    pid: libc::pid_t,
    /// Its other end is in the guard. Closed without a word it means that this process has ended.
    line: OwnedFd,
}

impl Drop for Guard {
    fn drop(&mut self) {
        send_away(&self.line);
        wait_for(self.pid);
    }
}

fn cvt(r: libc::c_int) -> io::Result<libc::c_int> {
    if r < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(r)
}

fn pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0; 2];
    // SAFETY: pipe writes two descriptors, which nobody else has.
    let (r, w) = unsafe {
        cvt(libc::pipe(fds.as_mut_ptr()))?;
        (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1]))
    };
    for f in [&r, &w] {
        super::fds::close_on_exec(f.as_raw_fd(), true)?;
    }
    Ok((r, w))
}

impl Guard {
    /// `starts`: what to execute if it comes to that, the next one when one of them cannot be.
    /// `keep`: the descriptors that it needs then. `patience`: normally [`PATIENCE`].
    pub fn new(starts: &[Start], keep: &[RawFd], patience: libc::c_int) -> io::Result<Guard> {
        let (hears, line) = pipe()?;
        // SAFETY: getpid and getdtablesize have no arguments.
        let (server, most) = unsafe { (libc::getpid(), libc::getdtablesize().min(65_536)) };
        lb_common::child::before_fork();
        // SAFETY: the child calls `watch` and nothing else, which keeps to what is allowed there.
        match cvt(unsafe { libc::fork() })? {
            // SAFETY: as above.
            0 => unsafe { watch(starts, keep, hears.as_raw_fd(), server, most, patience) },
            pid => Ok(Guard { pid, line }),
        }
    }

    pub fn pid(&self) -> libc::pid_t {
        self.pid
    }

    /// What the new program gets to say that it is up.
    pub fn line(&self) -> RawFd {
        self.line.as_raw_fd()
    }
}

/// The guard is not needed any more.
pub(super) fn send_away(line: &OwnedFd) {
    // SAFETY: writes one byte from the stack. If the guard is gone already, that is an error and no signal
    // (Rust programs ignore SIGPIPE).
    unsafe { libc::write(line.as_raw_fd(), (&raw const UP).cast(), 1) };
}

/// Wait for its end, so that nothing is left of it.
pub(super) fn wait_for(guard: libc::pid_t) {
    let mut status = 0;
    loop {
        // SAFETY: waitpid writes one int.
        let r = unsafe { libc::waitpid(guard, &mut status, 0) };
        if r >= 0 || io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
            return;
        }
    }
}

/// The life of the guard. It does not return.
///
/// # Safety
/// Only for the child of a `fork`. It allocates nothing, takes no lock and cannot panic.
unsafe fn watch(
    starts: &[Start],
    keep: &[RawFd],
    hears: RawFd,
    server: libc::pid_t,
    most: libc::c_int,
    patience: libc::c_int,
) -> ! {
    // SAFETY: system calls on numbers, on memory of this function, and on strings that end with NUL.
    unsafe {
        // Ctrl+C in the terminal that the server was started in reaches the guard as well.
        for s in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            libc::signal(s, libc::SIG_IGN);
        }
        let mut fd = 3;
        while fd < most {
            if fd != hears && !has(keep, fd) {
                libc::close(fd);
            }
            fd += 1;
        }
        let mut waited = 0;
        let mut killed = false;
        loop {
            let mut p = libc::pollfd {
                fd: hears,
                events: libc::POLLIN,
                revents: 0,
            };
            let r = libc::poll(&mut p, 1, STEP_MS);
            if r > 0 {
                let mut b = 0u8;
                match libc::read(hears, (&raw mut b).cast(), 1) {
                    // Said too late, it does not count any more.
                    1 if !killed => libc::_exit(0),
                    // The server has ended.
                    0 => break,
                    _ => {}
                }
            }
            waited += STEP_MS;
            if waited > patience && libc::getppid() == server {
                // It hangs. The end of the pipe follows.
                libc::kill(server, libc::SIGKILL);
                killed = true;
            }
            if waited > patience + PATIENCE {
                break;
            }
        }
        libc::close(hears);
        for s in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            libc::signal(s, libc::SIG_DFL);
        }
        let mut i = 0;
        while i < keep.len() {
            libc::fcntl(*keep.as_ptr().add(i), libc::F_SETFD, 0);
            i += 1;
        }
        let mut i = 0;
        while i < starts.len() {
            let s = &*starts.as_ptr().add(i);
            libc::execve(s.program.as_ptr(), s.args.as_ptr(), s.env.as_ptr());
            i += 1;
        }
        libc::_exit(1)
    }
}

/// `keep.contains`, without anything that could be more than a loop.
fn has(keep: &[RawFd], fd: RawFd) -> bool {
    let mut found = false;
    for k in keep {
        found |= *k == fd;
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Seek};

    fn starts(script: &str) -> Vec<Start> {
        let args = ["sh", "-c", script].map(|a| CString::new(a).unwrap());
        let start = |program: &str| Start {
            program: CString::new(program).unwrap(),
            args: Strings::new(args.to_vec()),
            env: Strings::new(vec![CString::new("A=from the guard").unwrap()]),
        };
        // The first one cannot be executed.
        vec![start("/nowhere/sh"), start("/bin/sh")]
    }

    fn wait(pid: libc::pid_t) -> libc::c_int {
        let mut status = 0;
        // SAFETY: waitpid writes one int.
        assert_eq!(unsafe { libc::waitpid(pid, &mut status, 0) }, pid);
        status
    }

    #[test]
    fn it_goes_when_it_is_told() {
        let g = Guard::new(&starts("exit 5"), &[], PATIENCE).unwrap();
        let (line, pid) = (g.line.try_clone().unwrap(), g.pid());
        drop(g);
        drop(line);
        // SAFETY: as in `wait`.
        let left = unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) };
        assert_eq!(left, -1, "it was waited for");
    }

    #[test]
    fn it_starts_the_old_program_with_what_was_kept() {
        let mut out = tempfile();
        let keep = out.as_raw_fd();
        let script = format!("printf '%s %s' \"$A\" \"$(ls /dev/fd | wc -l)\" >&{keep}; exit 6");
        let g = Guard::new(&starts(&script), &[keep], PATIENCE).unwrap();
        let pid = g.pid();
        // As if the server ended: only the line is closed.
        // SAFETY: `g` is forgotten, so this is the last use of the descriptor.
        unsafe { libc::close(g.line()) };
        std::mem::forget(g);
        assert_eq!(libc::WEXITSTATUS(wait(pid)), 6);
        let mut said = String::new();
        out.rewind().unwrap();
        out.read_to_string(&mut said).unwrap();
        let (env, open) = said.rsplit_once(' ').unwrap();
        assert_eq!(env.trim_end(), "from the guard");
        // Three standard ones, the file, and the few of `ls` and the shell.
        assert!(open.trim().parse::<u32>().unwrap() < 10, "{open}");
    }

    fn tempfile() -> std::fs::File {
        let p = std::env::temp_dir().join(format!("lb-guard-{}", std::process::id()));
        let mut o = std::fs::OpenOptions::new();
        let f = o.read(true).write(true).create(true).truncate(true);
        let f = f.open(&p).unwrap();
        std::fs::remove_file(p).unwrap();
        f
    }
}
