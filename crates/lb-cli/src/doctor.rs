//! `lb doctor`: headless diagnostics of the local install and `$LADYBIRD_HOME`.
//!
//! Never starts the server, never opens a window, never sends anything anywhere. Each check
//! reports ok / info / warn / fail with a concrete fix; `--fix` applies only the safe ones
//! (tighten permissions, remove stale runtime files of a server that is not running, trim an
//! oversized server.log). `--json` prints the whole report.

use crate::Ctx;
use crate::conn::Conn;
use crate::home;
use anyhow::Result;
use base64::Engine as _;
use serde::Serialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Ok,
    Skip,
    Info,
    Warn,
    Fail,
}

impl Level {
    fn tag(self) -> &'static str {
        match self {
            Level::Ok => "ok",
            Level::Skip => "skip",
            Level::Info => "info",
            Level::Warn => "warn",
            Level::Fail => "FAIL",
        }
    }
}

/// A fix `--fix` may apply without asking: reversible or only touching our own stale files.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SafeFix {
    Chmod { path: PathBuf, mode: u32 },
    Remove { path: PathBuf },
    TrimLog { path: PathBuf },
}

#[derive(Clone, Debug, Serialize)]
pub struct Check {
    pub id: String,
    pub level: Level,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub safe_fixes: Vec<SafeFix>,
}

impl Check {
    fn new(id: impl Into<String>, level: Level, summary: impl Into<String>) -> Check {
        Check {
            id: id.into(),
            level,
            summary: summary.into(),
            fix: None,
            safe_fixes: Vec::new(),
        }
    }
    fn fix(mut self, f: impl Into<String>) -> Check {
        self.fix = Some(f.into());
        self
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Crash {
    pub path: PathBuf,
    pub program: String,
    pub time: String,
    pub panic: String,
    #[serde(skip)]
    pub modified: Option<SystemTime>,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub home: PathBuf,
    pub version: String,
    pub checks: Vec<Check>,
    pub crashes: Vec<Crash>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fixed: Vec<String>,
}

const MIB: u64 = 1 << 20;
const SERVER_LOG_WARN: u64 = 16 * MIB;
const SERVER_LOG_KEEP: u64 = 256 * 1024;
const HOME_WARN: u64 = 2 << 30;
const FREE_WARN: u64 = 1 << 30;

pub fn run(ctx: &Ctx, fix: bool, no_probe: bool) -> Result<i32> {
    let home = ctx.home()?;
    let fixed = if fix { fix_home(&home) } else { Vec::new() };
    let mut report = diagnose(&home, !no_probe);
    report.fixed = fixed;
    let worst = report
        .checks
        .iter()
        .map(|c| c.level)
        .max()
        .unwrap_or(Level::Ok);
    if ctx.json_mode() {
        let mut v = serde_json::to_value(&report)?;
        v["ok"] = Value::Bool(worst < Level::Fail);
        println!("{v}");
    } else {
        print!("{}", human(&report));
    }
    Ok(if worst >= Level::Fail { 1 } else { 0 })
}

pub fn human(r: &Report) -> String {
    let mut s = format!(
        "Ladybird doctor {} (home {})\n",
        r.version,
        r.home.display()
    );
    let w = r.checks.iter().map(|c| c.id.len()).max().unwrap_or(8);
    for c in &r.checks {
        s.push_str(&format!(
            "  {:<4}  {:<w$}  {}\n",
            c.level.tag(),
            c.id,
            c.summary
        ));
        if let Some(f) = &c.fix {
            s.push_str(&format!("        {:<w$}  fix: {f}\n", ""));
        }
    }
    if !r.crashes.is_empty() {
        s.push_str(&format!(
            "\nCrash reports ({}, local only, never sent):\n",
            r.crashes.len()
        ));
        for c in r.crashes.iter().take(5) {
            s.push_str(&format!(
                "  {}  {}  {}\n    {}\n",
                c.time,
                c.program,
                c.panic,
                c.path.display()
            ));
        }
        if r.crashes.len() > 5 {
            s.push_str(&format!("  ... and {} older\n", r.crashes.len() - 5));
        }
    }
    for f in &r.fixed {
        s.push_str(&format!("fixed: {f}\n"));
    }
    let warns = r.checks.iter().filter(|c| c.level == Level::Warn).count();
    let fails = r.checks.iter().filter(|c| c.level == Level::Fail).count();
    let safe: usize = r.checks.iter().map(|c| c.safe_fixes.len()).sum();
    s.push_str(&format!(
        "\n{fails} failure{}, {warns} warning{}.",
        if fails == 1 { "" } else { "s" },
        if warns == 1 { "" } else { "s" }
    ));
    if safe > 0 {
        s.push_str(&format!(
            " `lb doctor --fix` applies {safe} safe fix{}.",
            if safe == 1 { "" } else { "es" }
        ));
    }
    s.push('\n');
    s
}

/// Plan and apply the safe fixes. The plan is made while holding the server's lock, so no
/// server can start between the check and the fix (removing the server.json or socket it just
/// wrote); when a server holds the lock, the plan has no runtime-file removals. Nothing is
/// changed in a home owned by someone else.
pub fn fix_home(home: &Path) -> Vec<String> {
    let mut fixed = Vec::new();
    let home_check = check_home(home);
    if home_check.level == Level::Fail {
        fixed.push(format!("nothing changed: {}", home_check.summary));
        return fixed;
    }
    let guard = home.is_dir().then(|| lock_for_fix(home)).flatten();
    let running = guard.is_none() && server_lock_held(home);
    let plan = diagnose_at(home, false, running);
    for c in &plan.checks {
        for f in &c.safe_fixes {
            match apply(f) {
                Ok(msg) => fixed.push(msg),
                Err(e) => fixed.push(format!("could not fix ({e}): {f:?}")),
            }
        }
    }
    drop(guard);
    fixed
}

/// Take `ladybirdd.lock` (None: a server, or another doctor, holds it).
fn lock_for_fix(home: &Path) -> Option<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.create(true).truncate(false).write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let f = o.open(home.join("ladybirdd.lock")).ok()?;
    f.try_lock().ok().map(|()| f)
}

fn is_link(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink())
}

