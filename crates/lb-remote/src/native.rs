//! Native SSH client (russh, pure Rust): SSH domains with nothing but sshd on the remote host.
//!
//! - [`Route::resolve`] reads `~/.ssh/config` (HostName, User, Port, IdentityFile, ProxyJump with
//!   one hop) into the endpoints to dial.
//! - [`Session::connect`] verifies the host key against known_hosts (strict: a changed or revoked
//!   key is refused, an unknown key is accepted only through [`ConnectOptions::prompt`], which
//!   shows the fingerprint), then authenticates with ssh-agent keys and identity files.
//! - [`Domain`] keeps one session per server, finds or starts the remote `ladybirdd`
//!   ([`Session::bootstrap`]) and opens `direct-streamlocal` channels to its socket, reconnecting
//!   with backoff when the connection drops.
//! - [`Session::install`] uploads a verified local Linux tarball ([`crate::release`]).
//! - [`Session::open_pty`] is "plain" mode: a remote shell with no Ladybird server.
//!
//! Never requested: agent forwarding, X11, remote port forwards. Every channel the server tries
//! to open towards us is rejected. Keys, passphrases and tokens are never logged or printed;
//! errors name key files and fingerprints only.

pub use russh;

use crate::known_hosts::{self, HostKeyStatus};
use crate::release::Release;
use crate::ssh::{Bootstrap, parse_bootstrap, script_with};
use crate::ssh_config::{Dest, SshConfig, expand_tilde, expand_tokens, home_dir, local_user};
use anyhow::{Context, Result, anyhow, bail};
use russh::client::{self, Handle, Msg};
use russh::keys::agent::AgentIdentity;
use russh::keys::agent::client::AgentClient;
use russh::keys::{PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate};
use russh::{Channel, ChannelMsg, ChannelStream};
use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// One SSH server to dial.
#[derive(Clone, Debug, PartialEq)]
pub struct Endpoint {
    /// What the user typed (config alias), for messages.
    pub alias: String,
    /// The host name to dial and look up in known_hosts.
    pub host: String,
    pub port: u16,
    pub user: String,
    pub identity_files: Vec<PathBuf>,
    pub identities_only: bool,
    pub known_hosts: Vec<PathBuf>,
}

/// The target and, with `ProxyJump`, the one hop in front of it.
#[derive(Clone, Debug, PartialEq)]
pub struct Route {
    pub target: Endpoint,
    pub jump: Option<Endpoint>,
}

fn endpoint(dest: &Dest, cfg: &SshConfig, home: &Path) -> Result<(Endpoint, Option<String>)> {
    let hc = cfg.resolve(&dest.host);
    if hc.proxy_command.is_some() && hc.proxy_jump.is_none() {
        bail!(
            "{}: ProxyCommand is not supported by the native SSH client; use ProxyJump",
            dest.host
        );
    }
    if hc.proxy_jump_hops > 1 {
        bail!(
            "{}: ProxyJump has {} hops; the native SSH client supports one",
            dest.host,
            hc.proxy_jump_hops
        );
    }
    let port = dest.port.or(hc.port).unwrap_or(22);
    let user = dest
        .user
        .clone()
        .or(hc.user.clone())
        .unwrap_or_else(local_user);
    let host = match &hc.host_name {
        Some(h) => expand_tokens(h, &dest.host, port, &user, home),
        None => dest.host.clone(),
    };
    let expand = |v: &str| expand_tilde(&expand_tokens(v, &host, port, &user, home), home);
    let mut identity_files: Vec<PathBuf> = hc.identity_files.iter().map(|f| expand(f)).collect();
    if identity_files.is_empty() {
        identity_files = ["id_ed25519", "id_ecdsa", "id_rsa"]
            .iter()
            .map(|n| home.join(".ssh").join(n))
            .collect();
    }
    let mut known_hosts: Vec<PathBuf> = hc
        .user_known_hosts_files
        .iter()
        .map(|f| expand(f))
        .collect();
    if known_hosts.is_empty() {
        known_hosts = vec![
            home.join(".ssh").join("known_hosts"),
            home.join(".ssh").join("known_hosts2"),
        ];
    }
    Ok((
        Endpoint {
            alias: dest.host.clone(),
            host,
            port,
            user,
            identity_files,
            identities_only: hc.identities_only,
            known_hosts,
        },
        hc.proxy_jump,
    ))
}

