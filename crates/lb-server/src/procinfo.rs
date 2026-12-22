//! Small OS queries: a process's cwd and argv, the host name. FFI only where the OS offers no file API.

#[cfg(target_os = "macos")]
pub fn cwd_of(pid: i32) -> Option<String> {
    // SAFETY: plain-old-data C struct; all-zero is a valid value.
    let mut info: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_vnodepathinfo>() as libc::c_int;
    // SAFETY: we pass a valid, writable buffer of exactly `size` bytes; the kernel writes at most that.
    let n = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDVNODEPATHINFO,
            0,
            (&mut info as *mut libc::proc_vnodepathinfo).cast(),
            size,
        )
    };
    if n != size {
        return None;
    }
    let bytes: Vec<u8> = info
        .pvi_cdir
        .vip_path
        .iter()
        .flatten()
        .take_while(|c| **c != 0)
        .map(|c| *c as u8)
        .collect();
    let s = String::from_utf8(bytes).ok()?;
    (!s.is_empty()).then_some(s)
}

#[cfg(target_os = "linux")]
pub fn cwd_of(pid: i32) -> Option<String> {
    std::fs::read_link(format!("/proc/{pid}/cwd"))
        .ok()
        .and_then(|p| p.to_str().map(String::from))
}

/// FreeBSD: sysctl KERN_PROC_CWD (lb_term::process has the implementation).
#[cfg(target_os = "freebsd")]
pub fn cwd_of(pid: i32) -> Option<String> {
    lb_term::process::process_cwd(pid)
}

#[cfg(target_os = "freebsd")]
pub fn cmdline_of(pid: i32) -> Option<Vec<String>> {
    let argv = lb_term::process::process_info(pid)?.argv;
    (!argv.is_empty()).then_some(argv)
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "freebsd")))]
pub fn cwd_of(_pid: i32) -> Option<String> {
    None
}

/// macOS: `KERN_PROCARGS2`, sized by the kernel and cut at the end of argv, never into the
/// environment (`lb_term::process::parse_procargs2`, docs/SECURITY.md "cmdline_of").
#[cfg(target_os = "macos")]
pub fn cmdline_of(pid: i32) -> Option<Vec<String>> {
    let mut argv = lb_term::process::process_info(pid)?.argv;
    argv.truncate(64);
    (!argv.is_empty()).then_some(argv)
}

/// Linux: `/proc/<pid>/cmdline` is bounded by the kernel to the argv area (for a process that
/// overwrote its final argv NUL, setproctitle-style, the kernel returns one string only).
#[cfg(target_os = "linux")]
pub fn cmdline_of(pid: i32) -> Option<Vec<String>> {
    let raw = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let args: Vec<String> = raw
        .split(|b| *b == 0)
        .filter(|a| !a.is_empty())
        .map(|a| String::from_utf8_lossy(a).into_owned())
        .collect();
    (!args.is_empty()).then_some(args)
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "freebsd")))]
pub fn cmdline_of(_pid: i32) -> Option<Vec<String>> {
    None
}

#[cfg(windows)]
pub fn hostname() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "localhost".into())
}

/// Windows: no umask (files inherit the profile directory's ACL).
#[cfg(windows)]
pub fn umask(_mask: u32) -> u32 {
    0
}

/// Windows: run `git` at below-normal priority.
#[cfg(windows)]
pub fn renice_cmd(cmd: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
    cmd.creation_flags(BELOW_NORMAL_PRIORITY_CLASS);
}

#[cfg(unix)]
pub fn hostname() -> String {
    let mut buf = [0u8; 256];
    // SAFETY: buffer is valid and writable for its full length.
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
    if rc != 0 {
        return "localhost".into();
    }
    let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

/// Set the process umask, returning the previous one.
#[cfg(unix)]
pub fn umask(mask: u32) -> u32 {
    // SAFETY: umask has no memory-safety preconditions.
    unsafe { libc::umask(mask as libc::mode_t) as u32 }
}

/// Lower our own scheduling priority for the calling thread's children (used before `git`).
#[cfg(unix)]
pub fn renice_cmd(cmd: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: the closure runs in the forked child before exec and only calls the
    // async-signal-safe `setpriority`.
    unsafe {
        cmd.pre_exec(|| {
            libc::setpriority(libc::PRIO_PROCESS as _, 0, 10);
            Ok(())
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn self_info() {
        let pid = std::process::id() as i32;
        let cwd = cwd_of(pid).unwrap();
        assert_eq!(std::path::Path::new(&cwd), std::env::current_dir().unwrap());
        let args = cmdline_of(pid).unwrap();
        assert!(args[0].contains("lb_server"));
        assert!(!hostname().is_empty());
    }
}
