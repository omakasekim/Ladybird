//! `lb share create|ls|revoke`: scoped tokens for multiplayer (see lb-server share.rs).

use crate::Ctx;
use crate::text::clean_value;
use anyhow::{Result, bail};
use clap::Subcommand;
use serde_json::{Value, json};

#[derive(Subcommand)]
pub enum ShareCmd {
    /// Mint a token for someone else. Shown once; only its hash is kept.
    Create {
        /// Share one session (id or name). Panes added to it later are included.
        #[arg(long, conflicts_with = "pane")]
        session: Option<String>,
        /// Share one pane (id or label).
        #[arg(long)]
        pane: Option<String>,
        /// Viewer: attach and read only. Without it the token is a controller that can type
        /// into the shared panes (never run commands, change layout, clipboard or config).
        #[arg(long)]
        read_only: bool,
        /// Lifetime, e.g. 90s, 30m, 2h, 7d (max 30d). Default: until revoked.
        #[arg(long, value_name = "DURATION")]
        expires: Option<String>,
        /// Name shown in `lb share ls` and as the guest's default display name.
        #[arg(long)]
        label: Option<String>,
        /// Also print a browser link, `https://host:port/app/#token=…` (docs/web.md). The token
        /// sits in the fragment, which browsers never send to the server.
        #[arg(long)]
        web: bool,
    },
    /// List share tokens.
    #[command(alias = "list")]
    Ls,
    /// Delete a share token (by id or label) and disconnect whoever uses it.
    #[command(alias = "rm")]
    Revoke { id: String },
    /// The public names of a reverse proxy in front of the server (`tailscale serve`, Caddy,
    /// nginx). None by default: the server then only answers to this computer's own names.
    Host {
        #[command(subcommand)]
        action: Option<HostCmd>,
    },
}

#[derive(Subcommand)]
pub enum HostCmd {
    /// Let browsers open the web client at https://NAME. The proxy must serve https itself and
    /// forward to http://127.0.0.1:<port> with the `Host` header unchanged (docs/web.md).
    Add {
        /// The exact name, with the port when it is not 443 and the path when the proxy does not
        /// serve Ladybird at the root: mac.tail1234.ts.net:8443, mac.tail1234.ts.net/ladybird
        name: String,
    },
    /// List the names (the default).
    #[command(alias = "list")]
    Ls,
    /// Refuse a name again and disconnect whoever came in by it.
    #[command(alias = "remove")]
    Rm { name: String },
}

/// Browser link for a share token: the server's own `/app`, token in the URL fragment.
/// TLS servers get `https://<hostname>:<port>`, or their loopback address when they listen on
/// nothing else; a server without TLS gets `http://127.0.0.1:<port>` (same machine only); a
/// remote server keeps the host of `--server`.
fn web_link(
    ctx: &Ctx,
    sf: Option<&lb_proto::ServerFile>,
    host: &str,
    port: u64,
    token: &str,
) -> String {
    format!("{}/app/#token={token}", web_base(ctx, sf, host, port))
}

/// Origin of the server's web client as a browser reaches it (no path).
pub fn web_base(ctx: &Ctx, sf: Option<&lb_proto::ServerFile>, host: &str, port: u64) -> String {
    match (sf, ctx.remote()) {
        (Some(sf), _) if sf.tls => format!("https://{}:{port}", tls_host(sf, host)),
        (Some(_), _) => format!("http://127.0.0.1:{port}"),
        (None, Some(r)) => {
            let r = r.trim_end_matches('/');
            let r = r.strip_suffix("/ws").unwrap_or(r);
            if let Some(rest) = r.strip_prefix("wss://") {
                format!("https://{rest}")
            } else if let Some(rest) = r.strip_prefix("ws://") {
                format!("http://{rest}")
            } else {
                r.to_string()
            }
        }
        (None, None) => format!("https://{host}:{port}"),
    }
}

/// The loopback address a server listens on, when that is all it listens on.
fn only_loopback(sf: &lb_proto::ServerFile) -> Option<&str> {
    sf.listen
        .as_deref()
        .filter(|l| lb_remote::url::is_loopback_host(l))
}

/// The name a TLS server is reached by: this machine's, unless only this machine can.
fn tls_host(sf: &lb_proto::ServerFile, hostname: &str) -> String {
    match only_loopback(sf) {
        Some(l) if l.contains(':') && !l.starts_with('[') => format!("[{l}]"),
        Some(l) => l.to_string(),
        None => hostname.to_string(),
    }
}

