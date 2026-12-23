//! A small `~/.ssh/config` reader for the native SSH client (`native`).
//!
//! Supported: `Host` blocks (several patterns, `*` and `?` wildcards, `!` negation), `Match all`,
//! `Match host`/`originalhost` (other `Match` criteria never match), `Include` (with `*` in the
//! file name, relative paths under `~/.ssh`), and the keys `HostName`, `User`, `Port`,
//! `IdentityFile`, `IdentitiesOnly`, `ProxyJump` (every hop, or `none`), `ProxyCommand` (only to
//! refuse it), `UserKnownHostsFile`, `ConnectTimeout`, `ServerAliveInterval`, `LocalForward`,
//! `RemoteForward`, `ForwardAgent` and `ForwardX11` (X11 is never forwarded; agent forwarding
//! is opt-in, see docs/ssh.md).
//!
//! As in OpenSSH the first value obtained for a key wins, except `IdentityFile`,
//! `LocalForward` and `RemoteForward`, which accumulate. Tokens `%h %p %r %u %d %%` and a leading `~` are
//! expanded in paths.

use anyhow::{Result, anyhow, bail};
use std::path::{Path, PathBuf};

/// Parsed config: the lines of every block, in file order.
#[derive(Clone, Debug, Default)]
pub struct SshConfig {
    blocks: Vec<Block>,
}

#[derive(Clone, Debug)]
enum Cond {
    /// Lines before the first `Host`/`Match`, and `Match all`.
    All,
    Host(Vec<(bool, String)>),
    /// `Match host`/`originalhost` patterns (`true` = against the HostName).
    Match {
        host: Vec<(bool, String)>,
        original: Vec<(bool, String)>,
    },
    Never,
}

#[derive(Clone, Debug)]
struct Block {
    cond: Cond,
    opts: Vec<(String, Vec<String>)>,
}

/// What the config says about one destination.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HostConfig {
    /// The name the user typed (`Host` alias).
    pub alias: String,
    pub host_name: Option<String>,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub identity_files: Vec<String>,
    pub identities_only: bool,
    /// First ProxyJump hop, `[user@]host[:port]` (`none` clears it).
    pub proxy_jump: Option<String>,
    /// How many hops ProxyJump lists.
    pub proxy_jump_hops: usize,
    /// (v0.6) Every ProxyJump hop, in order (`a,b` dials a, then b through a, then the target).
    pub proxy_jumps: Vec<String>,
    pub proxy_command: Option<String>,
    pub user_known_hosts_files: Vec<String>,
    pub connect_timeout: Option<u64>,
    pub server_alive_interval: Option<u64>,
    /// `ForwardAgent yes`. Honoured only when the user also opts in (`lb ssh -A`, or
    /// `ssh.forward_agent` in servers.json); see docs/ssh.md.
    pub forward_agent: bool,
    /// Read but never honoured.
    pub forward_x11: bool,
    /// (v0.6) `LocalForward` / `RemoteForward` lines, parsed.
    pub local_forwards: Vec<ForwardSpec>,
    pub remote_forwards: Vec<ForwardSpec>,
}

/// One port forward: `[bind:]port:host:hostport` (`-L`/`-R`, or the two-argument
/// `LocalForward port host:hostport` form of ~/.ssh/config). IPv6 addresses go in brackets.
#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct ForwardSpec {
    /// Listen address. Empty means loopback (OpenSSH's default without GatewayPorts).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub bind: String,
    /// Listen port (0 for a remote forward: the server picks one).
    pub port: u16,
    pub host: String,
    pub host_port: u16,
}

/// Split `s` at `:` outside `[...]`.
fn colon_fields(s: &str) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0u32;
    for c in s.chars() {
        match c {
            '[' => depth += 1,
            ']' if depth > 0 => depth -= 1,
            ':' if depth == 0 => {
                out.push(std::mem::take(&mut cur));
                continue;
            }
            _ => {}
        }
        if c != '[' && c != ']' {
            cur.push(c);
        }
    }
    if depth != 0 {
        bail!("unbalanced [ ] in {s:?}");
    }
    out.push(cur);
    Ok(out)
}

