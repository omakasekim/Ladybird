//! `lb ssh HOST`: a pane on any SSH host in one step, with the native SSH client (russh,
//! `lb_remote::native`). Nothing needs to be installed on the host beforehand.
//!
//! - **bootstrap** (default): find or start `ladybirdd` there (PATH, `~/.local/bin`). When it is
//!   missing, offer to upload the matching Linux tarball from a local `dist/` (never
//!   downloaded; sha256 checked here and there), then open a new tab on it and attach. The
//!   pane lives in the remote server: a dropped connection is retried with backoff and the
//!   same pane is attached again.
//! - **plain** (`--plain`, or chosen at the install question): a remote PTY shell, no server.
//!   It does not survive a disconnect, and says so.
//!
//! Host keys: strict known_hosts; an unknown key is shown with its fingerprint and needs a typed
//! `yes` on the terminal; a changed key is refused. No X11.
//!
//! Also (v0.6): `-L`/`-R` port forwards (and `LocalForward`/`RemoteForward` from ~/.ssh/config),
//! re-established after a reconnect; `-A` agent forwarding (opt-in, never to jump hosts; in
//! bootstrap mode new panes get `SSH_AUTH_SOCK` pointing at a link that survives reconnects);
//! `-J` jump hosts; `-N` forwards only. A dropped connection is retried for `--reconnect-for`
//! seconds (default 600) before giving up; the remote pane keeps running either way.

use crate::Ctx;
use crate::conn::Conn;
use anyhow::{Context, Result, anyhow, bail};
use clap::Args;
use lb_remote::native::{
    Agent, ConnectOptions, Domain, DomainEvent, HostKeyPrompt, LocalForward, PassphrasePrompt,
    Route, Session, SshError,
};
use lb_remote::registry::{Registry, ServerEntry, Transport, valid_name};
use lb_remote::ssh::SshSpec;
use lb_remote::ssh_config::{ForwardSpec, SshConfig};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

#[derive(Args)]
pub struct SshArgs {
    /// `[user@]host[:port]` or a Host alias from ~/.ssh/config.
    pub dest: String,
    /// Plain remote shell, no Ladybird server (does not survive a disconnect).
    #[arg(long)]
    pub plain: bool,
    /// Upload and install ladybirdd from a local release tarball when the host has none.
    #[arg(long)]
    pub install: bool,
    /// Answer yes to the install question (never to host keys).
    #[arg(short = 'y', long)]
    pub yes: bool,
    /// SSH port (overrides ~/.ssh/config).
    #[arg(short = 'p', long)]
    pub port: Option<u16>,
    /// Remote user (overrides ~/.ssh/config).
    #[arg(short = 'l', long)]
    pub user: Option<String>,
    /// Name in servers.json (default: the host part).
    #[arg(long)]
    pub name: Option<String>,
    /// Remote LADYBIRD_HOME.
    #[arg(long)]
    pub remote_home: Option<String>,
    /// Path to ladybirdd on the remote host.
    #[arg(long)]
    pub remote_bin: Option<String>,
    /// Attach to this existing remote pane instead of opening a new tab.
    #[arg(long, value_name = "PANE")]
    pub attach: Option<String>,
    /// Do not use ssh-agent (identity files only).
    #[arg(long)]
    pub no_agent: bool,
    /// Pass pane output to this terminal unfiltered (as `lb attach --raw`).
    #[arg(long)]
    pub raw: bool,
    /// Local forward: listen here on [BIND:]PORT and connect to HOST:HOSTPORT from the remote
    /// host (repeatable; BIND defaults to loopback).
    #[arg(short = 'L', value_name = "[BIND:]PORT:HOST:HOSTPORT")]
    pub local: Vec<String>,
    /// Remote forward: the remote host listens on [BIND:]PORT (its loopback by default, 0 picks
    /// a port) and connections come to HOST:HOSTPORT here (repeatable).
    #[arg(short = 'R', value_name = "[BIND:]PORT:HOST:HOSTPORT")]
    pub remote: Vec<String>,
    /// Forward ssh-agent to the host (opt-in; never to jump hosts). Anyone with root there can
    /// use your keys while connected.
    #[arg(short = 'A', long = "forward-agent")]
    pub forward_agent: bool,
    /// Jump hosts, as `ssh -J` (`a,b` or `none`); replaces ProxyJump from ~/.ssh/config.
    #[arg(short = 'J', long = "jump", value_name = "HOSTS")]
    pub jump: Option<String>,
    /// Only the forwards: no pane, no remote server (as `ssh -N`). Runs until interrupted.
    #[arg(short = 'N')]
    pub no_pane: bool,
    /// Keep retrying a dropped connection for this many seconds before giving up (0: once).
    #[arg(long, value_name = "SECS", default_value_t = 600)]
    pub reconnect_for: u64,
    /// Command for the new remote pane (default: the remote login shell).
    #[arg(last = true)]
    pub command: Vec<String>,
}

