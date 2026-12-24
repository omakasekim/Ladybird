//! The descriptors that another program takes over.

use std::io;
use std::os::fd::RawFd;

/// Whether the descriptor is closed when a program is executed.
pub fn close_on_exec(fd: RawFd, on: bool) -> io::Result<()> {
    let flags = if on { libc::FD_CLOEXEC } else { 0 };
    // SAFETY: fcntl on a number; one that is no open descriptor is refused.
    if unsafe { libc::fcntl(fd, libc::F_SETFD, flags) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Highest number that is looked at: a limit can be "none".
const MOST: libc::c_int = 65_536;

/// Close all others when a program is executed: also what a library has opened without saying so.
pub fn keep_only(keep: &[RawFd]) -> io::Result<()> {
    for fd in open().into_iter().filter(|fd| !keep.contains(fd)) {
        // It may be closed by now.
        let _ = close_on_exec(fd, true);
    }
    keep.iter().try_for_each(|fd| close_on_exec(*fd, false))
}

/// All open ones but the three standard ones. Without a list of them, all that there could be.
fn open() -> Vec<RawFd> {
    let list = std::fs::read_dir("/dev/fd").map(|d| {
        d.filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok())
            .collect::<Vec<RawFd>>()
    });
    match list {
        Ok(l) if l.len() >= 3 => l.into_iter().filter(|fd| *fd > 2).collect(),
        // SAFETY: getdtablesize has no arguments.
        _ => (3..unsafe { libc::getdtablesize() }.min(MOST)).collect(),
    }
}

/// Whether it is an open descriptor.
pub fn is_open(fd: RawFd) -> bool {
    // SAFETY: as above.
    fd >= 0 && unsafe { libc::fcntl(fd, libc::F_GETFD) } >= 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsRawFd;

    fn closed_on_exec(fd: RawFd) -> bool {
        // SAFETY: fcntl on a number.
        unsafe { libc::fcntl(fd, libc::F_GETFD) & libc::FD_CLOEXEC != 0 }
    }

    #[test]
    fn open_ones_are_found() {
        let f = std::fs::File::open("/dev/null").unwrap();
        assert!(open().contains(&f.as_raw_fd()));
        assert!(open().iter().all(|fd| *fd > 2));
        assert!(is_open(f.as_raw_fd()) && !is_open(-1));
        close_on_exec(f.as_raw_fd(), false).unwrap();
        assert!(!closed_on_exec(f.as_raw_fd()));
        close_on_exec(f.as_raw_fd(), true).unwrap();
        assert!(closed_on_exec(f.as_raw_fd()));
        assert!(keep_only(&[-1]).is_err(), "one to keep has to be there");
    }
}