impl Route {
    /// `dest` is `[user@]host[:port]` or a config alias; `port`/`user` override the config.
    pub fn resolve(
        dest: &str,
        cfg: &SshConfig,
        port: Option<u16>,
        user: Option<&str>,
    ) -> Result<Route> {
        let home = home_dir().ok_or_else(|| anyhow!("HOME is not set"))?;
        Route::resolve_in(dest, cfg, port, user, &home)
    }

    pub fn resolve_in(
        dest: &str,
        cfg: &SshConfig,
        port: Option<u16>,
        user: Option<&str>,
        home: &Path,
    ) -> Result<Route> {
        let mut d = Dest::parse(dest)?;
        if port.is_some() {
            d.port = port;
        }
        if let Some(u) = user {
            d.user = Some(u.to_string());
        }
        let (target, jump) = endpoint(&d, cfg, home)?;
        let jump = match jump {
            Some(j) => {
                let jd = Dest::parse(&j).with_context(|| format!("ProxyJump {j:?}"))?;
                // The hop's own ProxyJump is ignored: one hop only.
                let (mut ep, _) = endpoint(&jd, cfg, home)?;
                ep.alias = j;
                Some(ep)
            }
            None => None,
        };
        Ok(Route { target, jump })
    }
}

/// An unknown host key, shown to the user before anything is trusted.
#[derive(Clone, Debug, PartialEq)]
pub struct HostKeyQuestion {
    pub host: String,
    pub port: u16,
    pub algorithm: String,
    /// `SHA256:...`
    pub fingerprint: String,
    /// Other key types already recorded for this host (a server that changed key type).
    pub others: Vec<String>,
    /// The jump host this connection goes through, if any.
    pub via: Option<String>,
    /// The key bytes, for [`known_hosts::learn`].
    pub blob: Vec<u8>,
    /// Where accepting writes the key.
    pub learn_to: PathBuf,
}

impl HostKeyQuestion {
    /// One prompt text, the same in the CLI and the GUI.
    pub fn text(&self) -> String {
        let mut s = format!(
            "The authenticity of {} can't be established.\n{} key fingerprint is {}.",
            known_hosts::host_entry(&self.host, self.port),
            self.algorithm,
            self.fingerprint
        );
        if let Some(v) = &self.via {
            s.push_str(&format!("\n(through ProxyJump {v})"));
        }
        if !self.others.is_empty() {
            s.push_str(&format!(
                "\nThis host already has a different key type on record ({}): it may have been reinstalled.",
                self.others.join(", ")
            ));
        }
        s
    }

    /// Record the key (the user said yes).
    pub fn accept(&self) -> Result<()> {
        known_hosts::learn(&self.learn_to, &self.host, self.port, &self.blob)
            .with_context(|| format!("writing {}", self.learn_to.display()))
    }
}

/// Asked about an unknown host key; `true` trusts it (and records it).
pub type HostKeyPrompt =
    Arc<dyn Fn(HostKeyQuestion) -> Pin<Box<dyn Future<Output = bool> + Send>> + Send + Sync>;

/// Asked for an identity file's passphrase (`None`: skip that key).
pub type PassphrasePrompt =
    Arc<dyn Fn(PathBuf) -> Pin<Box<dyn Future<Output = Option<String>> + Send>> + Send + Sync>;

/// Errors callers act on (downcast from `anyhow::Error`).
#[derive(Debug)]
pub enum SshError {
    /// Unknown host key and no prompt (or the prompt said no, `declined`).
    UnknownHostKey {
        question: Box<HostKeyQuestion>,
        declined: bool,
    },
    /// The recorded key differs: refused, never overridable here.
    HostKeyChanged {
        host: String,
        port: u16,
        fingerprint: String,
        path: PathBuf,
        line: usize,
    },
    HostKeyRevoked {
        host: String,
        port: u16,
        fingerprint: String,
    },
    AuthFailed {
        user: String,
        host: String,
        tried: Vec<String>,
    },
    /// No `ladybirdd` on the remote host (exit 3 of the bootstrap).
    ServerMissing { os: String, arch: String },
}

