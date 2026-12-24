//! Public names of a reverse proxy (`tailscale serve`, Caddy, nginx) in front of the loopback
//! listener: docs/web.md "Behind a reverse proxy".
//!
//! The list is empty until the owner adds a name (`lb share host add`), and an empty list means
//! what it always meant: only a loopback `Host` is served. A name on it is one exact
//! `host[:port]` that browsers reach over **https**; nothing the request says about itself
//! (`X-Forwarded-*`, `Forwarded`, `Tailscale-User-*`) is ever believed. Such headers have one
//! effect, and it closes: a request that carries them and names loopback came through a proxy
//! that hides the name it was asked for, and is refused.

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// More names than anyone's proxy has; keeps the check on every request short.
pub const MAX_HOSTS: usize = 16;

const FILE: &str = "web-hosts.json";

#[derive(Serialize, Deserialize)]
struct HostFile {
    version: u32,
    hosts: Vec<String>,
}

pub struct Hosts {
    path: PathBuf,
    list: RwLock<Vec<String>>,
}

impl Hosts {
    /// Read the list. A damaged file or entry is closed, not guessed at.
    pub fn load(home: &Path) -> Hosts {
        let path = home.join(FILE);
        let mut list: Vec<String> = Vec::new();
        match std::fs::read(&path) {
            Ok(b) => match serde_json::from_slice::<HostFile>(&b) {
                Ok(f) => {
                    for h in f.hosts {
                        match parse(&h) {
                            Ok(p) if p == h && list.len() < MAX_HOSTS => {
                                if !list.contains(&p) {
                                    list.push(p);
                                }
                            }
                            _ => crate::log(&format!("{FILE}: ignored the entry {h:?}")),
                        }
                    }
                }
                Err(e) => {
                    let kept = crate::journal::set_aside(home, FILE);
                    crate::log(&format!(
                        "{FILE} is damaged ({e}), so no proxy name is allowed; kept as {}",
                        kept.as_deref().unwrap_or(FILE)
                    ));
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => crate::log(&format!("{FILE}: {e}; no proxy name is allowed")),
        }
        Hosts {
            path,
            list: RwLock::new(list),
        }
    }

    pub fn list(&self) -> Vec<String> {
        self.list.read().clone()
    }

    /// The entry a request's `Host` names, or None. Exact: no wildcards, no suffixes, and
    /// another port is another host. A missing port is https's own, 443.
    pub fn find(&self, host: Option<&str>) -> Option<String> {
        let list = self.list.read();
        if list.is_empty() {
            return None;
        }
        let h = host?.trim();
        let h = match h.strip_suffix(":443") {
            Some(n) if !n.contains(':') || n.ends_with(']') => n,
            _ => h,
        };
        list.iter().find(|x| x.eq_ignore_ascii_case(h)).cloned()
    }

    /// Add a name; returns it as stored. Adding it again is fine.
    pub fn add(&self, given: &str) -> Result<String, AddError> {
        let h = parse(given).map_err(AddError::Bad)?;
        let mut list = self.list.write();
        if list.contains(&h) {
            return Ok(h);
        }
        if list.len() >= MAX_HOSTS {
            return Err(AddError::Bad(format!(
                "at most {MAX_HOSTS} names; remove one first"
            )));
        }
        let mut new = list.clone();
        new.push(h.clone());
        self.save(&new).map_err(AddError::Io)?;
        *list = new;
        Ok(h)
    }

    /// Remove a name; None when it is not on the list. When the file cannot be written the
    /// name is off the list all the same (until a restart), and the error says so.
    pub fn remove(&self, given: &str) -> Option<(String, std::io::Result<()>)> {
        let h = parse(given).ok()?;
        let mut list = self.list.write();
        let i = list.iter().position(|x| *x == h)?;
        list.remove(i);
        let saved = self.save(&list);
        Some((h, saved))
    }

    fn save(&self, hosts: &[String]) -> std::io::Result<()> {
        let f = HostFile {
            version: 1,
            hosts: hosts.to_vec(),
        };
        let data = serde_json::to_vec_pretty(&f).map_err(std::io::Error::other)?;
        crate::server::write_atomic(&self.path, &data, 0o600)
    }
}

#[derive(Debug)]
pub enum AddError {
    Bad(String),
    Io(std::io::Error),
}

/// `name`, `name:port`, `https://name[:port][/]` → `name[:port]` as a browser writes it in `Host`
/// and `Origin`: lower case, without the port when it is 443.
pub fn parse(given: &str) -> Result<String, String> {
    let s = given.trim();
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("http://") {
        return Err(
            "the proxy must serve https: over plain http the token could be read on the way".into(),
        );
    }
    let rest = lower.strip_prefix("https://").unwrap_or(&lower);
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    if rest.contains('*') {
        return Err("wildcards are not supported: add each name".into());
    }
    if rest.contains("://") {
        return Err("only https is supported".into());
    }
    if rest.contains(['/', '?', '#', '@']) {
        return Err("give a host name only, without a path (the client needs the root)".into());
    }
    if !rest.is_ascii() {
        return Err("write the name in its ASCII form (xn--…)".into());
    }
    let (name, port) = if let Some(v6) = rest.strip_prefix('[') {
        let (ip, after) = v6.split_once(']').ok_or("unclosed '['")?;
        // Browsers write an address in its short form; so must the entry.
        let ip: std::net::Ipv6Addr = ip.parse().map_err(|_| "not an IPv6 address".to_string())?;
        let port = match after {
            "" => None,
            a => Some(a.strip_prefix(':').ok_or("junk after the address")?),
        };
        (format!("[{ip}]"), port)
    } else {
        match rest.split_once(':') {
            Some((_, p)) if p.contains(':') => {
                return Err("write an IPv6 address in brackets: [::1]:443".into());
            }
            Some((n, p)) => (n.to_string(), Some(p)),
            None => (rest.to_string(), None),
        }
    };
    let port = match port {
        None => 443,
        Some(p) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => match p.parse() {
            Ok(0u16) | Err(_) => return Err(format!("bad port {p:?}")),
            Ok(n) => n,
        },
        Some(p) => return Err(format!("bad port {p:?}")),
    };
    if !name.starts_with('[') {
        check_name(&name)?;
    }
    let bare = name.trim_start_matches('[').trim_end_matches(']');
    if lb_remote::url::is_loopback_host(bare) {
        return Err("this machine's own names always work; add the proxy's public name".into());
    }
    if bare
        .parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_unspecified())
    {
        return Err("that is not a name a browser can ask for".into());
    }
    Ok(if port == 443 {
        name
    } else {
        format!("{name}:{port}")
    })
}

fn check_name(n: &str) -> Result<(), String> {
    if n.is_empty() {
        return Err("empty host name".into());
    }
    let label_ok = |l: &str| {
        (1..=63).contains(&l.len())
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    if n.len() > 253 || !n.split('.').all(label_ok) {
        return Err(format!("{n:?} is not a host name"));
    }
    // `1.2.3` or `0x7f.1`: browsers read these as addresses, so they never match as typed.
    let last = n.rsplit('.').next().unwrap_or("");
    let numeric = last.bytes().all(|b| b.is_ascii_digit())
        || last
            .strip_prefix("0x")
            .is_some_and(|h| h.bytes().all(|b| b.is_ascii_hexdigit()));
    if numeric && n.parse::<std::net::Ipv4Addr>().is_err() {
        return Err(format!("{n:?} is not a host name or an IPv4 address"));
    }
    Ok(())
}

/// Did a proxy forward this request? Only ever a reason to refuse (see the module docs): the
/// headers can be forged, but forging them gains nothing.
pub fn forwarded(headers: &[(String, String)]) -> bool {
    headers.iter().any(|(k, _)| {
        let k = k.to_ascii_lowercase();
        k.starts_with("x-forwarded-")
            || k.starts_with("tailscale-")
            || matches!(k.as_str(), "forwarded" | "via" | "x-real-ip" | "cf-ray")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_normalised_to_what_a_browser_sends() {
        for (given, want) in [
            ("mac.tail1234.ts.net", "mac.tail1234.ts.net"),
            (" https://Mac.Tail1234.TS.net/ ", "mac.tail1234.ts.net"),
            ("https://mac.ts.net:443", "mac.ts.net"),
            ("mac.ts.net:8443", "mac.ts.net:8443"),
            ("mac.ts.net:08443", "mac.ts.net:8443"),
            ("mac", "mac"),
            ("xn--9d0b.example", "xn--9d0b.example"),
            ("192.168.1.5:8443", "192.168.1.5:8443"),
            ("[FD7A:115C:0:0::1]:8443", "[fd7a:115c::1]:8443"),
        ] {
            assert_eq!(parse(given).as_deref(), Ok(want), "{given}");
        }
        for bad in [
            "",
            "https://",
            "http://mac.ts.net",
            "HTTP://mac.ts.net",
            "ws://mac.ts.net",
            "*",
            "*.ts.net",
            "mac.ts.net/app",
            "mac.ts.net#x",
            "user@mac.ts.net",
            "mac.ts.net:",
            "mac.ts.net:0",
            "mac.ts.net:99999",
            "mac.ts.net:+443",
            "mac..net",
            "mac.ts.net.",
            "-mac.net",
            "a b",
            "a\r\nb",
            "a_b.net",
            "맥.example",
            "localhost",
            "x.localhost:8443",
            "127.0.0.1",
            "127.1",
            "2130706433",
            "0x7f.1",
            "0x7f000001",
            "0.0.0.0",
            "[::1]",
            "[::ffff:127.0.0.1]",
            "[::]",
            "::1",
            "fd7a::1",
            "[fd7a::1",
            "[fd7a::1]x",
        ] {
            assert!(parse(bad).is_err(), "{bad:?} -> {:?}", parse(bad));
        }
    }

    fn temp(name: &str) -> lb_common::testdir::TestDir {
        lb_common::testdir::TestDir::new(&format!("hosts-{name}"))
    }

    #[test]
    fn the_list_is_empty_exact_and_kept() {
        let d = temp("list");
        let h = Hosts::load(&d);
        assert!(h.find(Some("mac.ts.net")).is_none(), "closed by default");
        assert_eq!(h.add("https://Mac.ts.net").unwrap(), "mac.ts.net");
        assert_eq!(h.add("mac.ts.net:443").unwrap(), "mac.ts.net");
        assert_eq!(h.add("mac.ts.net:8443").unwrap(), "mac.ts.net:8443");
        assert!(matches!(h.add("*.ts.net"), Err(AddError::Bad(_))));
        let h = Hosts::load(&d);
        assert_eq!(h.list(), ["mac.ts.net", "mac.ts.net:8443"]);
        for ok in ["mac.ts.net", "MAC.ts.net", "mac.ts.net:443"] {
            assert_eq!(h.find(Some(ok)).as_deref(), Some("mac.ts.net"), "{ok}");
        }
        assert_eq!(
            h.find(Some("mac.ts.net:8443")).as_deref(),
            Some("mac.ts.net:8443")
        );
        for no in [
            None,
            Some(""),
            Some("mac.ts.net."),
            Some("mac.ts.net:80"),
            Some("mac.ts.net:7711"),
            Some("mac.ts.net:8443:443"),
            Some("evil.mac.ts.net"),
            Some("mac.ts.net.evil.example"),
            Some("mac.ts.net, evil.example"),
            Some("mac.ts.net evil"),
        ] {
            assert!(h.find(no).is_none(), "{no:?}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(d.join(FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let (gone, saved) = h.remove("https://mac.ts.net/").unwrap();
        assert_eq!(gone, "mac.ts.net");
        saved.unwrap();
        assert!(h.remove("mac.ts.net").is_none());
        assert_eq!(Hosts::load(&d).list(), ["mac.ts.net:8443"]);
        for i in 1..MAX_HOSTS {
            h.add(&format!("h{i}.net")).unwrap();
        }
        assert!(matches!(h.add("one.more"), Err(AddError::Bad(_))));
    }

    #[test]
    fn a_damaged_file_is_closed() {
        let d = temp("damaged");
        std::fs::write(d.join(FILE), b"{\"version\":1,\"hosts\":[\"a.net\"").unwrap();
        assert!(Hosts::load(&d).list().is_empty());
        // Entries nobody could have added are not honoured either.
        std::fs::write(
            d.join(FILE),
            br#"{"version":1,"hosts":["*","A.net","http://b.net","localhost","ok.net","ok.net"]}"#,
        )
        .unwrap();
        assert_eq!(Hosts::load(&d).list(), ["ok.net"]);
    }

    #[test]
    fn forwarding_headers_are_noticed() {
        let h = |k: &str| {
            vec![
                ("Host".to_string(), "x".into()),
                (k.to_string(), "y".into()),
            ]
        };
        for k in [
            "X-Forwarded-For",
            "x-forwarded-host",
            "X-FORWARDED-PROTO",
            "Forwarded",
            "Via",
            "X-Real-IP",
            "Tailscale-User-Login",
        ] {
            assert!(forwarded(&h(k)), "{k}");
        }
        for k in ["User-Agent", "X-Requested-With", "Origin", "Cookie"] {
            assert!(!forwarded(&h(k)), "{k}");
        }
    }
}
