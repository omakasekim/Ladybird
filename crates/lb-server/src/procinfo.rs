//! Small OS queries: a process's cwd and argv, the agent in a process group, the host name. FFI only where
//! the OS offers no file API.

use crate::term::detect_agent;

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

/// The value of a variable in the environment that a process was started with. Only for those that say where an
/// agent keeps its conversations (docs/SECURITY.md, "cmdline_of").
#[cfg(target_os = "macos")]
pub fn variable_of(pid: i32, name: &str) -> Option<String> {
    lb_term::process::process_variable(pid, name)
}

#[cfg(target_os = "linux")]
pub fn variable_of(pid: i32, name: &str) -> Option<String> {
    let raw = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
    let value = |v: &[u8]| {
        v.strip_prefix(name.as_bytes())?
            .strip_prefix(b"=")
            .map(<[u8]>::to_vec)
    };
    String::from_utf8(raw.split(|b| *b == 0).find_map(value)?).ok()
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn variable_of(_pid: i32, _name: &str) -> Option<String> {
    None
}

/// Whether a process is there and belongs to this group.
#[cfg(unix)]
pub fn is_in_group(pid: i32, pgid: i32) -> bool {
    // SAFETY: getpgid only reads; for a process that is gone it returns -1.
    unsafe { libc::getpgid(pid) == pgid }
}

/// Windows has no process groups on a terminal.
#[cfg(windows)]
pub fn is_in_group(_pid: i32, _pgid: i32) -> bool {
    false
}

/// So many processes of a group are looked at.
const MOST_OF_GROUP: usize = 48;

/// The agent in a process group, with its command line: the leader, or with `whole_group` whoever is
/// closest to it. Behind a wrapper script, `npx`, a version manager or a function with parentheses it is a
/// child of the leader.
pub fn agent_in(leader: i32, whole_group: bool) -> Option<(i32, Vec<String>)> {
    let agent = |pid: i32| {
        let argv = cmdline_of(pid)?;
        detect_agent(&argv).map(|_| (pid, argv))
    };
    agent(leader).or_else(|| {
        let group = if whole_group {
            group_of(leader)
        } else {
            Vec::new()
        };
        by_distance(leader, &group).into_iter().find_map(agent)
    })
}

/// The processes of `group` (each with its parent) without its leader: its children first, then theirs.
fn by_distance(leader: i32, group: &[(i32, i32)]) -> Vec<i32> {
    let is_in = |pid: i32| group.iter().any(|(p, _)| *p == pid);
    // Whoever has no parent in the group is as good as a child of the leader, which may have ended.
    let mut near: Vec<i32> = group
        .iter()
        .filter(|(p, parent)| *p != leader && (*parent == leader || !is_in(*parent)))
        .map(|(p, _)| *p)
        .collect();
    let mut at = 0;
    while let Some(&pid) = near.get(at) {
        at += 1;
        for (p, parent) in group {
            if *parent == pid && *p != leader && !near.contains(p) {
                near.push(*p);
            }
        }
    }
    near
}

/// The processes of a group with their parents.
#[cfg(target_os = "macos")]
fn group_of(pgid: i32) -> Vec<(i32, i32)> {
    let mut pids = [0 as libc::pid_t; MOST_OF_GROUP];
    let size = std::mem::size_of_val(&pids) as libc::c_int;
    // SAFETY: the buffer is valid and writable for the size passed along.
    let n = unsafe { libc::proc_listpgrppids(pgid, pids.as_mut_ptr().cast(), size) };
    let n = usize::try_from(n).unwrap_or(0).min(MOST_OF_GROUP);
    let parent = |pid: &i32| {
        // SAFETY: plain-old-data C struct; all-zero is a valid value.
        let mut info: libc::proc_bsdshortinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::proc_bsdshortinfo>() as libc::c_int;
        // SAFETY: a valid, writable buffer of exactly `size` bytes; the kernel writes at most that.
        let n = unsafe {
            libc::proc_pidinfo(
                *pid,
                libc::PROC_PIDT_SHORTBSDINFO,
                0,
                (&mut info as *mut libc::proc_bsdshortinfo).cast(),
                size,
            )
        };
        (n == size).then_some((*pid, info.pbsi_ppid as i32))
    };
    pids[..n]
        .iter()
        .filter(|p| **p > 0)
        .filter_map(parent)
        .collect()
}

/// The processes of a group with their parents: those that come from its leader. Whoever is left of a group
/// whose leader has ended is not found, but no agent that somebody talks to is started that way.
#[cfg(target_os = "linux")]
fn group_of(pgid: i32) -> Vec<(i32, i32)> {
    let mut out: Vec<(i32, i32)> = vec![(pgid, 0)];
    let mut at = 0;
    while let Some(&(parent, _)) = out.get(at) {
        at += 1;
        let tasks = std::fs::read_dir(format!("/proc/{parent}/task"));
        for task in tasks.into_iter().flatten().flatten() {
            let list = std::fs::read_to_string(task.path().join("children")).unwrap_or_default();
            for pid in list.split_whitespace().filter_map(|p| p.parse().ok()) {
                if out.len() < MOST_OF_GROUP && group_id(pid) == Some(pgid) {
                    out.push((pid, parent));
                }
            }
        }
    }
    out
}

/// The process group: the fifth field of `/proc/PID/stat`, whose second is a name in parentheses that
/// may have spaces and parentheses in it.
#[cfg(target_os = "linux")]
fn group_id(pid: i32) -> Option<i32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = &stat[stat.rfind(')')? + 1..];
    rest.split_whitespace().nth(2)?.parse().ok()
}

/// Elsewhere only the leader is looked at.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn group_of(_pgid: i32) -> Vec<(i32, i32)> {
    Vec::new()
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

    #[test]
    fn whoever_is_closest_to_the_leader_comes_first() {
        // 1 has 2 and 3, 3 has 4, 4 has 5. The parent of 9 has ended.
        let group = [(1, 0), (4, 3), (5, 4), (2, 1), (3, 1), (9, 77)];
        let order = by_distance(1, &group);
        assert_eq!(order, [2, 3, 9, 4, 5]);
        // The leader has ended, or two say of each other that they are the parent.
        assert_eq!(by_distance(1, &[(4, 3), (3, 1)]), [3, 4]);
        assert_eq!(by_distance(1, &[(1, 0), (6, 7), (7, 6)]), Vec::<i32>::new());
        assert_eq!(by_distance(1, &[]), Vec::<i32>::new());
    }

    /// A script that has an agent as its grandchild, in a process group of its own as in a shell.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn an_agent_behind_a_script_is_found() {
        use std::os::unix::process::CommandExt;
        let script = "(bash -c 'exec -a claude sleep 20'; true); true";
        let mut leader = std::process::Command::new("bash")
            .args(["-c", script])
            .process_group(0)
            .spawn()
            .unwrap();
        let pid = leader.id() as i32;
        let t = std::time::Instant::now();
        let found = loop {
            let found = agent_in(pid, true);
            if found.is_some() || t.elapsed().as_secs() > 10 {
                break found;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        let alone = agent_in(pid, false);
        let there = found.as_ref().is_some_and(|(p, _)| is_in_group(*p, pid));
        // SAFETY: a plain system call on the group that was started here.
        unsafe { libc::killpg(pid, libc::SIGKILL) };
        leader.wait().unwrap();
        let (agent, argv) = found.expect("the agent");
        assert_eq!(argv, ["claude", "20"]);
        assert!(there && agent != pid);
        assert_eq!(alone, None, "only the leader was asked for");
        assert!(!is_in_group(pid, pid), "it is gone");
    }
}