impl fmt::Display for SshError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SshError::UnknownHostKey { question, declined } => {
                if *declined {
                    write!(
                        f,
                        "host key for {} not trusted ({})",
                        known_hosts::host_entry(&question.host, question.port),
                        question.fingerprint
                    )
                } else {
                    write!(
                        f,
                        "unknown host key for {} ({} {}); connect once interactively to review and trust it",
                        known_hosts::host_entry(&question.host, question.port),
                        question.algorithm,
                        question.fingerprint
                    )
                }
            }
            SshError::HostKeyChanged {
                host,
                port,
                fingerprint,
                path,
                line,
            } => write!(
                f,
                "REMOTE HOST KEY CHANGED for {}: the server sent {fingerprint}, which does not match {}:{line}. \
                 Someone could be intercepting the connection, or the host was reinstalled. Refusing to connect; \
                 if the change is expected, remove the old key (ssh-keygen -R {}) and connect again.",
                known_hosts::host_entry(host, *port),
                path.display(),
                known_hosts::host_entry(host, *port),
            ),
            SshError::HostKeyRevoked {
                host,
                port,
                fingerprint,
            } => write!(
                f,
                "host key {fingerprint} for {} is marked @revoked; refusing to connect",
                known_hosts::host_entry(host, *port)
            ),
            SshError::AuthFailed { user, host, tried } => write!(
                f,
                "permission denied for {user}@{host} (publickey); tried: {}",
                if tried.is_empty() {
                    "no keys (start ssh-agent or add ~/.ssh/id_ed25519)".to_string()
                } else {
                    tried.join(", ")
                }
            ),
            SshError::ServerMissing { os, arch } => {
                write!(
                    f,
                    "ladybirdd is not installed on the remote host ({os} {arch})"
                )
            }
        }
    }
}

impl std::error::Error for SshError {}

/// How to reach ssh-agent.
#[derive(Clone, Debug, PartialEq)]
pub enum Agent {
    /// `$SSH_AUTH_SOCK`.
    Env,
    Path(PathBuf),
    Off,
}

#[derive(Clone)]
pub struct ConnectOptions {
    pub agent: Agent,
    /// Unknown host keys: ask here. `None`: fail with [`SshError::UnknownHostKey`].
    pub prompt: Option<HostKeyPrompt>,
    pub passphrase: Option<PassphrasePrompt>,
    /// TCP connect + key exchange (prompt time is not counted).
    pub connect_timeout: Duration,
    pub keepalive: Option<Duration>,
    /// Reconnect attempts per [`Domain::open`] after the connection dropped.
    pub reconnect_attempts: u32,
    pub backoff_initial: Duration,
    pub backoff_max: Duration,
}

impl Default for ConnectOptions {
    fn default() -> Self {
        ConnectOptions {
            agent: Agent::Env,
            prompt: None,
            passphrase: None,
            connect_timeout: Duration::from_secs(15),
            keepalive: Some(Duration::from_secs(15)),
            reconnect_attempts: 5,
            backoff_initial: Duration::from_millis(250),
            backoff_max: Duration::from_secs(8),
        }
    }
}

impl fmt::Debug for ConnectOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectOptions")
            .field("agent", &self.agent)
            .field("prompt", &self.prompt.is_some())
            .field("connect_timeout", &self.connect_timeout)
            .finish_non_exhaustive()
    }
}

/// Our russh client handler: host key policy, and refusal of every server-initiated channel.
pub struct ClientHandler {
    host: String,
    port: u16,
    known_hosts: Vec<PathBuf>,
    prompt: Option<HostKeyPrompt>,
    via: Option<String>,
    issue: Arc<Mutex<Option<SshError>>>,
}

impl ClientHandler {
    fn record(&self, e: SshError) {
        if let Ok(mut g) = self.issue.lock() {
            *g = Some(e);
        }
    }
}