impl ForwardSpec {
    /// `[bind:]port:host:hostport`.
    pub fn parse(s: &str) -> Result<ForwardSpec> {
        let s = s.trim();
        if s.is_empty() || s.chars().any(|c| c.is_whitespace() || c.is_control()) {
            bail!("bad forward {s:?}: use [bind:]port:host:hostport");
        }
        let f = colon_fields(s)?;
        let (bind, port, host, hp) = match f.as_slice() {
            [p, h, hp] => (String::new(), p, h, hp),
            [b, p, h, hp] => (b.clone(), p, h, hp),
            _ => bail!("bad forward {s:?}: use [bind:]port:host:hostport"),
        };
        let port: u16 = port
            .parse()
            .map_err(|_| anyhow!("bad port {port:?} in forward {s:?}"))?;
        let host_port: u16 = hp
            .parse()
            .map_err(|_| anyhow!("bad port {hp:?} in forward {s:?}"))?;
        if host.is_empty() || host.starts_with('-') || host_port == 0 {
            bail!("bad forward {s:?}: no target host or port");
        }
        let bind = match bind.as_str() {
            "localhost" => String::new(),
            _ => bind,
        };
        Ok(ForwardSpec {
            bind,
            port,
            host: host.clone(),
            host_port,
        })
    }

    /// The config-file form: `LocalForward [bind:]port host:hostport` (or one `:`-joined word).
    pub fn parse_config(args: &[String]) -> Result<ForwardSpec> {
        match args {
            [one] => ForwardSpec::parse(one),
            [a, b] => ForwardSpec::parse(&format!("{a}:{b}")),
            _ => bail!("bad forward {:?}", args.join(" ")),
        }
    }

    /// The listen address to bind (`127.0.0.1` when none was given).
    pub fn bind_addr(&self) -> &str {
        match self.bind.as_str() {
            "" => "127.0.0.1",
            "*" => "0.0.0.0",
            b => b,
        }
    }
}

impl std::fmt::Display for ForwardSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let br = |h: &str| {
            if h.contains(':') {
                format!("[{h}]")
            } else {
                h.to_string()
            }
        };
        if !self.bind.is_empty() {
            write!(f, "{}:", br(&self.bind))?;
        }
        write!(f, "{}:{}:{}", self.port, br(&self.host), self.host_port)
    }
}

/// `*` and `?` glob match (OpenSSH `match_pattern`), case-insensitive like ssh does for hosts.
///
/// Iterative with one backtrack point (the last `*`): O(pattern × text) time and no recursion,
/// so a hostile known_hosts or config line (`***…`, `*a*a*a…b`) can neither overflow the stack
/// nor take exponential time.
pub fn glob(pattern: &str, text: &str) -> bool {
    let (p, t) = (pattern.as_bytes(), text.as_bytes());
    let (mut pi, mut ti) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        match p.get(pi) {
            Some(b'*') => {
                star = Some((pi, ti));
                pi += 1;
            }
            Some(&c) if c == b'?' || c.eq_ignore_ascii_case(&t[ti]) => {
                pi += 1;
                ti += 1;
            }
            _ => match star {
                Some((sp, st)) => {
                    pi = sp + 1;
                    ti = st + 1;
                    star = Some((sp, st + 1));
                }
                None => return false,
            },
        }
    }
    p[pi.min(p.len())..].iter().all(|&c| c == b'*')
}

/// A pattern list (`a,b !c` style, already split): some positive pattern matches and no negated one.
fn list_matches(pats: &[(bool, String)], text: &str) -> bool {
    let mut hit = false;
    for (neg, p) in pats {
        if glob(p, text) {
            if *neg {
                return false;
            }
            hit = true;
        }
    }
    hit
}

fn patterns<'a>(args: impl IntoIterator<Item = &'a str>) -> Vec<(bool, String)> {
    args.into_iter()
        .flat_map(|a| a.split(','))
        .filter(|p| !p.is_empty())
        .map(|p| match p.strip_prefix('!') {
            Some(rest) => (true, rest.to_string()),
            None => (false, p.to_string()),
        })
        .collect()
}

