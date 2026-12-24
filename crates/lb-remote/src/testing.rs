//! An in-process russh SSH *server* for loopback tests (never built into release binaries:
//! `cfg(test)` or the `test-server` feature). Keys are generated at run time.
//!
//! - publickey auth against an allow list (user name checked too);
//! - `exec`: runs the command with the local `/bin/sh` under a fake `HOME` (so the real
//!   bootstrap and install scripts run end to end);
//! - `pty` + `shell`: a tiny fake shell (`fake-shell term=.. size=CxR`, echoes input, reports
//!   window changes, `exit` ends with status 0);
//! - `direct-streamlocal` and `direct-tcpip` forwarding (ProxyJump goes through the latter);
//! - `tcpip-forward` (remote forwards: a loopback listener whose connections come back to the
//!   client as `forwarded-tcpip` channels), cut by [`TestServer::drop_sessions`] like sshd does;
//! - agent forwarding: after `auth-agent-req`, exec'd commands get `SSH_AUTH_SOCK` pointing at a
//!   socket in the fake home whose connections are opened back to the client as agent channels
//!   (never the test runner's own agent: `SSH_AUTH_SOCK` is removed otherwise);
//! - [`TestServer::drop_sessions`] cuts every connection (reconnect tests);
//! - [`TestServer::open_hostile_channels`] tries agent/X11/session channels towards the client.
//!
//! [`openssh`] runs the real OpenSSH `sshd` instead, for interop tests. [`link`] is a slow way to a
//! server.

#[cfg(unix)]
pub mod link;
#[cfg(unix)]
pub mod openssh;

use russh::keys::{PrivateKey, PublicKey};
use russh::server::{self, Auth, Msg, Session, VerifiedPublicKey};
use russh::{Channel, ChannelId, ChannelMsg};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// A fresh Ed25519 key from the system RNG.
pub fn random_key() -> PrivateKey {
    use ring::rand::SecureRandom;
    let mut seed = [0u8; 32];
    ring::rand::SystemRandom::new()
        .fill(&mut seed)
        .unwrap_or_else(|_| panic!("system RNG failed"));
    PrivateKey::from(russh::keys::ssh_key::private::Ed25519Keypair::from_seed(
        &seed,
    ))
}

/// Write `key` (OpenSSH format, 0600) and its `.pub`.
pub fn write_key(key: &PrivateKey, path: &Path) -> std::io::Result<()> {
    let pem = key
        .to_openssh(russh::keys::ssh_key::LineEnding::LF)
        .map_err(std::io::Error::other)?;
    crate::write_private(path, pem.as_bytes())?;
    let public = key
        .public_key()
        .to_openssh()
        .map_err(std::io::Error::other)?;
    let mut p = path.as_os_str().to_owned();
    p.push(".pub");
    std::fs::write(PathBuf::from(p), public + "\n")
}

/// An in-process ssh-agent (russh's agent server) on `sock`, holding `keys`. Abort the task to
/// stop it. Tests use it instead of the user's real agent.
#[cfg(unix)]
pub async fn start_agent(sock: &Path, keys: &[PrivateKey]) -> tokio::task::JoinHandle<()> {
    let listener = tokio::net::UnixListener::bind(sock).unwrap_or_else(|e| panic!("bind: {e}"));
    let incoming = Box::pin(futures_util::stream::unfold(listener, |l| async move {
        let r = l.accept().await.map(|(s, _)| s);
        Some((r, l))
    }));
    let t = tokio::spawn(async move {
        let _ = russh::keys::agent::server::serve(incoming, ()).await;
    });
    let mut add = russh::keys::agent::client::AgentClient::connect_uds(sock)
        .await
        .unwrap_or_else(|e| panic!("agent: {e}"));
    for k in keys {
        add.add_identity(k, &[])
            .await
            .unwrap_or_else(|e| panic!("add_identity: {e}"));
    }
    t
}

/// The host key blob (for known_hosts lines).
pub fn blob(key: &PublicKey) -> Vec<u8> {
    key.to_bytes().unwrap_or_default()
}