impl client::Handler for ClientHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = key else {
            // Host certificates would need @cert-authority support: refuse rather than guess.
            return Ok(false);
        };
        let Ok(blob) = key.to_bytes() else {
            return Ok(false);
        };
        let fingerprint = known_hosts::fingerprint(&blob);
        match known_hosts::check(&self.known_hosts, &self.host, self.port, &blob) {
            HostKeyStatus::Known => Ok(true),
            HostKeyStatus::Changed { path, line } => {
                self.record(SshError::HostKeyChanged {
                    host: self.host.clone(),
                    port: self.port,
                    fingerprint,
                    path,
                    line,
                });
                Ok(false)
            }
            HostKeyStatus::Revoked { .. } => {
                self.record(SshError::HostKeyRevoked {
                    host: self.host.clone(),
                    port: self.port,
                    fingerprint,
                });
                Ok(false)
            }
            HostKeyStatus::Unknown { others } => {
                let q = HostKeyQuestion {
                    host: self.host.clone(),
                    port: self.port,
                    // Server-chosen text shown on a terminal: printable ASCII only.
                    algorithm: known_hosts::blob_algorithm(&blob)
                        .unwrap_or("?")
                        .chars()
                        .filter(char::is_ascii_graphic)
                        .take(64)
                        .collect(),
                    fingerprint,
                    others,
                    via: self.via.clone(),
                    blob: blob.clone(),
                    learn_to: self
                        .known_hosts
                        .first()
                        .cloned()
                        .unwrap_or_else(|| PathBuf::from("known_hosts")),
                };
                let Some(prompt) = self.prompt.clone() else {
                    self.record(SshError::UnknownHostKey {
                        question: Box::new(q),
                        declined: false,
                    });
                    return Ok(false);
                };
                if prompt(q.clone()).await {
                    // A write failure only means the next connection asks again.
                    let _ = q.accept();
                    Ok(true)
                } else {
                    self.record(SshError::UnknownHostKey {
                        question: Box::new(q),
                        declined: true,
                    });
                    Ok(false)
                }
            }
        }
    }

    // Everything below: the server may not open channels towards us (agent forwarding, X11,
    // forwarded ports, sessions). Dropping `reply` rejects.
    async fn server_channel_open_agent_forward(
        &mut self,
        _channel: Channel<Msg>,
        _reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    async fn server_channel_open_x11(
        &mut self,
        _channel: Channel<Msg>,
        _originator_address: &str,
        _originator_port: u32,
        _reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    async fn server_channel_open_session(
        &mut self,
        _channel: Channel<Msg>,
        _reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        _channel: Channel<Msg>,
        _connected_address: &str,
        _connected_port: u32,
        _originator_address: &str,
        _originator_port: u32,
        _reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    async fn server_channel_open_forwarded_streamlocal(
        &mut self,
        _channel: Channel<Msg>,
        _socket_path: &str,
        _reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    async fn server_channel_open_direct_tcpip(
        &mut self,
        _channel: Channel<Msg>,
        _host_to_connect: &str,
        _port_to_connect: u32,
        _originator_address: &str,
        _originator_port: u32,
        _reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    async fn server_channel_open_direct_streamlocal(
        &mut self,
        _channel: Channel<Msg>,
        _socket_path: &str,
        _reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        Ok(())
    }
}

/// Output of [`Session::exec`] (stdout/stderr capped at [`EXEC_CAP`] bytes each).
#[derive(Debug, Default)]
pub struct ExecOutput {
    pub status: Option<u32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

pub const EXEC_CAP: usize = 1 << 20;

/// An authenticated connection (and the jump connection under it, kept alive with it).
pub struct Session {
    handle: Handle<ClientHandler>,
    _jump: Option<Handle<ClientHandler>>,
    pub route: Route,
}

fn client_config(opts: &ConnectOptions) -> Arc<client::Config> {
    Arc::new(client::Config {
        client_id: russh::SshId::Standard(
            concat!("SSH-2.0-Ladybird_", env!("CARGO_PKG_VERSION")).into(),
        ),
        keepalive_interval: opts.keepalive,
        keepalive_max: 3,
        nodelay: true,
        ..Default::default()
    })
}

async fn handshake<S>(
    ep: &Endpoint,
    stream: S,
    opts: &ConnectOptions,
    via: Option<String>,
) -> Result<Handle<ClientHandler>>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let issue = Arc::new(Mutex::new(None));
    let handler = ClientHandler {
        host: ep.host.clone(),
        port: ep.port,
        known_hosts: ep.known_hosts.clone(),
        prompt: opts.prompt.clone(),
        via,
        issue: issue.clone(),
    };
    // A prompt may wait for the user: allow it ten minutes on top of the normal timeout.
    let limit = opts.connect_timeout
        + if opts.prompt.is_some() {
            Duration::from_secs(600)
        } else {
            Duration::ZERO
        };
    let res = tokio::time::timeout(
        limit,
        client::connect_stream(client_config(opts), stream, handler),
    )
    .await;
    let taken = issue.lock().ok().and_then(|mut g| g.take());
    if let Some(e) = taken {
        return Err(e.into());
    }
    let mut handle = match res {
        Err(_) => bail!(
            "ssh handshake with {} timed out",
            known_hosts::host_entry(&ep.host, ep.port)
        ),
        Ok(Err(e)) => {
            return Err(anyhow!(
                "ssh handshake with {} failed: {e}",
                known_hosts::host_entry(&ep.host, ep.port)
            ));
        }
        Ok(Ok(h)) => h,
    };
    authenticate(&mut handle, ep, opts).await?;
    Ok(handle)
}

fn agent_socket(agent: &Agent) -> Option<PathBuf> {
    match agent {
        Agent::Off => None,
        Agent::Path(p) => Some(p.clone()),
        Agent::Env => std::env::var_os("SSH_AUTH_SOCK")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from),
    }
}

fn short_fp(key: &PublicKey) -> String {
    key.to_bytes()
        .map(|b| known_hosts::fingerprint(&b))
        .unwrap_or_else(|_| "?".into())
}

async fn rsa_hash(handle: &Handle<ClientHandler>, key: &PublicKey) -> Option<russh::keys::HashAlg> {
    if key.algorithm().is_rsa() {
        handle
            .best_supported_rsa_hash()
            .await
            .ok()
            .flatten()
            .flatten()
    } else {
        None
    }
}

async fn authenticate(
    handle: &mut Handle<ClientHandler>,
    ep: &Endpoint,
    opts: &ConnectOptions,
) -> Result<()> {
    let mut tried: Vec<String> = Vec::new();
    // Public halves of the configured identity files (IdentitiesOnly filters agent keys by them).
    let wanted: Vec<PublicKey> = ep
        .identity_files
        .iter()
        .filter_map(|f| {
            let mut p = f.clone().into_os_string();
            p.push(".pub");
            russh::keys::load_public_key(PathBuf::from(p)).ok()
        })
        .collect();
    if let Some(sock) = agent_socket(&opts.agent) {
        match AgentClient::connect_uds(&sock).await {
            Ok(mut agent) => {
                let ids = agent.request_identities().await.unwrap_or_default();
                for id in ids {
                    let AgentIdentity::PublicKey { key, .. } = id else {
                        continue;
                    };
                    if ep.identities_only && !wanted.iter().any(|w| w.key_data() == key.key_data())
                    {
                        continue;
                    }
                    let hash = rsa_hash(handle, &key).await;
                    let fp = short_fp(&key);
                    match handle
                        .authenticate_publickey_with(&ep.user, key, hash, &mut agent)
                        .await
                    {
                        Ok(r) if r.success() => return Ok(()),
                        Ok(_) => tried.push(format!("agent key {fp}")),
                        Err(e) => tried.push(format!("agent key {fp} ({e})")),
                    }
                }
            }
            Err(_) => tried.push("ssh-agent (not reachable)".into()),
        }
    }
    for f in &ep.identity_files {
        if !f.is_file() {
            continue;
        }
        let name = f.display().to_string();
        let key = match russh::keys::load_secret_key(f, None) {
            Ok(k) => k,
            Err(russh::keys::Error::KeyIsEncrypted) => {
                let pass = match &opts.passphrase {
                    Some(p) => p(f.clone()).await,
                    None => None,
                };
                let Some(pass) = pass else {
                    tried.push(format!(
                        "{name} (encrypted: add it to ssh-agent with ssh-add)"
                    ));
                    continue;
                };
                match russh::keys::load_secret_key(f, Some(&pass)) {
                    Ok(k) => k,
                    Err(_) => {
                        tried.push(format!("{name} (wrong passphrase)"));
                        continue;
                    }
                }
            }
            Err(_) => {
                tried.push(format!("{name} (unreadable or unsupported)"));
                continue;
            }
        };
        let public = key.public_key().clone();
        let hash = rsa_hash(handle, &public).await;
        let res = handle
            .authenticate_publickey(&ep.user, PrivateKeyWithHashAlg::new(Arc::new(key), hash))
            .await;
        match res {
            Ok(r) if r.success() => return Ok(()),
            Ok(_) => tried.push(name),
            Err(e) => tried.push(format!("{name} ({e})")),
        }
    }
    Err(SshError::AuthFailed {
        user: ep.user.clone(),
        host: ep.host.clone(),
        tried,
    }
    .into())
}

async fn tcp(ep: &Endpoint, timeout: Duration) -> Result<tokio::net::TcpStream> {
    let addr = (ep.host.as_str(), ep.port);
    let s = tokio::time::timeout(timeout, tokio::net::TcpStream::connect(addr))
        .await
        .map_err(|_| {
            anyhow!(
                "connecting to {} timed out",
                known_hosts::host_entry(&ep.host, ep.port)
            )
        })?
        .with_context(|| {
            format!(
                "connecting to {}",
                known_hosts::host_entry(&ep.host, ep.port)
            )
        })?;
    let _ = s.set_nodelay(true);
    Ok(s)
}

impl Session {
    /// Dial, verify the host key(s), authenticate. With ProxyJump: the hop first, then the target
    /// over a `direct-tcpip` channel through it (both verified and authenticated separately).
    pub async fn connect(route: &Route, opts: &ConnectOptions) -> Result<Session> {
        let (handle, jump) = match &route.jump {
            None => {
                let s = tcp(&route.target, opts.connect_timeout).await?;
                (handshake(&route.target, s, opts, None).await?, None)
            }
            Some(j) => {
                let s = tcp(j, opts.connect_timeout).await?;
                let jh = handshake(j, s, opts, None)
                    .await
                    .with_context(|| format!("ProxyJump {}", j.alias))?;
                let ch = jh
                    .channel_open_direct_tcpip(
                        route.target.host.clone(),
                        u32::from(route.target.port),
                        "127.0.0.1",
                        0,
                    )
                    .await
                    .with_context(|| {
                        format!(
                            "ProxyJump {} could not reach {}",
                            j.alias,
                            known_hosts::host_entry(&route.target.host, route.target.port)
                        )
                    })?;
                let h =
                    handshake(&route.target, ch.into_stream(), opts, Some(j.alias.clone())).await?;
                (h, Some(jh))
            }
        };
        Ok(Session {
            handle,
            _jump: jump,
            route: route.clone(),
        })
    }

    pub fn is_closed(&self) -> bool {
        self.handle.is_closed() || self._jump.as_ref().is_some_and(|j| j.is_closed())
    }

    pub async fn close(&self) {
        let _ = self
            .handle
            .disconnect(russh::Disconnect::ByApplication, "", "en")
            .await;
        if let Some(j) = &self._jump {
            let _ = j
                .disconnect(russh::Disconnect::ByApplication, "", "en")
                .await;
        }
    }

    /// Run `cmd` with the remote shell, feeding `stdin` (then EOF). Waits for the exit status.
    pub async fn exec(&self, cmd: &str, stdin: Option<&Path>) -> Result<ExecOutput> {
        let mut ch = self.handle.channel_open_session().await?;
        ch.exec(true, cmd.as_bytes()).await?;
        if let Some(p) = stdin {
            let f = tokio::fs::File::open(p)
                .await
                .with_context(|| format!("opening {}", p.display()))?;
            ch.data(f).await?;
        }
        ch.eof().await?;
        let mut out = ExecOutput::default();
        while let Some(msg) = ch.wait().await {
            match msg {
                ChannelMsg::Data { data } => cap_extend(&mut out.stdout, &data),
                ChannelMsg::ExtendedData { data, .. } => cap_extend(&mut out.stderr, &data),
                ChannelMsg::ExitStatus { exit_status } => out.status = Some(exit_status),
                ChannelMsg::Close => break,
                _ => {}
            }
        }
        Ok(out)
    }

    /// Find the remote `ladybirdd` (starting it when it is not running).
    /// `search`: [`crate::ssh::SEARCH`] or [`crate::ssh::SEARCH_MINIMAL`].
    pub async fn bootstrap(
        &self,
        remote_home: Option<&str>,
        remote_bin: Option<&str>,
        search: &str,
    ) -> Result<Bootstrap> {
        let script = script_with(remote_home, remote_bin, search);
        let out = self
            .exec(&format!("sh -c {}", crate::ssh::sq(&script)), None)
            .await?;
        if out.status == Some(3) {
            let (os, arch) = self.uname().await.unwrap_or_default();
            return Err(SshError::ServerMissing { os, arch }.into());
        }
        let text = String::from_utf8_lossy(&out.stdout);
        parse_bootstrap(&text).map_err(|e| {
            let err = String::from_utf8_lossy(&out.stderr);
            if err.trim().is_empty() {
                e
            } else {
                anyhow!("{e} ({})", err.trim())
            }
        })
    }

    /// `uname -s`, `uname -m` of the remote host.
    pub async fn uname(&self) -> Result<(String, String)> {
        let out = self.exec("uname -s; uname -m", None).await?;
        let text = String::from_utf8_lossy(&out.stdout);
        let mut it = text.lines().map(str::trim);
        Ok((
            it.next().unwrap_or("").to_string(),
            it.next().unwrap_or("").to_string(),
        ))
    }

    /// Upload a verified local tarball and install `ladybirdd` + `lb` into `~/.local/bin`.
    /// The remote side checks the sha256 again before unpacking. Returns the remote binary path.
    pub async fn install(&self, rel: &Release) -> Result<String> {
        let script = crate::release::install_script(rel);
        let out = self
            .exec(
                &format!("sh -c {}", crate::ssh::sq(&script)),
                Some(&rel.tarball),
            )
            .await?;
        let text = String::from_utf8_lossy(&out.stdout);
        for line in text.lines() {
            if let Some(e) = line.strip_prefix("LADYBIRD_ERROR=") {
                bail!("installing on the remote host failed: {e}");
            }
            if let Some(b) = line.strip_prefix("LADYBIRD_BIN=") {
                return Ok(b.trim().to_string());
            }
        }
        bail!(
            "installing on the remote host failed (exit {:?}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        )
    }

    /// A `direct-streamlocal` channel to a remote Unix socket.
    pub async fn open_socket(&self, path: &str) -> Result<ChannelStream<Msg>> {
        let ch = self
            .handle
            .channel_open_direct_streamlocal(path)
            .await
            .with_context(|| format!("opening remote socket {path}"))?;
        Ok(ch.into_stream())
    }

    /// Plain mode: a remote login shell on a PTY. No agent forwarding, no X11.
    pub async fn open_pty(&self, term: &str, cols: u32, rows: u32) -> Result<Channel<Msg>> {
        let ch = self.handle.channel_open_session().await?;
        ch.request_pty(true, term, cols, rows, 0, 0, &[]).await?;
        ch.request_shell(true).await?;
        Ok(ch)
    }
}

fn cap_extend(buf: &mut Vec<u8>, data: &[u8]) {
    let room = EXEC_CAP.saturating_sub(buf.len());
    buf.extend_from_slice(&data[..data.len().min(room)]);
}

/// Hand a channel to a sync or async client as a Unix stream: one end of a socketpair is
/// returned, the other is pumped to the channel until either side closes.
#[cfg(unix)]
pub fn pipe(stream: ChannelStream<Msg>) -> Result<tokio::net::UnixStream> {
    let (a, mut b) = tokio::net::UnixStream::pair()?;
    tokio::spawn(async move {
        let mut stream = stream;
        let _ = tokio::io::copy_bidirectional(&mut b, &mut stream).await;
    });
    Ok(a)
}

struct Live {
    session: Arc<Session>,
    socket: Option<String>,
}

/// A server reached over SSH: one session, reused; reconnects with backoff when it drops.
pub struct Domain {
    pub route: Route,
    pub opts: ConnectOptions,
    pub remote_home: Option<String>,
    pub remote_bin: Option<String>,
    /// Bootstrap search list ([`crate::ssh::SEARCH`] by default).
    pub search: &'static str,
    live: tokio::sync::Mutex<Option<Live>>,
    connects: AtomicU32,
}

/// Host key, auth and missing-server errors: retrying the same connection cannot help.
fn is_final(e: &anyhow::Error) -> bool {
    e.downcast_ref::<SshError>().is_some()
}

impl Domain {
    pub fn new(route: Route, opts: ConnectOptions) -> Domain {
        Domain {
            route,
            opts,
            remote_home: None,
            remote_bin: None,
            search: crate::ssh::SEARCH,
            live: tokio::sync::Mutex::new(None),
            connects: AtomicU32::new(0),
        }
    }

    /// Successful SSH connections made so far (tests, diagnostics).
    pub fn connects(&self) -> u32 {
        self.connects.load(Ordering::Relaxed)
    }

    /// The live session, connecting (with backoff, `opts.reconnect_attempts` tries after the first)
    /// when there is none or it dropped. Host key and auth errors are returned at once.
    pub async fn session(&self) -> Result<Arc<Session>> {
        let mut live = self.live.lock().await;
        self.session_locked(&mut live).await
    }

    async fn session_locked(&self, live: &mut Option<Live>) -> Result<Arc<Session>> {
        if let Some(l) = live.as_ref()
            && !l.session.is_closed()
        {
            return Ok(l.session.clone());
        }
        *live = None;
        let mut delay = self.opts.backoff_initial;
        let mut attempt = 0;
        loop {
            match Session::connect(&self.route, &self.opts).await {
                Ok(s) => {
                    self.connects.fetch_add(1, Ordering::Relaxed);
                    let s = Arc::new(s);
                    *live = Some(Live {
                        session: s.clone(),
                        socket: None,
                    });
                    return Ok(s);
                }
                Err(e) if is_final(&e) || attempt >= self.opts.reconnect_attempts => return Err(e),
                Err(_) => {
                    attempt += 1;
                    tokio::time::sleep(delay).await;
                    delay = (delay * 2).min(self.opts.backoff_max);
                }
            }
        }
    }

    /// Remote socket of the running `ladybirdd` (bootstrapping it; [`SshError::ServerMissing`]
    /// when it is not installed).
    pub async fn bootstrap(&self) -> Result<Bootstrap> {
        let mut live = self.live.lock().await;
        let s = self.session_locked(&mut live).await?;
        let b = s
            .bootstrap(
                self.remote_home.as_deref(),
                self.remote_bin.as_deref(),
                self.search,
            )
            .await?;
        if let Some(l) = live.as_mut() {
            l.socket = Some(b.socket.clone());
        }
        Ok(b)
    }

    /// A stream to the remote `ladybirdd` socket: reuses the session and the known socket path;
    /// reconnects (backoff) after a drop and re-runs the bootstrap when the socket is gone (the
    /// remote server restarted).
    pub async fn open(&self) -> Result<ChannelStream<Msg>> {
        let mut live = self.live.lock().await;
        for round in 0..2 {
            let s = self.session_locked(&mut live).await?;
            let known = live.as_ref().and_then(|l| l.socket.clone());
            let sock = match known {
                Some(p) if round == 0 => p,
                _ => {
                    let b = s
                        .bootstrap(
                            self.remote_home.as_deref(),
                            self.remote_bin.as_deref(),
                            self.search,
                        )
                        .await?;
                    if let Some(l) = live.as_mut() {
                        l.socket = Some(b.socket.clone());
                    }
                    b.socket
                }
            };
            match s.open_socket(&sock).await {
                Ok(st) => return Ok(st),
                Err(e) if round == 1 => return Err(e),
                Err(_) => {
                    if let Some(l) = live.as_mut() {
                        l.socket = None;
                    }
                }
            }
        }
        unreachable!("the loop returns on its second round")
    }

    /// [`Domain::open`] as a Unix stream ([`pipe`]).
    #[cfg(unix)]
    pub async fn open_unix(&self) -> Result<tokio::net::UnixStream> {
        pipe(self.open().await?)
    }

    /// Install from a verified local release, then point the bootstrap at it.
    pub async fn install(&mut self, rel: &Release) -> Result<String> {
        let s = self.session().await?;
        let bin = s.install(rel).await?;
        self.remote_bin = Some(bin.clone());
        Ok(bin)
    }

    /// Drop the session (tests: simulate a network loss from our side).
    pub async fn disconnect(&self) {
        if let Some(l) = self.live.lock().await.take() {
            l.session.close().await;
        }
    }
}

#[cfg(test)]
#[path = "native_tests.rs"]
mod tests;