/// chmod that never follows a symlink: chmod(2) does, so a link planted in the home (or the
/// user's own dotfile link) would change the mode of its target outside the home.
#[cfg(unix)]
fn chmod_nofollow(path: &Path, mode: u32) -> std::io::Result<()> {
    use rustix::fs::{Mode, OFlags};
    use std::os::unix::fs::PermissionsExt;
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    match rustix::fs::open(path, flags, Mode::empty()) {
        Ok(fd) => Ok(rustix::fs::fchmod(&fd, Mode::from_raw_mode(mode as _))?),
        Err(rustix::io::Errno::NOENT) => Err(std::io::ErrorKind::NotFound.into()),
        Err(rustix::io::Errno::LOOP) => Err(std::io::Error::other("a symlink; not changed")),
        // Not openable (a socket, or no read permission): check, then chmod by path.
        Err(_) => {
            if is_link(path) {
                return Err(std::io::Error::other("a symlink; not changed"));
            }
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
        }
    }
}

/// Keep the last `SERVER_LOG_KEEP` bytes of the log in `<log>.old` and empty the log. Neither
/// file is followed if it is a symlink, and the log must be a regular file of ours.
fn trim_log(path: &Path) -> std::io::Result<String> {
    use std::io::{Read, Seek, SeekFrom, Write};
    let mut o = std::fs::OpenOptions::new();
    o.read(true).write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(
        &mut o,
        (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32,
    );
    let mut f = o.open(path)?;
    let md = f.metadata()?;
    if !md.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if md.uid() != rustix::process::getuid().as_raw() {
            return Err(std::io::Error::other("owned by another user"));
        }
    }
    let len = md.len();
    f.seek(SeekFrom::Start(len.saturating_sub(SERVER_LOG_KEEP)))?;
    let mut keep = Vec::new();
    (&mut f).take(SERVER_LOG_KEEP).read_to_end(&mut keep)?;
    let old = path.with_extension("log.old");
    // A fresh file (O_EXCL never follows a link); whatever was at the name is unlinked first.
    match std::fs::remove_file(&old) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut w = std::fs::OpenOptions::new();
    w.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut w, 0o600);
    w.open(&old)?.write_all(&keep)?;
    // The server appends (O_APPEND), so truncating in place is safe while it runs.
    f.set_len(0)?;
    Ok(format!(
        "trimmed {} ({} MiB; last {} KiB kept in {})",
        path.display(),
        len / MIB,
        SERVER_LOG_KEEP / 1024,
        old.display()
    ))
}

fn apply(f: &SafeFix) -> std::io::Result<String> {
    match f {
        SafeFix::Chmod { path, mode } => {
            #[cfg(unix)]
            match chmod_nofollow(path, *mode) {
                // Removed by an earlier fix in the same run (a stale file).
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    return Ok(format!("{} is gone", path.display()));
                }
                r => r?,
            }
            #[cfg(not(unix))]
            let _ = mode;
            Ok(format!("chmod {mode:o} {}", path.display()))
        }
        SafeFix::Remove { path } => {
            std::fs::remove_file(path)?;
            Ok(format!("removed {}", path.display()))
        }
        SafeFix::TrimLog { path } => trim_log(path),
    }
}

/// Run every check.
pub fn diagnose(home: &Path, probe: bool) -> Report {
    diagnose_at(home, probe, server_lock_held(home))
}

fn diagnose_at(home: &Path, probe: bool, running: bool) -> Report {
    let mut checks = Vec::new();
    checks.push(check_home(home));
    let info = check_server(home, running, &mut checks);
    checks.push(check_version(info.as_ref()));
    checks.push(check_permissions(home));
    checks.push(check_tls(home));
    checks.push(check_known_servers(home));
    checks.push(check_journal(home));
    checks.push(check_login_shell());
    checks.extend(check_shell_integration(home));
    let (gpu, fonts) = if probe {
        run_probe(home)
    } else {
        (
            Check::new("gpu", Level::Skip, "skipped (--no-probe)"),
            Check::new("fonts", Level::Skip, "skipped (--no-probe)"),
        )
    };
    checks.push(fonts);
    checks.push(gpu);
    checks.push(check_disk(home));
    checks.push(check_locks(home, running));
    checks.push(check_logs(home));
    let crashes = list_crashes(home);
    checks.push(check_crashes(home, &crashes));
    Report {
        home: home.to_path_buf(),
        version: lb_proto::VERSION.into(),
        checks,
        crashes,
        fixed: Vec::new(),
    }
}

// ---------- helpers ----------

fn human_bytes(n: u64) -> String {
    if n >= 1 << 30 {
        format!("{:.1} GiB", n as f64 / (1u64 << 30) as f64)
    } else if n >= MIB {
        format!("{:.1} MiB", n as f64 / MIB as f64)
    } else if n >= 1024 {
        format!("{:.1} KiB", n as f64 / 1024.0)
    } else {
        format!("{n} B")
    }
}

/// Is the server's single-instance lock held (a live ladybirdd for this home)?
fn server_lock_held(home: &Path) -> bool {
    let Ok(f) = std::fs::OpenOptions::new()
        .write(true)
        .open(home.join("ladybirdd.lock"))
    else {
        return false;
    };
    match f.try_lock() {
        Ok(()) => {
            let _ = f.unlock();
            false
        }
        Err(_) => true,
    }
}