/// The runtime behind native SSH in this (otherwise synchronous) process. Multi-threaded, so
/// channel pumps keep running while the main thread blocks on a socket.
pub fn runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("lb-ssh")
            .enable_all()
            .build()
            .unwrap_or_else(|e| panic!("tokio runtime: {e}"))
    })
}

/// The controlling terminal, when there is one (prompts never go through stdin/stdout, which
/// may be pipes).
fn tty() -> Option<std::fs::File> {
    if std::env::var_os("LB_SSH_NO_TTY").is_some() {
        return None;
    }
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .ok()
}

pub fn interactive() -> bool {
    tty().is_some()
}

/// Ask on the terminal; `None` without one, and while a pane has it.
fn ask(question: &str, hide: bool) -> Option<String> {
    if crate::attach::active() {
        // Every key is for the pane.
        return None;
    }
    let mut t = tty()?;
    t.write_all(question.as_bytes()).ok()?;
    t.flush().ok()?;
    #[cfg(unix)]
    let restore = if hide {
        use rustix::termios::{self, LocalModes, OptionalActions};
        let orig = termios::tcgetattr(&t).ok();
        if let Some(o) = &orig {
            let mut quiet = o.clone();
            quiet.local_modes.remove(LocalModes::ECHO);
            let _ = termios::tcsetattr(&t, OptionalActions::Flush, &quiet);
        }
        orig
    } else {
        None
    };
    #[cfg(not(unix))]
    let _ = hide;
    let mut line = String::new();
    let read = std::io::BufReader::new(t.try_clone().ok()?).read_line(&mut line);
    #[cfg(unix)]
    if let Some(o) = restore {
        let _ = rustix::termios::tcsetattr(&t, rustix::termios::OptionalActions::Flush, &o);
        let _ = t.write_all(b"\n");
    }
    read.ok()?;
    Some(line.trim_end_matches(['\r', '\n']).to_string())
}

/// [`options`] for an interactive `lb ssh`: agent forwarding as asked, and progress lines
/// (reconnects, forwards that failed) on stderr, or on the last line while a pane has the terminal.
fn session_options(no_agent: bool, forward_agent: bool, label: &str) -> ConnectOptions {
    let mut o = options(no_agent);
    o.forward_agent = forward_agent;
    let label = label.to_string();
    o.events = Some(Arc::new(move |e| {
        let text = match e {
            DomainEvent::Reconnecting { attempt, delay, .. } => {
                let when = format!("in {:.1} s (attempt {attempt})", delay.as_secs_f32());
                // A pane says itself that the connection is lost, and how to stop waiting. That stays.
                if crate::attach::next_try(&when) {
                    return;
                }
                format!("{label}: reconnecting {when}")
            }
            DomainEvent::Connected { connects } if connects > 1 => format!("{label}: reconnected"),
            DomainEvent::Connected { .. } => return,
            DomainEvent::ForwardFailed { forward, error } => format!("{label}: {forward}: {error}"),
            DomainEvent::ForwardRestored { forward } => {
                format!("{label}: {forward}: works again")
            }
        };
        if !crate::attach::notice(&text) {
            eprint!("\r\n[{text}]\r\n");
        }
    }));
    o
}

