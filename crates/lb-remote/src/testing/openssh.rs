//! A real OpenSSH `sshd` for loopback interop tests, run unprivileged as the current user.
//!
//! What it promises:
//! - listens on `127.0.0.1` only, on a random high port, from a generated config, with host keys
//!   made for the test. It is a private process: the system's Remote Login is never touched;
//! - publickey auth only, against its own `AuthorizedKeysFile`. `PermitUserRC`,
//!   `PermitUserEnvironment`, user known_hosts and agent forwarding are off, so nothing reads or
//!   writes the real `~/.ssh` (see [`Version::agent_socket_in_home`] for the last one). Remote
//!   commands get `HOME`/`ZDOTDIR` pointing into the test directory;
//! - it is stopped by pid when the [`Sshd`] is dropped, which includes a panicking test. A small
//!   supervisor shell holds a pipe from this process and stops it even if the test runner is
//!   killed;
//! - [`find`] says why when there is no sshd, and tests then skip.

use std::io::{BufRead, BufReader, Error, ErrorKind, Result};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// Where sshd lives on macOS and on the usual Linux distributions. It insists on being started
/// by an absolute path (it re-executes itself).
const SSHD: &[&str] = &["/usr/sbin/sshd", "/usr/local/sbin/sshd", "/usr/bin/sshd"];

/// The sshd to test against, or `None` after printing why `test` is skipped.
pub fn find(test: &str) -> Option<PathBuf> {
    let found = SSHD.iter().map(PathBuf::from).find(|p| p.is_file());
    if found.is_none() {
        eprintln!(
            "SKIPPED {test}: no OpenSSH server here (looked for {})",
            SSHD.join(", ")
        );
    }
    found
}

/// `OpenSSH_X.Y`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub u32, pub u32);

impl Version {
    pub fn of(sshd: &Path) -> Result<Version> {
        // Before 9.2 `-V` is an unknown option, and the usage text names the version too.
        let out = Command::new(sshd).arg("-V").output()?;
        let text = [out.stdout, out.stderr].concat();
        Version::parse(&String::from_utf8_lossy(&text)).ok_or_else(|| {
            Error::new(
                ErrorKind::InvalidData,
                format!("{}: no OpenSSH version in -V output", sshd.display()),
            )
        })
    }

    fn parse(text: &str) -> Option<Version> {
        let rest = text.split("OpenSSH_").nth(1)?;
        let num = |s: &str| {
            let digits: String = s.chars().take_while(char::is_ascii_digit).collect();
            digits.parse::<u32>().ok()
        };
        let (major, minor) = rest.split_once('.')?;
        Some(Version(num(major)?, num(minor)?))
    }

    /// From 10.1 on, sshd creates a forwarded agent's socket in `~/.ssh/agent` of the account's
    /// real home (from the passwd entry, whatever `HOME` says) and has no option to move it.
    /// Tests must not write there, so agent forwarding stays off on those versions.
    pub fn agent_socket_in_home(self) -> bool {
        self >= Version(10, 1)
    }

    fn has_source_penalties(self) -> bool {
        self >= Version(9, 8)
    }
}

/// Key types for [`keygen`], by their `ssh-keygen -t`/`-b` arguments.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyType {
    Ed25519,
    Ecdsa256,
    Ecdsa384,
    Ecdsa521,
    Rsa3072,
}

impl KeyType {
    pub const ALL: [KeyType; 5] = [
        KeyType::Ed25519,
        KeyType::Ecdsa256,
        KeyType::Ecdsa384,
        KeyType::Ecdsa521,
        KeyType::Rsa3072,
    ];

    fn args(self) -> &'static [&'static str] {
        match self {
            KeyType::Ed25519 => &["-t", "ed25519"],
            KeyType::Ecdsa256 => &["-t", "ecdsa", "-b", "256"],
            KeyType::Ecdsa384 => &["-t", "ecdsa", "-b", "384"],
            KeyType::Ecdsa521 => &["-t", "ecdsa", "-b", "521"],
            KeyType::Rsa3072 => &["-t", "rsa", "-b", "3072"],
        }
    }

    /// The algorithm name in a public key file.
    pub fn algorithm(self) -> &'static str {
        match self {
            KeyType::Ed25519 => "ssh-ed25519",
            KeyType::Ecdsa256 => "ecdsa-sha2-nistp256",
            KeyType::Ecdsa384 => "ecdsa-sha2-nistp384",
            KeyType::Ecdsa521 => "ecdsa-sha2-nistp521",
            KeyType::Rsa3072 => "ssh-rsa",
        }
    }
}

