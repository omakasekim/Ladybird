//! Endpoint URLs: `ws://host:port[/path]` and `wss://host:port[/path]`.

use anyhow::{Result, anyhow, bail};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WsUrl {
    pub tls: bool,
    /// Host without brackets (an IPv6 literal is bare: `::1`).
    pub host: String,
    pub port: u16,
    /// Path and query, starting with '/'. Default `/ws`.
    pub path: String,
}

impl WsUrl {
    /// Parse `ws://`, `wss://`, `http://`, `https://` (the latter two map to ws/wss). Port defaults to 7711.
    pub fn parse(s: &str, default_port: u16) -> Result<WsUrl> {
        let (tls, rest) = if let Some(r) = s.strip_prefix("wss://") {
            (true, r)
        } else if let Some(r) = s.strip_prefix("https://") {
            (true, r)
        } else if let Some(r) = s.strip_prefix("ws://") {
            (false, r)
        } else if let Some(r) = s.strip_prefix("http://") {
            (false, r)
        } else {
            bail!("server URL must start with ws:// or wss:// (got {s:?})");
        };
        let (hostport, path) = match rest.find(['/', '?']) {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, ""),
        };
        let path = match path {
            "" | "/" => "/ws".to_string(),
            p if p.starts_with('?') => format!("/ws{p}"),
            p => p.to_string(),
        };
        let (host, port) = split_host_port(hostport)?;
        let port = match port {
            Some(p) => p,
            None => default_port,
        };
        if host.is_empty() {
            bail!("server URL has no host: {s:?}");
        }
        Ok(WsUrl {
            tls,
            host,
            port,
            path,
        })
    }

    /// `host:port`, with brackets around IPv6 literals. This is also the key in known_servers.json.
    pub fn host_port(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    /// The full URL. Never with the token in it: URLs end up in the logs of proxies. The token
    /// goes in the `Authorization` header ([`bearer`]).
    pub fn full(&self) -> String {
        let scheme = if self.tls { "wss" } else { "ws" };
        format!("{scheme}://{}{}", self.host_port(), self.path)
    }

    /// The rule every client follows: a token never goes over plain ws:// to a non-loopback host.
    pub fn check_token_policy(&self, has_token: bool) -> Result<()> {
        if has_token && !self.tls && !is_loopback_host(&self.host) {
            bail!(
                "refusing to send the token in clear text to {} over ws://. Use wss://{} \
                 (the server enables TLS when --listen is not loopback) or `lb connect ssh`",
                self.host_port(),
                self.host_port()
            );
        }
        Ok(())
    }
}

fn split_host_port(hp: &str) -> Result<(String, Option<u16>)> {
    let parse_port = |p: &str| -> Result<u16> {
        p.parse::<u16>()
            .map_err(|_| anyhow!("bad port {p:?} in server URL"))
    };
    if let Some(rest) = hp.strip_prefix('[') {
        let end = rest
            .find(']')
            .ok_or_else(|| anyhow!("unclosed '[' in server URL"))?;
        let host = rest[..end].to_string();
        let after = &rest[end + 1..];
        let port = match after.strip_prefix(':') {
            Some(p) => Some(parse_port(p)?),
            None if after.is_empty() => None,
            None => bail!("junk after IPv6 address in server URL"),
        };
        return Ok((host, port));
    }
    match hp.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') => Ok((h.to_string(), Some(parse_port(p)?))),
        Some(_) => Ok((hp.to_string(), None)), // bare IPv6 literal without port
        None => Ok((hp.to_string(), None)),
    }
}

/// `localhost`, `*.localhost`, 127.0.0.0/8, `::1` (and IPv4-mapped loopback).
pub fn is_loopback_host(host: &str) -> bool {
    let h = host.trim_start_matches('[').trim_end_matches(']');
    if h.eq_ignore_ascii_case("localhost") || h.to_ascii_lowercase().ends_with(".localhost") {
        return true;
    }
    match h.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(a)) => a.is_loopback(),
        Ok(std::net::IpAddr::V6(a)) => {
            a.is_loopback() || a.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
        Err(_) => false,
    }
}

/// The `Authorization` header value that carries a token. `Err` for one that cannot be in a
/// header (no token of ours is like that: a typo, or a pasted line break).
pub fn bearer(token: &str) -> Result<String> {
    if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
        bail!("the token has characters no token has");
    }
    Ok(format!("Bearer {token}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses() {
        let u = WsUrl::parse("wss://box.lan:9000", 7711).unwrap();
        assert_eq!(
            (u.tls, u.host.as_str(), u.port, u.path.as_str()),
            (true, "box.lan", 9000, "/ws")
        );
        let u = WsUrl::parse("ws://127.0.0.1", 7711).unwrap();
        assert_eq!((u.tls, u.port), (false, 7711));
        let u = WsUrl::parse("wss://[::1]:7/ws?x=1", 7711).unwrap();
        assert_eq!(
            (u.host.as_str(), u.port, u.path.as_str()),
            ("::1", 7, "/ws?x=1")
        );
        assert_eq!(u.host_port(), "[::1]:7");
        assert_eq!(u.full(), "wss://[::1]:7/ws?x=1");
        assert_eq!(bearer("lbs_ab").unwrap(), "Bearer lbs_ab");
        assert!(bearer("a b").is_err() && bearer("a\r\nX: y").is_err() && bearer("").is_err());
        assert!(WsUrl::parse("ftp://x", 1).is_err());
        assert!(WsUrl::parse("ws://h:99999", 1).is_err());
        assert!(WsUrl::parse("ws://:1", 1).is_err());
    }

    #[test]
    fn token_policy() {
        let plain_remote = WsUrl::parse("ws://10.0.0.2:7711", 7711).unwrap();
        assert!(plain_remote.check_token_policy(true).is_err());
        assert!(plain_remote.check_token_policy(false).is_ok());
        assert!(
            WsUrl::parse("wss://10.0.0.2", 7711)
                .unwrap()
                .check_token_policy(true)
                .is_ok()
        );
        for h in [
            "ws://127.0.0.1",
            "ws://localhost:1",
            "ws://[::1]:2",
            "ws://127.8.0.1",
        ] {
            assert!(
                WsUrl::parse(h, 7711)
                    .unwrap()
                    .check_token_policy(true)
                    .is_ok(),
                "{h}"
            );
        }
        assert!(!is_loopback_host("127.0.0.1.evil.com"));
        assert!(!is_loopback_host("localhost.evil.com"));
        assert!(is_loopback_host("::ffff:127.0.0.1"));
    }
}
