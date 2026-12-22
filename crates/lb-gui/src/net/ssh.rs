//! Native SSH servers (servers.json entries with `ssh.native`, made by `lb ssh`, native
//! `lb connect ssh` or the domain picker): one [`Domain`] per server, kept across reconnects,
//! so a dropped link reuses the resolved route and the remote socket path.
//!
//! Nothing here prompts. An unknown host key becomes [`NetEvent::HostKey`] and a host without
//! `ladybirdd` becomes [`NetEvent::ServerMissing`] (each once per server and key); the app asks
//! in the finder (app/domains.rs) and the next retry of the connection loop picks up the answer:
//! the key is then in known_hosts, or [`Net::ssh_allow_install`] lets the upload run. A changed
//! host key is never asked about: it stays an error.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use lb_remote::native::{ConnectOptions, Domain, Route, SshError};
use lb_remote::ssh::SshSpec;

use super::{Net, NetEvent, Shared, lock};

#[derive(Default)]
pub(crate) struct SshState {
    domains: Mutex<HashMap<String, Arc<Domain>>>,
    /// Servers the user allowed to install `ladybirdd` on.
    install_ok: Mutex<HashSet<String>>,
    /// Questions already sent to the app (server + fingerprint, server + "missing").
    reported: Mutex<HashSet<String>>,
    /// Tests: this config instead of ~/.ssh/config.
    #[cfg(test)]
    config: Mutex<Option<lb_remote::ssh_config::SshConfig>>,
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
}

fn domain(shared: &Shared, server: &str, spec: &SshSpec) -> Result<Arc<Domain>, String> {
    let mut m = lock(&shared.ssh.domains);
    if let Some(d) = m.get(server) {
        return Ok(d.clone());
    }
    #[cfg(test)]
    let cfg = lock(&shared.ssh.config).clone().unwrap_or_default();
    #[cfg(not(test))]
    let cfg = lb_remote::ssh_config::SshConfig::load_user().map_err(|e| format!("{e:#}"))?;
    let route =
        Route::resolve(&spec.target, &cfg, spec.port, None).map_err(|e| format!("{e:#}"))?;
    let opts = ConnectOptions {
        // The connection loop (conn.rs) already backs off between attempts.
        reconnect_attempts: 0,
        // Tests never talk to the user's real agent.
        agent: if cfg!(test) {
            lb_remote::native::Agent::Off
        } else {
            lb_remote::native::Agent::Env
        },
        ..Default::default()
    };
    let mut d = Domain::new(route, opts);
    d.remote_home = spec.remote_home.clone();
    d.remote_bin = spec.remote_bin.clone();
    let d = Arc::new(d);
    m.insert(server.to_string(), d.clone());
    Ok(d)
}

fn report_once(shared: &Shared, key: String) -> bool {
    lock(&shared.ssh.reported).insert(key)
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
    let nd = Arc::new(nd);
    lock(&shared.ssh.domains).insert(server.to_string(), nd.clone());
    lock(&shared.ssh.install_ok).remove(server);
    Ok(nd)
}

/// A stream to the server's remote `ladybirdd`, over the native SSH session.
#[cfg(unix)]
pub(crate) async fn connect(
    shared: &Shared,
    server: &str,
    spec: &SshSpec,
) -> Result<tokio::net::UnixStream, String> {
    let d = domain(shared, server, spec)?;
    let e = match d.open_unix().await {
        Ok(s) => return Ok(s),
        Err(e) => e,
    };
    match e.downcast_ref::<SshError>() {
        Some(SshError::UnknownHostKey { question, .. }) => {
            if report_once(shared, format!("{server}/{}", question.fingerprint)) {
                shared.push(NetEvent::HostKey {
                    server: server.to_string(),
                    question: question.clone(),
                });
            }
        }
        Some(SshError::ServerMissing { os, arch }) => {
            let allowed = lock(&shared.ssh.install_ok).contains(server);
            if allowed && os == "Linux" {
                let nd = install(shared, server, &d, arch).await?;
                return nd.open_unix().await.map_err(|e| format!("{e:#}"));
            }
            if report_once(shared, format!("{server}/missing")) {
                shared.push(NetEvent::ServerMissing {
                    server: server.to_string(),
                    os: os.clone(),
                    arch: arch.clone(),
                });
            }
        }
        _ => {}
    }
    Err(format!("{e:#}"))
}

#[cfg(test)]
mod tests {
    use super::super::Endpoint;
    use super::*;
    use lb_remote::testing::{ServerConfig, TestServer, random_key, write_key};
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
            .tempdir_in("/tmp")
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
}