/// Split a config line into the key and its arguments (`Key value`, `Key=value`, `"quoted args"`).
fn split_line(line: &str) -> Option<(String, Vec<String>)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let end = line
        .find(|c: char| c.is_whitespace() || c == '=')
        .unwrap_or(line.len());
    let key = line[..end].to_ascii_lowercase();
    let mut rest = line[end..].trim_start();
    if let Some(r) = rest.strip_prefix('=') {
        rest = r.trim_start();
    }
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut any = false;
    for c in rest.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            c if c.is_whitespace() && !quoted => {
                if any {
                    args.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            c => {
                cur.push(c);
                any = true;
            }
        }
    }
    if any {
        args.push(cur);
    }
    Some((key, args))
}

/// Expand a leading `~` (or `~/`) with `home`.
pub fn expand_tilde(p: &str, home: &Path) -> PathBuf {
    if p == "~" {
        home.to_path_buf()
    } else if let Some(rest) = p.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(p)
    }
}

/// The local user's home directory.
pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

/// The local user name.
pub fn local_user() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_else(|_| "root".to_string())
}

const MAX_INCLUDE_DEPTH: usize = 16;
/// Included files read in total: depth alone does not bound `Include self self` (2^16 reads).
const MAX_INCLUDE_FILES: usize = 256;

impl SshConfig {
    /// Parse config text. `Include` paths resolve against `ssh_dir` (normally `~/.ssh`).
    pub fn parse(text: &str, ssh_dir: &Path) -> SshConfig {
        let mut cfg = SshConfig {
            blocks: vec![Block {
                cond: Cond::All,
                opts: Vec::new(),
            }],
        };
        cfg.feed(text, ssh_dir, 0, &mut { MAX_INCLUDE_FILES });
        cfg
    }

