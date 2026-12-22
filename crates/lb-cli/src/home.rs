//! Finding (and if needed starting) the server.

use crate::conn::Conn;
use anyhow::{Context, Result, anyhow, bail};
use lb_proto::ServerFile;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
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

/// `ladybirdd` next to this executable (app bundle / cargo target dir), else on PATH.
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
    PathBuf::from(name)
}

/// Start `ladybirdd` detached, in its own process group, with output to `<home>/server.log`.
pub fn spawn_server(home: &Path, extra: &[String]) -> Result<u32> {
    std::fs::create_dir_all(home).with_context(|| format!("creating {}", home.display()))?;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(home.join("server.log"))
        .context("opening server.log")?;
    let log2 = log.try_clone()?;
    let bin = find_sibling("ladybirdd");
    let mut cmd = Command::new(&bin);
    cmd.args(extra)
        .env("LADYBIRD_HOME", home)
        .stdin(Stdio::null())
        .stdout(log)
        .stderr(log2);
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
    Ok(child.id())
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
    spawn_server(home, &[])?;
    wait_for_server(home, Duration::from_secs(5))
}

pub fn wait_for_server(home: &Path, timeout: Duration) -> Result<Conn> {
    let deadline = Instant::now() + timeout;
    let mut delay = Duration::from_millis(2);
    loop {
        if let Some(c) = try_connect_local(home) {
            return Ok(c);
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
