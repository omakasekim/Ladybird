//! Native SSH servers (servers.json entries with `ssh.native`, made by `lb ssh`, native
//! `lb connect ssh` or the domain picker): one [`Domain`] per server, kept across reconnects,
//! so a dropped link reuses the resolved route, the remote socket path, unlocked keys and the
//! port forwards (the connection loop in conn.rs backs off between attempts; panes live on the
//! remote server and are attached again).
//!
//! Nothing here shows UI. An unknown host key becomes [`NetEvent::HostKey`], a changed one
//! [`NetEvent::HostKeyChanged`] (refused; the app may offer an explicit replace), and a host
//! without `ladybirdd` [`NetEvent::ServerMissing`] (each once per server and key); the app asks
//! in its SSH prompt overlay (app/domains.rs) and the next retry picks up the answer. An
//! encrypted identity file becomes [`NetEvent::Passphrase`]; the connection waits for
//! [`Net::ssh_passphrase`].
//!
//! From the servers.json entry (v0.6): `jump` (a `-J` override), `local_forwards` /
//! `remote_forwards` (started with the domain, re-established on reconnect) and
//! `forward_agent` (opt-in; the remote server gives every pane `SSH_AUTH_SOCK`).
//!
//! What only the user can settle is not tried again every few seconds ([`Hold`]): a server
//! counts failed logins, and OpenSSH from 9.8 on locks the address out for minutes.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use lb_remote::native::{
    ConnectOptions, Domain, DomainEvent, LocalForward, PassphrasePrompt, Route, SshError,
};
use lb_remote::ssh::SshSpec;
use lb_remote::ssh_config::ForwardSpec;
use tokio::sync::oneshot;

use super::{Net, NetEvent, Shared, lock};

#[derive(Default)]
pub(crate) struct SshState {
    domains: Mutex<HashMap<String, Arc<Domain>>>,
    /// Servers the user allowed to install `ladybirdd` on.
    install_ok: Mutex<HashSet<String>>,
    /// Questions already sent to the app (server + fingerprint, server + "missing").
    reported: Mutex<HashSet<String>>,
    /// Passphrase questions waiting for the app's answer.
    asks: Mutex<HashMap<u64, oneshot::Sender<Option<String>>>>,
    next_ask: AtomicU64,
    /// Ends a server's [`Hold`] early ([`Net::ssh_retry`]).
    retry: Mutex<HashMap<String, Arc<tokio::sync::Notify>>>,
    /// Listening `-L` forwards per server (dropped with the server).
    locals: Mutex<HashMap<String, Vec<LocalForward>>>,
    /// Servers whose `-R` forwards were requested (the Domain renews them on reconnect).
    remotes_started: Mutex<HashSet<String>>,
    /// Tests: this config instead of ~/.ssh/config.
    #[cfg(test)]
    config: Mutex<Option<lb_remote::ssh_config::SshConfig>>,
    /// Tests: this agent socket instead of none.
    #[cfg(test)]
    agent: Mutex<Option<PathBuf>>,
}

impl Net {
    /// The user agreed to upload `ladybirdd` (from a verified local tarball) to `server`.
    pub fn ssh_allow_install(&self, server: &str) {
        lock(&self.shared.ssh.install_ok).insert(server.to_string());
    }

    /// Forget the questions asked about `server` (after an answer, so a later change asks again).
    pub fn ssh_forget_questions(&self, server: &str) {
        let p = format!("{server}/");
        lock(&self.shared.ssh.reported).retain(|k| !k.starts_with(&p));
    }

    /// The user wants `server` now: ask again what was declined, and stop waiting to connect.
    pub fn ssh_retry(&self, server: &str) {
        self.ssh_forget_questions(server);
        if let Some(n) = lock(&self.shared.ssh.retry).get(server) {
            n.notify_waiters();
        }
    }

    /// Answer [`NetEvent::Passphrase`] `id` (`None`: skip that key). Unknown ids are ignored.
    pub fn ssh_passphrase(&self, id: u64, pass: Option<String>) {
        if let Some(tx) = lock(&self.shared.ssh.asks).remove(&id) {
            let _ = tx.send(pass);
        }
    }