#[cfg(unix)]
fn pid_alive(pid: u32) -> bool {
    match rustix::process::Pid::from_raw(pid as i32) {
        Some(p) => match rustix::process::test_kill_process(p) {
            Ok(()) => true,
            Err(e) => e == rustix::io::Errno::PERM,
        },
        None => false,
    }
}

#[cfg(not(unix))]
fn pid_alive(_pid: u32) -> bool {
    true
}

fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

// ---------- checks ----------

fn check_home(home: &Path) -> Check {
    if !home.is_dir() {
        return Check::new(
            "home",
            Level::Info,
            format!(
                "{} does not exist yet (created on first start)",
                home.display()
            ),
        );
    }
    let mut c = Check::new("home", Level::Ok, format!("{}", home.display()));
    // The home itself may be a symlink to the real directory: judge (and fix) the target.
    #[cfg(unix)]
    if let Ok(md) = std::fs::metadata(home) {
        use std::os::unix::fs::MetadataExt;
        let me = rustix::process::getuid().as_raw();
        if md.uid() != me {
            c.level = Level::Fail;
            c.summary = format!(
                "{} is owned by uid {}, not you (uid {me}): its owner controls every file in it",
                home.display(),
                md.uid()
            );
            return c
                .fix("point LADYBIRD_HOME at a directory you own, e.g. the default ~/.ladybird");
        }
        let m = md.mode() & 0o777;
        if m & 0o077 != 0 {
            c.level = Level::Warn;
            c.summary = format!("{} is {m:03o}; others can list it", home.display());
            c = c.fix(format!("chmod 700 {}", home.display()));
            c.safe_fixes.push(SafeFix::Chmod {
                path: std::fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf()),
                mode: 0o700,
            });
        }
    }
    c
}

fn check_server(home: &Path, running: bool, out: &mut Vec<Check>) -> Option<Value> {
    let sf = home::read_server_file(home);
    let sock = home.join("ladybird.sock");
    if !running {
        let mut c = Check::new(
            "server",
            Level::Info,
            "not running (lb starts it on demand)",
        );
        if let Some(sf) = &sf {
            c.level = Level::Warn;
            c.summary = format!(
                "not running, but server.json is left over (pid {}, {})",
                sf.pid,
                if pid_alive(sf.pid) {
                    "pid reused by another process"
                } else {
                    "dead"
                }
            );
            c = c.fix("remove the stale server.json (lb doctor --fix)");
            c.safe_fixes.push(SafeFix::Remove {
                path: home.join("server.json"),
            });
        }
        #[cfg(unix)]
        if std::fs::symlink_metadata(&sock).is_ok() {
            c.level = Level::Warn;
            c.summary.push_str("; stale ladybird.sock");
            c.safe_fixes.push(SafeFix::Remove { path: sock });
            if c.fix.is_none() {
                c = c.fix("remove the stale socket (lb doctor --fix)");
            }
        }
        out.push(c);
        return None;
    }
    let conn = home::try_connect_local(home);
    let Some(mut conn) = conn else {
        out.push(
            Check::new(
                "server",
                Level::Fail,
                format!(
                    "ladybirdd holds the lock but its socket {} does not accept connections",
                    sock.display()
                ),
            )
            .fix(match &sf {
                Some(sf) => format!("kill {} (state is kept), then run any lb command", sf.pid),
                None => "stop the stuck ladybirdd process (state is kept)".into(),
            }),
        );
        return None;
    };
    let _ = conn.set_read_timeout(Some(Duration::from_secs(3)));
    match call(&mut conn, "server.info") {
        Ok(info) => {
            let summary = format!(
                "running: pid {}, version {}, up {}",
                info["pid"],
                info["version"].as_str().unwrap_or("?"),
                uptime(info["uptime_s"].as_u64().unwrap_or(0))
            );
            out.push(Check::new("server", Level::Ok, summary));
            Some(info)
        }
        Err(e) => {
            out.push(
                Check::new(
                    "server",
                    Level::Fail,
                    format!("connected but server.info failed: {e:#}"),
                )
                .fix("restart it: lb server stop; lb server start"),
            );
            None
        }
    }
}

fn call(conn: &mut Conn, method: &str) -> Result<Value> {
    conn.call(method, json!({}))
}

fn uptime(s: u64) -> String {
    if s >= 86_400 {
        format!("{}d {}h", s / 86_400, s % 86_400 / 3600)
    } else if s >= 3600 {
        format!("{}h {}m", s / 3600, s % 3600 / 60)
    } else {
        format!("{}m {}s", s / 60, s % 60)
    }
}

fn check_version(info: Option<&Value>) -> Check {
    let mine = lb_proto::VERSION;
    let bin = home::find_sibling("ladybirdd");
    let installed = Command::new(&bin)
        .arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .trim()
                .trim_start_matches("ladybirdd ")
                .to_string()
        });
    let running = info.and_then(|i| i["version"].as_str().map(String::from));
    match (installed, running) {
        (None, _) => Check::new(
            "version",
            Level::Fail,
            format!("lb {mine}, but ladybirdd was not found ({})", bin.display()),
        )
        .fix("install ladybirdd next to lb or on PATH"),
        (Some(i), _) if i != mine => Check::new(
            "version",
            Level::Warn,
            format!("lb {mine} but {} is {i}", bin.display()),
        )
        .fix("reinstall so lb and ladybirdd come from the same release"),
        (Some(_), Some(r)) if r != mine => Check::new(
            "version",
            Level::Warn,
            format!("lb {mine} but the running server is {r} (started before an upgrade)"),
        )
        .fix("lb server stop (sessions are kept); the next lb command starts the new one"),
        (Some(_), _) => Check::new("version", Level::Ok, format!("lb and ladybirdd {mine}")),
    }
}