/// "90s", "30m", "2h", "7d", "1h30m" or plain seconds → seconds.
pub fn parse_duration(s: &str) -> Result<u64> {
    let s = s.trim();
    if s.is_empty() {
        bail!("empty duration");
    }
    if let Ok(n) = s.parse::<u64>() {
        return Ok(n);
    }
    let mut total: u64 = 0;
    let mut num = String::new();
    for c in s.chars() {
        if c.is_ascii_digit() {
            num.push(c);
            continue;
        }
        let mult = match c {
            's' => 1,
            'm' => 60,
            'h' => 3600,
            'd' => 86400,
            'w' => 7 * 86400,
            _ => bail!("bad duration {s:?}: use s, m, h, d or w"),
        };
        let n: u64 = num
            .parse()
            .map_err(|_| anyhow::anyhow!("bad duration {s:?}"))?;
        total = total.saturating_add(n.saturating_mul(mult));
        num.clear();
    }
    if !num.is_empty() {
        bail!("bad duration {s:?}: missing unit after {num}");
    }
    if total == 0 {
        bail!("duration must be positive");
    }
    Ok(total)
}

fn human_secs(s: u64) -> String {
    match s {
        0..=89 => format!("{s}s"),
        90..=5399 => format!("{}m", s / 60),
        5400..=172_799 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86400),
    }
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn scope_text(v: &Value) -> String {
    match (
        v.get("pane").and_then(Value::as_str),
        v.get("session").and_then(Value::as_str),
    ) {
        (Some(p), _) => format!("pane {p}"),
        (None, Some(s)) => format!("session {s}"),
        _ => "all sessions".into(),
    }
}

fn expiry_text(v: &Value) -> String {
    if v.get("expired").and_then(Value::as_bool) == Some(true) {
        return "expired".into();
    }
    match v.get("expires_at").and_then(Value::as_u64) {
        Some(t) => format!("expires in {}", human_secs(t.saturating_sub(now()))),
        None => "no expiry".into(),
    }
}