/// Connect options for the CLI: host keys and passphrases asked on the terminal when there is
/// one. A host key needs the word `yes` (as OpenSSH asks).
pub fn options(no_agent: bool) -> ConnectOptions {
    let mut o = ConnectOptions {
        agent: if no_agent { Agent::Off } else { Agent::Env },
        ..Default::default()
    };
    if interactive() {
        let prompt: HostKeyPrompt = Arc::new(|q| {
            Box::pin(async move {
                tokio::task::spawn_blocking(move || {
                    let text = format!(
                        "{}\nAre you sure you want to trust it and continue connecting (yes/no)? ",
                        q.text()
                    );
                    loop {
                        match ask(&text, false).map(|a| a.to_ascii_lowercase()) {
                            Some(a) if a == "yes" => return true,
                            Some(a) if a == "no" || a.is_empty() => return false,
                            Some(_) => continue,
                            None => return false,
                        }
                    }
                })
                .await
                .unwrap_or(false)
            })
        });
        let pass: PassphrasePrompt = Arc::new(|path| {
            Box::pin(async move {
                tokio::task::spawn_blocking(move || {
                    ask(&format!("Enter passphrase for {}: ", path.display()), true)
                        .filter(|p| !p.is_empty())
                })
                .await
                .ok()
                .flatten()
            })
        });
        o.prompt = Some(prompt);
        o.passphrase = Some(pass);
    }
    o
}

/// Resolve `dest` through ~/.ssh/config (`jump`: a `-J` override), warning about settings the
/// native client ignores.
pub fn route(
    dest: &str,
    port: Option<u16>,
    user: Option<&str>,
    jump: Option<&str>,
) -> Result<Route> {
    let cfg = SshConfig::load_user()?;
    let d = lb_remote::ssh_config::Dest::parse(dest)?;
    let hc = cfg.resolve(&d.host);
    if hc.forward_x11 {
        eprintln!(
            "lb: ~/.ssh/config asks for X11 forwarding for {}; the native client never forwards it",
            d.host
        );
    }
    Route::resolve_jump(dest, &cfg, port, user, jump)
}

/// Parse `-L`/`-R` values (all of them, before anything connects).
pub fn parse_forwards(list: &[String], flag: &str) -> Result<Vec<ForwardSpec>> {
    list.iter()
        .map(|s| ForwardSpec::parse(s).with_context(|| format!("{flag} {s}")))
        .collect()
}

/// A Domain for a servers.json entry made by `lb ssh` / native `lb connect ssh`.
pub fn domain_for(spec: &SshSpec) -> Result<Domain> {
    let r = route(&spec.target, spec.port, None, spec.jump.as_deref())?;
    let mut d = Domain::new(r, options(false));
    d.remote_home = spec.remote_home.clone();
    d.remote_bin = spec.remote_bin.clone();
    Ok(d)
}

/// A sync [`Conn`] to the domain's remote server (a socketpair pumped over the SSH channel).
#[cfg(unix)]
pub fn open_conn(domain: &Domain) -> Result<Conn> {
    let s = runtime().block_on(domain.open_unix())?;
    let s = s.into_std()?;
    s.set_nonblocking(false)?;
    Ok(Conn::from_unix_stream(s))
}

#[cfg(not(unix))]
pub fn open_conn(_domain: &Domain) -> Result<Conn> {
    bail!("native SSH domains need Unix sockets on this platform")
}

pub enum Ready {
    Server(lb_remote::ssh::Bootstrap),
    /// The user chose a plain shell at the install question.
    Plain,
}

fn human_size(n: u64) -> String {
    format!("{:.1} MB", n as f64 / 1_000_000.0)
}