fn check_permissions(home: &Path) -> Check {
    #[cfg(not(unix))]
    {
        let _ = home;
        Check::new(
            "permissions",
            Level::Skip,
            "profile directory ACLs apply on this OS",
        )
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let uid = rustix::process::getuid().as_raw();
        // Every file in the home (state, journal, logs, tokens, history...) except the empty
        // lock files, plus the private subdirectories' contents.
        let mut files: Vec<PathBuf> = std::fs::read_dir(home)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.path())
                    .filter(|p| !p.is_dir())
                    .filter(|p| p.extension().is_none_or(|x| x != "lock"))
                    .collect()
            })
            .unwrap_or_default();
        for d in ["tls", "logs", "crashes", "scrollback"] {
            // A symlinked subdirectory points outside the home: leave its contents alone.
            if is_link(&home.join(d)) {
                continue;
            }
            if let Ok(rd) = std::fs::read_dir(home.join(d)) {
                files.extend(rd.flatten().map(|e| e.path()));
            }
        }
        let dirs: Vec<PathBuf> = ["tls", "logs", "crashes", "scrollback", "uploads", "shell"]
            .iter()
            .map(|d| home.join(d))
            .collect();
        let mut c = Check::new("permissions", Level::Ok, "private (files 0600, dirs 0700)");
        let mut bad = Vec::new();
        let mut foreign = Vec::new();
        for (p, want) in files
            .iter()
            .map(|p| (p, 0o600))
            .chain(dirs.iter().map(|p| (p, 0o700)))
        {
            let Ok(md) = std::fs::symlink_metadata(p) else {
                continue;
            };
            // A symlink's own mode means nothing, and chmod would follow it out of the home.
            if md.file_type().is_symlink() {
                continue;
            }
            if md.uid() != uid {
                foreign.push(p.display().to_string());
                continue;
            }
            let m = md.mode() & 0o777;
            if m & 0o077 != 0 {
                bad.push(format!("{} is {m:03o}", p.display()));
                c.safe_fixes.push(SafeFix::Chmod {
                    path: p.clone(),
                    mode: want,
                });
            }
        }
        if !foreign.is_empty() {
            c.level = Level::Fail;
            c.summary = format!(
                "owned by another user: {}",
                foreign
                    .iter()
                    .take(3)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            c = c.fix(format!(
                "sudo chown -R $(id -un) {} (was it used with sudo?)",
                home.display()
            ));
        } else if !bad.is_empty() {
            c.level = Level::Warn;
            c.summary = format!(
                "{} readable by others: {}{}",
                bad.len(),
                bad.iter().take(3).cloned().collect::<Vec<_>>().join(", "),
                if bad.len() > 3 { ", ..." } else { "" }
            );
            c = c.fix("chmod 600 files / 700 dirs (lb doctor --fix)");
        }
        c
    }
}

fn pem_der(pem: &str) -> Option<Vec<u8>> {
    let start = pem.find("-----BEGIN CERTIFICATE-----")? + "-----BEGIN CERTIFICATE-----".len();
    let end = pem[start..].find("-----END CERTIFICATE-----")? + start;
    let b64: String = pem[start..end]
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    base64::engine::general_purpose::STANDARD.decode(b64).ok()
}

fn check_tls(home: &Path) -> Check {
    let dir = home.join("tls");
    let cert = dir.join("cert.pem");
    let key = dir.join("key.pem");
    if !cert.exists() && !key.exists() {
        return Check::new(
            "tls",
            Level::Info,
            "no certificate (only made when the server listens beyond loopback or with --tls)",
        );
    }
    let Some(der) = std::fs::read_to_string(&cert)
        .ok()
        .and_then(|p| pem_der(&p))
    else {
        return Check::new(
            "tls",
            Level::Warn,
            format!("{} is missing or unreadable", cert.display()),
        )
        .fix(format!(
            "remove {} so the server makes a new certificate (remote clients must re-trust it)",
            dir.display()
        ));
    };
    let fp = lb_remote::pin::fingerprint(&der);
    if !key.exists() {
        return Check::new("tls", Level::Warn, "certificate without its key").fix(format!(
            "remove {} so the server makes a new pair (remote clients must re-trust it)",
            dir.display()
        ));
    }
    if let Some(sf) = home::read_server_file(home)
        && sf.tls
        && sf.fingerprint.as_deref().is_some_and(|f| f != fp)
    {
        return Check::new(
            "tls",
            Level::Warn,
            "the running server serves a different certificate than tls/cert.pem",
        )
        .fix("restart the server: lb server stop; lb server start --tls");
    }
    Check::new(
        "tls",
        Level::Ok,
        format!("certificate {}", lb_remote::pin::short(&fp)),
    )
}

fn check_known_servers(home: &Path) -> Check {
    let p = home.join(lb_remote::pin::KNOWN_FILE);
    let known = match lb_remote::pin::KnownServers::load(home) {
        Ok(k) => k,
        Err(e) => {
            return Check::new("known_servers", Level::Fail, format!("{e:#}")).fix(format!(
                "repair {} by hand, or remove it (each wss:// server is then trusted again on first use)",
                p.display()
            ));
        }
    };
    let entries: Vec<_> = known.list().collect();
    let bad: Vec<&String> = entries
        .iter()
        .filter(|(_, k)| lb_remote::pin::normalize(&k.fingerprint).is_none())
        .map(|(h, _)| *h)
        .collect();
    let mut c = if !bad.is_empty() {
        Check::new(
            "known_servers",
            Level::Warn,
            format!("malformed fingerprint for {}", bad[0]),
        )
        .fix(format!("lb known forget {}", bad[0]))
    } else {
        Check::new(
            "known_servers",
            Level::Ok,
            format!("{} pinned server(s)", entries.len()),
        )
    };
    match lb_remote::registry::Registry::load(home) {
        Ok(r) => {
            if c.level == Level::Ok {
                c.summary
                    .push_str(&format!(", {} registered (servers.json)", r.servers.len()));
            }
        }
        Err(e) => {
            c.level = Level::Fail;
            c.summary = format!("servers.json: {e:#}");
            c.fix = Some("repair servers.json, or re-add servers with lb connect".into());
        }
    }
    c
}