/// How `ssh-keygen` writes the private key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyFormat {
    OpenSsh,
    /// The older `-----BEGIN RSA PRIVATE KEY-----` / `BEGIN EC PRIVATE KEY` files.
    Pem,
    Pkcs8,
}

fn run(cmd: &mut Command) -> Result<Vec<u8>> {
    let out = cmd.stdin(Stdio::null()).output()?;
    if out.status.success() {
        return Ok(out.stdout);
    }
    Err(Error::other(format!(
        "{:?} failed ({}): {}",
        cmd.get_program(),
        out.status,
        String::from_utf8_lossy(&out.stderr).trim()
    )))
}

/// Make a key pair with the real `ssh-keygen` (`path` and `path.pub`).
pub fn keygen(path: &Path, kind: KeyType, format: KeyFormat, passphrase: &str) -> Result<()> {
    let mut c = Command::new("ssh-keygen");
    c.args(["-q", "-C", "ladybird-test", "-N", passphrase])
        .args(kind.args())
        .arg("-f")
        .arg(path);
    match format {
        KeyFormat::OpenSsh => {}
        KeyFormat::Pem => {
            c.args(["-m", "PEM"]);
        }
        KeyFormat::Pkcs8 => {
            c.args(["-m", "PKCS8"]);
        }
    }
    run(&mut c).map(drop)
}

/// `ssh-keygen -p`: rewrite a private key file in the current format, same passphrase.
pub fn convert_key(path: &Path, passphrase: &str) -> Result<()> {
    run(Command::new("ssh-keygen")
        .args(["-q", "-p", "-P", passphrase, "-N", passphrase, "-f"])
        .arg(path))
    .map(drop)
}

/// The name sshd logs in: tests always log in as the user running them.
pub fn user() -> Result<String> {
    let out = run(Command::new("id").arg("-un"))?;
    Ok(String::from_utf8_lossy(&out).trim().to_string())
}

