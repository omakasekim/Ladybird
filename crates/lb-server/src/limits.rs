//! What the process takes from the system: open files (every pane needs a few descriptors, and
//! macOS starts apps with a limit of 256) and memory the allocator holds on to.

/// Enough for well over a thousand panes. Not the hard limit: programs in panes inherit the
/// value, and some old ones loop over every possible descriptor.
#[cfg(unix)]
const WANT: libc::rlim_t = 8192;

#[cfg(unix)]
fn get() -> Option<libc::rlimit> {
    let mut l = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: getrlimit only writes the struct it is given.
    (unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut l) } == 0).then_some(l)
}

/// Raise the soft limit of open files to [`WANT`] (or the hard limit, if that is lower).
pub fn raise_open_files() {
    #[cfg(unix)]
    if let Some(mut l) = get()
        && l.rlim_cur < WANT.min(l.rlim_max)
    {
        l.rlim_cur = WANT.min(l.rlim_max);
        // SAFETY: setrlimit only reads the struct.
        if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &l) } != 0 {
            crate::log(&format!(
                "open files limit: {}",
                std::io::Error::last_os_error()
            ));
        }
    }
}

/// Why a program could not start: names the open files limit when that is the reason (the
/// error itself is then a bare "dup of fd 61 failed").
pub fn explain_spawn(e: &anyhow::Error) -> String {
    #[cfg(unix)]
    if let Some(l) = get() {
        let open = std::fs::read_dir("/dev/fd").map(|d| d.count() as u64);
        #[allow(clippy::unnecessary_cast)] // rlim_t differs between platforms
        let limit = l.rlim_cur as u64;
        if open.map_or(true, |n| n + 8 >= limit) {
            return format!(
                "ladybirdd has too many open files (limit {limit}). Close some panes, or raise \
                 the limit (ulimit -n) and restart the server"
            );
        }
    }
    format!("spawn failed: {e}")
}

#[cfg(target_os = "macos")]
const SETTING: &str = "MallocSpaceEfficient";
/// Set together with it, to tell the second start from a user's own choice.
#[cfg(target_os = "macos")]
const OURS: &str = "LADYBIRDD_MALLOC_SET";

/// What a server has to be started with so that it need not start over (`use_lean_malloc`).
#[cfg(target_os = "macos")]
pub fn lean_malloc_set() -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    if std::env::var_os(SETTING).is_some() {
        return Vec::new();
    }
    [SETTING, OURS].map(|k| (k.into(), "1".into())).to_vec()
}

/// macOS: start over with malloc set to give free memory back. By default it keeps most of the
/// pages of scrollback that was compressed or belonged to closed panes, for good. It reads its
/// settings only when a program starts, and `malloc_zone_pressure_relief` does not return those
/// pages (figures in docs/ARCHITECTURE.md). The setting is not documented; where it means
/// nothing, nothing changes.
///
/// The process id, arguments and standard streams stay. Call it while the process has one thread.
#[cfg(target_os = "macos")]
pub fn use_lean_malloc() {
    use std::os::unix::process::CommandExt;
    if std::env::var_os(OURS).is_some() {
        // Programs in panes must not inherit it.
        // SAFETY: the process has one thread (see above), so nothing reads the environment now.
        unsafe {
            std::env::remove_var(OURS);
            std::env::remove_var(SETTING);
        }
        return;
    }
    if std::env::var_os(SETTING).is_some() {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut args = std::env::args_os();
    let mut cmd = std::process::Command::new(exe);
    if let Some(name) = args.next() {
        cmd.arg0(name);
    }
    // Only returns when it failed: the server then runs with the usual malloc.
    let e = cmd.args(args).envs(lean_malloc_set()).exec();
    lb_common::errln!("ladybirdd: cannot restart with lean malloc: {e}");
}

/// Give memory that is free inside the allocator back to the system. glibc returns the pages in
/// the middle of its heap only when asked; macOS does it by itself (`use_lean_malloc`), other
/// systems have no such call.
pub fn release_free_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: no arguments that point anywhere; thread-safe.
    unsafe {
        libc::malloc_trim(0);
    }
}
