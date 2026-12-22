//! `lb forward`: forward a local TCP port to a loopback port on a local or remote server.

use crate::{Ctx, home};
use anyhow::{Context, Result, bail};
use clap::Args;
use lb_remote::client::Endpoint;
use lb_remote::forward::ForwardEvent;
use lb_remote::registry::{Registry, Transport};
use lb_remote::url::WsUrl;
use serde_json::json;
#[cfg(unix)]
use std::io::IsTerminal;
use std::io::Write;
use std::path::PathBuf;

#[derive(Args)]
pub struct ForwardArgs {
    /// Port to connect to on the server's side.
    pub port: u16,
    /// Local port to listen on (default: same as PORT; 0 picks a free port).
    #[arg(long)]
    pub local_port: Option<u16>,
    /// Host to connect to on the server's side (loopback hosts only).
    #[arg(long, default_value = "127.0.0.1")]
    pub host: String,
    /// Local address to bind.
    #[arg(long, default_value = "127.0.0.1")]
    pub bind: String,
}

pub fn run(ctx: &Ctx, args: ForwardArgs) -> Result<i32> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("starting async runtime")?;
    rt.block_on(run_async(ctx, args))
}

fn resolve_endpoint(ctx: &Ctx) -> Result<(Endpoint, String)> {
    let home = ctx.home()?;
    let Some(server) = ctx.remote() else {
        // Ensure the local server is running, then drop the sync connection.
        let conn = home::connect_or_start(&home)?;
        drop(conn);
        let default = home.join("ladybird.sock");
        let sock = if default.exists() {
            default
        } else {
            home::read_server_file(&home)
                .map(|sf| PathBuf::from(sf.socket))
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(default)
        };
        return Ok((Endpoint::Unix(sock), "local".to_string()));
    };

    if server.contains("://") {
        let url = WsUrl::parse(&server, lb_proto::DEFAULT_PORT)?;
        let token = ctx.token();
        url.check_token_policy(token.is_some())?;
        let label = url.host_port();
        return Ok((
            Endpoint::Ws {
                url,
                token,
                home,
                fingerprint: ctx.fingerprint(),
            },
            label,
        ));
    }

    let reg = Registry::load(&home)?;
    let Some(entry) = reg.get(&server) else {
        bail!(
            "unknown server {server:?} (not in servers.json; pass a ws:// or wss:// URL or register it)"
        );
    };
    match &entry.transport {
        Transport::Ssh { socket, ssh } => {
            let sock = PathBuf::from(socket);
            #[cfg(windows)]
            {
                let _ = (ssh, sock);
                bail!("ssh servers forward a Unix socket, which Windows lacks; use a wss:// URL")
            }
            #[cfg(unix)]
            {
                if std::os::unix::net::UnixStream::connect(&sock).is_err() {
                    lb_remote::ssh::establish(ssh, &sock, std::io::stdin().is_terminal())?;
                }
                Ok((Endpoint::Unix(sock), server))
            }
        }
        Transport::Ws {
            url,
            token,
            fingerprint,
        } => {
            let parsed = WsUrl::parse(url, lb_proto::DEFAULT_PORT)?;
            let tok = ctx.token().or_else(|| token.clone());
            parsed.check_token_policy(tok.is_some())?;
            let fp = ctx.fingerprint().or_else(|| fingerprint.clone());
            Ok((
                Endpoint::Ws {
                    url: parsed,
                    token: tok,
                    home,
                    fingerprint: fp,
                },
                server,
            ))
        }
    }
}

fn format_bind_addr(bind: &str, port: u16) -> String {
    if bind.contains(':') && !bind.starts_with('[') {
        format!("[{bind}]:{port}")
    } else {
        format!("{bind}:{port}")
    }
}

async fn run_async(ctx: &Ctx, args: ForwardArgs) -> Result<i32> {
    let (ep, server_label) = resolve_endpoint(ctx)?;
    let local_port = args.local_port.unwrap_or(args.port);
    let bind_addr = format_bind_addr(&args.bind, local_port);
    let listener = match tokio::net::TcpListener::bind(&bind_addr).await {
        Ok(l) => l,
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            bail!(
                "local port {local_port} on {} is already in use; choose another with --local-port <PORT> (or --local-port 0)",
                args.bind
            );
        }
        Err(e) => return Err(e).with_context(|| format!("binding {bind_addr}")),
    };
    let local_addr = listener
        .local_addr()
        .context("reading local bind address")?;

    let banner = json!({
        "local": local_addr.to_string(),
        "remote_port": args.port,
    });
    ctx.out(&banner, || {
        format!(
            "forwarding http://{local_addr} -> {server_label}:{} (ctrl-c to stop)",
            args.port
        )
    })?;
    let _ = std::io::stdout().flush();

    tokio::select! {
        res = lb_remote::forward::run(ep, listener, args.host, args.port, |ev| {
            match ev {
                ForwardEvent::Opened { channel, peer } => {
                    eprintln!("lb forward: opened #{channel} from {peer}");
                }
                ForwardEvent::Closed { channel, bytes_up, bytes_down } => {
                    eprintln!("lb forward: closed #{channel} (up {bytes_up}B, down {bytes_down}B)");
                }
                ForwardEvent::Error(msg) => {
                    eprintln!("lb forward: {msg}");
                }
            }
        }) => {
            res?;
        }
        sig = tokio::signal::ctrl_c() => {
            sig.context("waiting for ctrl-c")?;
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct TestCli {
        #[command(flatten)]
        args: ForwardArgs,
    }

    #[test]
    fn bind_addr_formats() {
        assert_eq!(format_bind_addr("127.0.0.1", 8080), "127.0.0.1:8080");
        assert_eq!(format_bind_addr("::1", 8080), "[::1]:8080");
        assert_eq!(format_bind_addr("[::1]", 8080), "[::1]:8080");
    }

    #[test]
    fn forward_args_parse() {
        let c = TestCli::try_parse_from(["lb-forward", "3000"]).unwrap();
        assert_eq!(c.args.port, 3000);
        assert_eq!(c.args.local_port, None);
        assert_eq!(c.args.host, "127.0.0.1");
        assert_eq!(c.args.bind, "127.0.0.1");

        let c = TestCli::try_parse_from([
            "lb-forward",
            "3000",
            "--local-port",
            "0",
            "--host",
            "::1",
            "--bind",
            "127.0.0.1",
        ])
        .unwrap();
        assert_eq!(c.args.port, 3000);
        assert_eq!(c.args.local_port, Some(0));
        assert_eq!(c.args.host, "::1");
        assert_eq!(c.args.bind, "127.0.0.1");
    }
}