#[derive(Clone)]
pub struct ServerConfig {
    pub user: String,
    pub authorized: Vec<PublicKey>,
    /// `HOME` for exec'd commands.
    pub home: PathBuf,
}

pub struct TestServer {
    pub addr: SocketAddr,
    pub host_key: PrivateKey,
    /// Connections accepted (TCP).
    pub accepted: Arc<AtomicU32>,
    /// Successful logins.
    pub logins: Arc<AtomicU32>,
    /// What the fake shell's PTY requests asked for: (term, cols, rows).
    pub ptys: Arc<Mutex<Vec<(String, u32, u32)>>>,
    /// Exec'd commands (first line only).
    pub execs: Arc<Mutex<Vec<String>>>,
    /// Remote forwards currently listening: (bind address, port).
    pub forwards: Arc<Mutex<Vec<(String, u32)>>>,
    /// Agent forwarding requests seen.
    pub agent_requests: Arc<AtomicU32>,
    handles: Arc<Mutex<Vec<server::Handle>>>,
    tasks: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>>,
    accept_task: tokio::task::JoinHandle<()>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.accept_task.abort();
        if let Ok(t) = self.tasks.lock() {
            for t in t.iter() {
                t.abort();
            }
        }
    }
}

#[derive(Clone)]
struct Conn {
    cfg: Arc<ServerConfig>,
    logins: Arc<AtomicU32>,
    ptys: Arc<Mutex<Vec<(String, u32, u32)>>>,
    execs: Arc<Mutex<Vec<String>>>,
    forwards: Arc<Mutex<Vec<(String, u32)>>>,
    agent_requests: Arc<AtomicU32>,
    /// Shared with the server: listener tasks die with [`TestServer::drop_sessions`].
    tasks: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>>,
}

static AGENT_N: AtomicU32 = AtomicU32::new(0);

impl TestServer {
    pub async fn start(cfg: ServerConfig) -> TestServer {
        TestServer::start_with_key(cfg, random_key()).await
    }

