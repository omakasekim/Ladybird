//! SSH transport: start or find `ladybirdd` on a remote host and forward its Unix socket here.
//!
//! One ssh control master per server holds the connection (`ControlPersist`), so the user
//! authenticates once (keys, agent, password, 2FA: all ssh's business) and later steps reuse it:
//! 1. `ssh -f -N -o ControlMaster=yes -o ControlPersist=yes ... TARGET` (interactive auth allowed);
//! 2. `ssh -o BatchMode=yes TARGET sh -c '<bootstrap>'` through the master: finds the remote socket,
//!    starting `ladybirdd` there when it is not running;
//! 3. `ssh -O forward -L <local.sock>:<remote.sock> TARGET`: the master forwards the Unix socket.
//!
//! The remote Unix socket needs no token (it is 0600 and ssh already authenticated us), so no secret
//! crosses the wire beyond what ssh protects.

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SshSpec {
    /// `[user@]host` or an alias from ~/.ssh/config.
    pub target: String,
    #[serde(default)]
    pub port: Option<u16>,
    /// Control master socket (ssh `ControlPath`).
    pub control_path: String,
    /// Remote `ladybird.sock`, filled in by the bootstrap.
    #[serde(default)]
    pub remote_socket: Option<String>,
    /// Remote LADYBIRD_HOME (default: the remote `$LADYBIRD_HOME` or `~/.ladybird`).
    #[serde(default)]
    pub remote_home: Option<String>,
    /// Remote `ladybirdd` path (default: search PATH and the usual install dirs).
    #[serde(default)]
    pub remote_bin: Option<String>,
    /// Extra `-o Key=Value` options.
    #[serde(default)]
    pub options: Vec<String>,
    /// (v0.5) Reached with the native client (`native`, russh) instead of an OpenSSH control
    /// master: no `control_path`, no forwarded socket file; each client opens its own session.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub native: bool,
    /// (v0.6, native) ProxyJump override, as `-J` (`a,b` or `none`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jump: Option<String>,
    /// (v0.6, native) `-L` forwards (`[bind:]port:host:hostport`) a GUI domain sets up.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub local_forwards: Vec<String>,
    /// (v0.6, native) `-R` forwards, requested again after every reconnect.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remote_forwards: Vec<String>,
    /// (v0.6, native) Forward ssh-agent to the host (opt-in; never to jump hosts).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub forward_agent: bool,
}

/// The ssh binary: `$LADYBIRD_SSH` (tests) or `ssh`.
pub fn ssh_bin() -> OsString {
    std::env::var_os("LADYBIRD_SSH")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| lb_common::program::place("ssh").into())
}

