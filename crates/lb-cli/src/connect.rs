//! Remote server management: `lb connect`, `lb disconnect`, `lb servers`, `lb known`,
//! and `--server NAME|URL` resolution via `$LADYBIRD_HOME/servers.json`.

use crate::Ctx;
use crate::conn::Conn;
use anyhow::{Context, Result, anyhow, bail};
use clap::{Args, Subcommand};
use lb_remote::pin::KnownServers;
use lb_remote::registry::{ClipboardSync, Registry, ServerEntry, Transport, valid_name};
use lb_remote::ssh::{self, SshSpec};
use lb_remote::url::WsUrl;
use serde_json::{Value, json};
use std::io::IsTerminal;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Args)]
pub struct ConnectArgs {
    #[command(subcommand)]
    pub sub: Option<ConnectSub>,
    /// Server URL (ws:// or wss://) when not using `ssh`.
    #[arg(value_name = "URL")]
    pub url: Option<String>,
    /// Name for servers.json (default: the host part).
    #[arg(long, global = true)]
    pub name: Option<String>,
    /// Clipboard sharing with this server: off, receive (default: its copies reach this
    /// machine, nothing copied here is sent) or both. Reconnecting keeps the stored value.
    #[arg(long, global = true, value_name = "off|receive|both")]
    pub clipboard_sync: Option<String>,
}

/// The `--clipboard-sync` value, else what servers.json already has for `name`, else receive.
fn clipboard_policy(arg: Option<&str>, reg: &Registry, name: &str) -> Result<ClipboardSync> {
    match arg {
        Some(a) => ClipboardSync::parse(a)
            .ok_or_else(|| anyhow!("--clipboard-sync takes off, receive or both, not {a:?}")),
        None => Ok(reg.get(name).map(|e| e.clipboard_sync).unwrap_or_default()),
    }
}

#[derive(Subcommand)]
pub enum ConnectSub {
    /// Connect to a remote ladybirdd over SSH (forwards its Unix socket).
    Ssh {
        /// SSH destination, e.g. user@host or an alias from ~/.ssh/config.
        target: String,
        /// SSH port.
        #[arg(long)]
        port: Option<u16>,
        /// Remote LADYBIRD_HOME directory.
        #[arg(long)]
        remote_home: Option<String>,
        /// Path to ladybirdd on the remote host.
        #[arg(long)]
        remote_bin: Option<String>,
        /// Extra ssh -o Key=Value option (repeatable; OpenSSH only).
        #[arg(short = 'o', long = "option", value_name = "KEY=VALUE")]
        options: Vec<String>,
        /// Use the OpenSSH binary and a control master instead of the native client
        /// (also when $LADYBIRD_SSH names an ssh binary).
        #[arg(long)]
        openssh: bool,
        /// Native: upload ladybirdd from a local release tarball when the host has none.
        #[arg(long)]
        install: bool,
        /// Native: answer yes to the install question (never to host keys).
        #[arg(short = 'y', long)]
        yes: bool,
        /// Native: a local forward the GUI sets up for this server (repeatable).
        #[arg(short = 'L', value_name = "[BIND:]PORT:HOST:HOSTPORT")]
        local: Vec<String>,
        /// Native: a remote forward the GUI requests for this server (repeatable).
        #[arg(short = 'R', value_name = "[BIND:]PORT:HOST:HOSTPORT")]
        remote: Vec<String>,
        /// Native: forward ssh-agent to this server from the GUI (opt-in).
        #[arg(short = 'A', long = "forward-agent")]
        forward_agent: bool,
        /// Native: jump hosts, as `ssh -J` (`a,b` or `none`).
        #[arg(short = 'J', long = "jump", value_name = "HOSTS")]
        jump: Option<String>,
    },
}

#[derive(Subcommand)]
pub enum KnownCmd {
    /// List pinned TLS certificate fingerprints.
    List,
    /// Remove a pinned certificate so the next connect trusts the new one.
    Forget {
        /// Host and port key, e.g. host:7711 or [::1]:7711.
        host_port: String,
    },
}

