//! Native SSH client (russh, pure Rust): SSH domains with nothing but sshd on the remote host.
//!
//! - [`Route::resolve`] reads `~/.ssh/config` (HostName, User, Port, IdentityFile, ProxyJump with
//!   OpenSSH's semantics: every hop, the first hop's own ProxyJump, `none`) into the endpoints
//!   to dial.
//! - [`Session::connect`] verifies the host key against known_hosts (strict: a changed or revoked
//!   key is refused, an unknown key is accepted only through [`ConnectOptions::prompt`], which
//!   shows the fingerprint), then authenticates with ssh-agent keys and identity files.
//! - [`Domain`] keeps one session per server, finds or starts the remote `ladybirdd`
//!   ([`Session::bootstrap`]) and opens `direct-streamlocal` channels to its socket, reconnecting
//!   with backoff when the connection drops.
//! - [`Session::install`] uploads a verified local Linux tarball ([`crate::release`]).
//! - [`Session::open_pty`] is "plain" mode: a remote shell with no Ladybird server.
//! - Port forwards: [`Domain::forward_local`] (`-L`) and [`Domain::add_remote_forward`] (`-R`),
//!   both re-established on every reconnect.
//! - Agent forwarding only when [`ConnectOptions::forward_agent`] is set (opt-in), and then only
//!   on the target, never on jump hosts.
//!
//! Never requested: X11. Every other channel the server tries to open towards us is rejected:
//! agent channels unless forwarding was asked for, forwarded ports unless they match a remote
//! forward we requested. Keys, passphrases and tokens are never logged or printed; errors name
//! key files and fingerprints only.

pub use russh;

use crate::known_hosts::{self, HostKeyStatus};
use crate::release::Release;
use crate::ssh::{Bootstrap, parse_bootstrap, script_with};
use crate::ssh_config::{
    Dest, ForwardSpec, SshConfig, expand_tilde, expand_tokens, home_dir, local_user,
};
use anyhow::{Context, Result, anyhow, bail};
use russh::client::{self, Handle, Msg};
use russh::keys::agent::AgentIdentity;
use russh::keys::agent::client::AgentClient;
use russh::keys::{PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate};
use russh::{Channel, ChannelMsg, ChannelStream};
use std::collections::HashMap;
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

/// The target and, with `ProxyJump`, the hops in front of it (dialled in order: the first
/// over TCP, each next one through a `direct-tcpip` channel of the previous).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Route {
    pub target: Endpoint,
    pub jumps: Vec<Endpoint>,
    /// The target's `ForwardAgent yes` (honoured only with an explicit opt-in: docs/ssh.md).
    pub config_forward_agent: bool,
    /// The target's `LocalForward` / `RemoteForward` lines.
    pub local_forwards: Vec<ForwardSpec>,
    pub remote_forwards: Vec<ForwardSpec>,
}

impl Default for Endpoint {
    fn default() -> Self {
        Endpoint {
            alias: String::new(),
            host: String::new(),
            port: 22,
            user: String::new(),
            identity_files: Vec::new(),
            identities_only: false,
            known_hosts: Vec::new(),
        }
    }
}

/// ProxyJump chains longer than this are refused (OpenSSH has no limit, but loops would hang).
pub const MAX_HOPS: usize = 8;

struct Resolved {
    ep: Endpoint,
    jumps: Vec<String>,
    hc: crate::ssh_config::HostConfig,
}