/// Every live descendant of `pid`, children before their own children. Asked of `pgrep`, not `ps`:
/// macOS starts no setuid program in a sandbox, and `scripts/gate.sh` runs the tests in one.
fn descendants(pid: u32) -> Result<Vec<u32>> {
    let mut found: Vec<u32> = Vec::new();
    let mut parents = vec![pid];
    while !parents.is_empty() {
        let list: Vec<String> = parents.iter().map(u32::to_string).collect();
        let out = Command::new("pgrep")
            .args(["-P", &list.join(",")])
            .stdin(Stdio::null())
            .output()?;
        // 1 says that there are none.
        if !matches!(out.status.code(), Some(0 | 1)) {
            return Err(Error::other(format!(
                "pgrep failed ({}): {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        parents = String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| l.trim().parse().ok())
            .filter(|p| !found.contains(p))
            .collect();
        found.extend(&parents);
    }
    Ok(found)
}

fn signal(sig: &str, pids: &[u32]) {
    if pids.is_empty() {
        return;
    }
    // Some may be gone already; that is what we want anyway.
    let _ = Command::new("kill")
        .arg(sig)
        .args(pids.iter().map(u32::to_string))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Whether `pid` is a live process.
pub fn is_running(pid: u32) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// What a test wants from its server.
#[derive(Clone, Debug)]
pub struct Options {
    /// Host keys, in the order the config lists them.
    pub host_keys: Vec<KeyType>,
    /// Contents of the server's authorized_keys (public key lines).
    pub authorized: String,
    /// Extra `sshd_config` lines. They come first, and sshd uses the first value it sees.
    pub config: Vec<String>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            host_keys: vec![KeyType::Ed25519],
            authorized: String::new(),
            config: Vec::new(),
        }
    }
}

/// The supervisor: start sshd, print its pid, and stop it when our end of stdin closes.
const SUPERVISOR: &str = r#""$1" -D -e -f "$2" </dev/null >/dev/null 2>>"$3" &
p=$!
echo "$p"
read -r _
kill "$p" 2>/dev/null
wait "$p" 2>/dev/null"#;

struct Running {
    /// The supervisor shell; its stdin pipe is what keeps sshd up.
    shell: Child,
    pid: u32,
}

/// A running (or stopped, or restarted) private sshd.
pub struct Sshd {
    bin: PathBuf,
    dir: PathBuf,
    port: u16,
    host_keys: Vec<PathBuf>,
    version: Version,
    running: Option<Running>,
}

impl Sshd {
    /// Start `bin` (from [`find`]) with its files in `dir`, which must exist and be empty.
    pub fn start(bin: &Path, dir: &Path, opts: &Options) -> Result<Sshd> {
        let version = Version::of(bin)?;
        let home = dir.join("home");
        std::fs::create_dir_all(&home)?;
        let mut host_keys = Vec::new();
        for (i, k) in opts.host_keys.iter().enumerate() {
            let path = dir.join(format!("host_{i}"));
            keygen(&path, *k, KeyFormat::OpenSsh, "")?;
            host_keys.push(path);
        }
        crate::write_private(&dir.join("authorized_keys"), opts.authorized.as_bytes())?;
        let mut s = Sshd {
            bin: bin.to_path_buf(),
            dir: dir.to_path_buf(),
            port: 0,
            host_keys,
            version,
            running: None,
        };
        // Another process can take the port between our probe and sshd's bind: try a few.
        let mut last = None;
        for _ in 0..5 {
            s.port = free_port()?;
            s.write_config(&opts.config)?;
            match s.spawn() {
                Ok(()) => return Ok(s),
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap_or_else(|| Error::other("sshd did not start")))
    }

    fn config_path(&self) -> PathBuf {
        self.dir.join("sshd_config")
    }

    fn write_config(&self, extra: &[String]) -> Result<()> {
        let home = self.home();
        let mut c = String::new();
        for l in extra {
            c.push_str(l);
            c.push('\n');
        }
        c.push_str(&format!("Port {}\nListenAddress 127.0.0.1\n", self.port));
        for k in &self.host_keys {
            c.push_str(&format!("HostKey {}\n", k.display()));
        }
        c.push_str(&format!(
            "AuthorizedKeysFile {}\n",
            self.dir.join("authorized_keys").display()
        ));
        c.push_str(&format!("SetEnv HOME={0} ZDOTDIR={0}\n", home.display()));
        c.push_str(
            "AuthenticationMethods publickey\n\
             PubkeyAuthentication yes\n\
             PasswordAuthentication no\n\
             KbdInteractiveAuthentication no\n\
             HostbasedAuthentication no\n\
             UsePAM no\n\
             IgnoreUserKnownHosts yes\n\
             PermitUserRC no\n\
             PermitUserEnvironment no\n\
             AllowAgentForwarding no\n\
             X11Forwarding no\n\
             PrintMotd no\n\
             PrintLastLog no\n\
             PidFile none\n\
             AcceptEnv LANG LC_*\n\
             LoginGraceTime 60\n\
             MaxStartups 200\n\
             LogLevel VERBOSE\n",
        );
        // The key files live under /tmp, which is world-writable (and sticky).
        c.push_str("StrictModes no\n");
        if self.version.has_source_penalties() {
            c.push_str("PerSourcePenalties no\n");
        }
        std::fs::write(self.config_path(), c)
    }

    fn spawn(&mut self) -> Result<()> {
        let log = self.dir.join("log");
        std::fs::write(&log, "")?;
        let mut shell = Command::new("/bin/sh")
            .arg("-c")
            .arg(SUPERVISOR)
            .arg("sh")
            .arg(&self.bin)
            .arg(self.config_path())
            .arg(&log)
            .env_clear()
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut line = String::new();
        if let Some(o) = shell.stdout.take() {
            BufReader::new(o).read_line(&mut line)?;
        }
        let Ok(pid) = line.trim().parse::<u32>() else {
            drop(shell.stdin.take());
            shell.wait()?;
            return Err(Error::other("the sshd supervisor printed no pid"));
        };
        self.running = Some(Running { shell, pid });
        // The log says when it listens. Probing the port would count as a connection.
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let text = self.log();
            if text.contains("Server listening on 127.0.0.1") {
                return Ok(());
            }
            if !is_running(pid) || Instant::now() >= deadline {
                self.kill();
                return Err(Error::other(format!("sshd did not start: {text}")));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn version(&self) -> Version {
        self.version
    }

    /// `HOME` of remote commands.
    pub fn home(&self) -> PathBuf {
        self.dir.join("home")
    }

    /// The listener's pid while it runs.
    pub fn pid(&self) -> Option<u32> {
        self.running.as_ref().map(|r| r.pid)
    }

    /// sshd's log since the last (re)start.
    pub fn log(&self) -> String {
        std::fs::read(self.dir.join("log"))
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default()
    }

    /// The effective configuration (`sshd -T`).
    pub fn effective_config(&self) -> Result<String> {
        let out = run(Command::new(&self.bin)
            .arg("-T")
            .arg("-f")
            .arg(self.config_path()))?;
        Ok(String::from_utf8_lossy(&out).into_owned())
    }

    /// known_hosts lines for `host` with this server's keys of type `kind`.
    pub fn known_hosts(&self, host: &str, kind: KeyType) -> Result<String> {
        let entry = crate::known_hosts::host_entry(host, self.port);
        let mut out = String::new();
        for k in &self.host_keys {
            let mut p = k.clone().into_os_string();
            p.push(".pub");
            let text = std::fs::read_to_string(PathBuf::from(p))?;
            let mut f = text.split_whitespace();
            if let (Some(algo), Some(key)) = (f.next(), f.next())
                && algo == kind.algorithm()
            {
                out.push_str(&format!("{entry} {algo} {key}\n"));
            }
        }
        if out.is_empty() {
            return Err(Error::other(format!("the server has no {kind:?} host key")));
        }
        Ok(out)
    }

    /// Replace the host keys by new ones of the same types (used from the next [`Sshd::restart`]).
    pub fn new_host_keys(&self, kinds: &[KeyType]) -> Result<()> {
        for (path, kind) in self.host_keys.iter().zip(kinds) {
            let mut p = path.clone().into_os_string();
            p.push(".pub");
            std::fs::remove_file(path)?;
            std::fs::remove_file(PathBuf::from(p))?;
            keygen(path, *kind, KeyFormat::OpenSsh, "")?;
        }
        Ok(())
    }

    /// Kill the processes serving current connections (and what runs in them), not the
    /// listener: clients see their connection drop and can connect again at once.
    pub fn kill_connections(&self) {
        if let Some(r) = &self.running {
            let found = descendants(r.pid).expect("the processes of the connections");
            signal("-KILL", &found);
        }
    }

    /// Kill sshd and everything it runs, by pid. The port stays free until [`Sshd::restart`].
    pub fn kill(&mut self) {
        let Some(mut r) = self.running.take() else {
            return;
        };
        let children = descendants(r.pid).unwrap_or_else(|e| {
            eprintln!("what sshd {} runs is not ended: {e}", r.pid);
            Vec::new()
        });
        signal("-KILL", &[r.pid]);
        signal("-KILL", &children);
        drop(r.shell.stdin.take());
        let _ = r.shell.wait();
    }

    /// Close our end of the supervisor's pipe and nothing else, as when this process dies.
    /// The supervisor then stops the listener.
    pub fn abandon(&mut self) {
        if let Some(r) = &mut self.running {
            drop(r.shell.stdin.take());
        }
    }

    /// Start again after [`Sshd::kill`]: same port, same config, the host keys on disk.
    pub fn restart(&mut self) -> Result<()> {
        self.kill();
        self.spawn()
    }
}

impl Drop for Sshd {
    fn drop(&mut self) {
        self.kill();
    }
}

fn free_port() -> Result<u16> {
    Ok(std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port())
}

/// A throwaway `ssh-agent` on a socket of our own (never the user's agent). Killed on drop.
pub struct SshAgent {
    child: Child,
    pub socket: PathBuf,
}

impl SshAgent {
    /// `socket` must not exist yet. `keys` are unencrypted private key files.
    pub fn start(socket: &Path, keys: &[&Path]) -> Result<SshAgent> {
        let home = socket.parent().unwrap_or(Path::new("/"));
        // -a: without it, ssh-agent puts its socket in ~/.ssh/agent. Newer ones also tidy old
        // sockets there on start, in $HOME: give it ours. -D: stay in the foreground.
        let child = Command::new("ssh-agent")
            .arg("-D")
            .arg("-a")
            .arg(socket)
            .env("HOME", home)
            .env_remove("SSH_AUTH_SOCK")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let agent = SshAgent {
            child,
            socket: socket.to_path_buf(),
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while !agent.socket.exists() {
            if Instant::now() >= deadline {
                return Err(Error::new(ErrorKind::TimedOut, "ssh-agent did not start"));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        for k in keys {
            run(Command::new("ssh-add")
                .arg("-q")
                .arg(k)
                .env("HOME", home)
                .env("SSH_AUTH_SOCK", &agent.socket))?;
        }
        Ok(agent)
    }
}

impl Drop for SshAgent {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
