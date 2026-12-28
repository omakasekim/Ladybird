//! Finding (and if needed starting) the server.

use crate::conn::Conn;
use anyhow::{Context, Result, anyhow, bail};
use lb_proto::ServerFile;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// `$LADYBIRD_HOME`, default `~/.ladybird`.
pub fn home_dir(flag: Option<&Path>) -> Result<PathBuf> {
    if let Some(p) = flag {
        return Ok(p.to_path_buf());
    }
    if let Some(p) = std::env::var_os("LADYBIRD_HOME").filter(|p| !p.is_empty()) {
        return Ok(PathBuf::from(p));
    }
    #[cfg(unix)]
    let home = std::env::var_os("HOME").ok_or_else(|| anyhow!("HOME is not set"))?;
    #[cfg(windows)]
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .ok_or_else(|| anyhow!("HOME or USERPROFILE is not set"))?;
    Ok(PathBuf::from(home).join(".ladybird"))
}

pub fn read_server_file(home: &Path) -> Option<ServerFile> {
    let bytes = std::fs::read(home.join("server.json")).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Socket path: `<home>/ladybird.sock` first (no file read on the fast path), then `server.json`'s `socket`.
/// On Windows: `lb_proto::local_pipe_name(home)` first, then `server.json`'s `socket`.
pub fn try_connect_local(home: &Path) -> Option<Conn> {
    #[cfg(unix)]
    let default = home.join("ladybird.sock");
    #[cfg(windows)]
    let default = PathBuf::from(lb_proto::local_pipe_name(&home.to_string_lossy()));
    if let Ok(c) = Conn::unix(&default) {
        return Some(c);
    }
    let sf = read_server_file(home)?;
    let p = PathBuf::from(sf.socket);
    if p == default || p.as_os_str().is_empty() {
        return None;
    }
    Conn::unix(&p).ok()
}

/// `ladybirdd` next to this executable (app bundle / cargo target dir), else on PATH, always as a whole path. It need
/// not be there.
pub fn find_sibling(name: &str) -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
        if let Some(dir) = exe.parent() {
            let p = dir.join(name);
            if p.is_file() {
                return p;
            }
        }
    }
    lb_common::program::place(name)
}

/// A server that was just started.
pub struct Started {
    child: Child,
    /// Length of `server.log` before the start: what follows is this server's.
    log_from: u64,
}

impl Started {
    /// Why the server is gone, when it is: its exit status and its last lines.
    fn failure(&mut self, home: &Path) -> Option<String> {
        let status = self.child.try_wait().ok().flatten()?;
        let mut tail = Vec::new();
        if let Ok(mut f) = std::fs::File::open(home.join("server.log"))
            && f.seek(SeekFrom::Start(self.log_from)).is_ok()
        {
            let _ = f.take(64 * 1024).read_to_end(&mut tail);
        }
        let tail = String::from_utf8_lossy(&tail);
        let lines: Vec<&str> = tail.lines().filter(|l| !l.trim().is_empty()).collect();
        let last = lines[lines.len().saturating_sub(3)..].join("\n  ");
        Some(if last.is_empty() {
            format!("ladybirdd stopped right away ({status})")
        } else {
            format!("ladybirdd stopped right away ({status}):\n  {last}")
        })
    }
}

/// Start `ladybirdd` detached, in its own process group, with output to `<home>/server.log`.
pub fn spawn_server(home: &Path, extra: &[String]) -> Result<Started> {
    std::fs::create_dir_all(home).with_context(|| format!("creating {}", home.display()))?;
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let log = opts.open(home.join("server.log"));
    let (log, log2) = match log {
        Ok(f) => (Stdio::from(f.try_clone()?), Stdio::from(f)),
        // A full disk: the server still runs and says what is wrong itself.
        Err(e) if e.kind() == std::io::ErrorKind::StorageFull => (Stdio::null(), Stdio::null()),
        Err(e) => {
            return Err(e)
                .with_context(|| format!("opening {}", home.join("server.log").display()));
        }
    };
    let log_from = std::fs::metadata(home.join("server.log")).map_or(0, |m| m.len());
    let bin = find_sibling("ladybirdd");
    let mut cmd = Command::new(&bin);
    cmd.args(extra)
        .env("LADYBIRD_HOME", home)
        .stdin(Stdio::null())
        .stdout(log)
        .stderr(log2);
    // Started from a git hook, every pane would inherit the hook's $GIT_DIR.
    lb_common::worktree::clean_env(&mut cmd);
    lb_common::child::only_stdio(&mut cmd);
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(
        &mut cmd,
        0x0000_0008 | 0x0000_0200, // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP
    );
    let child = cmd
        .spawn()
        .with_context(|| format!("starting {} (is ladybirdd installed?)", bin.display()))?;
    Ok(Started { child, log_from })
}

/// The version that saved this home last, if it is a newer one than this.
fn newer_owner(home: &Path) -> Option<String> {
    let v: serde_json::Value =
        serde_json::from_slice(&std::fs::read(home.join("state.json")).ok()?).ok()?;
    let by = v.get("saved_by")?.as_str()?;
    lb_common::version::newer(by, lb_proto::VERSION)
        // From a file, for the terminal.
        .then(|| by.chars().filter(|c| !c.is_control()).take(32).collect())
}

/// Connect locally, starting the server when it is not running.
pub fn connect_or_start(home: &Path) -> Result<Conn> {
    if let Some(c) = try_connect_local(home) {
        return Ok(c);
    }
    if std::env::var_os("LADYBIRD_NO_AUTOSTART").is_some_and(|v| !v.is_empty() && v != "0") {
        bail!(
            "ladybirdd is not running in {} (LADYBIRD_NO_AUTOSTART is set)",
            home.display()
        );
    }
    if let Some(newer) = newer_owner(home) {
        bail!(
            "{} was last used by Ladybird {newer}, and this lb is the older {}: a server of this \
             version may drop what only the newer one knows, so none was started. Use the newer \
             lb, or name another home (--home, LADYBIRD_HOME). To go back to this version on \
             purpose: lb server start (the state is copied to backups/ first)",
            home.display(),
            lb_proto::VERSION
        );
    }
    let started = spawn_server(home, &[])?;
    wait_for_server(home, started, START_TIMEOUT)
}

/// How long a new server may take to answer. Restoring many panes on a busy machine is slow, and
/// a server that failed is noticed at once ([`Started::failure`]).
pub const START_TIMEOUT: Duration = Duration::from_secs(15);

pub fn wait_for_server(home: &Path, mut started: Started, timeout: Duration) -> Result<Conn> {
    let deadline = Instant::now() + timeout;
    let mut delay = Duration::from_millis(2);
    loop {
        if let Some(c) = try_connect_local(home) {
            return Ok(c);
        }
        if let Some(why) = started.failure(home) {
            // Two clients started one each: the other server has the lock and is coming up.
            if !why.contains("another ladybirdd is already running") {
                bail!("{why}");
            }
        }
        if Instant::now() >= deadline {
            bail!(
                "ladybirdd did not come up within {:?}; see {}",
                timeout,
                home.join("server.log").display()
            );
        }
        std::thread::sleep(delay);
        delay = (delay * 2).min(Duration::from_millis(50));
    }
}
