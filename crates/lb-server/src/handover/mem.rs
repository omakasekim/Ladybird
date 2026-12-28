//! Memory that outlives the program: a document written by one program and read by the next, or by a child.
//!
//! It has no name in any directory. Whoever holds the descriptor can read it, nobody else can open it, and
//! it is gone with the last descriptor.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};

fn cvt(r: libc::c_int) -> io::Result<libc::c_int> {
    if r < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(r)
}

/// An empty one, closed when another program is executed.
#[cfg(target_os = "linux")]
fn create() -> io::Result<OwnedFd> {
    // SAFETY: the name is NUL-terminated and only shown in /proc.
    let fd = cvt(unsafe { libc::memfd_create(c"ladybirdd".as_ptr(), libc::MFD_CLOEXEC) })?;
    // SAFETY: just opened, nobody else has it.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

#[cfg(not(target_os = "linux"))]
fn create() -> io::Result<OwnedFd> {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let name = std::ffi::CString::new(format!("/ladybirdd.{}.{n}", std::process::id()))?;
    let flags = libc::O_RDWR | libc::O_CREAT | libc::O_EXCL;
    // Apple's is a variadic argument, which a C int fits. The others take a `mode_t`.
    #[cfg(target_vendor = "apple")]
    let mode: libc::c_int = 0o600;
    #[cfg(not(target_vendor = "apple"))]
    let mode: libc::mode_t = 0o600;
    // SAFETY: `name` is NUL-terminated, and the mode has the type that this system takes.
    let fd = cvt(unsafe { libc::shm_open(name.as_ptr(), flags, mode) })?;
    // SAFETY: just opened, nobody else has it.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    // Nobody can open it from here on.
    // SAFETY: as above.
    cvt(unsafe { libc::shm_unlink(name.as_ptr()) })?;
    super::fds::close_on_exec(fd.as_raw_fd(), true)?;
    Ok(fd)
}

/// While it lives, a limit on the size of files (`ulimit -f`) does not count, as far as this process may lift
/// it: the system would apply it to memory too.
struct NoLimit(Option<libc::rlimit>);

impl NoLimit {
    fn new() -> NoLimit {
        let mut l = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: getrlimit writes one rlimit.
        let known = unsafe { libc::getrlimit(libc::RLIMIT_FSIZE, &mut l) } == 0;
        if !known || l.rlim_cur == l.rlim_max {
            return NoLimit(None);
        }
        NoLimit::set(l.rlim_max, l.rlim_max);
        NoLimit(Some(l))
    }

    fn set(rlim_cur: libc::rlim_t, rlim_max: libc::rlim_t) {
        // SAFETY: setrlimit reads one rlimit. When it fails the limit stays, and the caller sees that.
        unsafe { libc::setrlimit(libc::RLIMIT_FSIZE, &libc::rlimit { rlim_cur, rlim_max }) };
    }
}

impl Drop for NoLimit {
    fn drop(&mut self) {
        if let Some(l) = self.0 {
            NoLimit::set(l.rlim_cur, l.rlim_max);
        }
    }
}

/// Pages of such memory, or of a part of it.
struct Map {
    at: *mut libc::c_void,
    len: usize,
}

impl Map {
    fn new(fd: RawFd, len: usize, write: bool) -> io::Result<Map> {
        let prot = libc::PROT_READ | if write { libc::PROT_WRITE } else { 0 };
        // SAFETY: a new mapping at an address the system chooses; `fd` is open.
        let at = unsafe { libc::mmap(std::ptr::null_mut(), len, prot, libc::MAP_SHARED, fd, 0) };
        if at == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        Ok(Map { at, len })
    }
}

// SAFETY: the address belongs to this value alone and is valid in every thread. Behind a shared reference it is
// only read.
unsafe impl Send for Map {}
// SAFETY: as above.
unsafe impl Sync for Map {}

impl Drop for Map {
    fn drop(&mut self) {
        // SAFETY: mapped by `new` with this length.
        unsafe { libc::munmap(self.at, self.len) };
    }
}

/// Write `parts` one after the other into new memory of exactly that size (the system may round it up).
pub fn write(parts: &[&[u8]]) -> io::Result<OwnedFd> {
    let len: usize = parts.iter().map(|p| p.len()).sum();
    let fd = create()?;
    let size = libc::off_t::try_from(len.max(1)).map_err(io::Error::other)?;
    let _no_limit = NoLimit::new();
    // Once: macOS refuses a second time.
    // SAFETY: plain call on a descriptor that we own.
    cvt(unsafe { libc::ftruncate(fd.as_raw_fd(), size) })?;
    #[cfg(target_os = "linux")]
    {
        // Memory is taken here, with an error if there is none, and not by a signal in the middle of the copy.
        // SAFETY: as above.
        let e = unsafe { libc::posix_fallocate(fd.as_raw_fd(), 0, size) };
        if e != 0 {
            return Err(io::Error::from_raw_os_error(e));
        }
    }
    let map = Map::new(fd.as_raw_fd(), len.max(1), true)?;
    let mut off = 0;
    for p in parts {
        // SAFETY: the mapping has the length of all parts together, and does not overlap with any.
        unsafe {
            std::ptr::copy_nonoverlapping(p.as_ptr(), map.at.cast::<u8>().add(off), p.len());
        }
        off += p.len();
    }
    Ok(fd)
}

/// All of it, for as long as this lives. Nobody may write it meanwhile.
pub struct Reader(Map);

impl Reader {
    pub fn new(fd: RawFd) -> io::Result<Reader> {
        // SAFETY: fstat writes the struct it is given.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: as above.
        cvt(unsafe { libc::fstat(fd, &mut st) })?;
        let len = usize::try_from(st.st_size).map_err(io::Error::other)?;
        if len == 0 {
            return Err(io::Error::other("it is empty"));
        }
        Map::new(fd, len, false).map(Reader)
    }

    pub fn bytes(&self) -> &[u8] {
        // SAFETY: mapped for reading with this length until `self` is dropped, and written by nobody.
        unsafe { std::slice::from_raw_parts(self.0.at.cast::<u8>(), self.0.len) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_written_is_read() {
        let big = vec![7u8; 3_000_001];
        let fd = write(&[b"head", b"", &big, b"end"]).unwrap();
        let r = Reader::new(fd.as_raw_fd()).unwrap();
        let want = [&b"head"[..], &big, b"end"].concat();
        assert_eq!(&r.bytes()[..want.len()], &want[..]);
        // Nobody gets it by accident.
        // SAFETY: plain fcntl on an open descriptor.
        let flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFD) };
        assert_eq!(flags & libc::FD_CLOEXEC, libc::FD_CLOEXEC);
        assert!(Reader::new(write(&[]).unwrap().as_raw_fd()).is_ok());
    }
}