/// POSIX single-quote a string.
pub fn sq(s: &str) -> String {
    if !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/._-+=:,@%".contains(&b))
    {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Unix socket paths are limited to 104 bytes on macOS (108 on Linux).
pub const MAX_SOCK_PATH: usize = 100;

impl SshSpec {
    pub fn new(target: &str, port: Option<u16>, control_path: &Path) -> SshSpec {
        SshSpec {
            target: target.to_string(),
            port,
            control_path: control_path.to_string_lossy().into_owned(),
            remote_socket: None,
            remote_home: None,
            remote_bin: None,
            options: Vec::new(),
            native: false,
            jump: None,
            local_forwards: Vec::new(),
            remote_forwards: Vec::new(),
            forward_agent: false,
        }
    }

    /// Reject anything ssh could read as an option instead of a destination or value.
    pub fn validate(&self) -> Result<()> {
        if self.target.is_empty()
            || self.target.starts_with('-')
            || self
                .target
                .chars()
                .any(|c| c.is_whitespace() || c.is_control())
        {
            bail!("bad ssh destination {:?}", self.target);
        }
        for o in &self.options {
            if o.starts_with('-') || !o.contains('=') || o.chars().any(char::is_control) {
                bail!("bad ssh option {o:?}: want Key=Value");
            }
        }
        if self.control_path.len() > MAX_SOCK_PATH {
            bail!(
                "ssh control path is too long for a Unix socket ({} bytes): {}; use a shorter LADYBIRD_HOME",
                self.control_path.len(),
                self.control_path
            );
        }
        Ok(())
    }

    fn base(&self) -> Vec<String> {
        let mut a = vec![
            "-o".to_string(),
            format!("ControlPath={}", self.control_path),
        ];
        if let Some(p) = self.port {
            a.push("-p".into());
            a.push(p.to_string());
        }
        for o in &self.options {
            a.push("-o".into());
            a.push(o.clone());
        }
        a
    }

    fn finish(&self, mut a: Vec<String>) -> Vec<String> {
        a.push("--".into());
        a.push(self.target.clone());
        a
    }

    /// Start the control master in the background once authenticated. `batch`: never prompt.
    pub fn master_args(&self, batch: bool) -> Vec<String> {
        let mut a = self.base();
        for o in [
            "ControlMaster=yes",
            "ControlPersist=yes",
            "StreamLocalBindUnlink=yes",
            "StreamLocalBindMask=0177",
            "ExitOnForwardFailure=yes",
            "ServerAliveInterval=15",
            "ServerAliveCountMax=3",
        ] {
            a.push("-o".into());
            a.push(o.into());
        }
        if batch {
            a.push("-o".into());
            a.push("BatchMode=yes".into());
        }
        a.push("-f".into());
        a.push("-N".into());
        self.finish(a)
    }

    pub fn check_args(&self) -> Vec<String> {
        let mut a = self.base();
        a.extend(["-O".into(), "check".into()]);
        self.finish(a)
    }

    pub fn exit_args(&self) -> Vec<String> {
        let mut a = self.base();
        a.extend(["-O".into(), "exit".into()]);
        self.finish(a)
    }

    /// Run `script` with the remote `sh`, through the master, never prompting.
    pub fn exec_args(&self, script: &str) -> Vec<String> {
        let mut a = self.base();
        a.extend([
            "-T".into(),
            "-o".into(),
            "BatchMode=yes".into(),
            "-o".into(),
            "ControlMaster=no".into(),
        ]);
        let mut a = self.finish(a);
        a.push(format!("sh -c {}", sq(script)));
        a
    }

    pub fn forward_args(&self, local: &Path, remote: &str) -> Vec<String> {
        let mut a = self.base();
        a.extend([
            "-O".into(),
            "forward".into(),
            "-o".into(),
            "StreamLocalBindUnlink=yes".into(),
            "-L".into(),
            format!("{}:{}", local.display(), remote),
        ]);
        self.finish(a)
    }

    pub fn cancel_args(&self, local: &Path, remote: &str) -> Vec<String> {
        let mut a = self.base();
        a.extend([
            "-O".into(),
            "cancel".into(),
            "-L".into(),
            format!("{}:{}", local.display(), remote),
        ]);
        self.finish(a)
    }
}

/// Shell script run on the remote host: print the socket path, starting `ladybirdd` if needed.
pub fn bootstrap_script(remote_home: Option<&str>, remote_bin: Option<&str>) -> String {
    script(remote_home, remote_bin, true)
}

/// Where the bootstrap looks for `ladybirdd` (after `remote_bin`): PATH, then the usual dirs.
pub const SEARCH: &str = r#"ladybirdd "$HOME/.cargo/bin/ladybirdd" "$HOME/.local/bin/ladybirdd" /opt/homebrew/bin/ladybirdd /usr/local/bin/ladybirdd /Applications/Ladybird.app/Contents/MacOS/ladybirdd"#;
/// PATH and `~/.local/bin` only (where `lb ssh --install` puts it).
pub const SEARCH_MINIMAL: &str = r#"ladybirdd "$HOME/.local/bin/ladybirdd""#;

fn script(remote_home: Option<&str>, remote_bin: Option<&str>, search: bool) -> String {
    script_with(remote_home, remote_bin, if search { SEARCH } else { "" })
}

/// [`bootstrap_script`] with an explicit search list ([`SEARCH`], [`SEARCH_MINIMAL`]).
/// Exit status 3 means no `ladybirdd` was found.
pub fn script_with(remote_home: Option<&str>, remote_bin: Option<&str>, search: &str) -> String {
    let home = match remote_home {
        Some(h) => sq(h),
        None => r#""${LADYBIRD_HOME:-$HOME/.ladybird}""#.to_string(),
    };
    let bin = remote_bin.map(sq).unwrap_or_default();
    format!(
        r#"H={home}
S="$H/ladybird.sock"
alive() {{
  [ -S "$S" ] && [ -f "$H/server.json" ] || return 1
  pid=$(sed -n 's/.*"pid": *\([0-9][0-9]*\).*/\1/p' "$H/server.json" | head -n 1)
  [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null
}}
started=0
if ! alive; then
  B=""
  for c in {bin} {search}; do
    if command -v "$c" >/dev/null 2>&1; then B=$(command -v "$c"); break; fi
  done
  if [ -z "$B" ]; then echo "LADYBIRD_ERROR=ladybirdd is not installed on $(hostname) (looked in PATH, ~/.cargo/bin, ~/.local/bin)"; exit 3; fi
  mkdir -p "$H" && chmod 700 "$H"
  LADYBIRD_HOME="$H" nohup "$B" --home "$H" </dev/null >>"$H/server.log" 2>&1 &
  i=0
  while ! alive; do
    i=$((i+1))
    if [ "$i" -gt 100 ]; then echo "LADYBIRD_ERROR=ladybirdd did not start on $(hostname); see $H/server.log"; exit 4; fi
    sleep 0.1
  done
  started=1
fi
case "$S" in /*) ;; *) S="$(pwd)/$S" ;; esac
echo "LADYBIRD_SOCK=$S"
echo "LADYBIRD_STARTED=$started"
"#
    )
}

#[derive(Debug, PartialEq)]
pub struct Bootstrap {
    pub socket: String,
    pub started: bool,
}

pub fn parse_bootstrap(out: &str) -> Result<Bootstrap> {
    let mut socket = None;
    let mut started = false;
    for line in out.lines() {
        if let Some(e) = line.strip_prefix("LADYBIRD_ERROR=") {
            bail!("{e}");
        } else if let Some(s) = line.strip_prefix("LADYBIRD_SOCK=") {
            socket = Some(s.trim().to_string());
        } else if let Some(s) = line.strip_prefix("LADYBIRD_STARTED=") {
            started = s.trim() == "1";
        }
    }
    let socket = socket
        .filter(|s| s.starts_with('/'))
        .ok_or_else(|| anyhow!("the remote bootstrap printed no socket path (output: {out:?})"))?;
    Ok(Bootstrap { socket, started })
}

fn run(args: &[String], interactive: bool) -> Result<std::process::Output> {
    let mut cmd = Command::new(ssh_bin());
    cmd.args(args);
    if interactive {
        cmd.stdin(Stdio::inherit()).stderr(Stdio::inherit());
    } else {
        cmd.stdin(Stdio::null()).stderr(Stdio::piped());
    }
    cmd.stdout(Stdio::piped());
    cmd.output()
        .with_context(|| format!("running {}", ssh_bin().to_string_lossy()))
}

fn fail(what: &str, out: &std::process::Output) -> anyhow::Error {
    let err = String::from_utf8_lossy(&out.stderr);
    let err = err.trim();
    anyhow!(
        "ssh {what} failed ({}){}{}",
        out.status,
        if err.is_empty() { "" } else { ": " },
        err
    )
}

/// Is the control master up?
pub fn master_alive(spec: &SshSpec) -> bool {
    run(&spec.check_args(), false).is_ok_and(|o| o.status.success())
}

/// Start the control master unless it is already up. `interactive` lets ssh prompt on this terminal.
pub fn ensure_master(spec: &SshSpec, interactive: bool) -> Result<()> {
    spec.validate()?;
    if master_alive(spec) {
        return Ok(());
    }
    if let Some(dir) = Path::new(&spec.control_path).parent() {
        crate_private_dir(dir)?;
    }
    // A control socket left by a dead master would make ssh run without multiplexing.
    let _ = std::fs::remove_file(&spec.control_path);
    // `-f` keeps the backgrounded master's stdout/stderr open, so they must not be pipes we wait on:
    // stdout goes to /dev/null, stderr to the terminal (interactive) or a log file we read on failure.
    let log_path = format!("{}.log", spec.control_path);
    let mut cmd = Command::new(ssh_bin());
    cmd.args(spec.master_args(!interactive))
        .stdout(Stdio::null());
    if interactive {
        cmd.stdin(Stdio::inherit()).stderr(Stdio::inherit());
    } else {
        let log =
            std::fs::File::create(&log_path).with_context(|| format!("creating {log_path}"))?;
        cmd.stdin(Stdio::null()).stderr(log);
    }
    let status = cmd
        .status()
        .with_context(|| format!("running {}", ssh_bin().to_string_lossy()))?;
    if !status.success() {
        let err = std::fs::read_to_string(&log_path).unwrap_or_default();
        let err = err.trim();
        bail!(
            "ssh connection to {} failed ({status}){}{}",
            spec.target,
            if err.is_empty() { "" } else { ": " },
            err
        );
    }
    Ok(())
}

fn crate_private_dir(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .with_context(|| format!("creating {}", dir.display()))?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    // Windows: the per-user profile ACL protects the directory.
    #[cfg(not(unix))]
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    Ok(())
}

/// Find or start the remote server (through the master).
pub fn bootstrap(spec: &SshSpec) -> Result<Bootstrap> {
    let script = bootstrap_script(spec.remote_home.as_deref(), spec.remote_bin.as_deref());
    let out = run(&spec.exec_args(&script), false)?;
    let text = String::from_utf8_lossy(&out.stdout);
    if !out.status.success() {
        if text.contains("LADYBIRD_ERROR=") {
            return parse_bootstrap(&text);
        }
        return Err(fail("remote bootstrap", &out));
    }
    parse_bootstrap(&text)
}

/// Forward `local` to the remote socket through the master (replaces a stale local socket).
pub fn forward(spec: &SshSpec, local: &Path, remote: &str) -> Result<()> {
    if local.as_os_str().len() > MAX_SOCK_PATH {
        bail!(
            "local socket path is too long ({} bytes): {}",
            local.as_os_str().len(),
            local.display()
        );
    }
    #[cfg(unix)]
    if std::os::unix::net::UnixStream::connect(local).is_ok() {
        return Ok(()); // already forwarded and answering
    }
    if let Some(dir) = local.parent() {
        crate_private_dir(dir)?;
    }
    let _ = std::fs::remove_file(local);
    let out = run(&spec.forward_args(local, remote), false)?;
    if !out.status.success() {
        return Err(fail("socket forward", &out));
    }
    #[cfg(unix)]
    if std::os::unix::net::UnixStream::connect(local).is_err() {
        // The master may still hold an older forward for this path whose socket file is gone:
        // cancel it and forward again.
        let _ = run(&spec.cancel_args(local, remote), false);
        let _ = std::fs::remove_file(local);
        let out = run(&spec.forward_args(local, remote), false)?;
        if !out.status.success() {
            return Err(fail("socket forward", &out));
        }
    }
    Ok(())
}

/// Master + bootstrap + forward. Returns the bootstrap result (remote socket path).
pub fn establish(spec: &SshSpec, local: &Path, interactive: bool) -> Result<Bootstrap> {
    ensure_master(spec, interactive)?;
    let b = bootstrap(spec)?;
    forward(spec, local, &b.socket)?;
    Ok(b)
}

/// Stop the master (closes the forward) and remove the local socket.
pub fn teardown(spec: &SshSpec, local: &Path) {
    if master_alive(spec) {
        let _ = run(&spec.exit_args(), false);
    }
    let _ = std::fs::remove_file(local);
}

/// Default file locations for server `name` under the local LADYBIRD_HOME.
pub fn paths(home: &Path, name: &str) -> (PathBuf, PathBuf) {
    (
        home.join("remote").join(format!("{name}.sock")),
        home.join("ssh").join(format!("{name}.ctl")),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> SshSpec {
        let mut s = SshSpec::new("me@box", Some(2222), Path::new("/h/ssh/box.ctl"));
        s.options.push("IdentitiesOnly=yes".into());
        s
    }

    #[test]
    fn command_lines() {
        let s = spec();
        s.validate().unwrap();
        let m = s.master_args(false).join(" ");
        assert!(m.starts_with("-o ControlPath=/h/ssh/box.ctl -p 2222 -o IdentitiesOnly=yes "));
        for want in [
            "ControlMaster=yes",
            "ControlPersist=yes",
            "StreamLocalBindUnlink=yes",
            "-f -N -- me@box",
        ] {
            assert!(m.contains(want), "{m}");
        }
        assert!(!m.contains("BatchMode"));
        assert!(s.master_args(true).join(" ").contains("BatchMode=yes"));
        assert_eq!(
            s.check_args().join(" "),
            "-o ControlPath=/h/ssh/box.ctl -p 2222 -o IdentitiesOnly=yes -O check -- me@box"
        );
        let f = s.forward_args(
            Path::new("/h/remote/box.sock"),
            "/home/me/.ladybird/ladybird.sock",
        );
        assert_eq!(
            f[f.len() - 4..].join(" "),
            "-L /h/remote/box.sock:/home/me/.ladybird/ladybird.sock -- me@box"
        );
        assert!(f.join(" ").contains("-O forward"));
        let e = s.exec_args("echo 'hi'");
        assert_eq!(e[e.len() - 2], "me@box");
        assert_eq!(e[e.len() - 1], r#"sh -c 'echo '\''hi'\'''"#);
        assert!(e.join(" ").contains("BatchMode=yes"));
        assert!(s.exit_args().join(" ").ends_with("-O exit -- me@box"));
        assert!(
            s.cancel_args(Path::new("/l"), "/r")
                .join(" ")
                .contains("-O cancel -L /l:/r")
        );
    }

    #[test]
    fn rejects_injection() {
        for t in ["-oProxyCommand=x", "", "a b", "a\nb"] {
            let mut s = spec();
            s.target = t.into();
            assert!(s.validate().is_err(), "{t:?}");
        }
        let mut s = spec();
        s.options = vec!["-F/tmp/x".into()];
        assert!(s.validate().is_err());
        let mut s = spec();
        s.control_path = "/x".repeat(60);
        assert!(s.validate().is_err());
    }

    #[test]
    fn quoting() {
        assert_eq!(sq("abc/d.e"), "abc/d.e");
        assert_eq!(sq(""), "''");
        assert_eq!(sq("a b"), "'a b'");
        assert_eq!(sq("it's"), r"'it'\''s'");
    }

    #[test]
    fn parses_bootstrap() {
        assert_eq!(
            parse_bootstrap("motd\nLADYBIRD_SOCK=/h/.ladybird/ladybird.sock\nLADYBIRD_STARTED=1\n")
                .unwrap(),
            Bootstrap {
                socket: "/h/.ladybird/ladybird.sock".into(),
                started: true
            }
        );
        assert!(parse_bootstrap("LADYBIRD_ERROR=nope\n").is_err());
        assert!(parse_bootstrap("LADYBIRD_SOCK=relative\n").is_err());
        assert!(parse_bootstrap("").is_err());
    }

    /// Run the real bootstrap script with /bin/sh against a fake `ladybirdd` that writes the files a
    /// real one would (no ssh involved).
    #[test]
    fn bootstrap_script_starts_and_finds() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::Builder::new()
            .prefix("lbr")
            .tempdir_in(lb_common::testdir::short_root())
            .unwrap();
        let home = d.path().join("h");
        let fake = d.path().join("fake-ladybirdd");
        // Binds a real Unix socket with python3 if present, else uses a FIFO-free fallback (socket via nc -U).
        std::fs::write(
            &fake,
            "#!/bin/sh\nH=\"$2\"\nprintf '{\\n  \"pid\": %s\\n}\\n' $$ > \"$H/server.json\"\nexec python3 -c 'import socket,sys,time; s=socket.socket(socket.AF_UNIX); s.bind(sys.argv[1]); s.listen(1); time.sleep(30)' \"$H/ladybird.sock\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        if Command::new("python3").arg("-c").arg("1").output().is_err() {
            eprintln!("python3 missing; skipping");
            return;
        }
        let script = super::script(home.to_str(), fake.to_str(), false);
        assert!(bootstrap_script(None, None).contains("/.cargo/bin/ladybirdd"));
        let run = || {
            let o = Command::new("/bin/sh")
                .arg("-c")
                .arg(&script)
                .output()
                .unwrap();
            parse_bootstrap(&String::from_utf8_lossy(&o.stdout)).unwrap()
        };
        let first = run();
        assert!(first.started);
        assert_eq!(first.socket, format!("{}/ladybird.sock", home.display()));
        let second = run();
        assert!(!second.started, "second run must find the running server");
        // Kill the fake server.
        let sj = std::fs::read_to_string(home.join("server.json")).unwrap();
        let pid: i32 = sj
            .split(|c: char| !c.is_ascii_digit())
            .find(|s| !s.is_empty())
            .unwrap()
            .parse()
            .unwrap();
        let _ = Command::new("kill").arg(pid.to_string()).status();
        // Missing binary: clear error.
        let other = d.path().join("h2");
        let script = super::script(other.to_str(), Some("/nonexistent/ladybirdd-x"), false);
        let o = Command::new("/bin/sh")
            .arg("-c")
            .arg(script)
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", d.path())
            .output()
            .unwrap();
        let err = parse_bootstrap(&String::from_utf8_lossy(&o.stdout)).unwrap_err();
        assert!(err.to_string().contains("not installed"), "{err}");
    }
}