/// Find or start the remote server; when it is missing, offer the local tarball (or plain mode).
pub fn ensure_server(
    domain: &mut Domain,
    home: &std::path::Path,
    install: bool,
    yes: bool,
    allow_plain: bool,
) -> Result<Ready> {
    let rt = runtime();
    let (os, arch) = match rt.block_on(domain.bootstrap()) {
        Ok(b) => return Ok(Ready::Server(b)),
        Err(e) => match e.downcast_ref::<SshError>() {
            Some(SshError::ServerMissing { os, arch }) => (os.clone(), arch.clone()),
            _ => return Err(e),
        },
    };
    let host = domain.route.target.alias.clone();
    let plain_hint = if allow_plain {
        format!(", or use `lb ssh --plain {host}`")
    } else {
        String::new()
    };
    if os != "Linux" {
        bail!(
            "ladybirdd is not installed on {host} ({os} {arch}) and there is no release tarball for {os}; install it there{plain_hint}"
        );
    }
    let a = lb_remote::release::linux_arch(&arch).ok_or_else(|| {
        anyhow!("ladybirdd is not installed on {host}, and {arch} has no Linux release{plain_hint}")
    })?;
    let dirs = lb_remote::release::search_dirs(Some(home));
    let Some(rel) = lb_remote::release::find(&dirs, lb_proto::VERSION, a)? else {
        bail!(
            "ladybirdd is not installed on {host} and no local ladybird-{}-{a}-linux.tar.gz was found (looked in {}); build one with scripts/package-linux.sh or set LADYBIRD_DIST{plain_hint}",
            lb_proto::VERSION,
            dirs.iter()
                .map(|d| d.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        );
    };
    let name = rel
        .tarball
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let go = if yes && install {
        true
    } else if !interactive() {
        bail!(
            "ladybirdd is not installed on {host}; rerun with --install --yes to upload {name} ({}){plain_hint}",
            human_size(rel.size)
        );
    } else {
        let q = format!(
            "ladybirdd is not installed on {host} ({os} {arch}).\nUpload {name} ({}, sha256 {}) and install ladybirdd and lb into ~/.local/bin there?\n[i]nstall{} / [c]ancel: ",
            human_size(rel.size),
            &rel.sha256[..16],
            if allow_plain {
                " / [p]lain shell (not persistent)"
            } else {
                ""
            }
        );
        match ask(&q, false)
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str()
        {
            "i" | "install" | "y" | "yes" => true,
            "p" | "plain" if allow_plain => return Ok(Ready::Plain),
            _ => bail!("cancelled"),
        }
    };
    if !go {
        bail!("cancelled");
    }
    eprintln!("lb: uploading {name} to {host}…");
    let bin = rt.block_on(domain.install(&rel))?;
    eprintln!("lb: installed {bin}");
    Ok(Ready::Server(rt.block_on(domain.bootstrap())?))
}

/// What a native servers.json entry carries besides the destination (v0.6). `None` in
/// `forwards` keeps what the entry already had (so `lb ssh` does not wipe the forwards that
/// `lb connect ssh -L ...` saved for the GUI).
#[derive(Default)]
pub struct Saved {
    pub jump: Option<String>,
    pub forwards: Option<(Vec<String>, Vec<String>, bool)>,
}

/// The servers.json entry for a native SSH server.
#[allow(clippy::too_many_arguments)]
pub fn register(
    home: &std::path::Path,
    name: &str,
    dest: &str,
    port: Option<u16>,
    domain: &Domain,
    remote_socket: &str,
    clipboard: Option<lb_remote::registry::ClipboardSync>,
    saved: Saved,
) -> Result<()> {
    let (local_sock, _) = lb_remote::ssh::paths(home, name);
    let mut spec = SshSpec::new(dest, port, std::path::Path::new(""));
    spec.native = true;
    spec.remote_home = domain.remote_home.clone();
    spec.remote_bin = domain.remote_bin.clone();
    spec.remote_socket = Some(remote_socket.to_string());
    spec.jump = saved.jump;
    let mut reg = Registry::load(home)?;
    match saved.forwards {
        Some((l, r, a)) => {
            spec.local_forwards = l;
            spec.remote_forwards = r;
            spec.forward_agent = a;
        }
        None => {
            if let Some(ServerEntry {
                transport: Transport::Ssh { ssh: old, .. },
                ..
            }) = reg.get(name)
                && old.native
            {
                spec.local_forwards = old.local_forwards.clone();
                spec.remote_forwards = old.remote_forwards.clone();
                spec.forward_agent = old.forward_agent;
            }
        }
    }
    let clipboard_sync = clipboard
        .or_else(|| reg.get(name).map(|e| e.clipboard_sync))
        .unwrap_or_default();
    reg.upsert(ServerEntry {
        name: name.to_string(),
        transport: Transport::Ssh {
            socket: local_sock.to_string_lossy().into_owned(),
            ssh: spec,
        },
        added_at: lb_remote::now_s(),
        clipboard_sync,
    })?;
    reg.save(home)
}

pub fn server_name(name: Option<String>, dest: &str) -> Result<String> {
    match name {
        Some(n) if valid_name(&n) => Ok(n),
        Some(n) => bail!("bad server name {n:?}: use 1-32 letters, digits, '.', '_' or '-'"),
        None => {
            let host = lb_remote::ssh_config::Dest::parse(dest)?.host;
            crate::connect::default_name(&host)
        }
    }
}

/// Start the `-L`/`-R` forwards (flags plus ~/.ssh/config's LocalForward/RemoteForward). A
/// forward that fails is reported and skipped, as ssh does without ExitOnForwardFailure.
fn start_forwards(
    domain: &Arc<Domain>,
    local: &[ForwardSpec],
    remote: &[ForwardSpec],
    label: &str,
) -> Vec<LocalForward> {
    let rt = runtime();
    let mut held = Vec::new();
    for f in local {
        match rt.block_on(domain.forward_local(f)) {
            Ok(lf) => {
                eprintln!(
                    "lb: -L {} -> {}:{} (from {label})",
                    lf.addr, f.host, f.host_port
                );
                held.push(lf);
            }
            Err(e) => eprintln!("lb: {e:#}"),
        }
    }
    for f in remote {
        match rt.block_on(domain.add_remote_forward(f)) {
            Ok(p) => eprintln!("lb: -R {label} port {p} -> {}:{} here", f.host, f.host_port),
            Err(e) => eprintln!("lb: {e:#}"),
        }
    }
    held
}

fn merged(config: &[ForwardSpec], flags: Vec<ForwardSpec>) -> Vec<ForwardSpec> {
    let mut out = flags;
    for f in config {
        if !out.contains(f) {
            out.push(f.clone());
        }
    }
    out
}

pub fn run(ctx: &Ctx, a: SshArgs) -> Result<i32> {
    let home = ctx.home()?;
    let local = parse_forwards(&a.local, "-L")?;
    let remote = parse_forwards(&a.remote, "-R")?;
    let r = route(&a.dest, a.port, a.user.as_deref(), a.jump.as_deref())?;
    if r.config_forward_agent && !a.forward_agent {
        eprintln!(
            "lb: ~/.ssh/config has ForwardAgent yes for {}; the native client forwards the agent only with -A",
            a.dest
        );
    }
    let local = merged(&r.local_forwards, local);
    let remote = merged(&r.remote_forwards, remote);
    let label = lb_remote::known_hosts::host_entry(&r.target.host, r.target.port);
    if a.no_pane && local.is_empty() && remote.is_empty() {
        bail!("-N needs at least one -L or -R forward");
    }
    let mut domain = Domain::new(r, session_options(a.no_agent, a.forward_agent, &label));
    domain.remote_home = a.remote_home.clone();
    domain.remote_bin = a.remote_bin.clone();
    let _enter = runtime().enter();
    if a.no_pane || a.plain {
        let domain = Arc::new(domain);
        runtime().block_on(domain.session())?;
        let _fw = start_forwards(&domain, &local, &remote, &label);
        let _watch = domain.watch(std::time::Duration::from_secs(1));
        if a.plain {
            return plain(&domain, &label);
        }
        eprintln!("lb: forwarding through {label} (no pane); Ctrl-C stops");
        loop {
            std::thread::park();
        }
    }
    domain.agent_link = a.forward_agent;
    let boot = match ensure_server(&mut domain, &home, a.install, a.yes, true)? {
        Ready::Plain => {
            let domain = Arc::new(domain);
            let _fw = start_forwards(&domain, &local, &remote, &label);
            let _watch = domain.watch(std::time::Duration::from_secs(1));
            return plain(&domain, &label);
        }
        Ready::Server(b) => b,
    };
    let name = server_name(a.name.clone(), &a.dest)?;
    let dest = match &a.user {
        Some(u) => format!(
            "{u}@{}",
            a.dest.rsplit_once('@').map_or(a.dest.as_str(), |x| x.1)
        ),
        None => a.dest.clone(),
    };
    register(
        &home,
        &name,
        &dest,
        a.port,
        &domain,
        &boot.socket,
        None,
        Saved {
            jump: a.jump.clone(),
            forwards: None,
        },
    )?;
    if boot.started {
        eprintln!("lb: started ladybirdd on {label}");
    }
    let domain = Arc::new(domain);
    let _fw = start_forwards(&domain, &local, &remote, &label);
    let _watch = (!remote.is_empty()).then(|| domain.watch(std::time::Duration::from_secs(1)));
    let agent_sock = domain.agent_socket();
    if a.forward_agent && agent_sock.is_none() {
        eprintln!("lb: agent forwarding is not available on {label}");
    }
    let mut conn = open_conn(&domain)?;
    let pane = match &a.attach {
        Some(p) => {
            if agent_sock.is_some() {
                eprintln!(
                    "lb: -A: an existing pane keeps its environment; new panes get SSH_AUTH_SOCK"
                );
            }
            p.clone()
        }
        None => {
            // `run` needs a command; a plain shell is a new tab.
            let (method, mut p) = match crate::command_value(&a.command) {
                Some(c) => ("run", json!({ "split": "tab", "command": c })),
                None => ("tab.create", json!({})),
            };
            // Servers from v0.7 on set it for every pane, however it is opened.
            if let Some(sock) = &agent_sock
                && let Some(m) = p.as_object_mut()
            {
                m.insert("env".into(), json!({ "SSH_AUTH_SOCK": sock }));
            }
            let res = match conn.call(method, p.clone()) {
                // A fresh host has no session a tab could go to.
                Err(e)
                    if method == "tab.create"
                        && e.downcast_ref::<crate::conn::ServerError>()
                            .is_some_and(|se| se.code == "not_found") =>
                {
                    if let Some(m) = p.as_object_mut() {
                        m.insert("name".into(), json!("main"));
                    }
                    conn.call("session.create", p)?
                }
                r => r?,
            };
            res.pointer("/pane/id")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("{method} returned no pane id"))?
                .to_string()
        }
    };
    if !crate::attach::is_tty() {
        // Scripted use: report the pane and leave it running.
        ctx.out(
            &json!({ "server": name, "pane": pane, "remote_socket": boot.socket }),
            || format!("{pane} on {name} (attach with: lb --server {name} attach {pane})"),
        )?;
        return Ok(0);
    }
    let patience = std::time::Duration::from_secs(a.reconnect_for);
    // The pane lives on the server, so nothing of it is lost when the connection breaks.
    let back = crate::attach::Back {
        connect: Arc::new(move || reconnect(&domain, patience)),
        command: format!("lb ssh {name} --attach"),
        name,
    };
    crate::attach::run(conn, &pane, ctx.home_flag(), a.raw, Some(back))
}