    /// Read `path` (missing file: empty config).
    pub fn load(path: &Path) -> Result<SshConfig> {
        let dir = path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        match std::fs::read_to_string(path) {
            Ok(t) => Ok(SshConfig::parse(&t, &dir)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(SshConfig::default()),
            Err(e) => Err(anyhow!("reading {}: {e}", path.display())),
        }
    }

    /// `~/.ssh/config` (or `$LADYBIRD_SSH_CONFIG`, used by tests).
    pub fn load_user() -> Result<SshConfig> {
        if let Some(p) = std::env::var_os("LADYBIRD_SSH_CONFIG").filter(|p| !p.is_empty()) {
            return SshConfig::load(Path::new(&p));
        }
        match home_dir() {
            Some(h) => SshConfig::load(&h.join(".ssh").join("config")),
            None => Ok(SshConfig::default()),
        }
    }

    fn feed(&mut self, text: &str, ssh_dir: &Path, depth: usize, budget: &mut usize) {
        for line in text.lines() {
            let Some((key, args)) = split_line(line) else {
                continue;
            };
            match key.as_str() {
                "host" => self.blocks.push(Block {
                    cond: Cond::Host(patterns(args.iter().map(String::as_str))),
                    opts: Vec::new(),
                }),
                "match" => self.blocks.push(Block {
                    cond: parse_match(&args),
                    opts: Vec::new(),
                }),
                "include" if depth < MAX_INCLUDE_DEPTH => {
                    for a in &args {
                        for path in include_paths(a, ssh_dir) {
                            if *budget == 0 {
                                return;
                            }
                            *budget -= 1;
                            if let Ok(t) = std::fs::read_to_string(&path) {
                                self.feed(&t, ssh_dir, depth + 1, budget);
                            }
                        }
                    }
                }
                "include" => {}
                _ => {
                    if let Some(b) = self.blocks.last_mut() {
                        b.opts.push((key, args));
                    }
                }
            }
        }
    }

    /// The Host aliases written literally (no wildcards, no negation), for pickers.
    pub fn aliases(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for b in &self.blocks {
            if let Cond::Host(pats) = &b.cond {
                for (neg, p) in pats {
                    if !neg && !p.contains(['*', '?']) && !out.contains(p) {
                        out.push(p.clone());
                    }
                }
            }
        }
        out
    }

    /// Settings for destination `alias`.
    pub fn resolve(&self, alias: &str) -> HostConfig {
        let mut hc = HostConfig {
            alias: alias.to_string(),
            ..HostConfig::default()
        };
        let mut seen_jump = false;
        let mut seen_fa = false;
        for b in &self.blocks {
            let hit = match &b.cond {
                Cond::All => true,
                Cond::Never => false,
                Cond::Host(p) => list_matches(p, alias),
                Cond::Match { host, original } => {
                    let name = hc.host_name.as_deref().unwrap_or(alias);
                    (host.is_empty() || list_matches(host, name))
                        && (original.is_empty() || list_matches(original, alias))
                }
            };
            if !hit {
                continue;
            }
            for (key, args) in &b.opts {
                let first = args.first().map(String::as_str);
                match (key.as_str(), first) {
                    ("hostname", Some(v)) if hc.host_name.is_none() => {
                        hc.host_name = Some(v.to_string())
                    }
                    ("user", Some(v)) if hc.user.is_none() => hc.user = Some(v.to_string()),
                    ("port", Some(v)) if hc.port.is_none() => hc.port = v.parse().ok(),
                    ("identityfile", Some(v)) => {
                        if !hc.identity_files.iter().any(|f| f == v) {
                            hc.identity_files.push(v.to_string());
                        }
                    }
                    ("identitiesonly", Some(v)) => {
                        hc.identities_only = hc.identities_only || yes(v);
                    }
                    ("proxyjump", Some(v)) if !seen_jump => {
                        seen_jump = true;
                        if !v.eq_ignore_ascii_case("none") {
                            let hops: Vec<&str> = v.split(',').filter(|h| !h.is_empty()).collect();
                            hc.proxy_jump_hops = hops.len();
                            hc.proxy_jump = hops.first().map(|h| h.to_string());
                            hc.proxy_jumps = hops.iter().map(|h| h.to_string()).collect();
                        }
                    }
                    ("proxycommand", Some(_)) if hc.proxy_command.is_none() => {
                        let cmd = args.join(" ");
                        if !cmd.eq_ignore_ascii_case("none") {
                            hc.proxy_command = Some(cmd);
                        }
                    }
                    ("userknownhostsfile", Some(_)) if hc.user_known_hosts_files.is_empty() => {
                        hc.user_known_hosts_files = args
                            .iter()
                            .filter(|a| !a.eq_ignore_ascii_case("none"))
                            .cloned()
                            .collect();
                    }
                    ("connecttimeout", Some(v)) if hc.connect_timeout.is_none() => {
                        hc.connect_timeout = seconds(v)
                    }
                    ("serveraliveinterval", Some(v)) if hc.server_alive_interval.is_none() => {
                        hc.server_alive_interval = seconds(v)
                    }
                    ("forwardagent", Some(v)) if !seen_fa => {
                        seen_fa = true;
                        hc.forward_agent = yes(v);
                    }
                    ("localforward", Some(_)) => {
                        if let Ok(f) = ForwardSpec::parse_config(args)
                            && !hc.local_forwards.contains(&f)
                        {
                            hc.local_forwards.push(f);
                        }
                    }
                    ("remoteforward", Some(_)) => {
                        if let Ok(f) = ForwardSpec::parse_config(args)
                            && !hc.remote_forwards.contains(&f)
                        {
                            hc.remote_forwards.push(f);
                        }
                    }
                    ("forwardx11", Some(v)) => hc.forward_x11 = hc.forward_x11 || yes(v),
                    _ => {}
                }
            }
        }
        hc
    }
}

fn yes(v: &str) -> bool {
    v.eq_ignore_ascii_case("yes") || v.eq_ignore_ascii_case("true")
}

/// A time as OpenSSH writes them: seconds, or numbers with units (`90`, `1m30s`, `2h`).
fn seconds(v: &str) -> Option<u64> {
    let mut total = 0u64;
    let mut n: Option<u64> = None;
    for c in v.chars() {
        if let Some(d) = c.to_digit(10) {
            n = Some(n.unwrap_or(0).checked_mul(10)?.checked_add(d.into())?);
            continue;
        }
        let unit = match c.to_ascii_lowercase() {
            's' => 1,
            'm' => 60,
            'h' => 3600,
            'd' => 86_400,
            'w' => 604_800,
            _ => return None,
        };
        total = total.checked_add(n.take()?.checked_mul(unit)?)?;
    }
    match n {
        Some(n) => total.checked_add(n),
        None => (!v.is_empty()).then_some(total),
    }
}

fn parse_match(args: &[String]) -> Cond {
    let mut host = Vec::new();
    let mut original = Vec::new();
    let mut it = args.iter();
    let mut all = false;
    while let Some(a) = it.next() {
        match a.to_ascii_lowercase().as_str() {
            "all" => all = true,
            "host" => match it.next() {
                Some(v) => host.extend(patterns([v.as_str()])),
                None => return Cond::Never,
            },
            "originalhost" => match it.next() {
                Some(v) => original.extend(patterns([v.as_str()])),
                None => return Cond::Never,
            },
            // exec, user, localuser, canonical, final, ...: not evaluated, so never matched.
            _ => return Cond::Never,
        }
    }
    if all && host.is_empty() && original.is_empty() {
        Cond::All
    } else if host.is_empty() && original.is_empty() {
        Cond::Never
    } else {
        Cond::Match { host, original }
    }
}

/// Paths for one `Include` argument: `~` expanded, relative to `ssh_dir`, `*`/`?` in the file name.
fn include_paths(arg: &str, ssh_dir: &Path) -> Vec<PathBuf> {
    let home = home_dir().unwrap_or_default();
    let p = expand_tilde(arg, &home);
    let p = if p.is_absolute() { p } else { ssh_dir.join(p) };
    let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
        return Vec::new();
    };
    if !name.contains(['*', '?']) {
        return vec![p];
    }
    let Some(dir) = p.parent() else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_str().is_some_and(|n| glob(name, n)))
        .map(|e| e.path())
        .collect();
    out.sort();
    out
}