    /// The forwarded agent's link on `server` (with `forward_agent`), for new panes' env.
    pub fn ssh_agent_socket(&self, server: &str) -> Option<String> {
        lock(&self.shared.ssh.domains)
            .get(server)
            .and_then(|d| d.agent_socket())
    }

    /// Stop the forwards of `server` and forget its session (it was removed or disconnected).
    pub(crate) fn ssh_stop_forwards(&self, server: &str) {
        lock(&self.shared.ssh.locals).remove(server);
        lock(&self.shared.ssh.remotes_started).remove(server);
        lock(&self.shared.ssh.domains).remove(server);
    }
}

fn passphrase_prompt(shared: &Arc<Shared>, server: &str) -> PassphrasePrompt {
    let (shared, server) = (Arc::downgrade(shared), server.to_string());
    Arc::new(move |key: PathBuf| {
        let (shared, server) = (shared.clone(), server.clone());
        Box::pin(async move {
            let shared = shared.upgrade()?;
            // Skipped before: the retries do not nag. `ssh_retry` asks again.
            let skipped = format!("{server}/passphrase/{}", key.display());
            if lock(&shared.ssh.reported).contains(&skipped) {
                return None;
            }
            let weak = Arc::downgrade(&shared);
            let id = shared.ssh.next_ask.fetch_add(1, Ordering::Relaxed) + 1;
            let (tx, rx) = oneshot::channel();
            lock(&shared.ssh.asks).insert(id, tx);
            shared.push(NetEvent::Passphrase { server, id, key });
            drop(shared);
            // No answer within ten minutes: skip the key (the app may have closed the prompt).
            let answer = tokio::time::timeout(std::time::Duration::from_secs(600), rx)
                .await
                .ok()
                .and_then(Result::ok)
                .flatten();
            if answer.is_none()
                && let Some(shared) = weak.upgrade()
            {
                lock(&shared.ssh.reported).insert(skipped);
            }
            answer
        })
    })
}

fn domain(shared: &Arc<Shared>, server: &str, spec: &SshSpec) -> Result<Arc<Domain>, String> {
    let mut m = lock(&shared.ssh.domains);
    if let Some(d) = m.get(server) {
        return Ok(d.clone());
    }
    #[cfg(test)]
    let cfg = lock(&shared.ssh.config).clone().unwrap_or_default();
    #[cfg(not(test))]
    let cfg = lb_remote::ssh_config::SshConfig::load_user().map_err(|e| format!("{e:#}"))?;
    let route = Route::resolve_jump(&spec.target, &cfg, spec.port, None, spec.jump.as_deref())
        .map_err(|e| format!("{e:#}"))?;
    let weak = Arc::downgrade(shared);
    let name = server.to_string();
    let events: lb_remote::native::DomainEvents = Arc::new(move |e| {
        let text = match e {
            DomainEvent::ForwardFailed { forward, error } => format!("{forward}: {error}"),
            DomainEvent::ForwardRestored { forward } => format!("{forward}: works again"),
            _ => return,
        };
        if let Some(s) = weak.upgrade() {
            s.push(NetEvent::SshNote {
                server: name.clone(),
                text,
            });
        }
    });
    let opts = ConnectOptions {
        // The connection loop (conn.rs) already backs off between attempts.
        reconnect_attempts: 0,
        // Tests never talk to the user's real agent.
        #[cfg(test)]
        agent: match lock(&shared.ssh.agent).clone() {
            Some(p) => lb_remote::native::Agent::Path(p),
            None => lb_remote::native::Agent::Off,
        },
        #[cfg(not(test))]
        agent: lb_remote::native::Agent::Env,
        forward_agent: spec.forward_agent,
        passphrase: Some(passphrase_prompt(shared, server)),
        events: Some(events),
        ..Default::default()
    };
    let mut d = Domain::new(route, opts);
    d.remote_home = spec.remote_home.clone();
    d.remote_bin = spec.remote_bin.clone();
    d.agent_link = spec.forward_agent;
    let d = Arc::new(d);
    m.insert(server.to_string(), d.clone());
    Ok(d)
}