    pub async fn start_with_key(cfg: ServerConfig, host_key: PrivateKey) -> TestServer {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap_or_else(|e| panic!("bind: {e}"));
        let addr = listener
            .local_addr()
            .unwrap_or_else(|e| panic!("addr: {e}"));
        let config = Arc::new(server::Config {
            keys: vec![host_key.clone()],
            auth_rejection_time: std::time::Duration::from_millis(1),
            auth_rejection_time_initial: Some(std::time::Duration::ZERO),
            ..Default::default()
        });
        let accepted = Arc::new(AtomicU32::new(0));
        let logins = Arc::new(AtomicU32::new(0));
        let ptys = Arc::new(Mutex::new(Vec::new()));
        let execs = Arc::new(Mutex::new(Vec::new()));
        let handles = Arc::new(Mutex::new(Vec::new()));
        let tasks: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>> = Arc::new(Mutex::new(Vec::new()));
        let forwards = Arc::new(Mutex::new(Vec::new()));
        let agent_requests = Arc::new(AtomicU32::new(0));
        let conn = Conn {
            cfg: Arc::new(cfg),
            logins: logins.clone(),
            ptys: ptys.clone(),
            execs: execs.clone(),
            forwards: forwards.clone(),
            agent_requests: agent_requests.clone(),
            tasks: tasks.clone(),
        };
        let (acc, hs, ts) = (accepted.clone(), handles.clone(), tasks.clone());
        let accept_task = tokio::spawn(async move {
            while let Ok((sock, _)) = listener.accept().await {
                acc.fetch_add(1, Ordering::Relaxed);
                let (config, conn, hs) = (config.clone(), conn.clone(), hs.clone());
                let t = tokio::spawn(async move {
                    // Polled here (not spawned by russh), so aborting this task drops the socket.
                    if let Ok((handle, session)) = server::start_stream(config, sock, conn).await {
                        if let Ok(mut h) = hs.lock() {
                            h.push(handle);
                        }
                        let _ = session.await;
                    }
                });
                if let Ok(mut ts) = ts.lock() {
                    ts.push(t);
                }
            }
        });
        TestServer {
            addr,
            host_key,
            accepted,
            logins,
            ptys,
            execs,
            forwards,
            agent_requests,
            handles,
            tasks,
            accept_task,
        }
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// A known_hosts line recording `key` for `host:port` (e.g. a different key: a "changed" host).
    pub fn known_hosts_line_for(key: &PrivateKey, host: &str, port: u16) -> String {
        use base64::Engine as _;
        let b = blob(key.public_key());
        format!(
            "{} {} {}\n",
            crate::known_hosts::host_entry(host, port),
            crate::known_hosts::blob_algorithm(&b).unwrap_or("?"),
            base64::engine::general_purpose::STANDARD.encode(&b)
        )
    }

    /// A known_hosts line for this server under `host`.
    pub fn known_hosts_line(&self, host: &str) -> String {
        use base64::Engine as _;
        let b = blob(self.host_key.public_key());
        format!(
            "{} {} {}\n",
            crate::known_hosts::host_entry(host, self.port()),
            crate::known_hosts::blob_algorithm(&b).unwrap_or("?"),
            base64::engine::general_purpose::STANDARD.encode(&b)
        )
    }

    /// Cut every live connection (the session tasks are aborted, sockets closed).
    pub fn drop_sessions(&self) {
        if let Ok(mut t) = self.tasks.lock() {
            for t in t.drain(..) {
                t.abort();
            }
        }
        if let Ok(mut h) = self.handles.lock() {
            h.clear();
        }
        if let Ok(mut f) = self.forwards.lock() {
            f.clear();
        }
    }

    /// Try to open agent, X11, session, direct-tcpip and unrequested forwarded-tcpip channels
    /// towards every connected client.
    /// Returns how many the client accepted (must be 0).
    pub async fn open_hostile_channels(&self) -> usize {
        let handles: Vec<server::Handle> =
            self.handles.lock().map(|h| h.clone()).unwrap_or_default();
        let mut accepted = 0;
        for h in handles {
            accepted += usize::from(h.channel_open_agent().await.is_ok());
            accepted += usize::from(h.channel_open_x11("127.0.0.1", 6000).await.is_ok());
            accepted += usize::from(h.channel_open_session().await.is_ok());
            accepted += usize::from(
                h.channel_open_direct_tcpip("127.0.0.1", 22, "127.0.0.1", 1)
                    .await
                    .is_ok(),
            );
            // A forwarded port the client never asked for (`-R` it did not request).
            accepted += usize::from(
                h.channel_open_forwarded_tcpip("127.0.0.1", 1, "127.0.0.1", 1)
                    .await
                    .is_ok(),
            );
        }
        accepted
    }
}

impl server::Handler for Conn {
    type Error = russh::Error;

    async fn auth_publickey_offered(
        &mut self,
        user: &str,
        offer: server::PublicKeyOffer<'_>,
    ) -> Result<Auth, Self::Error> {
        let ok = user == self.cfg.user
            && self
                .cfg
                .authorized
                .iter()
                .any(|k| k.key_data() == offer.public_key.key_data());
        Ok(if ok { Auth::Accept } else { Auth::reject() })
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        key: VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        let ok = user == self.cfg.user
            && self
                .cfg
                .authorized
                .iter()
                .any(|k| k.key_data() == key.public_key.key_data());
        if ok {
            self.logins.fetch_add(1, Ordering::Relaxed);
            Ok(Auth::Accept)
        } else {
            Ok(Auth::reject())
        }
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: server::ChannelOpenHandle,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        let me = self.clone();
        let handle = session.handle();
        tokio::spawn(async move { me.session_channel(channel, handle).await });
        Ok(())
    }

    async fn agent_request(
        &mut self,
        _channel: ChannelId,
        _session: &mut Session,
    ) -> Result<bool, Self::Error> {
        self.agent_requests.fetch_add(1, Ordering::Relaxed);
        Ok(true)
    }