/// A destination as typed: `[user@]host[:port]`, `[user@][v6]:port` or `ssh://[user@]host[:port]`.
#[derive(Clone, Debug, PartialEq)]
pub struct Dest {
    pub user: Option<String>,
    pub host: String,
    pub port: Option<u16>,
}

impl Dest {
    pub fn parse(s: &str) -> Result<Dest> {
        let s = s.strip_prefix("ssh://").unwrap_or(s);
        let s = s.trim_end_matches('/');
        if s.is_empty()
            || s.starts_with('-')
            || s.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            bail!("bad ssh destination {s:?}");
        }
        let (user, rest) = match s.rsplit_once('@') {
            Some((u, r)) if !u.is_empty() => (Some(u.to_string()), r),
            Some(_) => bail!("bad ssh destination {s:?}: empty user"),
            None => (None, s),
        };
        let (host, port) = if let Some(r) = rest.strip_prefix('[') {
            let (h, after) = r
                .split_once(']')
                .ok_or_else(|| anyhow!("bad ssh destination {s:?}: missing ]"))?;
            let port = match after.strip_prefix(':') {
                Some(p) => Some(p.parse().map_err(|_| anyhow!("bad port in {s:?}"))?),
                None if after.is_empty() => None,
                None => bail!("bad ssh destination {s:?}"),
            };
            (h.to_string(), port)
        } else {
            match rest.split_once(':') {
                Some((h, p)) if !p.contains(':') => (
                    h.to_string(),
                    Some(p.parse().map_err(|_| anyhow!("bad port in {s:?}"))?),
                ),
                _ => (rest.to_string(), None),
            }
        };
        if host.is_empty() || host.starts_with('-') {
            bail!("bad ssh destination {s:?}: empty host");
        }
        Ok(Dest { user, host, port })
    }
}

