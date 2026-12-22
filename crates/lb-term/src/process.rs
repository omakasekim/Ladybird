//! Foreground process of a PTY, its command line and cwd (macOS: libproc/sysctl, Linux: /proc,
//! FreeBSD: sysctl KERN_PROC).
//! Safe wrappers; every `unsafe` block is a plain OS call with a checked buffer.

/// A process as seen by the agent detection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcInfo {
    pub pid: i32,
    /// Short executable name (`zsh`, `node`, `claude`).
    pub name: String,
    /// Full argv (empty when not readable, e.g. another user's process).
    pub argv: Vec<String>,
}

/// Process group in the foreground of the terminal whose master (or slave) fd is `fd`.
#[cfg(unix)]
pub fn foreground_pgid(fd: i32) -> Option<i32> {
    // SAFETY: tcgetpgrp only reads the fd's terminal state; an invalid fd returns -1.
    let pgid = unsafe { libc::tcgetpgrp(fd) };
    (pgid > 0).then_some(pgid)
}

/// No tty process groups on Windows (ConPTY has no foreground pgid).
#[cfg(not(unix))]
pub fn foreground_pgid(_fd: i32) -> Option<i32> {
    None
}

/// The foreground process of the PTY `fd` (its process-group leader).
pub fn foreground_process(fd: i32) -> Option<ProcInfo> {
    process_info(foreground_pgid(fd)?)
}

/// Name and argv of `pid`.
pub fn process_info(pid: i32) -> Option<ProcInfo> {
    if pid <= 0 {
        return None;
    }
    let argv = process_argv(pid).unwrap_or_default();
    let name = process_name(pid).or_else(|| {
        argv.first()
            .map(|a| a.rsplit('/').next().unwrap_or(a).to_owned())
    })?;
    Some(ProcInfo { pid, name, argv })
}

#[cfg(target_os = "macos")]
fn process_name(pid: i32) -> Option<String> {
    let mut buf = [0u8; 256];
    // SAFETY: buf is valid for buf.len() bytes; proc_name writes at most that many.
    let n = unsafe { libc::proc_name(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    if n <= 0 {
        return None;
    }
    Some(String::from_utf8_lossy(&buf[..n as usize]).into_owned())
}

#[cfg(target_os = "macos")]
fn process_argv(pid: i32) -> Option<Vec<String>> {
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    let mut size: libc::size_t = 0;
    // SAFETY: querying the size only (null old pointer).
    let r = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            3,
            std::ptr::null_mut(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if r != 0 || !(4..=4 << 20).contains(&size) {
        return None;
    }
    let mut buf = vec![0u8; size];
    // SAFETY: buf has `size` bytes, sysctl writes at most `size` and updates it.
    let r = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            3,
            buf.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if r != 0 || size < 4 {
        return None;
    }
    buf.truncate(size);
    // Layout: argc (i32), exec path\0, padding \0s, argv[0]\0 ... argv[argc-1]\0, env...
    let argc = i32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]).max(0) as usize;
    let rest = &buf[4..];
    let exec_end = rest.iter().position(|&b| b == 0)?;
    let mut p = exec_end;
    while p < rest.len() && rest[p] == 0 {
        p += 1;
    }
    let mut argv = Vec::with_capacity(argc.min(64));
    for part in rest[p..].split(|&b| b == 0).take(argc.min(4096)) {
        argv.push(String::from_utf8_lossy(part).into_owned());
    }
    Some(argv)
}

/// Current working directory of `pid`.
#[cfg(target_os = "macos")]
pub fn process_cwd(pid: i32) -> Option<String> {
    let mut info = std::mem::MaybeUninit::<libc::proc_vnodepathinfo>::zeroed();
    let size = std::mem::size_of::<libc::proc_vnodepathinfo>() as i32;
    // SAFETY: info is a zeroed buffer of exactly `size` bytes for this flavor.
    let n = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDVNODEPATHINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if n != size {
        return None;
    }
    // SAFETY: the kernel filled the whole struct (n == size); zeroed memory is valid anyway.
    let info = unsafe { info.assume_init() };
    let raw: Vec<u8> = info
        .pvi_cdir
        .vip_path
        .iter()
        .flatten()
        .map(|&c| c as u8)
        .collect();
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    (end > 0).then(|| String::from_utf8_lossy(&raw[..end]).into_owned())
}

#[cfg(target_os = "linux")]
fn process_name(pid: i32) -> Option<String> {
    let s = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    Some(s.trim_end().to_owned())
}

#[cfg(target_os = "linux")]
fn process_argv(pid: i32) -> Option<Vec<String>> {
    let b = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    Some(
        b.split(|&c| c == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .collect(),
    )
}

#[cfg(target_os = "linux")]
pub fn process_cwd(pid: i32) -> Option<String> {
    std::fs::read_link(format!("/proc/{pid}/cwd"))
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
}

#[cfg(target_os = "freebsd")]
mod freebsd;
#[cfg(target_os = "freebsd")]
pub use freebsd::process_cwd;
#[cfg(target_os = "freebsd")]
use freebsd::{process_argv, process_name};

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "freebsd")))]
fn process_name(_pid: i32) -> Option<String> {
    None
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "freebsd")))]
fn process_argv(_pid: i32) -> Option<Vec<String>> {
    None
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "freebsd")))]
pub fn process_cwd(_pid: i32) -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_process() {
        let pid = std::process::id() as i32;
        let info = process_info(pid).unwrap_or_else(|| panic!("no info for self"));
        assert!(!info.name.is_empty());
        assert!(!info.argv.is_empty(), "{info:?}");
        let cwd = process_cwd(pid).unwrap_or_default();
        let want = std::env::current_dir()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        assert_eq!(
            std::fs::canonicalize(&cwd).ok(),
            std::fs::canonicalize(&want).ok()
        );
        assert_eq!(foreground_pgid(-1), None);
        assert_eq!(process_info(-5), None);
    }

    #[test]
    fn child_argv() {
        let mut child = match std::process::Command::new("sleep").arg("5").spawn() {
            Ok(c) => c,
            Err(_) => return,
        };
        std::thread::sleep(std::time::Duration::from_millis(50));
        let info = process_info(child.id() as i32);
        let _ = child.kill();
        let _ = child.wait();
        let info = info.unwrap_or_else(|| panic!("no child info"));
        assert_eq!(info.name, "sleep");
        assert_eq!(info.argv.last().map(String::as_str), Some("5"));
    }
}