    async fn tcpip_forward(
        &mut self,
        address: &str,
        port: &mut u32,
        session: &mut Session,
    ) -> Result<bool, Self::Error> {
        let addr = if address.is_empty() || address == "localhost" {
            "127.0.0.1"
        } else {
            address
        };
        let Ok(p) = u16::try_from(*port) else {
            return Ok(false);
        };
        let Ok(listener) = tokio::net::TcpListener::bind((addr, p)).await else {
            return Ok(false);
        };
        let Ok(local) = listener.local_addr() else {
            return Ok(false);
        };
        *port = u32::from(local.port());
        let (bound, bport) = (address.to_string(), *port);
        if let Ok(mut f) = self.forwards.lock() {
            f.push((bound.clone(), bport));
        }
        let handle = session.handle();
        let t = tokio::spawn(async move {
            while let Ok((mut sock, peer)) = listener.accept().await {
                let ch = handle
                    .channel_open_forwarded_tcpip(
                        bound.clone(),
                        bport,
                        peer.ip().to_string(),
                        u32::from(peer.port()),
                    )
                    .await;
                if let Ok(ch) = ch {
                    tokio::spawn(async move {
                        let mut c = ch.into_stream();
                        let _ = tokio::io::copy_bidirectional(&mut sock, &mut c).await;
                    });
                }
            }
        });
        if let Ok(mut ts) = self.tasks.lock() {
            ts.push(t);
        }
        Ok(true)
    }

    async fn channel_open_direct_streamlocal(
        &mut self,
        channel: Channel<Msg>,
        socket_path: &str,
        reply: server::ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        match tokio::net::UnixStream::connect(socket_path).await {
            Ok(mut s) => {
                reply.accept().await;
                tokio::spawn(async move {
                    let mut c = channel.into_stream();
                    let _ = tokio::io::copy_bidirectional(&mut s, &mut c).await;
                });
            }
            Err(_) => reply.reject(russh::ChannelOpenFailure::ConnectFailed).await,
        }
        Ok(())
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host_to_connect: &str,
        port_to_connect: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: server::ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        let port = u16::try_from(port_to_connect).unwrap_or(0);
        match tokio::net::TcpStream::connect((host_to_connect, port)).await {
            Ok(mut s) => {
                reply.accept().await;
                tokio::spawn(async move {
                    let mut c = channel.into_stream();
                    let _ = tokio::io::copy_bidirectional(&mut s, &mut c).await;
                });
            }
            Err(_) => reply.reject(russh::ChannelOpenFailure::ConnectFailed).await,
        }
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        _data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)
    }

    #[allow(clippy::too_many_arguments)]
    async fn pty_request(
        &mut self,
        channel: ChannelId,
        _term: &str,
        _col_width: u32,
        _row_height: u32,
        _pix_width: u32,
        _pix_height: u32,
        _modes: &[(russh::Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)
    }
}

impl Conn {
    /// A socket in the fake home whose connections become agent channels to the client.
    fn agent_socket(&self, handle: server::Handle) -> Option<PathBuf> {
        let dir = self.cfg.home.join(".lb-test-agent");
        std::fs::create_dir_all(&dir).ok()?;
        let path = dir.join(format!(
            "a{}-{}.sock",
            std::process::id(),
            AGENT_N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_file(&path);
        let listener = tokio::net::UnixListener::bind(&path).ok()?;
        let t = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                if let Ok(ch) = handle.channel_open_agent().await {
                    tokio::spawn(async move {
                        let mut c = ch.into_stream();
                        let _ = tokio::io::copy_bidirectional(&mut sock, &mut c).await;
                    });
                }
            }
        });
        if let Ok(mut ts) = self.tasks.lock() {
            ts.push(t);
        }
        Some(path)
    }