fn check_journal(home: &Path) -> Check {
    let snap = home.join("state.json");
    let Ok(raw) = std::fs::read(&snap) else {
        return Check::new("state", Level::Info, "no saved state yet");
    };
    let Ok(v) = serde_json::from_slice::<Value>(&raw) else {
        return Check::new(
            "state",
            Level::Fail,
            "state.json is not valid JSON; the server will move it aside and start empty",
        )
        .fix("restore it from a backup, or let the server rename it to state.json.bad");
    };
    let generation = v["journal_gen"].as_u64().unwrap_or(0);
    let sessions = v["sessions"].as_array().map_or(0, Vec::len);
    let panes = v["panes"].as_object().map_or(0, |o| o.len());
    let mut c = Check::new(
        "state",
        Level::Ok,
        format!("{sessions} session(s), {panes} pane(s), snapshot generation {generation}"),
    );
    match std::fs::read(home.join("state.journal")) {
        Ok(j) => match lb_proto::wal::parse_header(&j) {
            None => {
                c.level = Level::Warn;
                c.summary
                    .push_str("; state.journal has a bad header and will be ignored");
            }
            Some(g) if g != generation => {
                c.summary.push_str(&format!(
                    "; journal generation {g} is stale (interrupted compaction) and ignored"
                ));
            }
            Some(_) => {
                let (recs, stop, _) = lb_proto::wal::split_records(&j[lb_proto::wal::HEADER_LEN..]);
                c.summary.push_str(&format!(
                    "; journal {} record(s), {}",
                    recs.len(),
                    human_bytes(j.len() as u64)
                ));
                match stop {
                    lb_proto::wal::Stop::End => {}
                    lb_proto::wal::Stop::Torn => {
                        c.level = Level::Info;
                        c.summary.push_str(
                            ", torn tail from a crash (unacknowledged; dropped on next start)",
                        );
                    }
                    lb_proto::wal::Stop::Bad => {
                        c.level = Level::Warn;
                        c.summary.push_str(
                            ", a corrupt record: replay stops there (later changes are lost)",
                        );
                        c.fix = Some("check the disk (Disk Utility / fsck); the next clean shutdown rewrites the snapshot".into());
                    }
                }
            }
        },
        Err(_) if generation > 0 => {
            c.summary.push_str("; no journal (fine after a clean stop)");
        }
        Err(_) => {}
    }
    if home.join("state.json.bad").exists() {
        c.level = c.level.max(Level::Warn);
        c.summary
            .push_str("; state.json.bad exists (an unreadable snapshot was set aside)");
        c.fix.get_or_insert_with(|| {
            format!(
                "inspect {} and remove it when done",
                home.join("state.json.bad").display()
            )
        });
    }
    c
}

fn check_login_shell() -> Check {
    let Some(sh) = std::env::var_os("SHELL").filter(|s| !s.is_empty()) else {
        return Check::new(
            "shell",
            Level::Warn,
            "$SHELL is not set; panes start /bin/sh",
        )
        .fix("set SHELL, or settings.shell in init.lua");
    };
    let p = PathBuf::from(&sh);
    if !p.is_file() {
        return Check::new(
            "shell",
            Level::Fail,
            format!("$SHELL={} does not exist", p.display()),
        )
        .fix("chsh -s /bin/zsh (or set settings.shell in init.lua)");
    }
    let name = p
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if matches!(name.as_str(), "zsh" | "bash" | "fish") {
        Check::new(
            "shell",
            Level::Ok,
            format!("$SHELL={} (integration supported)", p.display()),
        )
    } else {
        Check::new(
            "shell",
            Level::Warn,
            format!(
                "$SHELL={}: no shell integration (command blocks, cwd tracking)",
                p.display()
            ),
        )
        .fix("use zsh, bash or fish, or emit OSC 133/OSC 7 from your prompt")
    }
}

fn check_shell_integration(home: &Path) -> Vec<Check> {
    let files = [
        ("zsh", "shell/zsh/.zshenv"),
        ("bash", "shell/bash/ladybird.bash"),
        ("fish", "shell/fish/fish/vendor_conf.d/ladybird.fish"),
    ];
    let mut out = Vec::new();
    for (sh, f) in files {
        let id = format!("shell.{sh}");
        let Some(bin) = which(sh) else {
            out.push(Check::new(id, Level::Skip, format!("{sh} not installed")));
            continue;
        };
        let p = home.join(f);
        if p.is_file() {
            out.push(Check::new(
                id,
                Level::Ok,
                format!("integration installed ({})", bin.display()),
            ));
        } else if home.join("shell").is_dir() {
            out.push(
                Check::new(
                    id,
                    Level::Warn,
                    format!("integration file missing: {}", p.display()),
                )
                .fix("restart the server; it rewrites the integration files on start"),
            );
        } else {
            out.push(Check::new(
                id,
                Level::Info,
                "integration is installed on the first server start",
            ));
        }
    }
    out
}

