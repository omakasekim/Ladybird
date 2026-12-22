//! A small `~/.ssh/config` reader for the native SSH client (`native`).
//!
//! Supported: `Host` blocks (several patterns, `*` and `?` wildcards, `!` negation), `Match all`,
//! `Match host`/`originalhost` (other `Match` criteria never match), `Include` (with `*` in the
//! file name, relative paths under `~/.ssh`), and the keys `HostName`, `User`, `Port`,
//! `IdentityFile`, `IdentitiesOnly`, `ProxyJump` (first hop), `ProxyCommand` (only to refuse it),
//! `UserKnownHostsFile`, `ConnectTimeout`, `ServerAliveInterval`, `ForwardAgent` and
//! `ForwardX11` (read, then ignored: the native client never forwards either).
//!
//! As in OpenSSH the first value obtained for a key wins, except `IdentityFile` and
//! `UserKnownHostsFile`, which accumulate. Tokens `%h %p %r %u %d %%` and a leading `~` are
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
    /// More than one hop was configured (only the first is used: we refuse instead).
    pub proxy_jump_hops: usize,
    pub proxy_command: Option<String>,
    pub user_known_hosts_files: Vec<String>,
    pub connect_timeout: Option<u64>,
    pub server_alive_interval: Option<u64>,
    /// Read but never honoured.
    pub forward_agent: bool,
    pub forward_x11: bool,
}

/// `*` and `?` glob match (OpenSSH `match_pattern`), case-insensitive like ssh does for hosts.
pub fn glob(pattern: &str, text: &str) -> bool {
    fn rec(p: &[u8], t: &[u8]) -> bool {
        match (p.first(), t.first()) {
            (None, None) => true,
            (Some(b'*'), _) => rec(&p[1..], t) || (!t.is_empty() && rec(p, &t[1..])),
            (Some(b'?'), Some(_)) => rec(&p[1..], &t[1..]),
            (Some(a), Some(b)) if a.eq_ignore_ascii_case(b) => rec(&p[1..], &t[1..]),
            _ => false,
        }
    }
    rec(pattern.as_bytes(), text.as_bytes())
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

impl SshConfig {
    /// Parse config text. `Include` paths resolve against `ssh_dir` (normally `~/.ssh`).
    pub fn parse(text: &str, ssh_dir: &Path) -> SshConfig {
        let mut cfg = SshConfig {
            blocks: vec![Block {
                cond: Cond::All,
                opts: Vec::new(),
            }],
        };
        cfg.feed(text, ssh_dir, 0);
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

    fn feed(&mut self, text: &str, ssh_dir: &Path, depth: usize) {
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
                            if let Ok(t) = std::fs::read_to_string(&path) {
                                self.feed(&t, ssh_dir, depth + 1);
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
                        hc.connect_timeout = v.parse().ok()
                    }
                    ("serveraliveinterval", Some(v)) if hc.server_alive_interval.is_none() => {
                        hc.server_alive_interval = v.parse().ok()
                    }
                    ("forwardagent", Some(v)) => hc.forward_agent = hc.forward_agent || yes(v),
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