/// Derive a safe registry name from `[user@]host` or a bare hostname.
/// Keeps `[A-Za-z0-9._-]`, drops leading `.`/`-`, truncates to 32 bytes.
pub fn default_name(input: &str) -> Result<String> {
    let host = input.rsplit_once('@').map_or(input, |(_, h)| h);
    let mut name: String = host
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        .collect();
    while name.starts_with(['.', '-']) {
        name.remove(0);
    }
    name.truncate(32);
    if !valid_name(&name) {
        bail!("cannot derive a valid server name from {input:?}; pass --name NAME");
    }
    Ok(name)
}

fn unknown_server_err(name: &str, reg: &Registry) -> anyhow::Error {
    if reg.servers.is_empty() {
        anyhow!(
            "unknown server {name:?} (no servers registered; run `lb connect ssh user@host` or `lb connect wss://...`)"
        )
    } else {
        let names: Vec<&str> = reg.servers.iter().map(|s| s.name.as_str()).collect();
        anyhow!(
            "unknown server {name:?} (known servers: {})",
            names.join(", ")
        )
    }
}

/// Connect to `--server URL|NAME`. URLs go over WebSocket (with clear-text policy and TLS pinning);
/// names are looked up in `$LADYBIRD_HOME/servers.json`.
pub fn connect_remote(ctx: &Ctx, target: &str) -> Result<Conn> {
    let home = ctx.home()?;
    if target.contains("://") {
        return Conn::websocket(
            target,
            ctx.token().as_deref(),
            &home,
            ctx.fingerprint().as_deref(),
        );
    }
    let reg = Registry::load(&home)?;
    let entry = reg
        .get(target)
        .ok_or_else(|| unknown_server_err(target, &reg))?;
    match &entry.transport {
        Transport::Ssh { ssh: spec, .. } if spec.native => crate::ssh::connect_native(spec, target),
        Transport::Ssh { socket, ssh: spec } => {
            let sock_path = Path::new(socket);
            if let Ok(conn) = Conn::tunnel(sock_path) {
                return Ok(conn);
            }
            let interactive = std::io::stdin().is_terminal();
            ssh::establish(spec, sock_path, interactive)
                .with_context(|| format!("re-establishing SSH connection to {target}"))?;
            Conn::tunnel(sock_path).with_context(|| {
                format!(
                    "connecting to forwarded socket {} for server {target}",
                    sock_path.display()
                )
            })
        }
        Transport::Ws {
            url,
            token,
            fingerprint,
        } => {
            let cli_tok = ctx.token();
            let cli_fp = ctx.fingerprint();
            Conn::websocket(
                url,
                cli_tok.as_deref().or(token.as_deref()),
                &home,
                cli_fp.as_deref().or(fingerprint.as_deref()),
            )
        }
    }
}

/// How long `lb attach` waits for a server that is gone.
const PATIENCE: Duration = Duration::from_secs(600);
/// The time between two tries, at first and at most.
const RETRY: (Duration, Duration) = (Duration::from_secs(1), Duration::from_secs(15));

/// The way back to `target` for a command that is still at it when the connection breaks. None for a
/// tunnel of OpenSSH's: that may need somebody to answer its questions.
pub fn way_back(ctx: &Ctx, target: &str) -> Option<crate::attach::Back> {
    let mut may_pass: fn(&anyhow::Error) -> bool = nobody_answered;
    if !target.contains("://") {
        let reg = Registry::load(&ctx.home().ok()?).ok()?;
        match &reg.get(target)?.transport {
            Transport::Ssh { ssh, .. } if ssh.native => {
                may_pass = |e| !lb_remote::native::is_final(e);
            }
            Transport::Ssh { .. } => return None,
            Transport::Ws { .. } => {}
        }
    }
    let (ctx, server) = (ctx.clone(), target.to_owned());
    Some(crate::attach::Back {
        connect: Arc::new(move || {
            let until = Instant::now() + PATIENCE;
            let mut wait = RETRY.0;
            loop {
                match connect_remote(&ctx, &server) {
                    Err(e) if may_pass(&e) && Instant::now() < until => {
                        std::thread::sleep(wait);
                        wait = (wait * 2).min(RETRY.1);
                    }
                    r => return r,
                }
            }
        }),
        name: target.to_owned(),
        command: format!("lb --server {target} attach"),
    })
}