/// Reconnect for up to `patience` (the Domain backs off inside each try; between tries we wait
/// a little more). Host key and auth errors end it at once.
pub fn reconnect(domain: &Domain, patience: std::time::Duration) -> Result<Conn> {
    let until = std::time::Instant::now() + patience;
    loop {
        match open_conn(domain) {
            Ok(c) => return Ok(c),
            Err(e) if lb_remote::native::is_final(&e) || std::time::Instant::now() >= until => {
                return Err(e);
            }
            Err(_) => std::thread::sleep(std::time::Duration::from_secs(2)),
        }
    }
}

/// How a plain session ended.
#[cfg(unix)]
enum PlainEnd {
    Exit(u32),
    Signal(String),
    Lost,
}

/// Plain mode: a remote PTY shell in this terminal. Not persistent: a dropped connection ends it.
#[cfg(unix)]
fn plain(domain: &Domain, label: &str) -> Result<i32> {
    use lb_remote::native::russh::ChannelMsg;
    let rt = runtime();
    let session: Arc<Session> = rt.block_on(domain.session())?;
    let (cols, rows) = crate::attach::term_size().unwrap_or((80, 24));
    let term = std::env::var("TERM")
        .ok()
        .filter(|t| !t.is_empty() && t.bytes().all(|b| b.is_ascii_graphic()))
        .unwrap_or_else(|| "xterm-256color".into());
    let ch = rt.block_on(session.open_pty(&term, u32::from(cols), u32::from(rows)))?;
    eprintln!(
        "lb: plain SSH shell on {label} (no Ladybird server: it ends if the connection drops)"
    );
    let raw = if crate::attach::is_tty() {
        Some(crate::attach::RawMode::enter()?)
    } else {
        None
    };
    let (in_tx, mut in_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(16);
    std::thread::spawn(move || {
        use std::io::Read;
        let mut stdin = std::io::stdin().lock();
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            match stdin.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if in_tx.blocking_send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });
    let (win_tx, mut win_rx) = tokio::sync::mpsc::channel::<(u16, u16)>(4);
    if let Ok(mut signals) = signal_hook::iterator::Signals::new([signal_hook::consts::SIGWINCH]) {
        std::thread::spawn(move || {
            for _ in signals.forever() {
                if let Some(sz) = crate::attach::term_size()
                    && win_tx.blocking_send(sz).is_err()
                {
                    break;
                }
            }
        });
    }
    let end = rt.block_on(async move {
        let (mut rd, wr) = ch.split();
        // Input on its own: a remote program that does not read its input (a big paste) must
        // not keep us from showing its output.
        let input = async {
            let mut stdin_open = true;
            loop {
                tokio::select! {
                    d = in_rx.recv(), if stdin_open => match d {
                        Some(d) => {
                            if wr.data_bytes(d).await.is_err() {
                                break;
                            }
                        }
                        None => {
                            stdin_open = false;
                            let _ = wr.eof().await;
                        }
                    },
                    Some((c, r)) = win_rx.recv() => {
                        let _ = wr.window_change(u32::from(c), u32::from(r), 0, 0).await;
                    }
                    else => break,
                }
            }
            // The output decides when the session is over.
            std::future::pending::<()>().await
        };
        let output = async {
            let mut end = PlainEnd::Lost;
            while let Some(m) = rd.wait().await {
                match m {
                    ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. } => {
                        let mut o = std::io::stdout().lock();
                        if o.write_all(&data).and_then(|_| o.flush()).is_err() {
                            break;
                        }
                    }
                    ChannelMsg::ExitStatus { exit_status } => end = PlainEnd::Exit(exit_status),
                    ChannelMsg::ExitSignal { signal_name, .. } => {
                        end = PlainEnd::Signal(lb_remote::native::signal_name_text(&signal_name));
                    }
                    ChannelMsg::Close => break,
                    _ => {}
                }
            }
            end
        };
        tokio::select! {
            end = output => end,
            () = input => PlainEnd::Lost,
        }
    });
    drop(raw);
    match end {
        PlainEnd::Exit(c) => {
            eprintln!("\r\n[plain ssh session on {label} ended]");
            Ok(c as i32)
        }
        PlainEnd::Signal(s) => {
            eprintln!("\r\n[plain ssh session on {label} was ended by signal {s}]");
            Ok(i32::from(lb_remote::native::signal_exit_code(&s)))
        }
        PlainEnd::Lost => {
            eprintln!(
                "\r\n[connection to {label} lost: plain sessions are not persistent; use `lb ssh` without --plain for a pane that survives]"
            );
            Ok(255)
        }
    }
}

#[cfg(not(unix))]
fn plain(_domain: &Domain, _label: &str) -> Result<i32> {
    bail!("lb ssh --plain needs a Unix terminal")
}

/// Used by `connect_remote`: open a native entry (prompting only on a terminal).
pub fn connect_native(spec: &SshSpec, name: &str) -> Result<Conn> {
    // The session must outlive the returned Conn (its channel is pumped by the runtime): the Domain
    // stays for the rest of this short-lived process, and knows the way when it is needed again.
    static DOMAINS: Mutex<BTreeMap<String, Arc<Domain>>> = Mutex::new(BTreeMap::new());
    let mut domains = DOMAINS.lock().unwrap_or_else(PoisonError::into_inner);
    let domain = match domains.get(name) {
        Some(d) => d.clone(),
        None => {
            let d = Arc::new(domain_for(spec).with_context(|| format!("server {name}"))?);
            domains.insert(name.to_owned(), d.clone());
            d
        }
    };
    drop(domains);
    open_conn(&domain).with_context(|| format!("connecting to {name} over ssh"))
}