/// `proxied`: this endpoint is reached through a ProxyJump given for someone else, which
/// overrides its own ProxyJump/ProxyCommand (as `ssh -J a,b` does for `b`).
fn endpoint(dest: &Dest, cfg: &SshConfig, home: &Path, proxied: bool) -> Result<Resolved> {
    let hc = cfg.resolve(&dest.host);
    if !proxied && hc.proxy_command.is_some() && hc.proxy_jumps.is_empty() {
        bail!(
            "{}: ProxyCommand is not supported by the native SSH client; use ProxyJump",
            dest.host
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
    Ok(Resolved {
        ep: Endpoint {
            alias: dest.host.clone(),
            host,
            port,
            user,
            identity_files,
            identities_only: hc.identities_only,
            known_hosts,
        },
        jumps: if proxied {
            Vec::new()
        } else {
            hc.proxy_jumps.clone()
        },
        hc,
    })
}

/// The endpoints for a ProxyJump list, in dialling order. As in OpenSSH, the first hop is
/// itself resolved with its own ProxyJump (recursively); later hops are reached through the
/// earlier ones, so their own ProxyJump does not apply.
fn hops(
    list: &[String],
    cfg: &SshConfig,
    home: &Path,
    stack: &mut Vec<String>,
) -> Result<Vec<Endpoint>> {
    let mut out = Vec::new();
    for (i, j) in list.iter().enumerate() {
        let jd = Dest::parse(j).with_context(|| format!("ProxyJump {j:?}"))?;
        if stack.iter().any(|s| s.eq_ignore_ascii_case(&jd.host)) {
            bail!("ProxyJump loops through {}", jd.host);
        }
        let r = endpoint(&jd, cfg, home, i > 0)?;
        if i == 0 && !r.jumps.is_empty() {
            stack.push(jd.host.clone());
            let inner = hops(&r.jumps, cfg, home, stack)?;
            stack.pop();
            out.extend(inner);
        }
        let mut ep = r.ep;
        ep.alias = j.clone();
        out.push(ep);
        if out.len() > MAX_HOPS {
            bail!("ProxyJump chain is longer than {MAX_HOPS} hops");
        }
    }
    Ok(out)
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
        Route::resolve_jump_in(dest, cfg, port, user, None, home)
    }

    /// As [`Route::resolve`], with `-J` semantics: `jump` (`a,b` or `none`) replaces the
    /// target's ProxyJump.
    pub fn resolve_jump(
        dest: &str,
        cfg: &SshConfig,
        port: Option<u16>,
        user: Option<&str>,
        jump: Option<&str>,
    ) -> Result<Route> {
        let home = home_dir().ok_or_else(|| anyhow!("HOME is not set"))?;
        Route::resolve_jump_in(dest, cfg, port, user, jump, &home)
    }

    pub fn resolve_jump_in(
        dest: &str,
        cfg: &SshConfig,
        port: Option<u16>,
        user: Option<&str>,
        jump: Option<&str>,
        home: &Path,
    ) -> Result<Route> {
        let mut d = Dest::parse(dest)?;
        if port.is_some() {
            d.port = port;
        }
        if let Some(u) = user {
            d.user = Some(u.to_string());
        }
        let override_jumps: Option<Vec<String>> = jump.map(|j| {
            if j.eq_ignore_ascii_case("none") {
                Vec::new()
            } else {
                j.split(',')
                    .filter(|h| !h.is_empty())
                    .map(str::to_string)
                    .collect()
            }
        });
        let r = endpoint(&d, cfg, home, override_jumps.is_some())?;
        let list = override_jumps.unwrap_or(r.jumps);
        let mut stack = vec![d.host.clone()];
        let jumps = hops(&list, cfg, home, &mut stack)?;
        Ok(Route {
            target: r.ep,
            jumps,
            config_forward_agent: r.hc.forward_agent,
            local_forwards: r.hc.local_forwards,
            remote_forwards: r.hc.remote_forwards,
        })
    }

    /// A route straight to `target`, no hops, no forwards.
    pub fn direct(target: Endpoint) -> Route {
        Route {
            target,
            ..Route::default()
        }
    }

    /// The hop names, `a -> b`, for messages.
    pub fn via(&self) -> Option<String> {
        if self.jumps.is_empty() {
            None
        } else {
            Some(
                self.jumps
                    .iter()
                    .map(|j| j.alias.as_str())
                    .collect::<Vec<_>>()
                    .join(" -> "),
            )
        }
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
    /// (v0.6) Every known_hosts file checked (for [`HostKeyQuestion::replace`]).
    pub known_hosts: Vec<PathBuf>,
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

    /// A CHANGED key the user explicitly chose to trust: remove the old recorded key(s) of this
    /// type for the host (backups in `<file>.old`) and record this one. Never a default.
    pub fn replace(&self) -> Result<usize> {
        known_hosts::replace(
            &self.known_hosts,
            &self.host,
            self.port,
            &self.blob,
            &self.learn_to,
        )
        .with_context(|| format!("updating {}", self.learn_to.display()))
    }

    /// `host` or `[host]:port`, what a confirmation must type to replace a changed key.
    pub fn entry(&self) -> String {
        known_hosts::host_entry(&self.host, self.port)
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
    /// The recorded key differs: refused. Only an explicit [`HostKeyQuestion::replace`] (never a
    /// default, never automatic) gets past it.
    HostKeyChanged {
        host: String,
        port: u16,
        fingerprint: String,
        path: PathBuf,
        line: usize,
        /// (v0.6) The new key, for a GUI that offers an explicit replace.
        question: Box<HostKeyQuestion>,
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
                ..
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

/// Identity files unlocked with a passphrase, kept in memory for this process so a reconnect
/// does not ask again. Never written anywhere.
#[derive(Clone, Default)]
pub struct KeyCache(Arc<Mutex<HashMap<PathBuf, Arc<russh::keys::PrivateKey>>>>);

impl KeyCache {
    fn get(&self, p: &Path) -> Option<Arc<russh::keys::PrivateKey>> {
        self.0.lock().ok().and_then(|m| m.get(p).cloned())
    }

    fn put(&self, p: &Path, k: Arc<russh::keys::PrivateKey>) {
        if let Ok(mut m) = self.0.lock() {
            m.insert(p.to_path_buf(), k);
        }
    }

    /// How many unlocked keys are held (tests).
    pub fn len(&self) -> usize {
        self.0.lock().map(|m| m.len()).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// What a [`Domain`] reports while it works (status lines in the CLI, toasts in the GUI).
#[derive(Clone, Debug, PartialEq)]
pub enum DomainEvent {
    /// The connection dropped or failed; trying again after `delay`.
    Reconnecting {
        attempt: u32,
        delay: Duration,
        error: String,
    },
    /// Connected (`connects` counts every successful connection, 1 for the first).
    Connected { connects: u32 },
    /// A port forward could not be set up (bind failed, the server refused, ...).
    ForwardFailed { forward: String, error: String },
}

pub type DomainEvents = Arc<dyn Fn(DomainEvent) + Send + Sync>;

#[derive(Clone)]
pub struct ConnectOptions {
    pub agent: Agent,
    /// (v0.6) Forward the agent to the target (never to jump hosts). Opt-in: `lb ssh -A`, or
    /// `ssh.forward_agent` in servers.json. Without it, agent channels are refused.
    pub forward_agent: bool,
    /// (v0.6) Unlocked identity files, shared by every connection made with these options.
    pub keys: KeyCache,
    /// (v0.6) Progress reports.
    pub events: Option<DomainEvents>,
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
            forward_agent: false,
            keys: KeyCache::default(),
            events: None,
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
            .field("forward_agent", &self.forward_agent)
            .field("prompt", &self.prompt.is_some())
            .field("connect_timeout", &self.connect_timeout)
            .finish_non_exhaustive()
    }
}

/// A remote forward we asked for: connections the server forwards to `bind:port` go to
/// `host:host_port` here.
#[derive(Clone, Debug)]
struct RemoteBinding {
    bind: String,
    port: u32,
    host: String,
    host_port: u16,
}

type RemoteMap = Arc<Mutex<Vec<RemoteBinding>>>;

/// Our russh client handler: host key policy, and refusal of every server-initiated channel we
/// did not ask for.
pub struct ClientHandler {
    host: String,
    port: u16,
    known_hosts: Vec<PathBuf>,
    prompt: Option<HostKeyPrompt>,
    via: Option<String>,
    issue: Arc<Mutex<Option<SshError>>>,
    /// The local agent socket, only on the target and only with forwarding on.
    agent_fwd: Option<PathBuf>,
    /// Remote forwards requested on this connection.
    remote: RemoteMap,
}

impl ClientHandler {
    fn question(&self, blob: &[u8], fingerprint: String, others: Vec<String>) -> HostKeyQuestion {
        HostKeyQuestion {
            host: self.host.clone(),
            port: self.port,
            // Server-chosen text shown on a terminal: printable ASCII only.
            algorithm: known_hosts::blob_algorithm(blob)
                .unwrap_or("?")
                .chars()
                .filter(char::is_ascii_graphic)
                .take(64)
                .collect(),
            fingerprint,
            others,
            via: self.via.clone(),
            blob: blob.to_vec(),
            learn_to: self
                .known_hosts
                .first()
                .cloned()
                .unwrap_or_else(|| PathBuf::from("known_hosts")),
            known_hosts: self.known_hosts.clone(),
        }
    }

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
                let question = Box::new(self.question(&blob, fingerprint.clone(), Vec::new()));
                self.record(SshError::HostKeyChanged {
                    host: self.host.clone(),
                    port: self.port,
                    fingerprint,
                    path,
                    line,
                    question,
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
                let q = self.question(&blob, fingerprint, others);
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

    // Agent channels: only with forwarding on (the target only), piped to the local agent.
    // Dropping `reply` rejects.
    async fn server_channel_open_agent_forward(
        &mut self,
        channel: Channel<Msg>,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        #[cfg(unix)]
        if let Some(sock) = &self.agent_fwd
            && let Ok(mut agent) = tokio::net::UnixStream::connect(sock).await
        {
            reply.accept().await;
            tokio::spawn(async move {
                let mut ch = channel.into_stream();
                let _ = tokio::io::copy_bidirectional(&mut ch, &mut agent).await;
            });
        }
        #[cfg(not(unix))]
        let _ = (channel, reply);
        Ok(())
    }

    // Forwarded ports: only those we asked for with tcpip-forward (`-R`).
    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        channel: Channel<Msg>,
        connected_address: &str,
        connected_port: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        let target = self.remote.lock().ok().and_then(|m| {
            m.iter()
                .find(|b| b.port == connected_port && b.bind == connected_address)
                .or_else(|| m.iter().find(|b| b.port == connected_port))
                .map(|b| (b.host.clone(), b.host_port))
        });
        let Some((host, port)) = target else {
            return Ok(());
        };
        match tokio::net::TcpStream::connect((host.as_str(), port)).await {
            Ok(mut local) => {
                let _ = local.set_nodelay(true);
                reply.accept().await;
                tokio::spawn(async move {
                    let mut ch = channel.into_stream();
                    let _ = tokio::io::copy_bidirectional(&mut ch, &mut local).await;
                });
            }
            Err(_) => reply.reject(russh::ChannelOpenFailure::ConnectFailed).await,
        }
        Ok(())
    }

    // Everything below: the server may not open channels towards us (X11, sessions, streamlocal,
    // direct-tcpip). Dropping `reply` rejects.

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

/// An authenticated connection (and the jump connections under it, kept alive with it).
pub struct Session {
    handle: Handle<ClientHandler>,
    jumps: Vec<Handle<ClientHandler>>,
    pub route: Route,
    remote: RemoteMap,
    forward_agent: bool,
    /// The channel that keeps the forwarded agent's socket alive (bootstrap mode).
    agent_link: tokio::sync::Mutex<Option<(Channel<Msg>, String)>>,
}

/// What only the target's handler gets.
#[derive(Default)]
struct TargetExtras {
    agent_fwd: Option<PathBuf>,
    remote: RemoteMap,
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
    extras: TargetExtras,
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
        agent_fwd: extras.agent_fwd,
        remote: extras.remote,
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
        let key = match opts.keys.get(f) {
            Some(k) => k,
            None => match russh::keys::load_secret_key(f, None) {
                Ok(k) => Arc::new(k),
                Err(russh::keys::Error::KeyIsEncrypted) => {
                    match unlock(f, &name, opts, &mut tried).await {
                        Some(k) => k,
                        None => continue,
                    }
                }
                Err(_) => {
                    tried.push(format!("{name} (unreadable or unsupported)"));
                    continue;
                }
            },
        };
        let public = key.public_key().clone();
        let hash = rsa_hash(handle, &public).await;
        let res = handle
            .authenticate_publickey(&ep.user, PrivateKeyWithHashAlg::new(key, hash))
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

/// Ask for the passphrase of an encrypted identity file (up to three tries, as ssh does) and
/// keep the unlocked key in [`ConnectOptions::keys`]. The passphrase is wiped after use.
async fn unlock(
    f: &Path,
    name: &str,
    opts: &ConnectOptions,
    tried: &mut Vec<String>,
) -> Option<Arc<russh::keys::PrivateKey>> {
    use zeroize::Zeroize as _;
    let Some(ask) = &opts.passphrase else {
        tried.push(format!(
            "{name} (encrypted: add it to ssh-agent with ssh-add)"
        ));
        return None;
    };
    for _ in 0..3 {
        let Some(mut pass) = ask(f.to_path_buf()).await else {
            tried.push(format!("{name} (encrypted, skipped)"));
            return None;
        };
        let res = russh::keys::load_secret_key(f, Some(&pass));
        pass.zeroize();
        if let Ok(k) = res {
            let k = Arc::new(k);
            opts.keys.put(f, k.clone());
            return Some(k);
        }
    }
    tried.push(format!("{name} (wrong passphrase)"));
    None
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
    /// Dial, verify the host key(s), authenticate. With ProxyJump: the first hop over TCP, then
    /// each next hop and finally the target over a `direct-tcpip` channel through the previous
    /// one (each verified and authenticated separately; agent forwarding and remote forwards
    /// only ever on the target).
    pub async fn connect(route: &Route, opts: &ConnectOptions) -> Result<Session> {
        let all: Vec<&Endpoint> = route
            .jumps
            .iter()
            .chain(std::iter::once(&route.target))
            .collect();
        let remote = RemoteMap::default();
        let mut handles: Vec<Handle<ClientHandler>> = Vec::with_capacity(all.len());
        for (i, ep) in all.iter().enumerate() {
            let last = i + 1 == all.len();
            let extras = if last {
                TargetExtras {
                    agent_fwd: if opts.forward_agent {
                        agent_socket(&opts.agent)
                    } else {
                        None
                    },
                    remote: remote.clone(),
                }
            } else {
                TargetExtras::default()
            };
            let h = match handles.last() {
                None => {
                    let s = tcp(ep, opts.connect_timeout).await?;
                    handshake(ep, s, opts, None, extras).await
                }
                Some(prev) => {
                    let via = all[i - 1].alias.clone();
                    let ch = prev
                        .channel_open_direct_tcpip(
                            ep.host.clone(),
                            u32::from(ep.port),
                            "127.0.0.1",
                            0,
                        )
                        .await
                        .with_context(|| {
                            format!(
                                "ProxyJump {via} could not reach {}",
                                known_hosts::host_entry(&ep.host, ep.port)
                            )
                        })?;
                    handshake(ep, ch.into_stream(), opts, Some(via), extras).await
                }
            };
            let h = if last {
                h?
            } else {
                h.with_context(|| format!("ProxyJump {}", ep.alias))?
            };
            handles.push(h);
        }
        let Some(handle) = handles.pop() else {
            bail!("no endpoint to connect to");
        };
        Ok(Session {
            handle,
            jumps: handles,
            route: route.clone(),
            remote,
            forward_agent: opts.forward_agent,
            agent_link: tokio::sync::Mutex::new(None),
        })
    }

    pub fn is_closed(&self) -> bool {
        self.handle.is_closed() || self.jumps.iter().any(|j| j.is_closed())
    }

    pub async fn close(&self) {
        let _ = self
            .handle
            .disconnect(russh::Disconnect::ByApplication, "", "en")
            .await;
        for j in self.jumps.iter().rev() {
            let _ = j
                .disconnect(russh::Disconnect::ByApplication, "", "en")
                .await;
        }
    }

    /// A `direct-tcpip` channel to `host:port` as seen from the remote host (`-L`).
    pub async fn direct_tcpip(
        &self,
        host: &str,
        port: u16,
        from: std::net::SocketAddr,
    ) -> Result<ChannelStream<Msg>> {
        let ch = self
            .handle
            .channel_open_direct_tcpip(
                host.to_string(),
                u32::from(port),
                from.ip().to_string(),
                u32::from(from.port()),
            )
            .await
            .with_context(|| format!("the remote host could not reach {host}:{port}"))?;
        Ok(ch.into_stream())
    }

    /// Ask the server to listen on `f.bind:f.port` and forward connections to `f.host:f.host_port`
    /// here (`-R`). An empty bind is the remote loopback. Returns the port it listens on (the
    /// server picks one for port 0).
    pub async fn remote_forward(&self, f: &ForwardSpec) -> Result<u16> {
        let bind = match f.bind.as_str() {
            "" => "127.0.0.1".to_string(),
            "*" => "0.0.0.0".to_string(),
            b => b.to_string(),
        };
        let entry = RemoteBinding {
            bind: bind.clone(),
            port: u32::from(f.port),
            host: f.host.clone(),
            host_port: f.host_port,
        };
        if let Ok(mut m) = self.remote.lock() {
            m.push(entry.clone());
        }
        let res = self.handle.tcpip_forward(bind, u32::from(f.port)).await;
        let got = match res {
            Ok(p) if f.port == 0 => u16::try_from(p).unwrap_or(0),
            Ok(_) => f.port,
            Err(e) => {
                if let Ok(mut m) = self.remote.lock() {
                    m.retain(|b| !(b.port == entry.port && b.bind == entry.bind));
                }
                bail!("the remote host refused to listen for -R {f}: {e}");
            }
        };
        if f.port == 0
            && let Ok(mut m) = self.remote.lock()
            && let Some(b) = m.iter_mut().find(|b| b.port == 0 && b.bind == entry.bind)
        {
            b.port = u32::from(got);
        }
        Ok(got)
    }

    /// Bootstrap-mode agent forwarding: a session channel with agent forwarding stays open, and
    /// a stable symlink `<remote LADYBIRD_HOME>/ssh-agent.sock` points at its socket, so panes
    /// started with `SSH_AUTH_SOCK` set to it keep a working agent across reconnects. Returns
    /// the link path. Needs [`ConnectOptions::forward_agent`].
    pub async fn agent_link(&self, remote_home: Option<&str>) -> Result<String> {
        if !self.forward_agent {
            bail!("agent forwarding is off");
        }
        let mut slot = self.agent_link.lock().await;
        if let Some((_, p)) = slot.as_ref() {
            return Ok(p.clone());
        }
        let home = match remote_home {
            Some(h) => crate::ssh::sq(h),
            None => "\"${LADYBIRD_HOME:-$HOME/.ladybird}\"".to_string(),
        };
        let script = format!(
            "d={home}; umask 077; mkdir -p \"$d\" || exit 1; \
             [ -n \"$SSH_AUTH_SOCK\" ] || {{ echo LADYBIRD_ERROR=no-agent; exit 1; }}; \
             ln -sfn \"$SSH_AUTH_SOCK\" \"$d/ssh-agent.sock\" || exit 1; \
             echo \"LADYBIRD_AGENT=$d/ssh-agent.sock\"; exec cat >/dev/null"
        );
        let mut ch = self.handle.channel_open_session().await?;
        ch.agent_forward(false).await?;
        ch.exec(
            true,
            format!("sh -c {}", crate::ssh::sq(&script)).as_bytes(),
        )
        .await?;
        let mut out = Vec::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            let msg = tokio::time::timeout_at(deadline, ch.wait())
                .await
                .map_err(|_| anyhow!("agent forwarding setup timed out"))?;
            match msg {
                Some(ChannelMsg::Data { data }) => {
                    cap_extend(&mut out, &data);
                    let text = String::from_utf8_lossy(&out);
                    if let Some(line) = text.lines().find(|l| l.starts_with("LADYBIRD_")) {
                        if let Some(p) = line.strip_prefix("LADYBIRD_AGENT=") {
                            let p = p.trim().to_string();
                            *slot = Some((ch, p.clone()));
                            return Ok(p);
                        }
                        if line.contains("no-agent") {
                            bail!(
                                "the remote host gave no forwarded agent (sshd AllowAgentForwarding no?)"
                            );
                        }
                    }
                }
                Some(ChannelMsg::ExitStatus { .. }) | Some(ChannelMsg::Close) | None => {
                    bail!("agent forwarding setup failed on the remote host")
                }
                Some(_) => {}
            }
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

    /// Plain mode: a remote login shell on a PTY. Agent forwarding only when it was asked for
    /// ([`ConnectOptions::forward_agent`]); never X11.
    pub async fn open_pty(&self, term: &str, cols: u32, rows: u32) -> Result<Channel<Msg>> {
        let ch = self.handle.channel_open_session().await?;
        if self.forward_agent {
            ch.agent_forward(false).await?;
        }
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
/// Remote forwards and the agent link are set up again on every new session; local forwards
/// keep listening and use whatever session is live.
pub struct Domain {
    pub route: Route,
    pub opts: ConnectOptions,
    pub remote_home: Option<String>,
    pub remote_bin: Option<String>,
    /// Bootstrap search list ([`crate::ssh::SEARCH`] by default).
    pub search: &'static str,
    /// With [`ConnectOptions::forward_agent`]: keep the remote agent link
    /// ([`Session::agent_link`]) up on every session (bootstrap mode).
    pub agent_link: bool,
    live: tokio::sync::Mutex<Option<Live>>,
    connects: AtomicU32,
    remote_forwards: Mutex<Vec<ForwardSpec>>,
    agent_path: Mutex<Option<String>>,
}

/// A listening `-L` forward; dropping it stops listening (open connections finish).
pub struct LocalForward {
    pub addr: std::net::SocketAddr,
    pub spec: ForwardSpec,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for LocalForward {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Host key, auth and missing-server errors: retrying the same connection cannot help.
pub fn is_final(e: &anyhow::Error) -> bool {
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
            agent_link: false,
            live: tokio::sync::Mutex::new(None),
            connects: AtomicU32::new(0),
            remote_forwards: Mutex::new(Vec::new()),
            agent_path: Mutex::new(None),
        }
    }

    fn event(&self, e: DomainEvent) {
        if let Some(f) = &self.opts.events {
            f(e);
        }
    }

    /// Successful SSH connections made so far (tests, diagnostics).
    pub fn connects(&self) -> u32 {
        self.connects.load(Ordering::Relaxed)
    }

    /// Whether a session is up right now (no connecting).
    pub async fn is_live(&self) -> bool {
        self.live
            .lock()
            .await
            .as_ref()
            .is_some_and(|l| !l.session.is_closed())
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
                    let n = self.connects.fetch_add(1, Ordering::Relaxed) + 1;
                    let s = Arc::new(s);
                    self.after_connect(&s).await;
                    *live = Some(Live {
                        session: s.clone(),
                        socket: None,
                    });
                    self.event(DomainEvent::Connected { connects: n });
                    return Ok(s);
                }
                Err(e) if is_final(&e) || attempt >= self.opts.reconnect_attempts => return Err(e),
                Err(e) => {
                    attempt += 1;
                    self.event(DomainEvent::Reconnecting {
                        attempt,
                        delay,
                        error: format!("{e:#}"),
                    });
                    tokio::time::sleep(delay).await;
                    delay = (delay * 2).min(self.opts.backoff_max);
                }
            }
        }
    }

    /// Re-request the remote forwards and the agent link on a fresh session. Failures are
    /// reported, never fatal: the pane matters more than a forward.
    async fn after_connect(&self, s: &Session) {
        let fwds = self
            .remote_forwards
            .lock()
            .map(|f| f.clone())
            .unwrap_or_default();
        for f in fwds {
            if let Err(e) = s.remote_forward(&f).await {
                self.event(DomainEvent::ForwardFailed {
                    forward: format!("-R {f}"),
                    error: format!("{e:#}"),
                });
            }
        }
        if self.agent_link && self.opts.forward_agent {
            match s.agent_link(self.remote_home.as_deref()).await {
                Ok(p) => {
                    if let Ok(mut g) = self.agent_path.lock() {
                        *g = Some(p);
                    }
                }
                Err(e) => self.event(DomainEvent::ForwardFailed {
                    forward: "agent".into(),
                    error: format!("{e:#}"),
                }),
            }
        }
    }

    /// The remote path of the forwarded agent's stable link (bootstrap mode with
    /// [`Domain::agent_link`]), once a session set it up.
    pub fn agent_socket(&self) -> Option<String> {
        self.agent_path.lock().ok().and_then(|g| g.clone())
    }

    /// `-R`: listen on the remote host, now and after every reconnect. Returns the remote port
    /// (the one the server picked for port 0, which later reconnects ask for again).
    pub async fn add_remote_forward(&self, f: &ForwardSpec) -> Result<u16> {
        let s = self.session().await?;
        let port = s.remote_forward(f).await?;
        let mut keep = f.clone();
        keep.port = port;
        if let Ok(mut v) = self.remote_forwards.lock() {
            v.push(keep);
        }
        Ok(port)
    }

    /// `-L`: listen on `f.bind_addr():f.port` here and send each connection to `f.host:f.host_port`
    /// through the live session (reconnecting first when it dropped).
    pub async fn forward_local(self: &Arc<Self>, f: &ForwardSpec) -> Result<LocalForward> {
        let listener = tokio::net::TcpListener::bind((f.bind_addr(), f.port))
            .await
            .with_context(|| format!("-L {f}: cannot listen on {}:{}", f.bind_addr(), f.port))?;
        let addr = listener.local_addr()?;
        let d = self.clone();
        let spec = f.clone();
        let task = tokio::spawn(async move {
            loop {
                let (mut sock, peer) = match listener.accept().await {
                    Ok(x) => x,
                    Err(_) => {
                        // Out of descriptors and the like: wait, do not spin.
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    }
                };
                let _ = sock.set_nodelay(true);
                let (d, spec) = (d.clone(), spec.clone());
                tokio::spawn(async move {
                    let res = async {
                        let s = d.session().await?;
                        s.direct_tcpip(&spec.host, spec.host_port, peer).await
                    }
                    .await;
                    match res {
                        Ok(mut ch) => {
                            let _ = tokio::io::copy_bidirectional(&mut sock, &mut ch).await;
                        }
                        Err(e) => d.event(DomainEvent::ForwardFailed {
                            forward: format!("-L {spec}"),
                            error: format!("{e:#}"),
                        }),
                    }
                });
            }
        });
        Ok(LocalForward {
            addr,
            spec: f.clone(),
            task,
        })
    }

    /// Keep the session up in the background (for `-R` forwards and `lb ssh -N`): every `every`,
    /// reconnect (with backoff) when it dropped. Stops on a final error (host key, auth).
    pub fn watch(self: &Arc<Self>, every: Duration) -> tokio::task::JoinHandle<()> {
        let d = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(every).await;
                if d.is_live().await {
                    continue;
                }
                if let Err(e) = d.session().await
                    && is_final(&e)
                {
                    return;
                }
            }
        })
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