/// Whether trying a WebSocket again may help. A server that says no (another certificate, a wrong
/// token) says so the next time as well.
fn nobody_answered(e: &anyhow::Error) -> bool {
    let io = e.chain().find_map(|c| c.downcast_ref::<std::io::Error>());
    io.is_some_and(|e| e.kind() != std::io::ErrorKind::InvalidData)
}

fn session_count(conn: &mut Conn) -> Result<usize> {
    let st = conn.call("state.get", json!({}))?;
    Ok(st
        .get("sessions")
        .and_then(Value::as_array)
        .map_or(0, Vec::len))
}

fn connected_line(name: &str, target: &str, info: &Value, sessions: usize) -> String {
    let version = info.get("version").and_then(Value::as_str).unwrap_or("?");
    let hostname = info.get("hostname").and_then(Value::as_str).unwrap_or("?");
    format!(
        "connected {name} ({target}): ladybirdd {version} on {hostname}, {sessions} sessions. Try: lb --server {name} ls"
    )
}

pub fn connect(ctx: &Ctx, args: ConnectArgs) -> Result<i32> {
    let home = ctx.home()?;
    // Reject a bad --clipboard-sync before any ssh or network work.
    clipboard_policy(args.clipboard_sync.as_deref(), &Registry::default(), "")?;
    match args.sub {
        Some(ConnectSub::Ssh {
            target,
            port,
            remote_home,
            remote_bin,
            options,
            openssh,
            install,
            yes,
            local,
            remote,
            forward_agent,
            jump,
        }) if !openssh && std::env::var_os("LADYBIRD_SSH").is_none_or(|s| s.is_empty()) => {
            if !options.is_empty() {
                bail!("-o options are for OpenSSH; pass --openssh, or put them in ~/.ssh/config");
            }
            crate::ssh::parse_forwards(&local, "-L")?;
            crate::ssh::parse_forwards(&remote, "-R")?;
            let name = crate::ssh::server_name(args.name, &target)?;
            let r = crate::ssh::route(&target, port, None, jump.as_deref())?;
            let mut domain = lb_remote::native::Domain::new(r, crate::ssh::options(false));
            domain.remote_home = remote_home;
            domain.remote_bin = remote_bin;
            let crate::ssh::Ready::Server(boot) =
                crate::ssh::ensure_server(&mut domain, &home, install, yes, false)?
            else {
                bail!("cancelled");
            };
            let reg = Registry::load(&home)?;
            let clipboard_sync = clipboard_policy(args.clipboard_sync.as_deref(), &reg, &name)?;
            crate::ssh::register(
                &home,
                &name,
                &target,
                port,
                &domain,
                &boot.socket,
                Some(clipboard_sync),
                crate::ssh::Saved {
                    jump,
                    forwards: Some((local, remote, forward_agent)),
                },
            )?;
            let mut conn = crate::ssh::open_conn(&domain)?;
            let info = conn.call("server.info", json!({}))?;
            let sessions = session_count(&mut conn)?;
            let v = json!({
                "name": name,
                "transport": "ssh",
                "native": true,
                "target": target,
                "remote_socket": boot.socket,
                "started": boot.started,
                "server": info,
                "sessions": sessions,
            });
            ctx.out(&v, || connected_line(&name, &target, &info, sessions))?;
            Ok(0)
        }
        Some(ConnectSub::Ssh {
            target,
            port,
            remote_home,
            remote_bin,
            options,
            local,
            remote,
            forward_agent,
            jump,
            ..
        }) => {
            if !local.is_empty() || !remote.is_empty() || forward_agent || jump.is_some() {
                bail!(
                    "-L, -R, -A and -J are for the native client; with --openssh put them in ~/.ssh/config"
                );
            }
            let name = match args.name {
                Some(n) => {
                    if !valid_name(&n) {
                        bail!("bad server name {n:?}: use 1-32 letters, digits, '.', '_' or '-'");
                    }
                    n
                }
                None => default_name(&target)?,
            };
            let (local_sock, ctl_path) = ssh::paths(&home, &name);
            let mut spec = SshSpec::new(&target, port, &ctl_path);
            spec.remote_home = remote_home;
            spec.remote_bin = remote_bin;
            spec.options = options;
            let interactive = std::io::stdin().is_terminal();
            let boot = ssh::establish(&spec, &local_sock, interactive)?;
            let remote_socket = boot.socket;
            spec.remote_socket = Some(remote_socket.clone());

            let local_sock_str = local_sock.to_string_lossy().into_owned();
            let mut reg = Registry::load(&home)?;
            let clipboard_sync = clipboard_policy(args.clipboard_sync.as_deref(), &reg, &name)?;
            reg.upsert(ServerEntry {
                name: name.clone(),
                transport: Transport::Ssh {
                    socket: local_sock_str.clone(),
                    ssh: spec,
                },
                added_at: lb_remote::now_s(),
                clipboard_sync,
            })?;
            reg.save(&home)?;

            let mut conn = Conn::unix(&local_sock).with_context(|| {
                format!(
                    "connecting to forwarded socket {} for server {name}",
                    local_sock.display()
                )
            })?;
            let info = conn.call("server.info", json!({}))?;
            let sessions = session_count(&mut conn)?;
            let v = json!({
                "name": name,
                "transport": "ssh",
                "target": target,
                "socket": local_sock_str,
                "remote_socket": remote_socket,
                "started": boot.started,
                "server": info,
                "sessions": sessions,
            });
            ctx.out(&v, || connected_line(&name, &target, &info, sessions))?;
            Ok(0)
        }
        None => {
            let url = args
                .url
                .ok_or_else(|| anyhow!("usage: lb connect ssh [user@]host | lb connect URL"))?;
            let parsed = WsUrl::parse(&url, lb_proto::DEFAULT_PORT)?;
            let name = match args.name {
                Some(n) => {
                    if !valid_name(&n) {
                        bail!("bad server name {n:?}: use 1-32 letters, digits, '.', '_' or '-'");
                    }
                    n
                }
                None => default_name(&parsed.host)?,
            };
            let token = ctx.token();
            let fp_arg = ctx.fingerprint();
            let mut conn = Conn::websocket(&url, token.as_deref(), &home, fp_arg.as_deref())?;
            let info = conn.call("server.info", json!({}))?;
            let sessions = session_count(&mut conn)?;
            let hp = parsed.host_port();
            let pinned_fp = if parsed.tls {
                KnownServers::load(&home)?
                    .get(&hp)
                    .map(|k| k.fingerprint.clone())
                    .or_else(|| fp_arg.as_deref().and_then(lb_remote::pin::normalize))
            } else {
                None
            };
            let stored_url = parsed.full();
            let mut reg = Registry::load(&home)?;
            let clipboard_sync = clipboard_policy(args.clipboard_sync.as_deref(), &reg, &name)?;
            reg.upsert(ServerEntry {
                name: name.clone(),
                transport: Transport::Ws {
                    url: stored_url.clone(),
                    token,
                    fingerprint: pinned_fp.clone(),
                },
                added_at: lb_remote::now_s(),
                clipboard_sync,
            })?;
            reg.save(&home)?;
            let v = json!({
                "name": name,
                "transport": "ws",
                "url": stored_url,
                "host_port": hp,
                "fingerprint": pinned_fp,
                "server": info,
                "sessions": sessions,
            });
            ctx.out(&v, || connected_line(&name, &hp, &info, sessions))?;
            Ok(0)
        }
    }
}