fn report_once(shared: &Shared, key: String) -> bool {
    lock(&shared.ssh.reported).insert(key)
}

fn note(shared: &Shared, server: &str, text: String) {
    shared.push(NetEvent::SshNote {
        server: server.to_string(),
        text,
    });
}

/// The servers.json forwards, once per server: `-L` listeners now, `-R` once a session is up
/// (the Domain asks again after every reconnect). Bad specs and failed binds become notes.
async fn start_forwards(shared: &Shared, server: &str, spec: &SshSpec, d: &Arc<Domain>) {
    let first_locals = !lock(&shared.ssh.locals).contains_key(server);
    if first_locals {
        let mut held = Vec::new();
        for s in &spec.local_forwards {
            match ForwardSpec::parse(s) {
                Ok(f) => match d.forward_local(&f).await {
                    Ok(lf) => held.push(lf),
                    Err(e) => note(shared, server, format!("{e:#}")),
                },
                Err(e) => note(shared, server, format!("-L {s}: {e:#}")),
            }
        }
        lock(&shared.ssh.locals).insert(server.to_string(), held);
    }
    if !lock(&shared.ssh.remotes_started).insert(server.to_string()) {
        return;
    }
    for s in &spec.remote_forwards {
        match ForwardSpec::parse(s) {
            Ok(f) => {
                if let Err(e) = d.add_remote_forward(&f).await {
                    note(shared, server, format!("{e:#}"));
                }
            }
            Err(e) => note(shared, server, format!("-R {s}: {e:#}")),
        }
    }
}

/// Install from the local release that matches the remote arch; returns a Domain pointed at it.
async fn install(
    shared: &Shared,
    server: &str,
    d: &Domain,
    arch: &str,
) -> Result<Arc<Domain>, String> {
    let a = lb_remote::release::linux_arch(arch)
        .ok_or_else(|| format!("no Linux release for {arch}"))?;
    let home = std::env::var_os("LADYBIRD_HOME")
        .filter(|h| !h.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| lb_remote::ssh_config::home_dir().map(|h| h.join(".ladybird")));
    let dirs = lb_remote::release::search_dirs(home.as_deref());
    let rel = lb_remote::release::find(&dirs, lb_proto::VERSION, a)
        .map_err(|e| format!("{e:#}"))?
        .ok_or_else(|| format!("no local ladybird-{}-{a}-linux.tar.gz", lb_proto::VERSION))?;
    let s = d.session().await.map_err(|e| format!("{e:#}"))?;
    let bin = s.install(&rel).await.map_err(|e| format!("{e:#}"))?;
    let mut nd = Domain::new(d.route.clone(), d.opts.clone());
    nd.remote_home = d.remote_home.clone();
    nd.remote_bin = Some(bin);
    nd.agent_link = d.agent_link;
    let nd = Arc::new(nd);
    lock(&shared.ssh.domains).insert(server.to_string(), nd.clone());
    lock(&shared.ssh.install_ok).remove(server);
    Ok(nd)
}

/// When to try again after an error that more attempts do not fix by themselves.
#[cfg(unix)]
pub(crate) enum Hold {
    /// The host key of this question gets recorded: at once then, whoever records it.
    KeyRecorded(Box<lb_remote::native::HostKeyQuestion>),
    /// The server took none of our keys: it may after an `ssh-add` or a new `authorized_keys`.
    Login,
}

/// The longest wait of a [`Hold`]: the cause may also be fixed where we cannot see it.
#[cfg(all(unix, not(test)))]
const HOLD_MAX: std::time::Duration = std::time::Duration::from_secs(60);
#[cfg(all(unix, test))]
const HOLD_MAX: std::time::Duration = std::time::Duration::from_secs(3);

#[cfg(unix)]
impl Hold {
    pub(crate) fn max(&self) -> std::time::Duration {
        HOLD_MAX
    }