    async fn session_channel(self, mut channel: Channel<Msg>, handle: server::Handle) {
        let mut pty: Option<(String, u32, u32)> = None;
        let mut agent: Option<PathBuf> = None;
        while let Some(msg) = channel.wait().await {
            match msg {
                ChannelMsg::AgentForward { .. } => {
                    if agent.is_none() {
                        agent = self.agent_socket(handle.clone());
                    }
                }
                ChannelMsg::RequestPty {
                    term,
                    col_width,
                    row_height,
                    ..
                } => {
                    if let Ok(mut p) = self.ptys.lock() {
                        p.push((term.clone(), col_width, row_height));
                    }
                    pty = Some((term, col_width, row_height));
                }
                ChannelMsg::RequestShell { .. } => {
                    return fake_shell(channel, pty.unwrap_or(("dumb".into(), 80, 24))).await;
                }
                ChannelMsg::Exec { command, .. } => {
                    let cmd = String::from_utf8_lossy(&command).into_owned();
                    if let Ok(mut e) = self.execs.lock() {
                        e.push(cmd.lines().next().unwrap_or("").to_string());
                    }
                    return run_exec(channel, &cmd, &self.cfg.home, agent.as_deref()).await;
                }
                ChannelMsg::Eof | ChannelMsg::Close => return,
                _ => {}
            }
        }
    }
}

async fn fake_shell(channel: Channel<Msg>, (term, cols, rows): (String, u32, u32)) {
    let (mut rd, wr) = channel.split();
    let _ = wr
        .data_bytes(format!("fake-shell term={term} size={cols}x{rows}\r\n").into_bytes())
        .await;
    let mut line = Vec::new();
    while let Some(msg) = rd.wait().await {
        match msg {
            ChannelMsg::Data { data } => {
                let _ = wr.data_bytes([b"echo:".as_slice(), &data].concat()).await;
                line.extend_from_slice(&data);
                if line.ends_with(b"exit\r") || line.ends_with(b"exit\n") {
                    let _ = wr.exit_status(0).await;
                    let _ = wr.eof().await;
                    let _ = wr.close().await;
                    return;
                }
            }
            ChannelMsg::WindowChange {
                col_width,
                row_height,
                ..
            } => {
                let _ = wr
                    .data_bytes(format!("resize {col_width}x{row_height}\r\n").into_bytes())
                    .await;
            }
            ChannelMsg::Eof | ChannelMsg::Close => return,
            _ => {}
        }
    }
}

async fn run_exec(channel: Channel<Msg>, cmd: &str, home: &Path, agent: Option<&Path>) {
    let (mut rd, wr) = channel.split();
    let mut command = tokio::process::Command::new("/bin/sh");
    command.env_remove("SSH_AUTH_SOCK");
    if let Some(a) = agent {
        command.env("SSH_AUTH_SOCK", a);
    }
    let child = command
        .arg("-c")
        .arg(cmd)
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .env_remove("LADYBIRD_HOME")
        .current_dir(home)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn();
    let Ok(mut child) = child else {
        let _ = wr.exit_status(127).await;
        let _ = wr.close().await;
        return;
    };
    let mut stdin = child.stdin.take();
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let feed = async {
        while let Some(msg) = rd.wait().await {
            match msg {
                ChannelMsg::Data { data } => {
                    if let Some(s) = stdin.as_mut()
                        && s.write_all(&data).await.is_err()
                    {
                        stdin = None;
                    }
                }
                ChannelMsg::Eof | ChannelMsg::Close => break,
                _ => {}
            }
        }
        drop(stdin.take());
    };
    let out = async {
        let mut buf = vec![0u8; 32 * 1024];
        if let Some(o) = stdout.as_mut() {
            while let Ok(n) = o.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                let _ = wr.data_bytes(buf[..n].to_vec()).await;
            }
        }
    };
    let err = async {
        let mut buf = Vec::new();
        if let Some(e) = stderr.as_mut() {
            let _ = e.read_to_end(&mut buf).await;
        }
        buf
    };
    let ((), (), errbuf) = tokio::join!(feed, out, err);
    if !errbuf.is_empty() {
        let _ = wr.extended_data_bytes(1, errbuf).await;
    }
    let code = child
        .wait()
        .await
        .ok()
        .and_then(|s| s.code())
        .unwrap_or(255);
    let _ = wr.exit_status(code as u32).await;
    let _ = wr.eof().await;
    let _ = wr.close().await;
}