/// Fonts and GPU through `lb-probe` (headless; a separate binary so `lb` stays small).
fn run_probe(home: &Path) -> (Check, Check) {
    let (cfg, _) = lb_config::Config::load(home);
    let mut fams = vec![cfg.font.family.clone()];
    if let Some(Value::Array(a)) = cfg.setting("font_fallback") {
        fams.extend(a.iter().filter_map(|v| v.as_str().map(String::from)));
    }
    let bin = home::find_sibling("lb-probe");
    let mut cmd = Command::new(&bin);
    for f in &fams {
        cmd.arg("--font").arg(f);
    }
    let out = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .and_then(|c| wait_timeout(c, Duration::from_secs(20)));
    let v: Option<Value> = out
        .ok()
        .flatten()
        .and_then(|o| serde_json::from_slice(&o).ok());
    let Some(v) = v else {
        let why = format!("lb-probe not found or failed ({})", bin.display());
        return (
            Check::new("gpu", Level::Skip, why.clone()).fix("install lb-probe next to lb"),
            Check::new("fonts", Level::Skip, why),
        );
    };
    let g = &v["gpu"];
    let gpu = if g["ok"] == true {
        Check::new(
            "gpu",
            Level::Ok,
            format!(
                "{} ({}, {})",
                g["name"].as_str().unwrap_or("?"),
                g["backend"].as_str().unwrap_or("?"),
                g["device_type"].as_str().unwrap_or("?")
            ),
        )
    } else {
        Check::new(
            "gpu",
            Level::Fail,
            format!(
                "no GPU adapter: {}",
                g["error"].as_str().unwrap_or("unknown error")
            ),
        )
        .fix(if cfg!(target_os = "macos") {
            "Metal is required; check System Information > Graphics"
        } else {
            "install Vulkan or OpenGL drivers (mesa-vulkan-drivers / libgl1), or set WGPU_BACKEND=gl"
        })
    };
    let missing: Vec<String> = fams
        .iter()
        .filter(|f| v["fonts"]["families"][f.as_str()] != true)
        .cloned()
        .collect();
    let fonts = if missing.is_empty() {
        Check::new(
            "fonts",
            Level::Ok,
            format!(
                "{} found ({} monospace faces installed)",
                fams.join(", "),
                v["fonts"]["monospace_faces"]
            ),
        )
    } else if missing.first() == Some(&cfg.font.family) {
        Check::new(
            "fonts",
            Level::Warn,
            format!(
                "font \"{}\" is not installed; the GUI falls back to Menlo",
                missing[0]
            ),
        )
        .fix("install it, or pick another with lb config set font.family \"<name>\"")
    } else {
        Check::new(
            "fonts",
            Level::Info,
            format!("fallback font(s) not installed: {}", missing.join(", ")),
        )
        .fix("install them or remove them from font_fallback")
    };
    (gpu, fonts)
}