pub fn run(ctx: &Ctx, cmd: ShareCmd) -> Result<i32> {
    match cmd {
        ShareCmd::Create {
            session,
            pane,
            read_only,
            expires,
            label,
            web,
        } => {
            let mut p = json!({ "read_only": read_only });
            if let Some(s) = session {
                p["session"] = json!(s);
            }
            if let Some(t) = pane {
                p["pane"] = json!(t);
            }
            if let Some(e) = expires {
                p["expires_s"] = json!(parse_duration(&e)?);
            }
            if let Some(l) = label {
                p["label"] = json!(l);
            }
            let mut conn = ctx.connect()?;
            let res = conn.call("share.create", p)?;
            let info = conn.call("server.info", json!({})).unwrap_or(Value::Null);
            let sf = if ctx.remote().is_none() {
                crate::home::read_server_file(&ctx.home()?)
            } else {
                None
            };
            let token = res.get("token").and_then(Value::as_str).unwrap_or("");
            let port = res.get("port").and_then(Value::as_u64).unwrap_or(0);
            let host = info
                .get("hostname")
                .and_then(Value::as_str)
                .unwrap_or("localhost");
            let mut out = res.clone();
            let connect = match sf.as_ref() {
                Some(sf) if sf.tls => {
                    let fp = sf.fingerprint.clone().unwrap_or_default();
                    let host = tls_host(sf, host);
                    out["url"] = json!(format!("wss://{host}:{port}"));
                    out["fingerprint"] = json!(fp);
                    let note = if only_loopback(sf).is_some() {
                        "\nnote: this server only listens on loopback; for guests on other machines\n\
                         restart it with `lb server start --listen 0.0.0.0`."
                    } else {
                        ""
                    };
                    format!(
                        "lb --server wss://{host}:{port} --fingerprint {fp} --token {token} attach <pane>{note}"
                    )
                }
                Some(_) => {
                    out["url"] = json!(format!("ws://127.0.0.1:{port}"));
                    format!(
                        "lb --server ws://127.0.0.1:{port} --token {token} attach <pane>\n\
                         note: this server only listens on loopback without TLS; for guests on\n\
                         other machines restart it with `lb server start --listen 0.0.0.0` (TLS on)."
                    )
                }
                None => format!("lb --server <url> --token {token} attach <pane>"),
            };
            // A proxy in front of the server: its name and certificate are the ones that work
            // from other machines.
            let proxy = res.pointer("/web_hosts/0").and_then(Value::as_str);
            let web_url = web.then(|| match proxy {
                Some(h) => format!("https://{h}/app/#token={token}"),
                None => web_link(ctx, sf.as_ref(), host, port, token),
            });
            if let Some(u) = &web_url {
                out["web_url"] = json!(u);
            }
            let shown = clean_value(&res);
            ctx.out(&out, || {
                let role = shown.get("role").and_then(Value::as_str).unwrap_or("?");
                let id = shown.get("id").and_then(Value::as_str).unwrap_or("?");
                let label = shown
                    .get("label")
                    .and_then(Value::as_str)
                    .map(|l| format!(", {l}"))
                    .unwrap_or_default();
                let web = web_url
                    .as_ref()
                    .map(|u| format!("\nbrowser: {u}"))
                    .unwrap_or_default();
                format!(
                    "share {id}: {role}, {}, {}{label}\ntoken {token}\n(shown once; revoke with `lb share revoke {id}`)\nconnect: {connect}{web}",
                    scope_text(&shown),
                    expiry_text(&shown),
                )
            })?;
        }
        ShareCmd::Ls => {
            let res = ctx.call("share.list", json!({}))?;
            let shown = clean_value(&res);
            ctx.out(&res, || {
                let list = shown
                    .get("shares")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                if list.is_empty() {
                    return "no shares".into();
                }
                list.iter()
                    .map(|s| {
                        format!(
                            "{:<9} {:<10} {:<16} {:<16} {} connected  {}",
                            s.get("id").and_then(Value::as_str).unwrap_or("?"),
                            s.get("role").and_then(Value::as_str).unwrap_or("?"),
                            scope_text(s),
                            expiry_text(s),
                            s.get("connected").and_then(Value::as_u64).unwrap_or(0),
                            s.get("label").and_then(Value::as_str).unwrap_or(""),
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })?;
        }
        ShareCmd::Host { action } => host(ctx, action.unwrap_or(HostCmd::Ls))?,
        ShareCmd::Revoke { id } => {
            let res = ctx.call("share.revoke", json!({ "id": id }))?;
            ctx.out(&res, || {
                format!(
                    "revoked {}; closed {} connection(s)",
                    res.get("revoked")
                        .and_then(Value::as_array)
                        .map(|a| a
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(", "))
                        .unwrap_or_default(),
                    res.get("closed").and_then(Value::as_u64).unwrap_or(0)
                )
            })?;
        }
    }
    Ok(0)
}

fn host(ctx: &Ctx, cmd: HostCmd) -> Result<()> {
    let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("?").to_string();
    match cmd {
        HostCmd::Ls => {
            let res = ctx.call("share.hosts", json!({}))?;
            let shown = clean_value(&res);
            ctx.out(&res, || {
                let list = shown.get("hosts").and_then(Value::as_array);
                let names: Vec<String> = list
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(|h| format!("https://{h}/app"))
                    .collect();
                if names.is_empty() {
                    "no proxy names: only this computer's own names are answered".into()
                } else {
                    names.join("\n")
                }
            })
        }
        HostCmd::Add { name } => {
            let res = ctx.call("share.host_add", json!({ "host": name }))?;
            let port = ctx
                .call("share.hosts", json!({}))?
                .get("port")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let shown = clean_value(&res);
            ctx.out(&res, || {
                format!(
                    "allowed https://{}/app\n\
                     The proxy forwards to http://127.0.0.1:{port} and keeps the Host header.\n\
                     A link for someone: `lb share create --web`",
                    text(&shown, "host")
                )
            })
        }
        HostCmd::Rm { name } => {
            let res = ctx.call("share.host_remove", json!({ "host": name }))?;
            let shown = clean_value(&res);
            ctx.out(&res, || {
                format!(
                    "removed {}; closed {} connection(s)",
                    text(&shown, "host"),
                    shown.get("closed").and_then(Value::as_u64).unwrap_or(0)
                )
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tls_server_on_loopback_is_not_reached_by_name() {
        let host = |listen: Option<&str>| {
            let sf = lb_proto::ServerFile {
                pid: 1,
                port: 7711,
                token: "t".into(),
                socket: String::new(),
                version: "0".into(),
                tls: true,
                fingerprint: None,
                listen: listen.map(str::to_string),
            };
            tls_host(&sf, "mac.local")
        };
        assert_eq!(host(Some("127.0.0.1")), "127.0.0.1");
        assert_eq!(host(Some("localhost")), "localhost");
        assert_eq!(host(Some("::1")), "[::1]");
        assert_eq!(host(Some("[::1]")), "[::1]");
        assert_eq!(host(Some("0.0.0.0")), "mac.local");
        assert_eq!(host(Some("192.168.1.5")), "mac.local");
        // A server from before 0.7 does not say.
        assert_eq!(host(None), "mac.local");
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration("90").unwrap(), 90);
        assert_eq!(parse_duration("90s").unwrap(), 90);
        assert_eq!(parse_duration("30m").unwrap(), 1800);
        assert_eq!(parse_duration("2h").unwrap(), 7200);
        assert_eq!(parse_duration("1h30m").unwrap(), 5400);
        assert_eq!(parse_duration("7d").unwrap(), 7 * 86400);
        assert!(parse_duration("2x").is_err());
        assert!(parse_duration("h").is_err());
        assert!(parse_duration("5").is_ok());
        assert!(parse_duration("0s").is_err());
        assert!(parse_duration("").is_err());
        assert!(parse_duration("12 ").is_ok());
    }
}
