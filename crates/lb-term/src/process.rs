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
    parse_procargs2(&procargs2(pid)?, 4096)
}

/// The value of one variable in the environment `pid` was started with. macOS only gives it for processes of the
/// same user.
#[cfg(target_os = "macos")]
pub fn process_variable(pid: i32, name: &str) -> Option<String> {
    variable_in_procargs2(&procargs2(pid)?, name)
}

/// The command line and the environment of `pid` as the kernel has them.
#[cfg(target_os = "macos")]
fn procargs2(pid: i32) -> Option<Vec<u8>> {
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
    Some(buf)
}

/// Whether a `KERN_PROCARGS2` string looks like an environment (or Apple `key=value`) entry.
fn env_like(s: &[u8]) -> bool {
    let Some(eq) = s.iter().position(|&b| b == b'=') else {
        return false;
    };
    eq > 0
        && (s[0].is_ascii_alphabetic() || s[0] == b'_')
        && s[..eq]
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Parse a macOS `KERN_PROCARGS2` buffer into argv without ever reading the environment.
///
/// Layout: argc (i32), exec path\0, padding \0s, argv[0]\0 … argv[argc-1]\0, then the
/// environment and Apple strings (all `NAME=value`). The kernel does not say where argv ends: a
/// process that rewrote its argv in place (setproctitle-style, without the NULs) leaves fewer
/// strings there, and taking `argc` strings would run into its environment (secrets, and text
/// it could use to pose as another program; docs/SECURITY.md). So argv is cut at `argc`
/// strings *and* at the start of the trailing run of `NAME=value` strings that reaches the end
/// of the buffer. A real argv whose last arguments are all `NAME=value` (`make CC=cc`) loses
/// those arguments: callers only use argv to recognise programs, where shorter is safe.
pub fn parse_procargs2(buf: &[u8], max: usize) -> Option<Vec<String>> {
    let (parts, argc, env_start) = split_procargs2(buf)?;
    // argv[0] is never part of the environment.
    let end = argc.min(env_start.max(1)).min(parts.len()).min(max);
    let argv: Vec<String> = parts[..end]
        .iter()
        .map(|a| String::from_utf8_lossy(a).into_owned())
        .collect();
    (!argv.is_empty()).then_some(argv)
}

/// The value of `name` in the environment of a `KERN_PROCARGS2` buffer. Nothing else of it is given to anybody.
pub fn variable_in_procargs2(buf: &[u8], name: &str) -> Option<String> {
    let (parts, argc, env_start) = split_procargs2(buf)?;
    let value = |s: &&[u8]| {
        let value = s.strip_prefix(name.as_bytes())?.strip_prefix(b"=")?;
        String::from_utf8(value.to_vec()).ok()
    };
    let words = argc.clamp(1, parts.len());
    let found = parts[words..].iter().find_map(value);
    // Behind a title without its NULs the environment begins before argc.
    let titled = || parts.get(env_start.max(1)..words)?.iter().find_map(value);
    found.or_else(titled)
}

/// The strings of a `KERN_PROCARGS2` buffer from argv on, argc, and which of them is the first of the trailing run
/// that looks like an environment.
fn split_procargs2(buf: &[u8]) -> Option<(Vec<&[u8]>, usize, usize)> {
    if buf.len() < 4 {
        return None;
    }
    let argc = i32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]).max(0) as usize;
    let rest = &buf[4..];
    let mut p = rest.iter().position(|&b| b == 0)?;
    while p < rest.len() && rest[p] == 0 {
        p += 1;
    }
    let mut parts: Vec<&[u8]> = rest[p..].split(|&b| b == 0).collect();
    // A buffer that does not end in NUL was truncated inside the environment: drop the tail.
    if parts.len() > 1 && parts.last().is_some_and(|s| !s.is_empty()) {
        parts.pop();
    }
    // Empty strings are padding.
    let mut env_start = parts.len();
    while env_start > 0 && {
        let s = parts[env_start - 1];
        s.is_empty() || env_like(s)
    } {
        env_start -= 1;
    }
    Some((parts, argc, env_start))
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

    fn procargs(argc: i32, strings: &[&str]) -> Vec<u8> {
        let mut b = argc.to_ne_bytes().to_vec();
        b.extend_from_slice(b"/usr/bin/prog\0\0\0\0");
        for s in strings {
            b.extend_from_slice(s.as_bytes());
            b.push(0);
        }
        b
    }

    /// Security regression (SECURITY.md, cmdline_of): argv never runs into the environment.
    #[test]
    fn procargs2_never_reads_the_environment() {
        let env = [
            "OPENAI_API_KEY=sk-secret",
            "PATH=/bin",
            "executable_path=/usr/bin/prog",
        ];
        let with_env = |args: &[&'static str]| {
            let mut v = args.to_vec();
            v.extend_from_slice(&env);
            v
        };
        // Intact argv.
        let b = procargs(3, &with_env(&["node", "/x/claude", "--resume"]));
        assert_eq!(
            parse_procargs2(&b, 64).unwrap(),
            ["node", "/x/claude", "--resume"]
        );
        // argv rewritten in place without its NULs: only one string is left before the
        // environment, but argc still says 3.
        let b = procargs(3, &with_env(&["my title padded over all three args"]));
        let argv = parse_procargs2(&b, 64).unwrap();
        assert_eq!(argv, ["my title padded over all three args"]);
        // NUL-padded rewrite (libuv): the padding is dropped with the environment.
        let b = procargs(3, &with_env(&["claude", "", ""]));
        assert_eq!(parse_procargs2(&b, 64).unwrap(), ["claude"]);
        // No environment at all; NAME=value arguments in the middle are kept.
        let b = procargs(3, &["env", "A=1", "cmd"]);
        assert_eq!(parse_procargs2(&b, 64).unwrap(), ["env", "A=1", "cmd"]);
        for b in [&b""[..], &[1, 0, 0, 0], &procargs(0, &env)] {
            let r = parse_procargs2(b, 64).unwrap_or_default();
            assert!(r.iter().all(|a| !a.contains("secret")), "{r:?}");
        }
        assert_eq!(
            parse_procargs2(&procargs(9, &["a", "b"]), 1).unwrap(),
            ["a"]
        );
        // One variable is looked up by its name, also behind a title without its NULs.
        let dir = "CLAUDE_CONFIG_DIR=/work/claude";
        for args in [
            &["claude", "--resume", "x"][..],
            &["claude", "", ""],
            &["title over argv"],
        ] {
            let b = procargs(3, &[args, &["A=1", dir], &env].concat());
            let value = |name| variable_in_procargs2(&b, name);
            assert_eq!(value("CLAUDE_CONFIG_DIR").as_deref(), Some("/work/claude"));
            assert_eq!(value("CLAUDE_CONFIG"), None);
            assert_eq!(value("CODEX_HOME"), None);
        }
        let b = procargs(3, &["claude", "--name", "A=0", dir, "A=1"]);
        assert_eq!(variable_in_procargs2(&b, "A").as_deref(), Some("1"));
        let b = procargs(3, &["claude", dir, "--ide", "A=1"]);
        assert_eq!(variable_in_procargs2(&b, "CLAUDE_CONFIG_DIR"), None);
        assert_eq!(variable_in_procargs2(&[1, 0, 0, 0], "A"), None);
        // Truncated inside the environment: the partial entry has no '=' yet.
        let mut b = procargs(3, &["title over argv", "PATH=/bin"]);
        b.extend_from_slice(b"OPENAI_AP");
        assert_eq!(parse_procargs2(&b, 64).unwrap(), ["title over argv"]);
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