fn wait_timeout(mut c: std::process::Child, t: Duration) -> std::io::Result<Option<Vec<u8>>> {
    use std::io::Read;
    let mut stdout = c.stdout.take();
    let start = std::time::Instant::now();
    loop {
        if let Some(st) = c.try_wait()? {
            let mut buf = Vec::new();
            if let Some(s) = stdout.as_mut() {
                s.read_to_end(&mut buf)?;
            }
            return Ok(st.success().then_some(buf));
        }
        if start.elapsed() > t {
            let _ = c.kill();
            let _ = c.wait();
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn dir_size(p: &Path) -> u64 {
    let Ok(md) = std::fs::symlink_metadata(p) else {
        return 0;
    };
    if !md.is_dir() {
        return md.len();
    }
    std::fs::read_dir(p)
        .map(|rd| rd.flatten().map(|e| dir_size(&e.path())).sum())
        .unwrap_or(0)
}

fn check_disk(home: &Path) -> Check {
    if !home.is_dir() {
        return Check::new("disk", Level::Skip, "no home yet");
    }
    let total = dir_size(home);
    let mut parts: Vec<(String, u64)> = std::fs::read_dir(home)
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.path().is_dir())
                .map(|e| {
                    (
                        e.file_name().to_string_lossy().into_owned(),
                        dir_size(&e.path()),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    parts.sort_by_key(|p| std::cmp::Reverse(p.1));
    let top: Vec<String> = parts
        .iter()
        .take(3)
        .filter(|(_, n)| *n > 0)
        .map(|(d, n)| format!("{d}/ {}", human_bytes(*n)))
        .collect();
    let mut c = Check::new(
        "disk",
        Level::Ok,
        format!(
            "{} used{}",
            human_bytes(total),
            if top.is_empty() {
                String::new()
            } else {
                format!(" ({})", top.join(", "))
            }
        ),
    );
    if total > HOME_WARN {
        c.level = Level::Warn;
        c = c.fix(format!(
            "large: clear old files in {}/uploads, or close panes you no longer need (scrollback)",
            home.display()
        ));
    }
    #[cfg(unix)]
    if let Ok(st) = rustix::fs::statvfs(home) {
        let free = st.f_bavail.saturating_mul(st.f_frsize);
        c.summary
            .push_str(&format!("; {} free on the volume", human_bytes(free)));
        if free < FREE_WARN {
            c.level = Level::Warn;
            c.fix = Some(
                "free disk space: the journal and scrollback stop saving when the disk is full"
                    .into(),
            );
        }
    }
    c
}

/// Leftover `write_atomic` temp files: `.<name>.tmp<pid>.<seq>`.
fn stale_temps(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    rd.flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let rest = name.strip_prefix('.')?;
            let (_, tail) = rest.split_once(".tmp")?;
            let pid: u32 = tail.split('.').next()?.parse().ok()?;
            // A live writer (the server, or an `lb` saving known_servers.json) may be mid-write.
            let live = pid_alive(pid);
            (!live).then(|| e.path())
        })
        .collect()
}

fn check_locks(home: &Path, running: bool) -> Check {
    let mut temps = Vec::new();
    for d in [
        home.to_path_buf(),
        home.join("tls"),
        home.join("scrollback"),
    ] {
        if is_link(&d) {
            continue;
        }
        temps.extend(stale_temps(&d));
    }
    let mut c = Check::new(
        "locks",
        Level::Ok,
        if running {
            "ladybirdd.lock held by the running server"
        } else {
            "no stale locks"
        },
    );
    if let Ok(f) = std::fs::OpenOptions::new()
        .write(true)
        .open(home.join("known_servers.lock"))
        && f.try_lock().is_err()
    {
        c.level = Level::Info;
        c.summary
            .push_str("; known_servers.lock is held (an lb connect in progress?)");
    }
    if !temps.is_empty() {
        c.level = Level::Warn;
        c.summary = format!(
            "{} leftover temp file(s) from an interrupted write, e.g. {}",
            temps.len(),
            temps[0].display()
        );
        c = c.fix("remove them (lb doctor --fix)");
        c.safe_fixes
            .extend(temps.into_iter().map(|path| SafeFix::Remove { path }));
    }
    c
}

fn check_logs(home: &Path) -> Check {
    let logs = home.join("logs");
    let mut rotating = 0u64;
    let mut n = 0;
    if let Ok(rd) = std::fs::read_dir(&logs) {
        for e in rd.flatten() {
            if e.file_name().to_string_lossy().starts_with("ladybirdd.log") {
                rotating += e.metadata().map(|m| m.len()).unwrap_or(0);
                n += 1;
            }
        }
    }
    let server_log = home.join("server.log");
    // Not followed: a symlinked server.log is not ours to trim.
    let slen = std::fs::symlink_metadata(&server_log)
        .ok()
        .filter(|m| m.is_file())
        .map(|m| m.len())
        .unwrap_or(0);
    let mut c = Check::new(
        "logs",
        Level::Ok,
        format!(
            "logs/ladybirdd.log: {n} file(s), {} (rotated at 1 MiB x 5); server.log {}",
            human_bytes(rotating),
            human_bytes(slen)
        ),
    );
    if slen > SERVER_LOG_WARN {
        c.level = Level::Warn;
        c = c.fix(format!(
            "trim server.log (stderr of the server; the last {} KiB are kept in server.log.old) with lb doctor --fix",
            SERVER_LOG_KEEP / 1024
        ));
        c.safe_fixes.push(SafeFix::TrimLog { path: server_log });
    }
    c
}

fn list_crashes(home: &Path) -> Vec<Crash> {
    let Ok(rd) = std::fs::read_dir(home.join("crashes")) else {
        return Vec::new();
    };
    let mut v: Vec<Crash> = rd
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "txt"))
        .map(|e| {
            let path = e.path();
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            let field = |k: &str| {
                text.lines()
                    .find_map(|l| l.strip_prefix(k))
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default()
            };
            Crash {
                program: field("program:"),
                time: field("time:"),
                panic: {
                    let mut p = field("panic:");
                    if p.len() > 120 {
                        let mut end = 117;
                        while !p.is_char_boundary(end) {
                            end -= 1;
                        }
                        p.truncate(end);
                        p.push_str("...");
                    }
                    p
                },
                modified: e.metadata().ok().and_then(|m| m.modified().ok()),
                path,
            }
        })
        .collect();
    v.sort_by_key(|c| std::cmp::Reverse(c.modified));
    v
}

fn check_crashes(home: &Path, crashes: &[Crash]) -> Check {
    if crashes.is_empty() {
        return Check::new("crashes", Level::Ok, "no crash reports");
    }
    let week = Duration::from_secs(7 * 86_400);
    let recent = crashes
        .iter()
        .filter(|c| {
            c.modified
                .and_then(|m| m.elapsed().ok())
                .is_some_and(|age| age < week)
        })
        .count();
    let c = Check::new(
        "crashes",
        if recent > 0 { Level::Warn } else { Level::Info },
        format!(
            "{} crash report(s), {recent} in the last 7 days (newest {})",
            crashes.len(),
            crashes[0].time
        ),
    );
    c.fix(format!(
        "read them in {}; they stay local. Delete them when done",
        home.join("crashes").display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lb-doctor-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn empty_home_is_healthy_enough() {
        let h = tmp("empty");
        let r = diagnose(&h, false);
        assert!(
            r.checks
                .iter()
                .all(|c| c.level < Level::Fail || c.id == "version" || c.id == "shell"),
            "{}",
            human(&r)
        );
        assert!(human(&r).contains("Ladybird doctor"));
        let _ = std::fs::remove_dir_all(&h);
    }

    /// redteam: `--fix` never follows a symlink out of the home (chmod, log trim, temp
    /// removal) and changes nothing in a home owned by someone else.
    #[cfg(unix)]
    #[test]
    fn fix_never_follows_symlinks_out_of_home() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let h = tmp("links");
        let out = tmp("links-outside");
        std::fs::set_permissions(&h, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        // A 0644 file outside the home, linked from a name the permission check walks.
        let victim = out.join("authorized_keys");
        std::fs::write(&victim, b"ssh-ed25519 AAAA keep\n").unwrap();
        std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o644)).unwrap();
        symlink(&victim, h.join("state.json")).unwrap();
        // A linked-out subdirectory with a file and a stale-temp lookalike in it.
        let sub = out.join("scroll");
        std::fs::create_dir(&sub).unwrap();
        std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(sub.join("p1.bin"), b"x").unwrap();
        std::fs::set_permissions(sub.join("p1.bin"), std::fs::Permissions::from_mode(0o644))
            .unwrap();
        std::fs::write(sub.join(".x.tmp999999.1"), b"x").unwrap();
        symlink(&sub, h.join("scrollback")).unwrap();
        // server.log: a big file of attacker text; server.log.old: a link to the victim.
        let big = vec![b'z'; (SERVER_LOG_WARN + 10) as usize];
        let big_out = out.join("big.img");
        std::fs::write(&big_out, &big).unwrap();
        symlink(&big_out, h.join("server.log")).unwrap();
        let fixed = fix_home(&h);
        assert_eq!(mode(&victim), 0o644, "{fixed:?}");
        assert_eq!(mode(&sub), 0o755, "{fixed:?}");
        assert_eq!(mode(&sub.join("p1.bin")), 0o644, "{fixed:?}");
        assert!(sub.join(".x.tmp999999.1").exists(), "{fixed:?}");
        assert_eq!(std::fs::metadata(&big_out).unwrap().len(), big.len() as u64);
        // A regular server.log with a symlinked .old: the link is replaced, not written through.
        std::fs::remove_file(h.join("server.log")).unwrap();
        std::fs::write(h.join("server.log"), &big).unwrap();
        symlink(&victim, h.join("server.log.old")).unwrap();
        let fixed = fix_home(&h);
        assert_eq!(
            std::fs::read(&victim).unwrap(),
            b"ssh-ed25519 AAAA keep\n",
            "{fixed:?}"
        );
        assert!(!is_link(&h.join("server.log.old")));
        assert_eq!(std::fs::metadata(h.join("server.log")).unwrap().len(), 0);
        assert_eq!(
            std::fs::metadata(h.join("server.log.old")).unwrap().len(),
            SERVER_LOG_KEEP
        );
        // A home reached through a symlink is judged by its target.
        let alias = out.join("alias");
        symlink(&h, &alias).unwrap();
        assert_eq!(
            diagnose(&alias, false)
                .checks
                .iter()
                .find(|c| c.id == "home")
                .unwrap()
                .level,
            Level::Ok
        );
        let _ = std::fs::remove_dir_all(&h);
        let _ = std::fs::remove_dir_all(&out);
    }

    /// redteam: a home owned by another uid (e.g. pre-created under /tmp) is a failure and
    /// --fix changes nothing in it. Root-owned / is the stand-in for "someone else's".
    #[cfg(unix)]
    #[test]
    fn foreign_home_is_refused() {
        if rustix::process::getuid().is_root() {
            return;
        }
        // check_home only: a full diagnose would size the whole disk.
        let home = check_home(Path::new("/"));
        assert_eq!(home.level, Level::Fail, "{}", home.summary);
        let fixed = fix_home(Path::new("/"));
        assert_eq!(fixed.len(), 1, "{fixed:?}");
        assert!(fixed[0].starts_with("nothing changed"), "{fixed:?}");
    }

    #[cfg(unix)]
    #[test]
    fn fixes_permissions_stale_files_and_big_logs() {
        use std::os::unix::fs::PermissionsExt;
        let h = tmp("fix");
        std::fs::set_permissions(&h, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(h.join("state.json"), b"{\"sessions\":[],\"panes\":{}}").unwrap();
        std::fs::set_permissions(h.join("state.json"), std::fs::Permissions::from_mode(0o644))
            .unwrap();
        // A server.json and socket left by a dead server (no lock held).
        std::fs::write(
            h.join("server.json"),
            br#"{"pid":999999,"port":1,"token":"x","socket":"","version":"0"}"#,
        )
        .unwrap();
        std::fs::write(h.join(".state.json.tmp999999.3"), b"x").unwrap();
        let big = vec![b'x'; (SERVER_LOG_WARN + 10) as usize];
        std::fs::write(h.join("server.log"), &big).unwrap();
        let r = diagnose(&h, false);
        let get = |r: &Report, id: &str| r.checks.iter().find(|c| c.id == id).unwrap().clone();
        assert_eq!(get(&r, "home").level, Level::Warn);
        assert_eq!(get(&r, "permissions").level, Level::Warn);
        assert_eq!(get(&r, "server").level, Level::Warn);
        assert_eq!(get(&r, "locks").level, Level::Warn);
        assert_eq!(get(&r, "logs").level, Level::Warn);
        for c in &r.checks {
            for f in &c.safe_fixes {
                apply(f).unwrap();
            }
        }
        let r = diagnose(&h, false);
        for id in ["home", "permissions", "locks", "logs"] {
            assert_eq!(get(&r, id).level, Level::Ok, "{id}: {}", human(&r));
        }
        assert_eq!(get(&r, "server").level, Level::Info);
        assert!(!h.join("server.json").exists());
        assert_eq!(std::fs::metadata(h.join("server.log")).unwrap().len(), 0);
        assert_eq!(
            std::fs::metadata(h.join("server.log.old")).unwrap().len(),
            SERVER_LOG_KEEP
        );
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn journal_and_crash_reports_are_reported() {
        let h = tmp("journal");
        std::fs::write(
            h.join("state.json"),
            br#"{"sessions":[{"id":"s1"}],"panes":{},"journal_gen":3}"#,
        )
        .unwrap();
        let mut j = lb_proto::wal::header(3).to_vec();
        lb_proto::wal::encode_record(b"{}", &mut j);
        j.extend_from_slice(&[9, 0, 0]);
        std::fs::write(h.join("state.journal"), &j).unwrap();
        let c = check_journal(&h);
        assert_eq!(c.level, Level::Info, "{}", c.summary);
        assert!(c.summary.contains("1 record"), "{}", c.summary);
        assert!(c.summary.contains("torn"), "{}", c.summary);
        std::fs::create_dir_all(h.join("crashes")).unwrap();
        std::fs::write(
            h.join("crashes/ladybirdd-1-2-0.txt"),
            "program: ladybirdd\ntime: 2026-12-23T00:00:00.000Z\npanic: boom\n",
        )
        .unwrap();
        let crashes = list_crashes(&h);
        assert_eq!(crashes.len(), 1);
        assert_eq!(crashes[0].panic, "boom");
        assert_eq!(check_crashes(&h, &crashes).level, Level::Warn);
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn pem_decodes() {
        let pem = "-----BEGIN CERTIFICATE-----\nAAEC\nAw==\n-----END CERTIFICATE-----\n";
        assert_eq!(pem_der(pem), Some(vec![0, 1, 2, 3]));
        assert_eq!(pem_der("junk"), None);
    }
}