pub fn disconnect(ctx: &Ctx, name: &str, forget: bool) -> Result<i32> {
    let home = ctx.home()?;
    let mut reg = Registry::load(&home)?;
    let entry = reg
        .get(name)
        .ok_or_else(|| unknown_server_err(name, &reg))?
        .clone();
    let (transport, forgot) = match &entry.transport {
        Transport::Ssh { socket, ssh: spec } => {
            if spec.native {
                // No master to stop: sessions belong to the processes that opened them.
                let _ = std::fs::remove_file(socket);
            } else {
                ssh::teardown(spec, Path::new(socket));
            }
            if forget {
                reg.remove(name);
                reg.save(&home)?;
            }
            ("ssh", forget)
        }
        Transport::Ws { .. } => {
            reg.remove(name);
            reg.save(&home)?;
            ("ws", true)
        }
    };
    ctx.out(
        &json!({ "name": name, "transport": transport, "forgot": forgot }),
        || {
            if forgot && transport == "ssh" {
                format!("disconnected and forgot {name}")
            } else if transport == "ws" {
                format!("removed {name}")
            } else {
                format!("disconnected {name}")
            }
        },
    )?;
    Ok(0)
}

pub fn servers(ctx: &Ctx) -> Result<i32> {
    let home = ctx.home()?;
    let reg = Registry::load(&home)?;
    let mut json_entries = Vec::with_capacity(reg.servers.len());
    let mut rows: Vec<(&str, &str, &str, &str)> = Vec::with_capacity(reg.servers.len());
    for entry in &reg.servers {
        let (transport, target, up) = match &entry.transport {
            Transport::Ssh { ssh: spec, .. } if spec.native => ("ssh", spec.target.as_str(), None),
            Transport::Ssh { socket, ssh: spec } => {
                let is_up = Conn::unix(Path::new(socket)).is_ok();
                ("ssh", spec.target.as_str(), Some(is_up))
            }
            Transport::Ws { url, .. } => ("ws", url.as_str(), None),
        };
        let status = match up {
            Some(true) => "up",
            Some(false) => "down",
            None => "-",
        };
        rows.push((entry.name.as_str(), transport, target, status));
        let mut v = serde_json::to_value(entry)?;
        if let Some(m) = v.as_object_mut() {
            m.insert("up".to_string(), json!(up));
            // Tokens stay in servers.json (0600); never in output that ends up in logs.
            let had = m.remove("token").is_some();
            if matches!(entry.transport, Transport::Ws { .. }) {
                m.insert("has_token".to_string(), json!(had));
            }
        }
        json_entries.push(v);
    }
    let out = json!({ "version": reg.version, "servers": json_entries });
    ctx.out(&out, || {
        if rows.is_empty() {
            return "no servers registered (try: lb connect ssh user@host)".into();
        }
        let nw = rows
            .iter()
            .map(|r| r.0.len())
            .max()
            .unwrap_or(0)
            .max("NAME".len());
        let tw = rows
            .iter()
            .map(|r| r.1.len())
            .max()
            .unwrap_or(0)
            .max("TRANSPORT".len());
        let uw = rows
            .iter()
            .map(|r| r.2.len())
            .max()
            .unwrap_or(0)
            .max("TARGET/URL".len());
        let mut s = format!(
            "{:<nw$}  {:<tw$}  {:<uw$}  STATUS\n",
            "NAME", "TRANSPORT", "TARGET/URL"
        );
        for (name, tr, tgt, st) in rows {
            s.push_str(&format!("{name:<nw$}  {tr:<tw$}  {tgt:<uw$}  {st}\n"));
        }
        s
    })?;
    Ok(0)
}