    /// Wait until another attempt makes sense.
    pub(crate) async fn wait(self, shared: &Shared, server: &str) {
        let retry = lock(&shared.ssh.retry)
            .entry(server.to_string())
            .or_default()
            .clone();
        let recorded = async {
            let Hold::KeyRecorded(q) = self else {
                return std::future::pending().await;
            };
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                if q.is_recorded() {
                    return;
                }
            }
        };
        tokio::select! {
            () = recorded => {}
            () = retry.notified() => {}
            () = tokio::time::sleep(HOLD_MAX) => {}
        }
    }
}

/// Why [`connect`] failed.
#[cfg(unix)]
pub(crate) struct Failed {
    pub(crate) reason: String,
    pub(crate) hold: Option<Hold>,
}

#[cfg(unix)]
impl From<String> for Failed {
    fn from(reason: String) -> Failed {
        Failed { reason, hold: None }
    }
}

/// A stream to the server's remote `ladybirdd`, over the native SSH session.
#[cfg(unix)]
pub(crate) async fn connect(
    shared: &Arc<Shared>,
    server: &str,
    spec: &SshSpec,
) -> Result<tokio::net::UnixStream, Failed> {
    let d = domain(shared, server, spec)?;
    let e = match d.open_unix().await {
        Ok(s) => {
            start_forwards(shared, server, spec, &d).await;
            return Ok(s);
        }
        Err(e) => e,
    };
    let mut hold = None;
    match e.downcast_ref::<SshError>() {
        Some(SshError::UnknownHostKey { question, .. }) => {
            hold = Some(Hold::KeyRecorded(question.clone()));
            if report_once(shared, format!("{server}/{}", question.fingerprint)) {
                shared.push(NetEvent::HostKey {
                    server: server.to_string(),
                    question: question.clone(),
                });
            }
        }
        Some(SshError::HostKeyChanged {
            question,
            path,
            line,
            ..
        }) => {
            hold = Some(Hold::KeyRecorded(question.clone()));
            if report_once(shared, format!("{server}/changed/{}", question.fingerprint)) {
                shared.push(NetEvent::HostKeyChanged {
                    server: server.to_string(),
                    question: question.clone(),
                    path: path.clone(),
                    line: *line,
                });
            }
        }
        Some(SshError::ServerMissing { os, arch }) => {
            let allowed = lock(&shared.ssh.install_ok).contains(server);
            if allowed && os == "Linux" {
                let nd = install(shared, server, &d, arch).await?;
                let s = nd.open_unix().await.map_err(|e| format!("{e:#}"))?;
                start_forwards(shared, server, spec, &nd).await;
                return Ok(s);
            }
            if report_once(shared, format!("{server}/missing")) {
                shared.push(NetEvent::ServerMissing {
                    server: server.to_string(),
                    os: os.clone(),
                    arch: arch.clone(),
                });
            }
        }
        Some(SshError::AuthFailed { .. }) => hold = Some(Hold::Login),
        _ => {}
    }
    Err(Failed {
        reason: format!("{e:#}"),
        hold,
    })
}

#[cfg(test)]
mod tests {
    use super::super::Endpoint;
    use super::*;
    use lb_remote::testing::{ServerConfig, TestServer, random_key, write_key};
    use std::path::PathBuf;
    use std::time::{Duration, Instant};
    use tokio::io::AsyncReadExt;