/// Expand `%h %p %r %u %d %%` in a path-like config value.
pub fn expand_tokens(v: &str, host: &str, port: u16, ruser: &str, home: &Path) -> String {
    let mut out = String::with_capacity(v.len());
    let mut it = v.chars();
    while let Some(c) = it.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('h') => out.push_str(host),
            Some('p') => out.push_str(&port.to_string()),
            Some('r') => out.push_str(ruser),
            Some('u') => out.push_str(&local_user()),
            Some('d') => out.push_str(&home.to_string_lossy()),
            Some('%') => out.push('%'),
            Some(o) => {
                out.push('%');
                out.push(o);
            }
            None => out.push('%'),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const CFG: &str = r#"
# global defaults come first
ServerAliveInterval 30

Host dev devbox
    HostName dev.example.internal
    User alice
    Port 2222
    IdentityFile ~/.ssh/id_dev
    IdentityFile "~/.ssh/with space"

Host *.corp !bastion.corp
    ProxyJump jump@bastion.corp:2200
    User corpuser

Host bastion.corp
    IdentitiesOnly yes

Host multi
    ProxyJump a,b

Host nojump
    ProxyJump none
Host nojump
    ProxyJump later

Host proxied
    ProxyCommand nc %h %p

Host agent
    ForwardAgent yes
    ForwardX11=yes
    UserKnownHostsFile ~/.ssh/kh1 ~/.ssh/kh2
    LocalForward 8080 localhost:80
    LocalForward 0.0.0.0:8443:web:443
    RemoteForward 9000 127.0.0.1:3000
    LocalForward 8080 localhost:80

Host agent agentoff
    ForwardAgent no

Host *
    User fallback
    IdentityFile ~/.ssh/id_ed25519
    Port 22
"#;

    fn cfg() -> SshConfig {
        SshConfig::parse(CFG, Path::new("/nonexistent"))
    }

    #[test]
    fn host_block_first_value_wins() {
        let h = cfg().resolve("devbox");
        assert_eq!(h.host_name.as_deref(), Some("dev.example.internal"));
        assert_eq!(h.user.as_deref(), Some("alice"));
        assert_eq!(h.port, Some(2222));
        assert_eq!(
            h.identity_files,
            vec!["~/.ssh/id_dev", "~/.ssh/with space", "~/.ssh/id_ed25519"]
        );
        assert_eq!(h.server_alive_interval, Some(30));
        assert!(!h.identities_only);
        assert_eq!(h.proxy_jump, None);
    }

    #[test]
    fn times() {
        for (v, want) in [
            ("0", Some(0)),
            ("90", Some(90)),
            ("30s", Some(30)),
            ("1m30s", Some(90)),
            ("1M30", Some(90)),
            ("2h", Some(7200)),
            ("", None),
            ("m", None),
            ("5x", None),
            ("-1", None),
            ("none", None),
            ("99999999999999999999", None),
            ("9999999999999999999w", None),
        ] {
            assert_eq!(seconds(v), want, "{v:?}");
        }
    }

    #[test]
    fn wildcard_negation_and_fallbacks() {
        let h = cfg().resolve("build.corp");
        assert_eq!(h.proxy_jump.as_deref(), Some("jump@bastion.corp:2200"));
        assert_eq!(h.proxy_jump_hops, 1);
        assert_eq!(h.user.as_deref(), Some("corpuser"));
        assert_eq!(h.port, Some(22));
        let b = cfg().resolve("bastion.corp");
        assert_eq!(b.proxy_jump, None, "negated pattern excludes the bastion");
        assert!(b.identities_only);
        assert_eq!(b.user.as_deref(), Some("fallback"));
        let other = cfg().resolve("BUILD.CORP");
        assert_eq!(other.proxy_jump.as_deref(), Some("jump@bastion.corp:2200"));
    }

    #[test]
    fn proxy_jump_forms() {
        let m = cfg().resolve("multi");
        assert_eq!(m.proxy_jump.as_deref(), Some("a"));
        assert_eq!(m.proxy_jump_hops, 2);
        assert_eq!(m.proxy_jumps, vec!["a", "b"]);
        let n = cfg().resolve("nojump");
        assert_eq!(n.proxy_jump, None, "`none` is a first value too");
        let p = cfg().resolve("proxied");
        assert_eq!(p.proxy_command.as_deref(), Some("nc %h %p"));
    }

    #[test]
    fn forwarding_and_known_hosts_keys() {
        let a = cfg().resolve("agent");
        assert!(a.forward_agent && a.forward_x11);
        assert_eq!(a.user_known_hosts_files, vec!["~/.ssh/kh1", "~/.ssh/kh2"]);
        assert_eq!(
            a.local_forwards,
            vec![
                ForwardSpec::parse("8080:localhost:80").unwrap(),
                ForwardSpec::parse("0.0.0.0:8443:web:443").unwrap()
            ],
            "accumulated, duplicates dropped"
        );
        assert_eq!(
            a.remote_forwards,
            vec![ForwardSpec::parse("9000:127.0.0.1:3000").unwrap()]
        );
        // First value wins: a later `ForwardAgent no` does not undo it, an earlier one does.
        assert!(!cfg().resolve("agentoff").forward_agent);
    }

    #[test]
    fn forward_specs() {
        let f = ForwardSpec::parse("8080:localhost:80").unwrap();
        assert_eq!(
            (f.bind.as_str(), f.port, f.host.as_str(), f.host_port),
            ("", 8080, "localhost", 80)
        );
        assert_eq!(f.bind_addr(), "127.0.0.1");
        assert_eq!(f.to_string(), "8080:localhost:80");
        let f = ForwardSpec::parse("[::1]:2222:[fe80::1]:22").unwrap();
        assert_eq!((f.bind.as_str(), f.host.as_str()), ("::1", "fe80::1"));
        assert_eq!(f.to_string(), "[::1]:2222:[fe80::1]:22");
        assert_eq!(ForwardSpec::parse("localhost:1:h:2").unwrap().bind, "");
        assert_eq!(
            ForwardSpec::parse("*:1:h:2").unwrap().bind_addr(),
            "0.0.0.0"
        );
        assert_eq!(ForwardSpec::parse("0:h:2").unwrap().port, 0);
        for bad in [
            "",
            "80",
            "80:h",
            "x:h:80",
            "80:h:0",
            "80:h:99999",
            "80:-oProxy:1",
            "80:h :1",
            "[::1:1:h:2",
            "a:b:c:d:e",
        ] {
            assert!(ForwardSpec::parse(bad).is_err(), "{bad:?}");
        }
        let two = ["8080".to_string(), "web:80".to_string()];
        assert_eq!(ForwardSpec::parse_config(&two).unwrap().host, "web");
    }

    #[test]
    fn unknown_host_gets_only_globals() {
        let h = cfg().resolve("plain.example");
        assert_eq!(h.host_name, None);
        assert_eq!(h.user.as_deref(), Some("fallback"));
        assert_eq!(h.alias, "plain.example");
    }

    #[test]
    fn aliases_skip_patterns() {
        let a = cfg().aliases();
        assert!(a.contains(&"dev".to_string()) && a.contains(&"devbox".to_string()));
        assert!(a.contains(&"bastion.corp".to_string()));
        assert!(!a.iter().any(|x| x.contains('*')));
    }

    #[test]
    fn match_blocks() {
        let c = SshConfig::parse(
            "Host short\n HostName long.example\nMatch host long.example\n User viamatch\nMatch exec \"true\"\n Port 1\nMatch all\n Port 7\n",
            Path::new("/x"),
        );
        let h = c.resolve("short");
        assert_eq!(h.user.as_deref(), Some("viamatch"));
        assert_eq!(h.port, Some(7), "Match exec is never evaluated");
    }

    #[test]
    fn include_with_glob() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("conf.d")).unwrap();
        std::fs::write(
            d.path().join("conf.d/a.conf"),
            "Host inc\n  HostName included.example\n",
        )
        .unwrap();
        std::fs::write(d.path().join("conf.d/b.conf"), "Host inc\n  User incuser\n").unwrap();
        std::fs::write(d.path().join("conf.d/skip.txt"), "Host inc\n  Port 9\n").unwrap();
        let main = d.path().join("config");
        std::fs::write(&main, "Include conf.d/*.conf\nHost *\n  Port 2\n").unwrap();
        let h = SshConfig::load(&main).unwrap().resolve("inc");
        assert_eq!(h.host_name.as_deref(), Some("included.example"));
        assert_eq!(h.user.as_deref(), Some("incuser"));
        assert_eq!(h.port, Some(2));
        assert!(
            SshConfig::load(&d.path().join("missing"))
                .unwrap()
                .resolve("x")
                .host_name
                .is_none()
        );
    }

    #[test]
    fn line_syntax() {
        assert_eq!(
            split_line("  Port=22 "),
            Some(("port".into(), vec!["22".into()]))
        );
        assert_eq!(
            split_line("IdentityFile \"/a b/c\" d"),
            Some(("identityfile".into(), vec!["/a b/c".into(), "d".into()]))
        );
        assert_eq!(split_line("# c"), None);
        assert_eq!(split_line(""), None);
    }

    #[test]
    fn globbing() {
        assert!(glob("*.corp", "a.corp"));
        assert!(glob("h?st", "host"));
        assert!(!glob("h?st", "hoost"));
        assert!(glob("*", ""));
        assert!(!glob("a*b", "ac"));
        assert!(glob("A*B", "axxb"));
        assert!(glob("*a?c*", "zzabcz"));
        assert!(!glob("", "a"));
        assert!(glob("**", "x"));
        assert!(!glob("*x", "aaa"));
    }

    /// Regression (hardening v6): the recursive matcher overflowed the stack on a long `*` run
    /// and took exponential time on `*a*a…b`; both come from known_hosts or config lines.
    #[test]
    fn hostile_globs_are_fast_and_shallow() {
        let t0 = std::time::Instant::now();
        assert!(glob(&"*".repeat(300_000), "host"));
        let p = format!("{}b", "*a".repeat(30));
        assert!(!glob(&p, &"a".repeat(5_000)));
        assert!(t0.elapsed() < std::time::Duration::from_secs(5));
    }

    /// Regression (hardening v6): `Include self self` re-read the file 2^16 times.
    #[test]
    fn self_include_fan_out_is_bounded() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("config");
        std::fs::write(&f, "Include config config config config\nHost h\n").unwrap();
        let t0 = std::time::Instant::now();
        let text = std::fs::read_to_string(&f).unwrap();
        let cfg = SshConfig::parse(&text, d.path());
        assert!(t0.elapsed() < std::time::Duration::from_secs(5));
        assert!(cfg.blocks.len() <= 2 + MAX_INCLUDE_FILES);
    }

    #[test]
    fn destinations() {
        assert_eq!(
            Dest::parse("me@box:2200").unwrap(),
            Dest {
                user: Some("me".into()),
                host: "box".into(),
                port: Some(2200)
            }
        );
        assert_eq!(Dest::parse("box").unwrap().port, None);
        assert_eq!(Dest::parse("ssh://u@h:7/").unwrap().port, Some(7));
        let v6 = Dest::parse("[::1]:2222").unwrap();
        assert_eq!((v6.host.as_str(), v6.port), ("::1", Some(2222)));
        assert_eq!(Dest::parse("::1").unwrap().host, "::1");
        for bad in ["", "-oProxyCommand=x", "a b", "@h", "u@", "h:x", "[::1"] {
            assert!(Dest::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn tokens() {
        let home = Path::new("/home/me");
        assert_eq!(
            expand_tokens("%d/.ssh/%h-%p-%r%%", "host", 22, "root", home),
            "/home/me/.ssh/host-22-root%"
        );
        assert_eq!(
            expand_tilde("~/.ssh/x", home),
            PathBuf::from("/home/me/.ssh/x")
        );
        assert_eq!(expand_tilde("/abs", home), PathBuf::from("/abs"));
    }
}