pub fn known(ctx: &Ctx, cmd: Option<KnownCmd>) -> Result<i32> {
    let home = ctx.home()?;
    match cmd.unwrap_or(KnownCmd::List) {
        KnownCmd::List => {
            let ks = KnownServers::load(&home)?;
            let mut map = serde_json::Map::new();
            let mut rows: Vec<(&str, &str)> = Vec::new();
            for (hp, k) in ks.list() {
                rows.push((hp.as_str(), k.fingerprint.as_str()));
                map.insert(hp.clone(), serde_json::to_value(k)?);
            }
            let out = json!({ "version": 1, "servers": map });
            ctx.out(&out, || {
                if rows.is_empty() {
                    return "no known servers".into();
                }
                let hw = rows
                    .iter()
                    .map(|r| r.0.len())
                    .max()
                    .unwrap_or(0)
                    .max("HOST:PORT".len());
                let mut s = format!("{:<hw$}  FINGERPRINT\n", "HOST:PORT");
                for (hp, fp) in rows {
                    s.push_str(&format!("{hp:<hw$}  {fp}\n"));
                }
                s
            })?;
            Ok(0)
        }
        KnownCmd::Forget { host_port } => {
            let mut ks = KnownServers::load(&home)?;
            if !ks.remove(&host_port) {
                bail!("no known server {host_port:?}");
            }
            ks.save()?;
            ctx.out(&json!({ "host_port": host_port, "removed": true }), || {
                format!("forgot {host_port}")
            })?;
            Ok(0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn only_a_server_that_does_not_answer_is_tried_again() {
        let home = lb_common::testdir::TestDir::new("again");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let fails = || {
            Conn::websocket(&url, Some("token"), &home, None)
                .map(drop)
                .unwrap_err()
        };
        let no = std::thread::spawn(move || {
            // A tunnel to a server that is not there.
            drop(listener.accept().unwrap());
            let (mut s, _) = listener.accept().unwrap();
            let _ = s.read(&mut [0; 4096]);
            s.write_all(b"HTTP/1.1 401 Unauthorized\r\ncontent-length: 0\r\n\r\n")
                .unwrap();
            // Reads until the other end is gone, and then nobody listens any more.
            let _ = s.read(&mut [0; 4096]);
        });
        let e = fails();
        assert!(nobody_answered(&e), "{e:#}");
        let e = fails();
        assert!(!nobody_answered(&e), "{e:#}");
        no.join().unwrap();
        let e = fails();
        assert!(nobody_answered(&e), "{e:#}");
    }

    #[test]
    fn clipboard_policy_defaults_to_receive_and_is_kept_on_reconnect() {
        let mut reg = Registry::default();
        assert_eq!(
            clipboard_policy(None, &reg, "a").unwrap(),
            ClipboardSync::Receive
        );
        assert!(clipboard_policy(Some("all"), &reg, "a").is_err());
        reg.upsert(ServerEntry {
            name: "a".into(),
            transport: Transport::Ws {
                url: "ws://a".into(),
                token: None,
                fingerprint: None,
            },
            added_at: 0,
            clipboard_sync: ClipboardSync::Both,
        })
        .unwrap();
        assert_eq!(
            clipboard_policy(None, &reg, "a").unwrap(),
            ClipboardSync::Both
        );
        assert_eq!(
            clipboard_policy(Some("off"), &reg, "a").unwrap(),
            ClipboardSync::Off
        );
    }

    #[test]
    fn default_names() {
        assert_eq!(default_name("me@devbox.local").unwrap(), "devbox.local");
        assert_eq!(default_name("box").unwrap(), "box");
        assert_eq!(default_name("me@my box!_1").unwrap(), "mybox_1");
        assert_eq!(default_name("..--a.b").unwrap(), "a.b");
        assert_eq!(default_name("a".repeat(50).as_str()).unwrap().len(), 32);
        assert!(default_name("...").is_err());
        assert!(default_name("me@").is_err());
    }
}
