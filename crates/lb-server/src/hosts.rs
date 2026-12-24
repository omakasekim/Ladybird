//! Public names of a reverse proxy (`tailscale serve`, Caddy, nginx) in front of the loopback
//! listener: docs/web.md "Behind a reverse proxy".
//!
//! The list is empty until the owner adds a name (`lb share host add`), and an empty list means
//! what it always meant: only a loopback `Host` is served. A name on it is one exact
//! `host[:port]` that browsers reach over **https**, with the path the proxy serves the client
//! under when that is not the root (`host/ladybird`). The path opens nothing: who may connect is
//! decided by the name alone ([`split`]). Nothing the request says about itself
//! (`X-Forwarded-*`, `Forwarded`, `Tailscale-User-*`) is ever believed. Such headers have one
//! effect, and it closes: a request that carries them and names loopback came through a proxy
//! that hides the name it was asked for, and is refused.

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// Longest path of an entry.
const MAX_PATH: usize = 128;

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
                                if !list.iter().any(|x| split(x).0 == split(&p).0) {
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
            // Not a directory: the home of a rehearsal (handover), where nothing can be.
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {}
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
        list.iter()
            .find(|x| split(x).0.eq_ignore_ascii_case(h))
            .cloned()
    }

    /// Is this entry, as [`Hosts::find`] returned it, still on the list?
    pub fn has(&self, entry: &str) -> bool {
        self.list.read().iter().any(|x| x == entry)
    }

    /// Add a name; returns it as stored. Adding it again is fine; one name has one path.
    pub fn add(&self, given: &str) -> Result<String, AddError> {
        let h = parse(given).map_err(AddError::Bad)?;
        let mut list = self.list.write();
        if list.contains(&h) {
            return Ok(h);
        }
        if let Some(old) = list.iter().find(|x| split(x).0 == split(&h).0) {
            return Err(AddError::Bad(format!(
                "that name is on the list as {old}; remove it first"
            )));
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

    /// Remove a name (its path may be left out); None when it is not on the list. When the file cannot be written the
    /// name is off the list all the same (until a restart), and the error says so.
    pub fn remove(&self, given: &str) -> Option<(String, std::io::Result<()>)> {
        let h = parse(given).ok()?;
        let mut list = self.list.write();
        let i = list
            .iter()
            .position(|x| *x == h || split(x).0 == h.as_str())?;
        let h = list.remove(i);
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

/// An entry's `host[:port]`, and its path (`""` or `/ladybird`).
pub fn split(entry: &str) -> (&str, &str) {
    entry.split_at(entry.find('/').unwrap_or(entry.len()))
}

/// A request's path without the path of the entry it came in by. Some proxies take that off
/// themselves (`tailscale serve --set-path`, Caddy's `handle_path`), others leave it.
pub fn inner_path<'a>(path: &'a str, prefix: &str) -> &'a str {
    match path.strip_prefix(prefix) {
        Some("") if !prefix.is_empty() => "/",
        Some(rest) if rest.starts_with('/') => rest,
        _ => path,
    }
}

/// The path of an entry: plain segments, so that it means the same to the browser, the proxy and
/// us, and can be written into a `Location` header as it is.
fn parse_path(given: &str) -> Result<String, String> {
    let p = given.strip_suffix('/').unwrap_or(given);
    if p.is_empty() {
        return Ok(String::new());
    }
    if p.len() > MAX_PATH {
        return Err(format!("the path is longer than {MAX_PATH} characters"));
    }
    let ok = |s: &str| {
        !s.is_empty()
            && s != "."
            && s != ".."
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
    };
    // `p` starts with the slash.
    let mut segments = p[1..].split('/');
    if !segments.clone().all(ok) {
        return Err(format!(
            "{p:?}: a path here is letters, digits, `-`, `.`, `_` and `~` between slashes"
        ));
    }
    if let Some(own @ ("app" | "ws" | "health")) = segments.next() {
        return Err(format!(
            "leave /{own} out: that is the server's own path. Give what the proxy puts in front of it, \
             if anything (https://name/ladybird)"
        ));
    }
    Ok(p.to_string())
}

/// `name`, `name:port`, `https://name[:port][/path][/]` → `name[:port][/path]`, the name as a
/// browser writes it in `Host` and `Origin`: lower case, without the port when it is 443.
pub fn parse(given: &str) -> Result<String, String> {
    let s = given.trim();
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("http://") {
        return Err(
            "the proxy must serve https: over plain http the token could be read on the way".into(),
        );
    }
    let (rest, path) = match lower.strip_prefix("https://") {
        // The case of a name does not matter; that of a path does.
        Some(r) => (r, &s[s.len() - r.len()..]),
        None => (lower.as_str(), s),
    };
    if rest.contains('*') {
        return Err("wildcards are not supported: add each name".into());
    }
    if rest.contains("://") {
        return Err("only https is supported".into());
    }
    if rest.contains(['?', '#', '@']) {
        return Err("give a name, and the path if there is one: https://name/path".into());
    }
    let (rest, path) = (split(rest).0, parse_path(split(path).1)?);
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
        name + &path
    } else {
        format!("{name}:{port}{path}")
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
            // With a path, whose case is kept.
            ("https://Mac.ts.net/Lady-bird_1/", "mac.ts.net/Lady-bird_1"),
            ("mac.ts.net:443/a/b.c~", "mac.ts.net/a/b.c~"),
            ("mac.ts.net:8443/x", "mac.ts.net:8443/x"),
            ("[fd7a::1]/x", "[fd7a::1]/x"),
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
            "mac.ts.net/app/",
            "mac.ts.net/ws",
            "mac.ts.net/health/x",
            "mac.ts.net//",
            "mac.ts.net/a//b",
            "mac.ts.net/.",
            "mac.ts.net/a/../b",
            "mac.ts.net/%61pp",
            "mac.ts.net/a b",
            "mac.ts.net/a\r\nX: y",
            "mac.ts.net/a;b",
            "mac.ts.net/a\\b",
            "mac.ts.net/a?b",
            "mac.ts.net/\u{b9e5}",
            "/ladybird",
            "localhost/ladybird",
            "127.0.0.1/x",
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
    fn a_path_belongs_to_its_name_and_opens_nothing_else() {
        let d = temp("path");
        let h = Hosts::load(&d);
        assert_eq!(
            h.add("https://mac.ts.net/Lady/").unwrap(),
            "mac.ts.net/Lady"
        );
        assert_eq!(h.add("mac.ts.net/Lady").unwrap(), "mac.ts.net/Lady");
        // One name, one path: which one a stripped request meant could not be told.
        for other in ["mac.ts.net", "mac.ts.net/other", "mac.ts.net/lady"] {
            assert!(matches!(h.add(other), Err(AddError::Bad(_))), "{other}");
        }
        let h = Hosts::load(&d);
        assert_eq!(h.list(), ["mac.ts.net/Lady"]);
        assert_eq!(
            h.find(Some("MAC.ts.net:443")).as_deref(),
            Some("mac.ts.net/Lady")
        );
        for no in [
            "mac.ts.net/Lady",
            "mac.ts.net/",
            "mac.ts.net:8443",
            "Lady",
            "",
        ] {
            assert!(h.find(Some(no)).is_none(), "{no}");
        }
        assert!(h.has("mac.ts.net/Lady"));
        assert!(!h.has("mac.ts.net"));
        assert!(h.remove("mac.ts.net/other").is_none());
        assert_eq!(h.remove("mac.ts.net").unwrap().0, "mac.ts.net/Lady");
        assert!(h.list().is_empty());
        assert!(parse(&format!("a.net/{}", "x".repeat(MAX_PATH - 1))).is_ok());
        assert!(parse(&format!("a.net/{}", "x".repeat(MAX_PATH))).is_err());
    }

    #[test]
    fn the_path_comes_off_once_or_not_at_all() {
        for (path, prefix, want) in [
            ("/app/", "", "/app/"),
            ("/", "", "/"),
            ("/lady/app/x.js", "/lady", "/app/x.js"),
            ("/lady", "/lady", "/"),
            ("/lady/", "/lady", "/"),
            // The proxy took it off.
            ("/app/x.js", "/lady", "/app/x.js"),
            ("/ws", "/lady", "/ws"),
            ("/ladybird/ws", "/lady", "/ladybird/ws"),
            ("/Lady/ws", "/lady", "/Lady/ws"),
            ("/lady/lady/ws", "/lady", "/lady/ws"),
            ("//lady/ws", "/lady", "//lady/ws"),
            ("http://x/lady/ws", "/lady", "http://x/lady/ws"),
        ] {
            assert_eq!(inner_path(path, prefix), want, "{path} {prefix}");
        }
    }

    #[test]
    fn a_damaged_file_is_closed() {
        let d = temp("damaged");
        std::fs::write(d.join(FILE), b"{\"version\":1,\"hosts\":[\"a.net\"").unwrap();
        assert!(Hosts::load(&d).list().is_empty());
        // Entries nobody could have added are not honoured either.
        std::fs::write(
            d.join(FILE),
            br#"{"version":1,"hosts":["*","A.net","http://b.net","localhost","ok.net/app","ok.net/a/","ok.net","ok.net","ok.net/b"]}"#,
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