    fn wait(net: &Net, what: &str, mut pred: impl FnMut(&NetEvent) -> bool) -> Vec<NetEvent> {
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut all = Vec::new();
        loop {
            let from = all.len();
            net.drain(&mut all);
            if all[from..].iter().any(&mut pred) {
                return all;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {what}: {all:?}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// A native servers.json entry against the in-process russh server: the unknown key is
    /// reported once, accepting it lets the retry connect, and the session reaches the remote
    /// socket (a stand-in ladybirdd that is alive per its server.json).
    #[test]
    fn native_ssh_server_asks_for_the_key_then_connects() {
        let d = tempfile::Builder::new()
            .prefix("lbg")
            .tempdir_in(lb_common::testdir::short_root())
            .unwrap();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let key = random_key();
        let id = d.path().join("id");
        write_key(&key, &id).unwrap();
        let rhome = d.path().join("rh");
        std::fs::create_dir_all(&rhome).unwrap();
        let srv = rt.block_on(TestServer::start(ServerConfig {
            user: "tester".into(),
            authorized: vec![key.public_key().clone()],
            home: d.path().to_path_buf(),
        }));
        // Stand-in remote ladybirdd: live pid (ours) and a listening socket.
        std::fs::write(
            rhome.join("server.json"),
            format!("{{\"pid\": {}}}", std::process::id()),
        )
        .unwrap();
        let listener = std::os::unix::net::UnixListener::bind(rhome.join("ladybird.sock")).unwrap();
        listener.set_nonblocking(true).unwrap();
        let listener = rt
            .block_on(async { tokio::net::UnixListener::from_std(listener) })
            .unwrap();
        let accepted = rt.spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut b = [0u8; 1];
            // The GUI's first frame (conn.flow request) proves the stream is through.
            s.read_exact(&mut b).await.unwrap();
            b[0]
        });

        let kh = d.path().join("known_hosts");
        let net = Net::start(Arc::new(|| {}));
        *lock(&net.shared.ssh.config) = Some(lb_remote::ssh_config::SshConfig::parse(
            &format!(
                "Host 127.0.0.1\n User tester\n IdentityFile {}\n UserKnownHostsFile {}\n",
                id.display(),
                kh.display()
            ),
            d.path(),
        ));
        let mut spec =
            lb_remote::ssh::SshSpec::new("127.0.0.1", Some(srv.port()), std::path::Path::new(""));
        spec.native = true;
        spec.remote_home = Some(rhome.to_string_lossy().into_owned());
        net.connect(
            "x-t".into(),
            Endpoint::Ssh {
                socket: d.path().join("unused.sock"),
                spec: Box::new(spec),
            },
        );
        let ev = wait(&net, "HostKey", |e| matches!(e, NetEvent::HostKey { .. }));
        let q = ev
            .into_iter()
            .find_map(|e| match e {
                NetEvent::HostKey { server, question } if server == "x-t" => Some(question),
                _ => None,
            })
            .unwrap();
        assert_eq!(q.port, srv.port());
        assert!(q.fingerprint.starts_with("SHA256:"));
        assert!(!kh.exists());
        // Retries do not ask again for the same key.
        std::thread::sleep(Duration::from_millis(400));
        let mut more = Vec::new();
        net.drain(&mut more);
        assert!(
            !more.iter().any(|e| matches!(e, NetEvent::HostKey { .. })),
            "{more:?}"
        );
        q.accept().unwrap();
        wait(
            &net,
            "Connected",
            |e| matches!(e, NetEvent::Connected { server } if server == "x-t"),
        );
        let first =
            rt.block_on(async { tokio::time::timeout(Duration::from_secs(10), accepted).await });
        assert_eq!(first.unwrap().unwrap(), b'J');
        assert_eq!(srv.logins.load(std::sync::atomic::Ordering::Relaxed), 1);
        net.disconnect("x-t");
    }

    /// The pieces of a loopback native-SSH rig: an in-process russh server, a stand-in remote
    /// ladybirdd (live pid, a socket that accepts any number of connections), a config.
    struct Rig {
        d: tempfile::TempDir,
        rt: tokio::runtime::Runtime,
        srv: TestServer,
        key: russh_key::PrivateKey,
        id: PathBuf,
        kh: PathBuf,
        rhome: PathBuf,
    }

    use lb_remote::native::russh::keys as russh_key;

    fn rig(trust: bool) -> Rig {
        let d = tempfile::Builder::new()
            .prefix("lbg")
            .tempdir_in(lb_common::testdir::short_root())
            .unwrap();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let key = random_key();
        let id = d.path().join("id");
        write_key(&key, &id).unwrap();
        let rhome = d.path().join("rh");
        std::fs::create_dir_all(&rhome).unwrap();
        let srv = rt.block_on(TestServer::start(ServerConfig {
            user: "tester".into(),
            authorized: vec![key.public_key().clone()],
            home: d.path().to_path_buf(),
        }));
        std::fs::write(
            rhome.join("server.json"),
            format!("{{\"pid\": {}}}", std::process::id()),
        )
        .unwrap();
        let l = std::os::unix::net::UnixListener::bind(rhome.join("ladybird.sock")).unwrap();
        l.set_nonblocking(true).unwrap();
        rt.spawn(async move {
            let l = tokio::net::UnixListener::from_std(l).unwrap();
            while let Ok((mut s, _)) = l.accept().await {
                tokio::spawn(async move {
                    let mut b = [0u8; 4096];
                    while matches!(s.read(&mut b).await, Ok(n) if n > 0) {}
                });
            }
        });
        let kh = d.path().join("known_hosts");
        if trust {
            std::fs::write(&kh, srv.known_hosts_line("127.0.0.1")).unwrap();
        }
        Rig {
            d,
            rt,
            srv,
            key,
            id,
            kh,
            rhome,
        }
    }

    impl Rig {
        fn net(&self, identity: &std::path::Path, tweak: impl FnOnce(&mut SshSpec)) -> Net {
            self.net_with(identity, None, tweak)
        }

        fn net_with(
            &self,
            identity: &std::path::Path,
            agent: Option<PathBuf>,
            tweak: impl FnOnce(&mut SshSpec),
        ) -> Net {
            let net = Net::start(Arc::new(|| {}));
            *lock(&net.shared.ssh.agent) = agent;
            *lock(&net.shared.ssh.config) = Some(lb_remote::ssh_config::SshConfig::parse(
                &format!(
                    "Host 127.0.0.1\n User tester\n IdentityFile {}\n UserKnownHostsFile {}\n",
                    identity.display(),
                    self.kh.display()
                ),
                self.d.path(),
            ));
            let mut spec =
                SshSpec::new("127.0.0.1", Some(self.srv.port()), std::path::Path::new(""));
            spec.native = true;
            spec.remote_home = Some(self.rhome.to_string_lossy().into_owned());
            tweak(&mut spec);
            net.connect(
                "x-t".into(),
                Endpoint::Ssh {
                    socket: self.d.path().join("unused.sock"),
                    spec: Box::new(spec),
                },
            );
            net
        }
    }

    fn connected(e: &NetEvent) -> bool {
        matches!(e, NetEvent::Connected { server } if server == "x-t")
    }

    #[test]
    fn passphrase_is_asked_through_the_app_and_the_answer_connects() {
        let r = rig(true);
        use russh_key::ssh_key::{Cipher, Kdf, LineEnding};
        let enc = r
            .key
            .encrypt_with(
                Cipher::Aes256Ctr,
                Kdf::Bcrypt {
                    salt: b"0123456789abcdef".to_vec(),
                    rounds: 1,
                },
                3,
                "pw",
            )
            .unwrap();
        let locked = r.d.path().join("id_locked");
        lb_remote::write_private(&locked, enc.to_openssh(LineEnding::LF).unwrap().as_bytes())
            .unwrap();
        let net = r.net(&locked, |_| {});
        let ev = wait(&net, "Passphrase", |e| {
            matches!(e, NetEvent::Passphrase { .. })
        });
        let (id, key) = ev
            .iter()
            .find_map(|e| match e {
                NetEvent::Passphrase { server, id, key } if server == "x-t" => {
                    Some((*id, key.clone()))
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(key, locked);
        assert!(
            !format!("{ev:?}").contains("pw\""),
            "events carry no secret"
        );
        net.ssh_passphrase(id, Some("pw".into()));
        wait(&net, "Connected", connected);
        assert_eq!(r.srv.logins.load(std::sync::atomic::Ordering::Relaxed), 1);
        // Reconnects reuse the unlocked key: no second question.
        r.srv.drop_sessions();
        let ev = wait(&net, "Connected again", connected);
        assert!(
            !ev.iter().any(|e| matches!(e, NetEvent::Passphrase { .. })),
            "{ev:?}"
        );
        net.disconnect("x-t");
    }

    #[test]
    fn changed_key_is_reported_once_and_only_replace_connects() {
        let r = rig(false);
        let other = TestServer::known_hosts_line_for(&random_key(), "127.0.0.1", r.srv.port());
        std::fs::write(&r.kh, &other).unwrap();
        let net = r.net(&r.id, |_| {});
        let ev = wait(&net, "HostKeyChanged", |e| {
            matches!(e, NetEvent::HostKeyChanged { .. })
        });
        let (q, line) = ev
            .into_iter()
            .find_map(|e| match e {
                NetEvent::HostKeyChanged { question, line, .. } => Some((question, line)),
                _ => None,
            })
            .unwrap();
        assert_eq!(line, 1);
        std::thread::sleep(Duration::from_millis(400));
        let mut more = Vec::new();
        net.drain(&mut more);
        assert!(
            !more.iter().any(|e| matches!(
                e,
                NetEvent::HostKeyChanged { .. } | NetEvent::Connected { .. }
            )),
            "asked once, never connected: {more:?}"
        );
        assert_eq!(r.srv.logins.load(std::sync::atomic::Ordering::Relaxed), 0);
        q.replace().unwrap();
        net.ssh_forget_questions("x-t");
        wait(&net, "Connected", connected);
        net.disconnect("x-t");
    }

    #[test]
    fn a_dropped_link_reconnects_and_keeps_the_forwards() {
        let r = rig(true);
        // A local "service" and a free port for the -L forward from servers.json.
        let svc = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let svc_port = svc.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for s in svc.incoming() {
                let Ok(mut s) = s else { break };
                std::thread::spawn(move || {
                    use std::io::{Read, Write};
                    let mut b = [0u8; 64];
                    while let Ok(n) = s.read(&mut b) {
                        if n == 0 || s.write_all(&b[..n]).is_err() {
                            break;
                        }
                    }
                });
            }
        });
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let lport = free.local_addr().unwrap().port();
        drop(free);
        let net = r.net(&r.id, |s| {
            s.local_forwards = vec![format!("{lport}:127.0.0.1:{svc_port}")];
            s.remote_forwards = vec![format!("0:127.0.0.1:{svc_port}")];
            s.local_forwards.push("bad".into());
        });
        let ev = wait(&net, "Connected", connected);
        let roundtrip = |port: u16| -> bool {
            use std::io::{Read, Write};
            let Ok(mut c) = std::net::TcpStream::connect(("127.0.0.1", port)) else {
                return false;
            };
            let _ = c.set_read_timeout(Some(Duration::from_secs(5)));
            let mut b = [0u8; 4];
            c.write_all(b"ping").is_ok() && c.read_exact(&mut b).is_ok() && &b == b"ping"
        };
        let t = Instant::now();
        while !roundtrip(lport) {
            assert!(t.elapsed() < Duration::from_secs(10), "-L never worked");
            std::thread::sleep(Duration::from_millis(50));
        }
        let rport = || r.srv.forwards.lock().unwrap().first().map(|f| f.1 as u16);
        let t = Instant::now();
        while rport().is_none() {
            assert!(t.elapsed() < Duration::from_secs(10), "-R never requested");
            std::thread::sleep(Duration::from_millis(50));
        }
        let rp = rport().unwrap();
        assert!(roundtrip(rp));
        let mut all = ev;
        net.drain(&mut all);
        assert!(
            all.iter()
                .any(|e| matches!(e, NetEvent::SshNote { text, .. } if text.contains("-L bad"))),
            "a bad spec is a note, not a failure: {all:?}"
        );
        // Cut the link: Disconnected, then the loop reconnects the same Domain.
        r.srv.drop_sessions();
        let ev = wait(
            &net,
            "Disconnected",
            |e| matches!(e, NetEvent::Disconnected { server, .. } if server == "x-t"),
        );
        if !ev.iter().rev().any(connected) {
            wait(&net, "Connected again", connected);
        }
        assert_eq!(r.srv.logins.load(std::sync::atomic::Ordering::Relaxed), 2);
        assert!(roundtrip(lport), "-L kept listening across the reconnect");
        let t = Instant::now();
        while rport() != Some(rp) || !roundtrip(rp) {
            assert!(
                t.elapsed() < Duration::from_secs(10),
                "-R did not come back on {rp}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        net.disconnect("x-t");
        // Disconnecting stops the -L listener.
        let t = Instant::now();
        while std::net::TcpStream::connect(("127.0.0.1", lport)).is_ok() {
            assert!(t.elapsed() < Duration::from_secs(5), "-L still listening");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn agent_link_is_offered_for_new_tabs_only_with_forward_agent() {
        let r = rig(true);
        let sock = r.d.path().join("ag.sock");
        let _agent =
            r.rt.block_on(lb_remote::testing::start_agent(&sock, &[random_key()]));
        let net = r.net_with(&r.id, Some(sock.clone()), |s| s.forward_agent = true);
        wait(&net, "Connected", connected);
        let t = Instant::now();
        while net.ssh_agent_socket("x-t").is_none() {
            assert!(t.elapsed() < Duration::from_secs(10), "no agent link");
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(
            net.ssh_agent_socket("x-t").map(PathBuf::from),
            Some(r.rhome.join("ssh-agent.sock"))
        );
        net.disconnect("x-t");
        let net2 = r.net(&r.id, |_| {});
        wait(&net2, "Connected", connected);
        assert_eq!(net2.ssh_agent_socket("x-t"), None);
        net2.disconnect("x-t");
    }

    /// A refused login is not repeated every few seconds: OpenSSH locks out addresses that do
    /// (PerSourcePenalties). Asking for the server again tries at once.
    #[test]
    fn a_refused_login_waits_for_the_user() {
        let r = rig(true);
        let other = r.d.path().join("other");
        write_key(&random_key(), &other).unwrap();
        let net = r.net(&other, |_| {});
        let refused = |e: &NetEvent| matches!(e, NetEvent::Disconnected { reason, .. } if reason.contains("permission denied"));
        let ev = wait(&net, "a refused login", refused);
        let retry = ev.iter().find_map(|e| match e {
            NetEvent::Disconnected { retry_in_ms, .. } => Some(*retry_in_ms),
            _ => None,
        });
        assert_eq!(retry, Some(HOLD_MAX.as_millis() as u64));
        let accepted = || r.srv.accepted.load(Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(1200));
        assert_eq!(accepted(), 1, "tried again by itself");
        // The key is allowed now (as after `ssh-add`); the user asks for the server.
        std::fs::copy(&r.id, &other).unwrap();
        let t = Instant::now();
        net.ssh_retry("x-t");
        wait(&net, "Connected", connected);
        assert!(t.elapsed() < HOLD_MAX, "{:?}", t.elapsed());
        assert_eq!(accepted(), 2);
        net.disconnect("x-t");
    }

    #[test]
    fn a_skipped_passphrase_is_not_asked_again_by_retries() {
        let r = rig(true);
        use russh_key::ssh_key::{Cipher, Kdf, LineEnding};
        let kdf = Kdf::Bcrypt {
            salt: b"0123456789abcdef".to_vec(),
            rounds: 1,
        };
        let enc = r.key.encrypt_with(Cipher::Aes256Ctr, kdf, 3, "pw").unwrap();
        let locked = r.d.path().join("id_locked");
        lb_remote::write_private(&locked, enc.to_openssh(LineEnding::LF).unwrap().as_bytes())
            .unwrap();
        let net = r.net(&locked, |_| {});
        let ask = |e: &NetEvent| matches!(e, NetEvent::Passphrase { .. });
        let id_of = |ev: &[NetEvent]| {
            ev.iter()
                .rev()
                .find_map(|e| match e {
                    NetEvent::Passphrase { id, .. } => Some(*id),
                    _ => None,
                })
                .unwrap()
        };
        let id = id_of(&wait(&net, "the question", ask));
        net.ssh_passphrase(id, None);
        // Two more attempts, no question.
        let mut n = 0;
        let ev = wait(&net, "retries", |e| {
            n += usize::from(matches!(e, NetEvent::Disconnected { .. }));
            n == 2
        });
        assert!(!ev.iter().any(ask), "{ev:?}");
        // Asked for again: the question comes back, and its answer connects.
        net.ssh_retry("x-t");
        let id = id_of(&wait(&net, "the question again", ask));
        net.ssh_passphrase(id, Some("pw".into()));
        wait(&net, "Connected", connected);
        net.disconnect("x-t");
    }
}
